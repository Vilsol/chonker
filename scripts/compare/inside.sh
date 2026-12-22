#!/usr/bin/env bash
# Runs in the virtual machine, as root: fill the disks if they are new, then time all tools.
cd /tmp/shared || exit
mkdir -p /mnt/{ext4,xfs,btrfs}
if ! [ -e filled ]; then
  for fs in ext4 xfs btrfs; do
    disk=$(readlink -f /dev/disk/by-id/virtio-$fs)
    "mkfs.$fs" -q "$disk" && mount "$disk" /mnt/$fs
  done
  zpool create -m /mnt/zfs tank /dev/disk/by-id/virtio-zfs
  for fs in ext4 xfs btrfs zfs; do python3 fill.py files /mnt/$fs & done
  wait
  chmod a+rx /mnt/*
  umount /mnt/{ext4,xfs,btrfs} && zpool export tank && touch filled
  # chonker asks the kernel about every file changed in the last five minutes. That is rarely all of them.
  sleep 300
fi
for fs in ext4 btrfs xfs zfs; do python3 time.py $fs "$COLD" "$WARM"; done
