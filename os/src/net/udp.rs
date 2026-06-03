use alloc::sync::Arc;
use alloc::vec;
use core::sync::atomic::{AtomicBool, Ordering};

use smoltcp::iface::SocketHandle;
use smoltcp::socket::udp;
use smoltcp::wire::{IpAddress, IpEndpoint, IpListenEndpoint, Ipv4Address};

use crate::fs::File;
use crate::sync::Condvar;
use crate::task::schedule;

use super::iface::{
    NET_IFACE, NetIface, add_udp_socket, poll_now, remove_socket, udp_ready, with_udp_socket,
};

pub struct UDP {
    pub handle: SocketHandle,
    pub target: Ipv4Address,
    pub dport: u16,
    pub condvar: Arc<Condvar>,
    nonblocking: AtomicBool,
}

impl UDP {
    pub fn new(target: Ipv4Address, sport: u16, dport: u16) -> Option<Self> {
        let (handle, condvar) = add_udp_socket();
        let bound = with_udp_socket(handle, |sock| {
            sock.bind(IpListenEndpoint {
                addr: None,
                port: sport,
            })
            .is_ok()
        });
        if !bound {
            remove_socket(handle);
            return None;
        }
        Some(Self {
            handle,
            target,
            dport,
            condvar,
            nonblocking: AtomicBool::new(false),
        })
    }

    fn is_nonblocking(&self) -> bool {
        self.nonblocking.load(Ordering::Acquire)
    }
}

impl File for UDP {
    fn readable(&self) -> bool {
        true
    }
    fn writable(&self) -> bool {
        true
    }

    fn set_nonblocking(&self, on: bool) {
        self.nonblocking.store(on, Ordering::Release);
    }

    fn poll(&self) -> u32 {
        NET_IFACE.exclusive_session(|net: &mut NetIface| {
            udp_ready(net.sockets.get::<udp::Socket>(self.handle))
        })
    }

    fn read(&self, mut buf: crate::mm::UserBuffer) -> usize {
        loop {
            let action = NET_IFACE.exclusive_session(|net: &mut NetIface| {
                let sock = net.sockets.get_mut::<udp::Socket>(self.handle);
                if sock.can_recv() {
                    let total: usize = buf.buffers.iter().map(|b| b.len()).sum();
                    let mut scratch = vec![0u8; total];
                    match sock.recv_slice(&mut scratch) {
                        Ok((n, _meta)) => {
                            if let Some(w) = net.wakers.get_mut(&self.handle) {
                                w.last_ready = udp_ready(sock);
                            }
                            let mut left = 0;
                            for chunk in buf.buffers.iter_mut() {
                                if left >= n {
                                    break;
                                }
                                let copy = chunk.len().min(n - left);
                                chunk[..copy].copy_from_slice(&scratch[left..left + copy]);
                                left += copy;
                            }
                            UdpReadAction::Got(n)
                        }
                        Err(_) => UdpReadAction::Got(0),
                    }
                } else if self.is_nonblocking() {
                    UdpReadAction::WouldBlock
                } else {
                    UdpReadAction::Block(self.condvar.wait_no_sched())
                }
            });
            match action {
                UdpReadAction::Got(n) => return n,
                UdpReadAction::WouldBlock => return usize::MAX,
                UdpReadAction::Block(ptr) => schedule(ptr),
            }
        }
    }

    fn write(&self, buf: crate::mm::UserBuffer) -> usize {
        let mut data = vec![0u8; buf.len()];
        let mut left = 0;
        for chunk in buf.buffers.iter() {
            data[left..left + chunk.len()].copy_from_slice(chunk);
            left += chunk.len();
        }
        let len = data.len();
        let endpoint = IpEndpoint::new(IpAddress::Ipv4(self.target), self.dport);
        NET_IFACE.exclusive_session(|net: &mut NetIface| {
            let sock = net.sockets.get_mut::<udp::Socket>(self.handle);
            let _ = sock.send_slice(&data, endpoint);
        });
        poll_now();
        len
    }
}

enum UdpReadAction {
    Got(usize),
    WouldBlock,
    Block(*mut crate::task::TaskContext),
}

impl Drop for UDP {
    fn drop(&mut self) {
        remove_socket(self.handle);
    }
}
