#!/usr/bin/env bash
# Time chonker's main code paths with hyperfine.
# Usage: bench.sh [warm|cold] [DIR]
#   cold   drop the kernel's caches before each run (needs sudo)
#   BENCH_RUNS=n   runs per command, 5 by default (3 when cold)
set -euo pipefail

mode=${1:-warm}
dir=${2:-/usr}
bin=./target/release/chonker
out=target/bench
mkdir -p "$out"

# Keep the user's own cache and history out of it.
XDG_CACHE_HOME=$(mktemp -d)
export XDG_CACHE_HOME XDG_DATA_HOME=$XDG_CACHE_HOME
trap 'rm -rf "$XDG_CACHE_HOME"' EXIT
saved=$XDG_CACHE_HOME/saved.db

if [[ $mode == cold ]]; then
  sudo -v
  how=(--runs "${BENCH_RUNS:-3}" --prepare 'bash scripts/dropcaches.sh')
else
  how=(--runs "${BENCH_RUNS:-5}" --warmup 1)
fi

# Fills the cache and the saved scan that some of the commands below read. It fails, as they do, when
# DIR has folders that can't be read; hence -i.
$bin "$dir" --force --save "$saved" >/dev/null || true

hyperfine -i "${how[@]}" --export-markdown "$out/$mode.md" \
  -n "scan from scratch" "$bin '$dir' --force --no-index" \
  -n "rescan, reusing the cache" "$bin '$dir' --force" \
  -n "print the cached scan" "$bin '$dir'" \
  -n "print a saved scan" "$bin --open $saved" \
  -n "scan and save" "$bin '$dir' --force --no-index --save $saved" \
  -n "whole-filesystem total" "$bin '$dir' --total" \
  -n "apparent sizes" "$bin '$dir' --force --no-index --apparent"

cores=$(nproc)
hyperfine -i "${how[@]}" --export-markdown "$out/$mode-threads.md" \
  -L threads "$((cores / 2 > 0 ? cores / 2 : 1)),$cores,$((cores * 2))" \
  "$bin '$dir' --force --no-index -j {threads}"

echo "saved to $out/$mode.md and $out/$mode-threads.md"
