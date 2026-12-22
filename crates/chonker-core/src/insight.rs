//! Whole-subtree questions for the TUI: the biggest files, space by file type, and what has sat
//! untouched. Each covers everything below one folder and runs on all cores.

use crate::memtree::MemTree;
use crate::meta::{Kind, NodeId, ROOT_ID};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

/// Below this share of the tree, walking the folder beats sweeping every node.
const SWEEP_SHARE: usize = 16;
/// Biggest files kept per type.
pub const TYPE_TOP: usize = 8;

/// A file extension, lower-cased and zero-padded; all zeroes for "none".
pub type Ext = [u8; 12];

pub struct TypeStat {
    pub ext: Ext,
    pub bytes: u64,
    pub files: u64,
    pub top: Vec<NodeId>,
}

/// The name's extension if it looks like one: letters and digits, not all digits (`libz.so.1.3` is
/// `so`), and not the whole name (`.bashrc` has none).
pub fn ext(name: &[u8]) -> Ext {
    let mut out = [0; 12];
    let mut rest = name;
    while let Some(dot) = rest.iter().rposition(|&b| b == b'.').filter(|&d| d > 0) {
        let e = &rest[dot + 1..];
        if !e.is_empty() && e.iter().all(u8::is_ascii_digit) {
            rest = &rest[..dot];
            continue;
        }
        if (1..=out.len()).contains(&e.len()) && e.iter().all(u8::is_ascii_alphanumeric) {
            for (o, b) in out.iter_mut().zip(e) {
                *o = b.to_ascii_lowercase();
            }
        }
        break;
    }
    out
}

fn size_of(t: &MemTree, id: NodeId, apparent: bool) -> u64 {
    if apparent {
        t.apparent_total(id)
    } else {
        t.subtree_total(id)
    }
}

// Fold every file below `dir` that takes space. An inode's extra hardlinks have size 0 in the tree,
// so each file's data is seen once.
fn fold_files<A: Send>(
    t: &MemTree,
    dir: NodeId,
    apparent: bool,
    init: impl Fn() -> A + Sync,
    f: impl Fn(&mut A, NodeId, u64) + Sync,
) -> Vec<A> {
    let visit = |acc: &mut A, id: NodeId| {
        if t.kind(id) == Kind::File {
            let size = size_of(t, id, apparent);
            if size > 0 {
                f(acc, id, size);
            }
        }
    };
    if t.subtree_count(dir) as usize <= t.len() / SWEEP_SHARE {
        let mut acc = init();
        let mut stack = vec![dir];
        while let Some(id) = stack.pop() {
            visit(&mut acc, id);
            stack.extend_from_slice(t.children(id));
        }
        return vec![acc];
    }
    let (lft, rgt) = t.interval(dir);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let step = t.len().div_ceil(threads);
    std::thread::scope(|s| {
        let hs: Vec<_> = (0..t.len())
            .step_by(step)
            .map(|lo| {
                let (init, visit) = (&init, &visit);
                s.spawn(move || {
                    let mut acc = init();
                    for id in lo as NodeId..(lo + step).min(t.len()) as NodeId {
                        if (lft..=rgt).contains(&t.interval(id).0) {
                            visit(&mut acc, id);
                        }
                    }
                    acc
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    })
}

// Keep the `limit` largest (size, id) pairs.
fn keep(heap: &mut BinaryHeap<Reverse<(u64, NodeId)>>, limit: usize, item: (u64, NodeId)) {
    if heap.len() < limit {
        heap.push(Reverse(item));
    } else if let Some(mut least) = heap.peek_mut() {
        if item > least.0 {
            *least = Reverse(item);
        }
    }
}
fn largest_first(heap: BinaryHeap<Reverse<(u64, NodeId)>>) -> Vec<NodeId> {
    heap.into_sorted_vec().into_iter().map(|Reverse((_, id))| id).collect()
}

/// The `limit` biggest files below `dir`, largest first, optionally of one type.
pub fn biggest_files(
    t: &MemTree,
    dir: NodeId,
    apparent: bool,
    only: Option<Ext>,
    limit: usize,
) -> Vec<NodeId> {
    let parts = fold_files(t, dir, apparent, BinaryHeap::new, |heap, id, size| {
        if only.is_none_or(|e| ext(t.name(id)) == e) {
            keep(heap, limit, (size, id));
        }
    });
    let mut all = BinaryHeap::new();
    for Reverse(item) in parts.into_iter().flatten() {
        keep(&mut all, limit, item);
    }
    largest_first(all)
}

/// Space by file extension below `dir`, largest first.
pub fn types(t: &MemTree, dir: NodeId, apparent: bool) -> Vec<TypeStat> {
    type Acc = HashMap<Ext, (u64, u64, BinaryHeap<Reverse<(u64, NodeId)>>)>;
    let parts = fold_files(t, dir, apparent, Acc::new, |map, id, size| {
        let e = map.entry(ext(t.name(id))).or_default();
        e.0 += size;
        e.1 += 1;
        keep(&mut e.2, TYPE_TOP, (size, id));
    });
    let mut all = Acc::new();
    for (ext, (bytes, files, top)) in parts.into_iter().flatten() {
        let e = all.entry(ext).or_default();
        e.0 += bytes;
        e.1 += files;
        for Reverse(item) in top {
            keep(&mut e.2, TYPE_TOP, item);
        }
    }
    let mut out: Vec<TypeStat> = all
        .into_iter()
        .map(|(ext, (bytes, files, top))| TypeStat { ext, bytes, files, top: largest_first(top) })
        .collect();
    out.sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes).then(a.ext.cmp(&b.ext)));
    out
}

/// When each node, or anything below it, last changed (seconds). A folder's own change time counts:
/// it moves when entries come or go.
pub fn last_changes(t: &MemTree) -> Vec<u32> {
    let own = |id: NodeId| match t.ctime(id) {
        0 => t.mtime(id).clamp(0, u32::MAX as i64) as u32,
        c => c,
    };
    let mut out: Vec<u32> = (0..t.len() as NodeId).map(own).collect();
    for id in (1..t.len()).rev() {
        let p = t.parent(id as NodeId) as usize;
        out[p] = out[p].max(out[id]);
    }
    out
}

/// What below `dir` hasn't changed since `cutoff`: whole folders where possible, else single files.
pub fn untouched(t: &MemTree, changes: &[u32], dir: NodeId, cutoff: u32) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = vec![dir];
    while let Some(id) = stack.pop() {
        for &c in t.children(id) {
            if changes[c as usize] < cutoff {
                if t.subtree_total(c) > 0 {
                    out.push(c)
                }
            } else {
                stack.push(c)
            }
        }
    }
    debug_assert!(!out.contains(&ROOT_ID));
    out
}

/// What deleting a set of entries would do.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Freed {
    pub bytes: u64,
    pub items: u64,
    /// Data that stays because names outside the set still point to it.
    pub kept: u64,
}

/// Effect of deleting `ids` (none inside another) and everything below them.
pub fn freed(t: &MemTree, ids: &[NodeId]) -> Freed {
    let mut out = Freed::default();
    let mut links: HashMap<(u64, u64), (u64, u64, u64)> = HashMap::new(); // seen, total, bytes
    let mut stack = ids.to_vec();
    while let Some(id) = stack.pop() {
        out.items += 1;
        stack.extend_from_slice(t.children(id));
        if t.kind(id) != Kind::Dir && t.nlink(id) > 1 {
            links.entry(t.inode(id)).or_insert((0, t.nlink(id), t.own_alloc(id))).0 += 1;
        } else {
            out.bytes += t.own_alloc(id);
        }
    }
    for (seen, total, bytes) in links.into_values() {
        if seen >= total {
            out.bytes += bytes
        } else {
            out.kept += bytes
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memtree::MemTreeBuilder;

    #[test]
    fn extensions() {
        for (name, want) in [
            ("a.MKV", "mkv"),
            ("x.tar.gz", "gz"),
            ("libz.so.1.3.1", "so"),
            (".bashrc", ""),
            ("README", ""),
            ("v1.2", ""),
            ("dot.", ""),
            ("a.b-c", ""),
            ("x.waytoolongextension", ""),
            (".config.json", "json"),
            ("7.7", ""),
        ] {
            let e = ext(name.as_bytes());
            assert_eq!(std::str::from_utf8(&e).unwrap().trim_end_matches('\0'), want, "{name}");
        }
    }

    // d0/ .. d9/ of 3000 files each, plus a hardlink pair across two of them.
    fn tree() -> MemTree {
        let mut b = MemTreeBuilder::new(b"/r".to_vec(), 9);
        for d in 0..10u64 {
            let dir = b.add(ROOT_ID, format!("d{d}"), Kind::Dir, 100 + d, 9, 1, 0, 4096, 0, 0, 0);
            b.set_ctime(dir, 1000 * d as i64);
            for i in 0..3000u64 {
                let ino = 1000 + d * 3000 + i;
                let id = b.add(
                    dir,
                    format!("f{i}.{}", ["txt", "rs", "bin"][i as usize % 3]),
                    Kind::File,
                    ino,
                    9,
                    1,
                    ino * 2,
                    ino,
                    0,
                    0,
                    0,
                );
                b.set_ctime(id, 1000 * d as i64 + i as i64 % 7);
            }
            if d < 2 {
                b.add(dir, "link.iso", Kind::File, 7, 9, 2, 1 << 30, 1 << 30, 0, 0, 0);
            }
        }
        b.finish()
    }

    #[test]
    fn views_match_a_plain_count() {
        let t = tree();
        let d3 = *t.children(ROOT_ID).iter().find(|&&c| t.name(c) == b"d3").unwrap();
        for dir in [ROOT_ID, d3] {
            // sweep, then walk
            let below = |id: NodeId| {
                let (l, r) = t.interval(dir);
                (l..=r).contains(&t.interval(id).0)
            };
            let mut files: Vec<(u64, NodeId)> = (0..t.len() as NodeId)
                .filter(|&id| t.kind(id) == Kind::File && below(id))
                .map(|id| (t.subtree_total(id), id))
                .filter(|f| f.0 > 0)
                .collect();
            files.sort_unstable_by(|a, b| b.cmp(a));
            let ids = |f: &[(u64, NodeId)]| f.iter().map(|x| x.1).collect::<Vec<_>>();
            assert_eq!(biggest_files(&t, dir, false, None, 50), ids(&files[..50]));
            let rs = ext(b"x.rs");
            let only: Vec<_> = files.iter().copied().filter(|f| ext(t.name(f.1)) == rs).collect();
            assert_eq!(biggest_files(&t, dir, false, Some(rs), 20), ids(&only[..20]));
            let types = types(&t, dir, false);
            assert_eq!(types.iter().map(|s| s.bytes).sum::<u64>(), files.iter().map(|f| f.0).sum::<u64>());
            assert_eq!(types.iter().map(|s| s.files).sum::<u64>(), files.len() as u64);
            let stat = types.iter().find(|s| s.ext == rs).unwrap();
            assert_eq!(
                (stat.files, &stat.top[..]),
                (1000 * if dir == ROOT_ID { 10 } else { 1 }, &ids(&only[..TYPE_TOP])[..])
            );
        }
        assert_eq!(types(&t, ROOT_ID, false)[0].files, 1, "hardlinked data counts once");
    }

    #[test]
    fn freed_counts_hardlinks_honestly() {
        let mut b = MemTreeBuilder::new(b"/r".to_vec(), 9);
        let d = b.add(ROOT_ID, "d", Kind::Dir, 2, 9, 2, 0, 4, 0, 0, 0);
        let one = b.add(d, "one", Kind::File, 5, 9, 2, 0, 100, 0, 0, 0);
        let two = b.add(ROOT_ID, "two", Kind::File, 5, 9, 2, 0, 100, 0, 0, 0);
        // Two more links elsewhere.
        let outside = b.add(ROOT_ID, "outside", Kind::File, 6, 9, 3, 0, 50, 0, 0, 0);
        let t = b.finish();
        let f = |ids: &[NodeId]| {
            let f = freed(&t, ids);
            (f.bytes, f.items, f.kept)
        };
        assert_eq!(f(&[one]), (0, 1, 100));
        assert_eq!(f(&[d]), (4, 2, 100));
        assert_eq!(f(&[d, two]), (104, 3, 0));
        assert_eq!(f(&[outside]), (0, 1, 50));
        assert_eq!(f(&[]), (0, 0, 0));
    }

    #[test]
    fn untouched_reports_whole_folders_or_single_files() {
        let mut b = MemTreeBuilder::new(b"/r".to_vec(), 9);
        let mut add = |p, n: &str, k, ctime, mtime| {
            let id = b.add(p, n, k, 1, 9, 1, 10, 10, mtime, 0, 0);
            b.set_ctime(id, ctime);
            id
        };
        let old = add(ROOT_ID, "old", Kind::Dir, 50, 0);
        add(old, "a", Kind::File, 10, 0);
        let mixed = add(ROOT_ID, "mixed", Kind::Dir, 50, 0);
        let stale = add(mixed, "stale", Kind::File, 20, 0);
        add(mixed, "fresh", Kind::File, 200, 0);
        add(mixed, "backdated", Kind::File, 200, 1); // installed recently with an ancient mtime
        let grown = add(ROOT_ID, "grown", Kind::Dir, 200, 0); // something was added or removed
        let kept = add(grown, "kept", Kind::File, 20, 0);
        let undated = add(ROOT_ID, "undated", Kind::File, 0, 30); // no ctime: mtime decides
        let t = b.finish();
        let changes = last_changes(&t);
        assert_eq!((changes[old as usize], changes[ROOT_ID as usize]), (50, 200));
        let mut got = untouched(&t, &changes, ROOT_ID, 100);
        got.sort_unstable();
        assert_eq!(got, [old, stale, kept, undated]);
    }
}
