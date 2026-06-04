mod inode;
mod pipe;
mod stdio;

use crate::mm::UserBuffer;

/// Bitset of "what would I be able to do right now without blocking"
/// returned by `File::poll`. Mirrors the POSIX poll() event bits.
pub mod poll_events {
    pub const POLLIN: u32 = 0x001;
    pub const POLLOUT: u32 = 0x004;
    pub const POLLERR: u32 = 0x008;
    pub const POLLHUP: u32 = 0x010;
}

pub trait File: Send + Sync {
    fn readable(&self) -> bool;
    fn writable(&self) -> bool;
    fn read(&self, buf: UserBuffer) -> usize;
    fn write(&self, buf: UserBuffer) -> usize;
    /// Cooked-mode line read: block until a full line is available, echoing
    /// characters and handling backspace as they arrive. Returns the number
    /// of bytes written into `buf` (not including the terminating newline),
    /// or `None` if this fd does not support cooked-mode reads.
    fn read_line(&self, _buf: UserBuffer) -> Option<usize> {
        None
    }
    /// Toggle non-blocking mode. Default: ignore (regular files / stdio
    /// have no notion of blocking).
    fn set_nonblocking(&self, _on: bool) {}
    /// Report which `poll_events` are currently true without waiting.
    /// Default: read & write always ready (matches stdio / regular files).
    fn poll(&self) -> u32 {
        poll_events::POLLIN | poll_events::POLLOUT
    }
}

pub use inode::{
    OpenFlags, ROOT_INODE, BIN_INODE, list_apps, mkdir_at, open_file, resolve_path,
};
pub use pipe::make_pipe;
pub use stdio::{Stdin, Stdin2, Stdout, Stdout2};
