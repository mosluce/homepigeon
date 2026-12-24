#!/usr/bin/env bash
# Starts, opens and ends the given program with a new data directory.
set -euo pipefail

program=$1
version=$2
dir=$(mktemp -d)
trap '"$program" --data-dir "$dir/data" stop >/dev/null 2>&1 || true' EXIT

[ "$("$program" --version | tr -d '\r')" = "homepigeon $version" ]
"$program" --data-dir "$dir/data" run >"$dir/output" 2>&1 &
for _ in $(seq 60); do
  [ -f "$dir/data/console.json" ] && break
  sleep 0.5
done
# Not through a pipe, which `grep -q` closes before everything is written.
link=$("$program" --data-dir "$dir/data" open --print) || { cat "$dir/output"; exit 1; }
[[ $link == *"/login?link="* ]]
"$program" --data-dir "$dir/data" stop
wait
echo "ok: $program $version"
