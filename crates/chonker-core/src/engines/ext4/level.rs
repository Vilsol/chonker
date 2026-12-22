//! One level of the breadth-first walk, and what can be reused of the previous scan's listings.

use super::disk::{kind_from_mode, Child, DirBlock, DirInfo, FT_DIR, FT_FILE, FT_UNKNOWN};
use crate::cache_store::MmapStore;
use crate::memtree::MemTreeBuilder;
use crate::meta::{Kind, NodeId};

// Dirs, and entries with no file type recorded (fs without the filetype feature), have their inode
// read during the walk; everything else is deferred to one batch at the end.
pub fn read_now(file_type: u8) -> bool {
    file_type == FT_DIR || file_type == FT_UNKNOWN
}

pub enum Listing {
    Read(DirInfo),
    Cached { old: NodeId, stamp: u64 },
}

// The previous scan's reusable dirs, looked up by inode number.
pub struct Prev<'a> {
    pub store: &'a MmapStore,
    inos: InoSet,
    dirs: Vec<(NodeId, u64)>,
}

impl<'a> Prev<'a> {
    pub fn new(store: &'a MmapStore, scan_dev: u64, n_inodes: usize) -> Option<Self> {
        let inodes = store.inodes();
        if store.scan_dev() != scan_dev || inodes.iter().any(|&i| i == 0 || i >= n_inodes as u64) {
            return None;
        }
        let ino = |id: NodeId| inodes[id as usize] as u32;
        let inos = InoSet::new(n_inodes, store.stamped_dirs().map(|(id, _)| ino(id)));
        let mut dirs = vec![(0, 0); inos.len];
        for (id, stamp) in store.stamped_dirs() {
            dirs[inos.index(ino(id)).unwrap()] = (id, stamp);
        }
        Some(Prev { store, inos, dirs })
    }
    pub fn listing(&self, ino: u32, now: DirInfo) -> Listing {
        match self.inos.index(ino).map(|i| self.dirs[i]) {
            Some((old, stamp)) if stamp == now.stamp => Listing::Cached { old, stamp },
            _ => Listing::Read(now),
        }
    }
}

// A set of inode numbers as a bitmap (15 MB for 117M inodes) with a per-word rank, so each member
// also has a dense index in ascending order.
pub struct InoSet {
    bits: Vec<u64>,
    rank: Vec<u32>,
    len: usize,
}

impl InoSet {
    pub fn new(n_inodes: usize, inos: impl Iterator<Item = u32>) -> Self {
        let mut bits = vec![0u64; n_inodes.div_ceil(64)];
        for ino in inos {
            bits[ino as usize / 64] |= 1 << (ino % 64);
        }
        let mut len = 0;
        let rank = bits
            .iter()
            .map(|w| {
                let r = len;
                len += w.count_ones();
                r
            })
            .collect();
        InoSet { bits, rank, len: len as usize }
    }
    pub fn index(&self, ino: u32) -> Option<usize> {
        let (w, bit) = (*self.bits.get(ino as usize / 64)?, 1u64 << (ino % 64));
        (w & bit != 0).then(|| self.rank[ino as usize / 64] as usize + (w & (bit - 1)).count_ones() as usize)
    }
    pub fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        self.bits.iter().enumerate().flat_map(|(i, &word)| {
            std::iter::successors((word != 0).then_some(word), |w| Some(w & (w - 1)).filter(|&w| w != 0))
                .map(move |w| i as u32 * 64 + w.trailing_zeros())
        })
    }
}

// One BFS level: its dirs, the parsed blocks of those listed from disk (dir order, then
// logical-block order), and the inode of each read_now entry.
pub struct Level<'a> {
    pub prev: Option<&'a MmapStore>,
    pub dirs: Vec<(NodeId, Listing)>,
    pub blocks: Vec<Option<DirBlock>>,
    pub metas: Vec<Option<Child>>,
}

impl Level<'_> {
    // Every entry as (parent id, child ino, file type, name), always in the same order.
    pub fn for_each(&self, mut f: impl FnMut(NodeId, u32, u8, &[u8])) {
        let mut blocks = self.blocks.iter();
        for (parent, listing) in &self.dirs {
            match listing {
                Listing::Read(dir) => {
                    for d in blocks.by_ref().take(dir.blocks.len()).flatten() {
                        for &(ino, ft, off, len) in &d.ents {
                            f(*parent, ino, ft, &d.names[off as usize..off as usize + len as usize]);
                        }
                    }
                }
                Listing::Cached { old, .. } => {
                    let prev = self.prev.expect("a cached listing has a previous scan");
                    for &c in prev.children_of(*old) {
                        let ft = if prev.is_dir(c) { FT_DIR } else { FT_FILE };
                        f(*parent, prev.inodes()[c as usize] as u32, ft, prev.name_bytes(c));
                    }
                }
            }
        }
    }

    // Stamps of the dirs whose listing is complete and that hadn't changed since `settled` (seconds):
    // anything later may share its ctime with a change this scan missed.
    pub fn stamps(&self, incomplete: &[NodeId], settled: i64, out: &mut Vec<(NodeId, u64)>) {
        let mut blocks = self.blocks.iter();
        let mut incomplete = incomplete.iter().peekable();
        for (id, listing) in &self.dirs {
            let mut ok = true;
            while incomplete.next_if_eq(&id).is_some() {
                ok = false;
            }
            let stamp = match listing {
                Listing::Read(dir) => {
                    let read = blocks.by_ref().take(dir.blocks.len()).filter(|b| b.is_some()).count();
                    ok &= dir.all_blocks && read == dir.blocks.len() && dir.ctime < settled;
                    dir.stamp
                }
                Listing::Cached { stamp, .. } => *stamp,
            };
            if ok {
                out.push((*id, stamp));
            }
        }
    }

    // Add the entries to the tree, and those whose inode wasn't read to `deferred`.
    pub fn add_to(&self, b: &mut MemTreeBuilder, deferred: &mut Vec<(u32, NodeId)>, dev: u64) {
        let mut metas = self.metas.iter();
        self.for_each(|parent, ino, ft, name| {
            if !read_now(ft) {
                deferred.push((ino, b.add(parent, name, Kind::Other, ino as u64, dev, 0, 0, 0, 0, 0, 0)));
            } else if let Some(m) = metas.next().unwrap() {
                let id = b.add(
                    parent,
                    name,
                    kind_from_mode(m.mode),
                    ino as u64,
                    dev,
                    m.nlink,
                    m.size,
                    m.alloc,
                    m.mtime,
                    m.uid,
                    m.gid,
                );
                b.set_ctime(id, m.ctime);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ino_set_indexes_in_ascending_order() {
        let set = InoSet::new(200, [130, 1, 63, 64, 1, 199].into_iter());
        assert_eq!(set.iter().collect::<Vec<_>>(), [1, 63, 64, 130, 199]);
        for (i, ino) in set.iter().enumerate() {
            assert_eq!(set.index(ino), Some(i));
        }
        assert_eq!((set.len, set.index(2), set.index(100_000)), (5, None, None));
    }
}
