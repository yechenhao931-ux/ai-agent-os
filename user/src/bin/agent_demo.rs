#![no_std]
#![no_main]

#[macro_use]
extern crate user_lib;
#[macro_use]
extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Write;
use user_lib::{get_time, getpid, list_dir, list_process, sleep};

const CONTEXT_QUOTA: usize = 1536;
const TOOL_BUF_SIZE: usize = 4096;

struct PlanStep<'a> {
    thought: &'static str,
    tool: &'static str,
    params: &'a str,
}

struct ContextNode {
    round: usize,
    timestamp_ms: isize,
    request: String,
    result: String,
}

struct AgentContext {
    quota: usize,
    nodes: Vec<ContextNode>,
}

struct ToolReply {
    status: &'static str,
    result: String,
}

impl AgentContext {
    fn new(quota: usize) -> Self {
        Self {
            quota,
            nodes: Vec::new(),
        }
    }

    fn push(&mut self, node: ContextNode) {
        self.nodes.push(node);
        while self.bytes_used() > self.quota && self.nodes.len() > 1 {
            self.nodes.remove(0);
        }
    }

    fn bytes_used(&self) -> usize {
        self.nodes
            .iter()
            .map(|node| {
                node.request.len() + node.result.len() + core::mem::size_of::<ContextNode>()
            })
            .sum()
    }

    fn print_summary(&self) {
        println!(
            "[context] kept {} node(s), {} / {} bytes",
            self.nodes.len(),
            self.bytes_used(),
            self.quota
        );
        for node in self.nodes.iter() {
            println!(
                "  #{} @{}ms {} => {}",
                node.round, node.timestamp_ms, node.request, node.result
            );
        }
    }
}

#[unsafe(no_mangle)]
pub fn main(argc: usize, argv: &[&str]) -> i32 {
    let name = if argc > 1 { argv[1] } else { "agent-demo" };
    println!(
        "[agent_demo] name={} boot pid={} time={}ms",
        name,
        getpid(),
        get_time()
    );
    println!(
        "[agent_demo] name={} user-space Agent Context quota={} bytes",
        name, CONTEXT_QUOTA
    );

    let plan = [
        PlanStep {
            thought: "discover kernel-backed tools",
            tool: "tool_list",
            params: "",
        },
        PlanStep {
            thought: "identify this agent process",
            tool: "get_pid",
            params: "",
        },
        PlanStep {
            thought: "observe live processes",
            tool: "query_process",
            params: "state=any",
        },
        PlanStep {
            thought: "inspect available files as memory objects",
            tool: "query_file",
            params: "scope=root",
        },
        PlanStep {
            thought: "sample system time for a heartbeat",
            tool: "get_system_status",
            params: "field=time",
        },
        PlanStep {
            thought: "record a final self-check",
            tool: "echo",
            params: name,
        },
    ];

    let mut context = AgentContext::new(CONTEXT_QUOTA);
    for (idx, step) in plan.iter().enumerate() {
        let round = idx + 1;
        println!("");
        println!("[think #{}] {}", round, step.thought);

        let request = build_request(step.tool, step.params);
        println!("[call  #{}] {}", round, request);

        let reply = run_tool(step.tool, step.params);
        println!(
            "[observe #{}] status={} result={}",
            round, reply.status, reply.result
        );

        context.push(ContextNode {
            round,
            timestamp_ms: get_time(),
            request,
            result: format!("status={} result={}", reply.status, reply.result),
        });
        println!(
            "[context #{}] nodes={} bytes={}/{}",
            round,
            context.nodes.len(),
            context.bytes_used(),
            context.quota
        );
        sleep(50);
    }

    println!("");
    println!("[agent_demo] name={} context path summary", name);
    context.print_summary();
    println!("[agent_demo] name={} done", name);
    0
}

fn build_request(tool: &str, params: &str) -> String {
    if params.is_empty() {
        format!("tool={tool}")
    } else {
        format!("tool={tool}; {params}")
    }
}

fn run_tool(tool: &str, params: &str) -> ToolReply {
    match tool {
        "tool_list" => ok("tool_list,get_pid,query_process,query_file,get_system_status,echo"),
        "get_pid" => ok(format!("pid={}", getpid())),
        "query_process" => query_process(params),
        "query_file" => query_file(params),
        "get_system_status" => ok(format!("time_ms={} pid={}", get_time(), getpid())),
        "echo" => ok(format!("message={params}")),
        _ => err(format!("unknown_tool={tool}")),
    }
}

fn query_process(_params: &str) -> ToolReply {
    let mut buf = vec![0u8; TOOL_BUF_SIZE];
    let n = list_process(&mut buf);
    if n < 0 {
        return err(format!("list_process_error={n}"));
    }
    let s = core::str::from_utf8(&buf[..n as usize]).unwrap_or("<non-utf8>");
    let count = if s.is_empty() {
        0
    } else {
        s.split('\n').count()
    };
    let first = first_line(s);
    ok(format!("count={count}; first={first}"))
}

fn query_file(_params: &str) -> ToolReply {
    let mut buf = vec![0u8; TOOL_BUF_SIZE];
    let n = list_dir(&mut buf);
    if n < 0 {
        return err(format!("list_dir_error={n}"));
    }
    let s = core::str::from_utf8(&buf[..n as usize]).unwrap_or("<non-utf8>");
    let count = if s.is_empty() {
        0
    } else {
        s.split('\n').count()
    };
    ok(format!("count={count}; sample={}", sample_names(s, 4)))
}

fn first_line(s: &str) -> &str {
    s.split('\n').next().unwrap_or("")
}

fn sample_names(s: &str, limit: usize) -> String {
    let mut out = String::new();
    for (idx, name) in s.split('\n').filter(|name| !name.is_empty()).enumerate() {
        if idx >= limit {
            break;
        }
        if !out.is_empty() {
            out.push(',');
        }
        let _ = write!(out, "{name}");
    }
    out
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
