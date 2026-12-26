"""Exercise real write approval and rejection in the installed Linux terminal.

Run with agentxcode on PATH. The only model is a loopback HTTP fixture.
Each case starts in a fresh project and home without inherited credentials.
"""

import fcntl
import json
import os
import pty
import re
import select
import shutil
import struct
import subprocess
import tempfile
import termios
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Model(BaseHTTPRequestHandler):
    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path != "/v1/chat/completions" or request.get("model") != "sample" or not request.get("stream"):
            self.send_error(400)
            return
        self.server.requests.append(request)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def event(delta, finish=None):
            choice = dict(index=0, delta=delta, finish_reason=finish)
            body = dict(id="chatcmpl-demo", object="chat.completion.chunk", created=1, model="sample", choices=[choice])
            self.wfile.write(b"data: " + json.dumps(body).encode() + b"\n\n")

        if len(self.server.requests) == 1:
            event({"role": "assistant", "content": "Ready to write."})
            args = json.dumps({"path": "note.txt", "content": "updated content"})
            function = {"name": "write", "arguments": args}
            event({"tool_calls": [{"index": 0, "id": "call_demo", "type": "function", "function": function}]})
            event({}, "tool_calls")
        else:
            event({"role": "assistant", "content": "Tool result received"})
            event({}, "stop")
        self.wfile.write(b"data: [DONE]\n\n")


def receive(child, master, *words):
    end = time.monotonic() + 30
    buf = bytearray()
    while time.monotonic() < end and child.poll() is None:
        if not select.select([master], [], [], 0.5)[0]:
            continue
        data = os.read(master, 65536)
        if not data:
            break
        if b"\x1b[6n" in data:
            os.write(master, b"\x1b[1;1R")
        if b"\x1b[c" in data:
            os.write(master, b"\x1b[?1;2c")
        buf.extend(data)
        text = re.sub(rb"\x1b\[[0-9;:?]*[a-zA-Z]", b"", buf)
        if all(word in text for word in words):
            return
    raise RuntimeError(f"Expected {words!r}, received {bytes(buf[-2000:])!r}")


def check(binary, home, server, approve):
    project = home / "project"
    project.mkdir()
    provider = {
        "name": "Local test", "package": "aisdk:@ai-sdk/openai-compatible",
        "settings": {"baseURL": f"http://127.0.0.1:{server.server_port}/v1"},
        "models": {"sample": {}},
    }
    config = {"model": "loopback/sample", "providers": {"loopback": provider}}
    (project / "agentxcode.json").write_text(json.dumps(config))
    target = project / "note.txt"
    target.write_text("original")
    env = dict(PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(home), LANG="C.UTF-8", TERM="xterm-256color")
    server.requests = []
    master, slave = pty.openpty()
    cols = 110 if approve else 40
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 31, cols, 0, 0))
    try:
        # Even --auto must leave these explicitly required decisions to the user.
        with subprocess.Popen([binary, "--standalone", "--auto"], cwd=project, env=env,
                              stdin=slave, stdout=slave, stderr=slave) as child:
            try:
                receive(child, master, b"Ask anything", b"sample")
                os.write(master, b"Change the note")
                receive(child, master, b"Change the note")
                os.write(master, b"\r")
                receive(child, master, b"Permission required", b"Edit note.txt", b"updated content", b"Allow once", b"Reject")
                if target.read_text() != "original" or len(server.requests) != 1:
                    raise RuntimeError("The requested operation ran before approval")
                if approve:
                    os.write(master, b"\r")
                    receive(child, master, b"Tool result received")
                    if target.read_text() != "updated content" or len(server.requests) != 2:
                        raise RuntimeError("Approved write did not complete exactly once")
                    reply = server.requests[1]["messages"][-1]
                    if reply["role"] != "tool" or reply["tool_call_id"] != "call_demo" or "note.txt" not in reply["content"]:
                        raise RuntimeError(f"Invalid tool result {reply!r}")
                else:
                    os.write(master, b"\x1b")
                    receive(child, master, b"Permission denied")
                os.write(master, b"\x03")
                if child.wait(timeout=15):
                    raise RuntimeError(f"Terminal exited with status {child.returncode}")
            finally:
                if child.poll() is None:
                    child.kill()
    finally:
        os.close(master)
        os.close(slave)
    if not approve and (target.read_text() != "original" or len(server.requests) != 1):
        raise RuntimeError("Rejected write changed the file or sent another request")
    print(f"{cols}-column terminal passed {'approval' if approve else 'rejection'}", flush=True)


if __name__ == "__main__":
    binary = shutil.which("agentxcode")
    if not binary:
        raise RuntimeError("agentxcode must be on PATH")
    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            for approve in (False, True):
                with tempfile.TemporaryDirectory(prefix="agentxcode-permissions-") as directory:
                    check(binary, Path(directory), server, approve)
        finally:
            server.shutdown()
            worker.join()
