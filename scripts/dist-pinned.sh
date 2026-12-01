#!/usr/bin/env bash
# Fetches the cargo-dist release dist-workspace.toml pins and prints the
# directory holding its `dist`, for ci-local.sh's dist stage.
#
# The release is `cargo-dist-version` in dist-workspace.toml, read from there
# rather than written here; `--print-version` prints it and fetches nothing.
#
# The binary is cached under $RWV_DIST_CACHE (default
# ${XDG_CACHE_HOME:-$HOME/.cache}/rwv/dist), outside the repository, one
# directory per release. It is downloaded from the release's GitHub assets and
# checked against the `.sha256` published beside it. Nothing outside the cache
# directory is written; the dist it fetches is never installed on PATH.
# Linux and macOS on x86_64 and aarch64 only.

set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"

pinned_version() {
    local version
    version="$(sed -n 's/^cargo-dist-version = "\([0-9][0-9.]*\)"$/\1/p' "$repo_root/dist-workspace.toml")"
    if [ -z "$version" ] || [ "$(printf '%s\n' "$version" | wc -l)" -ne 1 ]; then
        printf 'dist: dist-workspace.toml declares no single `cargo-dist-version = "<major>.<minor>.<patch>"`\n' >&2
        exit 1
    fi
    printf '%s\n' "$version"
}

version="$(pinned_version)"
if [ "${1:-}" = "--print-version" ]; then
    printf '%s\n' "$version"
    exit 0
fi
if [ "$#" -ne 0 ]; then
    printf 'usage: %s [--print-version]\n' "$0" >&2
    exit 1
fi

cache="${RWV_DIST_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/rwv/dist}"
prefix="$cache/$version"
if [ -x "$prefix/dist" ] && [ "$("$prefix/dist" --version)" = "cargo-dist $version" ]; then
    printf '%s\n' "$prefix"
    exit 0
fi

case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) triple=x86_64-unknown-linux-gnu ;;
    Linux-aarch64 | Linux-arm64) triple=aarch64-unknown-linux-gnu ;;
    Darwin-x86_64) triple=x86_64-apple-darwin ;;
    Darwin-arm64 | Darwin-aarch64) triple=aarch64-apple-darwin ;;
    *)
        printf 'dist: no cargo-dist %s release is fetched for %s %s\n' "$version" "$(uname -s)" "$(uname -m)" >&2
        exit 1
        ;;
esac

for tool in curl tar xz; do
    command -v "$tool" >/dev/null 2>&1 || {
        printf 'dist: fetching cargo-dist %s needs `%s`, which is not on PATH\n' "$version" "$tool" >&2
        exit 1
    }
done
if command -v sha256sum >/dev/null 2>&1; then
    check=(sha256sum --check --quiet)
elif command -v shasum >/dev/null 2>&1; then
    check=(shasum -a 256 --check --quiet)
else
    printf 'dist: fetching cargo-dist %s needs `sha256sum` or `shasum`, neither is on PATH\n' "$version" >&2
    exit 1
fi

archive="cargo-dist-$triple.tar.xz"
url="https://github.com/axodotdev/cargo-dist/releases/download/v$version/$archive"
work="$(mktemp -d "${TMPDIR:-/tmp}/rwv-dist.XXXXXX")"
trap 'rm -rf "$work"' EXIT

printf 'dist: fetching cargo-dist %s into %s\n' "$version" "$prefix" >&2
curl -fsSL -o "$work/$archive" "$url"
curl -fsSL -o "$work/$archive.sha256" "$url.sha256"
(cd "$work" && "${check[@]}" "$archive.sha256")

mkdir "$work/src"
tar -xJf "$work/$archive" -C "$work/src" --strip-components=1
rm -rf "$prefix"
mkdir -p "$prefix"
cp "$work/src/dist" "$prefix/dist"
[ "$("$prefix/dist" --version)" = "cargo-dist $version" ] || {
    printf 'dist: the dist fetched into %s does not report cargo-dist %s\n' "$prefix" "$version" >&2
    exit 1
}
printf '%s\n' "$prefix"
