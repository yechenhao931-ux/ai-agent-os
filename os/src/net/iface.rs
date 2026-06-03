//! Glue between virtio-net and smoltcp.
//!
//! Owns the singleton `Interface` and `SocketSet`. Exposes a small surface
//! the rest of the kernel can use:
//!
//!   * `poll_now()`                 -- run smoltcp's state machine
//!   * `with_iface(|iface, set| ..)`-- modify sockets / interface config
//!   * `now()`                      -- borrow the clock as `smoltcp::Instant`
//!
//! The IRQ handler calls `poll_now()` after the device raises its line;
//! the syscall layer calls `with_iface` whenever it needs to add a socket
//! or kick off an action.

use alloc::vec;
use alloc::vec::Vec;
use lazy_static::lazy_static;
use smoltcp::iface::{Config, Interface, PollResult, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::tcp;
use smoltcp::socket::udp;
use smoltcp::time::Instant;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpAddress, IpCidr, Ipv4Address};

use crate::drivers::NET_DEVICE;
use crate::sync::UPIntrFreeCell;
use crate::timer::get_time_ms;

const MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
const IP: [u8; 4] = [10, 0, 2, 15];
const PREFIX_LEN: u8 = 24;
const GATEWAY: [u8; 4] = [10, 0, 2, 2];

/// Default MTU for virtio-net in QEMU SLIRP -- well under the 1500 Ethernet
/// max so smoltcp never asks us to fragment.
const MTU: usize = 1500;

/// Per-socket buffer sizes. Generous-but-not-huge -- HTTP transactions in
/// the existing user apps fit comfortably.
pub const TCP_RX_BUF: usize = 4096;
pub const TCP_TX_BUF: usize = 4096;
pub const UDP_RX_BUF: usize = 2048;
pub const UDP_TX_BUF: usize = 2048;
pub const UDP_PKT_META: usize = 8;

/// `smoltcp::phy::Device` impl backed by the virtio-net wrapper. Both rx
/// and tx tokens pull/push bytes through `NET_DEVICE`, which is itself a
/// `UPIntrFreeCell` -- so all access is serialized via the same kernel
/// interrupt-masking guard as everything else in this module.
pub struct NetPhy;

pub struct VirtioRxToken(Vec<u8>);
pub struct VirtioTxToken;

impl Device for NetPhy {
    type RxToken<'a> = VirtioRxToken;
    type TxToken<'a> = VirtioTxToken;

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.max_transmission_unit = MTU;
        caps.max_burst_size = Some(1);
        caps.medium = Medium::Ethernet;
        caps
    }

    fn receive(&mut self, _timestamp: Instant) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        let mut buf = vec![0u8; MTU + 64];
        match NET_DEVICE.try_receive(&mut buf) {
            Some(n) => {
                buf.truncate(n);
                Some((VirtioRxToken(buf), VirtioTxToken))
            }
            None => None,
        }
    }

    fn transmit(&mut self, _timestamp: Instant) -> Option<Self::TxToken<'_>> {
        Some(VirtioTxToken)
    }
}

impl RxToken for VirtioRxToken {
    fn consume<R, F>(self, f: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        f(&self.0)
    }
}

impl TxToken for VirtioTxToken {
    fn consume<R, F>(self, len: usize, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        let mut buf = vec![0u8; len];
        let result = f(&mut buf);
        NET_DEVICE.transmit(&buf);
        result
    }
}

pub struct NetIface {
    pub iface: Interface,
    pub sockets: SocketSet<'static>,
    pub phy: NetPhy,
}

lazy_static! {
    pub static ref NET_IFACE: UPIntrFreeCell<NetIface> = {
        let mut phy = NetPhy;
        let hw_addr = HardwareAddress::Ethernet(EthernetAddress(MAC));
        let mut config = Config::new(hw_addr);
        config.random_seed = get_time_ms() as u64;

        let mut iface = Interface::new(config, &mut phy, now());
        iface.update_ip_addrs(|addrs| {
            let _ = addrs.push(IpCidr::new(IpAddress::v4(IP[0], IP[1], IP[2], IP[3]), PREFIX_LEN));
        });
        iface
            .routes_mut()
            .add_default_ipv4_route(Ipv4Address::new(GATEWAY[0], GATEWAY[1], GATEWAY[2], GATEWAY[3]))
            .expect("failed to set default route");

        let sockets = SocketSet::new(Vec::new());

        unsafe {
            UPIntrFreeCell::new(NetIface {
                iface,
                sockets,
                phy,
            })
        }
    };
}

/// Current monotonic time, as smoltcp wants it.
pub fn now() -> Instant {
    Instant::from_millis(get_time_ms() as i64)
}

/// Run the smoltcp state machine once. Returns whether sockets observed any
/// progress -- callers (IRQ handler, timer tick) use this to decide whether
/// to broadcast wakeups.
pub fn poll_now() -> bool {
    let mut g = NET_IFACE.exclusive_access();
    let NetIface { iface, sockets, phy } = &mut *g;
    matches!(iface.poll(now(), phy, sockets), PollResult::SocketStateChanged)
}

/// Allocate a TCP socket with default buffers, returning its handle.
pub fn add_tcp_socket() -> SocketHandle {
    let rx = tcp::SocketBuffer::new(vec![0u8; TCP_RX_BUF]);
    let tx = tcp::SocketBuffer::new(vec![0u8; TCP_TX_BUF]);
    let sock = tcp::Socket::new(rx, tx);
    let mut g = NET_IFACE.exclusive_access();
    g.sockets.add(sock)
}

/// Allocate a UDP socket with default buffers, returning its handle.
pub fn add_udp_socket() -> SocketHandle {
    let rx = udp::PacketBuffer::new(
        vec![udp::PacketMetadata::EMPTY; UDP_PKT_META],
        vec![0u8; UDP_RX_BUF],
    );
    let tx = udp::PacketBuffer::new(
        vec![udp::PacketMetadata::EMPTY; UDP_PKT_META],
        vec![0u8; UDP_TX_BUF],
    );
    let sock = udp::Socket::new(rx, tx);
    let mut g = NET_IFACE.exclusive_access();
    g.sockets.add(sock)
}

/// Remove a socket. Safe to call on a socket that's already been closed by
/// the peer -- the SocketSet just drops the entry.
pub fn remove_socket(handle: SocketHandle) {
    let mut g = NET_IFACE.exclusive_access();
    g.sockets.remove(handle);
}

/// Run a closure with mutable access to a TCP socket. Most callers use this
/// to drive connect / listen / send / recv. The closure runs with all
/// interrupts masked, so smoltcp's internal state stays consistent.
pub fn with_tcp_socket<R>(handle: SocketHandle, f: impl FnOnce(&mut tcp::Socket) -> R) -> R {
    let mut g = NET_IFACE.exclusive_access();
    let sock = g.sockets.get_mut::<tcp::Socket>(handle);
    f(sock)
}

/// UDP variant of `with_tcp_socket`.
pub fn with_udp_socket<R>(handle: SocketHandle, f: impl FnOnce(&mut udp::Socket) -> R) -> R {
    let mut g = NET_IFACE.exclusive_access();
    let sock = g.sockets.get_mut::<udp::Socket>(handle);
    f(sock)
}
