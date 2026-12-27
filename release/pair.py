"""Check the installed backend's one-use local pairing with disposable credentials."""

import base64
import http.client
import json
import os
from pathlib import Path
import re
import secrets
import select
import subprocess
import sys
import tempfile
from urllib.parse import urlsplit


def basic(password):
    return "Basic " + base64.b64encode(("opencode:" + password).encode()).decode()


def check(binary, home):
    password = secrets.token_urlsafe(32)
    owner = {"Authorization": basic(password)}
    private = [password, owner["Authorization"]]
    env = dict(HOME=home, PATH=os.environ["PATH"], TMPDIR=home,
               OPENCODE_PASSWORD=password, AGENTXCODE_TRACE_ROUTES="1")
    with subprocess.Popen([binary, "serve", "--stdio"], cwd=home, env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
        try:
            if not select.select([child.stdout], [], [], 15)[0]:
                raise RuntimeError("Pairing test backend failed to start")
            url = json.loads(child.stdout.readline())["url"]
            address = urlsplit(url)
            assert address.hostname == "127.0.0.1" and address.port

            def call(method, path, headers, status=200, payload=None):
                conn = http.client.HTTPConnection(address.hostname, address.port, timeout=10)
                try:
                    conn.request(method, path, body=json.dumps(payload) if payload is not None else None, headers=headers)
                    response = conn.getresponse()
                    assert response.status == status, (method, status, response.status)
                    assert response.headers.get("cache-control") == "no-store"
                    assert "set-cookie" not in response.headers
                    body = response.read().decode()
                    assert all(value not in body for value in private)
                    if response.headers.get_content_type() == "text/html":
                        assert response.headers["x-frame-options"] == "DENY"
                        assert response.headers["referrer-policy"] == "no-referrer"
                        assert "default-src 'none'" in response.headers["content-security-policy"]
                        return body
                    return json.loads(body) if body else None
                finally:
                    conn.close()

            def link():
                issued = call("POST", "/api/pair", owner)
                assert issued["expires_in"] == 300 and re.fullmatch("[A-Za-z0-9_-]{22}", issued["code"])
                private.append(issued["code"])
                return "/auth/connect/" + issued["code"]

            info = call("GET", "/api/info", owner)
            assert info["urls"] == [url]
            call("POST", "/api/pair", {}, 401)
            call("POST", "/api/pair", {**owner, "Origin": "https://example.org"}, 401)
            api = {"Accept": "application/json"}
            browser = {"Accept": "text/html", "Sec-Fetch-Mode": "navigate", "Sec-Fetch-Dest": "document",
                       "Sec-Fetch-Site": "none", "Sec-Fetch-User": "?1"}
            path = link()
            call("GET", path, {**browser, "Sec-Purpose": "prefetch"}, 403)
            call("GET", path, {**browser, "Sec-Fetch-Dest": "iframe"}, 403)
            call("GET", path, {**api, "Host": "example.org"}, 403)
            page = call("GET", path, browser)
            assert all(text in page for text in ["AgentXCode", "Online", "Active sessions", info["version"]])
            assert all(text not in page for text in [home, "token", "href=", "<script"])
            call("GET", path, browser, 401)
            call("GET", path, api, 401)

            path = link()
            token = call("GET", path, api)["token"]
            assert re.fullmatch("[A-Za-z0-9_-]{43}", token)
            session = {"Authorization": basic(token)}
            private.extend([token, session["Authorization"]])
            call("GET", path, api, 401)
            call("GET", path, browser, 401)
            assert call("GET", "/api/info", session) == info
            call("GET", "/api/info", {**session, "Host": "example.org"}, 401)
            call("POST", "/api/pair", session, 401)
            # Use one disposable key to verify the owner keeps auth export while a
            # temporary session has no direct or indirect access to the key.
            key = secrets.token_urlsafe(32)
            call("POST", "/api/integration/openai/connect/key", owner, 204, {"key": key})
            assert call("GET", "/api/credential", owner)["data"][0]["value"]["key"] == key
            private.append(key)
            assert call("GET", "/api/session/active", session) == {"data": {}}
            call("POST", "/api/session/ses_test/wait", session, 204)
            assert not call("POST", "/api/session/ses_test/interrupt", session)["interrupted"]
            for target in ("/api/credential", "/api/credential/", "//api/credential?x=1",
                           "/api/event", "/api/session/ses_test/export", "/api/fs/read/test.png"):
                call("GET", target, session, 403)
            for target in ("/api/credential", "/api/integration/openai/connect/key",
                           "/api/session/ses_test/shell", "/api/session/ses_test/prompt",
                           "/api/session/ses_test/permission/request/reply",
                           "/api/experimental/automation", "/api/session/ses_test/interrupt/extra"):
                call("POST", target, session, 403)
            child.stdin.close()
            assert child.wait(timeout=10) == 0
            trace = child.stderr.read().decode()
            assert "/api/info" in trace and "/auth/connect/" not in trace
            assert all(value not in trace for value in private)
        finally:
            if child.poll() is None:
                child.kill()
    print("Loopback pairing, read-only browser snapshot, restricted API access and replay rejection passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="agentxcode-pair-") as directory:
        check(str(Path(sys.argv[1]).resolve()), directory)
