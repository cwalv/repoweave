#!/usr/bin/env bash
# Writes tests/stop-kinds.tsv from a census: for each kind of stop the scenario
# binary's scenarios reach, the first test and scenario, by name, that reach
# it. The gate's stop-kinds stage crosses those stops and no others, so the
# same stop of each kind is crossed in every run. tests/common/scenario_stops.rs
# says how a stop's kind is told apart.
#
# Usage: scripts/stop-kinds.sh <census-dir>
#
# The census is what a run of the scenario binary with RWV_STOP_CENSUS set
# leaves in that directory. The gate's stop-crossing stage takes one, runs
# this script over it and fails where the file it writes differs from the
# committed one; the file it left is the one to commit.
set -euo pipefail

if [ "$#" -ne 1 ] || [ "${1#-}" != "$1" ]; then
    sed -n '8p' "$0" >&2
    exit 2
fi
census="$1"

cd "$(dirname "$0")/.."
file=tests/stop-kinds.tsv

census_lines() {
    cat "$census"/*.tsv 2>/dev/null || true
}

if [ -z "$(census_lines)" ]; then
    printf 'stop-kinds: the census in %s records no stop\n' "$census" >&2
    exit 1
fi

{
    printf '# One stop of each kind, the first test and scenario by name that reach it.\n'
    printf '# Written by scripts/stop-kinds.sh; columns: kind, test, scenario.\n'
    census_lines | LC_ALL=C sort -u -t "$(printf '\t')" -k1,1 -k2,2 -k3,3 | awk -F '\t' '!seen[$1]++'
} > "$file"
printf 'stop-kinds: wrote %s\n' "$file"
