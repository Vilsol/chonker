# time.py FS COLD WARM: median seconds each tool takes on /mnt/FS, with nothing cached and everything cached.
import os
import random
import statistics
import subprocess
import sys
import time

fs, cold_runs, warm_runs = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
dir = f"/mnt/{fs}"
cores = os.cpu_count()
chonker = f"/tmp/shared/chonker --force --no-index --print {dir}"
no_root = "setpriv --reuid=1000 --regid=1000 --clear-groups --inh-caps=-all --bounding-set=-all"
tools = {
    "chonker": chonker,
    "chonker, no root": f"{no_root} {chonker}",
    "chonker --total": f"/tmp/shared/chonker --total {dir}",
    "diskus": f"diskus {dir}",
    "pdu": f"pdu --max-depth=1 {dir}",
    "dua": f"dua -x aggregate {dir}",
    "gdu": f"gdu -npx {dir}",
    "dust": f"dust -x -P -d 1 {dir}",
    "ncdu": f"ncdu -0 -x -t {cores} -o /dev/null {dir}",
    "du": f"du -sx {dir}",
}
os.environ.update(XDG_CACHE_HOME="/tmp/cache", XDG_DATA_HOME="/tmp/data")


def sh(command):
    subprocess.run(command, shell=True, check=True, stdout=subprocess.DEVNULL)


def mount():
    sh("zpool import -f tank" if fs == "zfs" else f"mount /dev/disk/by-id/virtio-{fs} {dir}")


def unmount():
    sh("zpool export tank" if fs == "zfs" else f"umount {dir}")


def run(tool):
    start = time.perf_counter()
    subprocess.run(tools[tool], shell=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return time.perf_counter() - start


cold, warm = ({tool: [] for tool in tools} for _ in range(2))
# In a new order each round, so that a busy moment doesn't always hit the same tool.
for _ in range(cold_runs):
    for tool in random.sample(list(tools), len(tools)):
        sh("sync; echo 3 > /proc/sys/vm/drop_caches")
        mount()
        cold[tool].append(run(tool))
        unmount()
mount()
run("diskus")
for _ in range(warm_runs):
    for tool in random.sample(list(tools), len(tools)):
        warm[tool].append(run(tool))
unmount()

print(f"\n| {fs} | Nothing cached | Everything cached |\n|---|---:|---:|")
for tool in tools:
    print(f"| {tool} | {statistics.median(cold[tool]):.2f} | {statistics.median(warm[tool]):.2f} |", flush=True)
