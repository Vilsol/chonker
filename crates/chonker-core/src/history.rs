//! What changed since an earlier scan. Every scan leaves a small record of all entries of at least
//! `MIN_SIZE`; `diff` explains the difference between a record and a current tree.

use crate::memtree::MemTree;
use crate::meta::{Kind, NodeId, ROOT_ID};
use std::collections::HashMap;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use xxhash_rust::xxh3::xxh3_64;

/// Smaller entries are not recorded, which keeps a record of a whole disk to a few MB.
pub const MIN_SIZE: u64 = 1 << 20;
const MAGIC: &[u8; 8] = b"CHONKH1\0";

/// An earlier scan's sizeable entries. Entry 0 is the root; parents come before children.
#[derive(Default)]
pub struct Past {
    pub time: i64,
    pub root: PathBuf,
    parent: Vec<u32>,
    size: Vec<u64>,
    inode: Vec<u64>,
    kind: Vec<u8>,
    name_end: Vec<u32>,
    names: Vec<u8>,
    /// children[child_start[i]..child_start[i + 1]] are entry i's.
    child_start: Vec<u32>,
    children: Vec<u32>,
}

impl Past {
    fn push(&mut self, parent: u32, name: &[u8], kind: Kind, inode: u64, size: u64) {
        self.parent.push(parent);
        self.size.push(size);
        self.inode.push(inode);
        self.kind.push(kind as u8);
        self.names.extend_from_slice(name);
        self.name_end.push(self.names.len() as u32);
    }
    fn index_children(&mut self) {
        let n = self.parent.len();
        self.child_start = vec![0; n + 1];
        for &p in &self.parent[1..] {
            self.child_start[p as usize + 1] += 1;
        }
        for i in 0..n {
            self.child_start[i + 1] += self.child_start[i];
        }
        let mut at = self.child_start.clone();
        self.children = vec![0; n - 1];
        for i in 1..n {
            let a = &mut at[self.parent[i] as usize];
            self.children[*a as usize] = i as u32;
            *a += 1;
        }
    }

    pub fn len(&self) -> usize {
        self.parent.len()
    }
    pub fn is_empty(&self) -> bool {
        self.parent.is_empty()
    }
    pub fn size(&self, i: u32) -> u64 {
        self.size[i as usize]
    }
    pub fn kind(&self, i: u32) -> Kind {
        Kind::from_u8(self.kind[i as usize]).unwrap_or(Kind::Other)
    }
    pub fn name(&self, i: u32) -> &[u8] {
        let start = if i == 0 { 0 } else { self.name_end[i as usize - 1] };
        &self.names[start as usize..self.name_end[i as usize] as usize]
    }
    fn children(&self, i: u32) -> &[u32] {
        &self.children[self.child_start[i as usize] as usize..self.child_start[i as usize + 1] as usize]
    }
    /// Path of entry `i` relative to entry `top`.
    pub fn path(&self, mut i: u32, top: u32) -> PathBuf {
        let mut names = vec![];
        while i != top && i != 0 {
            names.push(std::ffi::OsStr::from_bytes(self.name(i)));
            i = self.parent[i as usize];
        }
        names.iter().rev().collect()
    }
    /// The entry at `path`, if this record covers it.
    pub fn find(&self, path: &Path) -> Option<u32> {
        path.strip_prefix(&self.root).ok()?.components().try_fold(0, |at, part| {
            self.children(at).iter().copied().find(|&c| self.name(c) == part.as_os_str().as_bytes())
        })
    }

    pub fn of(t: &MemTree, time: i64) -> Past {
        let mut out = Past {
            time,
            root: std::ffi::OsString::from_vec(t.name(ROOT_ID).to_vec()).into(),
            ..Past::default()
        };
        out.push(0, b"", Kind::Dir, t.inode(ROOT_ID).1, t.subtree_total(ROOT_ID));
        let mut stack = vec![(ROOT_ID, 0)];
        while let Some((id, at)) = stack.pop() {
            for &c in t.children(id) {
                if t.subtree_total(c) < MIN_SIZE {
                    continue;
                }
                out.push(at, t.name(c), t.kind(c), t.inode(c).1, t.subtree_total(c));
                if t.kind(c) == Kind::Dir {
                    stack.push((c, out.len() as u32 - 1));
                }
            }
        }
        out.index_children();
        out
    }

    /// The same from a `--save` file.
    pub fn from_saved(db: &Path) -> crate::Result<Past> {
        let conn = rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let (root, time): (Vec<u8>, i64) =
            conn.query_row("SELECT root, scanned_at FROM scan WHERE complete=1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        let mut out = Past { time, root: std::ffi::OsString::from_vec(root).into(), ..Past::default() };
        let mut index: HashMap<i64, u32> = HashMap::new();
        // Ids are handed out parent first.
        let mut stmt = conn.prepare(
            "SELECT id, parent_id, name, kind, inode, subtree_total FROM nodes
             WHERE subtree_total >= ?1 OR id = 0 ORDER BY id",
        )?;
        let mut rows = stmt.query([MIN_SIZE as i64])?;
        while let Some(r) = rows.next()? {
            let (id, parent): (i64, Option<i64>) = (r.get(0)?, r.get(1)?);
            let name: Vec<u8> = if id == 0 { vec![] } else { r.get(2)? };
            let Some(at) = parent.map_or(Some(0), |p| index.get(&p).copied()) else { continue };
            index.insert(id, out.len() as u32);
            out.push(
                at,
                &name,
                Kind::from_u8(r.get::<_, i64>(3)? as u8).unwrap_or(Kind::Other),
                r.get::<_, i64>(4)? as u64,
                r.get::<_, i64>(5)? as u64,
            );
        }
        if out.is_empty() {
            return Err(crate::Error::Unsupported("saved scan is empty".into()));
        }
        out.index_children();
        Ok(out)
    }

    fn to_bytes(&self) -> Vec<u8> {
        let root = self.root.as_os_str().as_bytes();
        let mut b = MAGIC.to_vec();
        b.extend(self.time.to_le_bytes());
        for n in [root.len(), self.len(), self.names.len()] {
            b.extend((n as u64).to_le_bytes());
        }
        b.extend(root);
        for v in &self.size {
            b.extend(v.to_le_bytes());
        }
        for v in &self.inode {
            b.extend(v.to_le_bytes());
        }
        for v in self.parent.iter().chain(&self.name_end) {
            b.extend(v.to_le_bytes());
        }
        b.extend(&self.kind);
        b.extend(&self.names);
        let sum = xxh3_64(&b);
        b.extend(sum.to_le_bytes());
        b
    }

    fn from_bytes(b: &[u8]) -> Option<Past> {
        let (b, sum) = b.split_at_checked(b.len().checked_sub(8)?)?;
        if xxh3_64(b).to_le_bytes() != sum {
            return None;
        }
        let mut rest = b.strip_prefix(MAGIC)?;
        let mut take = |n: usize| {
            let (a, r) = rest.split_at_checked(n)?;
            rest = r;
            Some(a)
        };
        let time = i64::from_le_bytes(take(8)?.try_into().ok()?);
        let mut num = || Some(u64::from_le_bytes(take(8)?.try_into().ok()?) as usize);
        let (root_len, n, names_len) = (num()?, num()?, num()?);
        let root = PathBuf::from(std::ffi::OsString::from_vec(take(root_len)?.to_vec()));
        let u64s = |b: &[u8]| {
            b.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect::<Vec<_>>()
        };
        let u32s = |b: &[u8]| {
            b.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect::<Vec<_>>()
        };
        let (size, inode) = (u64s(take(n.checked_mul(8)?)?), u64s(take(n * 8)?));
        let (parent, name_end) = (u32s(take(n * 4)?), u32s(take(n * 4)?));
        let (kind, names) = (take(n)?.to_vec(), take(names_len)?.to_vec());
        let ordered = parent.iter().enumerate().all(|(i, &p)| (p as usize) < i.max(1))
            && name_end.is_sorted()
            && name_end.last().is_some_and(|&e| e as usize == names_len);
        if !ordered {
            return None;
        }
        let mut out = Past { time, root, parent, size, inode, kind, name_end, names, ..Past::default() };
        out.index_children();
        Some(out)
    }
}

// ── Records on disk ────────────────────────────────────────────────────────────

/// A stored record: when, of what, and where to load it from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub time: i64,
    pub file: PathBuf,
}

pub fn dir() -> Option<PathBuf> {
    Some(dirs::data_dir()?.join("chonker/history"))
}

fn folder(history: &Path, root: &Path) -> PathBuf {
    history.join(format!("{:016x}", xxh3_64(root.as_os_str().as_bytes())))
}

fn stored(folder: &Path) -> Vec<Record> {
    let mut out: Vec<Record> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let time = e.file_name().to_str()?.strip_suffix(".hist")?.parse().ok()?;
            Some(Record { time, file: e.path() })
        })
        .collect();
    out.sort_by_key(|r| r.time);
    out
}

/// Store a record, and drop older ones that are no longer worth their space.
pub fn store(history: &Path, past: &Past) -> crate::Result<()> {
    if past.len() <= 1 {
        return Ok(()); // nothing sizeable, nothing to compare
    }
    let folder = folder(history, &past.root);
    std::fs::create_dir_all(&folder)?;
    let tmp = folder.join(format!("{}.tmp", std::process::id()));
    std::fs::write(&tmp, past.to_bytes())?;
    std::fs::rename(&tmp, folder.join(format!("{}.hist", past.time)))?;
    let all = stored(&folder);
    let times: Vec<i64> = all.iter().map(|r| r.time).collect();
    let keep = worth_keeping(&times, crate::unix_now());
    for (r, _) in all.iter().zip(keep).filter(|(_, k)| !k) {
        let _ = std::fs::remove_file(&r.file);
    }
    Ok(())
}

// The first of every hour for a day, of every day for two weeks, of every week for three months, then
// of every 30 days; always the newest.
fn worth_keeping(times: &[i64], now: i64) -> Vec<bool> {
    let slot = |t: i64| {
        const DAY: i64 = 86_400;
        let len = match (now - t) / DAY {
            ..1 => 3_600,
            1..14 => DAY,
            14..90 => 7 * DAY,
            _ => 30 * DAY,
        };
        (len, t.div_euclid(len))
    };
    (0..times.len()).map(|i| i + 1 == times.len() || i == 0 || slot(times[i]) != slot(times[i - 1])).collect()
}

/// Records covering `root`, oldest first: its own, and those of folders above it.
pub fn covering(history: &Path, root: &Path) -> Vec<Record> {
    let mut out: Vec<Record> = root.ancestors().flat_map(|r| stored(&folder(history, r))).collect();
    out.sort_by_key(|r| r.time);
    out
}

pub fn load(r: &Record) -> Option<Past> {
    Past::from_bytes(&std::fs::read(&r.file).ok()?)
}

// ── Comparing ──────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// The entry now; None if it is gone.
    pub node: Option<NodeId>,
    /// The entry then; None if it didn't exist or was under `MIN_SIZE`.
    pub past: Option<u32>,
    pub delta: i64,
    /// Not the entry's whole change but what its listed contents leave unexplained.
    pub rest: bool,
    /// Where it was before, if it moved.
    pub moved_from: Option<u32>,
}

pub struct Diff {
    pub changes: Vec<Change>,
    pub total: i64,
    /// Size then of every entry that exists in both.
    pub was: HashMap<NodeId, u64>,
}

/// What explains the change below `dir`, which was entry `top` of `past`. The changes add up to `total`.
pub fn diff(t: &MemTree, dir: NodeId, past: &Past, top: u32) -> Diff {
    let mut d = Differ { t, past, changes: vec![], was: HashMap::new() };
    d.explain(dir, top);
    let (mut changes, was) = (d.changes, d.was);
    // An entry that is gone and one that is new but has the same inode are one that moved. Recycled
    // inode numbers are told apart by size.
    let gone: HashMap<(u64, u8), usize> = changes
        .iter()
        .enumerate()
        .filter(|(_, c)| c.node.is_none())
        .map(|(i, c)| {
            let p = c.past.unwrap() as usize;
            ((past.inode[p], past.kind[p]), i)
        })
        .collect();
    let mut drop = vec![false; changes.len()];
    for i in 0..changes.len() {
        let (Some(id), None) = (changes[i].node, changes[i].past) else { continue };
        let Some(&g) = gone.get(&(t.inode(id).1, t.kind(id) as u8)).filter(|&&g| !drop[g]) else { continue };
        let from = changes[g].past.unwrap();
        let (now, then) = (t.subtree_total(id), past.size(from));
        if now.min(then) * 2 < now.max(then) {
            continue;
        }
        changes[i].moved_from = Some(from);
        changes[i].delta = now as i64 - then as i64;
        drop[g] = true;
    }
    let mut i = 0;
    changes.retain(|_| {
        i += 1;
        !drop[i - 1]
    });
    let total = t.subtree_total(dir) as i64 - past.size(top) as i64;
    Diff { changes, total, was }
}

struct Differ<'a> {
    t: &'a MemTree,
    past: &'a Past,
    changes: Vec<Change>,
    was: HashMap<NodeId, u64>,
}

impl Differ<'_> {
    fn explain(&mut self, id: NodeId, p: u32) {
        let (t, past) = (self.t, self.past);
        let whole = t.subtree_total(id) as i64 - past.size(p) as i64;
        self.was.insert(id, past.size(p));
        let mut then: HashMap<&[u8], u32> = past.children(p).iter().map(|&c| (past.name(c), c)).collect();
        let mut kids: Vec<(Option<NodeId>, Option<u32>, i64)> = vec![];
        for &c in t.children(id) {
            // Something else under the same name is one entry gone and another new.
            let old = then.get(t.name(c)).copied().filter(|&o| past.kind(o) == t.kind(c));
            if old.is_some() {
                then.remove(t.name(c));
            }
            let now = t.subtree_total(c);
            if old.is_some() || now >= MIN_SIZE {
                kids.push((Some(c), old, now as i64 - old.map_or(0, |o| past.size(o)) as i64));
            }
        }
        kids.extend(then.into_values().map(|o| (None, Some(o), -(past.size(o) as i64))));
        let gross: u64 = kids.iter().map(|k| k.2.unsigned_abs()).sum();
        let sizeable = kids.iter().filter(|k| k.2.unsigned_abs() >= MIN_SIZE).count();
        let largest = kids.iter().map(|k| k.2.unsigned_abs()).max().unwrap_or(0);
        // Many similar changes say more as one line about the folder.
        let blend = sizeable > 8 && largest * 5 < gross && id != ROOT_ID;
        let mut unexplained = whole;
        for (now, old, delta) in kids {
            if let (Some(c), Some(o)) = (now, old) {
                if blend || delta.unsigned_abs() < MIN_SIZE {
                    self.remember(c, o);
                    continue;
                }
                if t.kind(c) == Kind::Dir {
                    self.explain(c, o);
                    unexplained -= delta;
                    continue;
                }
                self.was.insert(c, past.size(o));
            }
            if blend || delta.unsigned_abs() < MIN_SIZE {
                continue;
            }
            unexplained -= delta;
            self.changes.push(Change { node: now, past: old, delta, rest: false, moved_from: None });
        }
        if unexplained.unsigned_abs() >= MIN_SIZE {
            self.changes.push(Change {
                node: Some(id),
                past: Some(p),
                delta: unexplained,
                rest: unexplained != whole,
                moved_from: None,
            });
        }
    }

    // Note sizes below an entry whose change needs no explaining.
    fn remember(&mut self, id: NodeId, p: u32) {
        let mut stack = vec![(id, p)];
        while let Some((id, p)) = stack.pop() {
            self.was.insert(id, self.past.size(p));
            if self.past.children(p).is_empty() {
                continue;
            }
            let then: HashMap<&[u8], u32> =
                self.past.children(p).iter().map(|&c| (self.past.name(c), c)).collect();
            stack.extend(self.t.children(id).iter().filter_map(|&c| Some((c, *then.get(self.t.name(c))?))));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memtree::MemTreeBuilder;

    const M: u64 = 1 << 20;

    // Entries as "path size inode"; parents are created as needed, with inodes from their path.
    fn tree(entries: &[(&str, u64, u64)]) -> MemTree {
        let mut b = MemTreeBuilder::new(b"/r".to_vec(), 9);
        let mut dirs: HashMap<String, NodeId> = HashMap::from([(String::new(), ROOT_ID)]);
        for &(path, size, ino) in entries {
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
            let mut at = String::new();
            for part in dir.split('/').filter(|p| !p.is_empty()) {
                let parent = dirs[&at];
                at = format!("{at}/{part}");
                // A folder "x@7" has inode 7000, so that a rename can keep it.
                let ino = part
                    .split_once('@')
                    .map_or(xxh3_64(at.as_bytes()) >> 1, |(_, n)| n.parse::<u64>().unwrap() * 1000);
                dirs.entry(at.clone())
                    .or_insert_with(|| b.add(parent, part, Kind::Dir, ino, 9, 1, 0, 0, 0, 0, 0));
            }
            b.add(dirs[&at], name, Kind::File, ino, 9, 1, size, size, 0, 0, 0);
        }
        b.finish()
    }
    fn explain(then: &[(&str, u64, u64)], now: &[(&str, u64, u64)]) -> Vec<String> {
        let (past, t) = (Past::of(&tree(then), 5), tree(now));
        let d = diff(&t, ROOT_ID, &past, 0);
        assert_eq!(d.total, t.subtree_total(ROOT_ID) as i64 - past.size(0) as i64);
        let listed: i64 = d.changes.iter().map(|c| c.delta).sum();
        assert!((d.total - listed).unsigned_abs() < MIN_SIZE, "rows add up: {listed} of {}", d.total);
        let mut out: Vec<String> = d
            .changes
            .iter()
            .map(|c| {
                let name = c.node.map_or_else(
                    || past.path(c.past.unwrap(), 0).display().to_string(),
                    |id| crate::store::path(&t, id).iter().skip(3).map(|&b| b as char).collect(),
                );
                format!(
                    "{name} {:+}{}{}",
                    c.delta / M as i64,
                    if c.rest { " rest" } else { "" },
                    c.moved_from.map_or(String::new(), |f| format!(" from {}", past.path(f, 0).display()))
                )
            })
            .collect();
        out.sort();
        out
    }

    #[test]
    fn names_the_cause_not_its_parents() {
        let then =
            [("a/b/c/log", 10 * M, 1), ("a/b/other", 50 * M, 2), ("x/old/f", 30 * M, 3), ("same", 9 * M, 4)];
        let now = [
            ("a/b/c/log", 90 * M, 1),
            ("a/b/other", 50 * M, 2),
            ("a/b/new/one", 5 * M, 6),
            ("same", 9 * M, 4),
            ("tiny", 100, 7),
        ];
        assert_eq!(explain(&then, &now), ["a/b/c/log +80", "a/b/new +5", "x -30"]);
        assert_eq!(explain(&then, &then), [""; 0]);
    }

    #[test]
    fn many_small_changes_are_one_line() {
        let names: Vec<String> = (0..40).map(|i| format!("cache/f{i}")).collect();
        let now: Vec<_> = names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.as_str(), 2 * M, 100 + i as u64))
            .chain([("cache/keep", 3 * M, 1)])
            .collect();
        assert_eq!(explain(&[("cache/keep", 3 * M, 1)], &now), ["cache +80"]);
        // Files too small to be recorded, next to one that isn't.
        let small: Vec<_> = names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.as_str(), M / 2, 100 + i as u64))
            .chain([("cache/keep", 9 * M, 1)])
            .collect();
        assert_eq!(explain(&[("cache/keep", 3 * M, 1)], &small), ["cache +20 rest", "cache/keep +6"]);
    }

    #[test]
    fn recognizes_moves() {
        let then = [("old@7/f", 40 * M, 1), ("movie", 20 * M, 2), ("gone", 8 * M, 3)];
        let now = [("sub/new@7/f", 45 * M, 1), ("sub/film", 20 * M, 2), ("sub/reused", 90 * M, 3)];
        // `sub` didn't exist, so it is one new entry.
        assert_eq!(explain(&then, &now), ["gone -8", "movie -20", "old@7 -40", "sub +155"]);
        let then = [&then[..], &[("sub/x", 2 * M, 9)]].concat();
        let now = [&now[..], &[("sub/x", 2 * M, 9)]].concat();
        assert_eq!(
            explain(&then, &now),
            ["gone -8", "sub/film +0 from movie", "sub/new@7 +5 from old@7", "sub/reused +90"]
        );
    }

    #[test]
    fn records_survive_disk_and_reject_damage() {
        let t = tree(&[("a/é\n", 3 * M, 1), ("b", 2 * M, 2), ("small", 5, 3)]);
        let past = Past::of(&t, 1234);
        let bytes = past.to_bytes();
        let back = Past::from_bytes(&bytes).unwrap();
        assert_eq!((back.time, back.root.as_path(), back.len()), (1234, Path::new("/r"), 4));
        assert_eq!(back.to_bytes(), bytes);
        let i = back.find(Path::new("/r/a/é\n")).unwrap();
        assert_eq!((back.size(i), back.path(i, 0)), (3 * M, PathBuf::from("a/é\n")));
        assert_eq!(
            (back.find(Path::new("/r")), back.find(Path::new("/r/nope")), back.find(Path::new("/z"))),
            (Some(0), None, None)
        );
        for i in 0..bytes.len() {
            let mut b = bytes.clone();
            b[i] ^= 1;
            assert!(Past::from_bytes(&b).is_none());
        }
        for n in [0, 5, 40, bytes.len() - 1] {
            assert!(Past::from_bytes(&bytes[..n]).is_none());
        }
    }

    #[test]
    fn a_saved_file_works_like_a_record() {
        let dir = tempfile::tempdir().unwrap();
        let t = tree(&[("a/f", 3 * M, 1), ("a/g/h", 7 * M, 2), ("small", 5, 3)]);
        let db = dir.path().join("x.db");
        crate::sqlite_store::write_index(&t, &db, "ext4", "vfs", 9, None).unwrap();
        let (saved, direct) = (Past::from_saved(&db).unwrap(), Past::of(&t, 0));
        assert_eq!((saved.len(), saved.root.clone()), (direct.len(), direct.root.clone()));
        assert!(saved.time > 1_700_000_000);
        assert!(diff(&t, ROOT_ID, &saved, 0).changes.is_empty());
    }

    #[test]
    fn stores_lists_and_thins_out() {
        let dir = tempfile::tempdir().unwrap();
        let now = crate::unix_now() / 3600 * 3600;
        let t = tree(&[("a", 3 * M, 1)]);
        for ago in [7200, 60, 30] {
            store(dir.path(), &Past::of(&t, now - ago)).unwrap();
        }
        let found = covering(dir.path(), Path::new("/r/a/b"));
        assert_eq!(found.iter().map(|r| now - r.time).collect::<Vec<_>>(), [7200, 60, 30]);
        assert_eq!(load(&found[0]).unwrap().time, now - 7200);
        assert!(covering(dir.path(), Path::new("/other")).is_empty());

        let day = 86_400;
        let times: Vec<i64> = (0..400 * 4).rev().map(|i| now - i * day / 4).collect();
        let kept = worth_keeping(&times, now).iter().filter(|&&k| k).count();
        assert!((4 + 13 + 11 + 10..=4 + 14 + 12 + 12 + 2).contains(&kept), "{kept}");
    }
}
