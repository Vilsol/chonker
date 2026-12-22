use chonker_core::engines::{scan_vfs, ScanOpts};
use chonker_core::meta::ROOT_ID;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

// Allocated bytes by a plain recursive walk, hardlinks once.
fn du_alloc(root: &Path) -> u64 {
    fn walk(dir: &Path, seen: &mut std::collections::HashSet<(u64, u64)>, acc: &mut u64) {
        for ent in std::fs::read_dir(dir).unwrap() {
            let p = ent.unwrap().path();
            let md = std::fs::symlink_metadata(&p).unwrap();
            let counts = if md.nlink() > 1 { seen.insert((md.dev(), md.ino())) } else { true };
            if counts {
                *acc += md.blocks() * 512;
            }
            if md.file_type().is_dir() {
                walk(&p, seen, acc);
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    let md = std::fs::symlink_metadata(root).unwrap();
    let mut acc = md.blocks() * 512; // root's own alloc
    if md.nlink() > 1 {
        seen.insert((md.dev(), md.ino()));
    }
    walk(root, &mut seen, &mut acc);
    acc
}

fn fixture() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::write(p.join("a.txt"), vec![1u8; 3000]).unwrap();
    std::fs::create_dir(p.join("sub")).unwrap();
    std::fs::write(p.join("sub/b.txt"), vec![2u8; 9000]).unwrap();
    std::fs::create_dir(p.join("sub/deep")).unwrap();
    std::fs::write(p.join("sub/deep/c.txt"), vec![3u8; 100]).unwrap();
    std::os::unix::fs::symlink("a.txt", p.join("ln")).unwrap();
    std::fs::write(p.join("h1"), vec![4u8; 4096]).unwrap();
    std::fs::hard_link(p.join("h1"), p.join("h2")).unwrap(); // hardlink pair -> count once
    d
}

#[test]
fn parallel_walk_matches_independent_du() {
    let d = fixture();
    let t = scan_vfs(d.path(), &ScanOpts { one_file_system: true, threads: 8 }, None, None).unwrap().tree;
    assert_eq!(t.subtree_total(ROOT_ID), du_alloc(d.path()));
}

#[test]
fn parallel_walk_is_deterministic_under_threads() {
    let d = fixture();
    let expect = scan_vfs(d.path(), &ScanOpts { one_file_system: true, threads: 1 }, None, None)
        .unwrap()
        .tree
        .subtree_total(ROOT_ID);
    for _ in 0..25 {
        let t =
            scan_vfs(d.path(), &ScanOpts { one_file_system: true, threads: 16 }, None, None).unwrap().tree;
        assert_eq!(t.subtree_total(ROOT_ID), expect);
    }
}

#[test]
fn empty_root_terminates_with_just_root() {
    let d = tempfile::tempdir().unwrap();
    let r = scan_vfs(d.path(), &ScanOpts { one_file_system: true, threads: 8 }, None, None).unwrap();
    assert_eq!(r.tree.len(), 1, "only the root node");
    assert!(r.skipped.is_empty());
}

#[test]
fn deep_narrow_chain_is_fully_walked() {
    let d = tempfile::tempdir().unwrap();
    let mut p = d.path().to_path_buf();
    for i in 0..50 {
        p = p.join(format!("d{i}"));
        std::fs::create_dir(&p).unwrap();
    }
    std::fs::write(p.join("leaf"), vec![9u8; 1234]).unwrap();
    // Many threads and never more than one folder to read: workers mostly wait.
    let t = scan_vfs(d.path(), &ScanOpts { one_file_system: true, threads: 16 }, None, None).unwrap().tree;
    assert_eq!(t.subtree_total(ROOT_ID), du_alloc(d.path()));
}

#[test]
fn broken_symlink_counted_not_followed() {
    let d = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink("nowhere-target", d.path().join("dangling")).unwrap();
    let r = scan_vfs(d.path(), &ScanOpts { one_file_system: true, threads: 4 }, None, None).unwrap();
    assert_eq!(chonker_core::store::Store::child_ids(&r.tree, ROOT_ID).len(), 1);
    assert!(r.skipped.is_empty());
}
