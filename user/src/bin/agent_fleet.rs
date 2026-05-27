#![no_std]
#![no_main]

#[macro_use]
extern crate user_lib;
#[macro_use]
extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec;
use user_lib::{exit, fork, get_time, getpid, list_dir, list_process, sleep, wait};

const DEFAULT_AGENTS: usize = 3;
const MAX_AGENTS: usize = 8;
const TOOL_BUF_SIZE: usize = 4096;
const CONTEXT_QUOTA: usize = 1024;

struct ToolReply {
    status: &'static str,
    result: String,
}

#[unsafe(no_mangle)]
pub fn main(argc: usize, argv: &[&str]) -> i32 {
    let requested = if argc > 1 {
        argv[1].parse::<usize>().unwrap_or(DEFAULT_AGENTS)
    } else {
        DEFAULT_AGENTS
    };
    let count = requested.clamp(1, MAX_AGENTS);

    println!(
        "[agent_fleet] launching {} agent process(es), requested={}",
        count, requested
    );

    let mut launched = 0usize;
    for id in 0..count {
        let pid = fork();
        if pid == 0 {
            run_agent(id);
        } else if pid > 0 {
            launched += 1;
            println!("[agent_fleet] forked agent-{} pid={}", id, pid);
        } else {
            println!("[agent_fleet] fork failed for agent-{}", id);
            break;
        }
    }

    let mut ok = 0usize;
    for _ in 0..launched {
        let mut exit_code = 0;
        let pid = wait(&mut exit_code);
        println!(
            "[agent_fleet] agent pid={} exited with code={}",
            pid, exit_code
        );
        if pid > 0 && exit_code == 0 {
            ok += 1;
        }
    }

    println!("[agent_fleet] done ok={}/{}", ok, launched);
    if ok == launched { 0 } else { -1 }
}

fn run_agent(id: usize) -> ! {
    let pid = getpid();
    println!(
        "[agent-{}] boot pid={} time={}ms context_quota={}B",
        id,
        pid,
        get_time(),
        CONTEXT_QUOTA
    );

    let plan = [
        ("discover tools", "tool_list", ""),
        ("identify self", "get_pid", ""),
        ("observe processes", "query_process", "state=any"),
        ("inspect files", "query_file", "scope=root"),
        ("heartbeat", "get_system_status", "field=time"),
    ];

    println!("ABCDEFGHIGKMNOPQRSTUVWXYZ
    ABCDEFGHIGKMNOPQRSTUVWXYZ
    ABCDEFGHIGKMNOPQRSTUVWXYZ
    ABCDEFGHIGKMNOPQRSTUVWXYZ
    ABCDEFGHIGKMNOPQRSTUVWXYZ
    ABCDEFGHIGKMNOPQRSTUVWXYZ
    ");

    let mut context_bytes = 0usize;
    let mut context_nodes = 0usize;
    for (round, (thought, tool, params)) in plan.iter().enumerate() {
        let round = round + 1;
        println!("[agent-{}][think #{}] {}", id, round, thought);
        println!(
            "[agent-{}][call  #{}] tool={} params={}",
            id, round, tool, params
        );

        let reply = run_tool(tool, params);
        println!(
            "[agent-{}][observe #{}] status={} result={}",
            id, round, reply.status, reply.result
        );

        context_nodes += 1;
        context_bytes += tool.len() + params.len() + reply.result.len() + 32;
        while context_bytes > CONTEXT_QUOTA && context_nodes > 1 {
            context_nodes -= 1;
            context_bytes -= context_bytes / (context_nodes + 1);
        }
        println!(
            "[agent-{}][context #{}] nodes={} bytes={}/{}",
            id, round, context_nodes, context_bytes, CONTEXT_QUOTA
        );
        sleep(40 + id * 15);
    }

    println!("[agent-{}] done pid={}", id, pid);
    exit(0);
}

fn run_tool(tool: &str, params: &str) -> ToolReply {
    match tool {
        "tool_list" => ok("tool_list,get_pid,query_process,query_file,get_system_status"),
        "get_pid" => ok(format!("pid={}", getpid())),
        "query_process" => query_process(params),
        "query_file" => query_file(params),
        "get_system_status" => ok(format!("time_ms={} pid={}", get_time(), getpid())),
        _ => err(format!("unknown_tool={}", tool)),
    }
}

fn query_process(_params: &str) -> ToolReply {
    let mut buf = vec![0u8; TOOL_BUF_SIZE];
    let n = list_process(&mut buf);
    if n < 0 {
        return err(format!("list_process_error={}", n));
    }
    let s = core::str::from_utf8(&buf[..n as usize]).unwrap_or("<non-utf8>");
    let count = if s.is_empty() {
        0
    } else {
        s.split('\n').count()
    };
    ok(format!("count={} first={}", count, first_line(s)))
}

fn query_file(_params: &str) -> ToolReply {
    let mut buf = vec![0u8; TOOL_BUF_SIZE];
    let n = list_dir(&mut buf);
    if n < 0 {
        return err(format!("list_dir_error={}", n));
    }
    let s = core::str::from_utf8(&buf[..n as usize]).unwrap_or("<non-utf8>");
    let count = if s.is_empty() {
        0
    } else {
        s.split('\n').count()
    };
    ok(format!("count={} first={}", count, first_line(s)))
}

fn first_line(s: &str) -> &str {
    s.split('\n').next().unwrap_or("")
}

fn ok<T: ToString>(result: T) -> ToolReply {
    ToolReply {
        status: "ok",
        result: result.to_string(),
    }
}

fn err<T: ToString>(result: T) -> ToolReply {
    ToolReply {
        status: "err",
        result: result.to_string(),
    }
}
