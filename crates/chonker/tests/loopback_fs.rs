//! Every engine against du or the ordinary walk, on filesystems made by fixtures/setup-fs.sh. Needs root.

mod common;

use chonker_core::engines::{scan_path, scan_vfs, ScanOpts};
use chonker_core::memtree::MemTree;
use chonker_core::meta::NodeId;
use chonker_core::store::{self, Store};
use common::{chonker, du, first_number};
use std::io::Write;
use std::path::Path;
use std::process::Command;

fn is_mounted(mnt: &str) -> bool {
    let mounted = Command::new("mountpoint").args(["-q", mnt]).status().is_ok_and(|s| s.success());
    if !mounted {
        eprintln!("skipped: {mnt} is not mounted (run: sudo bash crates/chonker/tests/fixtures/setup-fs.sh)");
    }
    mounted
}

fn check(mnt: &str) {
    if !is_mounted(mnt) {
        return;
    }
    let mnt = Path::new(mnt);
    let want = du(mnt, &[]);
    assert_eq!(first_number(&chonker(mnt, &["--bytes", "-d", "0", "--no-index"])), want);
    assert_eq!(first_number(&chonker(mnt, &["--total", "--bytes"])), want, "--total");
}

#[test]
#[ignore]
fn ext4_matches_du() {
    check("/mnt/chonker-ext4");
}

/// All there is to know about every entry, by path.
fn rows(t: &MemTree) -> Vec<String> {
    let row = |id: NodeId| {
        let m = t.meta(id);
        format!(
            "{} {:?} inode {} on {}, {} links, {} bytes, {} on disk, {} in all, changed {} and {}, {}:{}, {:?}",
            store::path(t, id).escape_ascii(),
            m.kind,
            m.inode,
            m.dev,
            m.nlink,
            m.size,
            m.alloc,
            m.subtree_total,
            m.mtime,
            t.ctime(id),
            m.uid,
            m.gid,
            t.interval(id)
        )
    };
    let mut rows: Vec<String> = (0..t.len() as NodeId).map(row).collect();
    rows.sort();
    rows
}

/// Compare a fast engine's tree of `root` with the walk's, which must have an entry with this path in it.
/// Falling back to the walk doesn't count.
fn matches_walk(root: &Path, engine: &str, some_entry: &str) {
    let opts = ScanOpts::default();
    let fast = scan_path(root, &opts, None, None).unwrap();
    assert_eq!(fast.engine, engine, "{root:?}");
    let (fast, walk) = (rows(&fast.tree), rows(&scan_vfs(root, &opts, None, None).unwrap().tree));
    for (fast, walk) in fast.iter().zip(&walk) {
        assert_eq!(fast, walk);
    }
    assert_eq!(fast.len(), walk.len());
    let entry = format!("{}{some_entry} ", root.display());
    assert!(walk.iter().any(|row| row.starts_with(&entry)), "{entry}");
}

/// Leave files that aren't on disk yet when the scan starts.
fn write_recent(mnt: &Path) {
    std::fs::create_dir_all(mnt.join("recent/moved")).unwrap();
    for i in 0..300 {
        std::fs::write(mnt.join(format!("recent/{i}")), vec![1; i * 100]).unwrap();
    }
    std::fs::rename(mnt.join("recent/7"), mnt.join("recent/moved/7")).unwrap();
    std::fs::remove_file(mnt.join("recent/8")).unwrap();
}

#[test]
#[ignore]
fn btrfs_matches_the_walk_and_du() {
    if !is_mounted("/mnt/chonker-btrfs") {
        return;
    }
    let mnt = Path::new("/mnt/chonker-btrfs");
    write_recent(mnt);
    for (folder, some_entry) in [
        ("", "/recent/moved/7"),
        ("subvolume", "/dir/file"),
        ("snapshot", "/covered/file"),
        ("big_dir", "/f1"),
    ] {
        matches_walk(&mnt.join(folder).canonicalize().unwrap(), "btrfs-tree", some_entry);
    }

    std::fs::write(mnt.join("not-on-disk-yet"), vec![1; 700_000]).unwrap();
    let total = first_number(&chonker(mnt, &["--total", "--bytes"]));
    // Only the fast way includes subvolumes; the walk stays in the one it starts from.
    let parts = [mnt.to_path_buf(), mnt.join("subvolume"), mnt.join("snapshot")];
    assert_eq!(total, parts.iter().map(|p| du(p, &[])).sum());
}

#[test]
#[ignore]
fn xfs_matches_the_walk_and_du() {
    if !is_mounted("/mnt/chonker-xfs") {
        return;
    }
    let mnt = Path::new("/mnt/chonker-xfs");
    write_recent(mnt);
    // No longer in any folder, but its inode and blocks are still there.
    let mut deleted = std::fs::File::create(mnt.join("deleted")).unwrap();
    deleted.write_all(&[1; 500_000]).unwrap();
    std::fs::remove_file(mnt.join("deleted")).unwrap();
    for (folder, some_entry) in [("", "/recent/moved/7"), ("huge_dir", "/small_link")] {
        let root = mnt.join(folder).canonicalize().unwrap();
        matches_walk(&root, "xfs-readahead", some_entry);
        assert_eq!(first_number(&chonker(&root, &["--total", "--bytes"])), du(&root, &[]), "{folder}");
    }
}
