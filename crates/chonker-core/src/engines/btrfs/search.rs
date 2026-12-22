//! BTRFS_IOC_TREE_SEARCH_V2: the kernel copies out a metadata tree's items in key order, whole leaves
//! at a time. Needs CAP_SYS_ADMIN.

use std::io;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Condvar, Mutex};

pub const fn ioc(dir: usize, nr: u8, size: usize) -> libc::c_ulong {
    ((dir << 30) | (size << 16) | (0x94 << 8) | nr as usize) as libc::c_ulong
}
// _IOWR(0x94, 17, struct btrfs_ioctl_search_args_v2)
const BTRFS_IOC_TREE_SEARCH_V2: libc::c_ulong = ioc(3, 17, ARGS_LEN);

const KEY_LEN: usize = 104; // sizeof(struct btrfs_ioctl_search_key)
const ARGS_LEN: usize = KEY_LEN + 8; // then the buffer's size and the buffer itself
const HEADER_LEN: usize = 32; // sizeof(struct btrfs_ioctl_search_header)

// For each leaf the kernel touches every page still free in the buffer, so a large one costs more than
// the calls it saves. An item, at most 64 KiB, has to fit.
const BUF_LEN: usize = 128 << 10;

pub const INODE_ITEM: u32 = 1;
pub const INODE_REF: u32 = 12;
pub const INODE_EXTREF: u32 = 13;
pub const ROOT_ITEM: u32 = 132;

// Files, folders and subvolumes are numbered from here to there; what is outside is internal.
pub const FIRST_FREE: u64 = 256;
pub const LAST_FREE: u64 = u64::MAX - 255;

/// The tree that has an item about each other tree.
pub const ROOT_TREE: u64 = 1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Key {
    pub objectid: u64,
    pub typ: u32,
    pub offset: u64,
}

impl Key {
    pub fn first_of(objectid: u64) -> Key {
        Key { objectid, typ: 0, offset: 0 }
    }
    pub fn next(self) -> Key {
        if self.offset < u64::MAX {
            Key { offset: self.offset + 1, ..self }
        } else if self.typ < 255 {
            Key { typ: self.typ + 1, offset: 0, ..self }
        } else {
            Key::first_of(self.objectid + 1)
        }
    }
}

pub fn u64le(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
pub fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

pub struct Searcher {
    fd: i32,
    buf: Vec<u8>,
}

impl Searcher {
    pub fn new(fd: i32) -> Self {
        Searcher { fd, buf: vec![0; ARGS_LEN + BUF_LEN] }
    }

    /// Pass up to `max` items of `tree`, from key `from` through all of object `last`, to `f`. Returns
    /// the last one's key, or None if there are none. A tree that is gone is an empty one.
    pub fn search(
        &mut self,
        tree: u64,
        from: Key,
        last: u64,
        max: u32,
        mut f: impl FnMut(Key, &[u8]),
    ) -> io::Result<Option<Key>> {
        let args = &mut self.buf[..ARGS_LEN];
        args.fill(0);
        let mut put = |at: usize, v: u64| args[at..at + 8].copy_from_slice(&v.to_le_bytes());
        put(0, tree);
        put(8, from.objectid);
        put(16, last);
        put(24, from.offset);
        put(32, u64::MAX); // highest offset
        put(48, u64::MAX); // highest transaction
        put(56, from.typ as u64 | 255 << 32); // lowest and highest type
        put(64, max as u64);
        put(KEY_LEN, BUF_LEN as u64);
        if unsafe { libc::ioctl(self.fd, BTRFS_IOC_TREE_SEARCH_V2, self.buf.as_mut_ptr()) } < 0 {
            let e = io::Error::last_os_error();
            return if e.raw_os_error() == Some(libc::ENOENT) { Ok(None) } else { Err(e) };
        }
        Ok(for_each_item(&self.buf[ARGS_LEN..], u32le(&self.buf, 64), &mut f))
    }
}

fn for_each_item(buf: &[u8], n: u32, f: &mut impl FnMut(Key, &[u8])) -> Option<Key> {
    let mut last = None;
    let mut at = 0;
    for _ in 0..n {
        // u64 transaction, objectid, offset; u32 type, length
        let h = &buf[at..at + HEADER_LEN];
        let key = Key { objectid: u64le(h, 8), typ: u32le(h, 24), offset: u64le(h, 16) };
        let start = at + HEADER_LEN;
        at = start + u32le(h, 28) as usize;
        f(key, &buf[start..at]);
        last = Some(key);
    }
    last
}

/// Inodes of one tree still to be read.
struct Range {
    tree: u64,
    next: Key,
    last: u64,
}

struct Queue {
    todo: Mutex<Todo>,
    changed: Condvar,
    /// Threads out of work.
    idle: AtomicUsize,
}

struct Todo {
    ranges: Vec<Range>,
    /// Ranges being read, which may yet be split.
    busy: usize,
}

// Ranges of fewer inode numbers aren't worth splitting: they fit in a few calls.
const MIN_SPLIT: u64 = 1024;

/// Read the inode items and names in `trees` on `threads` threads, each with a `T` of its own. `f` gets
/// all of one inode's items in a row, and on one thread, with the inode item first. It is also given
/// some of the items of other types that follow.
pub fn read_inodes<T: Default + Send>(
    fd: i32,
    trees: &[u64],
    threads: usize,
    f: impl Fn(&mut T, u64, Key, &[u8]) -> io::Result<()> + Sync,
) -> io::Result<Vec<T>> {
    let ranges = trees.iter().map(|&tree| Range { tree, next: Key::first_of(FIRST_FREE), last: LAST_FREE });
    let q = Queue {
        todo: Mutex::new(Todo { ranges: ranges.collect(), busy: 0 }),
        changed: Condvar::new(),
        idle: AtomicUsize::new(0),
    };
    std::thread::scope(|s| {
        let work = || {
            let mut out = T::default();
            let mut searcher = Searcher::new(fd);
            while let Some(range) = q.take() {
                let done = q.read(&mut searcher, range, |tree, key, item| f(&mut out, tree, key, item));
                q.finish_one();
                done?;
            }
            Ok(out)
        };
        let workers: Vec<_> = (0..threads).map(|_| s.spawn(work)).collect();
        workers.into_iter().map(|w| w.join().unwrap()).collect()
    })
}

impl Queue {
    /// The next range to read; None once all are done.
    fn take(&self) -> Option<Range> {
        let mut todo = self.todo.lock().unwrap();
        loop {
            if let Some(r) = todo.ranges.pop() {
                todo.busy += 1;
                return Some(r);
            }
            if todo.busy == 0 {
                return None;
            }
            self.idle.fetch_add(1, Relaxed);
            todo = self.changed.wait(todo).unwrap();
            self.idle.fetch_sub(1, Relaxed);
        }
    }

    fn finish_one(&self) {
        let mut todo = self.todo.lock().unwrap();
        todo.busy -= 1;
        if todo.busy == 0 {
            self.changed.notify_all();
        }
    }

    // Inode numbers are never reused, so where the live ones are is anyone's guess: rather than cut the
    // tree up beforehand, whoever is still reading gives half of what it has left to whoever isn't.
    fn read(
        &self,
        searcher: &mut Searcher,
        mut r: Range,
        mut f: impl FnMut(u64, Key, &[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        loop {
            let mut res = Ok(());
            let end = searcher.search(r.tree, r.next, r.last, u32::MAX, |key, item| {
                if res.is_ok() {
                    res = f(r.tree, key, item);
                }
            })?;
            res?;
            let Some(end) = end else { return Ok(()) };
            // The names are in; skip the list of a folder's entries or a file's extents.
            r.next = if end.typ > INODE_EXTREF { Key::first_of(end.objectid + 1) } else { end.next() };
            if r.next.objectid > r.last {
                return Ok(());
            }
            if self.idle.load(Relaxed) > 0 && r.last - r.next.objectid > MIN_SPLIT {
                if r.last == LAST_FREE {
                    r.last = last_inode(searcher, r.tree, r.next.objectid)?;
                }
                let mid = r.next.objectid + (r.last - r.next.objectid) / 2;
                let upper = Range { tree: r.tree, next: Key::first_of(mid + 1), last: r.last };
                r.last = mid;
                self.todo.lock().unwrap().ranges.push(upper);
                self.changed.notify_one();
            }
        }
    }
}

/// The highest inode number in `tree`, if it is above `low`; else `low`.
pub fn last_inode(searcher: &mut Searcher, tree: u64, mut low: u64) -> io::Result<u64> {
    let mut high = LAST_FREE; // nothing is above
    let mut step = 1 << 16;
    while low < high {
        let probe = low + step.min((high - low).div_ceil(2));
        match searcher.search(tree, Key::first_of(probe), high, 1, |_, _| {})? {
            Some(found) => {
                low = found.objectid;
                step = step.saturating_mul(4);
            }
            None => high = probe - 1,
        }
    }
    Ok(low)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_key_carries_over() {
        let key = |objectid, typ, offset| Key { objectid, typ, offset };
        assert_eq!(key(300, 12, 256).next(), key(300, 12, 257));
        assert_eq!(key(300, 12, u64::MAX).next(), key(300, 13, 0));
        assert_eq!(key(300, 255, u64::MAX).next(), key(301, 0, 0));
    }

    #[test]
    fn reads_items() {
        let mut buf = Vec::new();
        for (objectid, offset, typ, item) in
            [(256u64, 0u64, 1u32, "inode"), (256, 256, 12, ""), (257, 9, 12, "x")]
        {
            buf.extend_from_slice(&7u64.to_le_bytes());
            buf.extend_from_slice(&objectid.to_le_bytes());
            buf.extend_from_slice(&offset.to_le_bytes());
            buf.extend_from_slice(&typ.to_le_bytes());
            buf.extend_from_slice(&(item.len() as u32).to_le_bytes());
            buf.extend_from_slice(item.as_bytes());
        }
        buf.resize(500, 0);
        let mut seen = Vec::new();
        let last = for_each_item(&buf, 3, &mut |k, item| {
            seen.push((k.objectid, k.typ, k.offset, String::from_utf8(item.to_vec()).unwrap()))
        });
        let want = [(256, 1, 0, "inode"), (256, 12, 256, ""), (257, 12, 9, "x")];
        assert_eq!(seen, want.map(|(o, t, off, s)| (o, t, off, s.to_string())));
        assert_eq!(last, Some(Key { objectid: 257, typ: 12, offset: 9 }));
        assert_eq!(for_each_item(&buf, 0, &mut |_, _| {}), None);
    }

    #[test]
    fn ranges_are_handed_on_until_all_are_read() {
        let range = |lo, last| Range { tree: 5, next: Key::first_of(lo), last };
        let q = Queue {
            todo: Mutex::new(Todo { ranges: vec![range(0, 999)], busy: 0 }),
            changed: Condvar::new(),
            idle: AtomicUsize::new(0),
        };
        let read = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    while let Some(r) = q.take() {
                        let (lo, len) = (r.next.objectid, r.last + 1 - r.next.objectid);
                        if len > 1 {
                            let halves = [range(lo, lo + len / 2 - 1), range(lo + len / 2, r.last)];
                            q.todo.lock().unwrap().ranges.extend(halves);
                            q.changed.notify_one();
                        } else {
                            read.fetch_add(1, Relaxed);
                        }
                        q.finish_one();
                    }
                });
            }
        });
        assert_eq!(read.into_inner(), 1000);
    }
}
