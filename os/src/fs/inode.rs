use super::File;
use crate::drivers::BLOCK_DEVICE;
use crate::mm::UserBuffer;
use crate::sync::UPIntrFreeCell;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use bitflags::*;
use easy_fs::{EasyFileSystem, Inode};
use lazy_static::*;

pub struct OSInode {
    readable: bool,
    writable: bool,
    inner: UPIntrFreeCell<OSInodeInner>,
}

pub struct OSInodeInner {
    offset: usize,
    inode: Arc<Inode>,
}

impl OSInode {
    pub fn new(readable: bool, writable: bool, inode: Arc<Inode>) -> Self {
        Self {
            readable,
            writable,
            inner: unsafe { UPIntrFreeCell::new(OSInodeInner { offset: 0, inode }) },
        }
    }
    pub fn read_all(&self) -> Vec<u8> {
        let mut inner = self.inner.exclusive_access();
        let mut buffer = [0u8; 512];
        let mut v: Vec<u8> = Vec::new();
        loop {
            let len = inner.inode.read_at(inner.offset, &mut buffer);
            if len == 0 {
                break;
            }
            inner.offset += len;
            v.extend_from_slice(&buffer[..len]);
        }
        v
    }
}

lazy_static! {
    pub static ref ROOT_INODE: Arc<Inode> = {
        let efs = EasyFileSystem::open(BLOCK_DEVICE.clone());
        Arc::new(EasyFileSystem::root_inode(&efs))
    };

    pub static ref BIN_INODE: Arc<Inode> = {
        let efs = EasyFileSystem::open(BLOCK_DEVICE.clone());
        Arc::new(EasyFileSystem::bin_inode(&efs))
    };
}

pub fn list_apps() {
    println!("/**** APPS ****");
    for app in ROOT_INODE.ls() {
        println!("{}", app);
    }
    println!("**************/")
}

bitflags! {
    pub struct OpenFlags: u32 {
        const RDONLY = 0;
        const WRONLY = 1 << 0;
        const RDWR = 1 << 1;
        const CREATE = 1 << 9;
        const TRUNC = 1 << 10;
    }
}

impl OpenFlags {
    /// Do not check validity for simplicity
    /// Return (readable, writable)
    pub fn read_write(&self) -> (bool, bool) {
        if self.is_empty() {
            (true, false)
        } else if self.contains(Self::WRONLY) {
            (false, true)
        } else {
            (true, true)
        }
    }
}

/// Resolve `path` (absolute starts with `/`, otherwise relative to `cwd`).
/// Returns the target inode, or None on any missing segment.
pub fn resolve_path(cwd: &Arc<Inode>, path: &str) -> Option<Arc<Inode>> {
    let start = if path.starts_with('/') {
        ROOT_INODE.clone()
    } else {
        cwd.clone()
    };
    // empty / "/" -> the start itself
    if path.split('/').all(|s| s.is_empty()) {
        return Some(start);
    }
    start.find_path(path)
}

/// Split `path` into (parent_dir_inode, last_segment_name) used by
/// CREATE-style operations (`open` w/ CREATE, `mkdir`). Returns None if any
/// intermediate directory is missing or the path is empty.
pub fn resolve_parent(cwd: &Arc<Inode>, path: &str) -> Option<(Arc<Inode>, String)> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return None;
    }
    let start = if path.starts_with('/') {
        ROOT_INODE.clone()
    } else {
        cwd.clone()
    };
    let (last, rest) = segments.split_last().unwrap();
    let parent = if rest.is_empty() {
        start
    } else {
        // rejoin without leading slash; find_path treats absolute & relative the same
        let mut joined = String::new();
        for (i, seg) in rest.iter().enumerate() {
            if i > 0 {
                joined.push('/');
            }
            joined.push_str(seg);
        }
        start.find_path(&joined)?
    };
    Some((parent, String::from(*last)))
}

pub fn open_file(cwd: &Arc<Inode>, path: &str, flags: OpenFlags) -> Option<Arc<OSInode>> {
    let (readable, writable) = flags.read_write();
    if flags.contains(OpenFlags::CREATE) {
        let (parent, name) = resolve_parent(cwd, path)?;
        if let Some(inode) = parent.find(&name) {
            // existing file: truncate
            inode.clear();
            Some(Arc::new(OSInode::new(readable, writable, inode)))
        } else {
            parent
                .create(&name)
                .map(|inode| Arc::new(OSInode::new(readable, writable, inode)))
        }
    } else {
        resolve_path(cwd, path).map(|inode| {
            if flags.contains(OpenFlags::TRUNC) {
                inode.clear();
            }
            Arc::new(OSInode::new(readable, writable, inode))
        })
    }
}

/// Create a directory at `path`. Parent must exist; final component must not.
/// Returns the new directory inode, or None on failure.
pub fn mkdir_at(cwd: &Arc<Inode>, path: &str) -> Option<Arc<Inode>> {
    let (parent, name) = resolve_parent(cwd, path)?;
    if parent.find(&name).is_some() {
        return None;
    }
    parent.create_dir(&name)
}

impl File for OSInode {
    fn readable(&self) -> bool {
        self.readable
    }
    fn writable(&self) -> bool {
        self.writable
    }
    fn read(&self, mut buf: UserBuffer) -> usize {
        let mut inner = self.inner.exclusive_access();
        let mut total_read_size = 0usize;
        for slice in buf.buffers.iter_mut() {
            let read_size = inner.inode.read_at(inner.offset, *slice);
            if read_size == 0 {
                break;
            }
            inner.offset += read_size;
            total_read_size += read_size;
        }
        total_read_size
    }
    fn write(&self, buf: UserBuffer) -> usize {
        let mut inner = self.inner.exclusive_access();
        let mut total_write_size = 0usize;
        for slice in buf.buffers.iter() {
            let write_size = inner.inode.write_at(inner.offset, *slice);
            assert_eq!(write_size, slice.len());
            inner.offset += write_size;
            total_write_size += write_size;
        }
        total_write_size
    }
}
