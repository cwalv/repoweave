#!/usr/bin/env bash
# The suite on the jj engine, or on git, judged by a list and never by a person comparing by
# hand. A failure tests/known-failures.tsv does not list for this engine and system is new
# and stops a landing, and so does a listed one that passed.
#
# usage: jj-suite.sh [--engine jj|git] [--threads N] [--autocrlf] [--keep-going] <parts> [<nextest args>]
#
# The parts are --lib and --test <binary>, or `all`; without one, it is a single nextest run. They
# run cheapest first, and the costly two, kill_matrix and scenario, are not started once a part
# before them is red: they are named as NOT RUN, and the exit is that of a red. --keep-going runs
# every part whatever happens, for a whole picture. The part scenario also crosses the stops
# tests/stop-kinds.tsv names, one of each kind, as the gate's stop-kinds stage does on git.
# --autocrlf runs them under a system-tier core.autocrlf=true, which Git for Windows' installer
# sets, as the gate's test-ambient-autocrlf stage does on git; the same list judges it. Whatever
# the parts, a run first asks, by the tests of gate_ground_test, whether the engine and the
# config it names are the ones its tests start.
#
# Runs on Linux and macOS, from the gate's cleared environment (scripts/stage-env.sh) with a
# fresh HOME holding the gate's identity; what this script sets for itself passes. Logs go to
# <seat>/.seat/. scripts/jj-judge.py judges each, and judges a saved one again with no build:
# its head says what is red and what a line of the list holds.
set -uo pipefail
repo="$(cd "$(dirname "$0")/.." && pwd -P)"
engine=jj threads= keep_going= autocrlf=
while [ $# -gt 0 ]; do
  case "$1" in
    --engine) engine=$2; shift 2 ;;
    --threads) threads=$2; shift 2 ;;
    --autocrlf) autocrlf=1; shift ;;
    --keep-going) keep_going=1; shift ;;
    *) break ;;
  esac
done
[ $# -gt 0 ] || { sed -n '2,21p' "$0"; exit 2; }
case "$(uname -s)" in
  Darwin) system=macos ;;
  Linux) system=linux ;;
  *) echo "jj-suite.sh: runs on Linux and macOS, not on $(uname -s)" >&2; exit 2 ;;
esac
judge=(--engine "$engine" --system "$system")
python3 -I "$repo/scripts/jj-judge-test.py" || exit 1
seat="$(cd "$repo/../../.." && pwd -P)"; out=$seat/.seat; mkdir -p "$out"
[ -d /opt/homebrew/opt/rustup/bin ] && PATH=/opt/homebrew/opt/rustup/bin:$PATH
unset RUSTUP_TOOLCHAIN # rust-toolchain.toml says which rustc
export CARGO_TARGET_DIR=$out/target-$engine
nextest="$("$repo/scripts/nextest-pinned.sh")" || exit 1
[ -n "$nextest" ] && PATH=$nextest:$PATH
# macOS's /usr/bin/git is a launcher that finds the real git each time: 34 ms a start
# against 8, which made end-to-end tests take over a minute each. Put the real one first,
# alone in its directory, since beside it stand python3 and others nobody asked for. A
# script and no link: git looks for its other programs from the path it was started by.
if [ "$(uname -s)" = Darwin ] && [ "$(command -v git)" = /usr/bin/git ]; then
  real="$(xcrun -f git)" && mkdir -p "$out/git/bin" && rm -f "$out/git/bin/git" &&
    printf '#!/bin/sh\nexec "%s" "$@"\n' "$real" > "$out/git/bin/git" &&
    chmod +x "$out/git/bin/git" && PATH=$out/git/bin:$PATH
fi
# By its real path, outside every weave: a fixture under a seat would resolve to the seat.
tmp="$(cd "${TMPDIR:-/tmp}" && pwd -P)/rwv-suite-$(basename "$seat" | tr + _)-$engine"; mkdir -p "$tmp"; export TMPDIR=$tmp
features=test-pause; [ "$engine" = jj ] && features=jj-engine,test-pause
. "$repo/scripts/stage-env.sh"
stage_env "$tmp"
ground=engine-$engine
if [ -n "$autocrlf" ]; then
  printf '[core]\n\tautocrlf = true\n' > "$tmp/autocrlf.gitconfig"
  stage_cleared+=("RWV_GATE_AMBIENT_GIT_CONFIG=$tmp/autocrlf.gitconfig")
  ground+=,autocrlf
fi
stage_cleared+=("RWV_GATE_GROUND=$ground")
cd "$repo" || exit 1
parts=0 red=0 ran= not_run=() crossing=()
run() {
  local log; log=$out/suite-$engine${autocrlf:+-autocrlf}-$(date +%H%M%S)-$((parts += 1)).log
  nice -n 10 "${stage_cleared[@]}" ${crossing[@]+"${crossing[@]}"} cargo nextest run --config-file .config/nextest.toml --release --features "$features" \
    --no-fail-fast --status-level all --final-status-level fail ${threads:+--test-threads "$threads"} "$@" > "$log" 2>&1
  python3 -I "$repo/scripts/jj-judge.py" "${judge[@]}" "$log"
  case $? in
    0) ran=1 ;;
    3) ;; # its filter names tests of other parts only
    *) ran=1 red=1 ;;
  esac
}
# Every run first asks whether the ground it says it lays reached the tests, whichever parts follow.
run --test source -E 'test(/^gate_ground_test::/)'; ran=
named=" " rest=()
while [ $# -gt 0 ]; do
  case "$1" in
    all) named=" lib source vcs doctor sync docs integrations process weave kill_matrix scenario "; shift ;;
    --lib) named+="lib "; shift ;;
    --test) named+="$2 "; shift 2 ;;
    --test=*) named+="${1#--test=} "; shift ;;
    --) rest+=("$@"); break ;;
    *) rest+=("$1"); shift ;;
  esac
done
part() { # <binary>...: those of them that were named, as one run
  local args=() name
  for name in "$@"; do
    case "$named" in *" $name "*) ;; *) continue ;; esac
    named=${named// $name / }
    if [ "$name" = lib ]; then args+=(--lib); else args+=(--test "$name"); fi
  done
  [ ${#args[@]} -gt 0 ] || return 0
  case "$1" in kill_matrix | scenario)
    if [ $red = 1 ] && [ -z "$keep_going" ]; then not_run+=("$1"); return 0; fi ;;
  esac
  run "${args[@]}" ${rest[@]+"${rest[@]}"}
}
if [ "$named" = " " ]; then
  run ${rest[@]+"${rest[@]}"}
else
  others=()
  for name in $named; do
    case "$name" in
      lib | source | vcs | doctor | sync | docs | integrations | process | weave | kill_matrix | scenario) ;;
      *) others+=("$name") ;;
    esac
  done
  part lib source
  part vcs doctor sync ${others[@]+"${others[@]}"}
  part docs integrations process weave
  part kill_matrix
  crossing=(RWV_STOP_CROSSING=chosen "RWV_STOP_CHOSEN=$repo/tests/stop-kinds.tsv")
  part scenario
fi
if [ ${#not_run[@]} -gt 0 ]; then
  echo "NOT RUN, since a part before is red: ${not_run[*]} (--keep-going runs them all the same)"
fi
[ -n "$ran" ] || { echo "NOTHING RAN: the arguments name no test"; exit 1; }
exit $red
