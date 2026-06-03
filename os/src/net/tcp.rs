use alloc::sync::Arc;
use alloc::vec;
use core::sync::atomic::{AtomicBool, Ordering};

use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use smoltcp::wire::{IpAddress, IpEndpoint, Ipv4Address};

use crate::fs::File;
use crate::sync::Condvar;
use crate::task::schedule;

use super::iface::{
    NET_IFACE, NetIface, add_tcp_socket, poll_now, remove_socket, tcp_ready, with_tcp_socket,
};

/// User-facing TCP file descriptor. Each fd carries its own per-socket
/// `condvar` so packet arrival for socket A doesn't wake every reader on
/// socket B.
pub struct TCP {
    pub handle: SocketHandle,
    pub lport: u16,
    pub rport: u16,
    pub condvar: Arc<Condvar>,
    nonblocking: AtomicBool,
}

impl TCP {
    pub fn new(handle: SocketHandle, lport: u16, rport: u16, condvar: Arc<Condvar>) -> Self {
        Self {
            handle,
            lport,
            rport,
            condvar,
            nonblocking: AtomicBool::new(false),
        }
    }

    fn is_nonblocking(&self) -> bool {
        self.nonblocking.load(Ordering::Acquire)
    }
}

/// Allocate a fresh TcpSocket, kick off connect(), return both its handle
/// and its per-socket condvar so the caller can sleep on it while the
/// handshake runs.
pub fn start_connect(
    remote_ip: Ipv4Address,
    remote_port: u16,
    local_port: u16,
) -> Option<(SocketHandle, Arc<Condvar>)> {
    let (handle, condvar) = add_tcp_socket();
    let ok = NET_IFACE.exclusive_session(|net: &mut NetIface| {
        let sock = net.sockets.get_mut::<tcp::Socket>(handle);
        let remote = IpEndpoint::new(IpAddress::Ipv4(remote_ip), remote_port);
        sock.connect(net.iface.context(), remote, local_port).is_ok()
    });
    if !ok {
        remove_socket(handle);
        return None;
    }
    poll_now();
    Some((handle, condvar))
}

pub enum ConnectProgress {
    Pending,
    Established,
    Failed,
}

pub fn connect_progress(handle: SocketHandle) -> ConnectProgress {
    with_tcp_socket(handle, |sock| match sock.state() {
        tcp::State::Established => ConnectProgress::Established,
        tcp::State::SynSent | tcp::State::SynReceived => ConnectProgress::Pending,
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
        NET_IFACE.exclusive_session(|net: &mut NetIface| {
            tcp_ready(net.sockets.get::<tcp::Socket>(self.handle))
        })
    }

    fn read(&self, mut buf: crate::mm::UserBuffer) -> usize {
        loop {
            let action = NET_IFACE.exclusive_session(|net: &mut NetIface| {
                let sock = net.sockets.get_mut::<tcp::Socket>(self.handle);
                if sock.can_recv() {
                    let total: usize = buf.buffers.iter().map(|b| b.len()).sum();
                    let mut scratch = vec![0u8; total];
                    match sock.recv_slice(&mut scratch) {
                        Ok(n) => {
                            // Reset the cached readiness so the next round
                            // of new data wakes us again rather than being
                            // suppressed as "still ready".
                            if let Some(w) = net.wakers.get_mut(&self.handle) {
                                w.last_ready = tcp_ready(sock);
                            }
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
                    ReadAction::Eof
                } else if self.is_nonblocking() {
                    ReadAction::WouldBlock
                } else {
                    // Hold NET_IFACE lock across queueing so an IRQ can't
                    // signal between our readiness check and our enqueue.
                    ReadAction::Block(self.condvar.wait_no_sched())
                }
            });
            match action {
                ReadAction::Got(n) => {
                    poll_now();
                    return n;
                }
                ReadAction::Eof => return 0,
                ReadAction::WouldBlock => return usize::MAX,
                ReadAction::Block(ptr) => schedule(ptr),
            }
        }
    }

    fn write(&self, buf: crate::mm::UserBuffer) -> usize {
        let mut data = vec![0u8; buf.len()];
        let mut left = 0;
        for chunk in buf.buffers.iter() {
            data[left..left + chunk.len()].copy_from_slice(chunk);
            left += chunk.len();
        }
        let total = data.len();
        let mut sent = 0;

        while sent < total {
            let action = NET_IFACE.exclusive_session(|net: &mut NetIface| {
                let sock = net.sockets.get_mut::<tcp::Socket>(self.handle);
                if !sock.may_send() {
                    return WriteAction::Done;
                }
                if sock.can_send() {
                    let n = sock.send_slice(&data[sent..]).unwrap_or(0);
                    if n > 0 {
                        if let Some(w) = net.wakers.get_mut(&self.handle) {
                            w.last_ready = tcp_ready(sock);
                        }
                        return WriteAction::Sent(n);
                    }
                }
                if self.is_nonblocking() {
                    return if sent == 0 {
                        WriteAction::WouldBlock
                    } else {
                        WriteAction::Done
                    };
                }
                WriteAction::Block(self.condvar.wait_no_sched())
            });
            match action {
                WriteAction::Sent(n) => {
                    sent += n;
                    poll_now();
                }
                WriteAction::Block(ptr) => schedule(ptr),
                WriteAction::Done => break,
                WriteAction::WouldBlock => return usize::MAX,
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
        NET_IFACE.exclusive_session(|net: &mut NetIface| {
            let sock = net.sockets.get_mut::<tcp::Socket>(self.handle);
            sock.close();
        });
        poll_now();
        remove_socket(self.handle);
        let _ = (self.lport, self.rport);
    }
}
