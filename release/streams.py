"""Check that clean text completions survive trailers but genuine errors still fail."""
import collections
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading

sys.dont_write_bytecode = True
from history import backend


def data(value):
    return b"data: " + json.dumps(value).encode() + b"\n\n"


def chunk(text, finish=None):
    return data({"choices": [{"delta": {"content": text}, "finish_reason": finish}]})


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        model = body["model"]
        opts = body.get("stream_options")
        self.server.calls[model].append(opts)
        if model == "reject" or (model == "legacy" and opts):
            self.send_response(422)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            msg = "unknown parameter 'stream_options'" if model == "legacy" else "unrelated rejection"
            self.wfile.write(json.dumps({"error": {"message": msg}}).encode())
            return

        answer = chunk("Complete.", "stop")
        usage = data({"choices": [], "usage": {"prompt_tokens": 11, "completion_tokens": 2}})
        done = b"data:  [DONE]  \r\n\r\n"
        bodies = {
            "legacy": answer + done,
            "complete": answer + usage,
            "duplicate": answer + data({"choices": [{"delta": {}, "finish_reason": "stop"}]}) + usage + done,
            "error": answer + usage + data({"error": {"message": "PRIVATE_ERROR_BODY"}}) + done,
            "truncated": chunk("Only a partial reply"),
            "incomplete": chunk("Partial", "length") + done,
            "contradiction": answer + chunk("unexpected") + done,
            "unfinished": answer + b'data: {"error": ',
            "responsestrailer": data({"type": "response.output_text.delta", "delta": "Complete."})
                + data({"type": "response.completed", "response": {"status": "completed"}})
                + data({"usage": {"input_tokens": 11, "output_tokens": 2}}) + done,
        }
        response = bodies[model]
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        # Simulate a proxy drop. Only a clean text turn with a final marker can recover.
        self.send_header("Content-Length", str(len(response) + (5 if model in {
            "complete", "truncated", "unfinished"
        } else 0)))
        self.end_headers()
        self.wfile.write(response)


def check(binary, home, fixture):
    project = home / "project"
    project.mkdir()
    good = ["legacy", "complete", "duplicate", "responsestrailer"]
    bad = ["reject", "error", "truncated", "incomplete", "contradiction", "unfinished"]
    models = {name: {} for name in good + bad}
    models["responsestrailer"] = {"protocol": "responses"}
    provider = {"name": "Fixture", "settings": {"baseURL": f"http://127.0.0.1:{fixture.server_port}/v1"},
                "models": models}
    (project / "agentxcode.json").write_text(json.dumps({"providers": {"loopback": provider}}))
    with backend(binary, project) as api:
        for model in models:
            session = "/" + api("", {"model": {"providerID": "loopback", "id": model}})["id"]
            api(session + "/prompt", {"text": "Test"})
            api(session + "/wait", {})
            info = api(session)
            rows = api(session + "/message")
            assert "PRIVATE_ERROR_BODY" not in json.dumps(rows)
            reply, idle = rows[-2:]
            assert idle["outcome"] == info["outcome"] == ("succeeded" if model in good else "failed"), model
            if model in good:
                assert not reply.get("error") and reply["content"] == [{"type": "text", "text": "Complete."}], model
                if model != "legacy":
                    assert info["tokens"]["input"] == 11 and info["tokens"]["output"] == 2
            else:
                assert reply.get("error"), model
                if model == "error":
                    # Failed generations can still have provider-reported usage.
                    assert info["tokens"]["input"] == 11 and info["tokens"]["output"] == 2
            expected = [None] if model == "responsestrailer" else [{"include_usage": True}]
            if model == "legacy":
                expected.append(None)
            assert fixture.calls[model] == expected, model
    if len(sys.argv) > 2:
        # A completed answer must also exit successfully when used from a script.
        client = str(Path(sys.argv[2]).absolute())
        env = dict(PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(home), TERM="dumb", NO_COLOR="1")
        for model in ["complete", "duplicate", "responsestrailer", "truncated", "error"]:
            count = len(fixture.calls[model])
            result = subprocess.run([client, "--standalone", "run", "--model", "loopback/" + model, "Test"],
                                    cwd=project, capture_output=True, text=True, timeout=30, env=env)
            assert len(fixture.calls[model]) == count + 1
            assert "PRIVATE_ERROR_BODY" not in result.stdout + result.stderr
            if model in good:
                assert result.returncode == 0 and "Complete." in result.stdout, model
            else:
                assert result.returncode != 0, model
    print("Completed streams, usage trailers, compatibility fallback and real failure handling passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory, ThreadingHTTPServer(("127.0.0.1", 0), Provider) as fixture:
        fixture.calls = collections.defaultdict(list)
        threading.Thread(target=fixture.serve_forever, daemon=True).start()
        try:
            check(str(Path(sys.argv[1]).resolve()), Path(directory), fixture)
        finally:
            fixture.shutdown()
