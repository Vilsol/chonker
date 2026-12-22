#!/usr/bin/env bash
# Fill BENCH_DIR (/tmp/chonker-fixtures by default) with the folders bench-phases.sh scans: about a
# million files, which take several GB. Those already there are kept.
# Usage: gen-fixtures.sh [--clean]
set -euo pipefail

dir=${BENCH_DIR:-/tmp/chonker-fixtures}
if [[ ${1:-} == --clean ]]; then
  rm -rf "$dir"
  exit
fi

gen() {
  [[ -d $dir/$1 ]] || ./target/release/examples/genfixtures "$1" "$dir/$1" "${@:2}"
}
mkdir -p "$dir"
gen wide-flat --files 100000
gen many-tiny --files 200000
gen many-dirs --files 50000
gen deep-narrow --depth 800
gen balanced --depth 6 --branch 8
gen hardlink-heavy --files 100000 --branch 4
gen symlink-heavy --files 100000
echo "fixtures are in $dir"
