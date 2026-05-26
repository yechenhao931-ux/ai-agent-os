#![no_std]
#![no_main]

#[macro_use]
extern crate user_lib;

#[unsafe(no_mangle)]
pub fn main(argc: usize, argv: &[&str]) -> i32 {
    // argv[0] is the program name; skip it.
    for i in 1..argc {
        if i > 1 {
            print!(" ");
        }
        print!("{}", argv[i]);
    }
    println!("");
    0
}
