"""Exercise the installed Rust service with an isolated, keyless test model."""

import base64
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import secrets
import select
import subprocess
import sys
import tempfile
import threading
import time
from urllib.parse import urlencode, urlsplit

ROOT = "/api/experimental/automation"


class Model(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.requests.append((self.path, self.headers.get("Authorization"), req))
        result = {"choices": [{"index": 0, "delta": {"role": "assistant", "content": "Test response"}}]}
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.wfile.write(f"data: {json.dumps(result)}\n\ndata: [DONE]\n\n".encode())


def check(binary, home, model):
    password = secrets.token_urlsafe(32)
    basic = base64.b64encode(("opencode:" + password).encode()).decode()
    env = dict(HOME=home, PATH=os.environ["PATH"], TMPDIR=home, OPENCODE_PASSWORD=password)
    provider = {"name": "Local test", "package": "aisdk:@ai-sdk/openai-compatible",
                "settings": {"baseURL": f"http://127.0.0.1:{model.server_port}/v1"},
                "models": {"sample": {"variants": ["low", "high"]}}}
    Path(home, "agentxcode.json").write_text(json.dumps({"providers": {"loopback": provider}}))
    with subprocess.Popen([binary, "serve", "--stdio"], cwd=home, env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
        try:
            if not select.select([child.stdout], [], [], 15)[0]:
                raise RuntimeError("Automation test backend failed to start")
            address = urlsplit(json.loads(child.stdout.readline())["url"])
            assert address.hostname == "127.0.0.1" and address.port

            def call(method, path, body=None, status=200, authorized=True):
                conn = http.client.HTTPConnection(address.hostname, address.port, timeout=15)
                try:
                    headers = {"Content-Type": "application/json"}
                    if authorized:
                        headers["Authorization"] = "Basic " + basic
                    conn.request(method, path, body=json.dumps(body) if body is not None else None, headers=headers)
                    response = conn.getresponse()
                    text = response.read().decode()
                    assert password not in text and basic not in text and '"binding"' not in text
                    assert response.status == status, (method, path, status, response.status, text)
                    if status == 200:
                        return json.loads(text)["data"]
                finally:
                    conn.close()

            call("GET", ROOT, status=401, authorized=False)
            assert call("GET", ROOT) == []
            assert "automation" in [cmd["name"] for cmd in call("GET", "/api/command")]
            choice = {"providerID": "loopback", "id": "sample", "variant": "low"}
            sid = call("POST", "/api/session", {"model": choice})["id"]
            session = "/api/session/" + sid
            command = {"name": "automation", "text": "every 1h | Draft prompt"}
            empty = call("POST", "/api/session", {})["id"]
            call("POST", f"/api/session/{empty}/command", command, 400)
            call("POST", session + "/command", command, 204)
            [draft] = call("GET", ROOT + "?" + urlencode({"directory": home, "sessionID": sid}))
            assert draft["status"] == "paused" and draft["action"]["to"] == {"session": sid}
            assert call("GET", ROOT + "?sessionID=ses_other") == []
            key = ROOT + "/" + draft["id"]
            call("POST", key + "/run", status=400)
            call("POST", session + "/prompt", {"text": "no", "_automation": True}, 400)
            assert not model.requests
            active = call("POST", key + "/resume")
            assert active["status"] == "active"
            run = call("POST", key + "/run")
            assert run["runCount"] == 1 and run["lastOutcome"] == "fired"
            assert run["nextDueAt"] == active["nextDueAt"]
            call("POST", session + "/wait", status=204)
            assert len(model.requests) == 1
            assert call("POST", key + "/pause")["status"] == "paused"
            assert call("PATCH", key, {"name": "Updated", "expires": "in 2 hours"})["name"] == "Updated"
            assert call("GET", key)["name"] == "Updated"
            call("PATCH", key, {"trigger": {"type": "every", "every": "5s"}}, 400)
            call("PATCH", key, {"name": ""}, 400)
            assert call("GET", key)["trigger"] == draft["trigger"]

            # A user switching variants must never silently authorize a different price.
            call("POST", session + "/model", {"model": dict(choice, variant="high")}, 204)
            call("POST", key + "/resume")
            failed = call("POST", key + "/run")
            assert failed["status"] == "paused" and failed["lastOutcome"] == "failed"
            assert len(model.requests) == 1
            call("DELETE", key, status=204)
            call("GET", key, status=404)
            assert not call("GET", ROOT)

            timer = {"name": "Once", "sessionID": sid, "trigger": {"type": "at", "at": "in 1s"},
                     "action": {"type": "prompt", "prompt": "Timer prompt"}}
            for action in [{"type": "shell", "shell": "echo test"}, {"type": "code", "code": "test"},
                           {"type": "prompt", "prompt": "Bearer secret-fixture"}]:
                call("POST", ROOT, dict(timer, action=action), 400)
            assert not call("GET", ROOT)
            once = call("POST", ROOT, timer)
            key = ROOT + "/" + once["id"]
            deadline = time.monotonic() + 12
            while time.monotonic() < deadline:
                info = call("GET", key)
                if info["status"] == "done" and info["runCount"] == 1:
                    break
                time.sleep(0.2)
            else:
                raise AssertionError(("Timer did not fire", info))
            call("POST", session + "/wait", status=204)
            call("POST", key + "/run", status=400)
            call("DELETE", key, status=204)
            assert not call("GET", ROOT)
            # An explicit child gets a fresh, context-free session on the chosen variant.
            task = {"type": "prompt", "prompt": "Independent study",
                    "to": {"subagent": "plan", "model": "loopback/sample#low"}}
            worker = call("POST", ROOT, dict(timer, action=task, trigger={"type": "every", "every": "1h"}))
            key = ROOT + "/" + worker["id"]
            started = call("POST", key + "/run")
            assert started["lastOutput"].startswith("Started subagent ses_")
            child_session = "/api/session/" + started["lastOutput"].split()[-1]
            call("POST", child_session + "/wait", status=204)
            assert call("GET", child_session)["parentID"] == sid
            call("DELETE", key, status=204)
            assert not call("GET", ROOT)
            assert len(model.requests) == 3
            assert len(model.requests[2][2]["messages"]) == 2
            for (path, auth, req), prompt, variant in zip(
                    model.requests, ["Draft prompt", "Timer prompt", "Independent study"], ["low", "high", "low"]):
                assert path == "/v1/chat/completions" and not auth and "tools" not in req
                assert req["model"] == "sample" and req["reasoning_effort"] == variant
                assert req["messages"][-1] == {"role": "user", "content": prompt}
            child.stdin.close()
            assert child.wait(timeout=10) == 0
        finally:
            if child.poll() is None:
                child.kill()
    print("Automation drafts, access checks, model pinning, CRUD, manual run and scheduled prompt passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="agentxcode-automation-") as directory, \
            ThreadingHTTPServer(("127.0.0.1", 0), Model) as fixture:
        fixture.requests = []
        threading.Thread(target=fixture.serve_forever, daemon=True).start()
        try:
            check(str(Path(sys.argv[1]).resolve()), directory, fixture)
        finally:
            fixture.shutdown()
