#!/usr/bin/env python3
"""Judges the log of a suite run against the failures already known.

A failure that tests/known-failures.tsv does not list for the run's engine and
system is new and stops a landing, and so does a listed one that passed. Which is
which is decided here, never by a person comparing by hand.

usage: jj-judge.py --engine jj|git --system linux|macos <log>...

The log is one `cargo nextest run --status-level all` wrote; scripts/jj-suite.sh
judges its own runs with this, and a saved log can be judged again with no build. A
log of several runs is judged run by run.

Exits 0 where nothing below was found, 1 with each named, 2 where the list does not read,
3 where the one thing found is that the arguments name no test:
  a failure not listed for this engine and system;
  a test listed as failing always that passed (one that did not run is neither);
  a listed name the binaries that ran no longer have;
  a test on the jj engine that waits for a step of the git engine, or counts its git;
  a run that built nothing, ran nothing, was cut short, or whose log does not name
  every test its summary counts.

The list, one test a line: `<binary> <test>`, the engine (jj, git, both), the system
(linux, macos, both), when it fails (always, sometimes) and the cause, with tabs
between; `lib` is the binary of a unit test. `sometimes` is only for a test whose issue,
which the cause then begins with, holds one failure of it that was read and explained.
Lines that begin with `stops` or `content` are the scenario harness's own and passed over.

A test that holds or kills rwv at a step only the git engine has, or counts the git it
starts, says nothing about jj when it fails there: rwv never comes to that step and ends
as if nothing were asked of it. The run shows which they are: the first thing that went
wrong is a pause point or a kill whose name src/ holds in src/git.rs and src/git/ alone,
or a count that found no git at all. Each is red under a head of its own: it belongs in
the git build alone, by a cfg mark and a line in tests/one-engine-tests.tsv.
"""
import argparse
import pathlib
import re
import sys

OF_THE_HARNESS = ("stops", "content")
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


def rows(path, wrong):
    for number, line in enumerate(path.read_text().splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        cells = line.split("\t")
        if cells[0].split(" ")[0] in OF_THE_HARNESS:
            continue
        bad = None
        if len(cells) != 5 or not all(cell.strip() for cell in cells):
            bad = f"has {len(cells)} columns, not 5 with something in each"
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


def read_list(path):
    """The list, by (test, engine, system); exits 2 where a line does not read."""
    wrong, known = [], {}
    for number, (test, engine, system, when, cause) in rows(path, wrong):
        if when not in WHENS:
            wrong.append(f"{path}:{number}: the line does not say when: {when}")
        if when == "sometimes" and not re.match(r"rwv-\w+(\.\d+)*: ", cause):
            wrong.append(f"{path}:{number}: `sometimes` needs the issue that explains one failure")
        for key in ((test, e, s) for e in spread(engine, ENGINES) for s in spread(system, SYSTEMS)):
            if key in known:
                wrong.append(f"{path}:{number}: {' '.join(key)} is listed twice")
            known[key] = when
    if wrong:
        print("\n".join(wrong))
        sys.exit(2)
    return known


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


def judge(run, log, known, options):
    when = {t: w for (t, e, s), w in known.items() if (e, s) == (options.engine, options.system)}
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
        head("waits for a step only the git engine has, or counts its git; nothing said about jj", run.unsaid),
    ]
    if run.unsaid:
        print("  Read why. Then leave it out of the jj build by a cfg mark, and give it a place in"
              " tests/one-engine-tests.tsv, whose head says how.")
    if not run.trouble:
        red.append(head("listed names no binary that ran has", [t for t in when if run.lacks(t)]))
    red.append(head("NEW failures", [
        f"{s}  {t}" for t, s in run.status.items() if run.failed(t) and t not in when and t not in run.unsaid
    ]))
    return any(red)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--engine", choices=ENGINES, required=True)
    parser.add_argument("--system", choices=SYSTEMS, required=True)
    parser.add_argument("--known", type=pathlib.Path, default=REPO / "tests/known-failures.tsv")
    parser.add_argument("--src", type=pathlib.Path, default=REPO / "src")
    parser.add_argument("logs", type=pathlib.Path, nargs="+", metavar="log")
    options = parser.parse_args()
    known = read_list(options.known)
    says_nothing = SaysNothingAboutJj(options.src)
    runs = [(log, run) for log in options.logs for run in runs_of(log, options.engine, says_nothing)]
    red = any([judge(run, log, known, options) for log, run in runs])
    sys.exit(3 if all(run.trouble == [NOTHING_RAN] for _, run in runs) else red)


if __name__ == "__main__":
    main()
