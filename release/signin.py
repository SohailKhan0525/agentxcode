"""Exercise the installed CLI sign-in through denied consent, entirely offline."""
import http.client
import os
import re
import selectors
import shutil
import subprocess
import tempfile
import time
from pathlib import Path
from urllib.parse import parse_qs, urlencode, urlsplit


def check(binary, home):
    env = dict(PATH=os.environ["PATH"], HOME=home, TMPDIR=home, TERM="dumb")
    if os.environ.get("AGENTXCODE_SERVER_BIN"):
        env["AGENTXCODE_SERVER_BIN"] = os.environ["AGENTXCODE_SERVER_BIN"]
    args = [binary, "--standalone", "auth", "login", "openai", "--method", "chatgpt"]
    with subprocess.Popen(args, cwd=home, env=env, stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as child:
        try:
            with selectors.DefaultSelector() as selector:
                selector.register(child.stdout, selectors.EVENT_READ)
                output = b""
                until = time.monotonic() + 20
                while b"Waiting for authorization" not in output:
                    if time.monotonic() > until or len(output) > 65536:
                        raise RuntimeError("Sign-in prompt did not appear")
                    if selector.select(0.3):
                        chunk = os.read(child.stdout.fileno(), 65536)
                        if not chunk:
                            raise RuntimeError("Unexpected exit before the ChatGPT prompt")
                        output += chunk
            assert b"AGENTX CODE" in output
            auth = urlsplit(re.search(rb"https://auth\.openai\.com/[^\s]+", output)[0].decode())
            assert auth.path == "/api/accounts/authorize"
            query = parse_qs(auth.query)
            assert query["client_id"] == ["dynamic_agent_client"]
            assert query["agent_name_hint"] == ["AGENTX CODE"]
            assert query["code_challenge_method"] == ["S256"]
            assert query["nonce"][0] and query["code_challenge"][0]
            assert not {"id_token_hint", "login_hint", "client_secret", "code_verifier"} & set(query)
            callback = urlsplit(query["redirect_uri"][0])
            assert callback.hostname == "127.0.0.1" and callback.path == "/auth/callback"
            for state in ["incorrect", query["state"][0]]:
                client = http.client.HTTPConnection("127.0.0.1", callback.port, timeout=5)
                try:
                    args = {"error": "access_denied", "state": state, "error_description": "DO_NOT_ECHO"}
                    client.request("GET", callback.path + "?" + urlencode(args))
                    response = client.getresponse()
                    body = response.read()
                    assert response.status == 400 and response.getheader("Cache-Control") == "no-store"
                    assert b"AGENTX CODE" in body and b"DO_NOT_ECHO" not in body
                finally:
                    client.close()
            result = child.communicate(timeout=12)[0]
            assert child.returncode != 0 and b"declined" in result and b"DO_NOT_ECHO" not in result
            assert not (Path(home) / ".local/share/agentxcode/native-credentials.json").exists()
            print("AGENTX CODE registration, callback state checks and denied consent passed")
        finally:
            if child.poll() is None:
                child.kill()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="agentxcode-signin-") as home:
        check(os.path.abspath(shutil.which("agentxcode")), home)
