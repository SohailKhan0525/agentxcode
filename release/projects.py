"""Exercise the packaged Rust worktree, project, session and diff APIs on disposable Git data."""

import base64
import http.client
import json
import os
from pathlib import Path
import secrets
import select
import subprocess
import sys
import tempfile
from urllib.parse import urlencode, urlsplit


def check(binary, home):
    env = dict(PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(home), GIT_CONFIG_NOSYSTEM="1")
    repo = home / "project with spaces"
    repo.mkdir()

    def git(*args):
        return subprocess.check_output(
            ["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid", *args],
            env=env, cwd=repo, timeout=10,
        )

    git("init", "-b", "main")
    (repo / "sample.txt").write_text("original\n")
    (repo / ".gitignore").write_text("ignored.txt\n")
    git("add", "--", "sample.txt", ".gitignore")
    git("commit", "-m", "Initial")
    git("branch", "dev")
    password = secrets.token_urlsafe(32)
    auth = "Basic " + base64.b64encode(("opencode:" + password).encode()).decode()
    with subprocess.Popen([binary, "serve", "--stdio"], cwd=home, env={**env, "OPENCODE_PASSWORD": password},
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
        try:
            if not select.select([child.stdout], [], [], 15)[0]:
                raise RuntimeError("Worktree test backend failed to start")
            url = urlsplit(json.loads(child.stdout.readline())["url"])
            assert url.hostname == "127.0.0.1" and url.port

            def call(method, path, body=None, *, status=200, directory=None, **query):
                if directory is not None:
                    query["location[directory]"] = str(directory)
                endpoint = "/api/" + path + ("?" + urlencode(query) if query else "")
                conn = http.client.HTTPConnection(url.hostname, url.port, timeout=15)
                try:
                    headers = {"Authorization": auth, "Content-Type": "application/json"}
                    conn.request(method, endpoint, json.dumps(body) if body is not None else None, headers)
                    response = conn.getresponse()
                    raw = response.read()
                    assert password.encode() not in raw and auth.encode() not in raw
                    assert response.status == status, (method, path, response.status, raw)
                    if response.getheader("content-type") == "application/octet-stream":
                        return raw
                    return json.loads(raw) if raw else None
                finally:
                    conn.close()

            plain = call("GET", "location")["project"]["id"]
            assert call("GET", "worktree", projectID=plain) == []
            assert call("GET", "vcs/status")["data"] == []
            call("POST", "worktree", {"projectID": plain}, status=400)

            project = call("GET", "location", directory=repo)["project"]
            key = {"projectID": project["id"]}
            assert project["canonical"] == str(repo)
            assert call("GET", "worktree", **key) == [{"directory": str(repo)}]
            assert call("GET", "vcs", directory=repo)["data"]["branch"]["current"] == "main"
            assert call("GET", "vcs/branch", directory=repo, search="de")["data"] == ["dev"]
            assert call("GET", "vcs/base", directory=repo)["data"]["ref"] == "main"
            call("POST", "worktree", {**key, "name": "../outside"}, status=400)
            created = call("POST", "worktree", {**key, "name": "review", "branch": "dev"})
            linked = Path(created["directory"])
            assert linked == home / ".agentxcode-worktrees" / project["id"] / "review"
            assert (linked / "sample.txt").read_text() == "original\n"
            assert call("GET", "location", directory=linked)["project"]["id"] == project["id"]
            call("POST", "worktree/refresh", key, status=204)
            assert call("GET", "worktree", **key) == [{"directory": str(repo)}, {**created, "strategy": "git"}]
            assert call("GET", "vcs/diff", directory=linked, mode="working")["data"] == []

            picture = b"\x89PNG\r\n\x1a\nexample"
            preview = linked / "example image.png"
            preview.write_bytes(picture)
            assert call("GET", "fs/read/example%20image.png", directory=linked) == picture
            call("GET", "fs/read/%2e%2e/example%20image.png", directory=linked, status=404)
            call("GET", "fs/read/sample.txt", directory=linked, status=404)
            preview.unlink()
            preview.symlink_to(repo / "sample.txt")
            call("GET", "fs/read/example%20image.png", directory=linked, status=404)
            preview.unlink()

            session = call("POST", "session", {"location": {"directory": str(repo)}})["data"]
            path = "session/" + session["id"]
            call("POST", path + "/move", {"directory": str(home)}, status=400)
            call("POST", path + "/move", created, status=204)
            moved = call("GET", path)["data"]
            assert moved["location"] == created and moved["projectID"] == project["id"]

            (linked / "sample.txt").write_text("changed\n")
            (linked / "new file.txt").write_text("untracked\n")
            (linked / "ignored.txt").write_text("ignored\n")
            files = call("GET", "vcs/status", directory=linked)["data"]
            assert {f["file"] for f in files} == {"sample.txt", "new file.txt", "ignored.txt"}
            for mode in ["working", "branch"]:
                diff = call("GET", "vcs/diff", directory=linked, mode=mode, base="main")["data"]
                patches = {f["file"]: f["patch"] for f in diff}
                assert set(patches) == {"sample.txt", "new file.txt"}
                assert "+changed" in patches["sample.txt"] and "-original" in patches["sample.txt"]
                assert "+untracked" in patches["new file.txt"]
            assert call("GET", "vcs/diff", directory=linked, mode="committed", base="main")["data"] == []
            call("GET", "vcs/diff", directory=linked, mode="branch", base="--help", status=400)

            call("DELETE", "worktree", {**key, "directory": str(repo), "force": True}, status=400)
            delete = {**key, **created, "force": False}
            rejected = call("DELETE", "worktree", delete, status=400)
            assert rejected["name"] == "WorktreeError" and rejected["data"]["forceRequired"] is True
            assert (linked / "sample.txt").read_text() == "changed\n"
            call("DELETE", "worktree", {**delete, "force": True}, status=204)
            assert not linked.exists() and call("GET", "worktree", **key) == [{"directory": str(repo)}]
            call("POST", path + "/move", {"directory": str(repo)}, status=204)
            assert call("GET", path)["data"]["location"]["directory"] == str(repo)
            assert (repo / "sample.txt").read_text() == "original\n"
            assert not git("status", "--porcelain")
            child.stdin.close()
            assert child.wait(timeout=10) == 0
        finally:
            if child.poll() is None:
                child.kill()
    print("Worktree lifecycle, session moves, Git comparisons, non-repositories and safe deletion passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="agentxcode-projects-") as directory:
        check(str(Path(sys.argv[1]).resolve()), Path(directory).resolve())
