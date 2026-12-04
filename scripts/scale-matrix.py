#!/usr/bin/env python3
"""The scale stage: a verb's work follows what changed, not the weave's size.

Builds a weave of P projects with M members each and W workweaves per project,
over local bare remotes, with HOME redirected into the scratch directory, then
changes exactly one member (project p0, member m0, in the seat p0--w1). Each
verb runs from a fresh copy of the same prepared state under
GIT_TRACE2_EVENT, and its git processes, network contacts and writes are
counted by what they touched: the changed member, the unchanged members of the
seat and of the primary, the sibling seats, and the other projects.

Every assertion is a count. Wall time is printed per verb and never asserted.
A count above its target must be listed in EXCEPTIONS with the most it may be
today; a listed count that no longer exceeds its target fails the stage, so an
exception whose fix has landed has to be removed.

    scripts/scale-matrix.py --rwv <abs path to rwv> [--out <abs dir>] [--keep]
        [--projects P] [--members M] [--workweaves W] [--verbs a,b] [--list] [--baseline]
"""
import argparse
import collections
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time

PROCS_PER_UNCHANGED_MEMBER = 4

ALL_WRITES = ("refs_unch", "reflog_unch", "objects_unch", "files_unch", "index_unch")

NET_COMMANDS = {"fetch", "ls-remote", "push", "clone", "pull", "fetch-pack", "send-pack"}

# (issue, verb, metric, most the count may be today)
EXCEPTIONS = [
    ("rwv-bvrh", "status", "procs_unch", 435),
    ("rwv-yyfm", "status", "procs_other_proj", 26),
    ("rwv-bvrh", "log --against main", "procs_unch", 290),
    ("rwv-bvrh", "restore-point list", "procs_unch", 174),
    ("rwv-ik8u", "doctor", "procs_unch", 986),
    ("rwv-ik8u", "doctor", "procs_sibling", 348),
    ("rwv-ik8u", "doctor", "procs_other_proj", 602),
    ("rwv-ik8u", "doctor --all", "procs_unch", 986),
    ("rwv-ik8u", "doctor --fix", "procs_unch", 1305),
    ("rwv-ik8u", "doctor --fix", "procs_sibling", 348),
    ("rwv-ik8u", "doctor --fix", "procs_other_proj", 804),
    ("rwv-bvrh", "doctor --migrate", "procs_unch", 348),
    ("rwv-bvrh", "each --shell true", "procs_unch", 435),
    ("rwv-yyfm", "each --shell true", "procs_other_proj", 33),
    ("rwv-bvrh", "fetch", "procs_unch", 951),
    ("rwv-yyfm", "fetch", "procs_other_proj", 9),
    ("rwv-bvrh", "pull", "procs_unch", 1618),
    ("rwv-yyfm", "pull", "procs_other_proj", 155),
    ("rwv-bvrh", "update", "procs_unch", 638),
    ("rwv-yyfm", "update", "procs_other_proj", 21),
    ("rwv-bvrh", "update --remote", "procs_unch", 1705),
    ("rwv-yyfm", "update --remote", "procs_other_proj", 40),
    ("rwv-bvrh", "lock", "procs_unch", 348),
    ("rwv-yyfm", "lock", "procs_other_proj", 43),
    ("rwv-bvrh", "lock --commit", "procs_unch", 348),
    ("rwv-yyfm", "lock --commit", "procs_other_proj", 43),
    ("rwv-bvrh", "materialize", "procs_unch", 870),
    ("rwv-awof", "sync", "net_unch", 29),
    ("rwv-awof", "sync", "files_unch", 29),
    ("rwv-2vtc", "sync", "procs_unch", 2836),
    ("rwv-yyfm", "sync", "procs_other_proj", 53),
    ("rwv-2vtc", "land", "reflog_unch", 29),
    ("rwv-2vtc", "land", "files_unch", 29),
    ("rwv-2vtc", "land", "procs_unch", 3422),
    ("rwv-yyfm", "land", "procs_other_proj", 58),
    ("rwv-hf8l", "land --retire", "objects_unch", 58),
    ("rwv-2vtc", "land --retire", "procs_unch", 4756),
    ("rwv-yyfm", "land --retire", "procs_other_proj", 88),
    ("rwv-oo3a", "push --dry-run", "net_unch", 29),
    ("rwv-oo3a", "push --dry-run", "files_unch", 29),
    ("rwv-bvrh", "push --dry-run", "procs_unch", 1096),
    ("rwv-yyfm", "push --dry-run", "procs_other_proj", 35),
    ("rwv-oo3a", "push", "net_unch", 29),
    ("rwv-oo3a", "push", "files_unch", 29),
    ("rwv-bvrh", "push", "procs_unch", 1096),
    ("rwv-yyfm", "push", "procs_other_proj", 35),
    ("rwv-915l", "switch --detach HEAD", "reflog_unch", 29),
    ("rwv-915l", "switch --detach HEAD", "files_unch", 116),
    ("rwv-915l", "switch --detach HEAD", "index_unch", 29),
    ("rwv-bvrh", "switch --detach HEAD", "procs_unch", 1073),
    ("rwv-yyfm", "switch --detach HEAD", "procs_other_proj", 21),
    ("rwv-bvrh", "branch create", "procs_unch", 1189),
    ("rwv-yyfm", "branch create", "procs_other_proj", 36),
    ("rwv-bvrh", "branch rename", "procs_unch", 348),
    ("rwv-yyfm", "branch rename", "procs_other_proj", 240),
    ("rwv-bvrh", "branch set-mode", "procs_unch", 638),
    ("rwv-yyfm", "branch set-mode", "procs_other_proj", 33),
    ("rwv-bvrh", "cherry-pick", "procs_unch", 1073),
    ("rwv-yyfm", "cherry-pick", "procs_other_proj", 40),
    ("rwv-m9rp", "workweave create", "procs_unch", 696),
    ("rwv-m9rp", "workweave create", "procs_sibling", 261),
    ("rwv-yyfm", "workweave create", "procs_other_proj", 97),
    ("rwv-hf8l", "workweave delete", "objects_unch", 58),
    ("rwv-bvrh", "workweave delete", "procs_unch", 1682),
    ("rwv-yyfm", "workweave delete", "procs_other_proj", 52),
    ("rwv-bvrh", "member pin", "procs_unch", 13),
    ("rwv-yyfm", "member pin", "procs_other_proj", 30),
    ("rwv-bvrh", "member set-role", "procs_unch", 643),
    ("rwv-bvrh", "member add", "procs_unch", 580),
    ("rwv-bvrh", "member remove", "procs_unch", 629),
    ("rwv-bvrh", "integration set-enabled", "procs_unch", 754),
    ("rwv-yyfm", "abort", "procs_other_proj", 7),
    ("rwv-yyfm", "init", "procs_unch", 116),
    ("rwv-yyfm", "init", "procs_other_proj", 120),
]

METRICS = [
    "net_unch",
    "refs_unch",
    "reflog_unch",
    "objects_unch",
    "files_unch",
    "index_unch",
    "procs_unch",
    "procs_sibling",
    "procs_other_proj",
]


def run(argv, cwd=None, env=None, check=True):
    r = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, text=True)
    if check and r.returncode != 0:
        raise SystemExit("scale-matrix: %s failed (%d)\n%s%s" % (argv, r.returncode, r.stdout, r.stderr))
    return r


class Fixture:
    def __init__(self, root, rwv, projects, members, workweaves):
        self.root = root
        self.rwv = rwv
        self.P, self.M, self.W = projects, members, workweaves
        self.weave = root + "/w"
        self.ww = root + "/ww"
        self.home = root + "/home"
        self.remotes = root + "/remotes"
        self.seat = self.ww + "/p0--w1"
        self.ws_roots = []

    def env(self, extra=None):
        env = dict(os.environ)
        for name in ("GIT_TRACE2_EVENT", "RWV_WEAVE_ROOT", "GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"):
            env.pop(name, None)
        env["HOME"] = self.home
        env["GIT_CONFIG_NOSYSTEM"] = "1"
        if extra:
            env.update(extra)
        return env

    def rwv_(self, args, check=True, extra_env=None):
        return run([self.rwv] + args, env=self.env(extra_env), check=check)

    def git(self, directory, *args):
        return run(["git", "-C", directory] + list(args), env=self.env())


def build_base(fx):
    os.makedirs(fx.home)
    os.makedirs(fx.weave + "/projects")
    os.makedirs(fx.ww)
    os.makedirs(fx.remotes)
    for key, value in [("user.name", "scale"), ("user.email", "scale@example.com"),
                       ("init.defaultBranch", "main"), ("protocol.file.allow", "always"),
                       ("commit.gpgsign", "false")]:
        run(["git", "config", "--global", key, value], env=fx.env())
    printed = fx.rwv_(["-C", fx.weave, "resolve"]).stdout.strip()
    if os.path.realpath(printed) != os.path.realpath(fx.weave):
        raise SystemExit("scale-matrix: rwv resolves %s, not the fixture weave %s" % (printed, fx.weave))
    for p in range(fx.P):
        name = "p%d" % p
        fx.rwv_(["-C", fx.weave, "init", "--history", "linear", name] + ([] if p == 0 else ["--no-activate"]))
        project = "%s/projects/%s" % (fx.weave, name)
        run(["git", "init", "-q", "--bare", "%s/%s.project.git" % (fx.remotes, name)], env=fx.env())
        fx.git(project, "remote", "add", "origin", "%s/%s.project.git" % (fx.remotes, name))
        for i in range(fx.M):
            remote = "%s/%s/m%d.git" % (fx.remotes, name, i)
            os.makedirs(os.path.dirname(remote), exist_ok=True)
            run(["git", "init", "-q", "--bare", remote], env=fx.env())
            seed = fx.root + "/seed"
            run(["git", "clone", "-q", remote, seed], env=fx.env())
            for f in range(3):
                with open("%s/f%d.txt" % (seed, f), "w") as out:
                    out.write("member %d file %d\n" % (i, f))
            fx.git(seed, "add", ".")
            fx.git(seed, "commit", "-qm", "init")
            fx.git(seed, "push", "-q", "origin", "HEAD:main")
            shutil.rmtree(seed)
            fx.rwv_(["-C", fx.weave, "member", "add", "--project", name, "--no-materialize", "file://" + remote])
        fx.git(project, "push", "-q", "origin", "HEAD:main")
        fx.git(project, "branch", "-q", "--set-upstream-to=origin/main")
    for p in range(fx.P):
        for k in range(1, fx.W + 1):
            fx.rwv_(["-C", fx.weave, "workweave", "create", "w%d" % k, "--project", "p%d" % p,
                     "--basedir", fx.ww, "--no-materialize"])
    changed = "%s/local/p0/m0" % fx.seat
    with open(changed + "/seat-change.txt", "w") as out:
        out.write("seat change\n")
    fx.git(changed, "add", ".")
    fx.git(changed, "commit", "-qm", "seat change")


def advance_target(fx):
    member = "%s/local/p0/m0" % fx.weave
    project = "%s/projects/p0" % fx.weave
    with open(member + "/target-change.txt", "w") as out:
        out.write("target change\n")
    fx.git(member, "add", ".")
    fx.git(member, "commit", "-qm", "target change")
    fx.rwv_(["-C", fx.weave, "lock", "--commit", "--project", "p0"])
    fx.git(member, "push", "-q", "origin", "HEAD:main")
    fx.git(project, "push", "-q", "origin", "HEAD:main")


def leave_origin_ahead(fx):
    for directory in ("%s/local/p0/m0" % fx.weave, "%s/projects/p0" % fx.weave):
        before = fx.git(directory, "rev-parse", "HEAD~1").stdout.strip()
        fx.git(directory, "reset", "-q", "--hard", before)
        fx.git(directory, "update-ref", "refs/remotes/origin/main", before)


def reflink_copy(src, dst):
    run(["cp", "-a", "--reflink=auto", src, dst])


def prepare_states(fx, base):
    for stale in (fx.root, base + "/state-A", base + "/state-B"):
        shutil.rmtree(stale, ignore_errors=True)
    build_base(fx)
    advance_target(fx)
    reflink_copy(fx.root, base + "/state-B")
    leave_origin_ahead(fx)
    reflink_copy(fx.root, base + "/state-A")
    shutil.rmtree(fx.root)


def read_gitdir(checkout):
    dot_git = checkout + "/.git"
    if os.path.isdir(dot_git):
        return dot_git, dot_git
    with open(dot_git) as f:
        gitdir = f.read().strip().split("gitdir:", 1)[1].strip()
    common = gitdir
    if os.path.exists(gitdir + "/commondir"):
        with open(gitdir + "/commondir") as f:
            common = os.path.normpath(os.path.join(gitdir, f.read().strip()))
    return gitdir, common


def find_checkouts(roots):
    found = []
    for root in roots:
        for dirpath, dirnames, filenames in os.walk(root):
            if ".git" in dirnames or ".git" in filenames:
                found.append(dirpath)
                dirnames[:] = []
                continue
            dirnames[:] = [d for d in dirnames if d not in ("target", "node_modules", ".venv")]
    return found


def workspace_roots(fx):
    roots = [fx.weave]
    if os.path.isdir(fx.ww):
        roots += [os.path.join(fx.ww, d) for d in sorted(os.listdir(fx.ww))]
    return roots


def identity(fx, checkout):
    for ws in sorted(fx.ws_roots, key=len, reverse=True):
        if checkout == ws or checkout.startswith(ws + "/"):
            return ws, os.path.relpath(checkout, ws)
    return None, checkout


def classify(fx, run_dir, ws, key):
    """changed, project-repo, own-unch, primary-unch, sibling-unch, other-proj, or new."""
    if ws is None:
        return "new"
    parts = key.split("/")
    if parts[0] == "projects" and len(parts) == 2:
        if parts[1] == "p0":
            return "project-repo"
        return "other-proj" if re.fullmatch(r"p\d+", parts[1]) else "new"
    if parts[0] != "local" or len(parts) != 3 or not re.fullmatch(r"p\d+", parts[1]):
        return "new"
    if parts[1] != "p0":
        return "other-proj"
    if parts[2] == "m0":
        return "changed"
    if ws == run_dir:
        return "own-unch"
    if ws == fx.weave:
        return "primary-unch"
    return "sibling-unch"


def snapshot(fx):
    roots = workspace_roots(fx)
    fx.ws_roots = sorted(set(fx.ws_roots) | set(roots))
    snap = {"checkouts": {}, "stores": {}}
    for checkout in find_checkouts(roots):
        try:
            gitdir, common = read_gitdir(checkout)
        except (OSError, IndexError):
            continue
        snap["checkouts"][checkout] = {"gitdir": gitdir, "common": common}
    for common in {c["common"] for c in snap["checkouts"].values()}:
        refs = run(["git", "--git-dir", common, "for-each-ref", "--format=%(refname) %(objectname)"],
                   env=fx.env()).stdout.splitlines()
        counts = dict(line.split(": ") for line in
                      run(["git", "--git-dir", common, "count-objects", "-v"], env=fx.env()).stdout.splitlines())
        logs = {}
        for dirpath, _, filenames in os.walk(common):
            if "/objects" in dirpath or "logs" not in dirpath.split("/"):
                continue
            for name in filenames:
                path = os.path.join(dirpath, name)
                try:
                    with open(path, "rb") as f:
                        logs[os.path.relpath(path, common)] = sum(1 for _ in f)
                except OSError:
                    pass
        snap["stores"][common] = {
            "refs": dict(line.split(" ", 1) for line in refs),
            "objects": int(counts["count"]) + int(counts["in-pack"]),
            "logs": logs,
        }
    return snap


def store_group(fx, run_dir, before, after, common):
    for snap in (before, after):
        for checkout, c in snap["checkouts"].items():
            if c["common"] == common:
                ws, key = identity(fx, checkout)
                group = classify(fx, run_dir, ws, key)
                if group in ("own-unch", "primary-unch", "sibling-unch"):
                    return "unch"
                return group
    return "new"


def written_files(fx, marker_ns):
    found = []
    for top in (fx.weave, fx.ww):
        for dirpath, dirnames, filenames in os.walk(top):
            dirnames[:] = [d for d in dirnames if d not in ("target", "node_modules")]
            for name in filenames:
                path = os.path.join(dirpath, name)
                try:
                    if os.lstat(path).st_mtime_ns > marker_ns:
                        found.append(path)
                except OSError:
                    pass
    return found


def file_group(fx, run_dir, snap, path):
    best = None
    for checkout, c in snap["checkouts"].items():
        if path == checkout or path.startswith(checkout + "/") or path.startswith(c["gitdir"] + "/"):
            if best is None or len(checkout) > len(best):
                best = checkout
    if best is None:
        for checkout, c in snap["checkouts"].items():
            if path.startswith(c["common"] + "/"):
                best = checkout
                break
    if best is None:
        return "weave-level"
    ws, key = identity(fx, best)
    group = classify(fx, run_dir, ws, key)
    return "unch" if group.endswith("-unch") or group == "other-proj" else group


def trace_counts(fx, run_dir, snap, trace_path):
    by_path = {}
    for checkout in snap["checkouts"]:
        ws, key = identity(fx, checkout)
        by_path[os.path.realpath(checkout)] = classify(fx, run_dir, ws, key)
    procs = {}
    with open(trace_path, errors="replace") as f:
        for line in f:
            try:
                event = json.loads(line)
            except ValueError:
                continue
            proc = procs.setdefault(event.get("sid"), {})
            kind = event.get("event")
            if kind == "cmd_name":
                proc["name"] = event.get("name")
            elif kind == "def_repo" and "worktree" not in proc:
                proc["worktree"] = event.get("worktree")
    groups = collections.Counter()
    net = collections.Counter()
    for sid, proc in procs.items():
        worktree = proc.get("worktree")
        group = by_path.get(os.path.realpath(worktree), "outside") if worktree else "outside"
        groups[group] += 1
        if proc.get("name") in NET_COMMANDS and "/" not in sid:
            net[group] += 1
    return groups, net


def write_counts(fx, run_dir, before, after, files, marker_ns):
    counts = collections.Counter()
    for common, a in after["stores"].items():
        b = before["stores"].get(common)
        if b is None or store_group(fx, run_dir, before, after, common) not in ("unch", "other-proj"):
            continue
        counts["refs_unch"] += sum(1 for r, o in a["refs"].items() if b["refs"].get(r) != o)
        counts["refs_unch"] += sum(1 for r in b["refs"] if r not in a["refs"])
        counts["reflog_unch"] += sum(max(0, n - b["logs"].get(name, 0)) for name, n in a["logs"].items())
        counts["objects_unch"] += max(0, a["objects"] - b["objects"])
    for path in files:
        if file_group(fx, run_dir, after, path) != "unch":
            continue
        counts["files_unch"] += 1
        if os.path.basename(path) == "index":
            counts["index_unch"] += 1
    return counts


class Verb:
    def __init__(self, name, state, where, argv, reads, net="none", writes=(), wide=False, prep=(), focus=None):
        self.name, self.state, self.where, self.argv = name, state, where, argv
        self.reads, self.net, self.writes, self.wide, self.prep = reads, net, writes, wide, prep
        self.focus = focus


def verbs(fx):
    last = "local/p0/m%d" % (fx.M - 1)
    new_remote = "{remotes}/new/m.git"
    seed_new = ["sh", "-c", "git init -q --bare {r} && git clone -q {r} {r}.c && cd {r}.c && echo a > a && git add a && git commit -qm i && git push -q origin HEAD:main".replace("{r}", new_remote)]
    lock_first = ("rwv", "seat", ["lock", "--commit"])
    rename_first = ("rwv", "seat", ["branch", "rename", "feat-push"])
    return [
        Verb("status", "B", "seat", ["status"], reads=True),
        Verb("log", "B", "seat", ["log"], reads=True),
        Verb("log --against main", "B", "seat", ["log", "--against", "main"], reads=True),
        Verb("branch list", "B", "seat", ["branch", "list"], reads=False),
        Verb("workweave list", "B", "seat", ["workweave", "list"], reads=False, wide=True),
        Verb("restore-point list", "B", "seat", ["restore-point", "list"], reads=True),
        Verb("doctor", "B", "seat", ["doctor"], reads=True),
        Verb("doctor --all", "B", "seat", ["doctor", "--all"], reads=True, wide=True),
        Verb("doctor --locked", "B", "seat", ["doctor", "--locked"], reads=True),
        Verb("doctor --fix", "B", "seat", ["doctor", "--fix"], reads=True),
        Verb("doctor --migrate", "B", "seat", ["doctor", "--migrate"], reads=True, wide=True),
        Verb("prime", "B", "seat", ["prime"], reads=False),
        Verb("resolve", "B", "seat", ["resolve"], reads=False),
        Verb("explain status", "B", "seat", ["explain", "status"], reads=False),
        Verb("completions", "B", "seat", ["completions", "bash"], reads=False),
        Verb("each --shell true", "B", "seat", ["each", "--shell", "true"], reads=True),
        Verb("fetch", "A", "seat", ["fetch", "-j", "1"], reads=True, net="members", writes=ALL_WRITES),
        Verb("pull", "A", "primary", ["pull", "-j", "1", "--no-materialize"], reads=True, net="members", writes=ALL_WRITES),
        Verb("update", "B", "seat", ["update", "--no-materialize"], reads=True),
        Verb("update --remote", "A", "seat", ["update", "--remote", "-j", "1", "--no-materialize"], reads=True, net="members", writes=ALL_WRITES),
        Verb("lock", "B", "seat", ["lock"], reads=True),
        Verb("lock --commit", "B", "seat", ["lock", "--commit"], reads=True),
        Verb("materialize", "B", "seat", ["materialize"], reads=False),
        Verb("sync", "B", "seat", ["sync"], reads=True),
        Verb("land", "B", "seat", ["land"], reads=True),
        Verb("land --retire", "B", "seat", ["land", "--retire"], reads=True, writes=("refs_unch", "reflog_unch", "files_unch")),
        Verb("push --dry-run", "B", "seat", ["push", "--dry-run"], reads=True, prep=[lock_first, rename_first]),
        Verb("push", "B", "seat", ["push"], reads=True, prep=[lock_first, rename_first]),
        Verb("switch --detach HEAD", "B", "seat", ["switch", "--detach", "HEAD"], reads=True),
        Verb("branch create", "B", "seat", ["branch", "create", "feat-x"], reads=True, writes=("refs_unch", "reflog_unch", "files_unch", "index_unch")),
        Verb("branch rename", "B", "seat", ["branch", "rename", "feat-renamed"], reads=True, writes=("refs_unch", "reflog_unch", "files_unch")),
        Verb("branch set-mode", "B", "seat", ["branch", "set-mode", "p0--w1", "feature", "--target", "main"], reads=False),
        Verb("cherry-pick", "B", "seat", ["cherry-pick", "{pmain}"], reads=True, prep=[lock_first]),
        Verb("workweave create", "B", "primary", ["workweave", "create", "wnew", "--project", "p0", "--basedir", "{ww}", "--no-materialize"], reads=True, writes=("refs_unch", "reflog_unch", "files_unch", "index_unch")),
        Verb("workweave delete", "B", "primary", ["workweave", "delete", "w%d" % fx.W, "--project", "p0"], reads=True, writes=("refs_unch", "files_unch"),
             focus="%s/p0--w%d" % (fx.ww, fx.W)),
        Verb("member pin", "B", "seat", ["member", "pin", "local/p0/m1", "HEAD"], reads=False),
        Verb("member set-role", "B", "seat", ["member", "set-role", "local/p0/m1", "fork"], reads=False),
        Verb("member add", "B", "seat", ["member", "add", "--no-materialize", "file://" + new_remote], reads=False,
             prep=[("sh", None, seed_new)]),
        Verb("member remove", "B", "seat", ["member", "remove", last], reads=False),
        Verb("integration set-enabled", "B", "seat", ["integration", "set-enabled", "static-files", "false"], reads=False),
        Verb("abort", "B", "seat", ["abort"], reads=False),
        Verb("init", "B", "primary", ["init", "--history", "linear", "--no-activate", "pnew"], reads=False),
    ]


def measure(fx, base, verb):
    shutil.rmtree(fx.root, ignore_errors=True)
    reflink_copy("%s/state-%s" % (base, verb.state), fx.root)
    fx.ws_roots = []
    pmain = fx.git(fx.weave + "/projects/p0", "rev-parse", "main").stdout.strip()
    subst = {"{ww}": fx.ww, "{pmain}": pmain, "{remotes}": fx.remotes}

    def sub(text):
        for key, value in subst.items():
            text = text.replace(key, value)
        return text

    where = {"seat": fx.seat, "primary": fx.weave}
    for kind, at, args in verb.prep:
        args = [sub(a) for a in args]
        if kind == "rwv":
            fx.rwv_(["-C", where[at]] + args)
        else:
            run(args, env=fx.env())
    run_dir = where[verb.where]
    own = verb.focus or run_dir
    argv = [sub(a) for a in verb.argv]
    trace = base + "/trace.json"
    if os.path.exists(trace):
        os.remove(trace)
    before = snapshot(fx)
    marker = base + "/marker"
    with open(marker, "w") as f:
        f.write("x")
    time.sleep(0.05)
    marker_ns = os.stat(marker).st_mtime_ns
    time.sleep(0.05)
    started = time.time()
    result = run([fx.rwv, "-C", run_dir] + argv, env=fx.env({"GIT_TRACE2_EVENT": trace}), check=False)
    wall = time.time() - started
    files = written_files(fx, marker_ns)
    after = snapshot(fx)
    groups, net = trace_counts(fx, own, before, trace) if os.path.exists(trace) else ({}, {})
    counts = write_counts(fx, own, before, after, files, marker_ns)
    counts["net_unch"] = net["own-unch"] + net["primary-unch"] + net["sibling-unch"] + net["other-proj"]
    counts["procs_unch"] = groups["own-unch"] + groups["primary-unch"]
    counts["procs_sibling"] = groups["sibling-unch"]
    counts["procs_other_proj"] = groups["other-proj"]
    counts["procs_changed"] = groups["changed"]
    counts["procs_total"] = sum(groups.values())
    counts["net_total"] = sum(net.values())
    return counts, wall, result


def targets(fx, verb):
    """The most each metric may be, by the verb's contract; None where the contract writes it."""
    unchanged = fx.M - 1
    t = {m: 0 for m in METRICS}
    t["procs_unch"] = PROCS_PER_UNCHANGED_MEMBER * unchanged if verb.reads else 0
    if verb.net == "members":
        t["net_unch"] = None
    for m in verb.writes:
        t[m] = None
    if verb.wide:
        t["procs_sibling"] = None
        t["procs_other_proj"] = None
    return t


def judge(fx, verb, counts, exit_code):
    failures = []
    excepted = {(issue, m): allowed for issue, v, m, allowed in EXCEPTIONS if v == verb.name}
    entries = {m: (issue, allowed) for (issue, m), allowed in excepted.items()}
    for metric, target in targets(fx, verb).items():
        got = counts[metric]
        entry = entries.get(metric)
        if target is None:
            if entry:
                failures.append("%s %s: exception %s lists a metric this verb's contract leaves unbounded" % (verb.name, metric, entry[0]))
            continue
        if entry:
            issue, allowed = entry
            if got <= target:
                failures.append("%s %s: %d is within the target %d, so the exception for %s is stale; remove it" % (verb.name, metric, got, target, issue))
            elif got > allowed:
                failures.append("%s %s: %d exceeds the %d that %s allows" % (verb.name, metric, got, allowed, issue))
        elif got > target:
            failures.append("%s %s: %d exceeds the target %d and no exception covers it" % (verb.name, metric, got, target))
    return failures


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--rwv", required=True)
    ap.add_argument("--out")
    ap.add_argument("--keep", action="store_true")
    ap.add_argument("--projects", type=int, default=2)
    ap.add_argument("--members", type=int, default=30)
    ap.add_argument("--workweaves", type=int, default=3)
    ap.add_argument("--verbs", default="")
    ap.add_argument("--list", action="store_true")
    ap.add_argument("--baseline", action="store_true", help="print every count above its target as an EXCEPTIONS line instead of judging")
    args = ap.parse_args()
    if not os.path.isabs(args.rwv):
        sys.exit("scale-matrix: --rwv must be an absolute path")
    out = os.path.realpath(args.out or tempfile.mkdtemp(prefix="rwv-scale-", dir=os.environ.get("TMPDIR") or "/tmp"))
    os.makedirs(out, exist_ok=True)
    fx = Fixture(out + "/live", os.path.realpath(args.rwv), args.projects, args.members, args.workweaves)
    selected = [v for v in args.verbs.split(",") if v]
    table = [v for v in verbs(fx) if not selected or v.name in selected]
    if args.list:
        print("\n".join(v.name for v in table))
        return 0
    started = time.time()
    prepare_states(fx, out)
    print("scale-matrix: fixture P%d M%d W%d built in %.0f s" % (fx.P, fx.M, fx.W, time.time() - started), flush=True)
    head = ["verb", "exit", "wall_s", "procs_total", "procs_changed"] + METRICS + ["net_total"]
    print("\t".join(head), flush=True)
    failures = []
    baseline = []
    for verb in table:
        counts, wall, result = measure(fx, out, verb)
        print("\t".join([verb.name, str(result.returncode), "%.2f" % wall, str(counts["procs_total"]), str(counts["procs_changed"])]
                        + [str(counts[m]) for m in METRICS] + [str(counts["net_total"])]), flush=True)
        if args.baseline:
            for metric, target in targets(fx, verb).items():
                if target is not None and counts[metric] > target:
                    baseline.append('    ("rwv-?", "%s", "%s", %d),' % (verb.name, metric, counts[metric]))
        else:
            failures += judge(fx, verb, counts, result.returncode)
    shutil.rmtree(fx.root, ignore_errors=True)
    if args.baseline:
        print("\n".join(baseline))
    print("\nknown exceptions (issue, verb, metric, allowed today):")
    for issue, verb, metric, allowed in EXCEPTIONS:
        print("  %s\t%s\t%s\t<= %d" % (issue, verb, metric, allowed))
    if failures:
        print("\nSCALE-MATRIX: %d failure(s); scratch kept at %s" % (len(failures), out), file=sys.stderr)
        for failure in failures:
            print("  " + failure, file=sys.stderr)
        return 1
    if not args.keep and not args.out:
        shutil.rmtree(out, ignore_errors=True)
    print("SCALE-MATRIX: %d verbs met their targets or their listed exceptions in %.0f s" % (len(table), time.time() - started))
    return 0


if __name__ == "__main__":
    sys.exit(main())
