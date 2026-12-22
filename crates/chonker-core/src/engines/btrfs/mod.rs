//! Reads a btrfs subvolume's whole metadata tree through the kernel. An inode's names, each with the
//! folder it is in, are stored right behind the inode itself, so one pass gives the entire hierarchy
//! without opening any folder. Needs CAP_SYS_ADMIN; on any failure the caller falls back to walking the
//! filesystem.

mod search;
mod total;
mod tree;

pub use total::total;

use crate::engines::walk::walk_up_to;
use crate::engines::{ScanOpts, ScanResult};
use crate::filesystem::mounts;
use crate::memtree::MemTreeBuilder;
use crate::meta::{Kind, ROOT_ID};
use crate::progress::{Progress, Stage};
use crate::{timed, unix_now, Error, Timings};
use search::{
    ioc, last_inode, read_inodes, u32le, u64le, Key, Searcher, FIRST_FREE, INODE_ITEM, ROOT_ITEM, ROOT_TREE,
};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{atomic::Ordering::Relaxed, mpsc};
use std::time::Duration;
use tree::Found;

// btrfs updates a file's size, and allocates its space, only when the data is written out: 30 s after
// the write by default, later if the disk is swamped. The kernel is asked about files changed this
// recently (seconds).
const UNSETTLED: i64 = 300;

// A folder is walked if it has no more than one entry for this much of its subvolume's metadata. That
// takes a small part of the time that reading all the metadata would.
const SMALL: u64 = 128 << 10;

/// Scan `root`, and tell which engine did.
pub fn scan_btrfs(
    root: &Path,
    opts: &ScanOpts,
    progress: Option<&Progress>,
    timings: Option<&Timings>,
) -> crate::Result<(ScanResult, &'static str)> {
    let md = std::fs::symlink_metadata(root)?;
    let hidden = hidden_by_mounts(root, md.dev())?;
    let dir = File::open(root)?;
    let fd = dir.as_raw_fd();
    let (subvolume, _) = lookup(fd, 0, FIRST_FREE)?;
    let tree_len = tree_len(fd, subvolume)?; // needs root, so without it nothing slow is done in vain

    // The tree can only be read whole, which a folder has to be a good part of to be worth it.
    if md.ino() != FIRST_FREE {
        if let Some(res) = walk_up_to(tree_len / SMALL, root, opts, progress, timings)? {
            return Ok((res, "vfs-pipeline"));
        }
        if let Some(p) = progress {
            p.items.store(0, Relaxed);
            p.bytes.store(0, Relaxed);
        }
        if share_of(fd, subvolume, md.ino())? < 0.25 {
            return Err(Error::Unsupported("too small a part of the subvolume".into()));
        }
    }

    timed(timings, "btrfs/commit", || commit(fd))?;
    let inodes = Inodes::new(fd)?;
    let found = timed(timings, "btrfs/read-tree", || {
        read_inodes(fd, &[subvolume], opts.waiting_threads(), |out: &mut Found, tree, key, item| {
            if let Some(i) = inodes.parse(tree, key, item)? {
                out.inodes.push(i);
            } else {
                let names = out.add_names(key, item);
                if let (Some(p), Some(i)) = (progress.filter(|_| names > 0), out.inodes.last()) {
                    p.items.fetch_add(names, Relaxed);
                    p.bytes.fetch_add(i.alloc, Relaxed);
                }
            }
            Ok(())
        })
    })?;
    if let Some(p) = progress {
        p.enter(Stage::Tree, 0);
    }
    let mut b = MemTreeBuilder::new(root.as_os_str().as_bytes().to_vec(), md.dev());
    b.set_root_meta(md.ino(), md.nlink(), md.size(), md.blocks() * 512, md.mtime(), md.uid(), md.gid());
    b.set_ctime(ROOT_ID, md.ctime());
    timed(timings, "btrfs/tree-add", || {
        tree::add_all(&mut b, &found, md.ino(), md.dev(), &hidden, opts.threads.max(1))
    });
    let tree = timed(timings, "btrfs/finish", || b.finish());
    Ok((ScanResult { tree, skipped: vec![] }, "btrfs-tree"))
}

/// A folder's inode and the name of something in it.
type Entry = (u64, Vec<u8>);

// What other filesystems are mounted over below `root`: still in the tree, but out of reach.
fn hidden_by_mounts(root: &Path, dev: u64) -> crate::Result<Vec<Entry>> {
    let mut hidden = Vec::new();
    for m in mounts()? {
        let (Some(parent), Some(name)) = (m.point.parent(), m.point.file_name()) else { continue };
        if m.point == root || !m.point.starts_with(root) {
            continue;
        }
        if std::fs::symlink_metadata(&m.point).is_ok_and(|md| md.dev() == dev) {
            return Err(Error::Unsupported("part of the subvolume is mounted inside it".into()));
        }
        if let Some(parent) = std::fs::symlink_metadata(parent).ok().filter(|md| md.dev() == dev) {
            hidden.push((parent.ino(), name.as_bytes().to_vec()));
        }
    }
    Ok(hidden)
}

// The kernel holds back changes to folders and inodes for some seconds. Write them out, but not files'
// contents, which could take long.
//
// START_SYNC returns when the kernel's own thread has begun. But that can miss the call, if it is just
// done with an earlier commit, and sleep until the next is due, 30 s later. Calling again wakes it.
fn commit(fd: i32) -> io::Result<()> {
    const BTRFS_IOC_START_SYNC: libc::c_ulong = ioc(2, 24, 8);
    const BTRFS_IOC_WAIT_SYNC: libc::c_ulong = ioc(1, 22, 8);
    let start = move || {
        let mut transaction = 0u64;
        check(unsafe { libc::ioctl(fd, BTRFS_IOC_START_SYNC, &mut transaction) }).map(|_| transaction)
    };
    std::thread::scope(|s| {
        let (tx, rx) = mpsc::channel();
        let mut calls = 0;
        let mut patience = Duration::ZERO;
        let transaction = loop {
            match rx.recv_timeout(patience) {
                Ok(started) if calls == 1 => break started?,
                Ok(_) => calls -= 1,
                Err(_) => {
                    let tx = tx.clone();
                    s.spawn(move || tx.send(start()));
                    calls += 1;
                    patience = (patience * 2).max(Duration::from_millis(20));
                }
            }
        };
        check(unsafe { libc::ioctl(fd, BTRFS_IOC_WAIT_SYNC, &transaction) })?;
        Ok(())
    })
}

// The tree looked in (0 stands for that of `fd`), and the path from its top to `ino`, which ends in a
// slash.
fn lookup(fd: i32, tree: u64, ino: u64) -> io::Result<(u64, Vec<u8>)> {
    const BTRFS_IOC_INO_LOOKUP: libc::c_ulong = ioc(3, 18, 4096);
    let mut args = [0u8; 4096];
    args[..8].copy_from_slice(&tree.to_le_bytes());
    args[8..16].copy_from_slice(&ino.to_le_bytes());
    check(unsafe { libc::ioctl(fd, BTRFS_IOC_INO_LOOKUP, args.as_mut_ptr()) })?;
    let path = args[16..].split(|&b| b == 0).next().unwrap();
    Ok((u64le(&args, 0), path.to_vec()))
}

// How much of `tree` is below the folder `ino`, judging by a few inodes from all over it.
fn share_of(fd: i32, tree: u64, ino: u64) -> io::Result<f64> {
    const SAMPLES: u64 = 32;
    let (_, folder) = lookup(fd, tree, ino)?;
    let last = last_inode(&mut Searcher::new(fd), tree, ino)?;
    let is_below = |sample: u64| {
        let from = Key::first_of(FIRST_FREE + (last - FIRST_FREE) * sample / SAMPLES);
        let found = Searcher::new(fd).search(tree, from, last, 1, |_, _| {}).ok().flatten();
        found.and_then(|k| lookup(fd, tree, k.objectid).ok()).is_some_and(|(_, p)| p.starts_with(&folder))
    };
    let below = std::thread::scope(|s| {
        let is_below = &is_below;
        let samples: Vec<_> = (0..SAMPLES).map(|i| s.spawn(move || is_below(i))).collect();
        samples.into_iter().map(|s| s.join().unwrap()).filter(|&b| b).count()
    });
    Ok(below as f64 / SAMPLES as f64)
}

// Bytes of metadata in a subvolume.
fn tree_len(fd: i32, subvolume: u64) -> io::Result<u64> {
    let mut len = 0;
    let from = Key { objectid: subvolume, typ: ROOT_ITEM, offset: 0 };
    Searcher::new(fd).search(ROOT_TREE, from, subvolume, 1, |key, item| {
        if key.typ == ROOT_ITEM {
            len = u64le(item, 192); // offsetof(struct btrfs_root_item, bytes_used)
        }
    })?;
    Ok(len)
}

fn check(ret: i32) -> io::Result<i32> {
    if ret < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(ret)
    }
}

#[derive(Debug, PartialEq)]
struct Inode {
    ino: u64,
    kind: Kind,
    nlink: u32,
    size: u64,
    alloc: u64,
    mtime: i64,
    ctime: i64,
    uid: u32,
    gid: u32,
}

/// Turns inode items into what `stat` would say.
struct Inodes {
    fd: i32,
    sector: u64,
    /// Ask the kernel about files changed since.
    since: i64,
}

impl Inodes {
    fn new(fd: i32) -> io::Result<Self> {
        let mut s: libc::statfs = unsafe { std::mem::zeroed() };
        check(unsafe { libc::fstatfs(fd, &mut s) })?;
        Ok(Inodes { fd, sector: s.f_bsize as u64, since: unix_now() - UNSETTLED })
    }

    // None if this is another type of item, or the inode has been deleted and is only still open.
    fn parse(&self, tree: u64, key: Key, item: &[u8]) -> io::Result<Option<Inode>> {
        if key.typ != INODE_ITEM {
            return Ok(None);
        }
        let mut inode = parse_inode(key.objectid, item, self.sector);
        if inode.kind == Kind::File && inode.ctime >= self.since {
            let generation = u64le(item, 0) as u32;
            if let Some(now) = self.ask_kernel(tree, key.objectid, generation)? {
                inode = now;
            }
        }
        Ok((inode.nlink > 0).then_some(inode))
    }

    // Opening by handle needs no path, and reaches every subvolume, mounted or not. None if it is gone.
    fn ask_kernel(&self, tree: u64, ino: u64, generation: u32) -> io::Result<Option<Inode>> {
        #[repr(C)]
        struct Handle {
            len: u32,
            typ: i32,
            id: [u32; 5], // struct btrfs_fid, up to and including gen
        }
        let halves = |v: u64| [v as u32, (v >> 32) as u32];
        let ([ino_lo, ino_hi], [tree_lo, tree_hi]) = (halves(ino), halves(tree));
        let mut handle = Handle { len: 20, typ: 0x4d, id: [ino_lo, ino_hi, tree_lo, tree_hi, generation] };
        let flags = libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        let file = match check(unsafe {
            libc::open_by_handle_at(self.fd, (&mut handle as *mut Handle).cast(), flags)
        }) {
            Ok(fd) => File::from(unsafe { OwnedFd::from_raw_fd(fd) }),
            Err(e) if e.raw_os_error() == Some(libc::ESTALE) => return Ok(None),
            Err(e) => return Err(e),
        };
        let md = file.metadata()?;
        Ok(Some(Inode {
            ino,
            kind: kind_from_mode(md.mode()),
            nlink: md.nlink() as u32,
            size: md.size(),
            alloc: md.blocks() * 512,
            mtime: md.mtime(),
            ctime: md.ctime(),
            uid: md.uid(),
            gid: md.gid(),
        }))
    }
}

fn kind_from_mode(mode: u32) -> Kind {
    match mode & libc::S_IFMT {
        libc::S_IFDIR => Kind::Dir,
        libc::S_IFREG => Kind::File,
        libc::S_IFLNK => Kind::Symlink,
        _ => Kind::Other,
    }
}

// struct btrfs_inode_item
fn parse_inode(ino: u64, item: &[u8], sector: u64) -> Inode {
    Inode {
        ino,
        kind: kind_from_mode(u32le(item, 52)),
        nlink: u32le(item, 40),
        size: u64le(item, 16),
        alloc: u64le(item, 24).next_multiple_of(sector),
        mtime: u64le(item, 136) as i64,
        ctime: u64le(item, 124) as i64,
        uid: u32le(item, 44),
        gid: u32le(item, 48),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn inode_item(mode: u32, nlink: u32, size: u64, bytes: u64) -> Vec<u8> {
        let mut item = vec![0u8; 160];
        item[16..24].copy_from_slice(&size.to_le_bytes());
        item[24..32].copy_from_slice(&bytes.to_le_bytes());
        item[40..44].copy_from_slice(&nlink.to_le_bytes());
        item[44..48].copy_from_slice(&1000u32.to_le_bytes());
        item[48..52].copy_from_slice(&100u32.to_le_bytes());
        item[52..56].copy_from_slice(&mode.to_le_bytes());
        item[124..132].copy_from_slice(&77i64.to_le_bytes());
        item[136..144].copy_from_slice(&(-5i64).to_le_bytes());
        item
    }

    #[test]
    fn parses_an_inode() {
        // Small files are stored inline, to the byte; stat rounds them up.
        let want = Inode {
            ino: 300,
            kind: Kind::File,
            nlink: 2,
            size: 17,
            alloc: 4096,
            mtime: -5,
            ctime: 77,
            uid: 1000,
            gid: 100,
        };
        assert_eq!(parse_inode(300, &inode_item(libc::S_IFREG | 0o644, 2, 17, 17), 4096), want);
        let alloc = |bytes| parse_inode(300, &inode_item(libc::S_IFREG, 1, 0, bytes), 4096).alloc;
        assert_eq!((alloc(0), alloc(4096), alloc(4097)), (0, 4096, 8192));
        assert_eq!(parse_inode(300, &inode_item(libc::S_IFDIR | 0o755, 1, 9, 0), 4096).kind, Kind::Dir);
    }

    #[test]
    fn leaves_out_deleted_inodes() {
        let inodes = Inodes { fd: -1, sector: 4096, since: i64::MAX };
        let parse = |typ, nlink| {
            let key = Key { objectid: 300, typ, offset: 0 };
            inodes.parse(5, key, &inode_item(libc::S_IFREG, nlink, 1, 1)).unwrap().is_some()
        };
        assert!(parse(INODE_ITEM, 1));
        assert!(!parse(INODE_ITEM, 0) && !parse(INODE_ITEM + 1, 1));
    }
}
