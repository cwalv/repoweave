#!/usr/bin/env python3
"""Release-review record: item list, append, and the tag check.

  release-review.py items FROM_TAG
  release-review.py record --version X.Y.Z --from-tag TAG --items N
      --coverage N --repair-test N --claim N --register N --allowlist N
      --open-regression N --filed N [--date YYYY-MM-DD] [--file PATH]
  release-review.py check --floor X.Y.Z TAG < release-reviews.jsonl

One line per release in release-reviews.jsonl, no prose. `check` exits 1 with
a message unless the stream holds exactly one valid line for the tag's version
with zero open regression-class findings; versions below the floor pass.
"""
import argparse
import datetime
import json
import re
import subprocess
import sys

RECORD_FILE = "release-reviews.jsonl"
CLASSES = ("coverage", "repair_test", "claim", "register", "allowlist")
SEMVER = re.compile(r"^(\d+)\.(\d+)\.(\d+)(?:-[0-9A-Za-z.-]+)?$")
STEP = "the release review (scripts/release-review.py items <last-tag>, then record)"


def triple(version):
    m = SEMVER.match(version)
    return tuple(int(g) for g in m.groups()) if m else None


def count(value):
    return isinstance(value, int) and not isinstance(value, bool) and value >= 0


def malformed(line):
    if not isinstance(line, dict):
        return "not an object"
    keys = {"version", "range", "date", "items", "findings", "open_regression", "filed"}
    if set(line) != keys:
        return f"keys are {sorted(line)}, want {sorted(keys)}"
    if not (isinstance(line["version"], str) and triple(line["version"])):
        return "version is not X.Y.Z"
    rng = line["range"]
    if not (
        isinstance(rng, dict)
        and set(rng) == {"from_tag", "to_version"}
        and all(isinstance(v, str) and v for v in rng.values())
    ):
        return "range is not {from_tag, to_version}"
    try:
        datetime.date.fromisoformat(line["date"])
    except (TypeError, ValueError):
        return "date is not YYYY-MM-DD"
    findings = line["findings"]
    if not (
        isinstance(findings, dict)
        and set(findings) == set(CLASSES)
        and all(count(v) for v in findings.values())
    ):
        return f"findings is not a count per class {list(CLASSES)}"
    if not (count(line["items"]) and count(line["open_regression"]) and count(line["filed"])):
        return "items, open_regression and filed must be non-negative integers"
    return None


def check(floor, tag, text):
    version = tag[1:] if tag.startswith("v") else tag
    want, floor_triple = triple(version), triple(floor)
    if floor_triple is None:
        return f"floor {floor!r} is not X.Y.Z"
    if want is None:
        return f"tag {tag} is not vX.Y.Z"
    if want < floor_triple:
        return None
    lines = []
    for n, raw in enumerate(text.splitlines(), 1):
        if not raw.strip():
            continue
        try:
            line = json.loads(raw)
        except ValueError:
            return f"{RECORD_FILE} line {n} is not JSON"
        problem = malformed(line)
        if problem:
            return f"{RECORD_FILE} line {n}: {problem}"
        if line["version"] == version:
            lines.append(line)
    if not lines:
        return (
            f"{RECORD_FILE} has no line for {version}. Releases from {floor} on "
            f"record {STEP} before the tag."
        )
    if len(lines) > 1:
        return f"{RECORD_FILE} has {len(lines)} lines for {version}; keep one"
    if lines[0]["open_regression"] != 0:
        return (
            f"{RECORD_FILE} records {lines[0]['open_regression']} open regression-class "
            f"finding(s) for {version}. Fix them and re-run {STEP}."
        )
    return None


def git(*args):
    return subprocess.run(["git", *args], check=True, text=True, capture_output=True).stdout


def items(from_tag):
    print(f"# commits since {from_tag}")
    print(git("log", "--stat", f"{from_tag}..HEAD"))
    for title, paths in (
        ("clap surface", ["src/cli.rs"]),
        ("check violations", ["src/check.rs"]),
        ("user-facing strings", ["src/"]),
        ("docs", ["docs/"]),
        ("coverage allowlist", ["docs/cli-coverage-allowlist.txt"]),
    ):
        print(f"# {title}")
        print(git("diff", f"{from_tag}..HEAD", "--", *paths))


def record(args):
    line = {
        "version": args.version,
        "range": {"from_tag": args.from_tag, "to_version": args.version},
        "date": args.date or datetime.date.today().isoformat(),
        "items": args.items,
        "findings": {c: getattr(args, c) for c in CLASSES},
        "open_regression": args.open_regression,
        "filed": args.filed,
    }
    problem = malformed(line)
    if problem:
        sys.exit(f"release-review: {problem}")
    with open(args.file, "a", encoding="utf-8") as f:
        f.write(json.dumps(line) + "\n")


def main():
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = p.add_subparsers(dest="cmd", required=True)
    sub.add_parser("items").add_argument("from_tag")
    c = sub.add_parser("check")
    c.add_argument("--floor", required=True)
    c.add_argument("tag")
    r = sub.add_parser("record")
    r.add_argument("--version", required=True)
    r.add_argument("--from-tag", required=True)
    r.add_argument("--date")
    r.add_argument("--file", default=RECORD_FILE)
    for name in ("items", *CLASSES, "open_regression", "filed"):
        r.add_argument("--" + name.replace("_", "-"), type=int, required=True)
    args = p.parse_args()
    if args.cmd == "items":
        items(args.from_tag)
    elif args.cmd == "record":
        record(args)
    else:
        problem = check(args.floor, args.tag, sys.stdin.read())
        if problem:
            print(f"release-review: {problem}", file=sys.stderr)
            sys.exit(1)


if __name__ == "__main__":
    main()
