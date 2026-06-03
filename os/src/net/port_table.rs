use alloc::vec::Vec;
use lazy_static::lazy_static;
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use smoltcp::wire::IpListenEndpoint;

use crate::fs::File;
use crate::sync::{Condvar, UPIntrFreeCell};
use crate::task::TaskContext;

use super::iface::{
    NET_IFACE, NetIface, add_tcp_socket, poll_now, remove_socket, with_tcp_socket,
};

/// A registered TCP listen slot. Holds the smoltcp socket that's currently
/// in the Listen state on `port`. When an inbound SYN turns this socket
/// into Established (which the iface poll() does for us), sys_accept
/// promotes the handle into a per-fd TCP and replaces this entry with a
/// freshly-allocated listening socket so the next accept can match.
pub struct ListenEntry {
    pub port: u16,
    pub handle: SocketHandle,
}

lazy_static! {
    static ref LISTEN_TABLE: UPIntrFreeCell<Vec<Option<ListenEntry>>> =
        unsafe { UPIntrFreeCell::new(Vec::new()) };
}

fn make_listening_handle(port: u16) -> Option<SocketHandle> {
    let handle = add_tcp_socket();
    let ok = with_tcp_socket(handle, |sock| {
        sock.listen(IpListenEndpoint { addr: None, port }).is_ok()
    });
    if ok {
        // Process the listen state immediately so the iface knows to
        // expect SYNs on this port.
        poll_now();
        Some(handle)
    } else {
        remove_socket(handle);
        None
    }
}

pub fn listen(port: u16) -> Option<usize> {
    let handle = make_listening_handle(port)?;
    let entry = ListenEntry { port, handle };
    let mut table = LISTEN_TABLE.exclusive_access();
    for (i, slot) in table.iter_mut().enumerate() {
        if slot.is_none() {
            *slot = Some(entry);
            return Some(i);
        }
    }
    table.push(Some(entry));
    Some(table.len() - 1)
}

/// Atomically check accept state and queue self on `condvar` if still
/// pending. Returns the task context pointer to hand to `schedule()`, or
/// `None` if the socket is already established (caller should fall
/// through and promote).
pub fn accept_or_register(listen_index: usize, condvar: &Condvar) -> Option<*mut TaskContext> {
    // Hold the LISTEN_TABLE lock across the smoltcp state read AND the
    // condvar enqueue. handle_net_irq -> poll() will run under
    // NET_IFACE's lock, not LISTEN_TABLE's, so the two are independent --
    // but UPIntrFreeCell masks interrupts during any access, so an IRQ
    // trying to flip state can't slip between our check and our queueing.
    LISTEN_TABLE.exclusive_session(|table| {
        let entry = table.get(listen_index)?.as_ref()?;
        let still_listening = with_tcp_socket(entry.handle, |sock| {
            matches!(sock.state(), tcp::State::Listen)
        });
        if still_listening {
            Some(condvar.wait_no_sched())
        } else {
            None
        }
    })
}

/// Promote the listening socket into an established connection: return
/// its current handle (the new client) and install a fresh Listen socket
/// in its slot so subsequent accepts on the same port can match. Returns
/// the (client_handle, lport) pair, or None if the listen entry vanished.
pub fn promote(listen_index: usize) -> Option<(SocketHandle, u16)> {
    let port = LISTEN_TABLE
        .exclusive_access()
        .get(listen_index)
        .and_then(|e| e.as_ref())
        .map(|e| e.port)?;
    let new_handle = make_listening_handle(port)?;
    LISTEN_TABLE.exclusive_session(|table| {
        let entry = table.get_mut(listen_index)?.as_mut()?;
        let old = entry.handle;
        entry.handle = new_handle;
        Some((old, port))
    })
}

/// Owned listen handle the user gets back from sys_listen. Drop tears
/// down the entry (and the underlying smoltcp socket).
pub struct PortFd(usize);

impl PortFd {
    pub fn new(port_index: usize) -> Self {
        PortFd(port_index)
    }
}

impl Drop for PortFd {
    fn drop(&mut self) {
        let entry = LISTEN_TABLE
            .exclusive_session(|table| table.get_mut(self.0).and_then(|s| s.take()));
        if let Some(e) = entry {
            // Best-effort abort: smoltcp will RST any half-open peer.
            NET_IFACE.exclusive_session(|net: &mut NetIface| {
                let sock = net.sockets.get_mut::<tcp::Socket>(e.handle);
                sock.abort();
            });
            poll_now();
            remove_socket(e.handle);
        }
    }
}

impl File for PortFd {
    fn readable(&self) -> bool {
        false
    }
    fn writable(&self) -> bool {
        false
    }
    fn read(&self, _buf: crate::mm::UserBuffer) -> usize {
        0
    }
    fn write(&self, _buf: crate::mm::UserBuffer) -> usize {
        0
    }
}

