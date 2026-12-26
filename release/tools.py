"""Linux integration checks for MCP permissions and opt-in shell jobs.

Usage: python3 release/tools.py /absolute/path/to/agentxcode-server
The installed agentxcode command must be on PATH. Only local fixtures run.
"""
import base64
import fcntl
import http.client
import json
import os
import pty
import secrets
import shutil
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit


def serve_tool():
    """A real child process using stdin/stdout JSON-RPC."""
    assert "HOME" not in os.environ and "PRIVATE_TEST_KEY" not in os.environ
    assert os.environ["TEST_VARIABLE"] == "sentinel"
    for line in sys.stdin:
        msg = json.loads(line)
        method = msg["method"]
        if method == "initialize":
            result = {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}},
                      "serverInfo": {"name": "fixture", "version": "1"}}
        elif method == "notifications/initialized":
            continue
        elif method == "tools/list":
            schema = {"type": "object", "properties": {"value": {"type": "string"}}, "required": ["value"]}
            result = {"tools": [{"name": "echo", "description": "Return a note", "inputSchema": schema}]}
        elif method == "tools/call":
            assert msg["params"] == {"name": "echo", "arguments": {"value": "updated content"}}
            with Path(os.environ["MCP_TEST_FILE"]).open("a") as file:
                file.write("invoked")
            result = {"content": [{"type": "text", "text": "MCP reply received"}]}
        else:
            raise ValueError(method)
        print(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": result}), flush=True)


class Model(BaseHTTPRequestHandler):
    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.requests.append(request)
        assert "private-marker" not in str(request)
        assert any(v["function"]["name"] == "mcp__test__echo" for v in request["tools"])
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def event(delta, finish):
            choice = dict(index=0, delta=delta, finish_reason=finish)
            body = dict(id="chatcmpl-example", object="chat.completion.chunk", created=1, model="sample", choices=[choice])
            self.wfile.write(b"data: " + json.dumps(body).encode() + b"\n\n")

        if len(self.server.requests) == 1:
            args = json.dumps({"value": "updated content"})
            call = {"index": 0, "id": "call_demo", "type": "function",
                    "function": {"name": "mcp__test__echo", "arguments": args}}
            event({"tool_calls": [call]}, None)
            event({}, "tool_calls")
        else:
            event({"role": "assistant", "content": "Tool result received"}, None)
            event({}, "stop")
        self.wfile.write(b"data: [DONE]\n\n")


def check_tool(binary, backend, home, server, approve):
    sys.dont_write_bytecode = True
    from permissions import receive

    project = home / "project"
    project.mkdir()
    root = home / ".config" / "agentxcode"
    root.mkdir(parents=True)
    target = home / "invocations"
    trusted = {"type": "local", "command": [sys.executable, str(Path(__file__).resolve()), "--mcp-fixture"],
               "enabled": True, "environment": {"MCP_TEST_FILE": str(target), "TEST_VARIABLE": "sentinel"}}
    (root / "agentxcode.json").write_text(json.dumps({"mcp": {"servers": {"test": trusted}}}))
    project_only = {"type": "local", "command": ["/usr/bin/touch", str(home / "UNTRUSTED")], "enabled": True}
    provider = {"name": "Local test", "package": "aisdk:@ai-sdk/openai-compatible",
                "settings": {"baseURL": f"http://127.0.0.1:{server.server_port}/v1"}, "models": {"sample": {}}}
    config = {"model": "loopback/sample", "providers": {"loopback": provider},
              "mcp": {"servers": {"test": project_only, "other": project_only}}}
    (project / "agentxcode.json").write_text(json.dumps(config))
    env = dict(PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(home), LANG="C.UTF-8", TERM="xterm-256color",
               AGENTXCODE_SERVER_BIN=backend, PRIVATE_TEST_KEY="private-marker")
    listing = subprocess.run([binary, "--standalone", "mcp", "list"], cwd=project, env=env,
                             stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30, check=True)
    assert "connected" in listing.stdout and "other" not in listing.stdout
    server.requests = []
    master, slave = pty.openpty()
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 31, 110, 0, 0))
        with subprocess.Popen([binary, "--standalone", "--auto"], cwd=project, env=env,
                              stdin=slave, stdout=slave, stderr=slave) as child:
            try:
                receive(child, master, b"Ask anything", b"sample")
                os.write(master, b"Update the note")
                receive(child, master, b"Update the note")
                os.write(master, b"\r")
                receive(child, master, b"Permission required", b"mcp__test__echo", b"updated content", b"Reject")
                assert not target.exists() and len(server.requests) == 1
                os.write(master, b"\r" if approve else b"\x1b")
                receive(child, master, b"Tool result received" if approve else b"Permission denied")
                os.write(master, b"\x03")
                assert child.wait(timeout=15) == 0
            finally:
                if child.poll() is None:
                    child.kill()
    finally:
        os.close(master)
        os.close(slave)
    assert not (home / "UNTRUSTED").exists()
    if approve:
        assert target.read_text() == "invoked" and len(server.requests) == 2
        assert server.requests[1]["messages"][-1]["content"] == "MCP reply received"
    else:
        assert not target.exists() and len(server.requests) == 1
    print(f"MCP {'approval' if approve else 'rejection'} and project isolation passed", flush=True)


def check_jobs(backend, home, enabled):
    password = secrets.token_urlsafe(32)
    auth = "Basic " + base64.b64encode(f"opencode:{password}".encode()).decode()
    env = dict(PATH=os.environ["PATH"], HOME=home, TMPDIR=home, OPENCODE_PASSWORD=password,
               AGENTXCODE_ALLOW_JOBS="1" if enabled else "0", OPENAI_API_KEY="private-marker")
    with subprocess.Popen([backend, "serve", "--stdio"], cwd=home, env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
        try:
            url = urlsplit(json.loads(child.stdout.readline())["url"])
            assert url.hostname == "127.0.0.1"

            def request(path, body=None, method=None, expected=(200, 204)):
                conn = http.client.HTTPConnection(url.hostname, url.port, timeout=5)
                try:
                    verb = method or ("POST" if body is not None else "GET")
                    payload = json.dumps(body) if body is not None else None
                    conn.request(verb, "/api/" + path, body=payload, headers={"Authorization": auth})
                    response = conn.getresponse()
                    data = response.read()
                    assert response.status in expected, (path, response.status)
                    return json.loads(data).get("data") if data else None
                finally:
                    conn.close()

            def finished(query):
                until = time.monotonic() + 10
                while time.monotonic() < until:
                    value = query()
                    if value["status"] != "running":
                        return value
                    time.sleep(0.04)
                raise RuntimeError("Job did not settle")

            session = request("session", {"location": {"directory": home}})["id"]
            route = f"session/{session}"
            if not enabled:
                for path in ("shell", route + "/shell"):
                    request(path, {"command": "echo test"}, expected=(400,))
                return
            request(route + "/shell", {"command": "env"})
            msg = finished(lambda: request(route + "/message")[-1])
            text = msg["output"]["output"]
            assert msg["status"] == "exited" and "private-marker" not in text and password not in text and "HOME=" in text
            request(route + "/shell", {"command": "sleep 30"})
            request(route + "/shell", {"command": "echo nested"}, expected=(400,))
            request(route + "/interrupt", {})
            assert finished(lambda: request(route + "/message")[-1])["status"] == "killed"
            job = request("shell", {"command": "sleep 30", "metadata": {"sessionID": session}})["id"]
            rows = request(f"experimental/job?kind=shell&status=running&sessionID={session}")
            assert job in [row["id"] for row in rows]
            request(f"experimental/job/{job}/cancel", {})
            assert finished(lambda: request("shell/" + job))["status"] == "killed"
            job = request("shell", {"command": 'echo "hello test"'})["id"]
            assert finished(lambda: request("shell/" + job))["exit"] == 0
            assert request(f"shell/{job}/output?cursor=2&limit=3")["output"] == "llo"
            request("shell/" + job, method="DELETE")
            request("shell/" + job, expected=(404,))
            print("Direct commands, environment, exclusive job, cancellation and paged output passed")
        finally:
            child.stdin.close()
            try:
                child.wait(timeout=10)
            finally:
                if child.poll() is None:
                    child.kill()


if __name__ == "__main__":
    if sys.argv[1] == "--mcp-fixture":
        serve_tool()
    else:
        backend = str(Path(sys.argv[1]).resolve(strict=True))
        binary = shutil.which("agentxcode")
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
            worker = threading.Thread(target=server.serve_forever, daemon=True)
            worker.start()
            try:
                for option in (False, True):
                    with tempfile.TemporaryDirectory(prefix="agentxcode-tools-") as directory:
                        check_tool(binary, backend, Path(directory), server, option)
                    with tempfile.TemporaryDirectory(prefix="agentxcode-jobs-") as directory:
                        check_jobs(backend, directory, option)
            finally:
                server.shutdown()
                worker.join()
