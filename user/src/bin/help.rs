#![no_std]
#![no_main]

#[macro_use]
extern crate user_lib;

#[unsafe(no_mangle)]
pub fn main() -> i32 {
    println!("rCore basic commands:");
    println!("  ls            list files in fs.img root directory");
    println!("  ps            list live processes (pid/state/threads)");
    println!("  cat <file>    print file contents");
    println!("  echo <args>   print arguments");
    println!("  clear         clear the screen");
    println!("  sleep <ms>    sleep for given milliseconds");
    println!("  print_interleave [n]  fork n writers with long println lines");
    println!("  help          show this help");
    println!("");
    println!("Agent-OS demos:");
    println!("  agent_demo    local agent loop demo with kernel-backed tools");
    println!("  agent_fleet   launch multiple simulated agent processes");
    println!("  agent_node    udp agent node (pair with host agent_sim.py)");
    println!("  udp           one-shot udp ping/reply test");
    0
}
