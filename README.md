# chonker

chonker shows what is filling your disk and helps you clear it out, without leaving the terminal.

![Browsing a disk in chonker, with folders sorted by size next to a treemap of the selected one](assets/demo.gif)

Walk through a folder by size, or see its biggest files, the space each file type takes, what hasn't
changed for a year, what grew since an earlier scan, and which files are duplicates.

## Install

On Linux, x86-64 or ARM:

```sh
curl -L "https://github.com/Vilsol/chonker/releases/latest/download/chonker-$(uname -m)-linux.tar.gz" | tar xz
sudo install chonker-*-linux/chonker /usr/local/bin/
```

Or build it yourself, with Rust 1.96 or newer and a C compiler:

```sh
git clone https://github.com/Vilsol/chonker.git
cd chonker
cargo build --release
sudo install target/release/chonker /usr/local/bin/
```

## Use

```sh
chonker              # browse the current folder
sudo chonker /       # browse the whole disk
chonker -p /var      # print sizes instead
```

Move with the arrow keys or the mouse. `1` to `6` switch views, `/` filters, `space` marks something
for deletion, `d` reviews what you marked, and `?` shows all keys.

## Deleting

Nothing goes until you have reviewed the list. Then you choose: move it to the trash, or type "delete"
to erase it forever. chonker refuses to touch system folders, whole home folders, and anything that has
been replaced since the scan. [All the safeguards](docs/using.md#deleting)

## Speed

Seconds to measure 734,000 files and folders that aren't cached, on four filesystems:

| | ext4 | btrfs | xfs | zfs |
|---|---:|---:|---:|---:|
| **chonker** | **0.83** | **0.75** | **1.16** | **4.57** |
| chonker, without root | 2.77 | 1.79 | 1.40 | 4.52 |
| [diskus](https://github.com/sharkdp/diskus) 0.9.0 | 3.59 | 1.65 | 1.33 | 4.77 |
| [pdu](https://github.com/KSXGitHub/parallel-disk-usage) 0.24.1 | 7.61 | 2.56 | 2.00 | 5.60 |
| [dua](https://github.com/Byron/dua-cli) 3.2.0 | 7.60 | 2.83 | 2.19 | 5.63 |
| [gdu](https://github.com/dundee/gdu) 6.0.0 | 5.73 | 3.02 | 2.41 | 6.12 |
| [dust](https://github.com/bootandy/dust) 1.2.8 | 7.71 | 3.04 | 2.26 | 5.98 |
| [ncdu](https://dev.yorhel.nl/ncdu) 2.13.0 | 8.57 | 3.93 | 3.18 | 6.81 |
| `du` | 38.99 | 12.13 | 10.72 | 29.49 |

Medians of three runs in a virtual machine with 6 cores, on an NVMe drive. Once everything is cached, chonker
with root still leads on ext4 and btrfs, and is level with the fastest on xfs and zfs.
[All results, and how to repeat them](docs/benchmarks.md)

On a real disk, an ext4 one with 14.2 million inodes and 970 GB of data, a full scan with nothing cached
takes 11 seconds.

Most of this comes from not asking about files one by one. With root, chonker reads ext4's own tables from
the disk, and has the kernel hand over btrfs's in bulk. For ext4,
[read access to the disk](docs/ext4-without-sudo.md) is enough.

## More

- [Using chonker](docs/using.md): views, keys, scripting, comparing scans
- [How it works](docs/how-it-works.md): each filesystem, and what is stored where
- [Benchmarks](docs/benchmarks.md) against other tools
- [Making it fast](docs/making-it-fast.md): the engineering story, dead ends included
- [Full speed on ext4 without sudo](docs/ext4-without-sudo.md), and what that exposes
- [The saved scan format](docs/SCHEMA.md): query your disk with SQL

## License

[MIT](LICENSE)
