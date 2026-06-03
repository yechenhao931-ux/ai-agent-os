use alloc::sync::Arc;
use smoltcp::wire::Ipv4Address;

use crate::fs::poll_events;
use crate::net::NET_CONDVAR;
use crate::net::port_table::{PortFd, accept_or_register, listen, promote};
use crate::net::tcp::{ConnectProgress, TCP, connect_progress, start_connect};
use crate::net::udp::UDP;
use crate::task::{
    block_current_and_run_next, current_process, current_task, current_trap_cx, schedule,
};
use crate::timer::{add_timer, get_time_ms};

/// Hard cap on how long sys_connect_tcp will wait for the handshake before
/// giving up. POSIX-equivalent: connect() with no SO_SNDTIMEO -- the
/// kernel imposes its own ceiling so a misbehaving peer can't hang the
/// caller forever. Apps that need a tighter deadline should layer their
/// own poll() on top once sys_poll lands.
const CONNECT_TIMEOUT_MS: usize = 5_000;

fn ipv4_from_u32(raw: u32) -> Ipv4Address {
    let bytes = raw.to_be_bytes();
    Ipv4Address::new(bytes[0], bytes[1], bytes[2], bytes[3])
}

// UDP "connect" -- in our API this just binds a local UDP socket and
// remembers the default destination.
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

// Outbound TCP connect with a real wall-clock deadline. smoltcp owns the
// SYN retransmit logic; we just poll its state machine until Established
// (success) or any other terminal state (failure / timeout).
pub fn sys_connect_tcp(raddr: u32, lport: u16, rport: u16) -> isize {
    let target = ipv4_from_u32(raddr);
    let handle = match start_connect(target, rport, lport) {
        Some(h) => h,
        None => return -1,
    };

    let deadline = get_time_ms() + CONNECT_TIMEOUT_MS;
    loop {
        match connect_progress(handle) {
            ConnectProgress::Established => break,
            ConnectProgress::Failed => {
                // smoltcp gave up (peer RST, address unreachable, etc.).
                // Drop the TCP wrapper will tear down the socket entry.
                let _ = TCP::new(handle, lport, rport);
                return -2;
            }
            ConnectProgress::Pending => {}
        }
        let now = get_time_ms();
        if now >= deadline {
            // Hand the (still-pending) socket to TCP so Drop's
            // close()/abort() can flush a RST out.
            let _ = TCP::new(handle, lport, rport);
            return -2;
        }
        // 100ms ticks bound the latency between "smoltcp transitioned to
        // Established" and "we noticed". The IRQ also signals NET_CONDVAR
        // on state change but we deliberately don't queue on the condvar
        // here -- combining add_timer with the condvar queue can fire
        // wakeup_task twice, which double-adds the task to the ready
        // queue. Pure timer-driven wait keeps the wakeup source single.
        let sleep_until = (now + 100).min(deadline);
        add_timer(sleep_until, current_task().unwrap());
        block_current_and_run_next();
    }

    let tcp = TCP::new(handle, lport, rport);
    let process = current_process();
    let mut inner = process.inner_exclusive_access();
    let fd = inner.alloc_fd();
    inner.fd_table[fd] = Some(Arc::new(tcp));
    fd as isize
}

// listen a port
pub fn sys_listen(port: u16) -> isize {
    match listen(port) {
        Some(port_index) => {
            let process = current_process();
            let mut inner = process.inner_exclusive_access();
            let fd = inner.alloc_fd();
            let port_fd = PortFd::new(port_index);
            inner.fd_table[fd] = Some(Arc::new(port_fd));

            // NOTICE: this returns the port_index, not the fd -- the user
            // side passes this to sys_accept (preserving the old ABI).
            port_index as isize
        }
        None => -1,
    }
}

/// Toggle non-blocking mode on a file descriptor. Returns 0 on success,
/// -1 if the fd is invalid. Read/write on a non-blocking fd that would
/// otherwise block returns `usize::MAX` (cast to -1 / EAGAIN by the
/// userspace wrapper).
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

/// Wait until the given fd is readable, writable, or errored, with a
/// millisecond deadline. Returns the bitmask of ready events, or 0 if the
/// timeout elapsed, or -1 if the fd is invalid. `timeout_ms < 0` means
/// "block forever".
pub fn sys_poll(fd: usize, events: u32, timeout_ms: isize) -> isize {
    let process = current_process();
    let inner = process.inner_exclusive_access();
    let f = match inner.fd_table.get(fd).and_then(|s| s.clone()) {
        Some(f) => f,
        None => return -1,
    };
    drop(inner);

    let deadline = if timeout_ms < 0 {
        usize::MAX
    } else {
        get_time_ms() + timeout_ms as usize
    };

    loop {
        let ready = f.poll() & (events | poll_events::POLLERR | poll_events::POLLHUP);
        if ready != 0 {
            return ready as isize;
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

// accept a tcp connection. Race-free wait via accept_or_register.
pub fn sys_accept(port_index: usize) -> isize {
    println!("accepting port {}", port_index);

    while let Some(task_cx_ptr) = accept_or_register(port_index, &NET_CONDVAR) {
        schedule(task_cx_ptr);
    }

    // Promote the (now-Established) listening socket into a client TCP fd
    // and install a fresh Listen socket in the slot so subsequent accepts
    // on the same port can match.
    let (client_handle, port) = match promote(port_index) {
        Some(v) => v,
        None => return -1,
    };
    let tcp = TCP::new(client_handle, port, 0);
    let process = current_process();
    let mut inner = process.inner_exclusive_access();
    let fd = inner.alloc_fd();
    inner.fd_table[fd] = Some(Arc::new(tcp));

    // Also stash the fd in the user's trap context return-value slot for
    // ABI compat -- the old implementation set it inside the IRQ-side
    // accept_connection and the syscall just returned it. Preserve that.
    let cx = current_trap_cx();
    cx.x[10] = fd;
    fd as isize
}
