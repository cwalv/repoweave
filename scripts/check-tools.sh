#!/bin/sh
# Names every program the suite starts by name that is not on PATH, together,
# before any test runs.
#
# Usage: scripts/check-tools.sh <scope>...
#
# Reads tests/required-tools.tsv and checks the rows whose scope is one of the
# arguments. Exits 1 with one line naming all that are missing.
set -eu

cd "${0%/*}/.."
list=tests/required-tools.tsv

case "$(uname -s 2>/dev/null || :)" in
    MINGW* | MSYS* | CYGWIN*) host=windows ;;
    *) host=unix ;;
esac

missing=
while IFS='	' read -r tool scope platform; do
    case "$tool" in '' | '#'*) continue ;; esac
    case " $* " in *" $scope "*) ;; *) continue ;; esac
    if [ "$platform" = unix ] && [ "$host" = windows ]; then
        continue
    fi
    if ! command -v "$tool" >/dev/null 2>&1; then
        missing="$missing $tool"
    fi
done <"$list"

if [ -n "$missing" ]; then
    printf 'check-tools: not on PATH:%s (the suite starts them by name; see %s)\n' "$missing" "$list" >&2
    exit 1
fi
