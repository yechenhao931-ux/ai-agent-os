# 文件系统升级：多级目录 + cd / mkdir

原版 easy-fs 只有一个根目录，`Inode::create` 写死 `DiskInodeType::File`，路径解析根本不存在 —— 内核里 `open_file` 直接对 `ROOT_INODE.find(name)` 一把梭。要让 shell 支持 `cd` / `mkdir`，从底往上要改三层：磁盘 VFS、内核 syscall、用户 shell。

---

## 1. easy-fs：让 Inode 真的能当目录用

### 1.1 `Inode` 加 `inode_id` 字段
`easy-fs/src/vfs.rs:10-15` 原本只记 `(block_id, block_offset)`，但要在创建子目录时写 `..` 指向父亲，必须知道父亲自己的 inode_id。简单做法：在结构体里多存一个 `inode_id: u32`，`Inode::new` 多收一个参数。

调用方两处都得改：
- `easy-fs/src/efs.rs:103-109` 的 `root_inode` 显式传 `0`。
- `easy-fs/src/vfs.rs::find` 里构造子 inode 时，`inode_id` 来自 dirent 查到的那个号。

### 1.2 `create` 拆出 `create_inner(name, type_)`
原 `create` 只能造 File。重构成共用 `create_inner`，新增 `create_dir` 入口。dir 分支多两步：拿掉 efs 锁后，对新 inode 调 `write_at` 两次写入 `.`（指自身）和 `..`（指 `self.inode_id`）。

为什么先 drop efs 锁再 write_at？`write_at` 自己要 `fs.lock()`，不释放会死锁。

```rust
let parent_id = self.inode_id;
drop(fs);
let new_inode = Arc::new(Self::new(new_inode_id, block_id, block_offset, ...));
if is_dir {
    new_inode.write_at(0, DirEntry::new(".", new_inode_id).as_bytes());
    new_inode.write_at(DIRENT_SZ, DirEntry::new("..", parent_id).as_bytes());
}
```

### 1.3 根目录的 `.` / `..`
根没有父亲，`..` 让它指自己（inode 0）。在 `efs.rs::create` 里 init 完根 disk inode 之后立即写：

```rust
let efs = Arc::new(Mutex::new(efs));
let root = Self::root_inode(&efs);
root.write_at(0, DirEntry::new(".", 0).as_bytes());
root.write_at(DIRENT_SZ, DirEntry::new("..", 0).as_bytes());
```

注意这里要先把 efs 包成 `Arc<Mutex<_>>` 才能调 `root_inode`，调整一下原本最后才包 Arc 的顺序。

### 1.4 `find_path` 路径解析
`easy-fs/src/vfs.rs::find_path(&self, path: &str)` —— 按 `/` 分段，`filter(|s| !s.is_empty())` 自动跳过开头的 `/` 和 `//` 连击。每段递归 `find`，遇到不存在就 `?` 返回 None。`.` / `..` 不做特殊处理，它们就是普通 dirent，靠 1.2/1.3 写入。

不接受空路径（split 之后没有 segment），调用方要么传至少一段，要么自己处理"路径是空就返回 self"。

### 1.5 公开 `is_dir` / `is_file` / `inode_id`
内核 `sys_chdir` 要校验目标是目录，所以从 `DiskInode` 那把这两个判断在 `Inode` 上也暴露一份。

### 1.6 fuse 测试
`easy-fs-fuse/src/main.rs` 末尾追加目录测试。**注意：** 不能新写一个 `#[test]`，因为 `BLOCK_CACHE_MANAGER` 是全局 `lazy_static`，两个 `#[test]` 会共用 cache —— 第一个测试用 `target/fs.img` 缓存的 block 1 会被第二个测试（不同 BlockFile）当成自己的读出来，bitmap 残留导致 `alloc_inode` 拿到 1 而不是 0，触发 `assert_eq!(efs.alloc_inode(), 0)` panic。所以直接把目录测试嵌进 `efs_test` 复用同一个 efs 实例。

覆盖的场景：`/dir1/dir2/hello` 绝对路径解析、`dir2/..` 回到 dir1（断言 `inode_id` 相等）、`dir1/dir2/../dir2/hello` 混合 `..` 的路径、根的 `..` 指自己。

---

## 2. 内核：进程的 cwd

### 2.1 PCB 加 `cwd: Arc<Inode>`
`os/src/task/process.rs:22-38` 的 `ProcessControlBlockInner` 加字段。`new()` 初始化为 `ROOT_INODE.clone()`，`fork()` 抄父进程的 `parent.cwd.clone()`。`exec()` 不动 —— execve 语义上不改 cwd。

要 `use easy_fs::Inode;` 和 `crate::fs::ROOT_INODE`。

### 2.2 `open_file` 重写支持 cwd 与路径
`os/src/fs/inode.rs`：`open_file` 签名从 `(name, flags)` 改成 `(cwd: &Arc<Inode>, path, flags)`。逻辑分两条路径：
- **不带 CREATE**：调 `resolve_path(cwd, path)` —— 绝对路径从 `ROOT_INODE` 起，相对路径从 cwd 起，整段 `find_path`。
- **带 CREATE**：调 `resolve_parent(cwd, path)` 拿到 `(parent_dir, last_name)`，在 parent 里 find；找到就 `clear()`，找不到就 `create()`。

`resolve_parent` 把 `path.split('/').filter(non_empty)` 取出 `split_last()`，前面那段重新 `join("/")` 用 `find_path` 走，最后一段单独留给 `create`。

新增 `mkdir_at(cwd, path)`：同样 `resolve_parent` 拿到父目录，校验 last 不重名，调 `parent.create_dir(last)`。

### 2.3 syscall 层
`os/src/syscall/mod.rs` 加 `SYSCALL_CHDIR = 49` 和 `SYSCALL_MKDIR = 83`（蹭 Linux RISC-V 号段邻居，方便日后对齐）。dispatch 表里两行：

```rust
SYSCALL_CHDIR => sys_chdir(args[0] as *const u8),
SYSCALL_MKDIR => sys_mkdir(args[0] as *const u8),
```

`os/src/syscall/fs.rs`：
- `sys_open` 改成 `let cwd = process.inner_exclusive_access().cwd.clone();` 再 `open_file(&cwd, path, flags)`。注意要先 clone cwd 再 drop inner，否则后面分配 fd 时再拿 inner 锁会重入。
- `sys_chdir(path)`：`resolve_path` + `is_dir()` 校验，过了就 `inner.cwd = inode; 0`，否则 -1。
- `sys_mkdir(path)`：`mkdir_at` 成功返 0，否则 -1。
- `sys_list_dir` 顺手改成列 cwd 而不是 ROOT_INODE，这样 `ls` 跟着 `cd` 走。

`os/src/syscall/process.rs::sys_exec` 也要把 cwd 传给 `open_file`，否则 shell 里 `cd dir && ./hello` 时找不到二进制。

### 2.4 initproc loader
`os/src/task/mod.rs:146` 用 `&ROOT_INODE` 作为 cwd 调 `open_file`（首个进程还没 PCB，没法从 `current_process()` 拿）。

---

## 3. 用户态：syscall 包装 + shell 内建 + `mkdir` 命令

### 3.1 syscall 包装
`user/src/syscall.rs` 复制内核的 `SYSCALL_CHDIR = 49` / `SYSCALL_MKDIR = 83` 常量，加 `sys_chdir(&str)` / `sys_mkdir(&str)` 两个 ecall 包装。

`user/src/file.rs` 加 `chdir` / `mkdir` 公开 API。**注意**：底层 syscall 用 `translated_str` 读到 NUL 结束，调用方必须自己把字符串末尾加 `\0`，否则会读到越界数据。这一点 shell 里 `ProcessArguments::new` 早就是这么做的，沿用即可。

### 3.2 `cd` 必须是 shell 内建
`user/src/bin/user_shell.rs`：在管道切分**之前**拦截 `cd`。原因：每个 fork 出来的子进程有独立 cwd，如果 `cd` 是个独立程序，子进程 chdir 完就退出，shell 的 cwd 一点没变。所以拦在 shell 进程自己的循环里：

```rust
let trimmed = cmd.trim();
if trimmed == "cd" || trimmed.starts_with("cd ") {
    let arg = trimmed[2..].trim();
    let target = if arg.is_empty() { "/" } else { arg };
    let mut nt = String::from(target);
    nt.push('\0');
    if chdir(nt.as_str()) != 0 { println!("cd: no such directory: {}", target); }
    continue;
}
```

裸 `cd` 当作 `cd /`（没有 `$HOME` 概念，权当默认）。

### 3.3 `mkdir` 命令
`user/src/bin/mkdir.rs` 新增独立可执行：`mkdir a b c` 支持多参数；每个参数末尾补 `\0` 再传 `mkdir(path)`。失败打印一行错误，整体返回 -1（但其他参数照常处理）。

为什么 `mkdir` 可以是独立程序而 `cd` 不行？`mkdir` 改的是磁盘上 fs 状态，对父进程立即可见；`cd` 改的是进程内的 `cwd` 字段，fork/exec 隔离。

---

## 4. 调用关系小结

```
shell  ──cd──►  sys_chdir  ──►  resolve_path  ──►  find_path  ──►  find(".."/"."/name)
                                                                       │
                                                                       └─► DirEntry 在子目录的 . / .. 上
mkdir  ──────►  sys_mkdir  ──►  mkdir_at      ──►  resolve_parent + create_dir
                                                       │
                                                       └─► create_inner 写入新 inode 的 . / ..
sys_open / sys_exec ──► open_file(cwd, ...) ──► resolve_path or resolve_parent + create
ls     ──────►  sys_list_dir  ──►  cwd.ls()  （从 ROOT_INODE 改成 cwd）
```

PCB 的 `cwd` 是这条路径的入口；fork 时 clone Arc 让父子初始共享同一个 Inode 节点，之后任一方 `cd` 会替换自己的 `cwd` Arc，不互相影响。

---

## 5. 未做 / 可选后续

- `pwd`：现状下要从 cwd 顺着 `..` 一路爬回根、每步在父目录里用 `inode_id` 反查名字。能做但绕，没做。如果做，可以在 PCB 同时维护一个 `cwd_path: String`，`chdir` 时按规则更新（绝对路径直接覆盖；相对路径拼接并规范化 `.`/`..`），代价是丢掉硬链接、符号链接等"路径不唯一"语义 —— 教学 OS 够用。
- `rmdir` / `unlink`：`Inode::clear` 现在按文件处理，目录的 dirent 数据块也要回收，且要校验空目录。结构上不难，没必要这次做。
- 内核侧的 `mkdir` 当前不支持 `-p`。要支持的话在 `mkdir_at` 里逐段走，缺啥建啥。
