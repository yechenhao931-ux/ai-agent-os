#![no_std]
#![no_main]

#[macro_use]
extern crate user_lib;
#[macro_use]
extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use user_lib::{connect_tcp, get_time, read, write};

// QEMU user-net gateway = host machine.
const HOST_IP: u32 = (10 << 24) | (0 << 16) | (2 << 8) | 2;
// Plain-HTTP port the host proxy listens on. The proxy then talks HTTPS
// upstream to chat.ecnu.edu.cn for us.
const PROXY_PORT: u16 = 6300;

// The question we want to ask the LLM on this single round trip.
const QUESTION: &str = "你好呀，用一句话介绍你自己。";

#[unsafe(no_mangle)]
pub fn main() -> i32 {
    println!(
        "[agent_brain] dialing host proxy 10.0.2.2:{} ...",
        PROXY_PORT
    );

    // Pick a fresh ephemeral local port each run so consecutive launches don't
    // collide in the kernel socket table.
    let lport = 0xC000u16 | ((get_time() as u16) & 0x3FFF).max(1);

    let fd = connect_tcp(HOST_IP, lport, PROXY_PORT);
    if fd < 0 {
        println!("[agent_brain] connect_tcp failed: {}", fd);
        return -1;
    }
    let fd = fd as usize;
    println!("[agent_brain] handshake done, fd={}, lport={}", fd, lport);

    // Build the entire HTTP request as one buffer. lose_net_stack does not
    // advance its own seq number across writes, so we must do a single write.
    let body = QUESTION.as_bytes();
    let req = format!(
        "POST /ask HTTP/1.0\r\n\
         Host: 10.0.2.2\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n",
        body.len()
    );
    let mut whole = Vec::with_capacity(req.len() + body.len());
    whole.extend_from_slice(req.as_bytes());
    whole.extend_from_slice(body);
    write(fd, &whole);
    println!("[agent_brain] >>> question: {}", QUESTION);

    // Read the response. We use the Content-Length header rather than waiting
    // for EOF, because the simplified TCP stack doesn't always surface a clean
    // FIN as a zero-length read.
    let mut raw: Vec<u8> = Vec::new();
    let mut buf = vec![0u8; 2048];
    let mut headers_end: Option<usize> = None;
    let mut content_length: Option<usize> = None;

    loop {
        let n = read(fd, &mut buf);
        if n <= 0 {
            // EOF or error -- stop.
            break;
        }
        raw.extend_from_slice(&buf[..n as usize]);

        if headers_end.is_none() {
            if let Some(p) = find_subseq(&raw, b"\r\n\r\n") {
                headers_end = Some(p + 4);
                content_length = parse_content_length(&raw[..p]);
            }
        }
        if let (Some(hend), Some(clen)) = (headers_end, content_length) {
            if raw.len() >= hend + clen {
                break;
            }
        }
        // Safety: don't loop forever on a misbehaving proxy.
        if raw.len() > 64 * 1024 {
            break;
        }
    }

    println!("[agent_brain] <<< received {} bytes", raw.len());

    // Drain the rest of the stream until peer sends FIN (read returns 0).
    // This is important: the kernel handler only ACKs the peer's FIN and
    // sends our own FIN when it actually receives that FIN packet, and the
    // virtio rx queue drops packets that arrive while nobody is reading.
    // If we exit before draining, SLIRP's NAT entry lingers in a half-closed
    // state, which is what makes subsequent agent_brain runs occasionally
    // fail to establish a new connection.
    loop {
        let n = read(fd, &mut buf);
        if n <= 0 {
            break;
        }
        // Discard any straggling bytes past Content-Length.
    }

    match headers_end {
        Some(hend) => {
            let head = core::str::from_utf8(&raw[..hend.saturating_sub(4)])
                .unwrap_or("(non-utf8 headers)");
            let status = head.lines().next().unwrap_or("(no status)");
            println!("[agent_brain] status: {}", status);

            let body_bytes = &raw[hend..];
            match core::str::from_utf8(body_bytes) {
                Ok(s) => println!("[agent_brain] body:\n{}", s),
                Err(_) => println!("[agent_brain] body (non-utf8): {} bytes", body_bytes.len()),
            }
        }
        None => {
            let s = String::from_utf8_lossy(&raw).to_string();
            println!("[agent_brain] (no header terminator) raw:\n{}", s);
        }
    }

    0
}

fn find_subseq(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    for i in 0..=hay.len() - needle.len() {
        if &hay[i..i + needle.len()] == needle {
            return Some(i);
        }
    }
    None
}

fn parse_content_length(headers: &[u8]) -> Option<usize> {
    let s = core::str::from_utf8(headers).ok()?;
    for line in s.split("\r\n") {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("Content-Length") {
                return v.trim().parse::<usize>().ok();
            }
        }
    }
    None
}
