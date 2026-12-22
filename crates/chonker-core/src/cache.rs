//! Where scan caches are kept, and whether one is still good.

use crate::cache_store;
use std::path::{Path, PathBuf};
use xxhash_rust::xxh3::xxh3_64;

pub fn cache_dir() -> PathBuf {
    let base = dirs::cache_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("chonker")
}

// One cache per folder and set of flags that change what a scan finds.
fn cache_key(root: &Path, cross_mounts: bool) -> String {
    let real = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut bytes = real.as_os_str().as_encoded_bytes().to_vec();
    bytes.push(cross_mounts as u8);
    format!("{:016x}", xxh3_64(&bytes))
}

pub fn cache_path(root: &Path, cross_mounts: bool) -> PathBuf {
    cache_dir().join(format!("{}.chonk", cache_key(root, cross_mounts)))
}

/// Mark every cached scan that covers `root` as stale: its own, and those of the folders above it.
pub fn expire_covering(root: &Path) {
    for dir in root.ancestors() {
        for cross_mounts in [false, true] {
            let _ = cache_store::expire(&cache_path(dir, cross_mounts));
        }
    }
}

/// Whether the cache file `db` can stand in for a scan of `root`: complete, less than `ttl_secs` old,
/// and with nothing added to or removed from `root` itself since.
pub fn is_fresh(db: &Path, root: &Path, ttl_secs: u64) -> bool {
    let Some(hdr) = cache_store::read_header(db) else { return false };
    if !hdr.complete {
        return false;
    }
    if crate::unix_now() - hdr.scanned_at >= ttl_secs as i64 {
        return false;
    }
    let Ok(meta) = std::fs::metadata(root) else { return false };
    let root_mtime = meta
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(-1);
    root_mtime == hdr.root_mtime
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_is_stable_and_flag_sensitive() {
        let key = |cross_mounts| cache_key(Path::new("/tmp"), cross_mounts);
        assert_eq!(key(false), key(false));
        assert_ne!(key(false), key(true));
    }

    #[test]
    fn is_fresh_matrix() {
        use crate::cache_store::write_cache;
        use crate::engines::{scan_path, ScanOpts};
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"hello").unwrap();
        let scan = scan_path(dir.path(), &ScanOpts::default(), None, None).unwrap();
        let elsewhere = tempfile::tempdir().unwrap(); // writing into `dir` would change its mtime
        let db = elsewhere.path().join("c.chonk");
        write_cache(&scan.tree, &db, &scan.fs.to_string(), scan.engine, scan.tree.scan_dev, None).unwrap();

        assert!(is_fresh(&db, dir.path(), 3600), "fresh cache");
        assert!(!is_fresh(&db, dir.path(), 0), "ttl 0 -> stale");
        assert!(!is_fresh(Path::new("/no/such.chonk"), dir.path(), 3600), "missing -> false");

        let bad = elsewhere.path().join("bad.chonk");
        std::fs::write(&bad, b"CHONKC").unwrap();
        assert!(!is_fresh(&bad, dir.path(), 3600), "truncated -> false");
    }
}
