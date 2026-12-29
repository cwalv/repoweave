#!/usr/bin/env bash
# Single source of truth for CI checks.
# Used by .github/workflows/ci.yml, release.yml's pre-tag gate, .githooks/pre-push,
# and contributors running checks locally. Anything that diverges between local
# and CI belongs here so it stays in sync.
#
# Usage: scripts/ci-local.sh [--tier=fixup|docs|seat|release | --stages=fmt,clippy,model-build,doc,drift,windows,apple,test-kinds,test,stop-kinds,test-ambient-autocrlf,no-test-pause,test-inner,test-docs,unit,contract,e2e,e2e-content,doctest,kill-matrix,scenario-collisions,stop-crossing,tool-matrix,scale-matrix,windows-wine,git-floor,model-check,book,dist,docs-readers] [--reuses=<sha>] [--base=<rev>] [--test-shard=K/N]
#
# With no argument, runs the default stages (fmt through no-test-pause, in the
# order of the usage line) — the full gate, which CI and the release gate invoke. .githooks/pre-push runs
# --kinds=fmt,clippy,model-build,doc,drift,unit and leaves the rest to CI.
# model-build checks and lints the model crate in model/ across all targets,
# the example binary included, which no test stage builds: a model that stops
# compiling cannot land unseen.
# test-kinds builds the suite and runs scripts/test-kinds.sh --check over it:
# every test is in exactly one of the kinds .config/nextest.toml declares.
# kill-matrix runs only when named, or by --tier=release, which is every default
# stage, then e2e-content, kill-matrix, scenario-collisions, stop-crossing,
# tool-matrix, scale-matrix, git-floor, model-check, book, dist and
# docs-readers: kill-matrix runs tests/kill_matrix's cells,
# each verb killed at each pause point it passes and then continued and
# aborted, which take about a quarter of an hour. Run it before a release and when a change touches an
# operation's steps, pause points or abort. The test stages do not run those
# cells: the binary's test of them returns at once, naming this stage, unless
# RWV_KILL_MATRIX=run, which this stage sets. The stage also runs the writer's
# kill tests that kill at every effect (the kind-writer-kills profile), which
# the default profile and every other kind leave out; they run with the fsync
# switch off, as the writer's tests do in every other stage.
# scenario-collisions runs only when named, or by --tier=release: it runs the
# scenario binary with RWV_SCENARIO_COLLISIONS set, so each scenario runs a
# second time with an untracked file put at every path a step of rwv's adds to
# a checkout, which that step must keep or refuse over. It doubles the scenario
# binary's time, which is why the test stages leave it out.
# stop-kinds runs the scenario binary's tests that tests/stop-kinds.tsv names,
# with RWV_STOP_CROSSING=chosen: each of those scenarios crosses the one stop
# of each kind the file assigns it, with every action a person may take there
# and both ways on, and holds every invariant after each. It runs once, not
# in the ambient-autocrlf pass. The stop-crossing stage writes the file.
# stop-crossing runs only when named, or by --tier=release: the scenario binary
# with RWV_STOP_CROSSING=run, every scenario crossing each kind of stop it
# reaches, and with RWV_STOP_CENSUS set, after which scripts/stop-kinds.sh
# writes tests/stop-kinds.tsv from that census and the stage fails where the
# file then differs from the committed one, as the drift stage does.
# tool-matrix runs only when named, or by --tier=release: it runs tests/tool_matrix's
# rows, each ecosystem tool's mutating verbs run for real against a weave and a
# workweave built through rwv verbs, with the surfacing invariants checked after.
# It needs cargo, go, uv, npm, node and pnpm on PATH and fails, never skips, without
# them. The test stages do not run those rows: the binary's tests return at once,
# naming this stage, unless RWV_TOOL_MATRIX=run, which this stage sets.
# scale-matrix runs only when named, or by --tier=release: it builds the release
# binary and runs scripts/scale-matrix.py, which builds a weave of two projects of
# thirty members each with three workweaves apiece over local remotes, changes
# one member, and runs each verb an agent fleet runs against it. It counts the
# git processes, network contacts and writes in the members, seats and projects
# the verb did not need, and fails where a count is above its target and no
# listed exception covers it, or where a listed exception's count is back
# within its target. A growth pass then builds one project of three members
# twice, small and grown in workweaves, branches, restore points and relocks
# around the one changed member, runs sync, a sync that stops on a conflict,
# land and land --retire in each, and fails where the grown weave starts more
# git processes than the small one and no GROWTH_EXCEPTIONS entry allows it.
# Counts only: wall time is printed and never asserted.
# windows-wine runs only when named: it is scripts/windows-wine.sh, which
# downloads several GB on first use and reports reds that belong to Wine
# rather than to the code. git-floor runs only when named, or by --tier=release:
# it runs the suite against the oldest git release rwv runs on, which
# scripts/git-floor.sh downloads and builds into a cache outside the repository
# on first use. model-check runs only when named, or by --tier=release: it runs
# each line of the formal model's release set in its own systemd scope capped
# at 8G of memory (or the line's own --memory-max) with no swap, under
# MODEL_CHECK_TIMEOUT_SECS each (default
# 3600), MODEL_CHECK_JOBS of them at a time (default 4), and refuses where
# systemd-run is not on PATH: an exhaustive run grows by orders of magnitude
# per bound, and uncapped it can take the host down with it.
#
# book runs only when named, or by --tier=release: it builds the published
# book with scripts/build-book.sh's pinned mdbook pair and runs the tests of
# that script, which the test stages leave ignored so the suite needs no
# mdbook. A missing tool fails the stage. CI's book job runs it.
#
# dist runs only when named, or by --tier=release: it runs `dist generate
# --mode=ci --check` with the cargo-dist release dist-workspace.toml pins, which
# scripts/dist-pinned.sh downloads into a cache outside the repository on
# first use. dist host refuses a release.yml that differs from what dist
# generates, so a hand edit, or a change to dist-workspace.toml with no
# regeneration, fails the tag push; this finds it at the commit. A red is fixed
# by `dist generate` (the same pinned release) and committing release.yml.
#
# --tier=fixup runs fmt, clippy, model-build, doc and drift and no suite: it is
# for a commit whose diff against its parent changes only lint, formatting or
# comments, or is clippy's own --fix output, where the parent passed a seat
# tier. --reuses=<sha> names that parent and the terminal line repeats it. Reuse
# of the parent's suite result is the caller's judgment; the full gate's
# whole-suite run is what catches a wrong one.
#
# --tier=docs runs drift and test-docs, for a change under docs/ and nowhere
# else: --base=<rev> names the branch the change will land on, and the run
# refuses before any stage, naming --tier=seat, when a path outside docs/
# differs between the merge base of <rev> and HEAD and the working tree,
# untracked files included. No Rust source differs, so the lint, doc and model
# stages would repeat the base's result; the pages and templates are what the
# drift stage regenerates from, and test-docs runs the tests a page can reach.
# The terminal line names the merge base the run stands on.
#
# test-docs runs the docs binary whole and each test module that
# tests/docs-readers.tsv lists, by binary: the tests outside the docs binary
# that turn red with docs/ hidden. scripts/docs-readers.sh writes that file by
# hiding docs/ from a build and a run of the seat suite, and the docs-readers
# stage, run only when named or by --tier=release, runs it with --check, failing
# where the committed file no longer matches the suite. A test that starts
# reading a page between two such checks is missed by the docs tier and caught
# by the full gate.
#
# --tier=seat runs fmt, clippy, model-build, doc, drift, no-test-pause and
# test-inner: the lint, doc and drift stages and the suite without the
# scenario, kill_matrix and tool_matrix binaries, which is what a seat reports
# before landing. Its terminal line names the tier and the stages it ran, so its
# log is never read as a full gate; the full gate is the run with no argument.
#
# --stages selects any subset, in the same fixed order, regardless of the
# order named on the command line; re-gating an integration tip between
# landings wants --stages=drift alone, without paying for a full build first.
# --tier and --stages are refused together.
#
# The unit, contract and e2e stages run only when named: each runs the suite
# through the kind-<kind> profile of .config/nextest.toml, the tests of that
# kind alone. e2e-content, also only when named or by --tier=release, runs the
# e2e kind with RWV_SCENARIO_CONTENT set: the same scenarios with the check that
# no step loses what a checkout holds uncommitted, and its canary, on. The doctest stage, also only when named, runs the doctests the
# test stage runs after the suite.
#
# --kinds=<kind>,... runs the named kinds, each as its own run of this script
# with --stages naming that kind's stage, in the order given. A red among the
# cheap kinds holds back the e2e, e2e-content, stop-kinds and autocrlf kinds
# named after it, each reported unrun-kind; every other kind still runs.
# Every kind but autocrlf is the stage of its name; autocrlf is
# test-ambient-autocrlf. It then prints one line per kind it was given:
# passed-kind: <kind>, failed-kind: <kind>, or unrun-kind: <kind> <reason>
# where the kind did not run or did not finish: a cross-target check whose
# target is not installed, no cargo-nextest to run with, a run stopped by a
# signal or its bound, a refused run, a name that is no kind. It exits 0 only
# when every kind passed. --kinds is refused with --tier or --stages.
#
# --deselect=<filterset>, with --kinds or --stages, leaves the tests the
# nextest filterset matches out of the unit, contract and e2e stages; the kind
# still runs, and passes on the tests left.
#
# A subset run's terminal line names its tier, if any, and the stages it ran,
# so a log naming less than every default stage is never mistaken for a full
# gate.
#
# --test-shard=K/N runs the K-th of N shares of the suite in every stage that
# runs it (test, test-ambient-autocrlf, unit, contract, e2e, git-floor), so a
# host too slow for the whole suite inside the bound runs it as N jobs. The shares are nextest's
# `--partition hash:K/N`: every test of every target is in exactly one share,
# by a hash of its binary and name, with no list kept anywhere. The doctests,
# which nextest does not run, are the first share's. The
# other stages are not shares of anything and run once: with no --tier or
# --stages, shard 1 runs them all but stop-kinds, which shard N runs, and the
# shards between run only the suite stages;
# an explicit --tier or --stages names what runs in every shard, which is how
# one job carries the other stages beside the shares. The kill-matrix stage is
# one test and is not split. A run with no --test-shard is the whole suite.
#
# Both test stages run the suite with TMPDIR behind a symlink, the geometry
# macOS's temp root has, on every host that can make one, and with the
# test-pause feature, which lets a test hold rwv at a named point while it
# changes what rwv will read. The `rwv` an integration test spawns is the one
# cargo builds for that invocation, so the feature reaches it only by being
# passed here. no-test-pause then builds without it, as every release does,
# and holds that no pause survives there. The windows stage compiles the
# featured build, its lint the shipped one; clippy lints both. The apple stage
# does the same for aarch64-apple-darwin, so code behind a macOS cfg compiles
# and lints on a host that is not macOS before CI's macOS job runs it.
#
# test-ambient-autocrlf runs the suite a second time under a system-tier
# core.autocrlf=true, which Git for Windows' installer sets, so every git a
# test runs converts line endings on checkout unless its fixture pins its own
# config. Which fixtures that reddens turns on the filesystem — whether it
# clones, links, or neither — so the stage runs on every host rather than on
# one. This repository's own files are not re-checked out for it:
# .gitattributes keeps them LF under any config, and
# tests/source/repo_line_endings_test.rs holds that.
#
# Every stage that runs the suite runs it under cargo-nextest, at the release
# .config/nextest.toml pins: scripts/nextest-pinned.sh builds that release
# into a cache outside the repository on first use, and a cargo-nextest of that
# release already on PATH is used as it is. nextest runs every test of every
# binary in a process of its own, RUST_TEST_THREADS of them at a time across
# binaries, half the host's cores and never fewer than four (or every core, on
# a host with fewer): half the cores leaves room for another gate beside this
# one. A caller's own RUST_TEST_THREADS wins. nextest does not run doctests;
# the test stage runs them with `cargo test --doc`. A test running over 60
# seconds is reported SLOW; one that runs for twenty minutes is ended and
# fails, the kill matrix's binary after an hour.
#
# The whole run is bounded: RWV_GATE_TIMEOUT_SECS seconds (default 10800, three
# hours), the one clock the gate has, since no wait inside a test ends on one.
# The default is four times the release tier's warm run on a 32-core host and
# leaves a cold build on a slow host wide margin; a default gate runs well
# inside it. When it passes the script signals the process group it started
# for the run, never any other process, names the stage that was running and
# exits 124, which no stage uses. A test that detaches into a group of its own
# is outside the cut. ci-checks.yml's timeout-minutes stays above the bound as
# the outer net.
#
# Gates on one host are not queued: every gate runs at once, and which one the
# host favors is its niceness. RWV_GATE_NICE=<n> runs the whole run, every
# stage and every process a stage starts, at niceness n, the value itself and
# not an increment, so a gate started from an already niced shell lands at n
# too. Unset, the run keeps the niceness it was started with. A value below the
# niceness the gate starts at is refused, since raising priority takes a
# privilege the gate does not assume. A run with RWV_GATE_SLOTS, RWV_GATE_LANE
# or RWV_GATE_SLOT_DIR set is refused naming RWV_GATE_NICE: there is no queue
# for them to configure.
#
# One target directory holds one run at a time. A build in a second run
# replaces the binaries the first is running, which voids the first run's
# results without failing its build, so a run takes an exclusive lock on
# `.rwv-gate-run` in the target directory `cargo metadata` names, held for the
# whole run, and a run that finds it held refuses, naming the holder. The lock
# is the kernel's (flock(1), or perl's flock where flock(1) is missing), held
# by the watcher and the run it starts alike, so it goes once both have exited,
# with no file to clean up. A daemon a stage starts, the compiler cache server
# and wineserver, and the watcher's sleeps do not inherit it. It is descriptor
# 200, clear of the low descriptors rwv and git hand their own children, which
# every test the run starts inherits.
#
# Every stage that runs test code runs it, on Linux, in a mount namespace
# where $HOME is read-only except the workspace root and target directory
# `cargo metadata` names, CARGO_HOME and the stage's temp dir, as the user's
# own uid. Where the namespace cannot be made, the run says so in one
# `NOTICE: gate isolation is off` line naming why and runs without it. On
# every host those stages start from an empty environment: STAGE_ENV_ALLOWED,
# CARGO_HOME and RUSTUP_HOME, and a fresh HOME in the stage's temp dir holding
# a fixed git identity.
#
# RWV_GATE_TMPFS=<size> (digits and one of k, m or g, as mount's size= takes
# them) backs each suite stage's temp root with a private tmpfs of that size
# and 2097152 inodes, mounted in the stage's own mount namespace, so the host's
# /tmp, its inode cap and other sessions are untouched, and the test fixtures
# write RAM, not the disk. It is never chosen from free memory: unset, the
# temp root is on disk. It needs the isolation above; where that is off, or the
# tmpfs cannot be mounted, the run says so in one NOTICE line and uses the
# disk. tmpfs has no reflink, so a run with it never exercises reflink mode:
# each stage prints the filesystem its temp root is on, and the full gate
# without the option, or the release tier, is the run that does. Test homes
# the run leaves behind fail the stage as on disk.
#
# Exits non-zero on the first failure. The windows and apple stages are the
# exceptions: ci-checks.yml's windows-check job and its macOS run already own
# that compile and lint truth authoritatively, so a contributor without the
# target installed gets a loud skip there, not a red gate for a check CI runs
# regardless.

set -euo pipefail

# The tripwire `rwv` comes first on PATH for every stage, so a test spawn that
# inherits this PATH, rather than getting the build under test first from the
# harness, fails naming the tripwire instead of finding an installed rwv.
PATH="$(cd "$(dirname "$0")" && pwd)/path-tripwire:$PATH"
export PATH

# The temp root every stage makes its fixtures under. A runner's TMPDIR is
# used as given. With none, the root is under the user's cache directory, on
# the disk the home directory is on, not /tmp, which some hosts mount as
# tmpfs: there the suite's reflink placement is never exercised. A root with a
# `projects/` directory at or above it is refused, because rwv resolves upward
# to the first such directory and every test of a verb run outside a
# workspace would find that weave instead.
if [ -z "${TMPDIR:-}" ]; then
    if [ -n "${HOME:-}" ]; then
        TMPDIR="${XDG_CACHE_HOME:-$HOME/.cache}/rwv-gate-tmp"
    else
        TMPDIR=/tmp
    fi
    mkdir -p "$TMPDIR"
fi
export TMPDIR
gate_tmpfs="${RWV_GATE_TMPFS:-}"
if [ -n "$gate_tmpfs" ]; then
    case "$gate_tmpfs" in
        [1-9]*[kKmMgG] | [1-9]*[0-9]) ;;
        *)
            printf 'RWV_GATE_TMPFS must be a size such as 8G or 4096m, not %s\n' "$gate_tmpfs" >&2
            exit 1
            ;;
    esac
    case "${gate_tmpfs%[kKmMgG]}" in
        *[!0-9]*)
            printf 'RWV_GATE_TMPFS must be a size such as 8G or 4096m, not %s\n' "$gate_tmpfs" >&2
            exit 1
            ;;
    esac
fi
gate_tmp_ancestor="$(cd -P "$TMPDIR" && pwd)"
while :; do
    if [ -d "$gate_tmp_ancestor/projects" ]; then
        printf 'TMPDIR=%s is inside a weave: %s holds projects/, so rwv run in a test fixture would resolve to it. Point TMPDIR at a directory with no projects/ at or above it.\n' "$TMPDIR" "$gate_tmp_ancestor" >&2
        exit 2
    fi
    [ "$gate_tmp_ancestor" = / ] && break
    gate_tmp_ancestor="$(dirname "$gate_tmp_ancestor")"
done

for retired in RWV_GATE_SLOTS RWV_GATE_LANE RWV_GATE_SLOT_DIR; do
    if [ -n "${!retired+set}" ]; then
        printf '%s is set, but gates are not queued: every gate runs at once and the host favors the less nice. Unset %s, and give a gate that should yield RWV_GATE_NICE=<n> (0 to 19).\n' "$retired" "$retired" >&2
        exit 1
    fi
done

GATE_TIMEOUT_EXIT=124
GATE_TIMEOUT_DEFAULT_SECS=10800
GATE_TERM_GRACE_SECS=10

# Re-runs this script as a background job of its own process group, so the
# cut-off has exactly that group to signal and needs no `timeout` binary,
# which macOS lacks. The child is told apart from a nested run of this script
# (a test drives it) by its parent being the script that started it.
if [ "${RWV_GATE_WATCHED:-}" != "$PPID" ]; then
    gate_bound="${RWV_GATE_TIMEOUT_SECS:-$GATE_TIMEOUT_DEFAULT_SECS}"
    case "$gate_bound" in
        '' | *[!0-9]* | 0)
            printf 'RWV_GATE_TIMEOUT_SECS must be a positive whole number of seconds, not %s\n' "$gate_bound" >&2
            exit 1
            ;;
    esac
    niced=()
    if [ -n "${RWV_GATE_NICE:-}" ]; then
        case "$RWV_GATE_NICE" in
            [0-9] | 1[0-9]) ;;
            *)
                printf 'RWV_GATE_NICE must be a niceness from 0 to 19, not %s\n' "$RWV_GATE_NICE" >&2
                exit 1
                ;;
        esac
        started_at="$(ps -o nice= -p $$ 2>/dev/null | tr -d ' ' || true)"
        [[ "$started_at" =~ ^-?[0-9]+$ ]] || started_at="$(nice 2>/dev/null || true)"
        if ! [[ "$started_at" =~ ^-?[0-9]+$ ]]; then
            printf 'RWV_GATE_NICE=%s: this host shows no niceness for the gate (neither `ps -o nice=` nor `nice` printed one)\n' "$RWV_GATE_NICE" >&2
            exit 1
        fi
        if [ "$RWV_GATE_NICE" -lt "$started_at" ]; then
            printf 'RWV_GATE_NICE=%s is below the niceness the gate starts at, %s; a gate does not raise its own priority. Start the gate from a shell at or below %s.\n' "$RWV_GATE_NICE" "$started_at" "$RWV_GATE_NICE" >&2
            exit 1
        fi
        niced=(nice -n "$((RWV_GATE_NICE - started_at))")
    fi
    cargo_metadata="$(cargo metadata --format-version 1 --no-deps --offline)" || cargo_metadata=""
    target_dir=""
    if [[ "$cargo_metadata" =~ \"target_directory\":\"([^\"]*)\" ]]; then
        target_dir="${BASH_REMATCH[1]//\\\\/\\}"
    fi
    if [ -z "$target_dir" ]; then
        printf 'scripts/ci-local.sh: `cargo metadata` named no target directory from %s, so the run cannot hold one\n' "$(pwd)" >&2
        exit 1
    fi
    mkdir -p "$target_dir"
    run_lock="$target_dir/.rwv-gate-run"
    # bash 3.2 undoes an exec redirection onto a descriptor above 9 that is
    # already open, so the one a run inherits from an outer gate is closed
    # first.
    exec 200>&-
    exec 200>>"$run_lock"
    if command -v flock >/dev/null 2>&1; then
        lock_held() { flock -n 200; }
    elif command -v perl >/dev/null 2>&1; then
        lock_held() { perl -MFcntl=:flock -e 'open(my $fd, ">&=", 200) or exit 2; flock($fd, LOCK_EX | LOCK_NB) or exit 1'; }
    else
        printf 'scripts/ci-local.sh: neither flock nor perl is on PATH, and one is needed to hold %s for the run\n' "$target_dir" >&2
        exit 1
    fi
    if ! lock_held; then
        holder="$(cat "$run_lock" 2>/dev/null || true)"
        holder_pid="${holder#pid }"
        holder_pid="${holder_pid%%,*}"
        holder_group="${holder#*run group }"
        holder_group="${holder_group%%,*}"
        if [[ "$holder_pid" =~ ^[0-9]+$ ]] && kill -0 "$holder_pid" 2>/dev/null; then
            stop="wait for it to finish, or stop it with kill -TERM $holder_pid"
        elif [[ "$holder_group" =~ ^[0-9]+$ ]]; then
            stop="its watcher has exited and its run group $holder_group still holds it; stop that with kill -TERM -- -$holder_group"
        else
            stop="find what holds $run_lock with fuser -v or lsof, and stop it"
        fi
        printf 'scripts/ci-local.sh: another run holds %s (%s); a second build there replaces the binaries that run is executing and voids its results: %s.\n' "$target_dir" "${holder:-not yet named}" "$stop" >&2
        exit 1
    fi
    stage_file="$(mktemp "${TMPDIR:-/tmp}/rwv-gate-stage.XXXXXX")"
    set -m
    RWV_GATE_WATCHED=$$ RWV_GATE_STAGE_FILE="$stage_file" ${niced[@]+"${niced[@]}"} "$0" "$@" &
    gate_child=$!
    set +m
    printf 'pid %s, run group %s, started %s, running %s %s' "$$" "$gate_child" "$(date '+%Y-%m-%d %H:%M:%S')" "$0" "$*" > "$run_lock"
    stop_group() {
        kill -TERM -- "-$gate_child" 2>/dev/null || true
        local waited=0
        while kill -0 -- "-$gate_child" 2>/dev/null && [ "$waited" -lt "$GATE_TERM_GRACE_SECS" ]; do
            sleep 1 200>&-
            waited=$((waited + 1))
        done
        kill -KILL -- "-$gate_child" 2>/dev/null || true
    }
    interrupted() {
        stop_group
        wait "$gate_child" 2>/dev/null || true
        rm -f "$stage_file"
        exit "$1"
    }
    trap 'interrupted 130' INT
    trap 'interrupted 143' TERM
    while kill -0 "$gate_child" 2>/dev/null; do
        if [ "$SECONDS" -ge "$gate_bound" ]; then
            running="$(cat "$stage_file" 2>/dev/null || true)"
            printf '\nscripts/ci-local.sh: RWV_GATE_TIMEOUT_SECS=%s reached while running: %s\nstopping the run'"'"'s process group; exit %s\n' "$gate_bound" "${running:-before the first stage}" "$GATE_TIMEOUT_EXIT" >&2
            stop_group
            wait "$gate_child" 2>/dev/null || true
            rm -f "$stage_file"
            exit "$GATE_TIMEOUT_EXIT"
        fi
        sleep 0.1 200>&-
    done
    gate_status=0
    wait "$gate_child" || gate_status=$?
    rm -f "$stage_file"
    exit "$gate_status"
fi

if [ -z "${RUST_TEST_THREADS:-}" ]; then
    cores="$(getconf _NPROCESSORS_ONLN 2>/dev/null || nproc 2>/dev/null || echo 4)"
    RUST_TEST_THREADS=$((cores / 2))
    if [ "$RUST_TEST_THREADS" -lt 4 ]; then
        RUST_TEST_THREADS=$((cores < 4 ? cores : 4))
    fi
fi
export RUST_TEST_THREADS

ALL_STAGES=(fmt clippy model-build doc drift windows apple test-kinds test stop-kinds test-ambient-autocrlf no-test-pause)
OPT_IN_STAGES=(test-inner test-docs unit contract e2e e2e-content doctest kill-matrix scenario-collisions stop-crossing tool-matrix scale-matrix windows-wine git-floor model-check book dist docs-readers)
KNOWN_STAGES=("${ALL_STAGES[@]}" "${OPT_IN_STAGES[@]}")
SEAT_STAGES=(fmt clippy model-build doc drift no-test-pause test-inner)
TIERS=(fixup docs seat release)
FIXUP_STAGES=(fmt clippy model-build doc drift)
DOCS_STAGES=(drift test-docs)
DOCS_TIER_PATHS=(docs/)
TEST_INNER_EXCLUDED_BINARIES=(scenario kill_matrix tool_matrix)
KINDS=(fmt clippy model-build doc drift windows apple test-kinds unit contract e2e e2e-content doctest stop-kinds autocrlf no-test-pause kill-matrix scenario-collisions stop-crossing)
CHEAP_KINDS=(fmt clippy model-build doc drift windows apple test-kinds unit contract)
HELD_BACK_KINDS=(e2e e2e-content stop-kinds autocrlf)

join_by_comma() {
    local IFS=,
    echo "$*"
}

is_one_of() {
    local want="$1" candidate
    shift
    for candidate in "$@"; do
        [ "$candidate" = "$want" ] && return 0
    done
    return 1
}

stage_of_kind() {
    case "$1" in
        autocrlf) echo test-ambient-autocrlf ;;
        *) echo "$1" ;;
    esac
}

note_unrun() {
    [ -z "${RWV_GATE_KIND_UNRUN_FILE:-}" ] || printf '%s' "$1" > "$RWV_GATE_KIND_UNRUN_FILE"
}

named_kinds=()
done_kinds=()
done_kind_lines=()
kind_running=""
notes_tree=""
kinds_unreached="the run was refused before any kind ran"
unrun_file=""

record_kind() {
    done_kinds+=("$1")
    done_kind_lines+=("$2")
    printf '%s\n' "$2" >&2
}

account_kinds() {
    local status=$? kind line i all_passed=1
    [ -z "$unrun_file" ] || rm -f "$unrun_file"
    printf '\n'
    for kind in ${named_kinds[@]+"${named_kinds[@]}"}; do
        line=""
        i=0
        while [ "$i" -lt "${#done_kinds[@]}" ]; do
            [ "${done_kinds[$i]}" = "$kind" ] && line="${done_kind_lines[$i]}"
            i=$((i + 1))
        done
        if [ -z "$line" ]; then
            if is_one_of "$kind" "${KINDS[@]}"; then
                line="unrun-kind: $kind $kinds_unreached"
            else
                line="unrun-kind: $kind is not a kind of this gate (kinds: $(join_by_comma "${KINDS[@]}"))"
            fi
        fi
        [ "${line%%:*}" = passed-kind ] || all_passed=0
        printf '%s\n' "$line"
    done
    if [ -z "${deselect:-}${test_shard:-}" ] && [ -n "$notes_tree" ] && [ "${#named_kinds[@]}" -gt 0 ] &&
        [ "$("$(dirname "$0")/gate-notes.sh" tree)" = "$notes_tree" ]; then
        local system toolchain
        system="$(uname -s | tr 'A-Z' 'a-z')${RWV_GATE_TMPFS:+-tmpfs}"
        toolchain="${RUSTUP_TOOLCHAIN:-$(rustc --version 2>/dev/null | cut -d' ' -f2)}"
        printf '%s\n' ${done_kind_lines[@]+"${done_kind_lines[@]}"} |
            "$(dirname "$0")/gate-notes.sh" record --tree="$notes_tree" --system="$system" --toolchain="$toolchain" \
                --exit="$status" --run="ci-local.sh --kinds=$(join_by_comma "${named_kinds[@]}")" || true
    fi
    if [ "$status" -eq 0 ] && [ "$all_passed" = 1 ] && [ "${#named_kinds[@]}" -gt 0 ]; then
        printf '\nAll checks passed (kinds: %s).\n' "$(join_by_comma "${named_kinds[@]}")"
        exit 0
    fi
    [ "$status" -ne 0 ] || status=1
    exit "$status"
}

kinds_stopped() {
    [ -z "$kind_running" ] || record_kind "$kind_running" "unrun-kind: $kind_running the run was stopped by a signal or its bound before this kind finished"
    kind_running=""
    kinds_unreached="never reached: the run was stopped by a signal or its bound"
    exit "$1"
}

RELEASE_STAGES=("${ALL_STAGES[@]}" e2e-content kill-matrix scenario-collisions stop-crossing tool-matrix scale-matrix git-floor model-check book dist docs-readers)

valid_shard() {
    case "$1" in
        [1-9]*/[1-9]*) ;;
        *) return 1 ;;
    esac
    local index="${1%/*}" count="${1#*/}"
    case "$index$count" in
        *[!0-9]*) return 1 ;;
    esac
    [ "$index" -le "$count" ]
}

usage() {
    printf 'Usage: %s [--tier=%s | --stages=%s | --kinds=%s] [--reuses=<sha>] [--base=<rev>] [--test-shard=K/N] [--deselect=<filterset>]\n' "$0" "$(IFS='|'; echo "${TIERS[*]}")" "$(join_by_comma "${ALL_STAGES[@]}")" "$(join_by_comma "${KINDS[@]}")" >&2
    printf '  fixup: %s (reuses the parent'"'"'s suite result: --reuses=<sha>)\n' "$(join_by_comma "${FIXUP_STAGES[@]}")" >&2
    printf '  docs: %s (a change under %s alone, against --base=<rev>)\n' "$(join_by_comma "${DOCS_STAGES[@]}")" "$(join_by_comma "${DOCS_TIER_PATHS[@]}")" >&2
    printf '  seat: %s\n' "$(join_by_comma "${SEAT_STAGES[@]}")" >&2
    printf '  release: %s\n' "$(join_by_comma "${RELEASE_STAGES[@]}")" >&2
    printf '  also valid in --stages, not run by default: %s\n' "$(join_by_comma "${OPT_IN_STAGES[@]}")" >&2
}

tier=""
selector=""
test_shard=""
kinds_given=""
for arg in "$@"; do
    case "$arg" in
        --kinds=*)
            kinds_given=1
            IFS=',' read -ra kinds_listed <<< "${arg#--kinds=}"
            for kind in ${kinds_listed[@]+"${kinds_listed[@]}"}; do
                [ -n "$kind" ] || continue
                is_one_of "$kind" ${named_kinds[@]+"${named_kinds[@]}"} || named_kinds+=("$kind")
            done
            ;;
    esac
done
[ -z "$kinds_given" ] || trap account_kinds EXIT
reuses=""
base=""
deselect=""
stages_csv="$(join_by_comma "${ALL_STAGES[@]}")"
for arg in "$@"; do
    case "$arg" in
        --tier=* | --stages=* | --kinds=*) ;;
        --reuses=*)
            reuses="${arg#--reuses=}"
            continue
            ;;
        --base=*)
            base="${arg#--base=}"
            continue
            ;;
        --deselect=*)
            deselect="${arg#--deselect=}"
            [ -n "$deselect" ] || {
                printf -- '--deselect names no filterset\n' >&2
                exit 1
            }
            continue
            ;;
        --test-shard=*)
            test_shard="${arg#--test-shard=}"
            valid_shard "$test_shard" || {
                printf 'a test shard is K/N with whole numbers 1 <= K <= N, not %s\n' "$test_shard" >&2
                exit 1
            }
            continue
            ;;
        *)
            printf 'unknown argument: %s\n' "$arg" >&2
            usage
            exit 1
            ;;
    esac
    if [ -n "$selector" ]; then
        printf 'conflicting stage selectors: %s and %s (pass one --tier, one --stages or one --kinds)\n' "$selector" "$arg" >&2
        usage
        exit 1
    fi
    selector="$arg"
    case "$arg" in
        --tier=fixup) tier=fixup stages_csv="$(join_by_comma "${FIXUP_STAGES[@]}")" ;;
        --tier=docs) tier=docs stages_csv="$(join_by_comma "${DOCS_STAGES[@]}")" ;;
        --tier=seat) tier=seat stages_csv="$(join_by_comma "${SEAT_STAGES[@]}")" ;;
        --tier=release) tier=release stages_csv="$(join_by_comma "${RELEASE_STAGES[@]}")" ;;
        --tier=*)
            printf 'unknown tier: %s (valid: %s)\n' "${arg#--tier=}" "$(join_by_comma "${TIERS[@]}")" >&2
            exit 1
            ;;
        --stages=*) stages_csv="${arg#--stages=}" ;;
        --kinds=*) ;;
    esac
done

if [ -n "$kinds_given" ]; then
    if [ "${#named_kinds[@]}" -eq 0 ]; then
        printf -- '--kinds names no kind (kinds: %s)\n' "$(join_by_comma "${KINDS[@]}")" >&2
        exit 1
    fi
    for kind in "${named_kinds[@]}"; do
        if ! is_one_of "$kind" "${KINDS[@]}"; then
            printf 'unknown kind: %s (valid: %s)\n' "$kind" "$(join_by_comma "${KINDS[@]}")" >&2
            exit 1
        fi
    done
fi

reused_sha=""
if [ "$tier" = fixup ]; then
    if [ -z "$reuses" ]; then
        printf -- '--tier=fixup reuses the suite result of the parent commit and names it: --reuses=<sha>\n' >&2
        usage
        exit 1
    fi
    reused_sha="$(git rev-parse --verify --quiet "$reuses^{commit}")" || {
        printf -- '--reuses=%s is not a commit here\n' "$reuses" >&2
        exit 1
    }
elif [ -n "$reuses" ]; then
    printf -- '--reuses is for --tier=fixup only\n' >&2
    usage
    exit 1
fi

merge_base=""
if [ "$tier" = docs ]; then
    if [ -z "$base" ]; then
        printf -- '--tier=docs checks the change against the branch it lands on, and names it: --base=<rev>\n' >&2
        usage
        exit 1
    fi
    merge_base="$(git merge-base "$base" HEAD)" || {
        printf -- '--base=%s has no merge base with HEAD here\n' "$base" >&2
        exit 1
    }
    outside=()
    while IFS= read -r changed; do
        inside=""
        for allowed in "${DOCS_TIER_PATHS[@]}"; do
            case "$changed" in "$allowed"*) inside=1 ;; esac
        done
        [ -n "$inside" ] || outside+=("$changed")
    done < <(
        top="$(git rev-parse --show-toplevel)"
        git -C "$top" diff --name-only --no-renames "$merge_base"
        git -C "$top" ls-files --others --exclude-standard --full-name
    )
    if [ "${#outside[@]}" -ne 0 ]; then
        printf -- '--tier=docs runs only for a change under %s, and these paths outside it differ from %s (the merge base with %s):\n' "$(join_by_comma "${DOCS_TIER_PATHS[@]}")" "$merge_base" "$base" >&2
        printf '  %s\n' "${outside[@]}" >&2
        printf 'run --tier=seat\n' >&2
        exit 1
    fi
elif [ -n "$base" ]; then
    printf -- '--base is for --tier=docs only\n' >&2
    usage
    exit 1
fi

case "$selector" in
    --kinds=* | --stages=*) ;;
    *)
        if [ -n "$deselect" ]; then
            printf -- '--deselect is for --kinds and --stages only\n' >&2
            usage
            exit 1
        fi
        ;;
esac

if [ -n "$test_shard" ] && [ -z "$selector" ] && [ "$test_shard" != 1/1 ]; then
    shard_stages=()
    for stage in "${ALL_STAGES[@]}"; do
        case "$stage" in
            test | test-ambient-autocrlf) ;;
            stop-kinds) [ "${test_shard%/*}" = "${test_shard#*/}" ] || continue ;;
            *) [ "${test_shard%/*}" = 1 ] || continue ;;
        esac
        shard_stages+=("$stage")
    done
    stages_csv="$(join_by_comma "${shard_stages[@]}")"
fi

if [ -n "$kinds_given" ]; then
    notes_tree="$("$(dirname "$0")/gate-notes.sh" tree 2>/dev/null || true)"
    kinds_unreached="never reached: the run stopped first"
    trap 'kinds_stopped 143' TERM
    trap 'kinds_stopped 130' INT
    unrun_file="$(mktemp "${TMPDIR:-/tmp}/rwv-gate-unrun.XXXXXX")"
    cheap_red=""
    for kind in "${named_kinds[@]}"; do
        if [ -n "$cheap_red" ] && is_one_of "$kind" "${HELD_BACK_KINDS[@]}"; then
            record_kind "$kind" "unrun-kind: $kind not started: the cheaper kind $cheap_red is red"
            continue
        fi
        : > "$unrun_file"
        kind_running="$kind"
        kind_status=0
        RWV_GATE_WATCHED=$$ RWV_GATE_KIND_UNRUN_FILE="$unrun_file" "$0" "--stages=$(stage_of_kind "$kind")" ${test_shard:+"--test-shard=$test_shard"} ${deselect:+"--deselect=$deselect"} || kind_status=$?
        kind_running=""
        if [ -s "$unrun_file" ]; then
            record_kind "$kind" "unrun-kind: $kind $(cat "$unrun_file")"
        elif [ "$kind_status" -eq 0 ]; then
            record_kind "$kind" "passed-kind: $kind"
        elif [ "$kind_status" -eq 143 ] || [ "$kind_status" -eq 137 ]; then
            record_kind "$kind" "unrun-kind: $kind ended by hand"
        else
            record_kind "$kind" "failed-kind: $kind"
            if [ -z "$cheap_red" ] && is_one_of "$kind" "${CHEAP_KINDS[@]}"; then
                cheap_red="$kind"
            fi
        fi
    done
    exit 0
fi

IFS=',' read -ra requested <<< "$stages_csv"
for s in ${requested[@]+"${requested[@]}"}; do
    if ! is_one_of "$s" "${KNOWN_STAGES[@]}"; then
        printf 'unknown stage: %s (valid: %s)\n' "$s" "$(join_by_comma "${KNOWN_STAGES[@]}")" >&2
        exit 1
    fi
done

NEXTEST_CONFIG=(--config-file .config/nextest.toml)
BUILD_ARGS=(--release --features test-pause)
SUITE_ARGS=(--release --no-fail-fast --features test-pause)
shard_args=()
[ -z "$test_shard" ] || shard_args=(--partition "hash:$test_shard")
deselect_args=()
[ -z "$deselect" ] || deselect_args=(-E "not ($deselect)")

run_stage() {
    is_one_of "$1" ${requested[@]+"${requested[@]}"}
}

header() {
    printf '%s' "$1" > "$RWV_GATE_STAGE_FILE"
    printf '\n==> %s\n' "$1"
}

for suite_stage in test-kinds test stop-kinds test-ambient-autocrlf no-test-pause test-inner test-docs unit contract e2e e2e-content kill-matrix scenario-collisions stop-crossing tool-matrix git-floor; do
    if run_stage "$suite_stage"; then
        nextest_dir="$("$(dirname "$0")/nextest-pinned.sh")" || {
            note_unrun "scripts/nextest-pinned.sh provided no cargo-nextest"
            exit 1
        }
        [ -z "$nextest_dir" ] || PATH="$nextest_dir:$PATH"
        tool_scopes=(suite)
        ! run_stage tool-matrix || tool_scopes+=(tool_matrix)
        "$(dirname "$0")/check-tools.sh" "${tool_scopes[@]}" || {
            note_unrun "scripts/check-tools.sh found a program the suite starts missing"
            exit 1
        }
        break
    fi
done

# Runs a command with TMPDIR behind a symlink, made inside the TMPDIR this
# script was handed so fixtures stay on that filesystem. rwv records and
# prints resolved paths, and macOS's TMPDIR is under /var, a symlink to
# /private/var: a test comparing a path rwv reports with one spelled from the
# raw temp root is red there and green wherever the temp dir is a real
# directory. Under the link every host has that geometry, and link/ and real/
# share no substring, so a `contains` cannot collapse the two spellings the way
# /var inside /private/var does. Git Bash's `ln -s` copies rather than links
# unless MSYS asks for native symlinks and Windows grants the right to make
# one, so a host that made no link runs without it and says so.
# The installed targets, one per line, read whole before anything matches
# them: `rustup ... | grep -q` under pipefail is false whenever grep exits on
# its match while rustup is still writing, which skips a stage whose target is
# installed. Fails where rustup is missing or cannot list them.
installed_targets() {
    command -v rustup >/dev/null 2>&1 && rustup target list --installed 2>/dev/null
}

# Runs a cross-target check and lint for $2, or says why it skipped: the
# target is not installed, or the installed targets could not be read.
cross_check() {
    local stage="$1" target="$2" targets
    if ! targets="$(installed_targets)"; then
        printf '%s cross-check skipped: the installed targets could not be read (rustup missing, or `rustup target list --installed` failed)\n' "$stage"
        note_unrun "the installed targets could not be read (rustup missing, or \`rustup target list --installed\` failed)"
    elif grep -qx "$target" <<<"$targets"; then
        header "cargo check --locked --all-targets --features test-pause --target $target"
        cargo check --locked --all-targets --features test-pause --target "$target"
        header "cargo clippy --locked --all-targets --target $target -- -D warnings"
        cargo clippy --locked --all-targets --target "$target" -- -D warnings
    else
        printf '%s cross-check skipped: %s not installed — rustup target add %s\n' "$stage" "$target" "$target"
        note_unrun "$target not installed — rustup target add $target"
    fi
}

# A compiler cache server a compile starts on demand inherits that compile's
# TMPDIR and keeps it after the run removes it, so every later compile on the
# host fails to make a temp dir. So no compile of a run reaches the cache
# directly: each goes through a wrapper that first starts the server under the
# outer TMPDIR, a no-op while one runs, and a server that left mid-run is
# replaced by one holding the outer TMPDIR. The server serves every seat on the
# host, so it starts in a session of its own with its cwd at `/`: stopping a
# gate by its process group leaves it running. It idles out after four hours,
# not ten minutes, so an idle exit during a run is practically out of reach and
# it still goes away overnight. Where no setsid exists it starts as it would
# otherwise. Inside the gate's namespace the wrapper never starts one: a
# server started there would keep that namespace's read-only home directory
# while it serves every seat's compiles, so a compile there that finds no
# server runs the compiler itself.
write_cache_wrapper() {
    cat >"$1" <<'WRAPPER'
#!/usr/bin/env bash
if [ -n "${RWV_GATE_ISOLATED:-}" ]; then
    if [ -n "${SCCACHE_SERVER_UDS:-}" ]; then
        [ -S "$SCCACHE_SERVER_UDS" ] || exec "$@"
    elif ! (exec 3<>"/dev/tcp/127.0.0.1/${SCCACHE_SERVER_PORT:-4226}") 2>/dev/null; then
        exec "$@"
    fi
    exec "$RWV_CACHE_BIN" "$@"
fi
(
    exec 200>&-
    cd / || exit 0
    export TMPDIR="$RWV_CACHE_TMPDIR" SCCACHE_IDLE_TIMEOUT=14400
    if command -v setsid >/dev/null 2>&1; then
        setsid "$RWV_CACHE_BIN" --start-server
    elif command -v perl >/dev/null 2>&1; then
        perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' "$RWV_CACHE_BIN" --start-server
    else
        "$RWV_CACHE_BIN" --start-server
    fi
) >/dev/null 2>&1 </dev/null || true
if [ "${1:-}" = --ensure-only ]; then
    exit 0
fi
exec "$RWV_CACHE_BIN" "$@"
WRAPPER
    chmod +x "$1"
}

# The wrapper cargo will run a compile through, as cargo resolves it:
# RUSTC_WRAPPER, then CARGO_BUILD_RUSTC_WRAPPER, then the nearest config file
# that names one, from the working directory up and then CARGO_HOME. A weave
# names its cache in the config file it surfaces at its root, not in the
# environment.
configured_rustc_wrapper() {
    if [ -n "${RUSTC_WRAPPER+set}" ]; then
        printf '%s' "$RUSTC_WRAPPER"
        return
    fi
    if [ -n "${CARGO_BUILD_RUSTC_WRAPPER+set}" ]; then
        printf '%s' "$CARGO_BUILD_RUSTC_WRAPPER"
        return
    fi
    local dir found config
    dir="$(pwd)"
    while :; do
        for config in "$dir/.cargo/config.toml" "$dir/.cargo/config"; do
            if [ -f "$config" ] && found="$(config_rustc_wrapper "$config")" && [ -n "$found" ]; then
                printf '%s' "$found"
                return
            fi
        done
        [ "$dir" = / ] && break
        dir="$(dirname "$dir")"
    done
    for config in "${CARGO_HOME:-$HOME/.cargo}/config.toml" "${CARGO_HOME:-$HOME/.cargo}/config"; do
        if [ -f "$config" ] && found="$(config_rustc_wrapper "$config")" && [ -n "$found" ]; then
            printf '%s' "$found"
            return
        fi
    done
}

config_rustc_wrapper() {
    awk '
        /^[[:space:]]*\[/ { table = $0; gsub(/[][[:space:]]/, "", table); next }
        {
            line = $0
            sub(/#.*/, "", line)
            if ((table == "build" && line ~ /^[[:space:]]*rustc-wrapper[[:space:]]*=/) ||
                (table == "" && line ~ /^[[:space:]]*build\.rustc-wrapper[[:space:]]*=/)) {
                sub(/^[^=]*=[[:space:]]*/, "", line)
                gsub(/^["\047]|["\047][[:space:]]*$/, "", line)
                print line
                exit
            }
        }
    ' "$1"
}

# A gate run inside another gate is handed that gate's per-run link as its
# TMPDIR; the cache server belongs under the outermost root, which outlives
# both.
outermost_tmpdir() {
    local dir="$1"
    while :; do
        case "$dir" in
            */rwv-gate-tmp.*/link | */rwv-gate-tmp.*/real) dir="${dir%/rwv-gate-tmp.*}" ;;
            *) break ;;
        esac
    done
    printf '%s' "$dir"
}

# The outer namespace maps the user to root only to mount. The suite runs in a
# nested one as the user's own uid: as root there it would hold
# CAP_DAC_OVERRIDE over the user's files, and every test that makes a file
# unreadable would read it. A directory outside the home directory gets no
# bind, since a user namespace cannot remount an inherited read-only mount rw.
unset RWV_GATE_ISOLATED
gate_isolation=""
gate_tmpfs_probed=""
stage_tmpfs_dir=""
gate_pidns=()
isolation_home=""
isolation_dirs=()
ISOLATION_SETUP='
set -e
home=$1 uid=$2 gid=$3
shift 3
mount --rbind -o ro=recursive "$home" "$home"
while [ "$1" != -- ]; do
    mount --bind "$1" "$1"
    mount -o remount,bind,rw "$1"
    shift
done
shift
if [ -n "${RWV_GATE_TMPFS_DIR:-}" ]; then
    mount -t tmpfs -o "size=$RWV_GATE_TMPFS_SIZE,nr_inodes=2097152,mode=0700" tmpfs "$RWV_GATE_TMPFS_DIR"
fi
status=0
unshare -U --map-user="$uid" --map-group="$gid" -- "$@" || status=$?
if [ -n "${RWV_GATE_TMPFS_DIR:-}" ]; then
    leaked_test_homes "$RWV_GATE_TMPFS_DIR" || status=1
fi
exit "$status"
'

isolation_off() {
    gate_isolation=off
    printf 'NOTICE: gate isolation is off, so the suite can write anywhere this user can: %s\n' "$1" >&2
}

isolation_under_home() {
    local dir
    for dir in "$@"; do
        mkdir -p "$dir"
        dir="$(cd -P "$dir" && pwd)"
        case "$dir/" in
            "$isolation_home"/*) printf '%s\n' "$dir" ;;
        esac
    done
}

STAGE_ENV_ALLOWED=(
    PATH TMPDIR RUST_TEST_THREADS LANG LC_ALL
    RUSTUP_TOOLCHAIN CARGO_TARGET_DIR CARGO_INCREMENTAL
    RUSTC_WRAPPER RWV_CACHE_BIN RWV_CACHE_TMPDIR SCCACHE_SERVER_PORT SCCACHE_SERVER_UDS
    RWV_SCENARIO_MEMO_CHECK
    SystemRoot SYSTEMDRIVE windir ComSpec PATHEXT TEMP TMP ProgramData ProgramFiles
)

stage_env() {
    local gate_home="$1/home" var
    mkdir -p "$gate_home/.config"
    printf '[user]\n\tname = rwv test\n\temail = test@rwv.invalid\n' >"$gate_home/.gitconfig"
    stage_cleared=(env -i)
    for var in "${STAGE_ENV_ALLOWED[@]}"; do
        [ -n "${!var+set}" ] && stage_cleared+=("$var=${!var}")
    done
    stage_cleared+=(
        "CARGO_HOME=${CARGO_HOME:-$HOME/.cargo}"
        "RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}"
        "HOME=$gate_home" "XDG_CONFIG_HOME=$gate_home/.config"
        "RWV_TEST_FSYNC=0"
    )
    case "$(uname -s)" in
        MINGW* | MSYS* | CYGWIN*)
            if command -v cygpath >/dev/null 2>&1; then
                gate_home="$(cygpath -w "$gate_home")"
            fi
            stage_cleared+=(
                "USERPROFILE=$gate_home"
                "APPDATA=$gate_home\\AppData\\Roaming"
                "LOCALAPPDATA=$gate_home\\AppData\\Local"
            )
            ;;
    esac
}

isolated() {
    local scratch="$1" metadata root target failed dir binds=() stage_cleared
    shift
    stage_env "$scratch"
    if [ -z "$gate_isolation" ]; then
        if [ "$(uname -s)" != Linux ]; then
            isolation_off "mount namespaces are Linux's, and this host is $(uname -s)"
        elif ! command -v unshare >/dev/null 2>&1; then
            isolation_off "unshare is not on PATH"
        elif [ -z "${HOME:-}" ] || [ ! -d "$HOME" ] || [ "$(cd -P "$HOME" && pwd)" = / ]; then
            isolation_off "HOME (${HOME:-unset}) is not a directory below /"
        else
            isolation_home="$(cd -P "$HOME" && pwd)"
            metadata="$(cargo metadata --format-version 1 --no-deps --offline)" || metadata=""
            root="" target=""
            [[ "$metadata" =~ \"workspace_root\":\"([^\"]*)\" ]] && root="${BASH_REMATCH[1]}"
            [[ "$metadata" =~ \"target_directory\":\"([^\"]*)\" ]] && target="${BASH_REMATCH[1]}"
            if [ -z "$root" ] || [ -z "$target" ]; then
                isolation_off "\`cargo metadata\` named no workspace root or target directory to leave writable"
            else
                while IFS= read -r dir; do
                    isolation_dirs+=("$dir")
                done < <(isolation_under_home "$root" "$target" "${CARGO_HOME:-$HOME/.cargo}")
                probe_isolation() {
                    env ${1:+RWV_GATE_TMPFS_DIR="$1" RWV_GATE_TMPFS_SIZE="$gate_tmpfs"} unshare -Ur -m ${gate_pidns[@]+"${gate_pidns[@]}"} -- "$BASH" -c "$ISOLATION_SETUP" isolate "$isolation_home" "$(id -u)" "$(id -g)" ${isolation_dirs[@]+"${isolation_dirs[@]}"} -- true 2>&1
                }
                gate_pidns=(--pid --fork --kill-child --mount-proc)
                if failed="$(probe_isolation)"; then
                    gate_isolation=on
                elif gate_pidns=() && failed="$(probe_isolation)"; then
                    gate_isolation=on
                    printf 'NOTICE: gate containment is off: no pid namespace could be made here, so a test child that ignores SIGTERM outlives the run'"'"'s bound\n' >&2
                fi
                if [ "$gate_isolation" = on ]; then
                    printf 'gate isolation: the suite runs with %s read-only but for %s and its stage'"'"'s temp dir\n' "$isolation_home" "$(join_by_comma ${isolation_dirs[@]+"${isolation_dirs[@]}"})"
                else
                    isolation_off "a user and mount namespace could not be set up here: ${failed%%$'\n'*}"
                fi
            fi
        fi
    fi
    if [ -n "$stage_tmpfs_dir" ] && [ -z "$gate_tmpfs_probed" ]; then
        gate_tmpfs_probed=1
        if [ "$gate_isolation" != on ]; then
            printf 'NOTICE: RWV_GATE_TMPFS=%s is off, so the temp root is on disk: it needs gate isolation, which is off\n' "$gate_tmpfs" >&2
            gate_tmpfs=off
        elif ! failed="$(probe_isolation "$stage_tmpfs_dir")"; then
            printf 'NOTICE: RWV_GATE_TMPFS=%s is off, so the temp root is on disk: a tmpfs could not be mounted here: %s\n' "$gate_tmpfs" "${failed%%$'\n'*}" >&2
            gate_tmpfs=off
        fi
    fi
    [ "$gate_tmpfs" != off ] || stage_tmpfs_dir=""
    if [ -n "$stage_tmpfs_dir" ]; then
        printf 'test temp root: private tmpfs, size=%s (no reflink: reflink mode is not exercised by this stage)\n' "$gate_tmpfs"
    elif [ -d "$scratch/real" ]; then
        printf 'test temp root: on disk, filesystem %s\n' "$(stat -f -c %T "$scratch/real" 2>/dev/null || stat -f %T "$scratch/real" 2>/dev/null || echo unknown)"
    fi
    if [ "$gate_isolation" = on ]; then
        binds=(${isolation_dirs[@]+"${isolation_dirs[@]}"})
        while IFS= read -r dir; do
            binds+=("$dir")
        done < <(isolation_under_home "$scratch")
        env ${stage_tmpfs_dir:+RWV_GATE_TMPFS_DIR="$stage_tmpfs_dir" RWV_GATE_TMPFS_SIZE="$gate_tmpfs"} unshare -Ur -m ${gate_pidns[@]+"${gate_pidns[@]}"} -- "$BASH" -c "$ISOLATION_SETUP" isolate "$isolation_home" "$(id -u)" "$(id -g)" ${binds[@]+"${binds[@]}"} -- "${stage_cleared[@]}" RWV_GATE_ISOLATED=1 "$@"
    else
        "${stage_cleared[@]}" "$@"
    fi
}

leaked_test_homes() {
    local home_dir leaked=0
    for home_dir in "$1/rwv-tests-home" "$1/rwv-unit-tests-home"; do
        if [ -d "$home_dir" ] && [ -n "$(ls -A "$home_dir")" ]; then
            printf 'FAIL: the run left test homes under %s:\n' "$home_dir" >&2
            ls -A "$home_dir" >&2
            leaked=1
        fi
    done
    return "$leaked"
}
export -f leaked_test_homes

with_symlinked_tmpdir() {
    local base gate_tmp status=0 wrapped=0 original_wrapper had_wrapper="${RUSTC_WRAPPER+set}"
    local previous_wrapper="${RUSTC_WRAPPER:-}"
    original_wrapper="$(configured_rustc_wrapper)"
    base="${TMPDIR:-/tmp}"
    gate_tmp="$(mktemp -d "${base%/}/rwv-gate-tmp.XXXXXX")"
    case "$original_wrapper" in
        sccache | */sccache)
            wrapped=1
            write_cache_wrapper "$gate_tmp/cache-wrapper"
            export RWV_CACHE_BIN="$original_wrapper" RWV_CACHE_TMPDIR="$(outermost_tmpdir "$base")"
            "$gate_tmp/cache-wrapper" --ensure-only
            export RUSTC_WRAPPER="$gate_tmp/cache-wrapper"
            ;;
    esac
    mkdir "$gate_tmp/real"
    stage_tmpfs_dir=""
    if [ -n "$gate_tmpfs" ] && [ "$gate_tmpfs" != off ]; then
        stage_tmpfs_dir="$gate_tmp/real"
    fi
    if ln -s "$gate_tmp/real" "$gate_tmp/link" 2>/dev/null && [ -L "$gate_tmp/link" ]; then
        printf 'TMPDIR=%s (a symlink to %s), RUST_TEST_THREADS=%s\n' "$gate_tmp/link" "$gate_tmp/real" "$RUST_TEST_THREADS"
        TMPDIR="$gate_tmp/link" isolated "$gate_tmp" "$@" || status=$?
        leaked_test_homes "$gate_tmp/real" || status=1
    else
        stage_tmpfs_dir=""
        printf 'RUST_TEST_THREADS=%s\n' "$RUST_TEST_THREADS"
        printf 'NOTICE: this host made no symlink, so TMPDIR is not behind one: a test comparing a path rwv resolved with one spelled from the raw temp root is unchecked here\n' >&2
        printf 'NOTICE: leaked test homes are unchecked, because the shared temp root %s holds other runs'"'"' homes too\n' "${TMPDIR:-/tmp}" >&2
        isolated "$gate_tmp" "$@" || status=$?
    fi
    if [ "$wrapped" = 1 ]; then
        if [ -n "$had_wrapper" ]; then
            export RUSTC_WRAPPER="$previous_wrapper"
        else
            unset RUSTC_WRAPPER
        fi
    fi
    chmod -R u+rwx "$gate_tmp" 2>/dev/null || true
    rm -rf "$gate_tmp" || printf 'warning: could not remove %s\n' "$gate_tmp" >&2
    return "$status"
}

if run_stage fmt; then
    header "cargo fmt --all -- --check"
    cargo fmt --all -- --check
fi

if run_stage clippy; then
    header "cargo clippy --all-targets -- -D warnings"
    cargo clippy --all-targets -- -D warnings
    # The build the test stages run, which compiles what the feature adds.
    header "cargo clippy --all-targets --features test-pause -- -D warnings"
    cargo clippy --all-targets --features test-pause -- -D warnings
fi

if run_stage model-build; then
    model_target="$(pwd)/target/model-check"
    header "cargo check --locked --manifest-path model/Cargo.toml --all-targets"
    CARGO_TARGET_DIR="$model_target" cargo check --locked --manifest-path model/Cargo.toml --all-targets
    header "cargo clippy --locked --manifest-path model/Cargo.toml --all-targets -- -D warnings"
    CARGO_TARGET_DIR="$model_target" cargo clippy --locked --manifest-path model/Cargo.toml --all-targets -- -D warnings
fi

if run_stage doc; then
    header "cargo doc --no-deps --document-private-items --lib --bins --examples (rustdoc warnings deny)"
    RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --document-private-items --lib --bins --examples
fi

if run_stage drift; then
    header "explain artifacts up to date (no drift after regeneration)"
    # Regenerate explain markdown + JSON Schema artifacts from templates + Rust
    # types. If anyone changed a `--json`-backing type or a template without
    # committing the regenerated output, this fails.
    # Also regenerates docs/reference/prime/overview.md from its template,
    # docs/reference/refusals.md from its template and the state-to-choices
    # table in src/diagnosis.rs, docs/reference/migrations.md from its template
    # and the registry in src/migrate.rs, and the entries of
    # docs/reference/doctor-findings.md that table and registry share with a
    # finding,
    # and docs/internals/refusal-census.tsv from the refusal sites in src/
    # and the tests that read them.
    # A pass says only that the paths below match what the generator
    # currently produces from current inputs — nothing about a hand edit
    # anywhere else, and nothing about one made inside them, since
    # regeneration already overwrote it before this diff ran.
    # Release with the test stages' features, so the generator reuses the
    # build they made rather than compiling the library a second time.
    cargo run --release --features test-pause --quiet --example generate-explain
    git diff --exit-code -- docs/reference/explain/ docs/reference/schemas/ docs/reference/prime/ docs/reference/refusals.md docs/reference/migrations.md docs/reference/doctor-findings.md docs/internals/refusal-census.tsv || {
        status=$?
        printf 'explain artifacts changed by regeneration — commit them (this check compares the regenerated docs/reference/explain, docs/reference/schemas, docs/reference/prime, docs/reference/refusals.md, docs/reference/migrations.md, docs/reference/doctor-findings.md and docs/internals/refusal-census.tsv against the index; it does not inspect files the generator does not write; an entry of doctor-findings.md that the state-to-choices table or the migration registry generates is changed there, not in the page)\n' >&2
        exit "$status"
    }
fi

# Host clippy never sees a cfg(windows) or macOS-only item, so clippy.toml's
# bans reach those only through a run for that target. Linting needs no
# linker.
if run_stage windows; then
    cross_check windows x86_64-pc-windows-msvc
fi

if run_stage apple; then
    cross_check apple aarch64-apple-darwin
fi

if run_stage test-kinds; then
    header "every test in exactly one kind (scripts/test-kinds.sh --check ${BUILD_ARGS[*]})"
    with_symlinked_tmpdir scripts/test-kinds.sh --check "${BUILD_ARGS[@]}"
fi

if run_stage test; then
    # --no-fail-fast: without it cargo stops at the first failing binary and
    # every later one goes unrun rather than green — this is what makes the
    # red list a list.
    header "cargo nextest run ${NEXTEST_CONFIG[*]} ${SUITE_ARGS[*]}${shard_args[*]:+ ${shard_args[*]}}"
    suite_status=0
    with_symlinked_tmpdir env NEXTEST_TEST_THREADS="$RUST_TEST_THREADS" cargo nextest run "${NEXTEST_CONFIG[@]}" "${SUITE_ARGS[@]}" ${shard_args[@]+"${shard_args[@]}"} || suite_status=$?
    if [ -z "$test_shard" ] || [ "${test_shard%/*}" = 1 ]; then
        header "cargo test ${SUITE_ARGS[*]} --doc"
        with_symlinked_tmpdir cargo test "${SUITE_ARGS[@]}" --doc || suite_status=$?
    fi
    [ "$suite_status" -eq 0 ] || exit "$suite_status"
fi

if run_stage stop-kinds; then
    stop_kinds="tests/stop-kinds.tsv"
    if [ ! -f "$stop_kinds" ]; then
        printf 'stop-kinds: %s is missing; scripts/ci-local.sh --stages=stop-crossing writes it\n' "$stop_kinds" >&2
        exit 1
    fi
    stop_tests="$(grep -v '^#' "$stop_kinds" | cut -f2 | LC_ALL=C sort -u | awk '{ printf "%stest(=%s)", sep, $0; sep = " | " }')"
    header "cargo nextest run ${NEXTEST_CONFIG[*]} ${SUITE_ARGS[*]} --test scenario -E $stop_tests (one stop of each kind $stop_kinds names, crossed)"
    with_symlinked_tmpdir env RWV_STOP_CROSSING=chosen RWV_STOP_CHOSEN="$stop_kinds" NEXTEST_TEST_THREADS="$RUST_TEST_THREADS" cargo nextest run "${NEXTEST_CONFIG[@]}" "${SUITE_ARGS[@]}" --test scenario -E "$stop_tests"
fi

if run_stage test-ambient-autocrlf; then
    header "cargo nextest run ${NEXTEST_CONFIG[*]} ${SUITE_ARGS[*]}${shard_args[*]:+ ${shard_args[*]}} (ambient core.autocrlf=true, as Git for Windows installs it)"
    # The system tier, not GIT_CONFIG_GLOBAL, reaches the tests, through
    # scripts/nextest-env.sh: the system tier is where Git for Windows'
    # installer sets it, below anyone's identity rather than in place of it,
    # so a test that sandboxes its own HOME for an identity or a line-ending
    # matrix of its own keeps both, as it would on Windows.
    ambient_config="$(mktemp)"
    printf '[core]\n\tautocrlf = true\n' > "$ambient_config"
    ambient_status=0
    with_symlinked_tmpdir env RWV_GATE_AMBIENT_GIT_CONFIG="$ambient_config" NEXTEST_TEST_THREADS="$RUST_TEST_THREADS" cargo nextest run "${NEXTEST_CONFIG[@]}" "${SUITE_ARGS[@]}" ${shard_args[@]+"${shard_args[@]}"} || ambient_status=$?
    rm -f "$ambient_config"
    [ "$ambient_status" -eq 0 ] || exit "$ambient_status"
fi

if run_stage no-test-pause; then
    header "cargo nextest run ${NEXTEST_CONFIG[*]} --no-fail-fast --test test_pause_build --run-ignored all (built as releases build it: without test-pause)"
    # No feature flags, as releases build. Debug, not the test stages' release
    # profile: whether the pause is compiled in turns on the features, never
    # on the profile, and the debug build compiles faster.
    with_symlinked_tmpdir env NEXTEST_TEST_THREADS="$RUST_TEST_THREADS" cargo nextest run "${NEXTEST_CONFIG[@]}" --no-fail-fast --test test_pause_build --run-ignored all
fi

if run_stage test-inner; then
    if [ -n "$test_shard" ]; then
        printf 'test-inner does not take --test-shard\n' >&2
        exit 1
    fi
    inner_binaries=()
    for inner_dir in tests/*/; do
        inner_name="$(basename "$inner_dir")"
        [ -f "$inner_dir/main.rs" ] || continue
        is_one_of "$inner_name" "${TEST_INNER_EXCLUDED_BINARIES[@]}" || inner_binaries+=(--test "$inner_name")
    done
    inner_examples=()
    while IFS= read -r example_name; do
        inner_examples+=(--example "$example_name")
    done < <(awk '/^\[/ { example = ($0 ~ /^\[\[example\]\]/); name = ""; next } example && /^name *=/ { split($0, kv, "\""); name = kv[2] } example && /^test *= *true/ { if (name != "") print name }' Cargo.toml)
    header "cargo nextest run ${NEXTEST_CONFIG[*]} ${SUITE_ARGS[*]} --lib --bins ${inner_examples[*]-} ${inner_binaries[*]-} (without the $(join_by_comma "${TEST_INNER_EXCLUDED_BINARIES[@]}") binaries)"
    with_symlinked_tmpdir env NEXTEST_TEST_THREADS="$RUST_TEST_THREADS" cargo nextest run "${NEXTEST_CONFIG[@]}" "${SUITE_ARGS[@]}" --lib --bins ${inner_examples[@]+"${inner_examples[@]}"} ${inner_binaries[@]+"${inner_binaries[@]}"}
fi

if run_stage test-docs; then
    readers="tests/docs-readers.tsv"
    if [ ! -f "$readers" ]; then
        printf 'test-docs: %s is missing; scripts/docs-readers.sh writes it\n' "$readers" >&2
        exit 1
    fi
    header "cargo nextest run ${NEXTEST_CONFIG[*]} ${SUITE_ARGS[*]} --test docs"
    docs_status=0
    with_symlinked_tmpdir env NEXTEST_TEST_THREADS="$RUST_TEST_THREADS" cargo nextest run "${NEXTEST_CONFIG[@]}" "${SUITE_ARGS[@]}" --test docs || docs_status=$?
    for reader_binary in $(grep -v '^#' "$readers" | cut -f1 | sort -u); do
        reader_modules=()
        while IFS="$(printf '\t')" read -r binary module; do
            [ "$binary" = "$reader_binary" ] && reader_modules+=("$module")
        done < <(grep -v '^#' "$readers")
        if [ "$reader_binary" = lib ]; then
            reader_target=(--lib)
        else
            reader_target=(--test "$reader_binary")
        fi
        header "cargo nextest run ${NEXTEST_CONFIG[*]} ${SUITE_ARGS[*]} ${reader_target[*]} ${reader_modules[*]} (the modules $readers lists)"
        with_symlinked_tmpdir env NEXTEST_TEST_THREADS="$RUST_TEST_THREADS" cargo nextest run "${NEXTEST_CONFIG[@]}" "${SUITE_ARGS[@]}" "${reader_target[@]}" "${reader_modules[@]}" || docs_status=$?
    done
    [ "$docs_status" -eq 0 ] || exit "$docs_status"
fi

for kind_stage in unit contract e2e; do
    if run_stage "$kind_stage"; then
        header "cargo nextest run ${NEXTEST_CONFIG[*]} --profile kind-$kind_stage ${SUITE_ARGS[*]}${shard_args[*]:+ ${shard_args[*]}}${deselect_args[*]:+ ${deselect_args[*]}}"
        with_symlinked_tmpdir env NEXTEST_TEST_THREADS="$RUST_TEST_THREADS" cargo nextest run "${NEXTEST_CONFIG[@]}" --profile "kind-$kind_stage" "${SUITE_ARGS[@]}" ${shard_args[@]+"${shard_args[@]}"} ${deselect_args[@]+"${deselect_args[@]}"}
    fi
done

if run_stage e2e-content; then
    header "cargo nextest run ${NEXTEST_CONFIG[*]} --profile kind-e2e ${SUITE_ARGS[*]}${shard_args[*]:+ ${shard_args[*]}} (with the content check on)"
    with_symlinked_tmpdir env RWV_SCENARIO_CONTENT=1 NEXTEST_TEST_THREADS="$RUST_TEST_THREADS" cargo nextest run "${NEXTEST_CONFIG[@]}" --profile kind-e2e "${SUITE_ARGS[@]}" ${shard_args[@]+"${shard_args[@]}"}
fi

if run_stage doctest; then
    header "cargo test ${SUITE_ARGS[*]} --doc"
    with_symlinked_tmpdir cargo test "${SUITE_ARGS[@]}" --doc
fi

if run_stage kill-matrix; then
    header "cargo nextest run ${NEXTEST_CONFIG[*]} ${SUITE_ARGS[*]} --test kill_matrix (every cell)"
    kill_status=0
    with_symlinked_tmpdir env RWV_KILL_MATRIX=run RWV_TEST_FSYNC=1 NEXTEST_TEST_THREADS="$RUST_TEST_THREADS" cargo nextest run "${NEXTEST_CONFIG[@]}" "${SUITE_ARGS[@]}" --test kill_matrix || kill_status=$?
    header "cargo nextest run ${NEXTEST_CONFIG[*]} --profile kind-writer-kills ${SUITE_ARGS[*]} (the writer killed at every effect)"
    with_symlinked_tmpdir env NEXTEST_TEST_THREADS="$RUST_TEST_THREADS" cargo nextest run "${NEXTEST_CONFIG[@]}" --profile kind-writer-kills "${SUITE_ARGS[@]}" || kill_status=$?
    [ "$kill_status" -eq 0 ] || exit "$kill_status"
fi

if run_stage scenario-collisions; then
    header "cargo nextest run ${NEXTEST_CONFIG[*]} ${SUITE_ARGS[*]} --test scenario (each scenario again, with collisions)"
    with_symlinked_tmpdir env RWV_SCENARIO_COLLISIONS=1 NEXTEST_TEST_THREADS="$RUST_TEST_THREADS" cargo nextest run "${NEXTEST_CONFIG[@]}" "${SUITE_ARGS[@]}" --test scenario
fi

if run_stage stop-crossing; then
    header "cargo nextest run ${NEXTEST_CONFIG[*]} ${SUITE_ARGS[*]} --test scenario (every kind of stop each scenario reaches, crossed)"
    # The census goes in the target directory, which a test may write under
    # the gate's isolation, as it may not write the rest of HOME.
    stop_metadata="$(cargo metadata --format-version 1 --no-deps --offline)" || stop_metadata=""
    if ! [[ "$stop_metadata" =~ \"target_directory\":\"([^\"]*)\" ]]; then
        printf 'stop-crossing: `cargo metadata` named no target directory to keep the census in\n' >&2
        exit 1
    fi
    mkdir -p "${BASH_REMATCH[1]}"
    stop_census="$(mktemp -d "${BASH_REMATCH[1]}/rwv-stop-census.XXXXXX")"
    crossing_status=0
    with_symlinked_tmpdir env RWV_STOP_CROSSING=run RWV_STOP_CENSUS="$stop_census" NEXTEST_TEST_THREADS="$RUST_TEST_THREADS" cargo nextest run "${NEXTEST_CONFIG[@]}" "${SUITE_ARGS[@]}" --test scenario || crossing_status=$?
    header "tests/stop-kinds.tsv is the census of the crossing (scripts/stop-kinds.sh, then git diff)"
    scripts/stop-kinds.sh "$stop_census" || crossing_status=1
    if ! git diff --quiet -- tests/stop-kinds.tsv; then
        printf 'stop-crossing: tests/stop-kinds.tsv is not the census of this run; the census is written there: commit it\n' >&2
        crossing_status=1
    fi
    rm -rf "$stop_census"
    [ "$crossing_status" -eq 0 ] || exit "$crossing_status"
fi

if run_stage tool-matrix; then
    header "cargo nextest run ${NEXTEST_CONFIG[*]} ${SUITE_ARGS[*]} --test tool_matrix (every row)"
    with_symlinked_tmpdir env RWV_TOOL_MATRIX=run NEXTEST_TEST_THREADS="$RUST_TEST_THREADS" cargo nextest run "${NEXTEST_CONFIG[@]}" "${SUITE_ARGS[@]}" --test tool_matrix
fi

if run_stage scale-matrix; then
    header "scale-matrix: each verb's git processes, network contacts and writes where nothing changed (counts only)"
    cargo build --release --bin rwv --bin rwv-each
    scale_target="$(cargo metadata --format-version 1 --no-deps --offline | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
    with_symlinked_tmpdir "$(dirname "$0")/scale-matrix.py" --rwv "$scale_target/release/rwv" 200>&-
fi

if run_stage windows-wine; then
    header "test suite under Wine as x86_64-pc-windows-gnu binaries"
    "$(dirname "$0")/windows-wine.sh" 200>&-
fi

if run_stage git-floor; then
    header "cargo nextest run ${NEXTEST_CONFIG[*]} ${SUITE_ARGS[*]}${shard_args[*]:+ ${shard_args[*]}} (against the oldest git rwv runs on)"
    floor_bin="$("$(dirname "$0")/git-floor.sh")"
    floor_release="$("$(dirname "$0")/git-floor.sh" --print-release)"
    found="$(PATH="$floor_bin:$PATH" git version)"
    if [ "$found" != "git version $floor_release" ]; then
        printf 'git-floor: PATH resolves %s, not git %s\n' "$found" "$floor_release" >&2
        exit 1
    fi
    printf '%s from %s\n' "$found" "$floor_bin"
    with_symlinked_tmpdir env PATH="$floor_bin:$PATH" RWV_GATE_GIT_FLOOR="$floor_release" NEXTEST_TEST_THREADS="$RUST_TEST_THREADS" cargo nextest run "${NEXTEST_CONFIG[@]}" "${SUITE_ARGS[@]}" ${shard_args[@]+"${shard_args[@]}"}
fi

if run_stage model-check; then
    header "model-check: each line of rwv-model's release set in its own systemd scope capped at MemoryMax=8G, MemorySwapMax=0, MODEL_CHECK_JOBS at a time"
    if ! command -v systemd-run >/dev/null 2>&1; then
        printf 'model-check: systemd-run is not on PATH. The model checker runs only inside a memory-capped systemd scope, so this stage refuses rather than run it uncapped or skip it; run it on a host with systemd.\n' >&2
        exit 1
    fi
    model_bound="${MODEL_CHECK_TIMEOUT_SECS:-3600}"
    model_jobs="${MODEL_CHECK_JOBS:-4}"
    model_target="$(pwd)/target/model-check"
    CARGO_TARGET_DIR="$model_target" cargo build --release --locked --manifest-path model/Cargo.toml --all-targets
    CARGO_TARGET_DIR="$model_target" cargo clippy --release --locked --manifest-path model/Cargo.toml --all-targets -- -D warnings
    capped=(systemd-run --user --scope -q -p MemoryMax=8G -p MemorySwapMax=0 timeout --kill-after=30 "$model_bound")
    CARGO_TARGET_DIR="$model_target" "${capped[@]}" cargo test --release --locked --manifest-path model/Cargo.toml
    model_logs="$model_target/release-lines"
    rm -rf "$model_logs"
    mkdir -p "$model_logs"
    "${capped[@]}" "$model_target/release/examples/rwv-model" lines release > "$model_logs/lines"
    model_started=$SECONDS
    nl -ba -w1 -s' ' "$model_logs/lines" | MODEL_LOGS="$model_logs" MODEL_BIN="$model_target/release/examples/rwv-model" \
        MODEL_BOUND="$model_bound" xargs -P "$model_jobs" -L1 bash -c '
        n=$1
        shift
        cap=8G
        prev=
        for arg in "$@"; do
            [ "$prev" = --memory-max ] && cap=$arg
            prev=$arg
        done
        systemd-run --user --scope -q -p MemoryMax="$cap" -p MemorySwapMax=0 \
            timeout --kill-after=30 "$MODEL_BOUND" "$MODEL_BIN" "$@" > "$MODEL_LOGS/$n.log" 2>&1
        echo $? > "$MODEL_LOGS/$n.exit"
        printf "model-check: line %s exit %s: %s\n" "$n" "$(cat "$MODEL_LOGS/$n.exit")" "$*"
    ' _
    model_failed=0
    model_count=0
    while IFS= read -r model_line; do
        model_count=$((model_count + 1))
        if [ "$(cat "$model_logs/$model_count.exit" 2>/dev/null)" != 0 ]; then
            model_failed=$((model_failed + 1))
            printf '\nmodel-check: FAILED: %s\n' "$model_line" >&2
            tail -n 5 "$model_logs/$model_count.log" >&2 || true
        fi
    done < "$model_logs/lines"
    if [ "$model_failed" -ne 0 ]; then
        printf 'MODEL-CHECK release: %s of %s configurations failed; each one'"'"'s log is in %s\n' "$model_failed" "$model_count" "$model_logs" >&2
        exit 1
    fi
    printf 'MODEL-CHECK release: every one of %s configurations met its expectation in %s s\n' "$model_count" "$((SECONDS - model_started))"
fi

if run_stage book; then
    header "book: scripts/build-book.sh's tests, the published book's build among them"
    cargo test --release --no-fail-fast --features test-pause --test source -- book_build_test:: --ignored
fi

if run_stage dist; then
    header "dist generate --mode=ci --check (the cargo-dist release dist-workspace.toml pins)"
    dist_dir="$("$(dirname "$0")/dist-pinned.sh")"
    "$dist_dir/dist" generate --mode=ci --check || {
        status=$?
        printf 'dist: .github/workflows/release.yml differs from what dist generates from dist-workspace.toml; run `dist generate` with the pinned release (%s/dist) and commit the result\n' "$dist_dir" >&2
        exit "$status"
    }
fi

if run_stage docs-readers; then
    header "docs-readers: tests/docs-readers.tsv still lists the tests a change under docs/ can turn red"
    with_symlinked_tmpdir "$(dirname "$0")/docs-readers.sh" --check 200>&-
fi

ran_stages=()
for s in "${KNOWN_STAGES[@]}"; do
    if run_stage "$s"; then
        ran_stages+=("$s")
    fi
done

if [ -n "${RWV_GATE_KIND_UNRUN_FILE:-}" ]; then
    :
elif [ -z "$test_shard" ] && [ "${ran_stages[*]-}" = "${ALL_STAGES[*]}" ]; then
    printf '\nAll checks passed.\n'
else
    printf '\nAll checks passed (%s%s%s%sstages: %s).\n' "${tier:+tier: $tier; }" "${reused_sha:+the suite result of $reused_sha is reused, not rerun; }" "${merge_base:+only docs/ differs from $merge_base; }" "${test_shard:+test-shard: $test_shard; }" "$(join_by_comma ${ran_stages[@]+"${ran_stages[@]}"})"
fi
