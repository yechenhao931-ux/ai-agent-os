use crate::fs::{OpenFlags, make_pipe, mkdir_at, open_file, resolve_path};
use crate::mm::{UserBuffer, translated_byte_buffer, translated_refmut, translated_str};
use crate::task::{current_process, current_user_token};
use alloc::string::String;
use alloc::sync::Arc;

pub fn sys_write(fd: usize, buf: *const u8, len: usize) -> isize {
    let token = current_user_token();
    let process = current_process();
    let inner = process.inner_exclusive_access();
    if fd >= inner.fd_table.len() {
        return -1;
    }
    if let Some(file) = &inner.fd_table[fd] {
        if !file.writable() {
            return -1;
        }
        let file = file.clone();
        // release current task TCB manually to avoid multi-borrow
        drop(inner);
        file.write(UserBuffer::new(translated_byte_buffer(token, buf, len))) as isize
    } else {
        -1
    }
}

pub fn sys_read(fd: usize, buf: *const u8, len: usize) -> isize {
    let token = current_user_token();
    let process = current_process();
    let inner = process.inner_exclusive_access();
    if fd >= inner.fd_table.len() {
        return -1;
    }
    if let Some(file) = &inner.fd_table[fd] {
        let file = file.clone();
        if !file.readable() {
            return -1;
        }
        // release current task TCB manually to avoid multi-borrow
        drop(inner);
        file.read(UserBuffer::new(translated_byte_buffer(token, buf, len))) as isize
    } else {
        -1
    }
}

/// Cooked-mode line read. Only fds whose backing file overrides
/// `File::read_line` (i.e. Stdin) succeed; others return -1.
pub fn sys_read_line(fd: usize, buf: *mut u8, len: usize) -> isize {
    let token = current_user_token();
    let process = current_process();
    let inner = process.inner_exclusive_access();
    if fd >= inner.fd_table.len() {
        return -1;
    }
    if let Some(file) = &inner.fd_table[fd] {
        let file = file.clone();
        if !file.readable() {
            return -1;
        }
        drop(inner);
        let ub = UserBuffer::new(translated_byte_buffer(token, buf as *const u8, len));
        match file.read_line(ub) {
            Some(n) => n as isize,
            None => -1,
        }
    } else {
        -1
    }
}

pub fn sys_open(path: *const u8, flags: u32) -> isize {
    let process = current_process();
    let token = current_user_token();
    let path = translated_str(token, path);
    let cwd = process.inner_exclusive_access().cwd.clone();
    if let Some(inode) = open_file(&cwd, path.as_str(), OpenFlags::from_bits(flags).unwrap()) {
        let mut inner = process.inner_exclusive_access();
        let fd = inner.alloc_fd();
        inner.fd_table[fd] = Some(inode);
        fd as isize
    } else {
        -1
    }
}

pub fn sys_chdir(path: *const u8) -> isize {
    let process = current_process();
    let token = current_user_token();
    let path = translated_str(token, path);
    let cwd = process.inner_exclusive_access().cwd.clone();
    match resolve_path(&cwd, path.as_str()) {
        Some(inode) if inode.is_dir() => {
            process.inner_exclusive_access().cwd = inode;
            0
        }
        _ => -1,
    }
}

pub fn sys_mkdir(path: *const u8) -> isize {
    let process = current_process();
    let token = current_user_token();
    let path = translated_str(token, path);
    let cwd = process.inner_exclusive_access().cwd.clone();
    if mkdir_at(&cwd, path.as_str()).is_some() {
        0
    } else {
        -1
    }
}

pub fn sys_close(fd: usize) -> isize {
    let process = current_process();
    let mut inner = process.inner_exclusive_access();
    if fd >= inner.fd_table.len() {
        return -1;
    }
    if inner.fd_table[fd].is_none() {
        return -1;
    }
    inner.fd_table[fd].take();
    0
}

pub fn sys_pipe(pipe: *mut usize) -> isize {
    let process = current_process();
    let token = current_user_token();
    let mut inner = process.inner_exclusive_access();
    let (pipe_read, pipe_write) = make_pipe();
    let read_fd = inner.alloc_fd();
    inner.fd_table[read_fd] = Some(pipe_read);
    let write_fd = inner.alloc_fd();
    inner.fd_table[write_fd] = Some(pipe_write);
    *translated_refmut(token, pipe) = read_fd;
    *translated_refmut(token, unsafe { pipe.add(1) }) = write_fd;
    0
}

/// Write a `\n`-separated list of root-directory entries into the user buffer.
/// Returns the number of bytes written on success, or -1 if the buffer is
/// too small to hold the full listing.
pub fn sys_list_dir(buf: *mut u8, len: usize) -> isize {
    let process = current_process();
    let cwd = process.inner_exclusive_access().cwd.clone();
    let entries = cwd.ls();
    let mut s = String::new();
    for (i, name) in entries.iter().enumerate() {
        if i > 0 {
            s.push('\n');
        }
        s.push_str(name);
    }
    let bytes = s.as_bytes();
    if bytes.len() > len {
        return -1;
    }
    let token = current_user_token();
    let mut ub = UserBuffer::new(translated_byte_buffer(token, buf, bytes.len()));
    let mut written = 0;
    for slice in ub.buffers.iter_mut() {
        let take = slice.len().min(bytes.len() - written);
        slice[..take].copy_from_slice(&bytes[written..written + take]);
        written += take;
    }
    written as isize
}

pub fn sys_dup(fd: usize) -> isize {
    let process = current_process();
    let mut inner = process.inner_exclusive_access();
    if fd >= inner.fd_table.len() {
        return -1;
    }
    if inner.fd_table[fd].is_none() {
        return -1;
    }
    let new_fd = inner.alloc_fd();
    inner.fd_table[new_fd] = Some(Arc::clone(inner.fd_table[fd].as_ref().unwrap()));
    new_fd as isize
}
