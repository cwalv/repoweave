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
[ $# -gt 0 ] || { sed -n '2,14p' "$0"; exit 2; }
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
  python3 -I - "$log" "$known" <<'P'
import re, sys
text = re.sub(r'\x1b\[[0-9;]*m', '', open(sys.argv[1], errors='replace').read())
known = {l.split('\t')[0] for l in open(sys.argv[2]) if l.strip() and not l.startswith('#')}
end = re.search(r'^\s+Summary .*$', text, re.M)
if not end:
    print('\n'.join(text.split('\n')[-30:])); print(f'NO SUMMARY: the build or the run failed; {sys.argv[1]}'); sys.exit(1)
got = {}
for m in re.finditer(r'^\s+([A-Z][A-Z0-9-]*)(?: \d+/\d+)? \[[^\]]*\](?: \([^)]*\))? repoweave(?:::(\S+))? (\S+)$', text, re.M):
    if m[1] not in ('SLOW', 'SKIP'): got[f'{m[2] or "lib"} {m[3]}'] = m[1]
new = sorted(f'{s}  {t}' for t, s in got.items() if s not in ('PASS', 'LEAK') and t not in known)
fixed = sorted(t for t in known if got.get(t) in ('PASS', 'LEAK'))
print(end[0].strip()); print(f'log: {sys.argv[1]}')
print(f'known failures that pass now: {len(fixed)}', *fixed, sep='\n  ')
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
