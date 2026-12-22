//! `--total`: allocated bytes without building a tree.

use super::batch::read_batch;
use super::disk::{inode_ctime, Ext4, ROOT_INO};
use super::{scan_ext4, UNSETTLED};
use crate::engines::ScanOpts;
use crate::meta::ROOT_ID;
use std::path::Path;

// Blocks promised to files across the filesystem but not yet placed on disk (see UNSETTLED).
fn pending_blocks(source: &str) -> u64 {
    let read = || -> Option<u64> {
        let dev = std::fs::canonicalize(source).ok()?; // /dev/mapper/x -> /dev/dm-0
        let p = Path::new("/sys/fs/ext4").join(dev.file_name()?).join("delayed_allocation_blocks");
        std::fs::read_to_string(p).ok()?.trim().parse().ok()
    };
    read().unwrap_or(0)
}

/// Allocated bytes under `root`, without a tree. At the filesystem's root that needs no directories.
pub fn total(root: &Path, opts: &ScanOpts) -> crate::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    if std::fs::symlink_metadata(root)?.ino() != ROOT_INO as u64 {
        return Ok(scan_ext4(root, opts, None, None, None)?.tree.subtree_total(ROOT_ID));
    }
    let source = crate::filesystem::detect_fs(root)?.source;
    let fs = Ext4::open(&source)?;
    let since = crate::unix_now() - UNSETTLED;
    fs.whole_fs_total(opts.threads.max(1), since, || pending_blocks(&source))
}

impl Ext4 {
    // Allocated bytes of everything on the filesystem, from the inode tables alone: no directory is
    // read. Inode bitmaps say which table blocks hold any inode at all.
    // `pending` tells how much more is promised to files but not placed yet. Blocks move from there
    // into inodes all the time, so inodes changed after `since` are read again right before asking:
    // over the seconds the full pass takes, hundreds of MB could slip through between the two.
    pub fn whole_fs_total(
        &self,
        threads: usize,
        since: i64,
        pending: impl Fn() -> u64,
    ) -> crate::Result<u64> {
        let (bs, isz) = (self.block_size, self.inode_size);
        let per_block = (bs / isz) as u32;
        let groups: Vec<usize> =
            (0..self.inode_table.len()).filter(|&g| self.inode_bitmap[g].is_some()).collect();
        let reqs: Vec<(u64, u32)> =
            groups.iter().map(|&g| (self.inode_bitmap[g].unwrap() * bs, bs as u32)).collect();
        let used_blocks = read_batch(&self.file, &reqs, threads, |bits| -> Vec<u32> {
            let used = |i: u32| bits[i as usize / 8] & 1 << (i % 8) != 0;
            (0..self.inodes_per_group)
                .step_by(per_block as usize)
                .filter(|&i| (i..i + per_block).any(used))
                .map(|i| i / per_block)
                .collect()
        })?;
        let unreadable = || crate::Error::Unsupported("ext4 inode metadata unreadable".into());
        let mut reqs: Vec<(u64, u32)> = Vec::new();
        for (&g, blocks) in groups.iter().zip(used_blocks) {
            reqs.extend(
                blocks
                    .ok_or_else(unreadable)?
                    .iter()
                    .map(|&b| ((self.inode_table[g] + b as u64) * bs, bs as u32)),
            );
        }
        let sums = read_batch(&self.file, &reqs, threads, |block| {
            let (mut settled, mut recent) = (0, Vec::new());
            for (i, inode) in block.chunks_exact(isz as usize).enumerate() {
                if inode_ctime(inode) >= since {
                    recent.push(i as u32);
                } else {
                    settled += self.counted_bytes(inode);
                }
            }
            (settled, recent)
        })?;
        let mut total = 0;
        let mut again: Vec<(u64, u32)> = Vec::new();
        for (s, &(block, _)) in sums.into_iter().zip(&reqs) {
            let (settled, recent) = s.ok_or_else(unreadable)?;
            total += settled;
            again.extend(recent.iter().map(|&i| (block + i as u64 * isz, isz as u32)));
        }
        for bytes in read_batch(&self.file, &again, threads, |inode| self.counted_bytes(inode))? {
            total += bytes.ok_or_else(unreadable)?;
        }
        total += pending() * bs;
        for &ino in &self.hidden {
            total -= self.counted_bytes(&self.read_inode(ino).ok_or_else(unreadable)?);
        }
        Ok(total)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{scan_image, sh};
    use super::*;

    #[test]
    fn whole_fs_total_matches_tree() {
        if !sh("mkfs.ext4", &["-V"]) || !sh("debugfs", &["-V"]) {
            eprintln!("skipped: needs mkfs.ext4 and debugfs");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(src.join("d/e")).unwrap();
        for i in 0..900 {
            std::fs::write(src.join(format!("d/f{i}")), vec![1u8; i * 37]).unwrap();
        }
        std::fs::hard_link(src.join("d/f899"), src.join("d/e/link")).unwrap();
        std::fs::File::create(src.join("sparse")).unwrap().set_len(50 << 20).unwrap();
        // Several block groups, most never used, and every feature that adds inodes no directory lists.
        for (i, opts) in [
            &["-b", "4096"][..],
            &["-b", "1024", "-I", "128"],
            &["-b", "4096", "-I", "256", "-O", "quota,project,ea_inode"],
            &["-b", "4096", "-I", "256", "-O", "orphan_file"],
        ]
        .iter()
        .enumerate()
        {
            let img = tmp.path().join(format!("img{i}"));
            let img = img.to_str().unwrap();
            assert!(sh("truncate", &["-s", "600M", img]));
            let args = [&["-q", "-F", "-d", src.to_str().unwrap()][..], opts, &[img]].concat();
            if !sh("mkfs.ext4", &args) {
                assert!(opts.contains(&"orphan_file"), "{opts:?}");
                eprintln!("skipped: orphan_file needs e2fsprogs 1.47");
                continue;
            }
            for c in ["rm d/f500", "rm d/f899", "write /dev/null empty"] {
                assert!(sh("debugfs", &["-w", "-R", c, img]));
            }
            let fs = Ext4::open(img).unwrap();
            let tree = scan_image(img, None, 0);
            assert!(tree.subtree_total(ROOT_ID) > 10_000_000);
            for since in [0, i64::MAX] {
                // all inodes read twice, or none
                assert_eq!(
                    fs.whole_fs_total(3, since, || 0).unwrap(),
                    tree.subtree_total(ROOT_ID),
                    "{opts:?}"
                );
            }
            assert_eq!(
                fs.whole_fs_total(3, 0, || 2).unwrap(),
                tree.subtree_total(ROOT_ID) + 2 * fs.block_size
            );
        }
    }
}
