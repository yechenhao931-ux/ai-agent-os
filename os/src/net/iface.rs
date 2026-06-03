//! Glue between virtio-net and smoltcp.
//!
//! Owns the singleton `Interface`, the `SocketSet`, and a parallel
//! `wakers` map that lets us wake exactly the tasks blocked on a socket
//! whose readiness actually changed -- as opposed to broadcasting on
//! every IRQ.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use lazy_static::lazy_static;
use smoltcp::iface::{Config, Interface, PollResult, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::{tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpAddress, IpCidr, Ipv4Address};

use crate::drivers::NET_DEVICE;
use crate::fs::poll_events;
use crate::sync::{Condvar, UPIntrFreeCell};
use crate::timer::get_time_ms;

const MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
const IP: [u8; 4] = [10, 0, 2, 15];
const PREFIX_LEN: u8 = 24;
const GATEWAY: [u8; 4] = [10, 0, 2, 2];

const MTU: usize = 1500;

pub const TCP_RX_BUF: usize = 4096;
pub const TCP_TX_BUF: usize = 4096;
pub const UDP_RX_BUF: usize = 2048;
pub const UDP_TX_BUF: usize = 2048;
pub const UDP_PKT_META: usize = 8;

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

/// What kind of smoltcp socket sits behind a handle. We need this so the
/// post-poll readiness sweep knows which trait methods to call on the
/// socket -- smoltcp doesn't have a uniform "is this readable?" interface.
#[derive(Copy, Clone)]
pub enum SockKind {
    Tcp,
    Udp,
}

/// Per-socket wake state. `condvar` is the per-fd condvar that read/write
/// /accept all sleep on; `last_ready` caches the bitmask of POLLIN/OUT/
/// HUP/ERR observed at the previous poll so we can fire the condvar
/// exactly when readiness rises.
pub struct Waker {
    pub condvar: Arc<Condvar>,
    pub last_ready: u32,
    pub kind: SockKind,
}

pub struct NetIface {
    pub iface: Interface,
    pub sockets: SocketSet<'static>,
    pub phy: NetPhy,
    pub wakers: BTreeMap<SocketHandle, Waker>,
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
                wakers: BTreeMap::new(),
            })
        }
    };
}

pub fn now() -> Instant {
    Instant::from_millis(get_time_ms() as i64)
}

/// Inspect a socket and return its current POSIX-style readiness bitmask.
/// Called both from the post-poll sweep (to detect deltas) and from
/// `File::poll` on TCP/UDP fds.
pub fn tcp_ready(sock: &tcp::Socket) -> u32 {
    let mut ev = 0;
    if sock.can_recv() {
        ev |= poll_events::POLLIN;
    }
    if sock.can_send() {
        ev |= poll_events::POLLOUT;
    }
    let state = sock.state();
    // Peer hung up (we received their FIN, or both sides are torn down).
    // Surface POLLHUP, and surface POLLIN when the rx buffer is empty so
    // a blocked reader wakes up to observe the 0-byte EOF.
    //
    // Note: FinWait1/FinWait2 are NOT here -- those are the *we* closed
    // but peer still alive states. Peer can still send data, so reads
    // should keep blocking (not surface EOF).
    let peer_hangup = matches!(
        state,
        tcp::State::CloseWait
            | tcp::State::LastAck
            | tcp::State::Closing
            | tcp::State::TimeWait
            | tcp::State::Closed
    );
    if peer_hangup {
        ev |= poll_events::POLLHUP;
        if !sock.can_recv() {
            ev |= poll_events::POLLIN;
        }
    }
    if matches!(state, tcp::State::Closed) {
        ev |= poll_events::POLLERR;
    }
    // Listen-side accept wakeup: the Listen -> Established transition
    // already shows up as POLLOUT rising (can_send goes false->true), so
    // the per-socket condvar fires naturally without us having to fake a
    // POLLIN here -- which would also fire spuriously for a freshly
    // established client socket sitting with an empty rx buffer.
    ev
}

pub fn udp_ready(sock: &udp::Socket) -> u32 {
    let mut ev = 0;
    if sock.can_recv() {
        ev |= poll_events::POLLIN;
    }
    if sock.can_send() {
        ev |= poll_events::POLLOUT;
    }
    ev
}

fn compute_ready(handle: SocketHandle, kind: SockKind, sockets: &SocketSet<'_>) -> u32 {
    match kind {
        SockKind::Tcp => tcp_ready(sockets.get::<tcp::Socket>(handle)),
        SockKind::Udp => udp_ready(sockets.get::<udp::Socket>(handle)),
    }
}

/// Run smoltcp once. Returns `(any_state_changed, per_socket_wakeups)`:
/// the first lets callers decide whether to signal the global poll
/// condvar; the second is a fan-out list of per-socket condvars whose
/// readiness *rose* this round and should be signalled outside the lock.
fn poll_and_collect() -> (bool, Vec<Arc<Condvar>>) {
    let mut g = NET_IFACE.exclusive_access();
    let NetIface { iface, sockets, phy, wakers } = &mut *g;
    let result = iface.poll(now(), phy, sockets);
    let changed = matches!(result, PollResult::SocketStateChanged);

    let mut to_signal = Vec::new();
    for (handle, w) in wakers.iter_mut() {
        let cur = compute_ready(*handle, w.kind, sockets);
        // Signal whenever readiness *rises* (any new bit set). A drop in
        // readiness should never unblock anyone, and re-signalling on a
        // steady-high state would be wasted work.
        let newly_ready = cur & !w.last_ready;
        if newly_ready != 0 {
            to_signal.push(w.condvar.clone());
        }
        w.last_ready = cur;
    }
    (changed, to_signal)
}

/// Public entrypoint: run smoltcp and fire all targeted wake-ups. Used by
/// the IRQ handler, the periodic timer tick, and every syscall that
/// mutates a socket (so writes leave the building without waiting for the
/// next IRQ).
pub fn poll_now() -> bool {
    let (changed, wakers) = poll_and_collect();
    for c in wakers {
        c.signal_all();
    }
    changed
}

fn alloc_condvar() -> Arc<Condvar> {
    Arc::new(Condvar::new())
}

pub fn add_tcp_socket() -> (SocketHandle, Arc<Condvar>) {
    let rx = tcp::SocketBuffer::new(vec![0u8; TCP_RX_BUF]);
    let tx = tcp::SocketBuffer::new(vec![0u8; TCP_TX_BUF]);
    let sock = tcp::Socket::new(rx, tx);
    let condvar = alloc_condvar();
    let handle = NET_IFACE.exclusive_session(|g| {
        let h = g.sockets.add(sock);
        g.wakers.insert(
            h,
            Waker {
                condvar: condvar.clone(),
                last_ready: 0,
                kind: SockKind::Tcp,
            },
        );
        h
    });
    (handle, condvar)
}

pub fn add_udp_socket() -> (SocketHandle, Arc<Condvar>) {
    let rx = udp::PacketBuffer::new(
        vec![udp::PacketMetadata::EMPTY; UDP_PKT_META],
        vec![0u8; UDP_RX_BUF],
    );
    let tx = udp::PacketBuffer::new(
        vec![udp::PacketMetadata::EMPTY; UDP_PKT_META],
        vec![0u8; UDP_TX_BUF],
    );
    let sock = udp::Socket::new(rx, tx);
    let condvar = alloc_condvar();
    let handle = NET_IFACE.exclusive_session(|g| {
        let h = g.sockets.add(sock);
        g.wakers.insert(
            h,
            Waker {
                condvar: condvar.clone(),
                last_ready: 0,
                kind: SockKind::Udp,
            },
        );
        h
    });
    (handle, condvar)
}

pub fn remove_socket(handle: SocketHandle) {
    NET_IFACE.exclusive_session(|g| {
        g.sockets.remove(handle);
        g.wakers.remove(&handle);
    });
}

pub fn with_tcp_socket<R>(handle: SocketHandle, f: impl FnOnce(&mut tcp::Socket) -> R) -> R {
    let mut g = NET_IFACE.exclusive_access();
    let sock = g.sockets.get_mut::<tcp::Socket>(handle);
    f(sock)
}

pub fn with_udp_socket<R>(handle: SocketHandle, f: impl FnOnce(&mut udp::Socket) -> R) -> R {
    let mut g = NET_IFACE.exclusive_access();
    let sock = g.sockets.get_mut::<udp::Socket>(handle);
    f(sock)
}
