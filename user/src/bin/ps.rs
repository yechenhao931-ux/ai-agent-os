#![no_std]
#![no_main]

#[macro_use]
extern crate user_lib;
#[macro_use]
extern crate alloc;

use user_lib::list_process;

#[unsafe(no_mangle)]
pub fn main() -> i32 {
    let mut buf = vec![0u8; 4096];
    let n = list_process(&mut buf);
    if n < 0 {
        println!("ps: kernel buffer too small or error ({})", n);
        return -1;
    }
    let s = core::str::from_utf8(&buf[..n as usize]).unwrap_or("<non-utf8>");
    println!("{:<6} {:<8} {:>7}", "PID", "STATE", "THREADS");
    if s.is_empty() {
        return 0;
    }
    for line in s.split('\n') {
        let mut pid = "";
        let mut state = "";
        let mut threads = "";
        for kv in line.split(' ') {
            if let Some((k, v)) = kv.split_once('=') {
                match k {
                    "pid" => pid = v,
                    "state" => state = v,
                    "threads" => threads = v,
                    _ => {}
                }
            }
        }
        println!("{:<6} {:<8} {:>7}", pid, state, threads);
    }
    0
}
