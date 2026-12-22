//! Ways to scan, and the choice between them.

mod btrfs;
mod ext4;
mod walk;
mod xfs;
mod zfs;

pub use walk::{scan_vfs, ScanResult};

use crate::filesystem::{detect_fs, mounts, FsKind};
use crate::memtree::{MemTree, MemTreeBuilder};
use crate::meta::ROOT_ID;
use crate::{MmapStore, Progress, Timings};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub struct ScanOpts {
    pub one_file_system: bool,
    /// Threads for what keeps a core busy.
    pub threads: usize,
}
impl ScanOpts {
    /// Threads for what mostly waits for the disk, one read at a time. If all is cached, that many do no
    /// harm.
    fn waiting_threads(&self) -> usize {
        let threads = self.threads.max(1);
        (threads * 8).min(64).max(threads)
    }
}
impl Default for ScanOpts {
    fn default() -> Self {
        ScanOpts {
            one_file_system: true,
            threads: std::thread::available_parallelism().map_or(8, |n| n.get()),
        }
    }
}

pub struct Scan {
    pub tree: MemTree,
    pub fs: FsKind,
    pub engine: &'static str,
    /// Paths that could not be read.
    pub skipped: Vec<Vec<u8>>,
}

/// Scan a folder, or a single file, the fastest way available.
pub fn scan_path(
    root: &Path,
    opts: &ScanOpts,
    progress: Option<&Progress>,
    timings: Option<&Timings>,
) -> crate::Result<Scan> {
    scan_path_from(root, opts, None, progress, timings)
}

/// `scan_path`, but engines that can (ext4-raw) take the listing of every dir that hasn't changed
/// from `prev`, an earlier scan's cache. Sizes and other metadata are always read fresh.
pub fn scan_path_from(
    root: &Path,
    opts: &ScanOpts,
    prev: Option<&MmapStore>,
    progress: Option<&Progress>,
    timings: Option<&Timings>,
) -> crate::Result<Scan> {
    let root = std::fs::canonicalize(root)?;
    let fs = detect_fs(&root)?.kind;
    let md = std::fs::symlink_metadata(&root)?;
    if !md.is_dir() {
        let mut b = MemTreeBuilder::new(root.as_os_str().as_bytes().to_vec(), md.dev());
        b.set_root_meta(md.ino(), md.nlink(), md.size(), md.blocks() * 512, md.mtime(), md.uid(), md.gid());
        return Ok(Scan { tree: b.finish(), fs, engine: "single-file", skipped: vec![] });
    }
    // The raw engine never leaves its device, so it can't look into other mounts.
    if fs == FsKind::Ext4 && (opts.one_file_system || !holds_mounts(&root)) {
        // Fails without read access to the device, for one.
        if let Ok(res) = ext4::scan_ext4(&root, opts, prev, progress, timings) {
            return Ok(Scan { tree: res.tree, fs, engine: "ext4-raw", skipped: res.skipped });
        }
    }
    // Leaves out nested subvolumes too. Fails without root.
    if fs == FsKind::Btrfs && opts.one_file_system {
        if let Ok((res, engine)) = btrfs::scan_btrfs(&root, opts, progress, timings) {
            return Ok(Scan { tree: res.tree, fs, engine, skipped: res.skipped });
        }
    }
    if fs == FsKind::Xfs {
        // Fails without root.
        if let Ok(res) = xfs::scan_xfs(&root, opts, progress, timings) {
            return Ok(Scan { tree: res.tree, fs, engine: "xfs-readahead", skipped: res.skipped });
        }
    }
    let res = scan_vfs(&root, opts, progress, timings)?;
    Ok(Scan { tree: res.tree, fs, engine: "vfs-pipeline", skipped: res.skipped })
}

fn holds_mounts(dir: &Path) -> bool {
    mounts().is_ok_and(|all| all.iter().any(|m| m.point != dir && m.point.starts_with(dir)))
}

/// Allocated bytes below `root` the fastest way available, and how many paths could not be read.
pub fn total(root: &Path) -> crate::Result<(u64, usize)> {
    let root = &std::fs::canonicalize(root)?;
    let fs = detect_fs(root)?;
    // These totals are for a whole filesystem or dataset, so they don't answer for a folder in it.
    let whole = mounts()?.iter().any(|m| m.point == *root);
    let fast = match fs.kind {
        FsKind::Xfs | FsKind::Btrfs | FsKind::Zfs if !whole => None,
        FsKind::Xfs => xfs::total(root).ok(),
        FsKind::Btrfs => btrfs::total(root, &ScanOpts::default()).ok(),
        FsKind::Zfs => zfs::total(&fs.source).ok(),
        FsKind::Ext4 => ext4::total(root, &ScanOpts::default()).ok(),
        FsKind::Other => None,
    };
    match fast {
        Some(bytes) => Ok((bytes, 0)),
        None => {
            let scan = scan_path(root, &ScanOpts::default(), None, None)?;
            Ok((scan.tree.subtree_total(ROOT_ID), scan.skipped.len()))
        }
    }
}
