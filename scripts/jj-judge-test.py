#!/usr/bin/env python3
"""The tests of scripts/jj-judge.py, over small made-up logs, lists and sources. They need no
build and take a few seconds; scripts/jj-suite.sh runs them before each suite."""
import pathlib
import re
import subprocess
import sys
import tempfile
import unittest

JUDGE = pathlib.Path(__file__).resolve().parent / "jj-judge.py"
KNOWN = """\
# a comment
weave a_test::always\tjj\tboth\talways\trwv-1.2: a cause

weave a_test::linux_only\tboth\tlinux\talways\ta cause
weave a_test::git_only\tgit\tboth\talways\ta cause
weave a_test::sometimes\tjj\tboth\tsometimes\trwv-1.3: two at once
lib unit::tests::known\tjj\tboth\talways\ta cause
"""
LEFT_OUT = "# the head\nweave a_test::waits\tjj\tboth\n"
ALL = {
    "weave a_test::always": "FAIL",
    "weave a_test::linux_only": "FAIL",
    "weave a_test::git_only": "PASS",
    "weave a_test::sometimes": "PASS",
    "weave a_test::waits": "WAITS",
    "weave a_test::good": "PASS",
}
SAID = {
    "WAITS": "    unmet at `rwv sync`:\n    exited before pausing at git-step-1 (exit status: 0)\n",
    "WAITS FOR OURS": "    unmet at `rwv sync`:\n    exited before pausing at our-step (exit status: 0)\n",
    "WAITS FOR BOTH'S": "    unmet at `rwv sync`:\n    exited before pausing at both-step (exit status: 0)\n",
    "COUNTS": "    no git was started, so there is none to count\n",
}


def log(tests, ran=None, meant=None, skipped=None):
    """What nextest writes of `tests`, each with its status or one of SAID."""
    lines, again = ["   Compiling repoweave v0.0.0", "    Starting 9 tests across 2 binaries"], []
    for number, (test, status) in enumerate(tests.items(), 1):
        binary, name = test.split(" ")
        where = "repoweave" if binary == "lib" else f"repoweave::{binary}"
        if status == "SKIP":
            lines.append(f"        SKIP [         ] (─────────) {where} {name}")
            continue
        word = "FAIL" if status in SAID else status
        line = f"        \x1b[31m{word}\x1b[0m [   0.101s] ({number:>4}/{len(tests)}) {where} {name}"
        lines += [f"        SLOW [> 60.000s] (─────────) {where} {name}", line]
        if word != "PASS":
            lines += ["  stderr ───", SAID.get(status, "    it is wrong\n")]
            again.append(line)
    count = sum(status != "SKIP" for status in tests.values())
    ran = count if ran is None else ran
    of = f"/{meant}" if meant else ""
    skipped = len(tests) - count if skipped is None else skipped
    lines += ["────────────", f"     Summary [   1.000s] {ran}{of} tests run: 1 passed (1 slow), 1 failed, {skipped} skipped"]
    return "\n".join(lines + again + ["error: test run failed", ""])


class Judge(unittest.TestCase):
    def setUp(self):
        held = tempfile.TemporaryDirectory()
        self.addCleanup(held.cleanup)
        self.dir = pathlib.Path(held.name)
        (self.dir / "src/git").mkdir(parents=True)
        (self.dir / "src/git/steps.rs").write_text('const A: [&str; 2] = ["git-step", "both-step"];\n')
        (self.dir / "src/land.rs").write_text('const B: [&str; 2] = ["our-step", "both-step"];\n')
        self.known, self.left_out = self.dir / "known.tsv", self.dir / "left-out.tsv"
        self.known.write_text(KNOWN)
        self.left_out.write_text(LEFT_OUT)

    def judge(self, text, *more, engine="jj", system="linux"):
        (self.dir / "log").write_text(text)
        out = subprocess.run(
            [sys.executable, "-I", JUDGE, "--engine", engine, "--system", system, "--known", self.known,
             "--left-out", self.left_out, "--src", self.dir / "src", *more, self.dir / "log"],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        )
        self.said = out.stdout
        self.assertNotIn("Traceback", self.said)
        return out.returncode

    def under(self, head):
        """The names below the line that begins with `head`, held against its count."""
        found = re.search(rf"^{re.escape(head)}: (\d+)\n((?:  .*\n)*)", self.said, re.M)
        self.assertTrue(found, f"no `{head}` in:\n{self.said}")
        names = [line.strip() for line in found[2].splitlines()][: int(found[1])]
        self.assertEqual(len(names), int(found[1]), self.said)
        return names

    def assert_red(self, text, head, names, **where):
        self.assertEqual(self.judge(text, **where), 1, self.said)
        self.assertEqual(self.under(head), names)

    def test_a_run_that_is_as_listed_is_green(self):
        self.assertEqual(self.judge(log(ALL)), 0, self.said)
        self.assertEqual(
            self.under("a step only the git engine has, or a count of git; nothing said about jj"),
            ["weave a_test::waits"],
        )

    def test_an_unlisted_failure_is_new(self):
        for status in ("FAIL", "TIMEOUT", "SIGABRT"):
            self.assert_red(log({**ALL, "weave a_test::good": status}), "NEW failures", [f"{status}  weave a_test::good"])
        self.assert_red(log({**ALL, "lib unit::tests::bad": "FAIL", "lib unit::tests::known": "FAIL"}),
                        "NEW failures", ["FAIL  lib unit::tests::bad"])

    def test_a_listed_test_that_passes_is_red(self):
        for status in ("PASS", "LEAK"):
            self.assert_red(log({**ALL, "weave a_test::always": status}),
                            "known failures that pass now", ["weave a_test::always"])

    def test_a_listed_test_that_did_not_run_is_neither(self):
        self.assertEqual(self.judge(log({**ALL, "weave a_test::always": "SKIP", "weave a_test::waits": "SKIP"})), 0, self.said)

    def test_now_and_then_is_green_either_way(self):
        self.assertEqual(self.judge(log({**ALL, "weave a_test::sometimes": "FAIL"})), 0, self.said)
        self.assertEqual(self.under("known to fail now and then, and failed"), ["weave a_test::sometimes"])

    def test_a_line_of_another_system_says_nothing_here(self):
        self.assert_red(log(ALL), "NEW failures", ["FAIL  weave a_test::linux_only"], system="macos")
        self.assertEqual(self.judge(log({**ALL, "weave a_test::linux_only": "PASS"}), system="macos"), 0, self.said)

    def test_a_line_of_another_engine_says_nothing_here(self):
        on_git = {**ALL, "weave a_test::always": "PASS", "weave a_test::git_only": "FAIL", "weave a_test::waits": "PASS"}
        self.assertEqual(self.judge(log(on_git), engine="git"), 0, self.said)
        self.assert_red(log({**on_git, "weave a_test::always": "FAIL"}), "NEW failures",
                        ["FAIL  weave a_test::always"], engine="git")
        self.assert_red(log({**on_git, "weave a_test::waits": "WAITS"}), "NEW failures",
                        ["FAIL  weave a_test::waits"], engine="git")

    def test_a_listed_name_that_is_gone_is_red(self):
        for gone in ("weave a_test::always", "weave a_test::sometimes", "weave a_test::waits"):
            tests = {test: status for test, status in ALL.items() if test != gone}
            self.assert_red(log(tests), "listed names no binary that ran has", [gone])

    def test_a_run_that_shows_less_than_it_should_is_red(self):
        for text, said in (
            ("error: could not compile `repoweave`\n", "NO SUMMARY"),
            (log(ALL, meant=9), "CUT SHORT: 6 of 9"),
            (log(ALL, ran=7), "NOT ALL NAMED: the log names 6 of the 7"),
            (log(ALL, skipped=4), "NOT ALL NAMED"),
            (log(ALL) + "\nNO SUMMARY: the build or the run failed\n", "NO SUMMARY"),
        ):
            self.assertEqual(self.judge(text), 1, self.said)
            self.assertIn(said, self.said)

    def test_arguments_that_name_no_test_are_told_from_a_failure(self):
        nothing = log({"weave a_test::good": "SKIP"})
        self.assertEqual(self.judge(nothing), 3, self.said)
        self.assertIn("NOTHING RAN", self.said)
        self.assertEqual(self.judge(nothing + log(ALL)), 1, self.said)

    def test_one_more_left_out_is_red(self):
        for status in ("WAITS", "COUNTS"):
            self.assert_red(log({**ALL, "weave a_test::good": status}),
                            "left out, and not in left-out.tsv", ["weave a_test::good"])
            self.assertIn("--write-left-out", self.said)
            self.assertEqual(self.under("NEW failures"), [])

    def test_one_fewer_left_out_is_red(self):
        for status in ("PASS", "FAIL"):
            self.assert_red(log({**ALL, "weave a_test::waits": status}),
                            "in left-out.tsv, and not left out", ["weave a_test::waits"])

    def test_a_listed_test_that_is_left_out_is_red(self):
        self.assert_red(log({**ALL, "weave a_test::always": "WAITS"}),
                        "listed though they say nothing about jj", ["weave a_test::always"])

    def test_a_step_rwv_itself_has_is_a_failure_like_any(self):
        for status in ("WAITS FOR OURS", "WAITS FOR BOTH'S"):
            self.assert_red(log({**ALL, "weave a_test::good": status}), "NEW failures", ["FAIL  weave a_test::good"])

    def test_the_names_left_out_are_written_for_what_ran_here(self):
        self.left_out.write_text(LEFT_OUT + "weave a_test::gone\tjj\tboth\nsync b_test::not_run\tjj\tlinux\n")
        now = log({**ALL, "weave a_test::waits": "PASS", "weave a_test::good": "COUNTS"})
        self.assertEqual(self.judge(now, "--write-left-out"), 0, self.said)
        self.assertEqual(
            self.left_out.read_text(),
            "# the head\nsync b_test::not_run\tjj\tlinux\nweave a_test::gone\tjj\tmacos\n"
            "weave a_test::good\tjj\tlinux\nweave a_test::waits\tjj\tmacos\n",
        )
        self.assertEqual(self.judge(now), 0, self.said)

    def test_a_run_cut_short_writes_no_names(self):
        self.assertEqual(self.judge(log({**ALL, "weave a_test::good": "WAITS"}, meant=9), "--write-left-out"), 1)
        self.assertEqual(self.left_out.read_text(), LEFT_OUT)

    def test_each_run_of_a_log_is_judged(self):
        bad = log({**ALL, "weave a_test::good": "FAIL"})
        for text in (bad + log(ALL), log(ALL) + bad):
            self.assertEqual(self.judge(text), 1, self.said)
            self.assertEqual(self.said.count("NEW failures: 1"), 1, self.said)
            self.assertEqual(self.said.count("NEW failures: 0"), 1, self.said)

    def test_a_list_that_does_not_read_is_refused_by_line(self):
        for line, said in (
            ("weave b_test::b\ta cause", "has 2 columns, not 5"),
            ("weave b_test::b\tjj\tboth\talways\t", "has 5 columns, not 5 with something in each"),
            ("b_test::b\tjj\tboth\talways\ta cause", "does not begin with"),
            ("weave b_test::b\tsvn\tboth\talways\ta cause", "names no engine: svn"),
            ("weave b_test::b\tjj\twindows\talways\ta cause", "names no system: windows"),
            ("weave b_test::b\tjj\tboth\toften\ta cause", "does not say when: often"),
            ("weave b_test::b\tjj\tboth\tsometimes\tit comes and goes", "needs the issue"),
            ("weave a_test::always\tboth\tlinux\talways\ta cause", "weave a_test::always jj linux is listed twice"),
            ("weave a_test::waits\tjj\tlinux\talways\ta cause", "weave a_test::waits jj linux is a known failure too"),
        ):
            self.known.write_text(KNOWN + line + "\n")
            self.assertEqual(self.judge(log(ALL)), 2, self.said)
            self.assertIn(said, self.said)


if __name__ == "__main__":
    unittest.main()
