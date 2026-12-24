#!/usr/bin/env bash
# The suite on the jj engine, or on git, judged by a list and never by a person comparing by
# hand. A failure tests/jj-known-failures.tsv does not list for this engine and system is new
# and stops a landing, and so does a listed one that passed.
#
# usage: jj-suite.sh [--engine jj|git] [--threads N] [--write-left-out] <nextest args, e.g. --test sync>
#        jj-suite.sh [...] all          every part, one after the other
#
# Runs on Linux and macOS, from the gate's cleared environment (scripts/stage-env.sh) with a
# fresh HOME holding the gate's identity; what this script sets for itself passes. Logs go to
# <seat>/.seat/. scripts/jj-judge.py judges each, and judges a saved one again with no build:
# its head says what is red, what a line of the list holds, and which tests it leaves out by
# itself. --write-left-out writes the names of those into tests/jj-left-out.tsv.
set -uo pipefail
repo="$(cd "$(dirname "$0")/.." && pwd -P)"
engine=jj threads= judge=()
while [ $# -gt 0 ]; do
  case "$1" in
    --engine) engine=$2; shift 2 ;;
    --threads) threads=$2; shift 2 ;;
    --write-left-out) judge+=(--write-left-out); shift ;;
    *) break ;;
  esac
done
[ $# -gt 0 ] || { sed -n '2,14p' "$0"; exit 2; }
case "$(uname -s)" in
  Darwin) system=macos ;;
  Linux) system=linux ;;
  *) echo "jj-suite.sh: runs on Linux and macOS, not on $(uname -s)" >&2; exit 2 ;;
esac
judge+=(--engine "$engine" --system "$system")
python3 -I "$repo/scripts/jj-judge-test.py" || exit 1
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
. "$repo/scripts/stage-env.sh"
stage_env "$tmp"
cd "$repo" || exit 1
run() {
  local log; log=$out/suite-$engine-$(date +%H%M%S).log
  nice -n 10 "${stage_cleared[@]}" cargo nextest run --config-file .config/nextest.toml --release --features "$features" \
    --no-fail-fast --status-level all --final-status-level fail ${threads:+--test-threads "$threads"} "$@" > "$log" 2>&1
  python3 -I "$repo/scripts/jj-judge.py" "${judge[@]}" "$log"
}
if [ "$1" = all ]; then
  run --test sync --test doctor --test vcs --test scenario; a=$?
  run --test docs --test integrations --test process --test weave --test kill_matrix; b=$?
  run --lib --test source; c=$?
  exit $((a | b | c))
fi
run "$@"
