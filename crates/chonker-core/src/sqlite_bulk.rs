//! Writes the `nodes` table and its indexes as finished SQLite b-tree pages
//! (<https://www.sqlite.org/fileformat2.html>) on all cores: INSERT and CREATE INDEX run on one, and
//! dominate --save on trees of millions of nodes. SQLite itself creates the schema and the `scan` row;
//! `fill` adds pages and patches the four empty root pages and the page count in the header.

use crate::memtree::MemTree;
use crate::meta::{NodeId, ROOT_ID};
use crate::{timed, Timings};
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

pub const PAGE: usize = 8192;
// Below this, plain INSERTs are instant; above it every tree is guaranteed to need >1 leaf page.
const MIN_NODES: usize = 10_000;
// Index payloads over 2030 bytes need overflow pages, which this writer doesn't produce. Only the
// root's name (a full path) can get near that.
const MAX_ROOT_NAME: usize = 1900;
const MAX_INDEX_PAYLOAD: usize = (PAGE - 12) * 64 / 255 - 23;
// SQLite never uses the page holding byte 2^30 (its lock-byte page).
const LOCK_PAGE: u32 = (1 << 30) / PAGE as u32 + 1;
const FLUSH_PAGES: usize = 128;

const TABLE_LEAF: u8 = 0x0D;
const TABLE_INTERIOR: u8 = 0x05;
const INDEX_LEAF: u8 = 0x0A;
const INDEX_INTERIOR: u8 = 0x02;

/// Root page numbers of the empty b-trees SQLite created.
pub struct Roots {
    pub nodes: u32,
    pub ix_child: u32,
    pub ix_lft: u32,
    pub ix_phash: u32,
}

pub fn supports(t: &MemTree) -> bool {
    t.len() >= MIN_NODES && t.name(ROOT_ID).len() <= MAX_ROOT_NAME
}

pub fn fill(
    file: &File,
    t: &MemTree,
    phs: &[u64],
    scan_dev: u64,
    roots: &Roots,
    threads: usize,
    timings: Option<&Timings>,
) -> std::io::Result<()> {
    let w = Pages { file, used: AtomicU32::new((file.metadata()?.len() / PAGE as u64) as u32) };

    timed(timings, "index/insert", || {
        build(&w, roots.nodes, t.len(), threads, true, |i, rec| {
            node_record(t, phs, scan_dev, i as NodeId, rec)
        })
    })?;
    timed(timings, "index/ix_child", || {
        let order = child_order(t, threads);
        build(&w, roots.ix_child, order.len(), threads, false, |i, rec| {
            let id = order[i];
            rec.opt_int(parent_col(t, id));
            rec.blob(t.name(id));
            rec.int(t.kind(id) as u8 as i64);
            rec.int(t.own_alloc(id) as i64);
            rec.int(t.subtree_total(id) as i64);
            rec.int(id as i64);
        })
    })?;
    timed(timings, "index/ix_lft", || {
        let keys: Vec<u64> = (0..t.len() as NodeId).map(|id| t.interval(id).0).collect();
        key_index(&w, roots.ix_lft, &keys, 2 * t.len() as u64, threads, |k| k as i64)
    })?;
    timed(timings, "index/ix_phash", || {
        // SQLite orders integers as signed: flip the sign bit to sort them as u64.
        let keys: Vec<u64> = phs.iter().map(|&h| h ^ (1 << 63)).collect();
        key_index(&w, roots.ix_phash, &keys, u64::MAX, threads, |k| (k ^ (1 << 63)) as i64)
    })?;
    file.write_all_at(&page_no(w.used.load(Relaxed)).to_be_bytes(), 28) // header: database size in pages
}

fn parent_col(t: &MemTree, id: NodeId) -> Option<i64> {
    (id != ROOT_ID).then(|| t.parent(id) as i64)
}

fn node_record(t: &MemTree, phs: &[u64], scan_dev: u64, id: NodeId, rec: &mut Record) {
    let n = t.node(id);
    rec.opt_int(None); // id: INTEGER PRIMARY KEY lives in the cell's rowid
    rec.opt_int(parent_col(t, id));
    rec.blob(t.name(id));
    rec.int(phs[id as usize] as i64);
    rec.int(n.lft as i64);
    rec.int(n.rgt as i64);
    rec.int(n.depth as i64);
    rec.int(n.kind as u8 as i64);
    rec.int(n.inode as i64);
    rec.opt_int((n.dev as u64 != scan_dev).then_some(n.dev as i64));
    rec.int(n.nlink as i64);
    rec.int(n.size as i64);
    rec.int(n.alloc as i64);
    rec.int(n.mtime);
    rec.int(n.uid as i64);
    rec.int(n.gid as i64);
    rec.opt_int(None); // shared
    rec.opt_int(None); // exclusive
    rec.int(n.subtree_total as i64);
}

// ── Sort orders ────────────────────────────────────────────────────────────────

// Node ids in ix_child order: (parent_id, name, kind, alloc, subtree_total, id), NULL parent first.
fn child_order(t: &MemTree, threads: usize) -> Vec<NodeId> {
    let n = t.len();
    let mut order = Vec::with_capacity(n);
    order.push(ROOT_ID);
    order.extend_from_slice(t.children_flat());
    // children_flat is grouped by ascending parent id, so only each parent's slice needs sorting.
    let next = AtomicU32::new(0);
    const STEP: u32 = 4096;
    let sorted: Vec<Vec<(usize, Vec<NodeId>)>> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut out = Vec::new();
                    loop {
                        let lo = next.fetch_add(STEP, Relaxed);
                        if lo as usize >= n {
                            return out;
                        }
                        let hi = (lo + STEP).min(n as u32);
                        let start = t.node(lo).child_start as usize;
                        let mut ids = Vec::new();
                        for p in lo..hi {
                            let mut kids: Vec<(u64, NodeId)> =
                                t.children(p).iter().map(|&c| (name_prefix(t.name(c)), c)).collect();
                            kids.sort_unstable_by(|a, b| {
                                a.0.cmp(&b.0).then_with(|| child_key(t, a.1).cmp(&child_key(t, b.1)))
                            });
                            ids.extend(kids.iter().map(|k| k.1));
                        }
                        out.push((start, ids));
                    }
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    for (start, ids) in sorted.into_iter().flatten() {
        order[1 + start..1 + start + ids.len()].copy_from_slice(&ids);
    }
    order
}

// First 8 name bytes as a big-endian integer: orders like the bytes do, ties fall to child_key.
fn name_prefix(name: &[u8]) -> u64 {
    let mut b = [0u8; 8];
    let n = name.len().min(8);
    b[..n].copy_from_slice(&name[..n]);
    u64::from_be_bytes(b)
}

fn child_key(t: &MemTree, id: NodeId) -> (&[u8], u8, i64, i64, NodeId) {
    (t.name(id), t.kind(id) as u8, t.own_alloc(id) as i64, t.subtree_total(id) as i64, id)
}

// Index over one integer column. `keys[id]` is order-preserving and roughly uniform in 0..=max, so
// equal-width key ranges give each thread an equal share.
fn key_index(
    w: &Pages,
    root: u32,
    keys: &[u64],
    max: u64,
    threads: usize,
    value: impl Fn(u64) -> i64 + Sync,
) -> std::io::Result<()> {
    let bound = |b: usize| (max as u128 + 1) * b as u128 / threads as u128;
    let parts: Vec<Vec<(u64, NodeId)>> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..threads)
            .map(|b| {
                s.spawn(move || {
                    let (lo, hi) = (bound(b) as u64, (bound(b + 1) - 1) as u64);
                    let mut v: Vec<(u64, NodeId)> = Vec::with_capacity(keys.len() / threads * 9 / 8);
                    v.extend(
                        keys.iter()
                            .enumerate()
                            .filter(|(_, &k)| (lo..=hi).contains(&k))
                            .map(|(id, &k)| (k, id as NodeId)),
                    );
                    v.sort_unstable();
                    v
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let order: Vec<(u64, NodeId)> = parts.concat();
    build(w, root, order.len(), threads, false, |i, rec| {
        rec.int(value(order[i].0));
        rec.int(order[i].1 as i64);
    })
}

// ── Records ────────────────────────────────────────────────────────────────────

#[derive(Default)]
struct Record {
    types: Vec<u8>,
    body: Vec<u8>,
}

impl Record {
    fn opt_int(&mut self, v: Option<i64>) {
        match v {
            Some(v) => self.int(v),
            None => self.types.push(0),
        }
    }
    fn int(&mut self, v: i64) {
        let (ty, len) = match v {
            0 => (8, 0),
            1 => (9, 0),
            _ => match 65 - (if v < 0 { !v } else { v }).leading_zeros() {
                0..=8 => (1, 1),
                9..=16 => (2, 2),
                17..=24 => (3, 3),
                25..=32 => (4, 4),
                33..=48 => (5, 6),
                _ => (6, 8),
            },
        };
        self.types.push(ty);
        self.body.extend_from_slice(&v.to_be_bytes()[8 - len..]);
    }
    fn blob(&mut self, b: &[u8]) {
        put_varint(&mut self.types, b.len() as u64 * 2 + 12);
        self.body.extend_from_slice(b);
    }
    // Append payload-size, [rowid,] payload to `out` and reset for the next record.
    fn finish_cell(&mut self, rowid: Option<u64>, out: &mut Vec<u8>) {
        let header = self.types.len() + 1;
        assert!(header < 128, "record header must fit a 1-byte varint");
        let payload = header + self.body.len();
        assert!(
            payload <= MAX_INDEX_PAYLOAD || rowid.is_some() && payload <= PAGE - 35,
            "payload needs overflow pages"
        );
        put_varint(out, payload as u64);
        if let Some(r) = rowid {
            put_varint(out, r);
        }
        out.push(header as u8);
        out.extend_from_slice(&self.types);
        out.extend_from_slice(&self.body);
        self.types.clear();
        self.body.clear();
    }
}

fn put_varint(out: &mut Vec<u8>, v: u64) {
    debug_assert!(v < 1 << 56, "9-byte varints are not needed here");
    let mut shift = (63 - (v | 1).leading_zeros()) / 7 * 7;
    while shift > 0 {
        out.push((v >> shift) as u8 & 0x7F | 0x80);
        shift -= 7;
    }
    out.push(v as u8 & 0x7F);
}

// ── Pages ──────────────────────────────────────────────────────────────────────

// `used` counts pages excluding the lock page, which `page_no` steps over.
struct Pages<'a> {
    file: &'a File,
    used: AtomicU32,
}

fn page_no(nth: u32) -> u32 {
    nth + (nth >= LOCK_PAGE) as u32
}

impl Pages<'_> {
    // Append whole pages to the database, returning their page numbers.
    fn append(&self, pages: &[u8]) -> std::io::Result<Vec<u32>> {
        let n = (pages.len() / PAGE) as u32;
        let first = self.used.fetch_add(n, Relaxed) + 1;
        let nums: Vec<u32> = (first..first + n).map(page_no).collect();
        let before_lock = nums.iter().take_while(|&&p| p < LOCK_PAGE).count();
        let (a, b) = pages.split_at(before_lock * PAGE);
        for (part, start) in [(a, nums.first()), (b, nums.get(before_lock))] {
            if let (false, Some(&start)) = (part.is_empty(), start) {
                self.write(start, part)?;
            }
        }
        Ok(nums)
    }
    fn write(&self, page: u32, data: &[u8]) -> std::io::Result<()> {
        self.file.write_all_at(data, (page as u64 - 1) * PAGE as u64)
    }
}

// One b-tree page under construction: cells are laid down from the end of the page.
struct PageBuf {
    buf: Vec<u8>,
    ptrs: Vec<u16>,
    top: usize,
    header: usize,
}

impl PageBuf {
    fn new(header: usize) -> Self {
        PageBuf { buf: vec![0; PAGE], ptrs: Vec::new(), top: PAGE, header }
    }
    fn fits(&self, cell: usize) -> bool {
        self.header + 2 * (self.ptrs.len() + 1) + cell <= self.top
    }
    fn push(&mut self, cell: &[u8]) {
        self.top -= cell.len();
        self.buf[self.top..self.top + cell.len()].copy_from_slice(cell);
        self.ptrs.push(self.top as u16);
    }
    fn pop(&mut self) -> Vec<u8> {
        self.ptrs.pop().unwrap();
        let end = self.ptrs.last().map_or(PAGE, |&p| p as usize);
        let cell = self.buf[self.top..end].to_vec();
        self.buf[self.top..end].fill(0);
        self.top = end;
        cell
    }
    // Write header + cell pointers, append the page to `out`, and start over.
    fn finish(&mut self, kind: u8, right_child: Option<u32>, out: &mut Vec<u8>) {
        self.buf[0] = kind;
        self.buf[3..5].copy_from_slice(&(self.ptrs.len() as u16).to_be_bytes());
        self.buf[5..7].copy_from_slice(&(self.top as u16).to_be_bytes());
        if let Some(c) = right_child {
            self.buf[8..12].copy_from_slice(&c.to_be_bytes());
        }
        for (i, p) in self.ptrs.iter().enumerate() {
            self.buf[self.header + 2 * i..][..2].copy_from_slice(&p.to_be_bytes());
        }
        out.extend_from_slice(&self.buf);
        self.buf.fill(0);
        self.ptrs.clear();
        self.top = PAGE;
    }
}

// ── B-tree builder ─────────────────────────────────────────────────────────────

// A run of sibling pages and the separators between them: pages[0] seps[0] pages[1] seps[1] ...
// A table separator is the varint of the left page's last rowid; an index separator is a real
// entry's cell, which then lives only in the interior page.
#[derive(Default)]
struct Level {
    pages: Vec<u32>,
    seps: Vec<Vec<u8>>,
}

// Build one b-tree of `n` entries (already in key order) under the existing page `root`.
// For tables, entry i has rowid i.
fn build(
    w: &Pages,
    root: u32,
    n: usize,
    threads: usize,
    table: bool,
    record: impl Fn(usize, &mut Record) + Sync,
) -> std::io::Result<()> {
    // Even split: every chunk needs at least 2 entries, as an index chunk's first becomes a separator.
    let threads = threads.min(n / 2);
    let parts: Vec<std::io::Result<Level>> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..threads)
            .map(|k| {
                let (range, record) = (n * k / threads..n * (k + 1) / threads, &record);
                s.spawn(move || leaves(w, range, table, record))
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut level = Level::default();
    for p in parts {
        let p = p?;
        level.pages.extend(p.pages);
        level.seps.extend(p.seps);
    }
    debug_assert_eq!(level.pages.len(), level.seps.len() + 1);
    interior(w, root, level, if table { TABLE_INTERIOR } else { INDEX_INTERIOR })
}

// Pack entries `range` into leaf pages. Every range but the first also yields a leading separator,
// so the parts of a level concatenate.
fn leaves(
    w: &Pages,
    range: std::ops::Range<usize>,
    table: bool,
    record: impl Fn(usize, &mut Record),
) -> std::io::Result<Level> {
    let kind = if table { TABLE_LEAF } else { INDEX_LEAF };
    let mut level = Level::default();
    let mut out = Vec::with_capacity(FLUSH_PAGES * PAGE);
    let mut page = PageBuf::new(8);
    let (mut rec, mut cell) = (Record::default(), Vec::new());
    let rowid_sep = |i: usize| {
        let mut v = Vec::new();
        put_varint(&mut v, i as u64);
        v
    };
    if table && range.start > 0 {
        level.seps.push(rowid_sep(range.start - 1));
    }
    for i in range.clone() {
        cell.clear();
        record(i, &mut rec);
        rec.finish_cell(table.then_some(i as u64), &mut cell);
        if !table && i == range.start && i > 0 {
            level.seps.push(cell.clone());
            continue;
        }
        if !page.fits(cell.len()) {
            level.seps.push(if table { rowid_sep(i - 1) } else { page.pop() });
            page.finish(kind, None, &mut out);
            if out.len() == FLUSH_PAGES * PAGE {
                level.pages.extend(w.append(&out)?);
                out.clear();
            }
        }
        page.push(&cell);
    }
    page.finish(kind, None, &mut out);
    level.pages.extend(w.append(&out)?);
    Ok(level)
}

// Stack interior levels until one page holds every separator; that page becomes `root`.
fn interior(w: &Pages, root: u32, mut level: Level, kind: u8) -> std::io::Result<()> {
    loop {
        let mut up = Level::default();
        let mut out = Vec::new();
        let mut page = PageBuf::new(12);
        for (child, sep) in level.pages.iter().zip(&level.seps) {
            if !page.fits(4 + sep.len()) {
                // The last cell's child closes this page as its right child; its separator moves up.
                let last = page.pop();
                page.finish(kind, Some(u32::from_be_bytes(last[..4].try_into().unwrap())), &mut out);
                up.seps.push(last[4..].to_vec());
            }
            let mut cell = child.to_be_bytes().to_vec();
            cell.extend_from_slice(sep);
            page.push(&cell);
        }
        page.finish(kind, level.pages.last().copied(), &mut out);
        if up.seps.is_empty() {
            return w.write(root, &out);
        }
        up.pages = w.append(&out)?;
        level = up;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_steps_over_lock_page() {
        let file = tempfile::tempfile().unwrap(); // sparse: only the pages around 1 GiB are written
        let w = Pages { file: &file, used: AtomicU32::new(LOCK_PAGE - 3) };
        let data: Vec<u8> = (1..=4u8).flat_map(|i| vec![i; PAGE]).collect();
        let nums = w.append(&data).unwrap();
        assert_eq!(nums, [LOCK_PAGE - 2, LOCK_PAGE - 1, LOCK_PAGE + 1, LOCK_PAGE + 2]);
        assert_eq!(w.append(&data[..PAGE]).unwrap(), [LOCK_PAGE + 3]);
        let first_byte = |page: u32| {
            let mut b = [0u8];
            file.read_exact_at(&mut b, (page as u64 - 1) * PAGE as u64).unwrap();
            b[0]
        };
        assert_eq!([nums[0], nums[1], LOCK_PAGE, nums[2], nums[3]].map(first_byte), [1, 2, 0, 3, 4]);
    }
}
