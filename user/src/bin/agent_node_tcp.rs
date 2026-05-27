#![no_std]
#![no_main]

#[macro_use]
extern crate user_lib;
#[macro_use]
extern crate alloc;

use alloc::string::{String, ToString};
use user_lib::{accept, get_time, getpid, listen, read, sleep, write};

// QEMU hostfwd: tcp::6201 -> guest:80  (see os/Makefile)
const LISTEN_PORT: u16 = 80;

#[unsafe(no_mangle)]
pub fn main() -> i32 {
    println!("[agent_node_tcp] starting, pid={}", getpid());

    let port = listen(LISTEN_PORT);
    if port < 0 {
        println!("[agent_node_tcp] listen({}) failed: {}", LISTEN_PORT, port);
        return -1;
    }
    println!(
        "[agent_node_tcp] listening on guest:{} (host:6201). waiting for agent_sim_tcp.py ...",
        LISTEN_PORT
    );

    let client = accept(port as usize);
    if client < 1 {
        println!("[agent_node_tcp] accept failed: {}", client);
        return -1;
    }
    let fd = client as usize;
    println!("[agent_node_tcp] client connected, fd={}", fd);

    // IMPORTANT: lose_net_stack in this kernel only updates outgoing seq/ack
    // when an incoming data packet arrives (see os/src/net/mod.rs). Pure ACKs
    // are dropped, so if we write *before* reading we end up with stale state
    // and the host strips our first byte. We therefore wait for the host to
    // open with a client-hello, then reply. From then on we keep a strict
    // alternating read/write rhythm so every kernel write is preceded by a
    // client packet that refreshes the seq/ack state.
    let mut rxbuf = vec![0u8; 2048];
    let mut msg_buf = String::new();
    loop {
        sleep(1000);
        let n = read(fd, &mut rxbuf);
        if n <= 0 {
            println!("[agent_node_tcp] read err {}, exit", n);
            break;
        }
        let chunk = match core::str::from_utf8(&rxbuf[..n as usize]) {
            Ok(s) => s,
            Err(_) => {
                println!("[agent_node_tcp] non-utf8 packet, skip");
                continue;
            }
        };
        msg_buf.push_str(chunk);
        // A complete frame ends with a blank line ("\n\n"); buffer until then.
        if !msg_buf.contains("\n\n") {
            continue;
        }
        let msg = core::mem::take(&mut msg_buf);
        println!("[agent_node_tcp] <<< {}", msg.trim_end());

        let reply = handle(&msg);
        println!("[agent_node_tcp] >>> {}", reply.trim_end());
        write(fd, reply.as_bytes());

        if msg.contains("op=bye") {
            println!("[agent_node_tcp] received bye, closing");
            break;
        }
    }

    println!("[agent_node_tcp] done");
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

    // All reply frames end with a blank line ("\n\n") so the host can frame.
    if op == "hello" {
        return "op=hello\nnode=rcore-tcp-1\n\n".to_string();
    }
    if op == "bye" {
        return format!("op=reply\nid={}\nstatus=ok\nresult=goodbye\n\n", id);
    }
    if op != "call" {
        return format!(
            "op=reply\nid={}\nstatus=err\nresult=expect op=call\n\n",
            id
        );
    }

    let (status, result) = run_tool(tool, arg);
    format!(
        "op=reply\nid={}\nstatus={}\nresult={}\n\n",
        id, status, result
    )
}

fn run_tool(tool: &str, arg: &str) -> (&'static str, String) {
    match tool {
        "echo" => ("ok", arg.to_string()),
        "pid" => ("ok", format!("{}", getpid())),
        "uptime" => ("ok", format!("{}ms", get_time())),
        "tools" => ("ok", "echo,pid,uptime,tools,add".to_string()),
        "add" => {
            // arg = "a,b" -> sum
            let mut parts = arg.split(',');
            let a = parts.next().unwrap_or("0").trim().parse::<i64>();
            let b = parts.next().unwrap_or("0").trim().parse::<i64>();
            match (a, b) {
                (Ok(x), Ok(y)) => ("ok", format!("{}", x + y)),
                _ => ("err", "add expects arg=a,b".to_string()),
            }
        }
        _ => ("err", format!("unknown tool: {}", tool)),
    }
}
