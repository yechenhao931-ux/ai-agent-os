# 网络栈升级：让 rCore 主动联网，跑 Agent 大脑

原版 rCore 的网络只支持两种姿势：UDP 出向（`sys_connect` 直接建 UDP socket）和 TCP 服务端（`sys_listen` + `sys_accept`，给 `tcp_simplehttp` 用）。**完全没有 TCP 客户端**，所以 rCore 内的程序没法主动连出去打远程 API。

目标是把 ChatECNU 的 LLM 调用搬到 rCore 里跑。因为 lose_net_stack 没 TLS、没 DNS，只能走 host 代理 —— rCore 用纯 HTTP 连 `10.0.2.2:6300`，host 上 Python 代理把请求转成 HTTPS 打 ECNU。这意味着内核必须能发起 outbound TCP，且要稳定到能跑多轮。

整套改动按"内核 TCP 客户端 → 干净的连接拆除 → 用户态 + host 代理"三层展开。中间踩了两个非平凡的坑，后面单独讲。

---

## 1. 内核：加 TCP 客户端

### 1.1 新增 `sys_connect_tcp` 系统调用
`os/src/syscall/mod.rs` 加 `SYSCALL_CONNECT_TCP: usize = 32`，dispatch 到 `sys_connect_tcp(raddr, lport, rport)`（`os/src/syscall/net.rs`）。

实现做四件事：
1. `add_socket(target, lport, rport)` **先**把 socket 注册进 SOCKET_TABLE —— 这样 SYN-ACK 到达时 handler 能按三元组找到我们。
2. 用 `lose_net_stack::TCPPacket` 拼一个 `flags=S, seq=0, ack=0` 的 SYN 包，`NET_DEVICE.transmit`。
3. `while !is_synacked(socket_index) { net_interrupt_handler(); }` 同步等握手完成。
4. 包一个 `TCP` 结构进 fd_table 返回。

注意第 3 步是无超时阻塞循环 —— 这是 lose_net_stack 的限制（详见 §4.1）。peer 不响应就硬卡，和现有 `sys_accept` 行为一致。

### 1.2 `TCP::from_existing` 复用已注册 socket
原 `TCP::new` 会自己调 `add_socket`，但出向连接里 socket 在握手前就已经注册好了，再调一次会得到 `None`（重复三元组）。新加 `TCP::from_existing(target, sport, dport, socket_index)` 直接绑已有 index，避免双重注册又能保留 `Drop` 时 `remove_socket` 的清理路径。

### 1.3 handler 识别 SYN-ACK
`os/src/net/mod.rs` 的 `net_interrupt_handler` 原来对所有带 `S` 标志的包统一走 server 路径（`check_accept`）。改成先看 `A`：

```rust
if flags.contains(TcpFlags::S) {
    if flags.contains(TcpFlags::A) {
        // SYN-ACK -> 出向 connect 的握手回复
        if let Some(socket_index) = get_socket(target, lport, rport) {
            mark_synacked(socket_index, tcp_packet.seq, tcp_packet.ack);
            let mut ack_pkt = tcp_packet.ack();
            ack_pkt.flags = TcpFlags::A;
            NET_DEVICE.transmit(&ack_pkt.build_data());
        }
        return;
    }
    // 纯 SYN -> 入向连接请求（原逻辑）
    ...
}
```

`mark_synacked` 在 `Socket` 上拨一个 `synacked: bool` 标志，同时把 peer 的 seq/ack 存进去 —— 后续 `TCP::write` 拿 `(ack, seq) = get_s_a_by_index(...)` 推出 outgoing seq=peer.ack=1（SYN 占了 byte 0）。

### 1.4 `LOSE_NET_STACK` 改为 pub
原本是 module-private 的 lazy_static，`sys_connect_tcp` 要在 syscall 层直接构造 SYN 包（拿 stack.ip / stack.mac），需要可见。同时 `NetStack(pub UPIntrFreeCell<LoseStack>)`，因为 syscall 里要 `LOSE_NET_STACK.0.exclusive_access()`。

### 1.5 用户态包装
`user/src/syscall.rs` 加 `sys_connect_tcp`，`user/src/net.rs` 暴露 `connect_tcp(ip, sport, dport) -> isize`。签名和 UDP 的 `connect` 完全对称，方便用户切换。

---

## 2. 干净的连接拆除：避免连续运行失败

`tcp_simplehttp` 这种"一发一收就退出"的用法不会暴露问题，但 agent_brain 要连续跑多次，连接拆除做得不干净就会让 SLIRP 那侧的状态累积，下一次 connect 偶发卡死。

### 2.1 `TCP::Drop` 主动发 FIN
原 `Drop` 只 `remove_socket(self.socket_index)`，对端永远等不到我们的 FIN，要靠它自己 timeout。改成 best-effort 发一个 FIN+ACK：

```rust
if let Some((seq, ack)) = get_s_a_by_index(self.socket_index) {
    // SOCKET_TABLE 存的是 (peer.seq, peer.ack)
    // 我们的 outgoing seq = peer.ack, ack = peer.seq
    let fin = TCPPacket {
        ...
        seq: ack, ack: seq,
        flags: TcpFlags::F | TcpFlags::A,
        ...
    };
    NET_DEVICE.transmit(&fin.build_data());
}
remove_socket(self.socket_index);
```

### 2.2 `Socket.fin_received` + EOF 语义
这是 §4.2 那个坑的修复。`Socket` 加 `fin_received: bool`，handler 处理 FIN 包时打标志：

```rust
} else if tcp_packet.flags.contains(TcpFlags::F) {
    let reply = tcp_packet.ack();
    NET_DEVICE.transmit(&reply.build_data());
    let mut end = reply.ack();
    end.flags |= TcpFlags::F;
    NET_DEVICE.transmit(&end.build_data());

    if let Some(socket_index) = get_socket(target, lport, rport) {
        // FIN 包可能带数据（PSH+ACK+FIN 一起来），先把数据 push 进去
        if !tcp_packet.data.is_empty() {
            push_data(socket_index, tcp_packet.data.to_vec());
            set_s_a_by_index(socket_index, tcp_packet.seq, tcp_packet.ack);
        }
        mark_fin_received(socket_index);
    }
    return; // ← 关键：和原版不同，不再 fall-through 到下面的通用 push_data
}
```

`TCP::read` 配合：buffer 空时，先看 `is_fin_received`，是则返回 0；否则才 spin 等下一个包：

```rust
fn read(&self, mut buf: UserBuffer) -> usize {
    loop {
        if let Some(data) = pop_data(self.socket_index) { ... return left; }
        if is_fin_received(self.socket_index) { return 0; }  // 新增
        net_interrupt_handler();
    }
}
```

这样 `agent_brain.rs` 在收完 Content-Length 数据后再多调一次 `read()`，能拿到 EOF 干净退出，给 SLIRP 那侧足够时间收到我们对 FIN 的 ACK，连接状态机走到 CLOSED。

---

## 3. 配套：host 代理 + 用户态 brain

`agent_brain_proxy.py`（host 上跑）：HTTP/1.0 + `Connection: close` 的极简服务器，绑 0.0.0.0:6300。POST `/ask` 收到 rCore 的问题文本，转发到 `https://chat.ecnu.edu.cn/open/api/v1/chat/completions`，把 `choices[0].message.content` 回给 rCore。HTTP/1.0 是故意的 —— 这套 lose_net_stack 处理不了 chunked / keep-alive。

`user/src/bin/agent_brain.rs`：
- `connect_tcp(10.0.2.2, ephemeral_lport, 6300)`
- 把 HTTP header + body **拼成单个 buffer 一次 write** —— `TCP::write` 不会自动推进自己的 seq，两次连续 write 会被 peer 当作重传（详见 §4.3）。
- 边读边攒，找到 `\r\n\r\n` 后解析 Content-Length，攒够字节就 break 主循环。
- break 后再起一个 drain 循环 `while read(fd, &mut buf) > 0 {}` 等 EOF，这一步是连续运行能稳定的关键。

---

## 4. 踩过的坑

### 4.1 错误假设：virtio recv 是非阻塞的
**症状**：第一版 `sys_connect_tcp` 在发 SYN 前调 `drain_rx(500)` 清理 rx 队列残包；后来 5e7 次 spin 超时机制也用 `can_recv()` 门控。结果是 `agent_brain` 跑起来直接卡死。

**根因**：看 `~/.cargo/git/checkouts/virtio-drivers-*/src/net.rs:72-84` —— `VirtIONet::recv()` 内部是：

```rust
self.recv_queue.add(...)?;        // post 一个 rx buffer
self.header.notify(...);
while !self.recv_queue.can_pop() { spin_loop(); }  // 阻塞等填充
```

`VirtIONet::new()` 启动时**根本不预先 post 任何 rx buffer**。`can_recv()` 检查的是"已被设备填充的 buffer 数"，没 post 就永远是 0。所以"先用 can_recv 探测、有就处理"这个 polling 模型在这个驱动上**完全不能用**。

`accept()` / `TCP::read` 的盲调 `net_interrupt_handler` 之所以能工作，是因为每次进去都同时 post + 等填充，是"提交一个、等一个"的同步模型。

**修复**：彻底放弃 `drain_rx` 和 `can_recv` 门控。`sys_connect_tcp` 的握手 spin 改回无脑调 `net_interrupt_handler`，等不到 SYN-ACK 就硬卡（同 accept 行为）。代价是 peer 不响应时只能 reset QEMU。要做真异步得改 virtio-drivers，工程量大，目前不值得。

`NetDevice` trait 上的 `can_recv()` 方法保留着但暂时没人用 —— 留给未来如果有人加预 post 机制时使用。

### 4.2 错误假设：FIN 包总是单独发
**症状**：基本握手 + 读写 都通了，但 `agent_brain` 收完响应后多调一次 `read()` 想等 EOF，结果永久阻塞。

**根因**：`http.server` 经常把响应数据和 FIN 打在同一个 TCP 包里（PSH+ACK+FIN）。原 handler 的 FIN 分支处理完握手关闭后会**fall-through 到下面的通用 push_data**，确实把 piggyback 的数据 push 进了 socket buffer，但**没在任何地方留下"peer 已经关了"的标记**。用户读完数据再 read 时，buffer 空，loop 等下个包，可 peer 已经不会再发了。

**修复**：handler 的 FIN 分支独立处理（自己 push 数据 + 标记 EOF），结尾 `return` 不再 fall-through。`Socket` 加 `fin_received` 字段，`TCP::read` 在 buffer 空时优先看这个标志返回 0。具体见 §2.2。

### 4.3 lose_net_stack 写完不推进自己 seq
**症状**：早期 `agent_brain` 把 HTTP request 分成 `write(header)` + `write(body)` 两次，peer 只收到第一段。

**根因**：`TCP::write` 每次都从 SOCKET_TABLE 取当前 (seq, ack) 状态填包，但**写完后不更新自己这一侧的 seq**。socket 的状态只在 handler 收到 peer 数据时 `set_s_a_by_index` 才会推进。所以两次连续 write 之间，outgoing seq 没变，peer TCP 看见两个相同 seq 的包当成重传，只保留一个。

**绕过**：用户态把 header + body 拼成一个 buffer 单次 write 完成。结构性修复要给 `TCP::write` 加"写完后 socket.ack += data.len()"逻辑，但当前所有使用模式（HTTP 单 request）单次写就够了，没动。

### 4.4 SYN 首字节被剥掉（agent_node_tcp 早期问题）
**症状**：rCore 作为 TCP server，握手后第一个 write 出去的字符串，client 端总少首字节（`op=hello` 变成 `p=hello`）。

**根因**：SYN 在 TCP 序列号空间占 1 字节。但 handler 的 `if flags.contains(TcpFlags::A) && tcp_packet.data_len == 0 { return; }` 早早把纯 ACK 包丢掉，不更新 socket 的 seq/ack。所以 rCore 在握手刚结束就 write 时，socket.ack 还是 SYN 时存的 0，outgoing seq=0，但 peer 期望的是 1 —— peer TCP 把 byte 0 当作 SYN 已消费的那个位置，丢掉首字节。

**绕过**：让 client（agent_sim_tcp.py）先发数据，rCore 后回复。peer 的第一个数据包触发 handler 的 push_data + set_s_a_by_index，socket 状态被刷新到正确值（ack=1）。从此双方进入"client 先发 → server 回"的严格交替，每次 server write 之前状态都是新鲜的。这个限制写进了 `agent_node_tcp.rs` 的开头注释。

结构性修复同 §4.3，没动。

---

## 5. 改动文件清单

内核（`os/src/`）：
- `syscall/mod.rs` —— 注册 `SYSCALL_CONNECT_TCP`
- `syscall/net.rs` —— 新增 `sys_connect_tcp`
- `net/mod.rs` —— handler 加 SYN-ACK / FIN 两个分支重写；`LOSE_NET_STACK` 改 pub
- `net/socket.rs` —— `Socket` 加 `synacked` / `fin_received` + setter/getter
- `net/tcp.rs` —— `TCP::from_existing`、`TCP::Drop` 发 FIN、`TCP::read` 识别 EOF
- `drivers/net/mod.rs` —— `NetDevice` trait 加 `can_recv()`（暂未用）
- `console.rs` + `fs/stdio.rs` —— UTF-8 字节透传修复（顺手做的，写串口时不再 `c as u8` 截断中文）

用户态（`user/src/`）：
- `syscall.rs` + `net.rs` —— `connect_tcp` 包装
- `bin/agent_brain.rs` —— rCore 内的 Agent brain，HTTP POST + 显式 drain 到 EOF
- `bin/agent_node_tcp.rs` —— TCP server 版的 agent，配合 agent_sim_tcp.py
- `bin/user_shell.rs` —— UTF-8 输入支持（顺手做的，line 缓冲改 `Vec<u8>`）

Host：
- `agent_brain_proxy.py` —— ECNU API 转发代理
- `agent_sim_tcp.py` —— TCP server 模式的 host 测试 client
