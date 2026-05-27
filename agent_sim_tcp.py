#!/usr/bin/env python3
"""
TCP version of the simulated AI Agent driver.

Pairs with user/src/bin/agent_node_tcp.rs.

Topology:
    host (this script, TCP client) <--> QEMU hostfwd tcp::6201 --> guest:80 (rCore)

Run order:
    Terminal 1:  cd os && make run        # then in rCore shell: agent_node_tcp
    Terminal 2:  python3 agent_sim_tcp.py

Important protocol note for this rCore TCP stack
------------------------------------------------
The kernel's lose_net_stack only refreshes the connection's outgoing seq/ack
when an incoming data packet arrives -- pure ACKs are dropped (see
os/src/net/mod.rs). That means the side that writes first after the handshake
will have its first data byte silently dropped by the peer's TCP layer
(the byte falls in the same seq slot the SYN already consumed).

Workaround: the *client* (this script) always sends first. rCore reads our
frame, which updates its state, and only then writes its reply. From there we
keep a strict alternating read/write rhythm so every kernel write is preceded
by a client packet that refreshes the stored seq/ack.

Frames are key=value lines terminated by a blank line ("\\n\\n").
"""
import socket
import sys
import time

GUEST_ADDR = ("127.0.0.1", 6201)  # host port -> guest:80


def parse(buf: bytes) -> dict:
    out = {}
    for line in buf.decode("utf-8", errors="replace").splitlines():
        line = line.strip()
        if not line or "=" not in line:
            continue
        k, _, v = line.partition("=")
        out[k] = v
    return out


def build_frame(**kv) -> bytes:
    body = "".join(f"{k}={v}\n" for k, v in kv.items())
    return (body + "\n").encode("utf-8")  # trailing blank line = frame end


def recv_frame(sock: socket.socket, timeout: float = 5.0) -> bytes:
    """Read until we see a blank-line frame terminator."""
    sock.settimeout(timeout)
    buf = b""
    while b"\n\n" not in buf:
        chunk = sock.recv(4096)
        if not chunk:
            break
        buf += chunk
    return buf


def main() -> int:
    print(f"[agent_sim_tcp] connecting to {GUEST_ADDR}...", file=sys.stderr)
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    sock.connect(GUEST_ADDR)
    print("[agent_sim_tcp] connected", file=sys.stderr)

    # Host writes first. rCore reads and replies with its own hello.
    sock.sendall(build_frame(op="hello", node="agent_sim_tcp"))
    print("[agent_sim_tcp] >>> hello")
    buf = recv_frame(sock)
    if not buf:
        print("[agent_sim_tcp] no hello reply", file=sys.stderr)
        return 1
    hello = parse(buf)
    print(f"[agent_sim_tcp] <<< {hello}")
    if hello.get("op") != "hello":
        print(f"[agent_sim_tcp] unexpected reply: {hello}", file=sys.stderr)
        return 1

    # Scripted Agent loop.
    script = [
        ("tools", ""),
        ("pid", ""),
        ("echo", "hello over TCP"),
        ("uptime", ""),
        ("add", "40,2"),
        ("echo", "ping #2"),
        ("nope", "should-fail"),
    ]

    for i, (tool, arg) in enumerate(script, start=1):
        sock.sendall(build_frame(op="call", id=i, tool=tool, arg=arg))
        print(f"[agent_sim_tcp] >>> call id={i} tool={tool} arg={arg!r}")
        try:
            buf = recv_frame(sock)
        except socket.timeout:
            print(f"[agent_sim_tcp] timeout id={i}", file=sys.stderr)
            continue
        if not buf:
            print(f"[agent_sim_tcp] connection closed before reply id={i}",
                  file=sys.stderr)
            break
        print(f"[agent_sim_tcp] <<< {parse(buf)}")
        time.sleep(0.3)

    # Polite shutdown.
    sock.sendall(build_frame(op="bye", id=0))
    try:
        bye = recv_frame(sock, timeout=2.0)
        if bye:
            print(f"[agent_sim_tcp] <<< {parse(bye)}")
    except socket.timeout:
        pass

    sock.close()
    print("[agent_sim_tcp] script done")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
