#!/usr/bin/env bash
# The test kinds are the profiles of .config/nextest.toml named
# kind-<kind>, each selecting its tests with its default-filter, written as
# one single-quoted line.
#
# Usage: scripts/test-kinds.sh --check [<cargo nextest list argument>...]
#        scripts/test-kinds.sh --filter <kind>[,<kind>...]
#
# --check lists every test of the suite, ignored ones included, and each
# kind's tests through its profile, and fails on a test in no kind, a test in
# two, a kind that selects nothing, an empty suite, or a kind whose filterset
# this script reads differently from nextest. The arguments after --check go
# to each `cargo nextest list`, so a gate lists the build it runs.
#
# --filter prints the filterset selecting the named kinds, for
# `cargo nextest run -E`.
set -euo pipefail
export LC_ALL=C

cd "$(dirname "$0")/.."
config=".config/nextest.toml"

usage() {
    printf 'usage: scripts/test-kinds.sh --check [<cargo nextest list argument>...]\n       scripts/test-kinds.sh --filter <kind>[,<kind>...]\n' >&2
    exit 1
}

kinds() {
    sed -n 's/^\[profile\.kind-\([a-z0-9_-]*\)\][[:space:]]*$/\1/p' "$config"
}

filter_of() {
    local selector
    selector="$(awk -v want="[profile.kind-$1]" '
        /^[[:space:]]*\[/ { inside = ($0 == want); next }
        inside && /^default-filter = '\''.*'\''[[:space:]]*$/ {
            line = $0
            sub(/^default-filter = '\''/, "", line)
            sub(/'\''[[:space:]]*$/, "", line)
            print line
        }
    ' "$config")"
    if [ -z "$selector" ] || [ "$(printf '%s\n' "$selector" | wc -l)" -ne 1 ]; then
        printf 'test-kinds: [profile.kind-%s] in %s has no single default-filter = '"'"'<filterset>'"'"' line\n' "$1" "$config" >&2
        exit 1
    fi
    printf '%s\n' "$selector"
}

all_kinds() {
    local found
    found="$(kinds)"
    if [ -z "$found" ]; then
        printf 'test-kinds: %s declares no [profile.kind-<kind>]\n' "$config" >&2
        exit 1
    fi
    printf '%s\n' "$found"
}

[ "$#" -ge 1 ] || usage
mode="$1"
shift

if [ "$mode" = --filter ]; then
    [ "$#" -eq 1 ] && [ -n "$1" ] || usage
    known="$(all_kinds)"
    union=""
    IFS=',' read -ra wanted <<< "$1"
    for kind in "${wanted[@]}"; do
        if ! grep -qx -- "$kind" <<< "$known"; then
            printf 'test-kinds: no kind %s (kinds: %s)\n' "$kind" "$(printf '%s\n' "$known" | paste -sd, -)" >&2
            exit 1
        fi
        selector="$(filter_of "$kind")"
        union="${union:+$union | }($selector)"
    done
    printf '%s\n' "$union"
    exit 0
fi

[ "$mode" = --check ] || usage

list=(cargo nextest list --config-file "$config" --run-ignored all --message-format oneline)
whole=("${list[@]}" --ignore-default-filter)
work="$(mktemp -d "${TMPDIR:-/tmp}/rwv-test-kinds.XXXXXX")"
trap 'rm -rf "$work"' EXIT

"${whole[@]}" "$@" | sort -u > "$work/all"
total="$(wc -l < "$work/all" | tr -d ' ')"
if [ "$total" -eq 0 ]; then
    printf 'test-kinds: `cargo nextest list` named no test, so no kind can be checked\n' >&2
    exit 1
fi

: > "$work/kinded"
union_args=()
counts=""
kind_list="$(all_kinds)"
for kind in $kind_list; do
    selector="$(filter_of "$kind")"
    union_args+=(-E "$selector")
    "${list[@]}" --profile "kind-$kind" "$@" > "$work/kind"
    in_kind="$(sort -u "$work/kind" | wc -l | tr -d ' ')"
    if [ "$in_kind" -eq 0 ]; then
        printf 'test-kinds: kind %s selects no test; its default-filter in %s matches nothing\n' "$kind" "$config" >&2
        exit 1
    fi
    sort -u "$work/kind" | awk -v kind="$kind" '{ print $0 "\t" kind }' >> "$work/kinded"
    counts="${counts:+$counts, }$kind $in_kind"
done

status=0
cut -f1 "$work/kinded" | sort -u > "$work/classified"
comm -23 "$work/all" "$work/classified" > "$work/unclassified"
if [ -s "$work/unclassified" ]; then
    printf 'test-kinds: %s tests are in no kind; add their binary or module to a kind'"'"'s default-filter in %s:\n' "$(wc -l < "$work/unclassified" | tr -d ' ')" "$config" >&2
    sed 's/^/  /' "$work/unclassified" >&2
    status=1
fi
sort "$work/kinded" | awk -F'\t' '
    $1 == test { kinds = kinds ", " $2; n++; next }
    { if (n > 1) print "  " test " (" kinds ")"; test = $1; kinds = $2; n = 1 }
    END { if (n > 1) print "  " test " (" kinds ")" }
' > "$work/overlap"
if [ -s "$work/overlap" ]; then
    printf 'test-kinds: %s tests are in more than one kind; narrow the default-filters in %s so each is in one:\n' "$(wc -l < "$work/overlap" | tr -d ' ')" "$config" >&2
    cat "$work/overlap" >&2
    status=1
fi
"${whole[@]}" "${union_args[@]}" "$@" | sort -u > "$work/union"
if ! cmp -s "$work/union" "$work/classified"; then
    printf 'test-kinds: the default-filters as this script reads them from %s select other tests than nextest'"'"'s own reading of the kind profiles; write each as one single-quoted line\n' "$config" >&2
    status=1
fi
[ "$status" -eq 0 ] || exit "$status"
printf 'test-kinds: each of %s tests is in exactly one kind: %s\n' "$total" "$counts"
