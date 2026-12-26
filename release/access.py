"""Drive /models with disposable credentials and a provider that changes its mind."""
import base64
import fcntl
import hashlib
import http.client
import json
import os
import pty
import re
import secrets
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
from urllib.parse import urlsplit


KEY = "dummy-private-credential"


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path != "/v1/models" or self.headers.get("Authorization") != "Bearer " + KEY:
            self.send_error(401)
            return
        self.server.probes += 1
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(b'{"data":[{"id":"BasicModel"},{"id":"OtherModel"}]}')

    def do_POST(self):
        payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append((self.path, payload.get("model"), self.headers.get("Authorization")))
        self.send_response(403)
        self.end_headers()
        # An error message from the provider must never be echoed in the TUI.
        self.wfile.write(b'{"error":{"message":"dummy-private-credential"}}')


def check(home, server):
    server.probes, server.calls = 0, []
    provider = {"name": "Fixture", "settings": {
        "baseURL": f"http://127.0.0.1:{server.server_port}/v1", "apiKey": KEY},
        "models": {"BasicModel": {}, "OtherModel": {}, "RestrictedModel": {}}}
    config = {"model": "fixture/BasicModel", "providers": {"fixture": provider}}
    env = dict(PATH=os.environ["PATH"], HOME=home, TMPDIR=home, LANG="C.UTF-8", TERM="xterm-256color",
               AGENTXCODE_CONFIG_CONTENT=json.dumps(config))
    master, slave = pty.openpty()

    def screen(*markers):
        out = bytearray()
        end = time.monotonic() + 15
        while time.monotonic() < end and child.poll() is None:
            if not select.select([master], [], [], 0.1)[0]:
                continue
            data = os.read(master, 65536)
            if b"\x1b[6n" in data:
                os.write(master, b"\x1b[1;1R")
            if b"\x1b[c" in data:
                os.write(master, b"\x1b[?1;2c")
            out.extend(data)
            text = re.sub(rb"\x1b\[[0-9;:?]*[a-zA-Z]", b"", out)
            assert KEY.encode() not in text and b"RestrictedModel" not in text
            if all(marker in text for marker in markers):
                return text
        raise RuntimeError(f"Missing {markers} in terminal")

    def drain(seconds):
        # Keep reading while the dialog redraws and the renderer exits. A
        # full PTY can block the TUI before it receives the next key.
        deadline = time.monotonic() + seconds
        while child.poll() is None and time.monotonic() < deadline:
            if select.select([master], [], [], 0.05)[0]:
                assert KEY.encode() not in os.read(master, 65536)

    def picker():
        drain(0.4)
        os.write(master, b"/models")
        screen(b"models")
        os.write(master, b"\r")
        return screen(b"Search models", b"OtherModel")

    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
        with subprocess.Popen([shutil.which("agentxcode"), "--standalone"], cwd=home, env=env,
                              stdin=slave, stdout=slave, stderr=slave) as child:
            try:
                screen(b"Ask anything", b"BasicModel")
                assert b"BasicModel" in picker()
                os.write(master, b"\x1b")
                drain(0.5)
                os.write(master, b"Test access")
                screen(b"Test access")
                os.write(master, b"\r")
                screen(b"403")
                assert b"BasicModel" not in picker()
                assert server.probes == 1
                assert server.calls == [("/v1/chat/completions", "BasicModel", "Bearer " + KEY)]
                os.write(master, b"\x1b")
                drain(0.5)
                os.write(master, b"\x03")
                drain(12)
                if child.wait(timeout=1):
                    raise RuntimeError("TUI exited unsuccessfully")
            finally:
                if child.poll() is None:
                    child.kill()
    finally:
        os.close(master)
        os.close(slave)
    for path in (Path(home) / ".local/share/agentxcode/rust-sessions").glob("*.json"):
        assert KEY.encode() not in path.read_bytes()
    print("Model picker filtered the account list, removed a denied model and suppressed the error body")


def check_plan(binary, home, server):
    """Use a temporary, fresh plan cache, never a real sign-in or model request."""
    data = Path(home) / ".local/share/agentxcode"
    plan = data / "chatgpt"
    plan.mkdir(mode=0o700, parents=True)
    identity = ["dummy-client", "dummy-subject"]
    binding = hashlib.sha256(json.dumps(identity, separators=(",", ":")).encode()).digest()
    registration = base64.urlsafe_b64encode(binding).decode().rstrip("=")
    profile = {"revision": "fixture", "ext_agent_host_id": "test", "account": {
        "client_id": identity[0], "subject": identity[1], "session": {
            "id_token": "dummy-id", "access_token": "dummy-plan-token", "scopes": ["chatgpt.tokens.use.direct"],
            "expires_at": 9999999999, "refresh_after": 9999999999}}}
    account = plan / "account.json"
    account.write_text(json.dumps(profile))
    account.chmod(0o600)

    def listing(models):
        path = data / "chatgpt-models.json"
        path.write_text(json.dumps({"registration": registration, "models": models}))
        path.chmod(0o600)

    listing({"PlanOnly": {"name": "Fixture · Using ChatGPT plan"}})
    secret = secrets.token_urlsafe(28)
    auth = "Basic " + base64.b64encode(("opencode:" + secret).encode()).decode()
    provider = {"settings": {"apiKey": KEY, "baseURL": f"http://127.0.0.1:{server.server_port}/v1"},
                "models": {"BasicModel": {"releaseDate": "2025-01-01"}, "PlanOnly": {}}}
    config = {"providers": {"fixture": provider}}
    env = dict(HOME=home, PATH=os.environ["PATH"], TMPDIR=home, OPENCODE_PASSWORD=secret,
               AGENTXCODE_CONFIG_CONTENT=json.dumps(config), HTTPS_PROXY="http://127.0.0.1:1", NO_PROXY="127.0.0.1")
    with subprocess.Popen([binary, "serve", "--stdio"], cwd=home, env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
        try:
            if not select.select([child.stdout], [], [], 15)[0]:
                raise RuntimeError("Plan fixture service did not start")
            url = urlsplit(json.loads(child.stdout.readline())["url"])
            assert url.hostname == "127.0.0.1" and url.port

            def get(route):
                client = http.client.HTTPConnection(url.hostname, url.port, timeout=12)
                try:
                    client.request("GET", route, headers={"Authorization": auth})
                    response = client.getresponse()
                    body = response.read()
                    assert response.status == 200
                    assert all(value.encode() not in body for value in (secret, KEY, "dummy-plan-token"))
                    return json.loads(body)["data"]
                finally:
                    client.close()

            assert {(item["providerID"], item["id"]) for item in get("/api/model")} == {
                ("openai-chatgpt", "PlanOnly"), ("fixture", "BasicModel")}
            assert get("/api/model/default")["providerID"] == "openai-chatgpt"
            listing({})
            assert get("/api/model/default") is None
            assert len(server.calls) == 1
            print("A connected plan won over the newer API model and an empty plan prevented paid fallback")
        finally:
            child.stdin.close()
            try:
                child.wait(timeout=12)
            except subprocess.TimeoutExpired:
                child.kill()
                raise


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as home, ThreadingHTTPServer(("127.0.0.1", 0), Provider) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            check(home, server)
            with tempfile.TemporaryDirectory() as other:
                check_plan(os.path.abspath(sys.argv[1]), other, server)
        finally:
            server.shutdown()
            thread.join()
