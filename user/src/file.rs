use super::*;

bitflags! {
    pub struct OpenFlags: u32 {
        const RDONLY = 0;
        const WRONLY = 1 << 0;
        const RDWR = 1 << 1;
        const CREATE = 1 << 9;
        const TRUNC = 1 << 10;
    }
}

pub fn dup(fd: usize) -> isize {
    sys_dup(fd)
}
pub fn open(path: &str, flags: OpenFlags) -> isize {
    sys_open(path, flags.bits)
}
pub fn close(fd: usize) -> isize {
    sys_close(fd)
}
pub fn pipe(pipe_fd: &mut [usize]) -> isize {
    sys_pipe(pipe_fd)
}
pub fn read(fd: usize, buf: &mut [u8]) -> isize {
    sys_read(fd, buf)
}
/// Cooked-mode line read. On stdin, blocks until the user hits Enter,
/// echoing characters and handling backspace inside the kernel. Returns the
/// number of bytes placed in `buf` (no trailing newline), or -1 if `fd` does
/// not support cooked reads.
pub fn read_line(fd: usize, buf: &mut [u8]) -> isize {
    sys_read_line(fd, buf)
}
pub fn write(fd: usize, buf: &[u8]) -> isize {
    sys_write(fd, buf)
}
pub fn list_dir(buf: &mut [u8]) -> isize {
    sys_list_dir(buf)
}
pub fn chdir(path: &str) -> isize {
    // syscall reads up to a NUL byte, so callers must pass a NUL-terminated str.
    sys_chdir(path)
}
pub fn mkdir(path: &str) -> isize {
    sys_mkdir(path)
}
pub fn list_process(buf: &mut [u8]) -> isize {
    sys_list_process(buf)
}
