initproc 在用户态死循环调 wait(),而 user/src/task.rs:25-35 是这样写的:
```rust
pub fn wait(exit_code: &mut i32) -> isize {
    loop {
        match sys_waitpid(-1, exit_code as *mut _) {
            -2 => { yield_(); }   // 没有 zombie 就 yield,马上又被调度回来
            exit_pid => return exit_pid,
        }
    }
}
```
而内核侧 syscall/process.rs:120-122 的 sys_waitpid 在没有 zombie 子进程时直接返回 -2,不阻塞。

结果:initproc 永远处于 Ready 状态 → fetch_task() 永远返回 Some(initproc) → 永远进不到 idle 的 wfi 分支。CPU 看起来 100% 是真的在跑 initproc 的 sys_waitpid + sys_yield。



1. process.rs:16-23 — ProcessControlBlock 加wait_condvar: Condvar,在 new 和 fork 里初始化。

2. syscall/process.rs:92-122 — sys_waitpid 改成阻塞:
进入循环:取 inner 锁,检查是否有匹配子进程(没有就返回 -1);
找 zombie,有就 reap 并返回;
没有 zombie → wait_no_sched() 把当前线程加进 wait_queue 并标记 Blocked,然后 drop inner 锁,schedule() 让出 CPU;
被唤醒后从循环顶重新检查(防伪唤醒)。
3. task/mod.rs:137-148 — 进程退出最后一步,upgradeparent 弱引用,在父进程 inner 锁的保护下 signal()。关键点:必须在父进程 inner 锁下 signal,否则会有 lost wakeup —— 父线程刚检查完 "没 zombie"、还没来得及 wait_no_sched 时,子进程发的 signal 就丢了。把 signal 串到父 inner 锁上后,父线程的"检查 + 入队"和子线程的"set zombie + signal"互斥。
跑起来后 initproc 调 wait() 会真的阻塞,fetch_task 返回 None,idle 走 wfi,host CPU 应该会掉到接近 0%。

注:sys_waittid 还是非阻塞的(用户态在 waittid 那里同样 busy-yield)。如果想一并修,可以照搬这个模式,在 TaskControlBlockInner 里加 exit_condvar,sys_waittid 改成阻塞、线程 exit 时 signal。