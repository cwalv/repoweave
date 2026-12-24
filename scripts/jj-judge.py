#!/usr/bin/env python3
"""Judges the log of a suite run against the failures already known.

A failure that tests/jj-known-failures.tsv does not list for the run's engine and
system is new and stops a landing, and so does a listed one that passed. Which is
which is decided here, never by a person comparing by hand.

usage: jj-judge.py --engine jj|git --system linux|macos [--write-left-out] <log>...

The log is one `cargo nextest run --status-level all` wrote; scripts/jj-suite.sh
judges its own runs with this, and a saved log can be judged again with no build. A
log of several runs is judged run by run.

Exits 0 where nothing below was found, 1 with each named, 2 where a list does not read,
3 where the one thing found is that the arguments name no test:
  a failure not listed for this engine and system;
  a test listed as failing always that passed (one that did not run is neither);
  a listed name the binaries that ran no longer have;
  a run that built nothing, ran nothing, was cut short, or whose log does not name
  every test its summary counts.

The list, one test a line: `<binary> <test>`, the engine (jj, git, both), the system
(linux, macos, both), when it fails (always, sometimes) and the cause, with tabs
between; `lib` is the binary of a unit test. `sometimes` is only for a test whose issue,
which the cause then begins with, holds one failure of it that was read and explained.

Some tests hold or kill rwv at a step only the git engine has, or count the git it
starts. On jj rwv never comes there and ends as if nothing were asked of it, so their
failure says nothing about jj. The run shows which they are: the first thing that went
wrong is a pause point or a kill whose name src/ holds in src/git.rs and src/git/ alone,
or a count that found no git at all. They are left out, printed by name, and must be the
ones tests/jj-left-out.tsv keeps, or a new fault that ends the same way would go unseen:
one more or one fewer among the tests that ran is red. --write-left-out first writes the
names this log shows into that file, and leaves those of tests that did not run.
"""
import argparse
import pathlib
import re
import sys

ENGINES, SYSTEMS, WHENS = ("jj", "git"), ("linux", "macos"), ("always", "sometimes")
PASSED = ("PASS", "LEAK")
STILL_RUNNING = ("SLOW", "START", "TERMINATING")
STATUS = re.compile(
    r"^\s+([A-Z][A-Z0-9-]*)(?: \d+/\d+)? \[[^\]]*\](?: \([^)]*\))? repoweave(?:::(\S+))? (\S+)$",
    re.M,
)
SUMMARY = re.compile(
    r"^\s+Summary\s+(?:\[[^\]]*\]\s+)?(\d+)(?:/(\d+))? tests? run:.*?(?:, (\d+) skipped)?\s*$", re.M
)
NOTHING_RAN = "NOTHING RAN: the arguments name no test"
START = re.compile(r"^\s+Starting \d+ tests? across ", re.M)
REPO = pathlib.Path(__file__).resolve().parent.parent


def spread(word, all_of_them):
    return all_of_them if word == "both" else (word,)


def rows(path, columns, wrong):
    for number, line in enumerate(path.read_text().splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        cells = line.split("\t")
        bad = None
        if len(cells) != columns or not all(cell.strip() for cell in cells):
            bad = f"has {len(cells)} columns, not {columns} with something in each"
        elif len(cells[0].split(" ")) != 2:
            bad = "does not begin with `<binary> <test>`"
        elif cells[1] not in (*ENGINES, "both"):
            bad = f"names no engine: {cells[1]}"
        elif cells[2] not in (*SYSTEMS, "both"):
            bad = f"names no system: {cells[2]}"
        if bad:
            wrong.append(f"{path}:{number}: the line {bad}")
        else:
            yield number, cells


def read_lists(known_path, left_out_path):
    """Both lists, each by (test, engine, system); exits 2 where a line does not read."""
    wrong, known, left_out = [], {}, set()
    for number, (test, engine, system, when, cause) in rows(known_path, 5, wrong):
        if when not in WHENS:
            wrong.append(f"{known_path}:{number}: the line does not say when: {when}")
        if when == "sometimes" and not re.match(r"rwv-\w+(\.\d+)*: ", cause):
            wrong.append(f"{known_path}:{number}: `sometimes` needs the issue that explains one failure")
        for key in ((test, e, s) for e in spread(engine, ENGINES) for s in spread(system, SYSTEMS)):
            if key in known:
                wrong.append(f"{known_path}:{number}: {' '.join(key)} is listed twice")
            known[key] = when
    for number, (test, engine, system) in rows(left_out_path, 3, wrong):
        for key in ((test, e, s) for e in spread(engine, ENGINES) for s in spread(system, SYSTEMS)):
            if key in known:
                wrong.append(f"{left_out_path}:{number}: {' '.join(key)} is a known failure too")
            if key in left_out:
                wrong.append(f"{left_out_path}:{number}: {' '.join(key)} is kept twice")
            left_out.add(key)
    if wrong:
        print("\n".join(wrong))
        sys.exit(2)
    return known, left_out


def kept_after(run, known, left_out, options):
    """`left_out` with what `run` says of its own engine and system in place of what stood."""
    here = lambda tests: {(test, options.engine, options.system) for test in tests}
    said_by_run = run.status.keys() | {test for test, _, _ in left_out if run.lacks(test)}
    return left_out - here(said_by_run) | here(run.unsaid) - known.keys()


def write_left_out(path, left_out):
    head = [line for line in path.read_text().splitlines() if line.startswith("#")]
    lines = []
    for test, engine in sorted({key[:2] for key in left_out}):
        systems = [s for s in SYSTEMS if (test, engine, s) in left_out]
        lines.append("\t".join((test, engine, "both" if len(systems) == len(SYSTEMS) else systems[0])))
    path.write_text("\n".join(head + lines) + "\n")


class SaysNothingAboutJj:
    def __init__(self, src):
        self.in_git = self.elsewhere = ""
        for file in src.rglob("*.rs"):
            if file == src / "git.rs" or src / "git" in file.parents:
                self.in_git += file.read_text()
            else:
                self.elsewhere += file.read_text()

    def only_in_git(self, name):
        return f'"{name}' in self.in_git and f'"{name}' not in self.elsewhere

    def __call__(self, said):
        first = re.search(r"^\s*(?:UNMET after|unmet at) `.*(?:\n.*)?", said, re.M)
        first = first[0] if first else said
        point = re.search(r"exited before pausing at (\S+?)(?:-\d+)? \(", first)
        if point:
            return self.only_in_git(point[1])
        if re.search(r"\(VCS killed at \S+\)`: .*got Some\(0\)", first):
            return self.only_in_git("RWV_TEST_KILL_VCS")
        return "no git was started, so there is none to count" in first


class Run:
    def __init__(self, text, engine, says_nothing):
        self.trouble, self.status, self.skipped, self.unsaid = [], {}, set(), set()
        end = SUMMARY.search(text)
        if not end:
            self.trouble.append("NO SUMMARY: the build or the run failed")
            self.summary = "\n".join(text.rstrip().split("\n")[-30:])
            return
        self.summary = end[0].strip()
        lines = [m for m in STATUS.finditer(text) if m[1] not in STILL_RUNNING]
        for m, after in zip(lines, [m.start() for m in lines[1:]] + [len(text)]):
            test = f"{m[2] or 'lib'} {m[3]}"
            if m[1] == "SKIP":
                self.skipped.add(test)
                continue
            self.status[test] = m[1]
            if engine == "jj" and m[1] == "FAIL" and says_nothing(text[m.end():after]):
                self.unsaid.add(test)
        ran, meant, skipped = int(end[1]), int(end[2] or end[1]), int(end[3] or 0)
        if ran < meant:
            self.trouble.append(f"CUT SHORT: {ran} of {meant} tests ran")
        elif ran == 0:
            self.trouble.append(NOTHING_RAN)
        if (len(self.status), len(self.skipped)) != (ran, skipped):
            self.trouble.append(
                f"NOT ALL NAMED: the log names {len(self.status)} of the {ran} tests that ran"
                f" and {len(self.skipped)} of the {skipped} skipped"
            )

    def failed(self, test):
        return test in self.status and self.status[test] not in PASSED

    def lacks(self, test):
        names = self.status.keys() | self.skipped
        return test not in names and test.split(" ")[0] in {name.split(" ")[0] for name in names}


def runs_of(path, engine, says_nothing):
    text = re.sub(r"\x1b\[[0-9;]*m", "", path.read_text(errors="replace"))
    starts = [0] + [m.start() for m in START.finditer(text)][1:]
    runs = [Run(text[a:b], engine, says_nothing) for a, b in zip(starts, starts[1:] + [len(text)])]
    if re.search(r"^NO SUMMARY: ", text, re.M) and not any(run.trouble for run in runs):
        runs[-1].trouble.append("NO SUMMARY: the log says so of a run it does not hold")
    return runs


def head(what, names):
    print(f"{what}: {len(names)}", *sorted(names), sep="\n  ")
    return bool(names)


def judge(run, log, known, left_out, options):
    here = lambda keys: {t for t, e, s in keys if (e, s) == (options.engine, options.system)}
    when = {t: known[t, options.engine, options.system] for t in here(known)}
    kept = here(left_out)
    print(run.summary)
    print(f"log: {log}")
    for trouble in run.trouble:
        print(trouble)
    head("known to fail now and then, and failed",
         [t for t, w in when.items() if w == "sometimes" and run.failed(t) and t not in run.unsaid])
    red = [
        bool(run.trouble),
        head("known failures that pass now",
             [t for t, w in when.items() if w == "always" and t in run.status and not run.failed(t)]),
    ]
    head("a step only the git engine has, or a count of git; nothing said about jj", run.unsaid)
    red.append(head("listed though they say nothing about jj", run.unsaid & when.keys()))
    apart = [
        head(f"left out, and not in {options.left_out.name}", run.unsaid - kept),
        head(f"in {options.left_out.name}, and not left out", {t for t in kept if t in run.status} - run.unsaid),
    ]
    if any(apart):
        print("  Read why each is there or gone. Then write the names anew: jj-suite.sh --write-left-out"
              " with the same arguments, or jj-judge.py --write-left-out with this log.")
    if not run.trouble:
        red.append(head("listed names no binary that ran has", [t for t in when.keys() | kept if run.lacks(t)]))
    red.append(head("NEW failures", [
        f"{s}  {t}" for t, s in run.status.items() if run.failed(t) and t not in when and t not in run.unsaid
    ]))
    return any(red + apart)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--engine", choices=ENGINES, required=True)
    parser.add_argument("--system", choices=SYSTEMS, required=True)
    parser.add_argument("--write-left-out", action="store_true")
    parser.add_argument("--known", type=pathlib.Path, default=REPO / "tests/jj-known-failures.tsv")
    parser.add_argument("--left-out", type=pathlib.Path, default=REPO / "tests/jj-left-out.tsv")
    parser.add_argument("--src", type=pathlib.Path, default=REPO / "src")
    parser.add_argument("logs", type=pathlib.Path, nargs="+", metavar="log")
    options = parser.parse_args()
    known, left_out = read_lists(options.known, options.left_out)
    says_nothing = SaysNothingAboutJj(options.src)
    runs = [(log, run) for log in options.logs for run in runs_of(log, options.engine, says_nothing)]
    if options.write_left_out:
        if any(run.trouble for _, run in runs):
            print(f"{options.left_out.name} is left as it was: a log below holds no whole run")
        else:
            for _, run in runs:
                left_out = kept_after(run, known, left_out, options)
            write_left_out(options.left_out, left_out)
    red = any([judge(run, log, known, left_out, options) for log, run in runs])
    sys.exit(3 if all(run.trouble == [NOTHING_RAN] for _, run in runs) else red)


if __name__ == "__main__":
    main()
