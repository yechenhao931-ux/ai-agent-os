#![no_std]
#![no_main]

#[macro_use]
extern crate user_lib;
#[macro_use]
extern crate alloc;

use user_lib::list_dir;

#[unsafe(no_mangle)]
pub fn main() -> i32 {
    let mut buf = vec![0u8; 4096];
    let n = list_dir(&mut buf);
    if n < 0 {
        println!("ls: kernel buffer too small or error ({})", n);
        return -1;
    }
    let s = core::str::from_utf8(&buf[..n as usize]).unwrap_or("<non-utf8>");
    if s.is_empty() {
        return 0;
    }
    for name in s.split('\n') {
        println!("{}", name);
    }
    0
}
