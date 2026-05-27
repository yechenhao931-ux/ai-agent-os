#![no_std]
#![no_main]

extern crate alloc;

#[macro_use]
extern crate user_lib;

use alloc::string::String;
use user_lib::{exit, fork, getpid, wait, yield_};

const DEFAULT_PROCESSES: usize = 4;
const MAX_PROCESSES: usize = 8;
const LINES_PER_PROCESS: usize = 8;
const PAYLOAD_LEN: usize = 4096;
const MARKERS: &[u8] = b"ABCDEFGH";

#[unsafe(no_mangle)]
pub fn main(argc: usize, argv: &[&str]) -> i32 {
    let requested = if argc > 1 {
        argv[1].parse::<usize>().unwrap_or(DEFAULT_PROCESSES)
    } else {
        DEFAULT_PROCESSES
    };
    let count = requested.clamp(1, MAX_PROCESSES);

    println!(
        "[print_interleave] start processes={} lines_per_process={} payload_len={}",
        count, LINES_PER_PROCESS, PAYLOAD_LEN
    );
    println!(
        "[print_interleave] if stdout is character-interleaved, one payload line will contain mixed marker letters"
    );

    let mut launched = 0usize;
    for id in 0..count {
        let pid = fork();
        if pid == 0 {
            run_child(id);
        } else if pid > 0 {
            launched += 1;
            println!("[print_interleave] forked writer-{} pid={}", id, pid);
        } else {
            println!("[print_interleave] fork failed for writer-{}", id);
            break;
        }
    }

    let mut ok = 0usize;
    for _ in 0..launched {
        let mut exit_code = 0;
        let pid = wait(&mut exit_code);
        println!(
            "[print_interleave] writer pid={} exited with code={}",
            pid, exit_code
        );
        if pid > 0 && exit_code == 0 {
            ok += 1;
        }
    }

    println!("[print_interleave] done ok={}/{}", ok, launched);
    if ok == launched { 0 } else { -1 }
}

fn run_child(id: usize) -> ! {
    let marker = MARKERS[id % MARKERS.len()] as char;
    let pid = getpid();
    for line_no in 0..LINES_PER_PROCESS {
        yield_();
        let line = build_line(id, pid, line_no, marker);
        println!("{}", line.as_str());
    }
    exit(0);
}

fn build_line(id: usize, pid: isize, line_no: usize, marker: char) -> String {
    let mut line = String::new();
    line.push_str("writer=");
    push_usize(&mut line, id);
    line.push_str(" pid=");
    push_isize(&mut line, pid);
    line.push_str(" line=");
    push_usize(&mut line, line_no);
    line.push_str(" marker=");
    line.push(marker);
    line.push_str(" payload=");
    for _ in 0..PAYLOAD_LEN {
        line.push(marker);
    }
    line.push_str(" end_marker=");
    line.push(marker);
    line
}

fn push_usize(out: &mut String, mut value: usize) {
    let mut digits = [0u8; 20];
    let mut len = 0usize;
    loop {
        digits[len] = b'0' + (value % 10) as u8;
        len += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    while len > 0 {
        len -= 1;
        out.push(digits[len] as char);
    }
}

fn push_isize(out: &mut String, value: isize) {
    if value < 0 {
        out.push('-');
        push_usize(out, value.unsigned_abs());
    } else {
        push_usize(out, value as usize);
    }
}
