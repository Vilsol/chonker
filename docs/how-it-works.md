# How it works

## Scanning

The usual way to measure a folder is to list it, then ask the system about each file in turn.
chonker has faster ways on some filesystems, and falls back to a parallel version of the usual one
whenever those aren't available.

| Filesystem | Browsing and printing | `--total` |
|---|---|---|
| ext4 | reads the disk directly | reads the disk directly |
| xfs | parallel walk, with file records read ahead | asks the kernel for file records in bulk |
| btrfs | asks the kernel for file records and names in bulk | the same |
| zfs | parallel walk | asks `zfs list` (experimental) |
| others | parallel walk | parallel walk |

So on zfs only `--total` is special. The ext4 path needs root or
[read access to the disk](ext4-without-sudo.md); the xfs and btrfs ones need root.

**ext4.** chonker opens the disk read-only and finds the inode tables, where ext4 keeps the size and
dates of every file. It goes through the folder tree one level at a time and reads each level's
directories in disk order. File records are read last, in a single pass. Because it reads the disk
itself, it also sees names and sizes in folders you have no permission to open.

ext4 writes new data to disk with a delay, so the tables lag behind for recent files. chonker asks the
kernel about anything changed in the last five minutes.

`--total` at the top of an ext4 filesystem needs no directories at all: it adds up the inode tables.

**btrfs.** Each subvolume keeps its file records in one large tree, with a file's names and the folders
they are in right next to its size and dates. chonker has the kernel copy out that tree, many parts of
it at once, and pieces the folders together from the names without opening any.

The tree lags behind in two ways. The kernel holds back some changes for up to 30 seconds, so chonker
first asks it to write them out, which takes a few milliseconds and longer on a busy disk. And as on
ext4, a new file has no size until its data is written, so for files changed in the last five minutes
chonker asks for the current one.

The tree can only be read whole. For a folder inside a subvolume that pays off if it holds a good part
of the files, as your home folder does in a subvolume for `/home`. chonker walks small folders, and
estimates the share of the others by looking up where a few files from all over the subvolume are.
With `-x`, or if another part of the same subvolume is mounted below the folder, it always walks.

**xfs.** A walk on its own spends most of its time waiting for file records, a few at a time. They lie
together in a few places on the disk, so while the walk goes through the folders, chonker has the kernel
read all of them at once. The walk then finds nearly every record already in memory. This changes nothing
about what is found, only how fast, and it makes no difference if everything was in memory before.

It reads the records of the whole filesystem. So for a folder inside one, it first waits until the walk has
come across an eighth as many files as the filesystem has. It also stops at half of the free memory.

`--total` at the top of an xfs filesystem doesn't look into folders. The kernel hands out all file records
in bulk, and chonker adds them up.

**The parallel walk** uses eight threads per core, up to 64, as they mostly wait for the disk. It stays on one
filesystem unless you pass `-x`. On btrfs, each subvolume counts as a filesystem of its own.

**Totals** on xfs, btrfs and zfs come from the filesystem as a whole, so for a folder inside one,
chonker walks it instead. The btrfs total covers all subvolumes, mounted or not. On xfs and
btrfs, files that share data through reflinks or snapshots are each counted in full. The zfs figure is
its own accounting, after compression and with metadata, so it can be far from what `du` reports.

## Rescanning

A directory's change time moves whenever an entry is added, removed or renamed. On a rescan, the ext4
scan compares it with the last one and reuses the old listing if it is the same. Sizes are always read
again, because a file can grow without its directory noticing. `--no-index` turns this off.

## What is stored

| | Where | What |
|---|---|---|
| Cache | `~/.cache/chonker/` | The last scan of each folder, for reopening it at once |
| History | `~/.local/share/chonker/history/` | Everything of 1 MiB and up in each scan, for "what changed" |

Both follow `XDG_CACHE_HOME` and `XDG_DATA_HOME`, and both are safe to delete. The history thins out
with age: one scan an hour for the last day, one a day for two weeks, one a week for three months, and
then one a month. One record of a disk with 19 million entries takes 7 MB.

These formats are private and may change. For something to build on, use
[`--save`](SCHEMA.md).

## Not there yet

- Telling shared from exclusive data on btrfs and zfs, to say what deleting a file really frees
- Scanning a remote machine and browsing the result locally
