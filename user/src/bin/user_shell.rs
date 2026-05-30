#![no_std]
#![no_main]
#![allow(clippy::println_empty_string)]

extern crate alloc;

#[macro_use]
extern crate user_lib;

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use user_lib::console::getchar;
use user_lib::{
    OpenFlags, chdir, close, dup, exec, exit, fork, open, pipe, waitpid, write,
};

const LF: u8 = 0x0a;
const CR: u8 = 0x0d;
const ESC: u8 = 0x1b;
const BS: u8 = 0x08;
const DL: u8 = 0x7f;
const LINE_START: &str = ">> ";
const MAX_HISTORY: usize = 128;

// ============================================================================
// Entry point
// ============================================================================

#[unsafe(no_mangle)]
pub fn main() -> i32 {
    println!("Rust user shell");
    let mut history = History::new();
    loop {
        print!("{}", LINE_START);
        let line = read_line(&mut history);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        history.push(&line);
        if run_builtin(trimmed) {
            continue;
        }
        run_command_line(trimmed);
    }
}

fn run_command_line(text: &str) {
    let stages: Vec<_> = text.split('|').map(Command::parse).collect();
    if !validate_pipeline(&stages) {
        println!("Invalid command: Inputs/Outputs cannot be correctly binded!");
        return;
    }
    run_pipeline(&stages);
}

// ============================================================================
// History
// ============================================================================
//
// `cursor` indexes one past the entry currently shown. cursor == items.len()
// means "back on a fresh empty line". Up moves cursor toward 0, Down toward
// items.len().

struct History {
    items: Vec<String>,
    cursor: usize,
}

impl History {
    fn new() -> Self {
        Self {
            items: Vec::new(),
            cursor: 0,
        }
    }

    fn push(&mut self, line: &str) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            self.cursor = self.items.len();
            return;
        }
        if self.items.last().map(|s| s.as_str()) != Some(trimmed) {
            if self.items.len() == MAX_HISTORY {
                self.items.remove(0);
            }
            self.items.push(trimmed.to_string());
        }
        self.cursor = self.items.len();
    }

    fn prev(&mut self) -> Option<&str> {
        if self.cursor == 0 {
            return None;
        }
        self.cursor -= 1;
        Some(self.items[self.cursor].as_str())
    }

    /// Returns Some(entry) when moving onto a later entry, or None when moving
    /// past the last entry back to an empty input line.
    fn next(&mut self) -> Option<&str> {
        if self.cursor >= self.items.len() {
            return None;
        }
        self.cursor += 1;
        self.items.get(self.cursor).map(|s| s.as_str())
    }
}

// ============================================================================
// Line editor
// ============================================================================
//
// One line of input with: backspace, history (Up/Down), and tolerant UTF-8
// decoding on Enter. Cursor stays at end-of-line; left/right arrows are
// consumed but ignored. We redraw the whole line via the ANSI sequence
// `\r\x1b[K` whenever the buffer changes structurally, which is far simpler
// than tracking visible cell widths byte-by-byte.

fn read_line(history: &mut History) -> String {
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let c = getchar();
        match c {
            LF | CR => {
                println!("");
                return match String::from_utf8(buf) {
                    Ok(s) => s,
                    Err(_) => {
                        println!("Invalid UTF-8 in command line, ignored");
                        String::new()
                    }
                };
            }
            BS | DL => {
                if pop_last_char(&mut buf).is_some() {
                    redraw_line(&buf);
                }
            }
            ESC => handle_escape(&mut buf, history),
            _ => {
                let _ = write(1, &[c]);
                buf.push(c);
            }
        }
    }
}

fn handle_escape(buf: &mut Vec<u8>, history: &mut History) {
    // CSI introducer. Anything else is a bare ESC and we discard it.
    if getchar() != b'[' {
        return;
    }
    match getchar() {
        b'A' => {
            if let Some(prev) = history.prev() {
                replace_buf(buf, prev.as_bytes());
            }
        }
        b'B' => match history.next() {
            Some(next) => replace_buf(buf, next.as_bytes()),
            None => replace_buf(buf, &[]),
        },
        // Left/Right arrows and other CSI sequences: consume the final byte
        // (handled by the match arm itself) and do nothing.
        _ => {}
    }
}

fn replace_buf(buf: &mut Vec<u8>, new: &[u8]) {
    buf.clear();
    buf.extend_from_slice(new);
    redraw_line(buf);
}

fn redraw_line(buf: &[u8]) {
    // \r → column 0, \x1b[K → clear from cursor to end of line.
    print!("\r\x1b[K{}", LINE_START);
    let _ = write(1, buf);
}

/// Drop the trailing UTF-8 character from `buf` (1..=4 bytes).
fn pop_last_char(buf: &mut Vec<u8>) -> Option<usize> {
    if buf.is_empty() {
        return None;
    }
    let mut start = buf.len() - 1;
    while start > 0 && (buf[start] & 0b1100_0000) == 0b1000_0000 {
        start -= 1;
    }
    let n = buf.len() - start;
    buf.truncate(start);
    Some(n)
}

// ============================================================================
// Builtins
// ============================================================================
//
// `cd` must be a shell builtin: each forked child gets its own cwd, so running
// it via fork+exec would not affect the parent shell. Return true if `text`
// was handled here.

fn run_builtin(text: &str) -> bool {
    if text == "cd" || text.starts_with("cd ") {
        let target = text[2..].trim();
        let target = if target.is_empty() { "/" } else { target };
        let mut nt = String::from(target);
        nt.push('\0');
        if chdir(nt.as_str()) != 0 {
            println!("cd: no such directory: {}", target);
        }
        return true;
    }
    false
}

// ============================================================================
// Command parsing
// ============================================================================

struct Command {
    args_copy: Vec<String>,
    args_addr: Vec<*const u8>,
    input: String,
    output: String,
}

impl Command {
    fn parse(text: &str) -> Self {
        let mut args_copy: Vec<String> = text
            .split(' ')
            .filter(|a| !a.is_empty())
            .map(|a| {
                let mut s = String::from(a);
                s.push('\0');
                s
            })
            .collect();

        let input = take_redirect(&mut args_copy, "<\0");
        let output = take_redirect(&mut args_copy, ">\0");

        let mut args_addr: Vec<*const u8> = args_copy.iter().map(|a| a.as_ptr()).collect();
        args_addr.push(core::ptr::null::<u8>());

        Self {
            args_copy,
            args_addr,
            input,
            output,
        }
    }
}

fn take_redirect(args: &mut Vec<String>, marker: &str) -> String {
    if let Some(idx) = args.iter().position(|a| a == marker) {
        if idx + 1 < args.len() {
            let target = args[idx + 1].clone();
            args.drain(idx..=idx + 1);
            return target;
        }
    }
    String::new()
}

/// Inside a pipeline, only the first stage may have `<` and only the last
/// stage may have `>`. A single command may have both.
fn validate_pipeline(stages: &[Command]) -> bool {
    if stages.len() <= 1 {
        return true;
    }
    let last = stages.len() - 1;
    for (i, s) in stages.iter().enumerate() {
        if i != last && !s.output.is_empty() {
            return false;
        }
        if i != 0 && !s.input.is_empty() {
            return false;
        }
    }
    true
}

// ============================================================================
// Pipeline execution
// ============================================================================

fn run_pipeline(stages: &[Command]) {
    let pipes = create_pipes(stages.len().saturating_sub(1));

    let mut children: Vec<isize> = Vec::new();
    for (i, stage) in stages.iter().enumerate() {
        let pid = fork();
        if pid == 0 {
            setup_child_io(i, stage, &pipes, stages.len());
            if exec(stage.args_copy[0].as_str(), stage.args_addr.as_slice()) == -1 {
                println!("Error when executing!");
                exit(-4);
            }
            unreachable!();
        }
        children.push(pid);
    }

    // Parent: drop every pipe end so the child reading from the read end
    // actually sees EOF when the writer exits.
    for fd in &pipes {
        close(fd[0]);
        close(fd[1]);
    }

    let mut exit_code: i32 = 0;
    for pid in children {
        let exit_pid = waitpid(pid as usize, &mut exit_code);
        assert_eq!(pid, exit_pid);
    }
}

fn create_pipes(n: usize) -> Vec<[usize; 2]> {
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let mut fd = [0usize; 2];
        pipe(&mut fd);
        out.push(fd);
    }
    out
}

fn setup_child_io(idx: usize, stage: &Command, pipes: &[[usize; 2]], n_stages: usize) {
    // File redirections come first so pipe wiring overrides them only when
    // both are present on the same stage (which validate_pipeline rules out).
    if !stage.input.is_empty() {
        redirect(&stage.input, 0, OpenFlags::RDONLY);
    }
    if !stage.output.is_empty() {
        redirect(&stage.output, 1, OpenFlags::CREATE | OpenFlags::WRONLY);
    }

    if idx > 0 {
        close(0);
        let read_end = pipes[idx - 1][0];
        assert_eq!(dup(read_end), 0);
    }
    if idx + 1 < n_stages {
        close(1);
        let write_end = pipes[idx][1];
        assert_eq!(dup(write_end), 1);
    }

    // Close every inherited pipe end; the dup'd fd 0/1 keep the ones we need.
    for fd in pipes {
        close(fd[0]);
        close(fd[1]);
    }
}

fn redirect(path: &str, target_fd: usize, flags: OpenFlags) {
    let fd = open(path, flags);
    if fd == -1 {
        println!("Error when opening file {}", path);
        exit(-4);
    }
    let fd = fd as usize;
    close(target_fd);
    let dup_fd = dup(fd) as usize;
    assert_eq!(dup_fd, target_fd);
    close(fd);
}
