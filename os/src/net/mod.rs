pub mod iface;
pub mod port_table;
pub mod tcp;
pub mod udp;

use lazy_static::lazy_static;

use crate::drivers::NET_DEVICE;
use crate::sync::Condvar;

use self::iface::poll_now;

lazy_static! {
    /// Broadcast condvar: every state change in the smoltcp Interface
    /// signals it; every task waiting on a socket sleeps on it.
    /// Coarse-grained on purpose -- per-socket wait queues are a future
    /// refinement once we measure real fan-out hurting us.
    pub static ref NET_CONDVAR: Condvar = Condvar::new();
}

/// External IRQ entrypoint: ack the device, run smoltcp once (which will
/// drain the rx ring via `phy::Device::receive` and push any pending tx),
/// then broadcast in case anyone is blocked waiting for socket state to
/// advance.
pub fn handle_net_irq() {
    NET_DEVICE.ack_interrupt();
    let changed = poll_now();
    if changed {
        NET_CONDVAR.signal_all();
    }
}

/// Periodic tick driven by the supervisor timer trap. smoltcp needs to be
/// poked even when nothing is happening on the wire so its retransmit /
/// keepalive / TIME_WAIT timers actually fire.
pub fn net_tick() {
    if poll_now() {
        NET_CONDVAR.signal_all();
    }
}
