#!/usr/bin/env bash
# Runs a command with TMPDIR on a small case-sensitive APFS disk, made for the
# run and detached after it, so that tests which ask their disk whether it
# folds case answer the other way on a Mac. macOS only.
#
# usage: case-sensitive-disk.sh <image-dir> <command> [args...]
#        case-sensitive-disk.sh /tmp scripts/jj-suite.sh --lib -- jj::names_tests
#
# The disk image is kept in <image-dir> while the command runs. The mount point
# is a new directory under TMPDIR, which must be outside every weave. The exit
# status is the command's, or 1 where the disk would not detach.
set -euo pipefail
[ $# -gt 1 ] || { sed -n '2,11p' "$0"; exit 2; }
[ "$(uname -s)" = Darwin ] || { echo "case-sensitive-disk.sh: this host is not a Mac" >&2; exit 2; }
images="$(cd "$1" && pwd -P)"
shift
image="$images/rwv-case-disk.$$.sparseimage"
attached="$images/rwv-case-disk.$$.attached"
mount_point="$(cd "$(mktemp -d "${TMPDIR:-/tmp}/rwv-case-disk.XXXXXX")" && pwd -P)"
cleanup() {
  status=$?
  trap - EXIT
  trap '' INT TERM
  device="$(awk '/^\/dev\// { print $1; exit }' "$attached" 2>/dev/null || true)"
  if [ -n "$device" ]; then
    for _ in 1 2 3 4 5 6 7 8 9 10; do
      if hdiutil detach "$device" >/dev/null 2>&1; then
        device=""
        break
      fi
      sleep 2
    done
  fi
  if [ -n "$device" ]; then
    echo "case-sensitive-disk.sh: $device is still attached at $mount_point; a process has a file open there" >&2
    exit 1
  fi
  rmdir "$mount_point"
  rm -f "$image" "$attached"
  exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
hdiutil create -quiet -size 1g -type SPARSE -fs 'Case-sensitive APFS' -volname rwv-case "$image"
hdiutil attach -nobrowse -mountpoint "$mount_point" "$image" > "$attached"
mkdir "$mount_point/probe"
touch "$mount_point/probe/a" "$mount_point/probe/A"
if [ "$(ls "$mount_point/probe" | wc -l)" -ne 2 ]; then
  echo "case-sensitive-disk.sh: the disk at $mount_point folds case" >&2
  exit 1
fi
echo "case-sensitive-disk.sh: a case-sensitive disk is at $mount_point"
TMPDIR="$mount_point" "$@"
