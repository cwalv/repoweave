#!/usr/bin/env bash
# The suite on the jj engine (or, as its baseline, on git), judged against the
# failures already known: tests/jj-known-failures.tsv, one `<binary> <test><TAB><cause>`
# a line, `lib` being the binary of a unit test. Runs on Linux and macOS.
#
# usage: jj-suite.sh [--engine jj|git] [--threads N] <nextest args, e.g. --test sync>
#        jj-suite.sh [...] all          every part, one after the other
#
# The run starts from the gate's cleared environment (scripts/stage-env.sh), with a
# fresh HOME holding the gate's identity; what this script sets for itself passes.
#
# Exits 0 when no test failed that the list lacks. Prints those, and the listed ones
# that ran and passed. Logs go to <seat>/.seat/. The git engine's list is empty.
#
# Some tests hold or kill rwv at a step only the git engine has, or count the git it
# starts. On jj rwv never comes there and ends as if nothing were asked of it, so their
# failure says nothing about jj. The run shows which they are, so the list does not: the
# first thing that went wrong is a pause point or a kill whose name src/ holds in
# src/git.rs and src/git/ alone, or a count that found no git at all. They are printed
# by name under a head of their own. A name src/git no longer has, or that another file
# has too, leaves the failure NEW.
set -uo pipefail
repo="$(cd "$(dirname "$0")/.." && pwd -P)"
engine=jj threads=
while [ $# -gt 0 ]; do
  case "$1" in
    --engine) engine=$2; shift 2 ;;
    --threads) threads=$2; shift 2 ;;
    *) break ;;
  esac
done
[ $# -gt 0 ] || { sed -n '2,22p' "$0"; exit 2; }
seat="$(cd "$repo/../../.." && pwd -P)"; out=$seat/.seat; mkdir -p "$out"
[ -d /opt/homebrew/opt/rustup/bin ] && PATH=/opt/homebrew/opt/rustup/bin:$PATH
export RUSTUP_TOOLCHAIN=stable CARGO_TARGET_DIR=$out/target-$engine # jj-lib needs a newer rustc than the pin
nextest="$("$repo/scripts/nextest-pinned.sh")" || exit 1
[ -n "$nextest" ] && PATH=$nextest:$PATH
# macOS's /usr/bin/git is a launcher that finds the real git each time: 34 ms a start
# against 8, which made end-to-end tests take over a minute each. Put the real one first,
# in a prefix of its own, since beside it stand python3 and others nobody asked for.
if [ "$(uname -s)" = Darwin ] && [ "$(command -v git)" = /usr/bin/git ]; then
  real="$(xcrun -f git)" && prefix="$(dirname "$(dirname "$real")")" && mkdir -p "$out/git/bin" &&
    ln -sfn "$real" "$out/git/bin/git" && ln -sfn "$prefix/libexec" "$out/git/libexec" &&
    ln -sfn "$prefix/share" "$out/git/share" && PATH=$out/git/bin:$PATH
fi
# By its real path, outside every weave: a fixture under a seat would resolve to the seat.
tmp="$(cd "${TMPDIR:-/tmp}" && pwd -P)/rwv-suite-$(basename "$seat")-$engine"; mkdir -p "$tmp"; export TMPDIR=$tmp
features=test-pause; [ "$engine" = jj ] && features=jj-engine,test-pause
known=$repo/tests/jj-known-failures.tsv; [ "$engine" = jj ] || known=/dev/null
. "$repo/scripts/stage-env.sh"
stage_env "$tmp"
cd "$repo" || exit 1
run() {
  local log; log=$out/suite-$engine-$(date +%H%M%S).log
  nice -n 10 "${stage_cleared[@]}" cargo nextest run --config-file .config/nextest.toml --release --features "$features" \
    --no-fail-fast --status-level all --final-status-level fail ${threads:+--test-threads "$threads"} "$@" > "$log" 2>&1
  python3 -I - "$log" "$known" "$repo/src" "$engine" <<'P'
import pathlib, re, sys
text = re.sub(r'\x1b\[[0-9;]*m', '', open(sys.argv[1], errors='replace').read())
known = {l.split('\t')[0] for l in open(sys.argv[2]) if l.strip() and not l.startswith('#')}
end = re.search(r'^\s+Summary .*$', text, re.M)
if not end:
    print('\n'.join(text.split('\n')[-30:])); print(f'NO SUMMARY: the build or the run failed; {sys.argv[1]}'); sys.exit(1)
src = pathlib.Path(sys.argv[3])
in_git, elsewhere = '', ''
for f in src.rglob('*.rs'):
    if f == src / 'git.rs' or src / 'git' in f.parents: in_git += f.read_text()
    else: elsewhere += f.read_text()
def only_in_git(name): return f'"{name}' in in_git and f'"{name}' not in elsewhere
def says_nothing(said):
    first = re.search(r'^\s*(?:UNMET after|unmet at) `.*(?:\n.*)?', said, re.M)
    first = first[0] if first else said
    if point := re.search(r'exited before pausing at (\S+?)(?:-\d+)? \(', first): return only_in_git(point[1])
    if re.search(r'\(VCS killed at \S+\)`: .*got Some\(0\)', first): return only_in_git('RWV_TEST_KILL_VCS')
    return 'no git was started, so there is none to count' in first
got, unsaid = {}, set()
line = re.compile(r'^\s+([A-Z][A-Z0-9-]*)(?: \d+/\d+)? \[[^\]]*\](?: \([^)]*\))? repoweave(?:::(\S+))? (\S+)$', re.M)
ran = [m for m in line.finditer(text) if m[1] not in ('SLOW', 'SKIP')]
for m, after in zip(ran, [m.start() for m in ran[1:]] + [len(text)]):
    test = f'{m[2] or "lib"} {m[3]}'
    got[test] = m[1]
    if sys.argv[4] == 'jj' and m[1] == 'FAIL' and says_nothing(text[m.end():after]): unsaid.add(test)
failed = {t: s for t, s in got.items() if s not in ('PASS', 'LEAK')}
new = sorted(f'{s}  {t}' for t, s in failed.items() if t not in known and t not in unsaid)
fixed = sorted(t for t in known if t in got and t not in failed)
print(end[0].strip()); print(f'log: {sys.argv[1]}')
print(f'known failures that pass now: {len(fixed)}', *fixed, sep='\n  ')
print(f'a step only the git engine has, or a count of git; nothing said about jj: {len(unsaid)}', *sorted(unsaid), sep='\n  ')
print(f'listed though they say nothing about jj: {len(unsaid & known)}', *sorted(unsaid & known), sep='\n  ')
print(f'NEW failures: {len(new)}', *new, sep='\n  ')
sys.exit(bool(new))
P
}
if [ "$1" = all ]; then
  run --test sync --test doctor --test vcs --test scenario; a=$?
  run --test docs --test integrations --test process --test weave --test kill_matrix; b=$?
  run --lib --test source; c=$?
  exit $((a | b | c))
fi
run "$@"
