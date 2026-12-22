#!/usr/bin/env bash
# Compare chonker with other tools on four filesystems, in a virtual machine. Needs Nix and KVM, 10 GB of
# disk, and about 20 minutes in which the computer has nothing else to do.
# Usage: run.sh [RUNS UNCACHED] [RUNS CACHED]
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
dir=$here/../../target/compare
mkdir -p "$dir/shared-xchg"
dir=$(cd "$dir" && pwd)
shared=$dir/shared-xchg # /tmp/shared in the machine

[[ -e $shared/files ]] || python3 "$here/files.py" 700000 > "$shared/files"
for fs in ext4 xfs btrfs zfs; do
  [[ -e $dir/$fs.raw ]] || truncate -s 40G "$dir/$fs.raw"
done
cp "$here"/{fill.py,time.py,inside.sh} "$here/../../target/release/chonker" "$shared/"

nix build --impure -o "$dir/vm" --expr \
  "import $here/vm.nix { pkgs = import <nixpkgs> { }; dir = \"$dir\"; cold = \"${1:-3}\"; warm = \"${2:-5}\"; }"
rm -rf "$dir/vm-state-machine"
env -u XDG_RUNTIME_DIR TMPDIR="$dir" "$dir/vm/bin/nixos-test-driver" > "$dir/log" 2>&1 || {
  cat "$shared/errors" || tail "$dir/log"
  exit 1
}
cat "$shared/results.md"
