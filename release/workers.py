"""Drive the installed Rust TUI against an isolated loopback model.

Run with agentxcode on PATH. AGENTXCODE_SERVER_BIN optionally selects a local
development build. No credentials, project context or external models are used.
"""

import fcntl
import json
import os
import pty
import select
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

sys.dont_write_bytecode = True
from permissions import receive

ROLES = {"implementation plan": "PLAN", "mitigations": "REVIEW", "focused tests": "TESTS"}


class Model(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages = body.get("messages", [])
        roles = [role for keyword, role in ROLES.items() if messages and keyword in messages[0]["content"]]
        server = self.server
        server.requests.append((server.task, roles))
        if (self.path != "/v1/chat/completions" or body.get("model") != "sample" or not body.get("stream")
                or self.headers.get("Authorization") or "tools" in body or len(roles) != 1
                or len(messages) != 2 or messages[0]["role"] != "system"
                or "model ID = sample, variant = provider default." not in messages[0]["content"]
                or messages[1] != {"role": "user", "content": server.task}
                or any(s in json.dumps(body) for s in ("PRIVATE_MARKER", "RESULT_", str(server.project)))):
            server.errors.append("Unexpected request, tool capability or leaked context")
            self.send_error(400)
            return
        if server.limited:
            # Give any wrongly admitted workers time to reach this endpoint.
            # All queued workers must recheck the pause after acquiring a slot.
            time.sleep(0.35)
            self.send_response(429)
            self.send_header("Retry-After", "60")
            self.end_headers()
            self.wfile.write(b'{"error":"private-rate-limit-marker"}')
            return
        try:
            # Every participant must reach the model before any can finish.
            server.ready.wait(timeout=8)
        except threading.BrokenBarrierError:
            server.errors.append("Workers did not run concurrently")
            self.send_error(500)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        answer = f"RESULT_{server.round}_{roles[0]}"
        delta, reason = {"content": answer}, "stop"
        if server.round == 3 and roles[0] == "REVIEW":
            args = json.dumps({"path": "sentinel", "content": "overwritten"})
            function = {"name": "write", "arguments": args}
            delta = {"tool_calls": [{"index": 0, "id": "forbidden", "type": "function", "function": function}]}
            reason = "tool_calls"
        for part, finish in [(delta, None), ({}, reason)]:
            choice = {"index": 0, "delta": part, "finish_reason": finish}
            self.wfile.write(b"data: " + json.dumps({"choices": [choice]}).encode() + b"\n\n")
        self.wfile.write(b"data: [DONE]\n\n")


def check(binary, home, server, limited=False):
    server.limited = limited
    project = home / "project"
    project.mkdir()
    server.project, server.requests, server.errors = project, [], []
    provider = {
        "name": "Local test", "package": "aisdk:@ai-sdk/openai-compatible",
        "settings": {"baseURL": f"http://127.0.0.1:{server.server_port}/v1"},
        "models": {"sample": {"limit": {"context": 1000}}},
    }
    config = {"model": "loopback/sample", "providers": {"loopback": provider}}
    (project / "agentxcode.json").write_text(json.dumps(config))
    sentinel = project / "sentinel"
    sentinel.write_text("PRIVATE_MARKER")
    (project / "AGENTS.md").write_text("PRIVATE_MARKER")
    sessions = home / ".local/share/agentxcode/rust-sessions"
    env = dict(PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(home), LANG="C.UTF-8", TERM="xterm-256color")
    if os.environ.get("AGENTXCODE_SERVER_BIN"):
        env["AGENTXCODE_SERVER_BIN"] = os.environ["AGENTXCODE_SERVER_BIN"]
    recorder = home / "local-recorder"
    recorder.write_text("#!/bin/sh\ntest -z \"$TEST_API_KEY\" || exit 1\nprintf 'VoiceDraftFixture'\n")
    recorder.chmod(0o700)
    env.update(AGENTXCODE_VOICE_COMMAND=str(recorder), TEST_API_KEY="private-fixture")
    if limited:
        env["AGENTXCODE_MAX_PARALLEL_REQUESTS"] = "1"
    master, slave = pty.openpty()

    def submit(number, command, task):
        roles = ["PLAN", "REVIEW"] + (["TESTS"] if command == "swarm" else [])
        server.round, server.task, server.ready = number, task, threading.Barrier(len(roles))
        # Let the TUI apply the previous idle event before steering a new turn.
        time.sleep(0.25)
        os.write(master, f"/{command} {task}".encode())
        receive(child, master, task.split()[-1].encode())
        os.write(master, b"\r")
        markers = [f"RESULT_{number}_{role}" for role in roles]
        if number == 3:
            markers[-1] = "unavailable tool"
        receive(child, master, *(m.encode() for m in markers))
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            files = list(sessions.glob("ses_*.json"))
            if len(files) == 1:
                saved = json.loads(files[0].read_text())
                answers = [m for m in saved["messages"] if m["type"] == "assistant"]
                if len(answers) == number and saved["info"].get("outcome") == "succeeded":
                    content = answers[-1]["content"]
                    report = "".join(p["text"] for p in content if p["type"] == "text")
                    if (any(p["type"] != "text" for p in content) or any(s not in report for s in markers)
                            or f"{len(roles)} independent model requests" not in report):
                        raise RuntimeError("Unexpected worker report or accepted tool")
                    break
            time.sleep(0.05)
        else:
            raise RuntimeError("Worker report did not settle in the original session")
        actual = [role for prompt, roles_seen in server.requests if prompt == task for role in roles_seen]
        if server.errors or sorted(actual) != sorted(roles) or sentinel.read_text() != "PRIVATE_MARKER":
            raise RuntimeError(f"Invalid worker execution {server.requests!r}, {server.errors!r}")
        print(f"/{command} passed with {len(roles)} concurrent text-only requests", flush=True)

    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 42, 120, 0, 0))
        with subprocess.Popen([binary, "--standalone", "--auto"], cwd=project, env=env,
                              stdin=slave, stdout=slave, stderr=slave) as child:
            try:
                receive(child, master, b"Ask anything", b"sample")
                if limited:
                    server.task = "Test cooldown"
                    os.write(master, b"/swarm Test cooldown")
                    receive(child, master, b"cooldown")
                    os.write(master, b"\r")
                    receive(child, master, b"429")
                    deadline = time.monotonic() + 8
                    while time.monotonic() < deadline:
                        files = list(sessions.glob("ses_*.json"))
                        if len(files) == 1:
                            saved = files[0].read_text()
                            if "private-rate-limit-marker" in saved:
                                raise RuntimeError("Leaked confidential rate-limit response")
                            if saved.count("HTTP 429") >= 3:
                                break
                        if select.select([master], [], [], 0.05)[0]:
                            os.read(master, 65536)
                    else:
                        raise RuntimeError("The three workers did not report their rate limits")
                    if server.errors or len(server.requests) != 1:
                        raise RuntimeError("Queued workers did not honor a shared cooldown")
                    time.sleep(0.25)
                    os.write(master, b"\x03")
                    deadline = time.monotonic() + 10
                    while child.poll() is None and time.monotonic() < deadline:
                        if select.select([master], [], [], 0.05)[0]:
                            os.read(master, 65536)
                    if child.wait(timeout=1) or len(server.requests) != 1:
                        raise RuntimeError("Unexpected retry or exit status after cooldown")
                    print("One in-flight request, two queued workers stopped after HTTP 429", flush=True)
                    return
                submit(1, "subagent", "Assess previous design")
                submit(2, "swarm", "Review a new proposal")
                submit(3, "subagent", "Handle unexpected output")
                time.sleep(0.4)
                os.write(master, b"/context")
                receive(child, master, b"context")
                os.write(master, b"\r")
                receive(child, master, b"Context usage", b"Session totals")
                if len(server.requests) != 7:
                    raise RuntimeError("The local context dialog contacted a model")
                print("/context displayed usage without another model call", flush=True)
                os.write(master, b"\x1b")
                # Drain the session redraw after closing the dialog. A full
                # pseudo-terminal can otherwise block the renderer on exit.
                deadline = time.monotonic() + 0.5
                while time.monotonic() < deadline:
                    if select.select([master], [], [], 0.05)[0]:
                        os.read(master, 65536)
                os.write(master, b"/voice")
                receive(child, master, b"voice")
                os.write(master, b"\r")
                receive(child, master, b"VoiceDraftFixture")
                time.sleep(0.3)
                if len(server.requests) != 7:
                    raise RuntimeError("Voice input was sent without review")
                print("/voice drafted a local transcript without credentials or a model call", flush=True)
                os.write(master, b"\x03")
                time.sleep(0.15)
                os.write(master, b"\x03")
                deadline = time.monotonic() + 15
                while child.poll() is None and time.monotonic() < deadline:
                    if select.select([master], [], [], 0.1)[0]:
                        os.read(master, 65536)
                if child.wait(timeout=1) or len(server.requests) != 7:
                    raise RuntimeError("Unexpected exit status or request count")
            finally:
                if child.poll() is None:
                    child.kill()
    finally:
        os.close(master)
        os.close(slave)


if __name__ == "__main__":
    binary = shutil.which("agentxcode")
    if not binary:
        raise RuntimeError("agentxcode must be on PATH")
    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            with tempfile.TemporaryDirectory(prefix="agentxcode-workers-") as directory:
                check(binary, Path(directory), server)
            with tempfile.TemporaryDirectory(prefix="agentxcode-limits-") as directory:
                check(binary, Path(directory), server, limited=True)
        finally:
            server.shutdown()
            thread.join()
