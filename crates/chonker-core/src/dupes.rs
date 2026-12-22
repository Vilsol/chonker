//! Files with identical contents. Reading is what costs, so candidates are narrowed first: by exact
//! size, then by a few samples, and only what still matches is read in full.

use crate::memtree::MemTree;
use crate::meta::{Kind, NodeId};
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use xxhash_rust::xxh3::Xxh3;

/// Smaller files are left alone: they are many, and free little.
pub const MIN_SIZE: u64 = 1 << 20;
const SAMPLE: usize = 16 << 10;
// Few enough readers to leave the disk usable.
const READERS: usize = 4;

/// Files sharing one content; at least two, each a different inode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub files: Vec<NodeId>,
}

#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub stop: AtomicBool,
}

/// Files below `dir` that share their size with another, grouped by it. `skip` prunes folders.
pub fn candidates(t: &MemTree, dir: NodeId, skip: impl Fn(NodeId) -> bool) -> Vec<Vec<NodeId>> {
    let mut by_size: HashMap<u64, Vec<NodeId>> = HashMap::new();
    let mut linked: HashSet<(u64, u64)> = HashSet::new();
    let mut stack = vec![dir];
    while let Some(id) = stack.pop() {
        for &c in t.children(id) {
            match t.kind(c) {
                // Names of one inode are not copies: they take no extra space.
                Kind::File if t.own_size(c) >= MIN_SIZE && (t.nlink(c) <= 1 || linked.insert(t.inode(c))) => {
                    by_size.entry(t.own_size(c)).or_default().push(c);
                }
                // A folder holds no big file unless it is that big, sparse files aside.
                Kind::Dir if t.apparent_total(c).max(t.subtree_total(c)) >= MIN_SIZE && !skip(c) => {
                    stack.push(c)
                }
                _ => {}
            }
        }
    }
    let mut out: Vec<Vec<NodeId>> = by_size.into_values().filter(|g| g.len() > 1).collect();
    out.sort_by_key(|g| std::cmp::Reverse(t.own_size(g[0]) * (g.len() as u64 - 1)));
    out
}

/// Split `candidates` into groups of truly identical files. Files that changed since the scan or
/// can't be read are left out. None if stopped.
pub fn compare(
    t: &MemTree,
    candidates: Vec<Vec<NodeId>>,
    path: impl Fn(NodeId) -> PathBuf + Sync,
    progress: &Progress,
) -> Option<Vec<Group>> {
    let samples = hash_all(t, &candidates, &path, progress, |f, len| {
        let mut h = Xxh3::new();
        let mut buf = vec![0; SAMPLE];
        for at in [0, len / 2, len - SAMPLE as u64] {
            f.read_exact_at(&mut buf, at).ok()?;
            h.update(&buf);
        }
        Some(h.digest128())
    });
    let alike = split(candidates, &samples);
    progress.total.store(alike.iter().flatten().map(|&id| t.own_size(id)).sum(), Relaxed);
    let full = hash_all(t, &alike, &path, progress, |f, len| {
        let _ = rustix::fs::fadvise(f, 0, 0, rustix::fs::Advice::Sequential);
        let mut h = Xxh3::new();
        let mut buf = vec![0; 1 << 20];
        let mut at = 0;
        while at < len {
            if progress.stop.load(Relaxed) {
                return None;
            }
            let n = (len - at).min(buf.len() as u64) as usize;
            f.read_exact_at(&mut buf[..n], at).ok()?;
            h.update(&buf[..n]);
            at += n as u64;
            progress.done.fetch_add(n as u64, Relaxed);
        }
        // Don't crowd out what other programs have cached.
        let _ = rustix::fs::fadvise(f, 0, 0, rustix::fs::Advice::DontNeed);
        Some(h.digest128())
    });
    if progress.stop.load(Relaxed) {
        return None;
    }
    Some(split(alike, &full).into_iter().map(|files| Group { files }).collect())
}

fn split(groups: Vec<Vec<NodeId>>, hashes: &HashMap<NodeId, u128>) -> Vec<Vec<NodeId>> {
    groups
        .into_iter()
        .flat_map(|g| {
            let mut by_hash: HashMap<u128, Vec<NodeId>> = HashMap::new();
            for id in g {
                if let Some(&h) = hashes.get(&id) {
                    by_hash.entry(h).or_default().push(id);
                }
            }
            by_hash.into_values().filter(|g| g.len() > 1)
        })
        .collect()
}

fn hash_all(
    t: &MemTree,
    groups: &[Vec<NodeId>],
    path: &(impl Fn(NodeId) -> PathBuf + Sync),
    progress: &Progress,
    hash: impl Fn(&std::fs::File, u64) -> Option<u128> + Sync,
) -> HashMap<NodeId, u128> {
    let files: Vec<NodeId> = groups.iter().flatten().copied().collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        let hs: Vec<_> = (0..READERS)
            .map(|_| {
                s.spawn(|| {
                    yield_to_others();
                    let mut out = vec![];
                    while let Some(&id) =
                        files.get(next.fetch_add(1, Relaxed)).filter(|_| !progress.stop.load(Relaxed))
                    {
                        if let Some(h) = open_same(t, id, &path(id)).and_then(|f| hash(&f, t.own_size(id))) {
                            out.push((id, h));
                        }
                    }
                    out
                })
            })
            .collect();
        hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
    })
}

// Lowest normal disk priority for this thread; best effort.
fn yield_to_others() {
    const WHO_THREAD: libc::c_int = 1;
    const BEST_EFFORT_LOWEST: libc::c_int = (2 << 13) | 7;
    // SAFETY: plain integers; 0 means the calling thread.
    unsafe {
        libc::syscall(libc::SYS_ioprio_set, WHO_THREAD, 0, BEST_EFFORT_LOWEST);
    }
}

// Open `path` if it is still the file that was scanned.
fn open_same(t: &MemTree, id: NodeId, path: &Path) -> Option<std::fs::File> {
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    unchanged(t, id, &f.metadata().ok()?).then_some(f)
}

/// Whether `md` still describes the file that was scanned as `id`.
pub fn unchanged(t: &MemTree, id: NodeId, md: &std::fs::Metadata) -> bool {
    md.is_file() && md.ino() == t.inode(id).1 && md.len() == t.own_size(id) && md.mtime() == t.mtime(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::{scan_vfs, ScanOpts};
    use crate::meta::ROOT_ID;
    use std::fs;

    #[test]
    fn finds_exactly_the_identical_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let p = |n: &str| root.join(n);
        fs::create_dir_all(p("a/skipped")).unwrap();
        let mut data: Vec<u8> = (0..3_000_000u32).map(|i| ((i * 7) >> 3) as u8).collect();
        fs::write(p("one"), &data).unwrap();
        fs::write(p("a/two"), &data).unwrap();
        fs::write(p("a/skipped/three"), &data).unwrap();
        fs::write(p("small1"), b"same").unwrap();
        fs::write(p("small2"), b"same").unwrap();
        fs::hard_link(p("one"), p("link")).unwrap();
        fs::write(p("stale"), &data).unwrap();
        std::os::unix::fs::symlink(p("one"), p("symlink")).unwrap();
        // Same size, same samples, one byte apart in between.
        data[500_000] ^= 1;
        fs::write(p("nearly"), &data).unwrap();
        fs::write(p("nearly2"), &data).unwrap();
        fs::write(p("late"), &data).unwrap();
        let t = scan_vfs(&root, &ScanOpts::default(), None, None).unwrap().tree;
        fs::write(p("late"), b"changed since").unwrap();
        fs::remove_file(p("stale")).unwrap();

        let path = |id| PathBuf::from(String::from_utf8(crate::store::path(&t, id)).unwrap());
        let c = candidates(&t, ROOT_ID, |id| t.name(id) == b"skipped");
        assert_eq!(
            c.iter().map(Vec::len).collect::<Vec<_>>(),
            [6],
            "one of the linked names, no small or skipped files"
        );
        let progress = Progress::default();
        let mut groups: Vec<Vec<String>> = compare(&t, c.clone(), path, &progress)
            .unwrap()
            .into_iter()
            .map(|g| {
                let mut n: Vec<_> = g
                    .files
                    .iter()
                    .map(|&f| String::from_utf8_lossy(t.name(f)).replace("link", "one"))
                    .collect();
                n.sort();
                n
            })
            .collect();
        groups.sort();
        assert_eq!(groups, [["nearly", "nearly2"], ["one", "two"]]);
        assert_eq!(progress.done.load(Relaxed), progress.total.load(Relaxed));

        progress.stop.store(true, Relaxed);
        assert!(compare(&t, c, path, &progress).is_none());
    }
}
