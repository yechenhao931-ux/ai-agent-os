#!/usr/bin/env python3
"""
Simulated AI Agent talking to a rCore user-space agent_node over UDP.

How it works:
  1. Bind localhost:26099 and wait for the rCore guest to send the 'hello' packet.
     (rCore must initiate first because QEMU user-mode NAT requires the guest
      to open the path; host cannot push unsolicited packets.)
  2. Once registered, send a scripted sequence of "tool calls" to the guest.
  3. Print each reply.

Wire format (text, line-based key=value):
  host -> guest (tool call):
      op=call
      id=<int>
      tool=<name>
      arg=<string>
  guest -> host (reply):
      op=reply
      id=<int>
      status=ok|err
      result=<string>

Run:
  Terminal 1:  python3 agent_sim.py
  Terminal 2:  cd os && make run     # then in rCore shell: agent_node
"""
import socket
import sys
import time

LISTEN_ADDR = ("0.0.0.0", 26099)


def parse(buf: bytes) -> dict:
    out = {}
    for line in buf.decode("utf-8", errors="replace").splitlines():
        line = line.strip()
        if not line or "=" not in line:
            continue
        k, _, v = line.partition("=")
        out[k] = v
    return out


def build_call(req_id: int, tool: str, arg: str = "") -> bytes:
    return f"op=call\nid={req_id}\ntool={tool}\narg={arg}\n".encode("utf-8")


def main() -> int:
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.bind(LISTEN_ADDR)
    print(f"[agent_sim] listening on {LISTEN_ADDR}, waiting for rCore hello...",
          file=sys.stderr)

    buf, raddr = sock.recvfrom(4096)
    msg = parse(buf)
    print(f"[agent_sim] hello from {raddr}: {msg}")
    if msg.get("op") != "hello":
        print(f"[agent_sim] unexpected first packet: {msg}", file=sys.stderr)
        return 1

    # Scripted tool-call sequence demonstrating the Agent Loop.
    script = [
        ("tools", ""),
        ("pid", ""),
        ("echo", "hello from host agent"),
        ("uptime", ""),
        ("echo", "ping #2"),
        ("nope", "should-fail"),
    ]

    for i, (tool, arg) in enumerate(script, start=1):
        pkt = build_call(i, tool, arg)
        sock.sendto(pkt, raddr)
        print(f"[agent_sim] >>> call id={i} tool={tool} arg={arg!r}")

        sock.settimeout(5.0)
        try:
            buf, _ = sock.recvfrom(4096)
        except socket.timeout:
            print(f"[agent_sim] timeout waiting for reply to id={i}",
                  file=sys.stderr)
            continue
        reply = parse(buf)
        print(f"[agent_sim] <<< {reply}")
        time.sleep(0.5)

    print("[agent_sim] script done")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
