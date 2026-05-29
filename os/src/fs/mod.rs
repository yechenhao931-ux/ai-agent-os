mod inode;
mod pipe;
mod stdio;

use crate::mm::UserBuffer;

pub trait File: Send + Sync {
    fn readable(&self) -> bool;
    fn writable(&self) -> bool;
    fn read(&self, buf: UserBuffer) -> usize;
    fn write(&self, buf: UserBuffer) -> usize;
}

pub use inode::{
    OpenFlags, ROOT_INODE, BIN_INODE, list_apps, mkdir_at, open_file, resolve_path,
};
pub use pipe::make_pipe;
pub use stdio::{Stdin, Stdout};
