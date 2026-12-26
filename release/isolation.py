"""Verify the installed AgentXCode CLI coexists with OpenCode on Linux.

Run with the npm-installed agentxcode on PATH. Only temporary profiles,
placeholder credentials and a local scripted model are used.
"""

import fcntl
import json
import os
import pty
import shutil
import stat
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

KEY = "agentxcode-isolation-dummy-key"
MCP_URL = "http://127.0.0.1:8123/mcp"


class Model(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path != "/private/models" or self.headers.get("Authorization") != "Bearer " + KEY:
            self.send_error(403)
            return
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(b'{"data":[{"id":"gpt-4.1"}]}')

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.requests.append((self.path, body.get("model"), self.headers.get("Authorization")))
        if self.path != "/v1/chat/completions" or body.get("model") != "sample" or not body.get("stream"):
            self.send_error(400)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for delta, finish in [({"content": "Independent session"}, None), ({}, "stop")]:
            choice = {"index": 0, "delta": delta, "finish_reason": finish}
            self.wfile.write(b"data: " + json.dumps({"choices": [choice]}).encode() + b"\n\n")
        self.wfile.write(b"data: [DONE]\n\n")


def write(path, content):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(content) + "\n")


def snapshot(roots):
    """Include directories, inode replacements, modes, owners and file contents.

    Reading these fixtures can itself update atime. mtime and ctime also catch
    same-byte writes, temporary files and permission changes.
    """
    result = {}
    for root in roots:
        for path in [root, *root.rglob("*")]:
            info = path.lstat()
            if stat.S_ISREG(info.st_mode):
                contents = path.read_bytes()
            elif stat.S_ISDIR(info.st_mode):
                contents = None
            else:
                raise RuntimeError(f"Unexpected file type under protected path {path}")
            result[path] = (info.st_dev, info.st_ino, info.st_mode, info.st_uid, info.st_gid, info.st_nlink,
                            info.st_size, info.st_mtime_ns, info.st_ctime_ns, contents)
    return result


def unchanged(before, roots):
    after = snapshot(roots)
    changed = [str(path) for path in before.keys() | after.keys() if before.get(path) != after.get(path)]
    if changed:
        raise RuntimeError(f"OpenCode paths changed: {sorted(changed)}")


def terminal(binary, project, env, sessions):
    master, slave = pty.openpty()
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 31, 96, 0, 0))
        with subprocess.Popen([binary, "--standalone"], cwd=project, env=env,
                              stdin=slave, stdout=slave, stderr=slave) as child:
            try:
                receive(child, master, b"Ask anything", b"sample")
                os.write(master, b"Check profile")
                receive(child, master, b"Check profile")
                os.write(master, b"\r")
                receive(child, master, b"Independent session")
                # Seeing the final text delta can precede the atomic session save.
                end = time.monotonic() + 15
                while not any(json.loads(file.read_text())["info"].get("outcome") == "succeeded"
                              for file in sessions.glob("ses_*.json")):
                    if time.monotonic() >= end:
                        raise RuntimeError("The terminal response did not reach the session store")
                    time.sleep(0.05)
                os.write(master, b"\x03")
                if child.wait(timeout=15):
                    raise RuntimeError(f"Terminal exited with status {child.returncode}")
            finally:
                if child.poll() is None:
                    child.kill()
    finally:
        os.close(master)
        os.close(slave)


def check_aliases(binary, root):
    """Keep alias tests separate from all working profiles, including test credentials."""
    home, project = root / "home", root / "project"
    config, data = home / ".config", home / ".local/share"
    env = dict(PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(root), TERM="dumb")
    old = project / "opencode.json"
    write(old, {"name": "preserve"})
    # Include this name so the CLI must inspect the symlinked project directory.
    write(project / ".opencode/agentxcode.json", {"name": "preserve"})
    write(config / "opencode/opencode.json", {"global": "preserve"})
    write(data / "opencode/sessions/previous.json", {"session": "preserve"})
    protected = [old, project / ".opencode", config / "opencode", data / "opencode"]
    before = snapshot(protected)
    command = ["mcp", "add", "alias-test", "--url", MCP_URL]

    def refuse(link, target, args):
        link.parent.mkdir(parents=True, exist_ok=True)
        link.symlink_to(target)
        try:
            result = subprocess.run([binary, *args], cwd=project, env=env, stdin=subprocess.DEVNULL,
                                    text=True, capture_output=True, timeout=25)
            if result.returncode <= 0 or not link.is_symlink() or link.resolve() != target:
                raise RuntimeError(f"Expected a clean refusal of {link} pointing at {target}")
            unchanged(before, protected)
        finally:
            link.unlink(missing_ok=True)

    local = project / "agentxcode.json"
    refuse(local, old, command)
    refuse(project / ".agentxcode", project / ".opencode", command)
    refuse(config / "agentxcode", config / "opencode", [*command, "--global"])
    refuse(data / "agentxcode/rust-sessions", data / "opencode/sessions", ["--standalone", "session", "list"])

    # Replacing a hard link changes the old inode's link count and ctime. Its
    # contents, identity, owner, permissions and modification time must survive.
    os.link(old, local)
    original, contents = old.stat(), old.read_bytes()
    subprocess.run([binary, *command], cwd=project, env=env, stdin=subprocess.DEVNULL,
                   text=True, capture_output=True, timeout=25, check=True)
    current = old.stat()
    stable = ("st_dev", "st_ino", "st_mode", "st_uid", "st_gid", "st_mtime_ns")
    if (any(getattr(original, key) != getattr(current, key) for key in stable)
            or old.read_bytes() != contents or current.st_nlink != 1 or local.samefile(old)):
        raise RuntimeError("MCP write changed the original OpenCode file through a hard link")
    if (local.stat().st_mode & 0o077
            or json.loads(local.read_text())["mcp"]["servers"]["alias-test"]["url"] != MCP_URL):
        raise RuntimeError("MCP did not replace the AgentXCode hard link with a private updated config")
    print("OpenCode symlink refusal and hard-link replacement passed", flush=True)


def check_service(cli, state):
    registration = state / "agentxcode/service.json"
    if cli("service", "status").strip() != "stopped" or registration.exists():
        raise RuntimeError("The fresh profile unexpectedly found an existing service")
    try:
        url = cli("service", "start").strip()
        if not url.startswith("http://127.0.0.1:") or cli("service", "status").strip() != url:
            raise RuntimeError("The managed service did not start on loopback")
        info = json.loads(registration.read_text())
        if (info.get("url") != url or not info.get("password") or not info.get("pid")
                or registration.is_symlink() or registration.stat().st_mode & 0o077):
            raise RuntimeError("Expected a private managed service registration under AgentXCode state")
        if "loopback/sample" not in cli("models", managed=True).splitlines():
            raise RuntimeError("Model discovery failed through the managed service")
        if json.loads(registration.read_text()) != info:
            raise RuntimeError("The managed client unexpectedly replaced its service")
    finally:
        cli("service", "stop")
    if cli("service", "status").strip() != "stopped" or registration.exists():
        raise RuntimeError("The temporary AgentXCode service did not stop")


def check(binary, root, server, explicit):
    home, project, fresh = root / "home", root / "project", root / "new-project"
    default = {"CONFIG": home / ".config", "DATA": home / ".local/share",
               "STATE": home / ".local/state", "CACHE": home / ".cache"}
    xdg = {name: root / "alternate-xdg" / name.lower() for name in default}
    active = xdg if explicit else default
    server.requests = []
    provider = {
        "name": "Isolated local model", "package": "aisdk:@ai-sdk/openai-compatible",
        "settings": {"baseURL": f"http://127.0.0.1:{server.server_port}/v1"},
    }
    sentinel = {"providers": {"legacy-only": {**provider, "models": {"legacy": {}}}}}
    protected = [home / ".opencode"]
    write(home / ".opencode/opencode.json", sentinel)
    write(home / ".opencode/bin/opencode", {"keep": "OpenCode installation"})
    for roots in [default, xdg]:
        for directory in roots.values():
            old = directory / "opencode"
            protected.append(old)
            write(old / "opencode.json", sentinel)
            write(old / "cli.json", {"terminal": {"copy_on_select": True}})
            write(old / "tui.json", {"theme": "opencode"})
            write(old / "kv.json", {"session": "preserve-me"})
            write(old / "auth.json", {"openai": {"type": "api", "key": "legacy-only-dummy"}})
            write(old / "sessions/ses_prior.json", {"title": "OpenCode session"})
            write(old / "service.json", {"keep": "OpenCode registration"})
            (old / "opencode.db").write_bytes(b"OpenCode database sentinel\x00")
    for directory in [project, fresh]:
        for name in ["opencode.json", "opencode.jsonc", ".opencode/opencode.json", ".opencode/opencode.jsonc"]:
            write(directory / name, sentinel)
        write(directory / ".opencode/settings.json", {"keep": True})
        protected.extend([directory / "opencode.json", directory / "opencode.jsonc", directory / ".opencode"])

    config = project / (".agentxcode/agentxcode.json" if explicit else "agentxcode.json")
    write(config, {"model": "loopback/sample", "providers": {"loopback": {**provider, "models": {"sample": {}}}}})
    old_config = active["CONFIG"] / "opencode"
    trap = root / "old-server"
    trap.write_text('#!/bin/sh\n: > "$HOME/old-server-ran"\nexit 91\n')
    trap.chmod(0o700)
    env = dict(PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(root), LANG="C.UTF-8", TERM="xterm-256color",
               OPENCODE_CONFIG_DIR=str(old_config), OPENCODE_CONFIG=str(old_config / "opencode.json"),
               OPENCODE_CONFIG_CONTENT=json.dumps(sentinel), OPENCODE_TS_BIN=str(trap),
               OPENCODE_DB=str(active["DATA"] / "opencode/opencode.db"))
    if explicit:
        env.update({f"XDG_{key}_HOME": str(path) for key, path in active.items()})
    before = snapshot(protected)

    def cli(*args, cwd=project, stdin="", managed=False):
        flags = [] if managed or args[0] in ("mcp", "service", "debug") else ["--standalone"]
        result = subprocess.run([binary, *flags, *args], cwd=cwd, env=env,
                                text=True, input=stdin, capture_output=True, timeout=45)
        if (home / "old-server-ran").exists():
            raise RuntimeError("Inherited OPENCODE_TS_BIN launched a different server")
        if result.returncode:
            raise RuntimeError(f"{args!r} failed with {result.returncode}: {result.stderr[-1000:]}")
        return result.stdout

    def mcp(cwd, name, path, *scope):
        cli("mcp", "add", name, "--url", MCP_URL, *scope, cwd=cwd)
        unchanged(before, protected)
        if json.loads(path.read_text())["mcp"]["servers"][name]["url"] != MCP_URL:
            raise RuntimeError(f"AgentXCode did not save the MCP entry in {path}")

    mcp(fresh, "isolated", fresh / "agentxcode.json")
    mcp(project, "isolated-global", active["CONFIG"] / "agentxcode/agentxcode.json", "--global")
    data = active["DATA"] / "agentxcode"
    if cli("debug", "paths", "db").strip() != str(data / "rust-sessions"):
        raise RuntimeError("AgentXCode did not isolate its session path from OPENCODE_DB")
    check_service(cli, active["STATE"])
    unchanged(before, protected)
    models = cli("models").splitlines()
    if "loopback/sample" not in models or any(m.startswith("legacy-only/") for m in models):
        raise RuntimeError(f"Unexpected model catalog in isolated profile: {models[:8]}")
    credential = {"id": "cred_isolated", "integrationID": "isolation", "label": "Test isolation",
                  "active": True, "value": {"type": "key", "key": KEY}}
    env["AGENTXCODE_CONFIG_CONTENT"] = json.dumps({"providers": {"isolation": {
        "models": {"gpt-4.1": {}},
        "settings": {"baseURL": f"http://127.0.0.1:{server.server_port}/private"}
    }}})
    cli("auth", "import", stdin=json.dumps([credential]))
    auth = data / "native-credentials.json"
    if json.loads(auth.read_text()) != [credential] or auth.stat().st_mode & 0o077:
        raise RuntimeError("Expected a private AgentXCode credential file containing only the imported key")
    if json.loads(cli("auth", "export")) != [credential]:
        raise RuntimeError("AgentXCode and OpenCode credentials were mixed")
    unchanged(before, protected)
    terminal(binary, project, env, data / "rust-sessions")
    sessions = list((data / "rust-sessions").glob("ses_*.json"))
    if len(sessions) != 1 or sessions[0].stat().st_mode & 0o077:
        raise RuntimeError("Expected one private session under AgentXCode data")
    session = sessions[0].read_text()
    if "Independent session" not in session or KEY in session:
        raise RuntimeError("Missing local model response or credentials saved in the session")
    if server.requests != [("/v1/chat/completions", "sample", None)]:
        raise RuntimeError("Unexpected requests or credentials sent to the loopback provider")
    if (home / "old-server-ran").exists():
        raise RuntimeError("The terminal used the inherited OPENCODE_TS_BIN")
    unchanged(before, protected)
    print(f"OpenCode isolation passed with {'explicit XDG' if explicit else 'default HOME'} paths", flush=True)


if __name__ == "__main__":
    binary = shutil.which("agentxcode")
    if not binary:
        raise RuntimeError("agentxcode must be on PATH")
    binary = os.path.abspath(binary)
    with tempfile.TemporaryDirectory(prefix="agentxcode-aliases-", dir="/tmp") as directory:
        check_aliases(binary, Path(directory))
    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            for explicit in [False, True]:
                with tempfile.TemporaryDirectory(prefix="agentxcode-isolation-", dir="/tmp") as directory:
                    check(binary, Path(directory), server, explicit)
        finally:
            server.shutdown()
            worker.join()
