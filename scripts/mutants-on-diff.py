#!/usr/bin/env python3
"""Mutation testing of the lines one landing changed.

    scripts/mutants-on-diff.py --base <rev> [--rev <rev>] [--features <list>]
        [--also <nextest filterset>] [--limit <minutes>] [--out <dir>]

Takes the diff of --base..--rev (--rev defaults to HEAD), and for each source
line it changed in src/ lets the pinned cargo-mutants (scripts/mutants-pinned.sh)
write a fault into a copy of the SOURCE, build it, and run the unit tests of the
touched modules (a filterset of module paths, plus --also). A mutant no test
fails is "missed". Nothing is read at run time: an environment variable would
not reach the many tests that start rwv, or themselves, with a cleared
environment.

The same tests first run once under coverage, so a missed mutant is told apart:

  never run   no line of the mutated span ran in those tests; the fault is not
              evidence of a weak test but of a test that is missing or not chosen
  ran, no test failed
              a line of the span ran and every test passed with the fault in

Mutants of lines under tests/ or inside test modules are not made. The tests run
are the unit kind of the touched modules: a guard reached only through a spawned
rwv, or only by a test of another module, shows as "never run" until --also
names those tests.

Not part of CI and not part of scripts/ci-local.sh: run it on the machine that
builds fast (`vm --cmd 'scripts/mutants-on-diff.py --base <rev>'`). The run is
cut off after --limit minutes (default 60); the mutants not reached are listed.
The build runs without debug info and with CARGO_BUILD_JOBS=4 (set either in the
environment to change it): linking many test binaries at once exhausts memory.
A mutant whose build or test was killed by signal 9 is no result and is listed
as KILLED. The status is 0 where no mutant is missed, 1 where one is, 2 where
the run could not be made or a mutant was killed.
"""
import argparse
import atexit
import collections
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time

REPO = os.path.realpath(os.path.join(os.path.dirname(__file__), ".."))


def run(cmd, **kw):
    return subprocess.run(cmd, check=True, text=True, **kw)


def git(*args):
    return run(["git", "-C", REPO, *args], stdout=subprocess.PIPE).stdout


def die(msg):
    print(f"mutants-on-diff: {msg}", file=sys.stderr)
    sys.exit(2)


def remove_abandoned(cache):
    """Removes the work folders of runs that no longer live."""
    for name in os.listdir(cache):
        if not name.startswith("mutants-"):
            continue
        try:
            os.kill(int(open(os.path.join(cache, name, "pid")).read()), 0)
        except (OSError, ValueError):
            shutil.rmtree(os.path.join(cache, name), ignore_errors=True)


def module_filter(files):
    """A nextest filterset of the unit tests of the modules `files` hold."""
    names = []
    for path in files:
        m = re.fullmatch(r"src/(.+)\.rs", path)
        if not m:
            continue
        parts = m.group(1).split("/")
        if parts[-1] in ("mod", "lib", "main"):
            parts.pop()
        if parts:
            names.append("::".join(parts))
    if not names:
        return None
    return "(kind(lib) | kind(bin)) & (" + " | ".join(f"test(/^{n}::/)" for n in names) + ")"


def sysroot_tool(name):
    sysroot = run(["rustc", "--print", "sysroot"], stdout=subprocess.PIPE).stdout.strip()
    host = re.search(r"^host: (.*)$", run(["rustc", "-vV"], stdout=subprocess.PIPE).stdout, re.M).group(1)
    path = os.path.join(sysroot, "lib", "rustlib", host, "bin", name)
    if not os.path.exists(path):
        die(f"{name} is missing: rustup component add llvm-tools")
    return path


def covered_lines(tree, out, features, filterset, env):
    """{path under tree: set of lines a test ran}, from one instrumented run."""
    cov = os.path.join(out, "coverage")
    shutil.rmtree(cov, ignore_errors=True)
    os.makedirs(cov)
    target = os.path.join(env["CARGO_TARGET_DIR"] + "-coverage")
    cenv = dict(env, CARGO_TARGET_DIR=target, RUSTFLAGS="-C instrument-coverage",
                LLVM_PROFILE_FILE=os.path.join(cov, "%p-%m.profraw"))
    feat = ["--features", features] if features else []
    base = ["cargo", "nextest", "run", *feat, "-E", filterset, "--no-tests=pass", "--fail-fast"]
    subprocess.run(base, cwd=tree, env=cenv, check=False)
    listed = run(["cargo", "nextest", "list", *feat, "-E", filterset, "--message-format", "json"],
                 cwd=tree, env=cenv, stdout=subprocess.PIPE).stdout
    binaries = [s["binary-path"] for s in json.loads(listed)["rust-suites"].values()]
    raws = [os.path.join(cov, f) for f in os.listdir(cov) if f.endswith(".profraw")]
    print(f"mutants-on-diff: {len(raws)} profile files from {len(binaries)} test binaries")
    if not raws:
        return {}
    merged = os.path.join(cov, "merged.profdata")
    run([sysroot_tool("llvm-profdata"), "merge", "-sparse", *raws, "-o", merged])
    rest = [a for b in binaries[1:] for a in ("-object", b)]
    lcov = run([sysroot_tool("llvm-cov"), "export", "--format=lcov", f"--instr-profile={merged}",
                "--ignore-filename-regex=/\\.cargo/|/rustc/|/vendor/",
                binaries[0], *rest], stdout=subprocess.PIPE).stdout
    lines = collections.defaultdict(set)
    sources = set()
    current = None
    for row in lcov.splitlines():
        if row.startswith("SF:"):
            path = row[3:]
            current = os.path.relpath(path if os.path.isabs(path) else os.path.join(tree, path), tree)
            sources.add(path)
        elif row.startswith("DA:") and current:
            n, count = row[3:].split(",")[:2]
            if int(count) > 0:
                lines[current].add(int(n))
    print(f"mutants-on-diff: llvm-cov names {len(sources)} source files, e.g. {sorted(sources)[:3]}")
    return lines


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--base", required=True)
    ap.add_argument("--rev", default="HEAD")
    ap.add_argument("--features", default="")
    ap.add_argument("--also", action="append", default=[], help="a nextest filterset of more tests to run")
    ap.add_argument("--limit", type=int, default=60, help="minutes")
    ap.add_argument("--coverage-only", action="store_true", help="run only the coverage pass and print the lines it saw in the mutated files")
    ap.add_argument("--out", default=None)
    args = ap.parse_args()

    base = git("rev-parse", "--verify", args.base + "^{commit}").strip()
    rev = git("rev-parse", "--verify", args.rev + "^{commit}").strip()
    files = [f for f in git("diff", "--name-only", "--diff-filter=AM", base, rev, "--", "src").split("\n") if f.endswith(".rs")]
    if not files:
        print("mutants-on-diff: the diff changes no source file under src/; nothing to mutate")
        return 0

    sysroot_tool("llvm-profdata")
    env = dict(os.environ)
    for key in ("CARGO_PROFILE_DEV_DEBUG", "CARGO_PROFILE_TEST_DEBUG"):
        env.setdefault(key, "0")
    env.setdefault("CARGO_BUILD_JOBS", "4")
    for pinned in ("mutants-pinned.sh", "nextest-pinned.sh"):
        pin = run([os.path.join(REPO, "scripts", pinned)], stdout=subprocess.PIPE).stdout.strip()
        if pin:
            env["PATH"] = pin + os.pathsep + env["PATH"]
    target = env.get("CARGO_TARGET_DIR")
    if target:
        cache = os.path.join(os.path.dirname(os.path.realpath(target)), "mutants-work")
    else:
        cache = os.path.join(env.get("XDG_CACHE_HOME") or os.path.expanduser("~/.cache"), "rwv", "mutants-work")
        env["CARGO_TARGET_DIR"] = os.path.join(cache, "target")
    os.makedirs(cache, exist_ok=True)
    remove_abandoned(cache)
    if args.out:
        out = os.path.realpath(args.out)
        os.makedirs(out, exist_ok=True)
    else:
        out = tempfile.mkdtemp(prefix="mutants-", dir=cache)
        atexit.register(shutil.rmtree, out, True)
    with open(os.path.join(out, "pid"), "w") as f:
        f.write(str(os.getpid()))
    for sig in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(sig, lambda *_: sys.exit(143))

    tree = os.path.join(out, "tree")
    atexit.register(shutil.rmtree, tree, True)
    atexit.register(shutil.rmtree, os.path.join(out, "coverage"), True)
    shutil.rmtree(tree, ignore_errors=True)
    os.makedirs(tree)
    archive = subprocess.Popen(["git", "-C", REPO, "archive", rev], stdout=subprocess.PIPE)
    run(["tar", "-xm", "-C", tree], stdin=archive.stdout)
    if archive.wait() != 0:
        die("git archive failed")
    diff = os.path.join(out, "changed.diff")
    with open(diff, "w") as f:
        f.write(git("diff", "-U0", base, rev, "--", *files))

    feat = ["--features", args.features] if args.features else []
    listed = run(["cargo", "mutants", "--list", "--json", "--in-diff", diff, *feat],
                 cwd=tree, env=env, stdout=subprocess.PIPE).stdout
    mutated_files = sorted({m["file"] for m in json.loads(listed)})
    if not mutated_files:
        print("mutants-on-diff: no changed line can be mutated; nothing to run")
        return 0
    filterset = module_filter(mutated_files)
    if args.also:
        filterset = "(" + filterset + ") | " + " | ".join(f"({a})" for a in args.also)

    started = time.time()
    print(f"mutants-on-diff: {base[:8]}..{rev[:8]}, mutating {', '.join(mutated_files)}; tests: {filterset}")
    covered = covered_lines(tree, out, args.features, filterset, env)
    covered_at = time.time()
    print(f"mutants-on-diff: coverage run {covered_at - started:.0f} s; lines seen: "
          + ", ".join(f"{f} {len(l)}" for f, l in sorted(covered.items()) if f in mutated_files))
    if args.coverage_only:
        return 0

    mutants_out = os.path.join(out, "mutants.out")
    shutil.rmtree(mutants_out, ignore_errors=True)
    cmd = ["cargo", "mutants", "--in-place", "--in-diff", diff, "--output", out, "--no-shuffle",
           "--test-tool", "nextest", *feat, "--", "-E", filterset, "--no-tests=pass", "--fail-fast"]
    cut_off = False
    proc = subprocess.Popen(cmd, cwd=tree, env=env, start_new_session=True)
    atexit.register(lambda: proc.poll() is None and os.killpg(proc.pid, 15))
    try:
        proc.wait(timeout=args.limit * 60)
    except subprocess.TimeoutExpired:
        cut_off = True
        os.killpg(proc.pid, 15)
        proc.wait()
    mutated_at = time.time()

    def names(kind):
        path = os.path.join(mutants_out, kind + ".txt")
        return [l for l in open(path).read().splitlines() if l] if os.path.exists(path) else []

    listing = json.load(open(os.path.join(mutants_out, "mutants.json"))) if os.path.exists(os.path.join(mutants_out, "mutants.json")) else []
    spans = {}
    for m in listing:
        spans[m["name"]] = m
    counts = {k: len(names(k)) for k in ("caught", "missed", "unviable", "timeout")}
    tried = sum(counts.values())
    print(f"mutants-on-diff: {len(listing)} mutants, caught {counts['caught']}, missed {counts['missed']}, "
          f"unviable {counts['unviable']}, timeout {counts['timeout']}, not tried {len(listing) - tried}")
    print(f"mutants-on-diff: mutation run {mutated_at - covered_at:.0f} s" + (f", cut off at the limit of {args.limit} min" if cut_off else ""))

    def reached(entry):
        span = entry["span"]
        ran = covered.get(entry["file"], set())
        return any(n in ran for n in range(span["start"]["line"], span["end"]["line"] + 1))

    killed = []
    log_dir = os.path.join(mutants_out, "log")
    for name in sorted(os.listdir(log_dir)) if os.path.isdir(log_dir) else []:
        text = open(os.path.join(log_dir, name), errors="replace").read()
        if re.search(r"signal: 9\b|SIGKILL", text):
            killed.append(name)
    for name in killed:
        print(f"KILLED (signal 9, not a result; run it again): {name}")

    missed = names("missed")
    grouped = collections.defaultdict(list)
    for line in missed:
        entry = spans.get(line)
        how = "ran, no test failed" if entry is not None and reached(entry) else "never run"
        function = ((entry or {}).get("function") or {}).get("function_name") or "(outside a function)"
        file = entry["file"] if entry else line.split(":")[0]
        grouped[(file, function)].append((how, line))
    for (file, function), found in sorted(grouped.items()):
        print(f"MISSED in {file}, {function}: {len(found)}")
        for how, line in found:
            print(f"    ({how}) {line}")
    for line in names("timeout"):
        print(f"TIMEOUT: {line}")
    return 2 if killed else 1 if missed else 0


if __name__ == "__main__":
    sys.exit(main())
