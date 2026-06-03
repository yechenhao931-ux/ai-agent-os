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

/// Toggle non-blocking mode on a TCP/UDP fd. While non-blocking, `read`/
/// `write` return `usize::MAX` (cast to -1 by user wrappers as needed)
/// instead of sleeping when the underlying socket would block.
pub fn set_nonblocking(fd: usize, on: bool) -> isize {
    sys_set_nonblocking(fd, on)
}

/// Block (up to `timeout_ms`) until `fd` becomes ready for any of the
/// requested events. Returns the bitmask of events that are now true,
/// 0 on timeout, -1 on error. `timeout_ms < 0` means block forever.
pub fn poll(fd: usize, events: u32, timeout_ms: i32) -> isize {
    sys_poll(fd, events, timeout_ms)
}
