"""Check Android linker startup, a 40-column terminal and a local HTTP exchange.

CI uses --adb <directory of unpacked executables>. Inside Termux itself, run
python release/termux/smoke.py with agentxcode installed on PATH.
"""

import argparse
import contextlib
import fcntl
import json
import os
import pty
import re
import select
import shlex
import shutil
import struct
import subprocess
import tempfile
import termios
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

LINKER = "/system/bin/linker64"


class Model(BaseHTTPRequestHandler):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path != "/v1/chat/completions" or body.get("model") != "sample" or not body.get("stream"):
            self.send_error(400)
            return
        system = body["messages"][0]["content"]
        if body.get("reasoning_effort") != "high" or "model ID = sample, variant = high." not in system:
            self.send_error(422)
            return
        self.server.received = True
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for content in ("Termux ", "stream OK", None):
            choice = dict(index=0, delta={"content": content} if content else {}, finish_reason=None if content else "stop")
            event = dict(id="chatcmpl-test", object="chat.completion.chunk", created=1, model="sample", choices=[choice])
            self.wfile.write(b"data: " + json.dumps(event).encode() + b"\n\n")
        self.wfile.write(b"data: [DONE]\n\n")


def adb(*args):
    return subprocess.check_output(["adb", *args], stdin=subprocess.DEVNULL, timeout=90, text=True).strip()


@contextlib.contextmanager
def device(assets, project, port):
    if not assets:
        binary = shutil.which("agentxcode")
        if not binary:
            raise RuntimeError("agentxcode must be on PATH")

        def local_command(args, tty=False, via_linker=False):
            if via_linker:
                return [LINKER, os.path.realpath(binary), *args]
            return [binary, *args]

        yield local_command
        return

    remote = adb("shell", "-T", "mktemp -d /data/local/tmp/agentxcode.XXXXXXXX")
    if not re.fullmatch(r"/data/local/tmp/agentxcode\.[a-zA-Z0-9]+", remote):
        raise RuntimeError("Unexpected temporary path on Android")
    address = "tcp:" + str(port)
    try:
        for name in ("agentxcode", "agentxcode-server", "opencode.version"):
            adb("push", str(assets / name), remote + "/" + name)
        adb("push", str(project / "agentxcode.json"), remote + "/agentxcode.json")
        adb("shell", "-T", "cd " + remote + " && chmod 755 agentxcode agentxcode-server")
        adb("reverse", "--no-rebind", address, address)

        def command(args, tty=False, via_linker=False):
            prefix = f"cd {remote} && export HOME={remote} TMPDIR={remote} TERM=xterm-256color && "
            if tty:
                prefix += "stty rows 28 cols 40 && "
            launch = [LINKER, remote + "/agentxcode"] if via_linker else ["./agentxcode"]
            return ["adb", "shell", "-tt" if tty else "-T", prefix + "exec " + shlex.join([*launch, *args])]

        try:
            yield command
        finally:
            adb("reverse", "--remove", address)
    finally:
        adb("shell", "-T", "rm -rf " + remote)


def check_terminal(command, env, project, *, via_linker=False):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 28, 40, 0, 0))

    def receive(*words):
        end = time.monotonic() + 45
        buf = bytearray()
        while time.monotonic() < end:
            if not select.select([master], [], [], 0.5)[0]:
                if child.poll() is not None:
                    break
                continue
            data = os.read(master, 65536)
            if not data:
                break
            if b"\x1b[6n" in data:
                os.write(master, b"\x1b[1;1R")
            if b"\x1b[c" in data:
                os.write(master, b"\x1b[?1;2c")
            buf.extend(data)
            text = re.sub(rb"\x1b\[[0-9;?]*[a-zA-Z]", b"", buf)
            if all(word in text for word in words):
                return
        # Terminal output may contain a live, one-time pairing link.
        raise RuntimeError(f"Terminal did not show {words!r}")

    try:
        with subprocess.Popen(command(["--standalone"], tty=True, via_linker=via_linker), cwd=project, env=env,
                              stdin=slave, stdout=slave, stderr=slave) as child:
            try:
                receive(b"____ _____ _   _", b"____ ___  ____", b"Ask anything")
                time.sleep(1)
                for command, markers in (
                    (b"/models", (b"Search models", b"sample")),
                    (b"/variant", (b"Select variant", b"low", b"high")),
                    (b"/automations", (b"this project",)),
                    (b"/worktrees", (b"available",)),
                    (b"/pair", (b"This device", b"127.0.0.1")),
                ):
                    os.write(master, command)
                    time.sleep(0.5)
                    os.write(master, b"\r")
                    receive(*markers)
                    os.write(master, b"\x1b")
                    time.sleep(0.5)
                os.write(master, b"\x03")
                if child.wait(timeout=20):
                    raise RuntimeError(f"Terminal exited with status {child.returncode}")
            finally:
                if child.poll() is None:
                    child.kill()
    finally:
        os.close(master)
        os.close(slave)
    print("40-column AGENTXCODE banner, models, variants, automations, worktrees and pairing passed", flush=True)


def check(assets, project, model):
    provider = {
        "name": "Local test", "package": "aisdk:@ai-sdk/openai-compatible",
        "settings": {"baseURL": f"http://127.0.0.1:{model.server_port}/v1"},
        "models": {"sample": {"variants": ["low", "high"]}},
    }
    (project / "agentxcode.json").write_text(json.dumps({"providers": {"loopback": provider}}))
    # Limit the local test process to a clean profile, even in a connected shell.
    env = {k: os.environ[k] for k in ("PATH", "PREFIX", "LD_PRELOAD", "LD_LIBRARY_PATH", "ANDROID_ROOT", "ANDROID_DATA")
           if k in os.environ}
    env.update(HOME=str(project), TMPDIR=str(project), LANG="C.UTF-8", TERM="xterm-256color")
    if assets:
        env = None  # adb itself uses the host's Android SDK profile.

    with device(assets, project, model.server_port) as command:
        def cli(*args, via_linker=False):
            return subprocess.check_output(command(args, via_linker=via_linker), env=env, cwd=project, text=True,
                                           stdin=subprocess.DEVNULL, timeout=90).strip()

        version = cli("--version")
        print(version, flush=True)
        if assets and version != "agentxcode v" + (assets / "opencode.version").read_text().strip():
            raise RuntimeError("Incorrect client version on device")
        if assets or os.path.isfile(LINKER):
            # Exercise the Termux launch mode even on emulators that permit
            # direct execution. Doctor and session listing need the bundled server.
            if cli("--version", via_linker=True) != version:
                raise RuntimeError("Incorrect version under Android linker64")
            report = json.loads(cli("doctor", "--json", via_linker=True))
            if not any(item["id"] == "api_keys" for item in report["checks"]):
                raise RuntimeError("Missing credential check under Android linker64")
            sessions = cli("--standalone", "session", "list", "--format", "json", via_linker=True)
            if json.loads(sessions) != []:
                raise RuntimeError("Expected an empty Android test profile")
            cli("service", "stop", via_linker=True)
            check_terminal(command, env, project, via_linker=True)
            print("Android linker64 launch, doctor, service stop, TUI and session listing passed", flush=True)
        models = cli("--standalone", "models").splitlines()
        if "loopback/sample" not in models or any(re.match(r"^opencode(-zen|-go)?/", m) for m in models):
            raise RuntimeError(f"Unexpected provider list: {models[:5]}")
        options = cli("--standalone", "models", "--variants").splitlines()
        variants = {key for key in options if key.startswith("loopback/sample#")}
        if variants != {"loopback/sample#high", "loopback/sample#low"}:
            raise RuntimeError(f"Unexpected variants: {variants}")
        check_terminal(command, env, project)
        model.received = False
        worker = threading.Thread(target=model.serve_forever, daemon=True)
        worker.start()
        try:
            reply = cli("--standalone", "run", "-m", "loopback/sample#high", "Which model and variant?")
            if reply != "Termux stream OK" or not model.received:
                raise RuntimeError(f"Unexpected streamed reply: {reply!r}")
            print("Local discovery, explicit variant, request identity and two-chunk streaming passed")
        finally:
            model.shutdown()
            worker.join()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--adb", type=Path, help="test the client/server pair on a connected Android emulator")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="agentxcode-smoke-") as directory:
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
            check(args.adb, Path(directory), server)
