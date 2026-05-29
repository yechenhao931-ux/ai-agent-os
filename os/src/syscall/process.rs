use crate::fs::{OpenFlags, open_file};
use crate::fs::BIN_INODE;
use crate::mm::{UserBuffer, translated_byte_buffer, translated_ref, translated_refmut, translated_str};
use crate::task::{
    SignalFlags, current_process, current_task, current_user_token, exit_current_and_run_next,
    list_processes, pid2process, schedule, suspend_current_and_run_next,
};
use crate::timer::get_time_ms;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt::Write;

pub fn sys_exit(exit_code: i32) -> ! {
    exit_current_and_run_next(exit_code);
    panic!("Unreachable in sys_exit!");
}

pub fn sys_yield() -> isize {
    suspend_current_and_run_next();
    0
}

pub fn sys_get_time() -> isize {
    get_time_ms() as isize
}

pub fn sys_getpid() -> isize {
    current_task().unwrap().process.upgrade().unwrap().getpid() as isize
}

pub fn sys_sbrk(increment: isize) -> isize {
    let process = current_process();
    let mut inner = process.inner_exclusive_access();
    inner.change_program_brk(increment).map_or(-1, |brk| brk as isize)
}

pub fn sys_fork() -> isize {
    let current_process = current_process();
    let new_process = current_process.fork();
    let new_pid = new_process.getpid();
    // modify trap context of new_task, because it returns immediately after switching
    let new_process_inner = new_process.inner_exclusive_access();
    let task = new_process_inner.tasks[0].as_ref().unwrap();
    let trap_cx = task.inner_exclusive_access().get_trap_cx();
    // we do not have to move to next instruction since we have done it before
    // for child process, fork returns 0
    trap_cx.x[10] = 0;
    new_pid as isize
}

pub fn sys_exec(path: *const u8, mut args: *const usize) -> isize {
    let token = current_user_token();
    let path = translated_str(token, path);
    let mut args_vec: Vec<String> = Vec::new();
    loop {
        let arg_str_ptr = *translated_ref(token, args);
        if arg_str_ptr == 0 {
            break;
        }
        args_vec.push(translated_str(token, arg_str_ptr as *const u8));
        unsafe {
            args = args.add(1);
        }
    }

    let process = current_process();

    if let Some(app_inode) = open_file(&BIN_INODE, path.as_str(), OpenFlags::RDONLY) {
        let all_data = app_inode.read_all();
        let argc = args_vec.len();
        process.exec(all_data.as_slice(), args_vec);
        // return argc because cx.x[10] will be covered with it later
        return argc as isize;
    } 

    
    let cwd = process.inner_exclusive_access().cwd.clone();
    if let Some(app_inode) = open_file(&cwd, path.as_str(), OpenFlags::RDONLY) {
        let all_data = app_inode.read_all();
        let argc = args_vec.len();
        process.exec(all_data.as_slice(), args_vec);
        // return argc because cx.x[10] will be covered with it later
        argc as isize
    } else {
        -1
    }
}

/// Block until a matching child becomes a zombie, then reap it.
/// Returns the child pid, or -1 if no such child exists.
pub fn sys_waitpid(pid: isize, exit_code_ptr: *mut i32) -> isize {
    let process = current_process();
    loop {
        let mut inner = process.inner_exclusive_access();
        if !inner
            .children
            .iter()
            .any(|p| pid == -1 || pid as usize == p.getpid())
        {
            return -1;
        // ---- release current PCB
        }
        let pair = inner.children.iter().enumerate().find(|(_, p)| {
        // ++++ temporarily access child PCB exclusively
            p.inner_exclusive_access().is_zombie && (pid == -1 || pid as usize == p.getpid())
        // ++++ release child PCB
        });
        if let Some((idx, _)) = pair {
            let child = inner.children.remove(idx);
        // confirm that child will be deallocated after being removed from children list
            assert_eq!(Arc::strong_count(&child), 1);
            let found_pid = child.getpid();
        // ++++ temporarily access child PCB exclusively
            let exit_code = child.inner_exclusive_access().exit_code;
        // ++++ release child PCB
            *translated_refmut(inner.memory_set.token(), exit_code_ptr) = exit_code;
            return found_pid as isize;
        }
        // No zombie yet. Enqueue on wait_condvar and block atomically with the
        // is_zombie check above (the child-exit path acquires our PCB inner
        // before signaling, so a signal cannot be lost here).
        let task_cx_ptr = process.wait_condvar.wait_no_sched();
        drop(inner);
        schedule(task_cx_ptr);
    }
}

/// Snapshot all live processes into the user buffer. Each line:
///   `pid=<n> state=<running|zombie> threads=<n>`
/// Returns bytes written, or -1 if the buffer is too small.
pub fn sys_list_process(buf: *mut u8, len: usize) -> isize {
    let mut s = String::new();
    for (i, (pid, is_zombie, threads)) in list_processes().into_iter().enumerate() {
        if i > 0 {
            s.push('\n');
        }
        let state = if is_zombie { "zombie" } else { "running" };
        // String impls fmt::Write, so write! never fails here.
        let _ = write!(s, "pid={} state={} threads={}", pid, state, threads);
    }
    let bytes = s.as_bytes();
    if bytes.len() > len {
        return -1;
    }
    let token = current_user_token();
    let mut ub = UserBuffer::new(translated_byte_buffer(token, buf, bytes.len()));
    let mut written = 0;
    for slice in ub.buffers.iter_mut() {
        let take = slice.len().min(bytes.len() - written);
        slice[..take].copy_from_slice(&bytes[written..written + take]);
        written += take;
    }
    written as isize
}

pub fn sys_kill(pid: usize, signal: u32) -> isize {
    if let Some(process) = pid2process(pid) {
        if let Some(flag) = SignalFlags::from_bits(signal) {
            process.inner_exclusive_access().signals |= flag;
            0
        } else {
            -1
        }
    } else {
        -1
    }
}
