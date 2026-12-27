"""Measure a Linux standalone AgentXCode installation in an isolated terminal.

Usage: python3 release/benchmark.py /absolute/path/to/agentxcode
Run both versions on the same idle host. No prompts or model credentials.
"""
import errno
import fcntl
import os
from pathlib import Path
import pty
import re
import select
import shutil
import statistics
import struct
import subprocess
import sys
import tempfile
import termios
import time

ESCAPE = re.compile(rb"\x1b\[[0-9;?]*[A-Za-z]")


def rss(pid):
    """Read the process tree, including a launcher if it stays resident."""
    # /proc/<pid>/task/*/children is missing on some kernels.
    children, memory = {}, {}
    for status in Path("/proc").glob("[0-9]*/status"):
        try:
            text = status.read_text()
        except OSError:
            continue
        ppid = re.search(r"PPid:\s+(\d+)", text)
        resident = re.search(r"VmRSS:\s+(\d+)", text)
        if ppid and resident:
            process = int(status.parent.name)
            memory[process] = int(resident[1])
            children.setdefault(int(ppid[1]), []).append(process)
    if not children.get(pid):
        raise RuntimeError("Cannot measure standalone backend memory")
    pending, total = [pid], 0
    while pending:
        process = pending.pop()
        total += memory[process]
        pending.extend(children.get(process, ()))
    return total


def launch(binary, version, home, env):
    start = time.perf_counter_ns()
    pid, master = pty.fork()
    if not pid:
        try:
            fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", 27, 95, 0, 0))
            os.chdir(home)
            os.execve(binary, [binary, "--standalone"], env)
        finally:
            os._exit(127)
    try:
        buf, banner = bytearray(), None
        while True:
            if not select.select([master], [], [], 15)[0]:
                raise RuntimeError("Terminal did not start")
            chunk = os.read(master, 65536)
            elapsed = (time.perf_counter_ns() - start) / 1e6
            if elapsed > 15000 or len(buf) > 2000000:
                raise RuntimeError("Expected a desktop ASCII banner and version footer")
            buf.extend(chunk)
            if b"\x1b[6n" in chunk:
                os.write(master, b"\x1b[1;1R")
            if b"\x1b[c" in chunk:
                os.write(master, b"\x1b[?1;2c")
            text = ESCAPE.sub(b"", buf)
            if banner is None and (b"____ _____ _   _" in text or b"###   #### #####" in text):
                banner = elapsed
            if banner and version in text:
                break
        # Keep consuming frames like a terminal. A blocked PTY can stall the
        # renderer and prevent it from handling Ctrl+C on animated screens.
        def drain(seconds):
            if select.select([master], [], [], seconds)[0]:
                try:
                    os.read(master, 65536)
                except OSError as error:
                    if error.errno != errno.EIO:
                        raise

        sample = time.monotonic() + 0.4
        while (left := sample - time.monotonic()) > 0:
            drain(left)
        memory = rss(pid) / 1024
        os.write(master, b"\x03")
        end = time.monotonic() + 10
        while True:
            exited, status = os.waitpid(pid, os.WNOHANG)
            if exited:
                pid = None
                break
            if time.monotonic() >= end:
                raise RuntimeError("Terminal did not exit after Ctrl+C")
            drain(0.05)
        if status:
            raise RuntimeError("Terminal exited unsuccessfully")
        return banner, elapsed, memory
    finally:
        os.close(master)
        if pid:
            try:
                os.kill(pid, 9)
                os.waitpid(pid, 0)
            except (ChildProcessError, ProcessLookupError):
                pass


def benchmark(binary):
    binary = str(Path(binary).resolve(strict=True))
    with tempfile.TemporaryDirectory(prefix="agentxcode-bench-") as home:
        env = dict(PATH=os.environ["PATH"], TERM="xterm-256color", LANG="C.UTF-8", HOME=home, TMPDIR=home)
        version = subprocess.check_output([binary, "--version"], env=env, cwd=home, timeout=10).strip()
        print(version.decode())
        print("run\tbanner_ms\tfooter_ms\tcombined_rss_mib")
        runs = []
        for i in range(12):
            run = launch(binary, version.split()[-1].lstrip(b"v"), home, env)
            if i:
                runs.append(run)
            print(i or "warmup", *(round(x, 3) for x in run), sep="\t", flush=True)
        print("median", *(round(statistics.median(row), 3) for row in zip(*runs)), sep="\t")
        print("p90", *(round(sorted(row)[9], 3) for row in zip(*runs)), sep="\t")


if __name__ == "__main__":
    benchmark(sys.argv[1] if len(sys.argv) > 1 else shutil.which("agentxcode"))
