#![no_std]
#![no_main]

#[macro_use]
extern crate user_lib;
#[macro_use]
extern crate alloc;

use alloc::string::{String, ToString};
use user_lib::{connect, get_time, getpid, read, write};

// QEMU user-net gateway: 10.0.2.2 (host)
const HOST_IP: u32 = (10 << 24) | (0 << 16) | (2 << 8) | 2;
const LOCAL_PORT: u16 = 2000; // matches Makefile hostfwd udp::6200-:2000
const HOST_PORT: u16 = 26099; // where host agent_sim.py binds

#[unsafe(no_mangle)]
pub fn main() -> i32 {
    println!("[agent_node] starting, pid={}", getpid());

    let fd = connect(HOST_IP, LOCAL_PORT, HOST_PORT);
    if fd < 0 {
        println!("[agent_node] connect failed: {}", fd);
        return -1;
    }
    let fd = fd as usize;
    println!("[agent_node] connected to host:{}, fd={}", HOST_PORT, fd);

    let hello = b"op=hello\nnode=rcore-1\n";
    write(fd, hello);
    println!("[agent_node] sent register");

    let mut rxbuf = vec![0u8; 1024];
    loop {
        let n = read(fd, &mut rxbuf);
        if n <= 0 {
            println!("[agent_node] read err {}, exit", n);
            break;
        }
        let msg = match core::str::from_utf8(&rxbuf[..n as usize]) {
            Ok(s) => s,
            Err(_) => {
                println!("[agent_node] non-utf8 packet, skip");
                continue;
            }
        };
        println!("[agent_node] <<< {}", msg.trim_end());

        let reply = handle(msg);
        println!("[agent_node] >>> {}", reply.trim_end());
        write(fd, reply.as_bytes());
    }
    0
}

fn handle(msg: &str) -> String {
    let mut op = "";
    let mut id = "0";
    let mut tool = "";
    let mut arg = "";
    for line in msg.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            match k {
                "op" => op = v,
                "id" => id = v,
                "tool" => tool = v,
                "arg" => arg = v,
                _ => {}
            }
        }
    }

    if op != "call" {
        return format!("op=reply\nid={}\nstatus=err\nresult=expect op=call\n", id);
    }

    let (status, result) = run_tool(tool, arg);
    format!(
        "op=reply\nid={}\nstatus={}\nresult={}\n",
        id, status, result
    )
}

fn run_tool(tool: &str, arg: &str) -> (&'static str, String) {
    match tool {
        "echo" => ("ok", arg.to_string()),
        "pid" => ("ok", format!("{}", getpid())),
        "uptime" => ("ok", format!("{}ms", get_time())),
        "tools" => ("ok", "echo,pid,uptime,tools".to_string()),
        _ => ("err", format!("unknown tool: {}", tool)),
    }
}
