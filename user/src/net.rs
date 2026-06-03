use super::*;

pub fn connect(ip: u32, sport: u16, dport: u16) -> isize {
    sys_connect(ip, sport, dport)
}

pub fn connect_tcp(ip: u32, sport: u16, dport: u16) -> isize {
    sys_connect_tcp(ip, sport, dport)
}

pub fn listen(sport: u16) -> isize {
    sys_listen(sport)
}

pub fn accept(socket_fd: usize) -> isize {
    sys_accept(socket_fd)
}

/// POSIX poll() event bits, exposed so callers can pass them into
/// `poll()` without re-defining the constants.
pub mod poll_events {
    pub const POLLIN: u32 = 0x001;
    pub const POLLOUT: u32 = 0x004;
    pub const POLLERR: u32 = 0x008;
    pub const POLLHUP: u32 = 0x010;
}

/// One entry of the POSIX `pollfd[]` array. `events` is set by the
/// caller; `revents` is filled in by the kernel before `poll()` returns.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PollFd {
    pub fd: i32,
    pub events: u32,
    pub revents: u32,
}

/// Toggle non-blocking mode on a TCP/UDP fd. While non-blocking, `read`/
/// `write` return `usize::MAX` (cast to -1 by user wrappers as needed)
/// instead of sleeping when the underlying socket would block.
pub fn set_nonblocking(fd: usize, on: bool) -> isize {
    sys_set_nonblocking(fd, on)
}

/// Block (up to `timeout_ms`) until any of the supplied `PollFd` entries
/// becomes ready. Each entry's `revents` is overwritten in place with the
/// bitmask of events that fired (always includes POLLERR/POLLHUP, even if
/// the caller didn't request them). Returns the number of entries with a
/// non-zero `revents`, 0 on timeout, or -1 on error. `timeout_ms < 0`
/// means block forever.
pub fn poll(fds: &mut [PollFd], timeout_ms: i32) -> isize {
    sys_poll(fds.as_mut_ptr() as usize, fds.len(), timeout_ms)
}

/// Single-fd convenience over `poll()`: just check one fd with an
/// event mask and timeout, return its `revents`.
pub fn poll_one(fd: usize, events: u32, timeout_ms: i32) -> u32 {
    let mut pf = [PollFd {
        fd: fd as i32,
        events,
        revents: 0,
    }];
    let r = poll(&mut pf, timeout_ms);
    if r > 0 { pf[0].revents } else { 0 }
}
