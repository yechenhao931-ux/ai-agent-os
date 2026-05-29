#![no_std]
#![no_main]

#[macro_use]
extern crate user_lib;
extern crate alloc;

use alloc::string::String;
use user_lib::mkdir;

#[unsafe(no_mangle)]
pub fn main(argc: usize, argv: &[&str]) -> i32 {
    if argc < 2 {
        println!("usage: mkdir <dir> [dir ...]");
        return -1;
    }
    let mut rc = 0;
    for path in &argv[1..] {
        // syscall needs a NUL-terminated buffer
        let mut s = String::from(*path);
        s.push('\0');
        if mkdir(s.as_str()) != 0 {
            println!("mkdir: cannot create '{}'", path);
            rc = -1;
        }
    }
    rc
}
