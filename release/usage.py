"""Check token accounting on the packaged Rust server with keyless loopback fixtures."""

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
from urllib.parse import urlsplit


# Each detailed reply uses 50 tokens. Every protocol expresses the split differently.
class Model(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.headers.get("Authorization") or self.headers.get("X-API-Key") or self.headers.get("X-Goog-Api-Key"):
            self.send_error(403)
            return
        path = urlsplit(self.path).path
        if path == "/v1/chat/completions":
            if body.get("stream_options", {}).get("include_usage") is not True:
                self.send_error(422)
                return
            usage = {"prompt_tokens": 40, "prompt_tokens_details": {"cached_tokens": 12, "cache_write_tokens": 8},
                     "completion_tokens": 10, "completion_tokens_details": {"reasoning_tokens": 3}, "total_tokens": 50}
            if body["model"] == "total":
                usage = {"total_tokens": 17}
            end = {"delta": {}, "finish_reason": "stop", "index": 0}
            frames = [
                {"choices": [{"delta": {"content": "OK"}, "index": 0}], "usage": None},
                {"choices": [end], "usage": None},
                {"choices": [end] if body["model"] == "repeat" else [], "usage": usage},
                "[DONE]",
            ]
        elif path == "/v1/responses":
            # Non-streaming fallback, including encrypted-reasoning providers' accounting shape.
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(json.dumps({
                "status": "completed", "output": [{"type": "message", "content": [{"text": "OK"}]}],
                "usage": {"input_tokens": 40, "input_tokens_details": {"cached_tokens": 12, "cache_write_tokens": 8},
                          "output_tokens": 10, "output_tokens_details": {"reasoning_tokens": 3}, "total_tokens": 50},
            }).encode())
            return
        elif path == "/v1/messages":
            frames = [
                {"type": "message_start", "message": {"usage": {"input_tokens": 20, "cache_read_input_tokens": 12,
                                                                  "cache_creation_input_tokens": 8, "output_tokens": 1}}},
                {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "OK"}},
                {"type": "message_delta", "delta": {"stop_reason": "end_turn"},
                 "usage": {"output_tokens": 10, "output_tokens_details": {"thinking_tokens": 3}}},
                {"type": "message_stop"},
            ]
        elif path == "/v1/models/google:streamGenerateContent":
            frames = [
                {"candidates": [{"content": {"parts": [{"text": "OK"}]}}],
                 "usageMetadata": {"promptTokenCount": 32, "cachedContentTokenCount": 12}},
                {"candidates": [{"finishReason": "STOP"}],
                 "usageMetadata": {"toolUsePromptTokenCount": 8, "candidatesTokenCount": 7,
                                   "thoughtsTokenCount": 3, "totalTokenCount": 50}},
            ]
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for frame in frames:
            data = frame if isinstance(frame, str) else json.dumps(frame)
            self.wfile.write(f"data: {data}\n\n".encode())


def counts(n=1, google=False):
    # Gemini has extra tool input and no write count.
    return {"input": (28 if google else 20) * n, "output": 7 * n, "reasoning": 3 * n,
            "cache": {"read": 12 * n, "write": 0 if google else 8 * n}}


def check(binary, home, fixture):
    password = secrets.token_urlsafe(32)
    basic = base64.b64encode(("opencode:" + password).encode()).decode()
    env = dict(PATH=os.environ["PATH"], HOME=home, TMPDIR=home, OPENCODE_PASSWORD=password)
    models = {"chat": {}, "repeat": {}, "total": {}, "responses": {"protocol": "responses"},
              "messages": {"protocol": "messages"}, "google": {"protocol": "generate-content"}}
    provider = {"name": "Local test", "settings": {"baseURL": f"http://127.0.0.1:{fixture.server_port}/v1"},
                "models": models}
    Path(home, "agentxcode.json").write_text(json.dumps({"providers": {"loopback": provider}}))
    with subprocess.Popen([binary, "serve", "--stdio"], cwd=home, env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
        try:
            if not select.select([child.stdout], [], [], 15)[0]:
                raise RuntimeError("Usage test backend failed to start")
            address = urlsplit(json.loads(child.stdout.readline())["url"])
            assert address.hostname == "127.0.0.1" and address.port

            def api(path, body=None, method=None):
                conn = http.client.HTTPConnection(address.hostname, address.port, timeout=15)
                try:
                    if method is None:
                        method = "POST" if body is not None else "GET"
                    payload = json.dumps(body) if body is not None else None
                    headers = {"Content-Type": "application/json", "Authorization": "Basic " + basic}
                    conn.request(method, "/api/session" + path, payload, headers)
                    response = conn.getresponse()
                    raw = response.read().decode()
                    assert password not in raw and basic not in raw
                    assert response.status in (200, 204), (method, path, response.status)
                    return json.loads(raw)["data"] if raw else None
                finally:
                    conn.close()

            for name in models:
                session = "/" + api("", {"model": {"providerID": "loopback", "id": name}})["id"]
                api(session + "/prompt", {"text": "Reply briefly."})
                api(session + "/wait", {})
                info = api(session)
                assert info["outcome"] == "succeeded", name
                replies = [m for m in api(session + "/message") if m["type"] == "assistant"]
                assert len(replies) == 1 and "error" not in replies[0], name
                assert [part["text"] for part in replies[0]["content"] if part["type"] == "text"] == ["OK"], name
                for row in [info, replies[0]]:
                    if name == "total":
                        assert row["tokens"] == counts(0)
                        assert row["metadata"]["agentxcodeUnclassifiedTokens"] == 17
                    else:
                        assert row["tokens"] == counts(google=name == "google"), name
                if name == "total":
                    # A metadata update must preserve the server-owned count.
                    api(session, {"metadata": {"agentxcodeUnclassifiedTokens": 999}}, method="PATCH")
                    assert api(session)["metadata"]["agentxcodeUnclassifiedTokens"] == 17
                if name == "chat":
                    api(session + "/command", {"name": "swarm", "text": "Suggest tests."})
                    api(session + "/wait", {})
                    replies = [m for m in api(session + "/message") if m["type"] == "assistant"]
                    assert len(replies) == 2 and replies[-1]["tokens"] == counts(3)
                    assert api(session)["tokens"] == counts(4)
            # Eight detailed requests plus one total-only request. No made-up input/output split.
            stats = api("/stats?to=4102444800000")
            expected = counts(8)
            expected["input"] += 8
            expected["cache"]["write"] -= 8
            expected["unclassified"] = 17
            assert stats["tokens"] == expected
            by_model = {m["model"]["id"]: m["tokens"] for m in stats["models"]}
            assert by_model["chat"] == counts(4)
            assert by_model["total"] == {**counts(0), "unclassified": 17}
            child.stdin.close()
            assert child.wait(timeout=10) == 0
        finally:
            if child.poll() is None:
                child.kill()
    # Open the persisted sessions with a fresh native process for each display.
    if len(sys.argv) > 2:
        client = str(Path(sys.argv[2]).absolute())

        def cli(*options):
            return subprocess.check_output([client, "--standalone", "stats", "--all", *options],
                                           text=True, timeout=30, cwd=home, env=env)

        raw = json.loads(cli("--json"))
        assert raw["tokens"] == expected
        brief = cli()
        detailed = cli("--full", "--limit", "10")
        assert "417 tokens" in brief
        assert "unclassified" in detailed and "417 tokens" in detailed
        assert any("loopback/total" in row and "17" in row for row in detailed.splitlines())
    print("Stream and JSON usage, reasoning, cache, tool prompts, total-only counts and swarm aggregation passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="agentxcode-usage-") as directory, \
            ThreadingHTTPServer(("127.0.0.1", 0), Model) as model:
        threading.Thread(target=model.serve_forever, daemon=True).start()
        try:
            check(str(Path(sys.argv[1]).resolve()), directory, model)
        finally:
            model.shutdown()
