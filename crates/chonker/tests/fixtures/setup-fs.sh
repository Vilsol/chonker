#!/usr/bin/env bash
set -euo pipefail

IMG_DIR=/tmp
declare -A MKFS=( [ext4]="mkfs.ext4 -q -F" [xfs]="mkfs.xfs -q -f" [btrfs]="mkfs.btrfs -q -f" )

populate() {
  local d="$1"
  mkdir -p "$d/a/b/c" "$d/empty" "$d/big_dir"
  head -c 1000003 /dev/urandom > "$d/a/b/c/big"
  head -c 17      /dev/urandom > "$d/a/small"
  ln    "$d/a/b/c/big" "$d/a/b/c/big_link"   # hardlink (nlink=2)
  ln -s a/small        "$d/link_to_small"    # symlink
  truncate -s 10485760 "$d/sparse"           # sparse file
  local i; for i in $(seq 1 500); do head -c $((i*7)) /dev/zero > "$d/big_dir/f$i"; done
  sync
}

# What sets btrfs apart, and what its engine has to get right without looking into folders.
populate_btrfs() {
  local d="$1" i
  mkdir -p "$d/links/other" "$d/covered" "$d/compressed" "$d/deep/$(printf 'x/%.0s' {1..50})"
  head -c 300000 /dev/urandom > "$d/links/file"
  # Too many names for one item of metadata
  for i in $(seq 1000 1999); do ln "$d/links/file" "$d/links/$i$(printf 'n%.0s' {1..200})"; done
  for i in $(seq 100); do ln "$d/links/file" "$d/links/other/$i"; done
  head -c 3000000 /dev/urandom > "$d/original"
  cp --reflink=always "$d/original" "$d/reflink"
  fallocate -l 5M "$d/preallocated"
  dd if=/dev/zero of="$d/sparse" bs=4k count=3 seek=99 conv=notrunc status=none
  chattr +c "$d/compressed"
  head -c 5000000 /dev/zero > "$d/compressed/zeros"
  printf '%2000s' x > "$d/compressed/inline"
  echo 1 > "$d/"$'not\xff\xfeutf8'
  echo 2 > "$d/$(printf 'l%.0s' {1..255})"
  echo 3 > "$d/"$'new\nline'
  mkfifo "$d/fifo"
  mknod "$d/device" c 1 3
  chown 1000:100 "$d/a/small"
  touch -d 1960-01-01 "$d/a"
  btrfs -q subvolume create "$d/subvolume"
  mkdir "$d/subvolume/dir"
  head -c 2000000 /dev/urandom > "$d/subvolume/dir/file"
  touch "$d/covered/file"
  btrfs -q subvolume snapshot -r "$d" "$d/snapshot"
  mount -t tmpfs tmpfs "$d/covered"
  echo other > "$d/covered/file"
}

# What the bulk calls leave out or say differently, and enough inodes to need several of them.
populate_xfs() {
  local d="$1"
  mkdir "$d/huge_dir"
  (cd "$d/huge_dir" && seq -f 'an-empty-file-%g' 3000 | xargs touch)
  ln "$d/a/small" "$d/huge_dir/small_link"
  head -c 3000000 /dev/urandom > "$d/original"
  cp --reflink=always "$d/original" "$d/reflink"
  fallocate -l 5M "$d/preallocated"
  mkfifo "$d/fifo"
  mknod "$d/device" c 1 3
  # Attributes that don't fit in the inode
  if command -v setfattr >/dev/null; then
    setfattr -h -n trusted.big -v "$(printf 'x%.0s' {1..2000})" "$d/empty" "$d/fifo" "$d/a/small"
  fi
}

up() {
  for fs in ext4 xfs btrfs; do
    local img="$IMG_DIR/chonker-$fs.img" mnt="/mnt/chonker-$fs"
    command -v "mkfs.$fs" >/dev/null || { echo "skip $fs: mkfs.$fs missing"; continue; }
    rm -f "$img"; truncate -s 512M "$img"
    ${MKFS[$fs]} "$img"
    mkdir -p "$mnt"; mount -o loop "$img" "$mnt"
    populate "$mnt"
    if [[ $fs == btrfs ]]; then populate_btrfs "$mnt"; fi
    if [[ $fs == xfs ]]; then populate_xfs "$mnt"; fi
    echo "mounted $mnt"
  done
  sync
  echo "Now run: mise run fs-test   (validates chonker vs du on each fs)"
}

down() {
  for fs in ext4 xfs btrfs; do
    local mnt="/mnt/chonker-$fs" img="$IMG_DIR/chonker-$fs.img"
    mountpoint -q "$mnt" && umount -R "$mnt" || true
    rmdir "$mnt" 2>/dev/null || true
    rm -f "$img"
  done
  echo "torn down"
}

[[ $EUID -eq 0 ]] || { echo "run as root (sudo)"; exit 1; }
case "${1:-up}" in
  --down|down) down ;;
  *) up ;;
esac
