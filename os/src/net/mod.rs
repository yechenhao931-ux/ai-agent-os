pub mod iface;
pub mod port_table;
pub mod tcp;
pub mod udp;

use lazy_static::lazy_static;

use crate::drivers::NET_DEVICE;
use crate::sync::Condvar;

use self::iface::poll_now;

lazy_static! {
    /// Multi-fd poll() waiters sleep here. Per-socket condvars (lives in
    /// `iface::NET_IFACE.wakers`) handle targeted read/write/accept
    /// wakeups; this global is broadcast on any state change so a
    /// sys_poll over an arbitrary set of fds can re-check them.
    pub static ref NET_CONDVAR: Condvar = Condvar::new();
}

/// External IRQ entrypoint: ack the device, run smoltcp once (which drains
/// the rx ring via `phy::Device::receive`, pushes pending tx, and fires
/// per-socket condvars whose readiness rose), then broadcast on the
/// poll-only global if any socket state changed.
pub fn handle_net_irq() {
    NET_DEVICE.ack_interrupt();
    if poll_now() {
        NET_CONDVAR.signal_all();
    }
}

/// Periodic tick driven by the supervisor timer trap. Needed so smoltcp's
/// retransmit / keepalive / TIME_WAIT timers actually fire even on an
/// otherwise-idle connection.
pub fn net_tick() {
    if poll_now() {
        NET_CONDVAR.signal_all();
    }
}
