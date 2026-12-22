#!/usr/bin/env bash
# Build the sample home in the empty folder $DEMO_DIR, with a scan on record from the day before.
set -euo pipefail
cd "$(dirname "$(realpath "$0")")"
home=$DEMO_DIR/home
mkdir "$home"
python3 sample.py "$home" yesterday
./sandbox.sh bash -c 'XDG_CACHE_HOME=/tmp chonker --print' >/dev/null
for record in "$home"/.local/share/chonker/history/*/*.hist; do
    mv "$record" "$(dirname "$record")/$(($(date +%s) - 25 * 3600)).hist"
done
python3 sample.py "$home" today
sync -f "$home"  # or the disk may stall while filming
