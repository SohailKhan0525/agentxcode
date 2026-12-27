"""Exercise approved edits, undo, context compaction and foreground commands on Linux.

Run python3 release/history.py /absolute/path/to/agentxcode-server.
All paths, credentials and model responses are disposable fixtures.
"""

import base64
import http.client
import http.server
import json
import os
import secrets
import select
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import contextmanager
from pathlib import Path
from urllib.parse import urlsplit


class Model(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        if self.path != "/v1/chat/completions" or self.headers.get("Authorization"):
            self.send_error(400)
            return
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.requests.append(body)
        if len(self.server.requests) == 1:
            args = json.dumps({"path": "file.txt", "content": "new value"})
            function = {"name": "write", "arguments": args}
            delta = {"tool_calls": [{"index": 0, "id": "call_1", "function": function}]}
            finish = "tool_calls"
        else:
            delta = {"content": "result"}
            finish = "stop"
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        # The request for an approved tool and the request after its result
        # have distinct usage, even if one has only a total.
        usage = ({"total_tokens": 17} if finish == "tool_calls"
                 else {"prompt_tokens": 11, "completion_tokens": 5, "total_tokens": 16})
        data = json.dumps({"choices": [{"delta": delta, "finish_reason": finish}], "usage": usage})
        self.wfile.write(b"data: " + data.encode() + b"\n\ndata: [DONE]\n\n")


@contextmanager
def backend(binary, project):
    password = secrets.token_urlsafe(28)
    auth = "Basic " + base64.b64encode(("opencode:" + password).encode()).decode()
    env = dict(PATH="/usr/bin:/bin", HOME=str(project.parent), TMPDIR=str(project.parent), TERM="dumb",
               OPENCODE_PASSWORD=password, AGENTXCODE_ALLOW_JOBS="1", DUMMY_PROVIDER_TOKEN="NO_INHERIT")
    with subprocess.Popen([binary, "serve", "--stdio"], cwd=project, env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
        try:
            if not select.select([child.stdout], [], [], 15)[0]:
                raise RuntimeError("Session service did not start")
            url = urlsplit(json.loads(child.stdout.readline())["url"])
            assert url.hostname == "127.0.0.1" and url.port

            def call(path, body=None, *, delete=False, conflict=False):
                client = http.client.HTTPConnection(url.hostname, url.port, timeout=15)
                method = "DELETE" if delete else "POST" if body is not None else "GET"
                headers = {"Authorization": auth, "Content-Type": "application/json"}
                try:
                    payload = json.dumps(body) if body is not None else None
                    client.request(method, "/api/session" + path, headers=headers, body=payload)
                    response = client.getresponse()
                    raw = response.read()
                    if conflict:
                        assert 400 <= response.status < 500 and b"independently" in raw
                    elif not 200 <= response.status < 300:
                        raise RuntimeError(f"{method} {path} returned {response.status}")
                    assert password.encode() not in raw and b"NO_INHERIT" not in raw
                    return json.loads(raw).get("data") if raw else None
                finally:
                    client.close()

            yield call
        finally:
            child.stdin.close()
            try:
                child.wait(timeout=10)
            except subprocess.TimeoutExpired:
                child.kill()
                raise


def wait_for(read):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        result = read()
        if result:
            return result
        time.sleep(0.05)
    raise RuntimeError("Expected a session event")


def shell(api, session, command):
    api(session + "/shell", {"command": command})

    def finished():
        last = api(session + "/message")[-1]
        if last["type"] == "shell" and last["command"] == command and last["status"] == "exited":
            return last
        return None

    return wait_for(finished)["output"]["output"]


def check(binary, project, fixture):
    project.mkdir()
    target = project / "file.txt"
    target.write_text("PRIVATE_BEFORE")
    provider = {
        "name": "Fixture", "package": "aisdk:@ai-sdk/openai-compatible",
        "settings": {"baseURL": f"http://127.0.0.1:{fixture.server_port}/v1"}, "models": {"demo": {}},
    }
    (project / "agentxcode.json").write_text(json.dumps({"providers": {"localtest": provider}}))
    with backend(binary, project) as api:
        session = "/" + api("", {"model": {"id": "demo", "providerID": "localtest"}})["id"]
        prompt = api(session + "/prompt", {"text": "original request " + "Q" * 24000})
        approval = wait_for(lambda: api(session + "/permission"))[0]
        assert approval["action"] == "edit" and target.read_text() == "PRIVATE_BEFORE"
        api(session + "/permission/" + approval["id"] + "/reply", {"decision": "once"})
        api(session + "/wait", {})
        assert target.read_text() == "new value"
        reply = next(m for m in api(session + "/message") if m["type"] == "assistant")
        for record in (api(session), reply):
            assert record["tokens"]["input"] == 11 and record["tokens"]["output"] == 5
            assert record["metadata"]["agentxcodeUnclassifiedTokens"] == 17
        assert "PRIVATE_BEFORE" not in json.dumps(api(session + "/export"))
        assert "PRIVATE_BEFORE" in str(api(session + "/diff"))
        stage = api(session + "/revert/stage", {"messageID": prompt["id"]})
        assert stage["files"][0]["file"] == "file.txt" and "PRIVATE_BEFORE" not in json.dumps(stage)
        assert target.read_text() == "PRIVATE_BEFORE"

    with backend(binary, project) as api:
        target.write_text("independent edit")
        api(session + "/revert", delete=True, conflict=True)
        assert target.read_text() == "independent edit"
        target.write_text("PRIVATE_BEFORE")
        api(session + "/revert", delete=True)
        assert target.read_text() == "new value"
        api(session + "/revert/stage", {"messageID": prompt["id"], "files": False})
        assert target.read_text() == "new value"
        api(session + "/revert", delete=True)
        print("Approval, private snapshots, undo, restart, conflict detection and redo passed")

        assert "SHELL_MARKER" in shell(api, session, "echo SHELL_MARKER")
        assert "PATH=" in shell(api, session, "env")
        assert "SHELL_MARKER" not in json.dumps(api(session + "/export?sanitize=true"))
        assert len(fixture.requests) == 2
        api(session + "/prompt", {"text": "after local commands"})
        api(session + "/wait", {})
        before = json.dumps(fixture.requests[-1])
        assert "after local commands" in before and "SHELL_MARKER" not in before and "PATH=" not in before
        api(session + "/compact", {"id": "msg_compact"})
        assert len(fixture.requests) == 3 and len(api(session + "/context")) == 1
        api(session + "/prompt", {"text": "after compact"})
        api(session + "/wait", {})
        assert len(fixture.requests) == 4
        body = json.dumps(fixture.requests[-1])
        assert "Quoted conversation history" in body and "after compact" in body
        for marker in ("SHELL_MARKER", "NO_INHERIT", "PRIVATE_BEFORE", "Q" * 2000):
            assert marker not in body
        assert "Q" * 2000 in str(api(session + "/export"))
        print("Shell isolation, local compaction, subsequent model context and original export passed")


if __name__ == "__main__":
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Model) as fixture:
        fixture.requests = []
        threading.Thread(target=fixture.serve_forever, daemon=True).start()
        try:
            with tempfile.TemporaryDirectory(prefix="agentxcode-history-") as home:
                check(Path(sys.argv[1]).resolve(strict=True), Path(home) / "project", fixture)
        finally:
            fixture.shutdown()
