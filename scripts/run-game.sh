#!/bin/sh
# Runs the title once under a victory.exe for a fixed time, then stops it and
# keeps the log. One title at a time per machine: concurrent runs (several
# agents or people sharing a PC) wait for a lock. When the time is up it
# ends EVERY process of that executable's name on the machine, so a
# `translate` or `precompile` running beside the title is ended too.
#
# usage: scripts/run-game.sh <victory.exe> <run name> <seconds>
#
# Environment:
#   VICTORY_GAME_DIR   the folder holding the title's executable (required)
#   VICTORY_GAME_EXE   its file name (default game_scarlett_master.exe)
#   VICTORY_RUNS_DIR   where logs and the lock go (default $TEMP/victory-runs);
#                      must be outside the repository (docs/asset-policy.md)
#   any other VICTORY_* variable passes through to the run
#
# The log is <runs dir>/<run name>.txt (colour codes stripped); the last
# frame-rate lines are printed at the end.
set -u
exe=$1 name=$2 seconds=$3
: "${VICTORY_GAME_DIR:?set VICTORY_GAME_DIR to the title's folder}"
runs=${VICTORY_RUNS_DIR:-${TEMP:-/tmp}/victory-runs}
mkdir -p "$runs"
lock=$runs/game.lock
until mkdir "$lock" 2>/dev/null; do sleep 5; done
trap 'rmdir "$lock"' EXIT
export VICTORY_GAME_DIR
timeout "$seconds" "$exe" run "$VICTORY_GAME_DIR/${VICTORY_GAME_EXE:-game_scarlett_master.exe}" --execute \
    > "$runs/$name.raw" 2>&1
echo "exit $?"
taskkill //F //IM "$(basename "$exe")" >/dev/null 2>&1
sed 's/\x1b\[[0-9;]*m//g' "$runs/$name.raw" > "$runs/$name.txt" && rm -f "$runs/$name.raw"
grep -E "fps,|ERROR|device removed" "$runs/$name.txt" | cut -c12-230 | tail -12
