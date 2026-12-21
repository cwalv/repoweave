#!/usr/bin/env bash
# Prints the directory to put first on PATH so `cargo nextest` is the release
# .config/nextest.toml pins, for ci-local.sh's suite stages; prints nothing
# where the cargo-nextest already on PATH is that release.
#
# The release is `nextest-version` in .config/nextest.toml, read from there
# rather than written here; `--print-version` prints it and installs nothing.
#
# A missing or different cargo-nextest is built by `cargo install --locked
# --version` into $RWV_NEXTEST_CACHE (default
# ${XDG_CACHE_HOME:-$HOME/.cache}/rwv/nextest), one directory per release,
# outside the repository, from the crate checksummed by the registry. Nothing
# outside the cache directory is written.

set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"

version="$(sed -n 's/^nextest-version = "\([0-9][0-9.]*\)"$/\1/p' "$repo_root/.config/nextest.toml")"
if [ -z "$version" ] || [ "$(printf '%s\n' "$version" | wc -l)" -ne 1 ]; then
    printf 'nextest: .config/nextest.toml declares no single `nextest-version = "<major>.<minor>.<patch>"`\n' >&2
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
    case "$("$1" nextest --version 2>/dev/null || true)" in
        "cargo-nextest $version "* | "cargo-nextest $version") return 0 ;;
        *) return 1 ;;
    esac
}

if command -v cargo-nextest >/dev/null 2>&1 && reports_pin "$(command -v cargo-nextest)"; then
    exit 0
fi

cache="${RWV_NEXTEST_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/rwv/nextest}"
prefix="$cache/$version"
if [ -x "$prefix/bin/cargo-nextest" ] && reports_pin "$prefix/bin/cargo-nextest"; then
    printf '%s\n' "$prefix/bin"
    exit 0
fi

printf 'nextest: building cargo-nextest %s into %s\n' "$version" "$prefix" >&2
cargo install cargo-nextest --locked --version "$version" --root "$prefix" >&2
reports_pin "$prefix/bin/cargo-nextest" || {
    printf 'nextest: the cargo-nextest installed into %s does not report %s\n' "$prefix" "$version" >&2
    exit 1
}
printf '%s\n' "$prefix/bin"
