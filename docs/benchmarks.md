# Benchmarks

Seconds to measure 734,000 files and folders, from December 2026.

## Nothing cached

As after a restart: the kernel's caches are dropped and the filesystem mounted anew before each run.
Medians of three runs.

| | ext4 | btrfs | xfs | zfs |
|---|---:|---:|---:|---:|
| chonker | 0.83 | 0.75 | 1.16 | 4.57 |
| chonker, without root | 2.77 | 1.79 | 1.40 | 4.52 |
| chonker `--total` | 0.11 | 0.62 | 0.90 | 0.02 |
| diskus 0.9.0 | 3.59 | 1.65 | 1.33 | 4.77 |
| pdu 0.24.1 | 7.61 | 2.56 | 2.00 | 5.60 |
| dua 3.2.0 | 7.60 | 2.83 | 2.19 | 5.63 |
| gdu 6.0.0 | 5.73 | 3.02 | 2.41 | 6.12 |
| dust 1.2.8 | 7.71 | 3.04 | 2.26 | 5.98 |
| ncdu 2.13.0 | 8.57 | 3.93 | 3.18 | 6.81 |
| `du` | 38.99 | 12.13 | 10.72 | 29.49 |

## Everything cached

As when you run it a second time. Medians of five runs.

| | ext4 | btrfs | xfs | zfs |
|---|---:|---:|---:|---:|
| chonker | 0.34 | 0.28 | 0.47 | 1.89 |
| chonker, without root | 0.52 | 0.55 | 0.47 | 1.90 |
| chonker `--total` | 0.08 | 0.13 | 0.11 | 0.02 |
| diskus 0.9.0 | 0.51 | 0.55 | 0.46 | 1.93 |
| pdu 0.24.1 | 0.52 | 0.55 | 0.45 | 1.95 |
| dua 3.2.0 | 0.52 | 0.53 | 0.45 | 1.94 |
| gdu 6.0.0 | 0.83 | 0.87 | 0.75 | 2.46 |
| dust 1.2.8 | 0.83 | 0.83 | 0.73 | 2.27 |
| ncdu 2.13.0 | 1.56 | 1.62 | 1.51 | 3.04 |
| `du` | 2.57 | 2.76 | 2.26 | 10.49 |

chonker's own cache is off in all of these. With it, opening a folder you scanned earlier takes no scan at all.

## What to make of it

- **They don't all do the same work.** diskus, dua and `du` were asked for a total only. chonker builds a full
  tree, with the size, dates and owner of every file, whatever it prints in the end.
- **`--total` on zfs is not a scan.** It asks zfs for its own figure, which counts differently.
- **Without root, chonker asks about files one by one, like the others.** It is then about as fast as diskus:
  ahead on ext4 and zfs, slightly behind on btrfs and xfs.
- **On xfs and zfs it does so with root too,** except that on xfs it has the kernel read file records ahead. That
  is no help once everything is cached.
- **Files that have just changed cost more.** With root on ext4 and btrfs, chonker asks the kernel about each one
  changed in the last five minutes. When that was all 734,000, it took about twice as long. In the tables above
  it was none.
- **All tools ran with their default number of threads,** except ncdu, which uses one unless told otherwise.
  It got one per core.

## How it was measured

A virtual machine with 6 cores and 8 GB of memory, on a Ryzen 5 7600X, with a 40 GB disk image per filesystem on
a Samsung 990 PRO with LUKS encryption. The host doesn't cache the images. The tools took turns in random order,
on a computer with nothing else to do.

The files have the names and sizes of real packages, from a Nix store: 182,000 folders and mostly small files.
They were written once, one after the other, so they lie more neatly on the disk than files that have come and
gone for years. Expect all tools to take longer on a disk in real use.

To repeat it, with Nix and KVM:

```sh
mise run compare
```
