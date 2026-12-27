"""Check successful model responses and later session turns with disposable loopback keys."""

import http.server
import json
from pathlib import Path
import secrets
import sys
import tempfile
import threading

sys.dont_write_bytecode = True
from history import backend


class Provider(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        first, second, private = self.server.fixtures
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        if (self.path != "/v1/chat/completions" or self.headers.get("Authorization") != "Bearer " + first
                or any(key.encode() in raw for key in self.server.fixtures)):
            self.send_error(400)
            return
        self.server.requests += 1
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def send(delta, stop=None):
            item = {"choices": [{"delta": delta, "finish_reason": stop}]}
            self.wfile.write(b"data: " + json.dumps(item).encode() + b"\n\n")

        # Split keys even across single-character events. A partial match must
        # not be emitted or carried as plain text into a later model request.
        for char in "Reason " + private:
            send({"reasoning_content": char})
        send({"content": "Answer " + first[:8]})
        send({"content": first[8:] + " and " + second[:5]})
        send({"content": second[5:] + " complete."})
        send({}, "stop")
        self.wfile.write(b"data: [DONE]\n\n")


def check(binary, home, server):
    first, second, private = server.fixtures
    project = home / "sample"
    project.mkdir()
    cfg = home / ".config/agentxcode"
    cfg.mkdir(parents=True)
    config = {
        "providers": {
            "test": {"settings": {"baseURL": f"http://127.0.0.1:{server.server_port}/v1",
                                  "apiKey": first, "discovery": False},
                     "models": {"used": {}, "other": {"settings": {"apiKey": second}}}},
            "hidden": {"disabled": True, "headers": {"Authorization": "Bearer " + private}},
        }
    }
    (cfg / "agentxcode.json").write_text(json.dumps(config))
    with backend(binary, project) as api:
        session = "/" + api("", {"model": {"providerID": "test", "id": "used"}})["id"]
        for key in server.fixtures:
            try:
                api(session + "/prompt", {"text": "Do not send " + key})
            except RuntimeError as error:
                assert str(error).endswith("returned 400")
            else:
                raise AssertionError("A pasted provider credential was admitted")
        assert server.requests == 0
        for i in (1, 2):
            api(session + "/prompt", {"text": "Ordinary question"})
            api(session + "/wait", {})
            assert server.requests == i
            messages = api(session + "/message")
            assert messages[-1]["outcome"] == "succeeded"
            parts = messages[-2]["content"]
            assert [item["text"] for item in parts] == [
                "Reason [redacted]", "Answer [redacted] and [redacted] complete."
            ]
            assert all(key not in json.dumps(messages) for key in server.fixtures)
        files = list((home / ".local/share/agentxcode/rust-sessions").glob("ses_*.json"))
        assert len(files) == 1 and all(key not in files[0].read_text() for key in server.fixtures)
    print("API key admission, split response redaction, saved history and next-turn protection passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="agentxcode-keys-") as directory, \
            http.server.ThreadingHTTPServer(("127.0.0.1", 0), Provider) as fixture:
        fixture.fixtures = [secrets.token_urlsafe(32) for _ in range(3)]
        fixture.requests = 0
        threading.Thread(target=fixture.serve_forever, daemon=True).start()
        try:
            check(str(Path(sys.argv[1]).resolve()), Path(directory), fixture)
        finally:
            fixture.shutdown()
