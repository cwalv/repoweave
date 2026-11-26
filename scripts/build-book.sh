#!/bin/sh
# Build the book at BOOK_ROOT (the directory holding book.toml; default: this
# repository) with the pinned mdbook and mdbook-mermaid, the pair pages.yml
# publishes with, into a scratch copy so the tree is left as it was.
#
# Usage: scripts/build-book.sh [BOOK_ROOT]
#        scripts/build-book.sh --install    (cargo install the pinned pair)
#
# mdbook exits 0 over a broken include or link and only logs it, so the run
# fails on any log line that is not an INFO line. The one line allowed is the
# preprocessor-protocol notice mdbook-mermaid 0.17.0 prints under mdbook
# 0.5.3: it was built against mdbook 0.5.0, and the pair is the verified one.

set -eu

MDBOOK_VERSION="0.5.3"
MERMAID_VERSION="0.17.0"
ALLOWED="Warning: The mdbook-mermaid preprocessor was built against version 0.5.0 of mdbook, but we're being called from version ${MDBOOK_VERSION}"

if [ "${1:-}" = "--install" ]; then
    cargo install --locked --version "$MDBOOK_VERSION" mdbook
    cargo install --locked --version "$MERMAID_VERSION" mdbook-mermaid
    exit 0
fi

root="${1:-$(cd "$(dirname "$0")/.." && pwd)}"

have() {
    _got="$("$1" --version 2>/dev/null || true)"
    case "$_got" in
        *"$2") ;;
        *) printf 'build-book: need %s %s on PATH (cargo install --locked --version %s %s); found: %s\n' \
            "$1" "$2" "$2" "$1" "${_got:-none}" >&2
           exit 2 ;;
    esac
}
have mdbook "v${MDBOOK_VERSION}"
have mdbook-mermaid "${MERMAID_VERSION}"

scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
src="$(sed -n 's/^src *= *"\(.*\)"/\1/p' "$root/book.toml" | head -1)"
mkdir -p "$scratch/book"
cp "$root/book.toml" "$scratch/book/"
cp -R "$root/${src:-src}" "$scratch/book/"

mdbook-mermaid install "$scratch/book" > /dev/null 2>&1
if ! mdbook build "$scratch/book" --dest-dir "$scratch/out" > "$scratch/log" 2>&1; then
    cat "$scratch/log" >&2
    echo "build-book: mdbook build failed" >&2
    exit 1
fi
unexpected="$(grep -v '^ INFO ' "$scratch/log" | grep -v -x -F -e "$ALLOWED" || true)"
if [ -n "$unexpected" ]; then
    cat "$scratch/log" >&2
    echo "build-book: the build logged more than INFO lines:" >&2
    printf '%s\n' "$unexpected" >&2
    exit 1
fi
echo "build-book: the book builds with no warning"
