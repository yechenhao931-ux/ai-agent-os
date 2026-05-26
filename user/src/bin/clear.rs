#![no_std]
#![no_main]

#[macro_use]
extern crate user_lib;

#[unsafe(no_mangle)]
pub fn main() -> i32 {
    // ANSI: erase entire screen + move cursor to (1,1)
    print!("\x1b[2J\x1b[H");
    0
}
