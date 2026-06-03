use alloc::sync::Arc;
use alloc::vec::Vec;
use lazy_static::lazy_static;
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use smoltcp::wire::IpListenEndpoint;

use crate::fs::File;
use crate::sync::{Condvar, UPIntrFreeCell};
use crate::task::TaskContext;

use super::iface::{NET_IFACE, NetIface, add_tcp_socket, poll_now, remove_socket, with_tcp_socket};

/// One reserved listening port. We pre-allocate a smoltcp TcpSocket
/// already in the Listen state; when an inbound SYN flips it into
/// SynReceived/Established, `accept_or_register` wakes the waiter via the
/// per-socket `condvar` and `promote` swaps in a fresh listening socket
/// so the next accept can fire.
pub struct ListenEntry {
    pub port: u16,
    pub handle: SocketHandle,
    pub condvar: Arc<Condvar>,
}

lazy_static! {
    static ref LISTEN_TABLE: UPIntrFreeCell<Vec<Option<ListenEntry>>> =
        unsafe { UPIntrFreeCell::new(Vec::new()) };
}

fn make_listening_handle(port: u16) -> Option<(SocketHandle, Arc<Condvar>)> {
    let (handle, condvar) = add_tcp_socket();
    let ok = with_tcp_socket(handle, |sock| {
        sock.listen(IpListenEndpoint { addr: None, port }).is_ok()
    });
    if ok {
        poll_now();
        Some((handle, condvar))
    } else {
        remove_socket(handle);
        None
    }
}

pub fn listen(port: u16) -> Option<usize> {
    let (handle, condvar) = make_listening_handle(port)?;
    let entry = ListenEntry {
        port,
        handle,
        condvar,
    };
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

/// Atomically: check whether the listening socket already promoted past
/// Listen, and if not, queue self on its per-socket condvar. Holding
/// LISTEN_TABLE's lock across the smoltcp state read closes the
/// lost-wakeup window (UPIntrFreeCell masks interrupts during access).
pub fn accept_or_register(listen_index: usize, _global_unused: &Condvar) -> Option<*mut TaskContext> {
    LISTEN_TABLE.exclusive_session(|table| {
        let entry = table.get(listen_index)?.as_ref()?;
        let still_listening = with_tcp_socket(entry.handle, |sock| {
            matches!(sock.state(), tcp::State::Listen)
        });
        if still_listening {
            Some(entry.condvar.wait_no_sched())
        } else {
            None
        }
    })
}

/// Replace the (now-non-Listen) socket in `listen_index` with a fresh
/// Listen socket on the same port; return the old handle + its condvar
/// so the caller can wrap them into a client TCP fd.
pub fn promote(listen_index: usize) -> Option<(SocketHandle, Arc<Condvar>, u16)> {
    let port = LISTEN_TABLE
        .exclusive_access()
        .get(listen_index)
        .and_then(|e| e.as_ref())
        .map(|e| e.port)?;
    let (new_handle, new_condvar) = make_listening_handle(port)?;
    LISTEN_TABLE.exclusive_session(|table| {
        let entry = table.get_mut(listen_index)?.as_mut()?;
        let old_handle = entry.handle;
        let old_condvar = entry.condvar.clone();
        entry.handle = new_handle;
        entry.condvar = new_condvar;
        Some((old_handle, old_condvar, port))
    })
}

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
