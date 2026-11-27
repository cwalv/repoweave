#!/usr/bin/env bash
# Single source of truth for CI checks.
# Used by .github/workflows/ci.yml, release.yml's pre-tag gate, .githooks/pre-push,
# and contributors running checks locally. Anything that diverges between local
# and CI belongs here so it stays in sync.
#
# Usage: scripts/ci-local.sh [--tier=fixup|inner|seat|landing|release | --stages=fmt,clippy,model-build,doc,drift,windows,apple,test,test-ambient-autocrlf,no-test-pause,test-inner,kill-matrix,tool-matrix,windows-wine,git-floor,model-check,book] [--reuses=<sha>] [--test-shard=K/N]
#
# With no argument, runs all stages in the order above but the last four — the
# full gate, which CI, the release gate and the pre-push hook invoke.
# model-build checks and lints the model crate in model/ across all targets,
# the example binary included, which no test stage builds: a model that stops
# compiling cannot land unseen.
# kill-matrix runs only when named, or by --tier=release, which is every default
# stage, kill-matrix, tool-matrix, git-floor and model-check: kill-matrix runs tests/kill_matrix's cells,
# each verb killed at each pause point it passes and then continued and
# aborted, which take about a quarter of an hour. Run it before a release and when a change touches an
# operation's steps, pause points or abort. The test stages do not run those
# cells: the binary's test of them returns at once, naming this stage, unless
# RWV_KILL_MATRIX=run, which this stage sets.
# tool-matrix runs only when named, or by --tier=release: it runs tests/tool_matrix's
# rows, each ecosystem tool's mutating verbs run for real against a weave and a
# workweave built through rwv verbs, with the surfacing invariants checked after.
# It needs cargo, go, uv, npm, node and pnpm on PATH and fails, never skips, without
# them. The test stages do not run those rows: the binary's tests return at once,
# naming this stage, unless RWV_TOOL_MATRIX=run, which this stage sets.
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
# --tier=inner runs fmt, clippy, model-build, doc, drift and test-inner: the
# suite without the scenario, kill_matrix and tool_matrix binaries, the first
# two most of its wall time. Its terminal line names the tier, so its log is never read as a
# seat gate; the seat tier is what a seat reports before landing.
#
# --tier=fixup runs fmt, clippy, model-build, doc and drift and no suite: it is
# for a commit whose diff against its parent changes only lint, formatting or
# comments, or is clippy's own --fix output, where the parent passed a seat
# tier. --reuses=<sha> names that parent and the terminal line repeats it. Reuse
# of the parent's suite result is the caller's judgment; the landing tier's
# whole-suite run is what catches a wrong one.
#
# --tier=seat runs the default stages a change is most likely to redden and
# the ones whose output it must commit, for iterating on that change in its
# own seat. --tier=landing runs exactly the default stages seat skips: the
# whole-suite and cross-target reruns, which a landing pays once. The two
# together are the full gate, each stage once. Only the seat list is written
# down; landing is computed from it.
#
# --stages selects any subset, in the same fixed order, regardless of the
# order named on the command line; re-gating an integration tip between
# landings wants --stages=drift alone, without paying for a full build first.
# --tier and --stages are refused together.
#
# A subset run's terminal line names its tier, if any, and the stages it ran,
# so a log naming less than every default stage is never mistaken for a full
# gate.
#
# --test-shard=K/N runs the K-th of N shares of the suite in every stage that
# runs it (test, test-ambient-autocrlf, git-floor), so a host too slow for the
# whole suite inside the bound runs it as N jobs. scripts/test-shard.sh says
# how the shares are drawn: every test of every target cargo lists is in
# exactly one share, by a hash of its name, with no list kept anywhere. The
# other stages are not shares of anything and run once: with no --tier or
# --stages, shard 1 runs them all and shards 2 to N run only the suite stages;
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
# Every stage that runs the suite runs each test binary's tests on
# RUST_TEST_THREADS threads of one process, half the host's cores and never
# fewer than four (or every core, on a host with fewer). On a 32-core host the
# suite measured no faster at 32 threads than at 16 and spent more system
# time, while 8 cost half again: half the cores is as fast for one gate and
# leaves room for another beside it. A caller's own RUST_TEST_THREADS wins.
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
# Exits non-zero on the first failure. The windows and apple stages are the
# exceptions: ci-checks.yml's windows-check job and its macOS run already own
# that compile and lint truth authoritatively, so a contributor without the
# target installed gets a loud skip there, not a red gate for a check CI runs
# regardless.

set -euo pipefail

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
gate_tmp_ancestor="$(cd -P "$TMPDIR" && pwd)"
while :; do
    if [ -d "$gate_tmp_ancestor/projects" ]; then
        printf 'TMPDIR=%s is inside a weave: %s holds projects/, so rwv run in a test fixture would resolve to it. Point TMPDIR at a directory with no projects/ at or above it.\n' "$TMPDIR" "$gate_tmp_ancestor" >&2
        exit 2
    fi
    [ "$gate_tmp_ancestor" = / ] && break
    gate_tmp_ancestor="$(dirname "$gate_tmp_ancestor")"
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
    stage_file="$(mktemp "${TMPDIR:-/tmp}/rwv-gate-stage.XXXXXX")"
    set -m
    RWV_GATE_WATCHED=$$ RWV_GATE_STAGE_FILE="$stage_file" "$0" "$@" &
    gate_child=$!
    set +m
    stop_group() {
        kill -TERM -- "-$gate_child" 2>/dev/null || true
        local waited=0
        while kill -0 -- "-$gate_child" 2>/dev/null && [ "$waited" -lt "$GATE_TERM_GRACE_SECS" ]; do
            sleep 1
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
    queued_secs=0
    last_tick=$SECONDS
    while kill -0 "$gate_child" 2>/dev/null; do
        case "$(cat "$stage_file" 2>/dev/null || true)" in
            "queued for a gate slot"*) queued_secs=$((queued_secs + SECONDS - last_tick)) ;;
        esac
        last_tick=$SECONDS
        if [ $((SECONDS - queued_secs)) -ge "$gate_bound" ]; then
            running="$(cat "$stage_file" 2>/dev/null || true)"
            printf '\nscripts/ci-local.sh: RWV_GATE_TIMEOUT_SECS=%s reached while running: %s\nstopping the run'"'"'s process group; exit %s\n' "$gate_bound" "${running:-before the first stage}" "$GATE_TIMEOUT_EXIT" >&2
            stop_group
            wait "$gate_child" 2>/dev/null || true
            rm -f "$stage_file"
            exit "$GATE_TIMEOUT_EXIT"
        fi
        sleep 0.1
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

ALL_STAGES=(fmt clippy model-build doc drift windows apple test test-ambient-autocrlf no-test-pause)
OPT_IN_STAGES=(test-inner kill-matrix tool-matrix windows-wine git-floor model-check book)
KNOWN_STAGES=("${ALL_STAGES[@]}" "${OPT_IN_STAGES[@]}")
SEAT_STAGES=(fmt clippy model-build doc drift test no-test-pause)
TIERS=(fixup inner seat landing release)
FIXUP_STAGES=(fmt clippy model-build doc drift)
INNER_STAGES=(fmt clippy model-build doc drift test-inner)
INNER_EXCLUDED_BINARIES=(scenario kill_matrix tool_matrix)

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

LANDING_STAGES=()
for s in "${ALL_STAGES[@]}"; do
    is_one_of "$s" "${SEAT_STAGES[@]}" || LANDING_STAGES+=("$s")
done

RELEASE_STAGES=("${ALL_STAGES[@]}" kill-matrix tool-matrix git-floor model-check book)

usage() {
    printf 'Usage: %s [--tier=%s | --stages=%s] [--reuses=<sha>] [--test-shard=K/N]\n' "$0" "$(IFS='|'; echo "${TIERS[*]}")" "$(join_by_comma "${ALL_STAGES[@]}")" >&2
    printf '  fixup: %s (reuses the parent'"'"'s suite result: --reuses=<sha>)\n' "$(join_by_comma "${FIXUP_STAGES[@]}")" >&2
    printf '  inner: %s\n' "$(join_by_comma "${INNER_STAGES[@]}")" >&2
    printf '  seat: %s\n' "$(join_by_comma "${SEAT_STAGES[@]}")" >&2
    printf '  landing: %s\n' "$(join_by_comma "${LANDING_STAGES[@]}")" >&2
    printf '  release: %s\n' "$(join_by_comma "${RELEASE_STAGES[@]}")" >&2
    printf '  also valid in --stages, not run by default: %s\n' "$(join_by_comma "${OPT_IN_STAGES[@]}")" >&2
}

tier=""
selector=""
test_shard=""
reuses=""
stages_csv="$(join_by_comma "${ALL_STAGES[@]}")"
for arg in "$@"; do
    case "$arg" in
        --tier=* | --stages=*) ;;
        --reuses=*)
            reuses="${arg#--reuses=}"
            continue
            ;;
        --test-shard=*)
            test_shard="${arg#--test-shard=}"
            "$(dirname "$0")/test-shard.sh" --check "$test_shard" || exit 1
            continue
            ;;
        *)
            printf 'unknown argument: %s\n' "$arg" >&2
            usage
            exit 1
            ;;
    esac
    if [ -n "$selector" ]; then
        printf 'conflicting stage selectors: %s and %s (pass one --tier or one --stages)\n' "$selector" "$arg" >&2
        usage
        exit 1
    fi
    selector="$arg"
    case "$arg" in
        --tier=fixup) tier=fixup stages_csv="$(join_by_comma "${FIXUP_STAGES[@]}")" ;;
        --tier=inner) tier=inner stages_csv="$(join_by_comma "${INNER_STAGES[@]}")" ;;
        --tier=seat) tier=seat stages_csv="$(join_by_comma "${SEAT_STAGES[@]}")" ;;
        --tier=landing) tier=landing stages_csv="$(join_by_comma "${LANDING_STAGES[@]}")" ;;
        --tier=release) tier=release stages_csv="$(join_by_comma "${RELEASE_STAGES[@]}")" ;;
        --tier=*)
            printf 'unknown tier: %s (valid: %s)\n' "${arg#--tier=}" "$(join_by_comma "${TIERS[@]}")" >&2
            exit 1
            ;;
        --stages=*) stages_csv="${arg#--stages=}" ;;
    esac
done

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

SUITE_STAGES=(test test-ambient-autocrlf)
if [ -n "$test_shard" ] && [ -z "$selector" ] && [ "${test_shard%/*}" != 1 ]; then
    stages_csv="$(join_by_comma "${SUITE_STAGES[@]}")"
fi

IFS=',' read -ra requested <<< "$stages_csv"
for s in "${requested[@]}"; do
    if ! is_one_of "$s" "${KNOWN_STAGES[@]}"; then
        printf 'unknown stage: %s (valid: %s)\n' "$s" "$(join_by_comma "${KNOWN_STAGES[@]}")" >&2
        exit 1
    fi
done

SHARD_SCRIPT="$(dirname "$0")/test-shard.sh"

run_stage() {
    is_one_of "$1" "${requested[@]}"
}

header() {
    printf '%s' "$1" > "$RWV_GATE_STAGE_FILE"
    printf '\n==> %s\n' "$1"
}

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
    elif grep -qx "$target" <<<"$targets"; then
        header "cargo check --locked --all-targets --features test-pause --target $target"
        cargo check --locked --all-targets --features test-pause --target "$target"
        header "cargo clippy --locked --all-targets --target $target -- -D warnings"
        cargo clippy --locked --all-targets --target "$target" -- -D warnings
    else
        printf '%s cross-check skipped: %s not installed — rustup target add %s\n' "$stage" "$target" "$target"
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
# otherwise.
write_cache_wrapper() {
    cat >"$1" <<'WRAPPER'
#!/bin/sh
(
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

with_symlinked_tmpdir() {
    local base gate_tmp status=0 wrapped=0 original_wrapper="${RUSTC_WRAPPER:-}"
    base="${TMPDIR:-/tmp}"
    gate_tmp="$(mktemp -d "${base%/}/rwv-gate-tmp.XXXXXX")"
    case "$original_wrapper" in
        sccache | */sccache)
            wrapped=1
            write_cache_wrapper "$gate_tmp/cache-wrapper"
            export RWV_CACHE_BIN="$original_wrapper" RWV_CACHE_TMPDIR="$base"
            "$gate_tmp/cache-wrapper" --ensure-only
            export RUSTC_WRAPPER="$gate_tmp/cache-wrapper"
            ;;
    esac
    mkdir "$gate_tmp/real"
    if ln -s "$gate_tmp/real" "$gate_tmp/link" 2>/dev/null && [ -L "$gate_tmp/link" ]; then
        printf 'TMPDIR=%s (a symlink to %s), RUST_TEST_THREADS=%s\n' "$gate_tmp/link" "$gate_tmp/real" "$RUST_TEST_THREADS"
        TMPDIR="$gate_tmp/link" "$@" || status=$?
    else
        printf 'RUST_TEST_THREADS=%s\n' "$RUST_TEST_THREADS"
        printf 'NOTICE: this host made no symlink, so TMPDIR is not behind one: a test comparing a path rwv resolved with one spelled from the raw temp root is unchecked here\n' >&2
        "$@" || status=$?
    fi
    if [ "$wrapped" = 1 ]; then
        export RUSTC_WRAPPER="$original_wrapper"
    fi
    chmod -R u+rwx "$gate_tmp" 2>/dev/null || true
    rm -rf "$gate_tmp" || printf 'warning: could not remove %s\n' "$gate_tmp" >&2
    return "$status"
}

# Host-wide gate slots. Every stage that runs the suite (test,
# test-ambient-autocrlf, no-test-pause, kill-matrix, tool-matrix, git-floor, model-check)
# takes one of N slots first, so gates started together on one host queue
# instead of each running a half-the-cores suite at once: N is
# RWV_GATE_SLOTS, else the cores divided by RUST_TEST_THREADS, and
# RWV_GATE_SLOTS=off runs unqueued. A slot is a flock on a file under
# RWV_GATE_SLOT_DIR (default /tmp/rwv-gate-slots-<uid>), held by a helper
# process that exits when the gate does, however it dies, so no slot outlives
# its holder. Waiters take a free slot in lane order, then arrival order:
# landing (the no-argument gate, --tier=landing, which the pre-push hook and a
# landing run), short (one suite stage), seat, sweep
# (--tier=release or a named kill-matrix, tool-matrix, git-floor or model-check);
# RWV_GATE_LANE names one explicitly. Queued time is outside
# RWV_GATE_TIMEOUT_SECS, and a waiter prints who holds the slots. A host
# without flock runs unqueued and says so.
SLOT_STAGES=(test test-inner test-ambient-autocrlf kill-matrix tool-matrix git-floor model-check)
SLOT_POLL_SECS=2
SLOT_REPORT_SECS=60
slot_holder_pid=""
slot_waiter_file=""

gate_lane() {
    local lane="${RWV_GATE_LANE:-}" suites=0 s
    case "$lane" in
        landing | short | seat | sweep) ;;
        '')
            for s in "${requested[@]}"; do
                is_one_of "$s" "${SLOT_STAGES[@]}" && suites=$((suites + 1))
            done
            if [ "$tier" = landing ] || { [ -z "$selector" ] && [ -z "$test_shard" ]; }; then
                lane=landing
            elif [ "$tier" = release ] || is_one_of kill-matrix "${requested[@]}" || is_one_of tool-matrix "${requested[@]}" || is_one_of git-floor "${requested[@]}" || is_one_of model-check "${requested[@]}"; then
                lane=sweep
            elif [ "$tier" = inner ]; then
                lane=short
            elif [ "$tier" = seat ] || [ "$suites" -gt 1 ]; then
                lane=seat
            else
                lane=short
            fi
            ;;
        *)
            printf 'RWV_GATE_LANE must be landing, short, seat or sweep, not %s\n' "$lane" >&2
            return 1
            ;;
    esac
    printf '%s' "$lane"
}

gate_slot_count() {
    local slots="${RWV_GATE_SLOTS:-}" cores
    case "$slots" in
        '')
            cores="$(getconf _NPROCESSORS_ONLN 2>/dev/null || nproc 2>/dev/null || echo 4)"
            slots=$((cores / RUST_TEST_THREADS))
            [ "$slots" -ge 1 ] || slots=1
            ;;
        off) ;;
        *[!0-9]* | 0)
            printf 'RWV_GATE_SLOTS must be a positive whole number or off, not %s\n' "$slots" >&2
            return 1
            ;;
    esac
    printf '%s' "$slots"
}

slot_holders() {
    local f info since
    for f in "$1"/slots/*; do
        [ -e "$f" ] || continue
        flock -n "$f" true 2>/dev/null && continue
        info="$(cat "$f" 2>/dev/null)"
        since="${info##* epoch }"
        case "$since" in
            '' | *[!0-9]*) printf '    %s: %s\n' "$(basename "$f")" "$info" ;;
            *) printf '    %s: %s (held %s minutes)\n' "$(basename "$f")" "${info%% epoch *}" "$(( ($(date +%s) - since) / 60 ))" ;;
        esac
    done
}

# Whether a process this one descends from is a gate holding a slot: a gate a
# gate starts runs under its holder's slot however its environment was
# scrubbed on the way, since queueing behind the slot its own ancestor holds
# is a wait that cannot end. Where `ps -o` is not the one that prints a parent
# pid (Git Bash's), the walk ends at once and only the environment says a gate
# is nested; it never fails the gate.
ancestor_holds_slot() {
    local dir="$1" pid="$$" held f
    held=" "
    for f in "$dir"/slots/*; do
        [ -e "$f" ] || continue
        flock -n "$f" true 2>/dev/null && continue
        held="$held$(sed -n 's/^pid \([0-9][0-9]*\),.*/\1/p' "$f" 2>/dev/null || true) "
    done
    [ "$held" != " " ] || return 1
    while [ -n "$pid" ] && [ "$pid" -gt 1 ] 2>/dev/null; do
        case "$held" in *" $pid "*) return 0 ;; esac
        pid="$(ps -o ppid= -p "$pid" 2>/dev/null | tr -d ' ' || true)"
    done
    return 1
}

# Starts a helper that locks slot file $1 and holds it until it is stopped or
# this script is gone; returns once the helper has the lock or has failed.
take_slot() {
    local file="$1" ready="$2" gate="$$" lane="$3" stage="$4"
    rm -f "$ready"
    (
        exec 9>>"$file"
        flock -n 9 || exit 1
        printf 'pid %s, %s lane, %s, in %s, since %s epoch %s\n' "$gate" "$lane" "$stage" "$(pwd)" "$(date '+%H:%M:%S')" "$(date +%s)" > "$file"
        : > "$ready"
        while kill -0 "$gate" 2>/dev/null; do sleep "$SLOT_POLL_SECS" 9>&-; done
    ) 9>&- &
    slot_holder_pid=$!
    while kill -0 "$slot_holder_pid" 2>/dev/null && [ ! -e "$ready" ]; do
        sleep 0.05
    done
    if [ -e "$ready" ]; then
        rm -f "$ready"
        return 0
    fi
    wait "$slot_holder_pid" 2>/dev/null || true
    slot_holder_pid=""
    return 1
}

gate_slot_acquire() {
    local stage="$1" slots dir lane key mine waiting_since i first others
    slots="$(gate_slot_count)" || exit 1
    [ "$slots" != off ] || return 0
    [ -z "${RWV_GATE_SLOT_HELD:-}" ] || return 0
    if ! command -v flock >/dev/null 2>&1; then
        printf 'gate slots: flock is not on PATH, so this run is not queued behind other gates on this host\n'
        return 0
    fi
    dir="${RWV_GATE_SLOT_DIR:-/tmp/rwv-gate-slots-$(id -u)}"
    mkdir -p "$dir/slots" "$dir/waiting"
    if ancestor_holds_slot "$dir"; then
        export RWV_GATE_SLOT_HELD=1
        return 0
    fi
    lane="$(gate_lane)" || exit 1
    case "$lane" in landing) key=0 ;; short) key=1 ;; seat) key=2 ;; *) key=3 ;; esac
    mine="$key-$(date +%s)-$(printf '%08d' "$$")-$stage"
    slot_waiter_file="$dir/waiting/$mine"
    printf '%s\n' "$$" > "$dir/.waiting.$$"
    mv "$dir/.waiting.$$" "$slot_waiter_file"
    waiting_since=$SECONDS
    local reported=-$SLOT_REPORT_SECS
    while :; do
        kill -0 "${RWV_GATE_WATCHED:-$$}" 2>/dev/null || exit 143
        mkdir -p "$dir/slots" "$dir/waiting"
        [ -e "$slot_waiter_file" ] || printf '%s\n' "$$" > "$slot_waiter_file"
        first=""
        for others in "$dir"/waiting/*; do
            [ -e "$others" ] || continue
            if ! kill -0 "$(cat "$others" 2>/dev/null)" 2>/dev/null; then
                rm -f "$others"
                continue
            fi
            [ -n "$first" ] || first="$others"
        done
        if [ "$first" = "$slot_waiter_file" ]; then
            i=0
            while [ "$i" -lt "$slots" ]; do
                if take_slot "$dir/slots/$i" "$dir/.ready.$$" "$lane" "$stage"; then
                    rm -f "$slot_waiter_file"
                    slot_waiter_file=""
                    export RWV_GATE_SLOT_HELD=1
                    printf '%s' "$stage" > "$RWV_GATE_STAGE_FILE"
                    printf 'gate slots: %s took slot %s of %s after %ss in the %s lane\n' "$stage" "$i" "$slots" "$((SECONDS - waiting_since))" "$lane"
                    return 0
                fi
                i=$((i + 1))
            done
        fi
        if [ $((SECONDS - reported)) -ge "$SLOT_REPORT_SECS" ]; then
            printf 'queued for a gate slot before %s (%s lane, %s slots); held by:\n' "$stage" "$lane" "$slots" > "$RWV_GATE_STAGE_FILE"
            cat "$RWV_GATE_STAGE_FILE"
            slot_holders "$dir"
            reported=$SECONDS
        fi
        sleep "$SLOT_POLL_SECS"
    done
}

gate_slot_release() {
    [ -z "$slot_holder_pid" ] || kill "$slot_holder_pid" 2>/dev/null || true
    [ -z "$slot_holder_pid" ] || wait "$slot_holder_pid" 2>/dev/null || true
    slot_holder_pid=""
    unset RWV_GATE_SLOT_HELD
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
    # table in src/diagnosis.rs, and the entries of
    # docs/reference/doctor-findings.md that table shares with a finding,
    # and docs/internals/refusal-census.tsv from the refusal sites in src/
    # and the tests that read them.
    # A pass says only that the paths below match what the generator
    # currently produces from current inputs — nothing about a hand edit
    # anywhere else, and nothing about one made inside them, since
    # regeneration already overwrote it before this diff ran.
    # Release with the test stages' features, so the generator reuses the
    # build they made rather than compiling the library a second time.
    cargo run --release --features test-pause --quiet --example generate-explain
    git diff --exit-code -- docs/reference/explain/ docs/reference/schemas/ docs/reference/prime/ docs/reference/refusals.md docs/reference/doctor-findings.md docs/internals/refusal-census.tsv || {
        status=$?
        printf 'explain artifacts changed by regeneration — commit them (this check compares the regenerated docs/reference/explain, docs/reference/schemas, docs/reference/prime, docs/reference/refusals.md, docs/reference/doctor-findings.md and docs/internals/refusal-census.tsv against the index; it does not inspect files the generator does not write; an entry of doctor-findings.md that the state-to-choices table generates is changed in the table, not in the page)\n' >&2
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

if run_stage test; then
    gate_slot_acquire test
    # --no-fail-fast: without it cargo stops at the first failing binary and
    # every later one goes unrun rather than green — this is what makes the
    # red list a list.
    if [ -z "$test_shard" ]; then
        header "cargo test --release --no-fail-fast --features test-pause"
        with_symlinked_tmpdir cargo test --release --no-fail-fast --features test-pause
    else
        header "cargo test --release --no-fail-fast --features test-pause (shard $test_shard)"
        with_symlinked_tmpdir "$SHARD_SCRIPT" "$test_shard" --release --no-fail-fast --features test-pause
    fi
    gate_slot_release
fi

if run_stage test-ambient-autocrlf; then
    gate_slot_acquire test-ambient-autocrlf
    header "cargo test --release --no-fail-fast --features test-pause (ambient core.autocrlf=true, as Git for Windows installs it)${test_shard:+ (shard $test_shard)}"
    # GIT_CONFIG_SYSTEM, not GIT_CONFIG_GLOBAL: the system tier is where Git
    # for Windows' installer sets it, below anyone's identity rather than in
    # place of it, so a test that sandboxes its own HOME for an identity or a
    # line-ending matrix of its own keeps both, as it would on Windows.
    ambient_config="$(mktemp)"
    printf '[core]\n\tautocrlf = true\n' > "$ambient_config"
    ambient_status=0
    if [ -z "$test_shard" ]; then
        with_symlinked_tmpdir env GIT_CONFIG_SYSTEM="$ambient_config" cargo test --release --no-fail-fast --features test-pause || ambient_status=$?
    else
        with_symlinked_tmpdir env GIT_CONFIG_SYSTEM="$ambient_config" "$SHARD_SCRIPT" "$test_shard" --release --no-fail-fast --features test-pause || ambient_status=$?
    fi
    rm -f "$ambient_config"
    [ "$ambient_status" -eq 0 ] || exit "$ambient_status"
    gate_slot_release
fi

if run_stage no-test-pause; then
    header "cargo test --no-fail-fast --test test_pause_build -- --include-ignored (built as releases build it: without test-pause)"
    # No feature flags, as releases build. Debug, not the test stages' release
    # profile: whether the pause is compiled in turns on the features, never
    # on the profile, and the debug build compiles faster.
    with_symlinked_tmpdir cargo test --no-fail-fast --test test_pause_build -- --include-ignored
fi

if run_stage test-inner; then
    gate_slot_acquire test-inner
    if [ -n "$test_shard" ]; then
        printf 'test-inner does not take --test-shard\n' >&2
        exit 1
    fi
    inner_binaries=()
    for inner_dir in tests/*/; do
        inner_name="$(basename "$inner_dir")"
        [ -f "$inner_dir/main.rs" ] || continue
        is_one_of "$inner_name" "${INNER_EXCLUDED_BINARIES[@]}" || inner_binaries+=(--test "$inner_name")
    done
    header "cargo test --release --no-fail-fast --features test-pause --lib --bins ${inner_binaries[*]} (inner: without the $(join_by_comma "${INNER_EXCLUDED_BINARIES[@]}") binaries)"
    with_symlinked_tmpdir cargo test --release --no-fail-fast --features test-pause --lib --bins "${inner_binaries[@]}"
    gate_slot_release
fi

if run_stage kill-matrix; then
    gate_slot_acquire kill-matrix
    header "cargo test --release --no-fail-fast --features test-pause --test kill_matrix (every cell)"
    with_symlinked_tmpdir env RWV_KILL_MATRIX=run cargo test --release --no-fail-fast --features test-pause --test kill_matrix
    gate_slot_release
fi

if run_stage tool-matrix; then
    gate_slot_acquire tool-matrix
    header "cargo test --release --no-fail-fast --features test-pause --test tool_matrix (every row)"
    with_symlinked_tmpdir env RWV_TOOL_MATRIX=run cargo test --release --no-fail-fast --features test-pause --test tool_matrix
    gate_slot_release
fi

if run_stage windows-wine; then
    header "test suite under Wine as x86_64-pc-windows-gnu binaries"
    "$(dirname "$0")/windows-wine.sh"
fi

if run_stage git-floor; then
    gate_slot_acquire git-floor
    header "cargo test --release --no-fail-fast --features test-pause (against the oldest git rwv runs on)${test_shard:+ (shard $test_shard)}"
    floor_bin="$("$(dirname "$0")/git-floor.sh")"
    floor_release="$("$(dirname "$0")/git-floor.sh" --print-release)"
    found="$(PATH="$floor_bin:$PATH" git version)"
    if [ "$found" != "git version $floor_release" ]; then
        printf 'git-floor: PATH resolves %s, not git %s\n' "$found" "$floor_release" >&2
        exit 1
    fi
    printf '%s from %s\n' "$found" "$floor_bin"
    if [ -z "$test_shard" ]; then
        with_symlinked_tmpdir env PATH="$floor_bin:$PATH" cargo test --release --no-fail-fast --features test-pause
    else
        with_symlinked_tmpdir env PATH="$floor_bin:$PATH" "$SHARD_SCRIPT" "$test_shard" --release --no-fail-fast --features test-pause
    fi
    gate_slot_release
fi

if run_stage model-check; then
    gate_slot_acquire model-check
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
    gate_slot_release
fi

if run_stage book; then
    header "book: scripts/build-book.sh's tests, the published book's build among them"
    cargo test --release --no-fail-fast --features test-pause --test source -- book_build_test:: --ignored
fi

ran_stages=()
for s in "${KNOWN_STAGES[@]}"; do
    if run_stage "$s"; then
        ran_stages+=("$s")
    fi
done

if [ -z "$test_shard" ] && [ "${ran_stages[*]}" = "${ALL_STAGES[*]}" ]; then
    printf '\nAll checks passed.\n'
else
    printf '\nAll checks passed (%s%s%sstages: %s).\n' "${tier:+tier: $tier; }" "${reused_sha:+the suite result of $reused_sha is reused, not rerun; }" "${test_shard:+test-shard: $test_shard; }" "$(join_by_comma "${ran_stages[@]}")"
fi
