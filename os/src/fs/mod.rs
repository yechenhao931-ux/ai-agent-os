mod inode;
mod pipe;
mod stdio;

use crate::mm::UserBuffer;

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
}

pub use inode::{
    OpenFlags, ROOT_INODE, BIN_INODE, list_apps, mkdir_at, open_file, resolve_path,
};
pub use pipe::make_pipe;
pub use stdio::{Stdin, Stdout};
