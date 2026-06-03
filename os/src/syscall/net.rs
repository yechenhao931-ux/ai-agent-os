use alloc::sync::Arc;
use alloc::vec::Vec;
use smoltcp::wire::Ipv4Address;

use crate::fs::{File, poll_events};
use crate::mm::translated_refmut;
use crate::net::NET_CONDVAR;
use crate::net::port_table::{PortFd, accept_or_register, listen, promote};
use crate::net::tcp::{ConnectProgress, TCP, connect_progress, start_connect};
use crate::net::udp::UDP;
use crate::sync::Condvar;
use crate::task::{
    block_current_and_run_next, current_process, current_task, current_trap_cx, current_user_token,
    schedule,
};
use crate::timer::{add_timer, get_time_ms};

const CONNECT_TIMEOUT_MS: usize = 5_000;

#[repr(C)]
pub struct PollFd {
    pub fd: i32,
    pub events: u32,
    pub revents: u32,
}

fn ipv4_from_u32(raw: u32) -> Ipv4Address {
    let bytes = raw.to_be_bytes();
    Ipv4Address::new(bytes[0], bytes[1], bytes[2], bytes[3])
}

pub fn sys_connect(raddr: u32, lport: u16, rport: u16) -> isize {
    let target = ipv4_from_u32(raddr);
    let udp = match UDP::new(target, lport, rport) {
        Some(u) => u,
        None => return -1,
    };
    let process = current_process();
    let mut inner = process.inner_exclusive_access();
    let fd = inner.alloc_fd();
    inner.fd_table[fd] = Some(Arc::new(udp));
    fd as isize
}

pub fn sys_connect_tcp(raddr: u32, lport: u16, rport: u16) -> isize {
    let target = ipv4_from_u32(raddr);
    let (handle, condvar) = match start_connect(target, rport, lport) {
        Some(v) => v,
        None => return -1,
    };

    let deadline = get_time_ms() + CONNECT_TIMEOUT_MS;
    loop {
        match connect_progress(handle) {
            ConnectProgress::Established => break,
            ConnectProgress::Failed => {
                // Wrapping in TCP triggers Drop -> close()/remove.
                let _ = TCP::new(handle, lport, rport, condvar.clone());
                return -2;
            }
            ConnectProgress::Pending => {}
        }
        let now = get_time_ms();
        if now >= deadline {
            let _ = TCP::new(handle, lport, rport, condvar.clone());
            return -2;
        }
        // Sleep until either smoltcp's IRQ-driven poll flips state (the
        // per-socket condvar wakes us) OR the 100ms timer tick re-checks
        // for the deadline. We deliberately use only the timer here to
        // avoid double-wake races; the condvar wake is still useful for
        // read/write paths where there's no deadline.
        let sleep_until = (now + 100).min(deadline);
        add_timer(sleep_until, current_task().unwrap());
        block_current_and_run_next();
    }

    let tcp = TCP::new(handle, lport, rport, condvar);
    let process = current_process();
    let mut inner = process.inner_exclusive_access();
    let fd = inner.alloc_fd();
    inner.fd_table[fd] = Some(Arc::new(tcp));
    fd as isize
}

pub fn sys_listen(port: u16) -> isize {
    match listen(port) {
        Some(port_index) => {
            let process = current_process();
            let mut inner = process.inner_exclusive_access();
            let fd = inner.alloc_fd();
            let port_fd = PortFd::new(port_index);
            inner.fd_table[fd] = Some(Arc::new(port_fd));
            port_index as isize
        }
        None => -1,
    }
}

pub fn sys_set_nonblocking(fd: usize, on: bool) -> isize {
    let process = current_process();
    let inner = process.inner_exclusive_access();
    let f = match inner.fd_table.get(fd).and_then(|s| s.clone()) {
        Some(f) => f,
        None => return -1,
    };
    drop(inner);
    f.set_nonblocking(on);
    0
}

/// POSIX-style poll(): wait until any of the `n` `PollFd` entries becomes
/// ready, or `timeout_ms` elapses. Writes back `revents` into each entry.
/// Returns the number of entries with non-zero `revents`, 0 on timeout,
/// -1 on a fatal error (e.g. null pointer or invalid count).
///
/// The kernel sleep source is the global NET_CONDVAR: any state change
/// anywhere in the iface signals it. Per-socket condvars handle the
/// targeted single-fd waits (TCP::read/write, accept); this multi-fd
/// path needs the broadcast semantics.
pub fn sys_poll(fds: usize, n: usize, timeout_ms: isize) -> isize {
    if fds == 0 || n == 0 {
        return -1;
    }
    let token = current_user_token();

    // Snapshot the fd list once into kernel space + resolve File handles.
    // We re-resolve readiness on every loop iteration but don't need to
    // re-translate the user pointer.
    let mut entries: Vec<(usize, u32, Option<Arc<dyn File + Send + Sync>>, usize)> =
        Vec::with_capacity(n);
    {
        let process = current_process();
        let inner = process.inner_exclusive_access();
        for i in 0..n {
            let pf_ptr = unsafe { (fds as *mut PollFd).add(i) };
            let pf_ref = translated_refmut(token, pf_ptr);
            // Reset revents up-front so a successful return only ever
            // reports the events we deliberately set.
            pf_ref.revents = 0;
            let fd = pf_ref.fd;
            let events = pf_ref.events;
            let file = if fd < 0 {
                None
            } else {
                inner.fd_table.get(fd as usize).and_then(|s| s.clone())
            };
            entries.push((fds + i * core::mem::size_of::<PollFd>(), events, file, fd as usize));
        }
    }

    let deadline = if timeout_ms < 0 {
        usize::MAX
    } else {
        get_time_ms() + timeout_ms as usize
    };

    loop {
        let mut ready_count: isize = 0;
        for (entry_ptr, events, file_opt, _fd) in entries.iter() {
            let pf_ref =
                translated_refmut(token, *entry_ptr as *mut PollFd);
            let revents = match file_opt {
                None => poll_events::POLLERR,
                Some(f) => f.poll() & (events | poll_events::POLLERR | poll_events::POLLHUP),
            };
            pf_ref.revents = revents;
            if revents != 0 {
                ready_count += 1;
            }
        }
        if ready_count > 0 {
            return ready_count;
        }
        let now = get_time_ms();
        if now >= deadline {
            return 0;
        }
        let sleep_until = if timeout_ms < 0 {
            now + 100
        } else {
            (now + 100).min(deadline)
        };
        add_timer(sleep_until, current_task().unwrap());
        block_current_and_run_next();
    }
}

pub fn sys_accept(port_index: usize) -> isize {
    println!("accepting port {}", port_index);

    // Dummy reference -- accept_or_register uses the listen entry's own
    // per-socket condvar, not this global. Kept in the signature to keep
    // the lock-acquisition pattern obvious.
    let dummy: &Condvar = &NET_CONDVAR;
    while let Some(task_cx_ptr) = accept_or_register(port_index, dummy) {
        schedule(task_cx_ptr);
    }

    let (client_handle, client_condvar, port) = match promote(port_index) {
        Some(v) => v,
        None => return -1,
    };
    let tcp = TCP::new(client_handle, port, 0, client_condvar);
    let process = current_process();
    let mut inner = process.inner_exclusive_access();
    let fd = inner.alloc_fd();
    inner.fd_table[fd] = Some(Arc::new(tcp));

    let cx = current_trap_cx();
    cx.x[10] = fd;
    fd as isize
}
