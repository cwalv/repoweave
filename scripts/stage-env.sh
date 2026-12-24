#!/usr/bin/env bash
# The environment a test stage starts from, for every script that runs the suite:
# source it, call `stage_env <dir>`, and start the command as
# `"${stage_cleared[@]}" <command>`. STAGE_ENV_ALLOWED is the whole list of
# variables that pass through; HOME is made fresh in <dir>/home with a fixed git
# identity. Sourced by ci-local.sh and jj-suite.sh.

STAGE_ENV_ALLOWED=(
    PATH TMPDIR RUST_TEST_THREADS LANG LC_ALL
    RUSTUP_TOOLCHAIN CARGO_TARGET_DIR CARGO_INCREMENTAL
    RWV_SCENARIO_MEMO_CHECK RWV_SCENARIO_COUNTS
    RUSTC_WRAPPER RWV_CACHE_BIN RWV_CACHE_TMPDIR SCCACHE_SERVER_PORT SCCACHE_SERVER_UDS
    SystemRoot SYSTEMDRIVE windir ComSpec PATHEXT TEMP TMP ProgramData ProgramFiles
)

stage_env() {
    local gate_home="$1/home" var
    mkdir -p "$gate_home/.config"
    printf '[user]\n\tname = rwv test\n\temail = test@rwv.invalid\n' >"$gate_home/.gitconfig"
    stage_cleared=(env -i)
    for var in "${STAGE_ENV_ALLOWED[@]}"; do
        [ -n "${!var+set}" ] && stage_cleared+=("$var=${!var}")
    done
    stage_cleared+=(
        "CARGO_HOME=${CARGO_HOME:-$HOME/.cargo}"
        "RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}"
        "HOME=$gate_home" "XDG_CONFIG_HOME=$gate_home/.config"
        "RWV_TEST_FSYNC=0"
    )
    case "$(uname -s)" in
        MINGW* | MSYS* | CYGWIN*)
            if command -v cygpath >/dev/null 2>&1; then
                gate_home="$(cygpath -w "$gate_home")"
            fi
            stage_cleared+=(
                "USERPROFILE=$gate_home"
                "APPDATA=$gate_home\\AppData\\Roaming"
                "LOCALAPPDATA=$gate_home\\AppData\\Local"
            )
            ;;
    esac
}
