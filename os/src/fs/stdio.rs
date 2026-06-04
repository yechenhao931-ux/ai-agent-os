use super::File;
use crate::drivers::chardev::CharDevice;
use crate::drivers::chardev::{UART, UART2};
use crate::mm::UserBuffer;
use alloc::vec::Vec;

const LF: u8 = 0x0a;
const CR: u8 = 0x0d;
const BS: u8 = 0x08;
const DEL: u8 = 0x7f;

pub struct Stdin;
pub struct Stdout;
pub struct Stdin2;
pub struct Stdout2;

impl File for Stdin {
    fn readable(&self) -> bool {
        true
    }
    fn writable(&self) -> bool {
        false
    }
    fn read(&self, mut user_buf: UserBuffer) -> usize {
        assert_eq!(user_buf.len(), 1);
        //println!("before UART.read() in Stdin::read()");
        let ch = UART.read();
        unsafe {
            user_buf.buffers[0].as_mut_ptr().write_volatile(ch);
        }
        1
    }
    fn write(&self, _user_buf: UserBuffer) -> usize {
        panic!("Cannot write to stdin!");
    }
    /// Cooked-mode line read. Blocks reading bytes from UART, echoing each
    /// printable byte and processing backspace inline. Returns when the user
    /// hits Enter (LF or CR) or the buffer fills. The terminating newline is
    /// not written into `user_buf`.
    fn read_line(&self, user_buf: UserBuffer) -> Option<usize> {
        let cap = user_buf.len();
        let mut line: Vec<u8> = Vec::new();
        if cap == 0 {
            return Some(0);
        }
        loop {
            let ch = UART.read();
            match ch {
                LF | CR => {
                    UART.write(b'\r');
                    UART.write(b'\n');
                    break;
                }
                BS | DEL => {
                    if let Some(cells) = pop_last_utf8(&mut line) {
                        for _ in 0..cells {
                            UART.write(BS);
                            UART.write(b' ');
                            UART.write(BS);
                        }
                    }
                }
                _ => {
                    if line.len() < cap {
                        UART.write(ch);
                        line.push(ch);
                    }
                }
            }
        }
        // Copy `line` into `user_buf`. UserBuffer iterates byte-by-byte over
        // physical slices spanning page boundaries.
        let n = line.len();
        for (i, p) in user_buf.into_iter().enumerate() {
            if i >= n {
                break;
            }
            unsafe {
                p.write_volatile(line[i]);
            }
        }
        Some(n)
    }
}

/// Drop the trailing UTF-8 character from `buf`. Returns the visible cell
/// width that was removed (1 for ASCII / 2-byte sequences, 2 for 3+-byte
/// sequences which are CJK / emoji in practice).
fn pop_last_utf8(buf: &mut Vec<u8>) -> Option<usize> {
    if buf.is_empty() {
        return None;
    }
    let mut start = buf.len() - 1;
    while start > 0 && (buf[start] & 0b1100_0000) == 0b1000_0000 {
        start -= 1;
    }
    let bytes = buf.len() - start;
    buf.truncate(start);
    Some(if bytes >= 3 { 2 } else { 1 })
}

impl File for Stdout {
    fn readable(&self) -> bool {
        false
    }
    fn writable(&self) -> bool {
        true
    }
    fn read(&self, _user_buf: UserBuffer) -> usize {
        panic!("Cannot read from stdout!");
    }
    fn write(&self, user_buf: UserBuffer) -> usize {
        // Push raw bytes to the UART. We avoid `from_utf8(...).unwrap()`
        // because (a) the user may legitimately write non-UTF-8 bytes and
        // (b) a multi-byte UTF-8 char can straddle two buffers across a
        // page boundary, which would make per-buffer UTF-8 validation panic.
        for buffer in user_buf.buffers.iter() {
            for &b in buffer.iter() {
                UART.write(b);
            }
        }
        user_buf.len()
    }
}

impl File for Stdin2 {
    fn readable(&self) -> bool {
        true
    }
    fn writable(&self) -> bool {
        false
    }
    fn read(&self, mut user_buf: UserBuffer) -> usize {
        assert_eq!(user_buf.len(), 1);
        let ch = UART2.read();
        unsafe {
            user_buf.buffers[0].as_mut_ptr().write_volatile(ch);
        }
        1
    }
    fn write(&self, _user_buf: UserBuffer) -> usize {
        panic!("Cannot write to stdin!");
    }
    fn read_line(&self, user_buf: UserBuffer) -> Option<usize> {
        let cap = user_buf.len();
        let mut line: Vec<u8> = Vec::new();
        if cap == 0 {
            return Some(0);
        }
        loop {
            let ch = UART2.read();
            match ch {
                LF | CR => {
                    UART2.write(b'\r');
                    UART2.write(b'\n');
                    break;
                }
                BS | DEL => {
                    if let Some(cells) = pop_last_utf8(&mut line) {
                        for _ in 0..cells {
                            UART2.write(BS);
                            UART2.write(b' ');
                            UART2.write(BS);
                        }
                    }
                }
                _ => {
                    if line.len() < cap {
                        UART2.write(ch);
                        line.push(ch);
                    }
                }
            }
        }
        let n = line.len();
        for (i, p) in user_buf.into_iter().enumerate() {
            if i >= n {
                break;
            }
            unsafe {
                p.write_volatile(line[i]);
            }
        }
        Some(n)
    }
}

impl File for Stdout2 {
    fn readable(&self) -> bool {
        false
    }
    fn writable(&self) -> bool {
        true
    }
    fn read(&self, _user_buf: UserBuffer) -> usize {
        panic!("Cannot read from stdout!");
    }
    fn write(&self, user_buf: UserBuffer) -> usize {
        for buffer in user_buf.buffers.iter() {
            for &b in buffer.iter() {
                UART2.write(b);
            }
        }
        user_buf.len()
    }
}
