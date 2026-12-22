#!/usr/bin/env bash
# Where the time of a scan goes: the fastest of a few runs, for each fixture and DIR.
# Usage: bench-phases.sh [warm|cold] [DIR]
#   cold   drop the kernel's caches before each run (needs sudo)
#   BENCH_RUNS=n   runs per folder, 3 by default
#   BENCH_DIR=dir  fixtures from gen-fixtures.sh, /tmp/chonker-fixtures by default
set -euo pipefail

mode=${1:-warm}
fixtures=${BENCH_DIR:-/tmp/chonker-fixtures}

for dir in "$fixtures"/*/ "${2:-/usr}"; do
  [[ -d $dir ]] || continue
  for _ in $(seq "${BENCH_RUNS:-3}"); do
    if [[ $mode == cold ]]; then bash scripts/dropcaches.sh; fi
    # Exits non-zero if some folder can't be read.
    ./target/release/chonker "$dir" --no-index --timings=json 2>&1 >/dev/null | grep '"phases"' || true
  done | python3 -c '
import json, sys
runs = [json.loads(line) for line in sys.stdin]
if not runs: sys.exit("no timings")
best = min(runs, key=lambda r: r["wall_ms"])
print("{target}: {wall_ms:.0f} ms".format(**best))
for p in best["phases"]:
    if p["leaf"]: print("  {label:<18}{ms:8.1f}".format(**p))'
done
