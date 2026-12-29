#!/usr/bin/env python3
"""Tests every tool against a real Forgejo. Use a throwaway server: it creates 60 repositories.

    FORGEJO_PASSWORD=... python3 tests/forgejo_live.py BINARY URL USER

Needs git, and an account that may create repositories.
"""
import base64, json, os, subprocess, sys, tempfile, time, urllib.error, urllib.request

BINARY, URL, USER = os.path.abspath(sys.argv[1]), sys.argv[2].rstrip("/"), sys.argv[3]
BASIC = "Basic " + base64.b64encode(f"{USER}:{os.environ['FORGEJO_PASSWORD']}".encode()).decode()
WORK = tempfile.mkdtemp()
RUN = str(int(time.time()))
BIG, OTHER = f"big-{RUN}", f"other-{RUN}"
failed = []


def api(method, path, body=None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(f"{URL}/api/v1{path}", data, {"Authorization": BASIC, "Content-Type": "application/json"}, method=method)
    with urllib.request.urlopen(req, timeout=60) as r:
        text = r.read()
    return json.loads(text) if text else None


def token(name, scopes):
    path = os.path.join(WORK, name)
    with open(os.open(path, os.O_WRONLY | os.O_CREAT, 0o600), "w") as f:
        f.write(api("POST", f"/users/{USER}/tokens", {"name": f"{name}-{RUN}", "scopes": scopes})["sha1"])
    return path


class Server:
    """repo-gate-mcp as a client would start it."""

    def __init__(self, token_file, allowed, *more):
        env = {**os.environ, "HOME": WORK, "FORGEJO_URL": URL, "FORGEJO_TOKEN_FILE": token_file, "ALLOWED_REPOS": allowed,
               "ACCESS_LEVEL": "write_branch", "PROTECTED_BRANCHES": "main"}
        env.pop("FORGEJO_PASSWORD")
        self.p = subprocess.Popen([BINARY, "mcp", "--provider", "forgejo", *more], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env, cwd=WORK)
        self.n = 0
        self.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}})

    def rpc(self, method, params):
        self.n += 1
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params}) + "\n")
        self.p.stdin.flush()
        return json.loads(self.p.stdout.readline())["result"]

    def call(self, tool, **args):
        """Returns (worked, answer)."""
        r = self.rpc("tools/call", {"name": "github_" + tool, "arguments": args})
        text = r["content"][0]["text"]
        try:
            return not r.get("isError"), json.loads(text)
        except ValueError:
            return not r.get("isError"), text


def check(name, good, detail=""):
    print(("PASS  " if good else "FAIL  ") + name + ("" if good else f"\n      {str(detail)[:400]}"))
    if not good:
        failed.append(name)


def seed():
    for name in [BIG, OTHER] + [f"many-{RUN}-{i:02}" for i in range(58)]:
        api("POST", "/user/repos", {"name": name, "private": True, "auto_init": True, "default_branch": "main"})
    d = os.path.join(WORK, "w")
    git = lambda *a: subprocess.run(["git", "-c", f"http.extraHeader=Authorization: {BASIC}", *a], check=True, capture_output=True)
    git("clone", f"{URL}/{USER}/{BIG}.git", d)
    os.makedirs(f"{d}/src/deep")
    for i in range(1200):
        open(f"{d}/src/file{i:04}.txt", "w").write(f"{i}\n")
    open(f"{d}/zz-last-needle.txt", "w").write("found\n")
    open(f"{d}/src/deep/with space + ünï#%.txt", "w").write("héllo\n")
    open(f"{d}/large.bin", "w").write("x" * 3_000_000)
    git("-C", d, "add", ".")
    git("-C", d, "-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "seed")
    git("-C", d, "push", "-q", "origin", "HEAD:main", "HEAD:release/1.x")


seed()
writer = token("writer", ["write:repository", "read:user"])
s = Server(writer, f"{USER}/*")
r = {"owner": USER, "repo": BIG}

ok, a = s.call("auth_status")
check("auth_status names the user", ok and a["login"].lower() == USER.lower(), a)
ok, a = s.call("list_repos")
names = {x["repo"] for x in a["repos"]} if ok else set()
check("list_repos shows more than one page", len([n for n in names if RUN in n]) == 60, f"{len(names)} shown")
ok, a = s.call("list_tree", **r)
check("list_tree of the top folder", ok and {"src", "README.md"} <= {e["name"] for e in a["entries"]}, a)
ok, a = s.call("list_tree", **r, path="src")
check("list_tree of a folder with 1200 files", ok and len(a["entries"]) == 1201, len(a["entries"]) if ok else a)
ok, a = s.call("read_file", **r, path="src/deep/with space + ünï#%.txt")
check("read_file with an awkward name", ok and a["content"] == "héllo\n", a)
ok, a = s.call("read_file", **r, path="README.md", ref="release/1.x")
check("read_file from a branch with a slash", ok and BIG in a["content"], a)
ok, a = s.call("read_file", **r, path="large.bin")
check("read_file refuses a huge file", not ok and "limit" in str(a), a)
ok, a = s.call("read_file", **r, path="nope.txt")
check("read_file reports a missing file", not ok and "404" in str(a), a)
ok, a = s.call("search_code", **r, query="last-needle")
check("search_code finds a file after the first 1000", ok and [m["path"] for m in a["matches"]] == ["zz-last-needle.txt"], a)
ok, a = s.call("search_code", **r, query="no-such-file-anywhere")
check("search_code without a match", ok and a["matches"] == [], a)

ok, a = s.call("create_branch", **r, base_branch="release/1.x", new_branch="agent/one")
check("create_branch from a branch with a slash", ok and a["ref"] == "refs/heads/agent/one" and len(a["sha"]) == 40, a)
ok, a = s.call("create_branch", **r, base_branch="main", new_branch="agent/one")
check("create_branch refuses an existing branch", not ok and "409" in str(a), a)
ok, a = s.call("put_file", **r, branch="agent/one", path="docs/new ü.md", content="first\n", message="add")
check("put_file creates a file", ok and len(a["commit_sha"]) == 40, a)
ok, a = s.call("put_file", **r, branch="agent/one", path="docs/new ü.md", content="second\n", message="change")
ok2, b = s.call("read_file", **r, path="docs/new ü.md", ref="agent/one")
check("put_file changes a file", ok and ok2 and b["content"] == "second\n", (a, b))
ok, a = s.call("put_file", **r, branch="agent/none", path="x", content="x", message="x")
check("put_file refuses a missing branch", not ok and "Forgejo API HTTP 4" in str(a), a)
ok, a = s.call("create_pr", **r, title="Test", head="agent/one", base="main", body="text")
check("create_pr", ok and a["number"] == 1 and a["state"] == "open", a)
ok, a = s.call("create_pr", **r, title="Test", head="agent/one", base="main")
check("create_pr refuses a second one", not ok and "409" in str(a), a)
ok, a = s.call("list_prs", **r)
check("list_prs", ok and [(p["head"], p["base"]) for p in a["pull_requests"]] == [("agent/one", "main")], a)

before = api("GET", f"/repos/{USER}/{BIG}/branches/main")["commit"]["id"]
for branch in ["main", "refs/heads/main", "heads/main"]:
    ok, a = s.call("put_file", **r, branch=branch, path="x", content="x", message="x")
    check(f"put_file on {branch} is blocked", not ok and ("protected" in str(a) or "refs/" in str(a) or "branch" in str(a)), a)
check("main did not change", api("GET", f"/repos/{USER}/{BIG}/branches/main")["commit"]["id"] == before)

one = Server(writer, f"{USER}/{BIG}")
ok, a = one.call("list_repos")
check("only allowed repositories are listed", ok and [x["repo"] for x in a["repos"]] == [BIG], a)
ok, a = one.call("read_file", owner=USER, repo=OTHER, path="README.md")
check("other repositories are blocked", not ok and "allow" in str(a).lower() and "HTTP" not in str(a), a)
ro = Server(writer, f"{USER}/*", "--read-only")
check("--read-only hides the writing tools", not any("put_file" in t["name"] or "create" in t["name"] for t in ro.rpc("tools/list", {})["tools"]))
ok, a = ro.call("put_file", **r, branch="agent/one", path="x", content="x", message="x")
check("--read-only blocks writing", not ok and "read-only" in str(a), a)
weak = Server(token("reader", ["read:repository"]), f"{USER}/*")
ok, a = weak.call("read_file", **r, path="README.md")
ok2, b = weak.call("put_file", **r, branch="agent/one", path="x", content="x", message="x")
check("a read-only token can read and not write", ok and not ok2 and "403" in str(b), (a, b))

print(f"\n{'FAILED: ' + ', '.join(failed) if failed else 'ALL PASSED'}")
sys.exit(bool(failed))
