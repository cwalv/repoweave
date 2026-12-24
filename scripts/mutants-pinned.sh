#!/usr/bin/env bash
# Prints the directory to put first on PATH so `cargo mutants` is the release
# .config/mutants-version pins, for mutants-on-diff.py; prints nothing where
# the cargo-mutants already on PATH is that release.
#
# `--print-version` prints the release and installs nothing.
#
# A missing or different cargo-mutants is built by `cargo install --locked
# --version` into $RWV_MUTANTS_CACHE (default
# ${XDG_CACHE_HOME:-$HOME/.cache}/rwv/mutants), one directory per release,
# outside the repository, from the crate checksummed by the registry. Nothing
# outside the cache directory is written.

set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"

version="$(sed -n 's/^\([0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*\)$/\1/p' "$repo_root/.config/mutants-version")"
if [ -z "$version" ] || [ "$(printf '%s\n' "$version" | wc -l)" -ne 1 ]; then
    printf 'mutants: .config/mutants-version holds no single `<major>.<minor>.<patch>`\n' >&2
    exit 1
fi
if [ "${1:-}" = "--print-version" ]; then
    printf '%s\n' "$version"
    exit 0
fi
if [ "$#" -ne 0 ]; then
    printf 'usage: %s [--print-version]\n' "$0" >&2
    exit 1
fi

reports_pin() {
    case "$("$1" mutants --version 2>/dev/null || true)" in
        "cargo-mutants $version" | "cargo-mutants $version "*) return 0 ;;
        *) return 1 ;;
    esac
}

if command -v cargo-mutants >/dev/null 2>&1 && reports_pin "$(command -v cargo-mutants)"; then
    exit 0
fi

cache="${RWV_MUTANTS_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/rwv/mutants}"
prefix="$cache/$version"
if [ -x "$prefix/bin/cargo-mutants" ] && reports_pin "$prefix/bin/cargo-mutants"; then
    printf '%s\n' "$prefix/bin"
    exit 0
fi

printf 'mutants: building cargo-mutants %s into %s\n' "$version" "$prefix" >&2
cargo install cargo-mutants --locked --version "$version" --root "$prefix" >&2
reports_pin "$prefix/bin/cargo-mutants" || {
    printf 'mutants: the cargo-mutants installed into %s does not report %s\n' "$prefix" "$version" >&2
    exit 1
}
printf '%s\n' "$prefix/bin"
