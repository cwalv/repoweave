#!/usr/bin/env python3
"""The scale stage: a verb's work follows what changed, not the weave's size.

Builds a weave of P projects with M members each and W workweaves per project,
over local bare remotes, with HOME redirected into the scratch directory, then
changes exactly one member (project p0, member m0, in the seat p0--w1). Each
verb runs from a fresh copy of the same prepared state under
GIT_TRACE2_EVENT, and its git processes, network contacts and writes are
counted by what they touched: the changed member, the unchanged members of the
seat and of the primary, the sibling seats, and the other projects. A git fed
a list of paths to read the attributes or the bytes of is counted again as a
scan: a scan of an unchanged member is work that grows with its files.

Every assertion is a count. Wall time is printed per verb and never asserted.
A count above its target must be listed in EXCEPTIONS with the most it may be
today; a listed count that no longer exceeds its target fails the stage, so an
exception whose fix has landed has to be removed.

The growth pass then grows the weave around one changed member instead of
growing its members: one project of three members, built twice, once small
and once grown in workweaves (each with a lock of its own), the member's
local branches, its restore points and the relocks in the project's history.
The seat's member is ahead of its target and behind it. sync, a sync that
stops on a conflict, land and land --retire run in each, and the total of
git processes each starts in the grown weave must equal the total in the small
one, or exceed it by no more than GROWTH_EXCEPTIONS allows.

    scripts/scale-matrix.py --rwv <abs path to rwv> [--out <abs dir>] [--keep]
        [--projects P] [--members M] [--workweaves W] [--verbs a,b] [--list] [--baseline]
        [--growth on|off|only]
"""
import argparse
import collections
import json
import os
import re
import resource
import shutil
import subprocess
import sys
import tempfile
import time

PROCS_PER_UNCHANGED_MEMBER = 4

ALL_WRITES = ("refs_unch", "reflog_unch", "objects_unch", "files_unch", "index_unch")

NET_COMMANDS = {"fetch", "ls-remote", "push", "clone", "pull", "fetch-pack", "send-pack"}

# A git fed its paths on stdin reads the attributes or the bytes of each, work
# that grows with the files of the checkout rather than with what changed.
PER_FILE_COMMANDS = {"check-attr", "hash-object"}


def scans_files(argv):
    return len(argv) > 1 and argv[1] in PER_FILE_COMMANDS and any(a.startswith("--stdin") for a in argv[2:])

# (verb, metric, most the count may be today)
EXCEPTIONS = [
    ("status", "procs_unch", 174),
    ("log --against main", "procs_unch", 145),
    ("doctor", "procs_unch", 232),
    ("doctor", "procs_other_proj", 16),
    ("doctor --all", "procs_unch", 319),
    ("doctor (primary)", "procs_unch", 203),
    ("doctor (primary)", "procs_other_proj", 44),
    ("doctor --all (primary)", "procs_unch", 203),
    ("doctor --fix", "procs_unch", 348),
    ("doctor --fix", "procs_other_proj", 16),
    ("doctor --migrate", "procs_unch", 203),
    ("each --shell true", "procs_other_proj", 4),
    ("each --dry-run --json", "procs_other_proj", 4),
    ("fetch", "procs_unch", 406),
    ("pull", "procs_unch", 493),
    ("update", "procs_unch", 145),
    ("update --remote", "procs_unch", 522),
    ("lock", "procs_unch", 174),
    ("lock --commit", "procs_unch", 174),
    ("land", "procs_unch", 377),
    ("land --retire", "procs_unch", 1276),
    ("push --dry-run", "procs_unch", 145),
    ("push", "procs_unch", 145),
    ("switch --detach HEAD", "reflog_unch", 29),
    ("switch --detach HEAD", "files_unch", 116),
    ("switch --detach HEAD", "index_unch", 29),
    ("switch --detach HEAD", "procs_unch", 435),
    ("branch create", "procs_unch", 580),
    ("branch rename", "procs_unch", 290),
    ("workweave create", "procs_unch", 290),
    ("workweave delete", "procs_unch", 522),
    ("member pin", "procs_unch", 8),
    ("member set-role", "procs_unch", 2),
]

# (verb, most the grown weave's git processes may exceed the small one's today)
GROWTH_EXCEPTIONS = []

GROWTH_SIZES = {
    "small": {"workweaves": 2, "branches": 2, "backups": 2, "relocks": 2},
    "grown": {"workweaves": 12, "branches": 40, "backups": 200, "relocks": 100},
}

GROWTH_AHEAD = 5
GROWTH_BEHIND = 3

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
    "scans_unch",
]


def run(argv, cwd=None, env=None, check=True):
    r = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, text=True)
    if check and r.returncode != 0:
        raise SystemExit("scale-matrix: %s failed (%d)\n%s%s" % (argv, r.returncode, r.stdout, r.stderr))
    return r


# Every command the matrix runs starts from these and the fixture's own HOME;
# nothing else the caller exported reaches git or rwv.
PASSED_THROUGH = ("PATH", "TMPDIR", "SystemRoot", "PATHEXT", "ComSpec", "TEMP", "TMP")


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
        env = {name: os.environ[name] for name in PASSED_THROUGH if name in os.environ}
        env.update(HOME=self.home, XDG_CONFIG_HOME=self.home + "/.config")
        env["GIT_CONFIG_NOSYSTEM"] = "1"
        env["GIT_TERMINAL_PROMPT"] = "0"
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
            if kind == "start":
                proc["argv"] = event.get("argv") or []
            elif kind == "cmd_name":
                proc["name"] = event.get("name")
            elif kind == "def_repo" and "worktree" not in proc:
                proc["worktree"] = event.get("worktree")
    groups = collections.Counter()
    net = collections.Counter()
    scans = collections.Counter()
    for sid, proc in procs.items():
        worktree = proc.get("worktree")
        group = by_path.get(os.path.realpath(worktree), "outside") if worktree else "outside"
        groups[group] += 1
        if proc.get("name") in NET_COMMANDS and "/" not in sid:
            net[group] += 1
        if scans_files(proc.get("argv", [])):
            scans[group] += 1
    return groups, net, scans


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
    def __init__(self, name, state, where, argv, reads, net="none", writes=(), wide=False, prep=(), focus=None,
                 places=False):
        self.name, self.state, self.where, self.argv = name, state, where, argv
        self.reads, self.net, self.writes, self.wide, self.prep = reads, net, writes, wide, prep
        self.focus = focus
        self.places = places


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
        Verb("doctor (primary)", "B", "primary", ["doctor"], reads=True),
        Verb("doctor --all (primary)", "B", "primary", ["doctor", "--all"], reads=True, wide=True),
        Verb("doctor --locked", "B", "seat", ["doctor", "--locked"], reads=True),
        Verb("doctor --fix", "B", "seat", ["doctor", "--fix"], reads=True),
        Verb("doctor --migrate", "B", "seat", ["doctor", "--migrate"], reads=True, wide=True),
        Verb("prime", "B", "seat", ["prime"], reads=False),
        Verb("resolve", "B", "seat", ["resolve"], reads=False),
        Verb("explain status", "B", "seat", ["explain", "status"], reads=False),
        Verb("completions", "B", "seat", ["completions", "bash"], reads=False),
        Verb("each --shell true", "B", "seat", ["each", "--shell", "true"], reads=True),
        Verb("status --manifest-only", "B", "seat", ["status", "--manifest-only"], reads=False),
        Verb("each --dry-run --json", "B", "seat", ["each", "--dry-run", "--json", "--repo", "re:.", "--", "true"], reads=False),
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
        Verb("workweave create", "B", "primary", ["workweave", "create", "wnew", "--project", "p0", "--basedir", "{ww}", "--no-materialize"], reads=True, writes=("refs_unch", "reflog_unch", "files_unch", "index_unch"),
             places=True),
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
    cpu_before = resource.getrusage(resource.RUSAGE_CHILDREN)
    started = time.time()
    result = run([fx.rwv, "-C", run_dir] + argv, env=fx.env({"GIT_TRACE2_EVENT": trace}), check=False)
    wall = time.time() - started
    cpu_after = resource.getrusage(resource.RUSAGE_CHILDREN)
    cpu = (cpu_after.ru_utime - cpu_before.ru_utime) + (cpu_after.ru_stime - cpu_before.ru_stime)
    files = written_files(fx, marker_ns)
    after = snapshot(fx)
    groups, net, scans = trace_counts(fx, own, before, trace) if os.path.exists(trace) else ({}, {}, {})
    counts = write_counts(fx, own, before, after, files, marker_ns)
    counts["net_unch"] = net["own-unch"] + net["primary-unch"] + net["sibling-unch"] + net["other-proj"]
    counts["procs_unch"] = groups["own-unch"] + groups["primary-unch"]
    counts["procs_sibling"] = groups["sibling-unch"]
    counts["procs_other_proj"] = groups["other-proj"]
    counts["scans_unch"] = sum(scans.get(g, 0) for g in ("own-unch", "primary-unch", "sibling-unch", "other-proj"))
    counts["procs_changed"] = groups["changed"]
    counts["procs_total"] = sum(groups.values())
    counts["net_total"] = sum(net.values())
    counts["cpu_s"] = cpu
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
    if verb.places:
        # A file cloned from another workspace is first hashed there, where
        # the filesystem can clone it at all: the scan follows what is placed.
        t["scans_unch"] = None
    return t


def judge(fx, verb, counts, exit_code):
    failures = []
    entries = {m: allowed for v, m, allowed in EXCEPTIONS if v == verb.name}
    for metric, target in targets(fx, verb).items():
        got = counts[metric]
        entry = entries.get(metric)
        if target is None:
            if entry:
                failures.append("%s %s: an exception lists a metric this verb's contract leaves unbounded" % (verb.name, metric))
            continue
        if entry:
            allowed = entry
            if got <= target:
                failures.append("%s %s: %d is within the target %d, so its exception is stale; remove it" % (verb.name, metric, got, target))
            elif got > allowed:
                failures.append("%s %s: %d exceeds the %d its exception allows" % (verb.name, metric, got, allowed))
        elif got > target:
            failures.append("%s %s: %d exceeds the target %d and no exception covers it" % (verb.name, metric, got, target))
    return failures


def commit_files(fx, checkout, stem, count):
    for i in range(count):
        with open("%s/%s-%d.txt" % (checkout, stem, i), "w") as out:
            out.write("%s %d\n" % (stem, i))
        fx.git(checkout, "add", ".")
        fx.git(checkout, "commit", "-qm", "%s %d" % (stem, i))


def relock_history(fx, relocks):
    """`relocks` commits of the member, each pinned by a lock commit of the project's main."""
    member = "%s/local/p0/m0" % fx.weave
    project = "%s/projects/p0" % fx.weave
    for i in range(relocks):
        commit_files(fx, member, "relock%d" % i, 1)
        head = fx.git(member, "rev-parse", "HEAD").stdout.strip()
        with open(project + "/rwv.lock") as f:
            lock = json.load(f)
        lock["repositories"]["local/p0/m0"]["version"] = head
        with open(project + "/rwv.lock", "w") as f:
            f.write(json.dumps(lock, indent=2) + "\n")
        fx.git(project, "commit", "-qam", "lock: relock %d" % i)


def build_growth(fx, size):
    build_base(fx)
    seat_member = "%s/local/p0/m0" % fx.seat
    primary_member = "%s/local/p0/m0" % fx.weave
    commit_files(fx, seat_member, "seat", GROWTH_AHEAD)
    relock_history(fx, size["relocks"])
    commit_files(fx, primary_member, "target", GROWTH_BEHIND)
    fx.rwv_(["-C", fx.weave, "lock", "--commit", "--project", "p0"])
    for k in range(2, fx.W + 1):
        sibling = "%s/p0--w%d" % (fx.ww, k)
        commit_files(fx, sibling + "/local/p0/m0", "w%d" % k, 1)
        fx.rwv_(["-C", sibling, "lock", "--commit"])
    for b in range(size["branches"]):
        fx.git(primary_member, "branch", "op-%d" % b, "HEAD~%d" % (b % GROWTH_BEHIND))
    if size["branches"]:
        for b in range(size["branches"]):
            fx.git(primary_member, "checkout", "-q", "op-%d" % b)
            commit_files(fx, primary_member, "op%d" % b, 1)
        fx.git(primary_member, "checkout", "-q", "main")
    tree = fx.git(primary_member, "rev-parse", "HEAD^{tree}").stdout.strip()
    parents = fx.git(primary_member, "rev-list", "--all").stdout.split()
    updates = []
    for i in range(size["backups"]):
        kept = fx.git(primary_member, "commit-tree", tree, "-p", parents[i % len(parents)],
                      "-m", "kept %d" % i).stdout.strip()
        updates.append("create refs/rwv/backup/kept-%d/%s %s\n" % (i, kept[:12], kept))
    if updates:
        subprocess.run(["git", "-C", primary_member, "update-ref", "--stdin"], input="".join(updates),
                       text=True, check=True, capture_output=True, env=fx.env())


def conflicting_edits(fx):
    for checkout, side in ((fx.seat, "seat"), (fx.weave, "target")):
        member = checkout + "/local/p0/m0"
        with open(member + "/f0.txt", "w") as out:
            out.write("%s side\n" % side)
        fx.git(member, "commit", "-qam", "%s edits f0" % side)
    fx.rwv_(["-C", fx.weave, "lock", "--commit", "--project", "p0"])


GROWTH_VERBS = [
    ("sync", ["sync"], None),
    ("sync (conflict)", ["sync"], conflicting_edits),
    ("land", ["land"], None),
    ("land --retire", ["land", "--retire"], None),
    ("status", ["status"], None),
]


def git_processes(trace):
    started = 0
    with open(trace, errors="replace") as f:
        for line in f:
            try:
                started += json.loads(line).get("event") == "start"
            except ValueError:
                continue
    return started


def growth_pass(out, rwv):
    counts = {}
    for name, size in GROWTH_SIZES.items():
        base = "%s/growth-%s" % (out, name)
        fx = Fixture(base + "/live", rwv, 1, 3, size["workweaves"])
        shutil.rmtree(base, ignore_errors=True)
        started = time.time()
        build_growth(fx, size)
        reflink_copy(fx.root, base + "/state")
        print("scale-matrix: growth fixture %s %s built in %.0f s" % (name, size, time.time() - started), flush=True)
        for verb, argv, prep in GROWTH_VERBS:
            shutil.rmtree(fx.root, ignore_errors=True)
            reflink_copy(base + "/state", fx.root)
            if prep:
                prep(fx)
            trace = base + "/trace.json"
            if os.path.exists(trace):
                os.remove(trace)
            started = time.time()
            result = run([rwv, "-C", fx.seat] + argv, env=fx.env({"GIT_TRACE2_EVENT": trace}), check=False)
            wall = time.time() - started
            counts[(verb, name)] = git_processes(trace)
            print("%s\t%s\texit %d\t%.2f s\t%d git processes" % (name, verb, result.returncode, wall,
                                                                   counts[(verb, name)]), flush=True)
        shutil.rmtree(fx.root, ignore_errors=True)
    failures = []
    allowed = dict(GROWTH_EXCEPTIONS)
    for verb, _, _ in GROWTH_VERBS:
        grew = counts[(verb, "grown")] - counts[(verb, "small")]
        entry = allowed.get(verb)
        if entry is None:
            if grew != 0:
                failures.append("growth %s: %d git processes in the grown weave against %d in the small one"
                                % (verb, counts[(verb, "grown")], counts[(verb, "small")]))
        elif grew <= 0:
            failures.append("growth %s: no longer grows, so its exception is stale; remove it" % verb)
        elif grew > entry:
            failures.append("growth %s: grows by %d, more than the %d its exception allows" % (verb, grew, entry))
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
    ap.add_argument("--growth", choices=("on", "off", "only"), default="on")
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
    failures = []
    if args.growth != "only":
        prepare_states(fx, out)
        print("scale-matrix: fixture P%d M%d W%d built in %.0f s" % (fx.P, fx.M, fx.W, time.time() - started), flush=True)
        head = ["verb", "exit", "wall_s", "cpu_s", "procs_total", "procs_changed"] + METRICS + ["net_total"]
        print("\t".join(head), flush=True)
        baseline = []
        for verb in table:
            counts, wall, result = measure(fx, out, verb)
            print("\t".join([verb.name, str(result.returncode), "%.2f" % wall, "%.2f" % counts["cpu_s"], str(counts["procs_total"]), str(counts["procs_changed"])]
                            + [str(counts[m]) for m in METRICS] + [str(counts["net_total"])]), flush=True)
            if args.baseline:
                for metric, target in targets(fx, verb).items():
                    if target is not None and counts[metric] > target:
                        baseline.append('    ("%s", "%s", %d),' % (verb.name, metric, counts[metric]))
            else:
                failures += judge(fx, verb, counts, result.returncode)
        shutil.rmtree(fx.root, ignore_errors=True)
        if args.baseline:
            print("\n".join(baseline))
        print("\nknown exceptions (verb, metric, allowed today):")
        for verb, metric, allowed in EXCEPTIONS:
            print("  %s\t%s\t<= %d" % (verb, metric, allowed))
    if args.growth != "off":
        print("\nscale-matrix: growth pass, %s against %s" % (GROWTH_SIZES["grown"], GROWTH_SIZES["small"]), flush=True)
        failures += growth_pass(out, os.path.realpath(args.rwv))
        print("\nknown growth exceptions (verb, most the grown weave may add today):")
        for verb, most in GROWTH_EXCEPTIONS:
            print("  %s\t<= %d" % (verb, most))
    if failures:
        print("\nSCALE-MATRIX: %d failure(s); scratch kept at %s" % (len(failures), out), file=sys.stderr)
        for failure in failures:
            print("  " + failure, file=sys.stderr)
        return 1
    if not args.keep and not args.out:
        shutil.rmtree(out, ignore_errors=True)
    print("SCALE-MATRIX: %d verbs met their targets or their listed exceptions in %.0f s"
          % ((len(table) if args.growth != "only" else 0) + (len(GROWTH_VERBS) if args.growth != "off" else 0),
             time.time() - started))
    return 0


if __name__ == "__main__":
    sys.exit(main())
