use alloc::vec;
use lose_net_stack::IPv4;
use lose_net_stack::MacAddress;
use lose_net_stack::TcpFlags;
use lose_net_stack::packets::tcp::TCPPacket;

use crate::{drivers::NET_DEVICE, fs::File};

use super::socket::get_s_a_by_index;
use super::{
    LOSE_NET_STACK, net_interrupt_handler,
    socket::{add_socket, is_fin_received, pop_data, remove_socket},
};

// NOTE: There is intentionally no drain_rx() helper. The virtio-drivers
// recv() call always posts a fresh rx buffer and then spin-blocks until the
// device fills it. There is no non-blocking poll, so "drain pending packets"
// is not actually expressible -- we'd just block waiting for more packets
// that may never arrive. The kernel only consumes packets when something
// actively reads (accept, read, connect_tcp's handshake spin).

// add tcp packet info to this structure
pub struct TCP {
    pub target: IPv4,
    pub sport: u16,
    pub dport: u16,
    #[allow(unused)]
    pub seq: u32,
    #[allow(unused)]
    pub ack: u32,
    pub socket_index: usize,
}

impl TCP {
    pub fn new(target: IPv4, sport: u16, dport: u16, seq: u32, ack: u32) -> Self {
        let index = add_socket(target, sport, dport).expect("can't add socket");

        Self {
            target,
            sport,
            dport,
            seq,
            ack,
            socket_index: index,
        }
    }

    /// Wrap an already-registered socket (used by outbound connect, where the
    /// socket entry exists before the handshake completes).
    pub fn from_existing(target: IPv4, sport: u16, dport: u16, socket_index: usize) -> Self {
        Self {
            target,
            sport,
            dport,
            seq: 0,
            ack: 0,
            socket_index,
        }
    }
}

impl File for TCP {
    fn readable(&self) -> bool {
        true
    }

    fn writable(&self) -> bool {
        true
    }

    fn read(&self, mut buf: crate::mm::UserBuffer) -> usize {
        loop {
            if let Some(data) = pop_data(self.socket_index) {
                let data_len = data.len();
                let mut left = 0;
                for i in 0..buf.buffers.len() {
                    let buffer_i_len = buf.buffers[i].len().min(data_len - left);

                    buf.buffers[i][..buffer_i_len]
                        .copy_from_slice(&data[left..(left + buffer_i_len)]);

                    left += buffer_i_len;
                    if left == data_len {
                        break;
                    }
                }
                return left;
            }
            // Buffer empty: if peer has sent FIN, surface EOF to the user.
            // Otherwise block waiting for the next packet.
            if is_fin_received(self.socket_index) {
                return 0;
            }
            net_interrupt_handler();
        }
    }

    fn write(&self, buf: crate::mm::UserBuffer) -> usize {
        let lose_net_stack = LOSE_NET_STACK.0.exclusive_access();

        let mut data = vec![0u8; buf.len()];

        let mut left = 0;
        for i in 0..buf.buffers.len() {
            data[left..(left + buf.buffers[i].len())].copy_from_slice(buf.buffers[i]);
            left += buf.buffers[i].len();
        }

        let len = data.len();

        // get sock and sequence
        let (ack, seq) = get_s_a_by_index(self.socket_index).map_or((0, 0), |x| x);

        let tcp_packet = TCPPacket {
            source_ip: lose_net_stack.ip,
            source_mac: lose_net_stack.mac,
            source_port: self.sport,
            dest_ip: self.target,
            dest_mac: MacAddress::new([0xff, 0xff, 0xff, 0xff, 0xff, 0xff]),
            dest_port: self.dport,
            data_len: len,
            seq,
            ack,
            flags: TcpFlags::A,
            win: 65535,
            urg: 0,
            data: data.as_ref(),
        };
        NET_DEVICE.transmit(&tcp_packet.build_data());
        len
    }
}

impl Drop for TCP {
    fn drop(&mut self) {
        // Best-effort FIN+ACK so the peer (and the SLIRP NAT layer in QEMU)
        // tear down their side instead of leaving a half-open connection
        // around. If we skip this, the peer's own FIN piles up in the NIC
        // rx queue with nobody to process it, and the next connection's
        // SYN-ACK can be silently dropped once the ring fills.
        if let Some((seq, ack)) = get_s_a_by_index(self.socket_index) {
            // SOCKET_TABLE stores (peer.seq, peer.ack); our outgoing
            // seq = peer.ack, ack = peer.seq.
            let fin_bytes = {
                let stack = LOSE_NET_STACK.0.exclusive_access();
                let fin = TCPPacket {
                    source_ip: stack.ip,
                    source_mac: stack.mac,
                    source_port: self.sport,
                    dest_ip: self.target,
                    dest_mac: MacAddress::new([0xff, 0xff, 0xff, 0xff, 0xff, 0xff]),
                    dest_port: self.dport,
                    data_len: 0,
                    seq: ack,
                    ack: seq,
                    flags: TcpFlags::F | TcpFlags::A,
                    win: 65535,
                    urg: 0,
                    data: &[],
                };
                fin.build_data()
            };
            NET_DEVICE.transmit(&fin_bytes);
            // We can't synchronously drain the peer's ACK+FIN here without
            // blocking on recv() forever, so just send our FIN and rely on
            // the peer/SLIRP to clean up. virtio drops unposted packets,
            // so nothing piles up on our side.
        }
        remove_socket(self.socket_index)
    }
}
