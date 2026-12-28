#!/usr/bin/env bash
# Notes of the kinds a commit's tree has passed, kept in the clone's common git
# dir: gate-passed/<tree>/<kind>, one file each.
#
#   gate-notes.sh record --run=<text> --toolchain=<version|pinned> [--system=<name>]
#                        [--exit=<status>] [--commit=<rev>] [--repo=<dir>] < run output
#   gate-notes.sh passed [--system=<name>] [--commit=<rev>] [--repo=<dir>] <kind>...
#
# record reads the "passed-kind: <kind>" lines of a run's output and notes each
# for the tree of --commit (default HEAD). Nothing is noted for a run that was
# ended (an --exit other than 0 or 1), nor, with no --commit, where tracked files
# differ from HEAD. A caller that ran a shard, a --deselect or a tier does not
# call it. --toolchain=pinned says the run used the tree's own pin.
#
# passed prints "<kind> <system> <run> <time>" for each given kind whose note
# counts for the asking system, and nothing else. A note counts when it is of
# this script's version, of the toolchain the tree pins, and either for a kind
# that does not depend on the machine or, for unit, made on the asking system or
# (asking from darwin) on the VM. Every failure to read a note is no pass, and
# neither command ever fails.
#
# Bump VERSION when what a pass means changes.
VERSION=1

local_system() {
    case "$(uname -s)" in
        Darwin) echo darwin ;;
        Linux) echo linux ;;
        *) uname -s | tr 'A-Z' 'a-z' ;;
    esac
}

pin_of() {
    git -C "$repo" show "$1:rust-toolchain.toml" 2>/dev/null |
        sed -n 's/^channel *= *"\([^"]*\)".*/\1/p' | head -1
}

command=${1:-}
shift || true
run= toolchain= system= status=0 commit= repo=.
kinds=()
for arg in "$@"; do
    case "$arg" in
        --run=*) run=${arg#--run=} ;;
        --toolchain=*) toolchain=${arg#--toolchain=} ;;
        --system=*) system=${arg#--system=} ;;
        --exit=*) status=${arg#--exit=} ;;
        --commit=*) commit=${arg#--commit=} ;;
        --repo=*) repo=${arg#--repo=} ;;
        --*) exit 0 ;;
        *) kinds+=("$arg") ;;
    esac
done
[ -n "$system" ] || system=$(local_system)

dir=$(git -C "$repo" rev-parse --path-format=absolute --git-common-dir 2>/dev/null) || exit 0
dir=$dir/gate-passed
explicit=${commit:+1}
commit=$(git -C "$repo" rev-parse --verify --quiet "${commit:-HEAD}^{commit}") || exit 0
tree=$(git -C "$repo" rev-parse --verify --quiet "$commit^{tree}") || exit 0
pin=$(pin_of "$commit")
[ -n "$pin" ] || exit 0

case "$command" in
record)
    case "$status" in 0 | 1) ;; *) exit 0 ;; esac
    if [ -z "$explicit" ] && ! git -C "$repo" diff --quiet HEAD -- 2>/dev/null; then exit 0; fi
    [ "$toolchain" != pinned ] || toolchain=$pin
    [ -n "$toolchain" ] && [ -n "$run" ] || exit 0
    run=$(printf '%s' "$run" | LC_ALL=C tr -c 'A-Za-z0-9 ._:/=,@-' '_')
    now=$(date -u +%Y-%m-%dT%H:%M:%SZ)
    while IFS= read -r line || [ -n "$line" ]; do
        line=${line%$'\r'}
        case "$line" in
            "passed-kind: "*) kind=${line#passed-kind: } ;;
            *) continue ;;
        esac
        case "$kind" in '' | *[!A-Za-z0-9-]*) continue ;; esac
        mkdir -p "$dir/$tree" 2>/dev/null || continue
        tmp=$(mktemp "$dir/$tree/.note.XXXXXX" 2>/dev/null) || continue
        printf 'version=%s\nsystem=%s\nrun=%s\ntime=%s\ntoolchain=%s\n' \
            "$VERSION" "$system" "$run" "$now" "$toolchain" > "$tmp" &&
            mv -f "$tmp" "$dir/$tree/$kind" || rm -f "$tmp"
    done
    ;;
passed)
    for kind in ${kinds[@]+"${kinds[@]}"}; do
        case "$kind" in '' | *[!A-Za-z0-9-]*) continue ;; esac
        note=$dir/$tree/$kind
        [ -f "$note" ] || continue
        field() { sed -n "s/^$1=//p" "$note" 2>/dev/null | head -1; }
        [ "$(field version)" = "$VERSION" ] || continue
        [ "$(field toolchain)" = "$pin" ] || continue
        made=$(field system)
        if [ "$kind" = unit ]; then
            [ "$made" = "$system" ] || { [ "$system" = darwin ] && [ "$made" = vm ]; } || continue
        fi
        printf '%s %s %s %s\n' "$kind" "$made" "$(field run | tr ' ' '_')" "$(field time)"
    done
    ;;
esac
exit 0
