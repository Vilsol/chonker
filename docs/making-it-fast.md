# Making it fast

The first version of chonker to read an ext4 disk directly took 264.7 seconds to scan a full one.
Today it takes 11.0. This is what happened in between, and before.

Unless noted, the numbers come from one disk: `/` on ext4, with 14.2 million inodes and 970 GB of
data, on a Samsung 990 PRO encrypted with LUKS, scanned with 12 threads and nothing cached. Changes
were usually measured on their own, against the version just before, so the steps don't chain exactly.

## The trouble with asking

A disk-usage tool lists every folder and asks the kernel for the size of every file. With nothing
cached, each answer is a small read somewhere in the filesystem's tables, in no useful order. The
processor is hardly busy. Nearly all the time goes into waiting for the disk.

The standard cure is to wait for many answers at once, on many threads. That works well, up to the
number of random reads the disk can do.

We hoped io_uring would beat plain threads at it, since it can queue thousands of requests from one
thread. It didn't: the kernel has no asynchronous way to look up a file's metadata, so it hands those
requests to a pool of ordinary threads.

One lucky find came from swapping a stack for a queue. Walking breadth-first instead of depth-first
cut an early prototype's time on a 2.7-million-file folder from 11.4 to 6.9 seconds. ext4 places
sibling folders near each other, so visiting them together means shorter trips.

## Reading the disk instead

ext4 keeps the size of every file in inode tables: long, contiguous stretches of records, usually 256
bytes each. If you read those yourself, one read brings in thousands of answers. Tools such as
`e2fsck` have always worked this way.

The prototype went through several rounds on that same folder, with nothing cached:

| | Seconds |
|---|---:|
| Load all inode tables, then walk in memory | 6.09 |
| Read only the records the folder needs | 3.89 |
| Go level by level, reading in disk order | 3.16 |
| Queue the reads with io_uring | 2.15 |
| Merge reads that touch | 1.96 |

This is where io_uring does pay off. Unlike metadata lookups, reads from a disk are truly
asynchronous.

## Then we shipped the slow one

The engine first ported into chonker was a simplified one that read one block, waited, and read the
next. On a folder that was already cached, it even lost to the ordinary parallel walk. On the full
disk, uncached, it took 264.7 seconds.

Bringing back the level-by-level reads, with 128 of them in flight per thread, made it **13.4**.

After that, the profile pointed at waste:

- **Reading the same pages again.** Files at different depths share pages of the inode table, so the
  scan read 10.3 GB of them where 4.1 GB would do. Only folders are needed to keep walking, so all
  other records now wait for one pass at the end.
- **Readahead.** The kernel kept fetching neighbouring blocks nobody wanted. One hint to stop took the
  total read from 21.2 to 16.3 GB. Together with the previous point: 12.8 to 11.8 seconds.
- **Small change, 19 million times.** One memory allocation per file name, a slow hash for hardlinks,
  a sort where a bitmap would do. Fixing those took it from 12.2 to **11.0**, and from 9.3 to 6.2 with
  everything cached.

## Reading less

If all you want is the total, folders don't matter. ext4 has bitmaps of which inodes are in use, so
`--total` reads those and the table blocks they point to, 4.4 GB in all, and adds up. That takes 2 to
3 seconds, or about 1 when cached.

A rescan can skip folders that haven't changed. On a folder with over 4 million entries, that took an
uncached scan from 6.0 to 3.3 seconds, using 6 threads.

## Beyond ext4

Other filesystems can't be read the same way. A mounted xfs or btrfs keeps recent changes to itself, and what is
on the disk can be out of date. But the kernel will hand over a lot at once if asked the right way.

These are seconds for 734,000 files and folders in a virtual machine, with nothing cached:

| | Before | After |
|---|---:|---:|
| btrfs | 3.08 | 0.75 |
| xfs | 2.54 | 1.16 |
| zfs | 6.50 | 4.57 |
| ext4, without root | 8.25 | 2.77 |

**btrfs** stores each file's names, and the folders they are in, right next to its size. One pass over that tree,
with many threads on different parts of it, gives everything. Not one folder is opened.

**xfs** can list all file records in bulk, but not their names. Joining those records with folder listings took
more work than it saved. What did help is a call that fails on purpose. Asked for thousands of records, the
kernel starts reading them all, and only then finds that it can't write the answer to the address it was given.
The ordinary walk then finds them in memory.

**The walk** itself had one thread building the tree and handing out folders to the others. It now does neither:
the threads share a queue, and the tree is built at the end. With everything cached, that took xfs from 0.69 to
0.47 seconds.

It also changed an old answer. We had measured that more threads than cores made the walk slower, and wrote it
down here as a dead end. That was true only while they all waited for that one thread. Now eight per core are
nearly three times as fast as one on an uncached ext4, and no slower on a cached one.

## Writing 19 million rows

`--save` writes a SQLite database with one row per file. Inserting the rows and building three indexes
took 48.6 seconds on one thread, far longer than the scan itself.

SQLite's [file format](https://sqlite.org/fileformat2.html) is documented and simple. So SQLite now
creates the empty tables, and chonker sorts the rows and writes the finished pages itself, on all
cores. That takes about 3.4 seconds. The slow way is still in the code: the tests use it to check that
both produce the same rows.

## What didn't work

- **Sorting each folder's files by inode number.** A hundred files are too few to form a run on disk.
  It only cost time.
- **Visiting folders in inode order.** Worse than plain breadth-first.
- **Bridging small gaps between reads** to make fewer, larger ones. Slower at every gap size: the
  blocks in between are just more to read.
- **Bypassing the page cache.** Half the processor time in the kernel, but slower overall, because
  pages shared between levels had to be read again.
- **Following the ext4 journal** to find out what changed since the last scan. The 1 GB journal on this
  disk covers about 9 minutes.

## What nearly fooled us

- **Made-up test data.** A freshly generated folder has its files neatly in a row on disk. On those we
  looked far better than on a disk in real use. Later, our first test disk for btrfs had 460,000 of its 700,000
  files in a single folder. The new engine seemed 24 times as fast on it. On an ordinary set of folders, it was 4.
- **Files that aren't there yet.** ext4 waits 30 seconds or more before it decides where to put new
  data. Read from the disk, 2000 new files of 24.6 MB together came to 45 KB. chonker now asks the
  kernel about recent files.
- **Dates from 1985.** npm, Nix and archives set old modification dates on files they have just
  written. The "untouched for a year" view would have been full of new files, so it uses the change
  time, which programs can't set.
- **Four bytes.** Reading one field of the ext4 header from offset 100 instead of 96 gave perfect
  results on a small test disk, and garbage on any larger one. Comparing totals with `du`, to the
  byte, is what gives such bugs away.

## Thanks

[diskus](https://github.com/sharkdp/diskus), whose source showed how far a plain parallel walk can go,
and the [write-up on bfs 3.0](https://tavianator.com/2023/bfs_3.0.html), which covers similar ground for
`find`.
