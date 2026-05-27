#!/usr/bin/env python3
"""
Host-side HTTP proxy that lets rCore (which has no TLS / no DNS) reach the
ChatECNU LLM API.

    rCore  --HTTP/plain-->  this proxy (127.0.0.1:6300)
                                |
                                +--HTTPS-->  https://chat.ecnu.edu.cn/...

Pairs with user/src/bin/agent_brain.rs.

Run:
    export ECNU_API_KEY="sk-5130e225762d478da8231a91c5f77abd"        # required
    python3 agent_brain_proxy.py
Then inside rCore shell:
    agent_brain

The proxy speaks a deliberately tiny HTTP dialect (HTTP/1.0, Connection:
close, one request per connection) to match what the rCore TCP stack can
actually do.
"""
import http.server
import json
import os
import sys
import requests

LISTEN_HOST = "0.0.0.0"
LISTEN_PORT = 6300

UPSTREAM_URL = "https://chat.ecnu.edu.cn/open/api/v1/chat/completions"
MODEL = os.environ.get("ECNU_MODEL", "ecnu-plus")
SYSTEM_PROMPT = os.environ.get(
    "ECNU_SYSTEM",
    "你是华东师范大学大模型ChatECNU。请用简洁的英文回答。",
)


def call_ecnu(question: str) -> str:
    payload = {
        "model": MODEL,
        "messages": [
            {"role": "system", "content": SYSTEM_PROMPT},
            {"role": "user", "content": question},
        ],
        "stream": False,
    }
    headers = {
        "Authorization": f"Bearer sk-5130e225762d478da8231a91c5f77abd",
        "Content-Type": "application/json",
    }

    try:
        response = requests.post(
            UPSTREAM_URL,
            headers=headers,
            json=payload,
            timeout=60,
        )
        response.raise_for_status()
        data = response.json()
    except requests.HTTPError as e:
        status_code = e.response.status_code if e.response is not None else "unknown"
        body = e.response.text if e.response is not None else str(e)
        return f"[proxy error] HTTP {status_code}: {body}"
    except requests.RequestException as e:
        return f"[proxy error] {type(e).__name__}: {e}"
    except json.JSONDecodeError as e:
        return f"[proxy error] invalid JSON response: {e}"

    try:
        return data["choices"][0]["message"]["content"]
    except (KeyError, IndexError, TypeError):
        return f"[proxy error] unexpected response shape: {json.dumps(data, ensure_ascii=False)[:500]}"


class Handler(http.server.BaseHTTPRequestHandler):
    # Force HTTP/1.0 so we send Connection: close and a real EOF after the body
    # -- the rCore stack handles that better than HTTP/1.1 keep-alive.
    protocol_version = "HTTP/1.0"

    def log_message(self, fmt, *args):
        sys.stderr.write("[proxy] " + (fmt % args) + "\n")

    def do_POST(self):
        n = int(self.headers.get("Content-Length", "0"))
        question = self.rfile.read(n).decode("utf-8", errors="replace").strip()
        print(f"[proxy] <<< rCore asks: {question!r}", file=sys.stderr)

        answer = call_ecnu(question)
        print(f"[proxy] >>> LLM says: {answer!r}", file=sys.stderr)

        body = answer.encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "text/plain; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        # tiny health endpoint
        body = b"ok\n"
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)


def main() -> int:
    srv = http.server.HTTPServer((LISTEN_HOST, LISTEN_PORT), Handler)
    print(
        f"[proxy] listening on {LISTEN_HOST}:{LISTEN_PORT}  (upstream: {UPSTREAM_URL}, model={MODEL})",
        file=sys.stderr,
    )
    try:
        srv.serve_forever()
    except KeyboardInterrupt:
        pass
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
