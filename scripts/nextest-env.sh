#!/bin/sh
# nextest's run-wrapper (.config/nextest.toml): runs one test binary with the
# machine's git configuration removed from its environment. HOME and
# XDG_CONFIG_HOME are a home of its own holding the fixed test identity, and
# every GIT_* and JJ_* variable is dropped, so a test and any hook the library
# starts in its process read nothing the person running nextest exported.
# GIT_CONFIG_GLOBAL is the home's own file, so git's global config is the
# fixed one however the caller set it. The one exception is the system tier:
# a gate stage that runs the suite under an ambient system config names the
# file in RWV_GATE_AMBIENT_GIT_CONFIG, which only that stage sets, and the
# test reads it as GIT_CONFIG_SYSTEM. An exported GIT_CONFIG_SYSTEM never does.
set -u

home="$(mktemp -d "${TMPDIR:-/tmp}/rwv-nextest-home.XXXXXX")" || exit 1
trap 'rm -rf "$home"' EXIT
trap 'exit 143' TERM INT HUP
mkdir -p "$home/.config"
printf '[user]\n\tname = rwv test\n\temail = test@rwv.invalid\n' >"$home/.gitconfig"

for name in $(env | sed -n -E 's/^((GIT|JJ)_[A-Za-z0-9_]*)=.*/\1/p'); do
    unset "$name"
done
if [ -n "${RWV_GATE_AMBIENT_GIT_CONFIG:-}" ]; then
    GIT_CONFIG_SYSTEM="$RWV_GATE_AMBIENT_GIT_CONFIG"
    export GIT_CONFIG_SYSTEM
fi
HOME="$home" XDG_CONFIG_HOME="$home/.config" GIT_CONFIG_GLOBAL="$home/.gitconfig" "$@"
