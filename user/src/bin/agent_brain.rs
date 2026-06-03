#![no_std]
#![no_main]

#[macro_use]
extern crate user_lib;
#[macro_use]
extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use user_lib::{
    connect_tcp, get_time, poll_events, poll_one, read, set_nonblocking, write,
};

// QEMU user-net gateway = host machine.
const HOST_IP: u32 = (10 << 24) | (0 << 16) | (2 << 8) | 2;
// Plain-HTTP port the host proxy listens on. Proxy speaks HTTPS upstream
// to chat.ecnu.edu.cn for us.
const PROXY_PORT: u16 = 6300;

const QUESTION: &str = "KOSPI是什么，请具体介绍一下";

// How long we'll wait for the server to send anything between successive
// chunks. The whole exchange typically fits in a few seconds; if the
// proxy stalls for longer than this we bail with whatever we got.
const READ_TIMEOUT_MS: i32 = -1;

#[unsafe(no_mangle)]
pub fn main() -> i32 {
    println!(
        "[agent_brain] dialing host proxy 10.0.2.2:{} ...",
        PROXY_PORT
    );

    // Fresh ephemeral local port each run so consecutive launches don't
    // collide if a previous connection is still in TIME_WAIT.
    let lport = 0xC000u16 | ((get_time() as u16) & 0x3FFF).max(1);

    let fd = connect_tcp(HOST_IP, lport, PROXY_PORT);
    if fd < 0 {
        println!("[agent_brain] connect_tcp failed: {}", fd);
        return -1;
    }
    let fd = fd as usize;
    println!("[agent_brain] handshake done, fd={}, lport={}", fd, lport);

    // smoltcp coalesces multiple writes into a real byte stream now, so a
    // single big write is no longer load-bearing -- but keep it as one
    // anyway, it's the simplest code path.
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

    // Switch to non-blocking so a stalled proxy can't keep us hostage past
    // READ_TIMEOUT_MS. The kernel connect timeout is the only deadline
    // already in place; this one covers the body-reception phase.
    set_nonblocking(fd, true);

    let mut raw: Vec<u8> = Vec::new();
    let mut buf = [0u8; 2048];
    let mut headers_end: Option<usize> = None;
    let mut content_length: Option<usize> = None;

    loop {
        // Wait up to READ_TIMEOUT_MS for the socket to become readable or
        // hang up. Returns immediately if data is already sitting in the
        // smoltcp rx ring.
        let revents = poll_one(
            fd,
            poll_events::POLLIN | poll_events::POLLHUP,
            READ_TIMEOUT_MS,
        );
        if revents == 0 {
            println!("[agent_brain] read timed out after {} ms", READ_TIMEOUT_MS);
            break;
        }

        let n = read(fd, &mut buf);
        if n == 0 {
            // Clean EOF: peer FIN'd and the rx ring is empty.
            break;
        }
        if n as usize == usize::MAX {
            // Spurious wake / POLLHUP with no buffered bytes -- loop back.
            continue;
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
        if raw.len() > 64 * 1024 {
            break;
        }
    }

    println!("[agent_brain] <<< received {} bytes", raw.len());

    // No post-body drain loop: smoltcp's TCP::Drop calls close(), then the
    // FIN handshake completes via the IRQ/timer-driven iface.poll() ticks
    // without this process needing to stick around to ACK anything.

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
