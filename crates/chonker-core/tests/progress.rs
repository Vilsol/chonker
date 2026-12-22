use chonker_core::engines::{scan_path, ScanOpts};
use chonker_core::Progress;
use std::sync::atomic::Ordering::Relaxed;

#[test]
fn progress_counts_items_and_bytes() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    std::fs::write(dir.path().join("sub/a"), vec![0u8; 4096]).unwrap();
    std::fs::write(dir.path().join("b"), vec![0u8; 4096]).unwrap();

    let p = Progress::default();
    let scan = scan_path(dir.path(), &ScanOpts::default(), Some(&p), None).unwrap();
    assert!(p.items.load(Relaxed) >= 3, "items={}", p.items.load(Relaxed));
    assert!(p.bytes.load(Relaxed) > 0);
    assert!(scan.tree.len() >= 4);
}
