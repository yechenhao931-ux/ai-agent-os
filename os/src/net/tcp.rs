use alloc::vec;
use core::sync::atomic::{AtomicBool, Ordering};

use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use smoltcp::wire::{IpAddress, IpEndpoint, Ipv4Address};

use crate::fs::{File, poll_events};
use crate::task::schedule;

use super::NET_CONDVAR;
use super::iface::{
    NET_IFACE, NetIface, add_tcp_socket, poll_now, remove_socket, with_tcp_socket,
};

/// User-facing TCP file descriptor. Just a thin wrapper around a smoltcp
/// SocketHandle plus the local/remote endpoint info we still need for
/// diagnostics and Drop.
pub struct TCP {
    pub handle: SocketHandle,
    pub lport: u16,
    pub rport: u16,
    nonblocking: AtomicBool,
}

impl TCP {
    pub fn new(handle: SocketHandle, lport: u16, rport: u16) -> Self {
        Self {
            handle,
            lport,
            rport,
            nonblocking: AtomicBool::new(false),
        }
    }

    fn is_nonblocking(&self) -> bool {
        self.nonblocking.load(Ordering::Acquire)
    }
}

/// Allocate a fresh TcpSocket, ask smoltcp to start a connect(), and return
/// the handle. Caller is responsible for polling until the socket reaches
/// `State::Established` (or surfaces an error). Returns `None` if the
/// connect() call itself was rejected (e.g. bad address).
pub fn start_connect(
    remote_ip: Ipv4Address,
    remote_port: u16,
    local_port: u16,
) -> Option<SocketHandle> {
    let handle = add_tcp_socket();
    let ok = NET_IFACE.exclusive_session(|net: &mut NetIface| {
        let sock = net.sockets.get_mut::<tcp::Socket>(handle);
        let remote = IpEndpoint::new(IpAddress::Ipv4(remote_ip), remote_port);
        sock.connect(net.iface.context(), remote, local_port).is_ok()
    });
    if !ok {
        remove_socket(handle);
        return None;
    }
    // Kick the iface so the SYN actually leaves the building.
    poll_now();
    Some(handle)
}

/// Snapshot of a TCP socket's progress towards Established. Used by the
/// connect-side wait loop to disambiguate "still working", "done",
/// "peer refused".
pub enum ConnectProgress {
    Pending,
    Established,
    Failed,
}

pub fn connect_progress(handle: SocketHandle) -> ConnectProgress {
    with_tcp_socket(handle, |sock| match sock.state() {
        tcp::State::Established => ConnectProgress::Established,
        tcp::State::SynSent | tcp::State::SynReceived => ConnectProgress::Pending,
        // Anything past Established but not yet Closed counts as "we
        // ended up connected, just briefly" -- but for connect() we
        // treat anything other than Established as a failure.
        tcp::State::Closed
        | tcp::State::TimeWait
        | tcp::State::Closing
        | tcp::State::FinWait1
        | tcp::State::FinWait2
        | tcp::State::CloseWait
        | tcp::State::LastAck
        | tcp::State::Listen => ConnectProgress::Failed,
    })
}

impl File for TCP {
    fn readable(&self) -> bool {
        true
    }

    fn writable(&self) -> bool {
        true
    }

    fn set_nonblocking(&self, on: bool) {
        self.nonblocking.store(on, Ordering::Release);
    }

    fn poll(&self) -> u32 {
        let mut ev = 0;
        NET_IFACE.exclusive_session(|net: &mut NetIface| {
            let sock = net.sockets.get_mut::<tcp::Socket>(self.handle);
            if sock.can_recv() {
                ev |= poll_events::POLLIN;
            }
            if sock.can_send() {
                ev |= poll_events::POLLOUT;
            }
            if !sock.may_recv() && !sock.can_recv() {
                ev |= poll_events::POLLHUP;
            }
            if matches!(sock.state(), tcp::State::Closed | tcp::State::TimeWait) {
                ev |= poll_events::POLLERR;
            }
        });
        ev
    }

    fn read(&self, mut buf: crate::mm::UserBuffer) -> usize {
        loop {
            let action = NET_IFACE.exclusive_session(|net: &mut NetIface| {
                let sock = net.sockets.get_mut::<tcp::Socket>(self.handle);
                if sock.can_recv() {
                    // Slow path: linearize the user buffer chunks and copy
                    // out of smoltcp's ring. The ring already holds in-order,
                    // duplicate-suppressed bytes -- nothing TCP-protocol-y
                    // to worry about up here.
                    let total: usize = buf.buffers.iter().map(|b| b.len()).sum();
                    let mut scratch = vec![0u8; total];
                    match sock.recv_slice(&mut scratch) {
                        Ok(n) => {
                            let mut left = 0;
                            for chunk in buf.buffers.iter_mut() {
                                if left >= n {
                                    break;
                                }
                                let copy = chunk.len().min(n - left);
                                chunk[..copy].copy_from_slice(&scratch[left..left + copy]);
                                left += copy;
                            }
                            ReadAction::Got(n)
                        }
                        Err(_) => ReadAction::Eof,
                    }
                } else if !sock.may_recv() {
                    // Peer closed write half (their FIN arrived) and we've
                    // drained everything they sent -- standard EOF.
                    ReadAction::Eof
                } else if self.is_nonblocking() {
                    ReadAction::WouldBlock
                } else {
                    ReadAction::Block(NET_CONDVAR.wait_no_sched())
                }
            });
            match action {
                ReadAction::Got(n) => {
                    poll_now();
                    return n;
                }
                ReadAction::Eof => return 0,
                ReadAction::WouldBlock => return usize::MAX, // sentinel; user side translates to EAGAIN
                ReadAction::Block(ptr) => schedule(ptr),
            }
        }
    }

    fn write(&self, buf: crate::mm::UserBuffer) -> usize {
        // Flatten user chunks once; smoltcp wants a contiguous &[u8] anyway.
        let mut data = vec![0u8; buf.len()];
        let mut left = 0;
        for chunk in buf.buffers.iter() {
            data[left..left + chunk.len()].copy_from_slice(chunk);
            left += chunk.len();
        }
        let total = data.len();
        let mut sent = 0;

        // smoltcp send_slice returns the number of bytes actually accepted
        // into the tx ring (limited by ring space). Loop until the whole
        // message is buffered, blocking on NET_CONDVAR when the ring fills.
        while sent < total {
            let action = NET_IFACE.exclusive_session(|net: &mut NetIface| {
                let sock = net.sockets.get_mut::<tcp::Socket>(self.handle);
                if !sock.may_send() {
                    return WriteAction::Done;
                }
                if sock.can_send() {
                    let n = sock.send_slice(&data[sent..]).unwrap_or(0);
                    if n > 0 {
                        return WriteAction::Sent(n);
                    }
                }
                if self.is_nonblocking() && sent == 0 {
                    return WriteAction::WouldBlock;
                }
                if self.is_nonblocking() {
                    // Partial write already happened; return what we got
                    // instead of blocking. Matches POSIX SO_NONBLOCK semantics.
                    return WriteAction::Done;
                }
                WriteAction::Block(NET_CONDVAR.wait_no_sched())
            });
            match action {
                WriteAction::Sent(n) => {
                    sent += n;
                    poll_now();
                }
                WriteAction::Block(ptr) => schedule(ptr),
                WriteAction::Done => break,
                WriteAction::WouldBlock => return usize::MAX, // sentinel for EAGAIN
            }
        }
        sent
    }
}

enum ReadAction {
    Got(usize),
    Eof,
    WouldBlock,
    Block(*mut crate::task::TaskContext),
}

enum WriteAction {
    Sent(usize),
    Block(*mut crate::task::TaskContext),
    Done,
    WouldBlock,
}

impl Drop for TCP {
    fn drop(&mut self) {
        // Graceful FIN. smoltcp will complete the four-way handshake on
        // subsequent poll() calls (which the IRQ handler / timer tick keep
        // running) without our process needing to stick around.
        NET_IFACE.exclusive_session(|net: &mut NetIface| {
            let sock = net.sockets.get_mut::<tcp::Socket>(self.handle);
            sock.close();
        });
        poll_now();
        // Free the socket entry. smoltcp drops any remaining buffers; if
        // the peer sends data after this it just won't have anywhere to go
        // (their ACK will surface as a RST, which is fine).
        remove_socket(self.handle);
        // Suppress unused-field warnings on lport/rport without keeping
        // their names alive elsewhere.
        let _ = (self.lport, self.rport);
    }
}
