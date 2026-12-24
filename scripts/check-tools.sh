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

# A program a test starts by name must be a file on PATH: `command -v` also
# answers for a shell builtin, which no spawn finds.
on_path() {
    old_ifs=$IFS
    IFS=:
    for dir in $PATH; do
        if [ -f "${dir:-.}/$1" ] && [ -x "${dir:-.}/$1" ]; then
            IFS=$old_ifs
            return 0
        fi
    done
    IFS=$old_ifs
    return 1
}

missing=
while IFS='	' read -r tool scope platform; do
    case "$tool" in '' | '#'*) continue ;; esac
    case " $* " in *" $scope "*) ;; *) continue ;; esac
    if [ "$platform" = unix ] && [ "$host" = windows ]; then
        continue
    fi
    if ! on_path "$tool"; then
        missing="$missing $tool"
    fi
done <"$list"

if [ -n "$missing" ]; then
    printf 'check-tools: not on PATH:%s (the suite starts them by name; see %s)\n' "$missing" "$list" >&2
    exit 1
fi
