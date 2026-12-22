//! `--total`: adds up the inodes of every subvolume. Each file is one inode however many names it has,
//! so hardlinks need no dedup.

use super::search::{read_inodes, u32le, Key, Searcher, FIRST_FREE, LAST_FREE, ROOT_ITEM, ROOT_TREE};
use super::{commit, Inodes};
use crate::engines::ScanOpts;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::Path;

const FS_TREE: u64 = 5;
const ROOT_REFS: usize = 216; // offsetof(struct btrfs_root_item, refs)

pub fn total(root: &Path, opts: &ScanOpts) -> crate::Result<u64> {
    let dir = File::open(root)?;
    let fd = dir.as_raw_fd();
    commit(fd)?;
    let inodes = Inodes::new(fd)?;
    let sums =
        read_inodes(fd, &subvolumes(fd)?, opts.waiting_threads(), |sum: &mut u64, tree, key, item| {
            if let Some(i) = inodes.parse(tree, key, item)? {
                *sum += i.alloc;
            }
            Ok(())
        })?;
    Ok(sums.iter().sum())
}

// Tree ids of all subvolumes: the top-level one, plus those in the root tree.
fn subvolumes(fd: i32) -> std::io::Result<Vec<u64>> {
    let mut out = vec![FS_TREE];
    let mut searcher = Searcher::new(fd);
    let mut next = Key::first_of(FIRST_FREE);
    while let Some(end) = searcher.search(ROOT_TREE, next, LAST_FREE, u32::MAX, |key, item| {
        // Without references, it has been deleted and only waits to be cleaned up.
        if key.typ == ROOT_ITEM && u32le(item, ROOT_REFS) > 0 {
            out.push(key.objectid);
        }
    })? {
        next = end.next();
    }
    Ok(out)
}
