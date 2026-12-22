//! The scanned tree in memory. It may hold tens of millions of entries, so names, child lists and
//! nodes each live in one flat array.

use crate::meta::{Kind, NodeId, NodeMeta, ROOT_ID};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use xxhash_rust::xxh3::xxh3_64;

// 96 bytes; there is one per file, so every field counts on multi-million-node trees.
pub(crate) struct Node {
    pub name_off: u32,
    pub name_len: u16,
    pub kind: Kind,
    pub child_start: u32,
    pub child_len: u32,
    pub lft: u32,
    pub rgt: u32, // 2 per node: u32 bounds a tree at 2^31 nodes
    pub depth: u32,
    pub nlink: u32,
    pub ctime: u32, // seconds; 0 = unknown (trees loaded from a --save file)
    pub dev: u32,   // Linux device numbers are 12+20 bits
    pub inode: u64,
    pub size: u64,
    pub alloc: u64,
    pub mtime: i64,
    pub uid: u32,
    pub gid: u32,
    pub subtree_total: u64,
    pub apparent_total: u64,
}

impl Node {
    pub fn set_ctime(&mut self, secs: i64) {
        self.ctime = secs.clamp(0, u32::MAX as i64) as u32;
    }
    #[allow(clippy::too_many_arguments)]
    pub fn set_meta(
        &mut self,
        kind: Kind,
        nlink: u64,
        size: u64,
        alloc: u64,
        mtime: i64,
        uid: u32,
        gid: u32,
    ) {
        self.kind = kind;
        self.nlink = nlink as u32;
        self.size = size;
        self.alloc = alloc;
        self.mtime = mtime;
        self.uid = uid;
        self.gid = gid;
    }
}

// FxHash: hardlink (dev, inode) keys are trusted integers, so SipHash's DoS resistance buys
// nothing and doubles the cost of deduplicating a hardlink-heavy tree (8.7M lookups on /).
#[derive(Default)]
struct FxHasher(u64);
impl Hasher for FxHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(b as u64);
        }
    }
    fn write_u64(&mut self, x: u64) {
        self.0 = (self.0.rotate_left(5) ^ x).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

pub struct MemTree {
    nodes: Vec<Node>,
    parents: Vec<NodeId>, // apart from Node: finish() streams over just this column
    names: Vec<u8>,
    children_flat: Vec<NodeId>,
    /// Nodes taken out by `remove`; empty if there are none. Ids of the rest stay valid.
    removed: Vec<bool>,
    /// (dir, change stamp) for dirs whose listing the next scan may reuse; see `MmapStore::stamped_dirs`.
    pub(crate) dir_stamps: Vec<(NodeId, u64)>,
    pub scan_dev: u64,
}

pub struct MemTreeBuilder {
    t: MemTree,
}

impl MemTreeBuilder {
    pub fn new(root_name: Vec<u8>, scan_dev: u64) -> Self {
        let mut b = MemTreeBuilder {
            t: MemTree {
                nodes: Vec::new(),
                parents: Vec::new(),
                names: Vec::new(),
                children_flat: Vec::new(),
                removed: Vec::new(),
                dir_stamps: Vec::new(),
                scan_dev,
            },
        };
        b.add(ROOT_ID, root_name, Kind::Dir, 0, scan_dev, 1, 0, 0, 0, 0, 0);
        b
    }

    /// Add an entry and return its id. `size` is its own length, `alloc` the bytes it takes on disk;
    /// totals come from `finish`.
    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &mut self,
        parent: NodeId,
        name: impl AsRef<[u8]>,
        kind: Kind,
        inode: u64,
        dev: u64,
        nlink: u64,
        size: u64,
        alloc: u64,
        mtime: i64,
        uid: u32,
        gid: u32,
    ) -> NodeId {
        let name = name.as_ref();
        let id = self.t.nodes.len() as NodeId;
        debug_assert!(dev <= u32::MAX as u64, "device number exceeds 32 bits");
        debug_assert!(parent < id || id == ROOT_ID, "parent must be added before its children");
        let off = self.t.names.len() as u32;
        self.t.names.extend_from_slice(name);
        debug_assert!(self.t.names.len() <= u32::MAX as usize, "names buffer exceeds u32 offset range");
        self.t.nodes.push(Node {
            name_off: off,
            name_len: name.len() as u16,
            child_start: 0,
            child_len: 0,
            lft: 0,
            rgt: 0,
            depth: 0,
            kind,
            inode,
            dev: dev as u32,
            nlink: nlink as u32,
            ctime: 0,
            size,
            alloc,
            mtime,
            uid,
            gid,
            subtree_total: 0,
            apparent_total: 0,
        });
        self.t.parents.push(parent);
        id
    }

    /// Run `f(key, id, node)` for each (key, id) of `items` (ids ascending) across `threads`: fills in
    /// nodes added with placeholder metadata by engines that read inodes after the walk.
    pub(crate) fn update_nodes<K: Copy + Sync>(
        &mut self,
        items: &[(K, NodeId)],
        threads: usize,
        f: impl Fn(K, NodeId, &mut Node) + Sync,
    ) {
        let mut nodes = &mut self.t.nodes[..];
        let mut base = 0;
        std::thread::scope(|s| {
            for part in items.chunks(items.len().div_ceil(threads).max(1)) {
                let end = part.last().unwrap().1 as usize + 1;
                let (mine, rest) = std::mem::take(&mut nodes).split_at_mut(end - base);
                let (f, lo) = (&f, base);
                s.spawn(move || {
                    for &(k, id) in part {
                        f(k, id, &mut mine[id as usize - lo])
                    }
                });
                nodes = rest;
                base = end;
            }
        });
    }

    /// Path of a node added so far.
    pub(crate) fn path(&self, id: NodeId) -> std::path::PathBuf {
        use std::os::unix::ffi::OsStrExt;
        let mut names = vec![];
        let mut at = id;
        loop {
            let n = &self.t.nodes[at as usize];
            names.push(std::ffi::OsStr::from_bytes(
                &self.t.names[n.name_off as usize..n.name_off as usize + n.name_len as usize],
            ));
            if at == ROOT_ID {
                break;
            }
            at = self.t.parents[at as usize];
        }
        names.iter().rev().collect()
    }

    pub fn set_ctime(&mut self, id: NodeId, secs: i64) {
        self.t.nodes[id as usize].set_ctime(secs);
    }

    pub(crate) fn set_dir_stamps(&mut self, stamps: Vec<(NodeId, u64)>) {
        self.t.dir_stamps = stamps;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_root_meta(
        &mut self,
        inode: u64,
        nlink: u64,
        size: u64,
        alloc: u64,
        mtime: i64,
        uid: u32,
        gid: u32,
    ) {
        let r = &mut self.t.nodes[ROOT_ID as usize];
        r.inode = inode;
        r.nlink = nlink as u32;
        r.size = size;
        r.alloc = alloc;
        r.mtime = mtime;
        r.uid = uid;
        r.gid = gid;
    }

    pub fn finish(mut self) -> MemTree {
        self.t.derive();
        self.t
    }
}

impl MemTree {
    /// Group children, then derive numbering and totals. Every parent id is lower than its
    /// children's, so plain forward/backward passes over small arrays replace a DFS that would
    /// jump around the (multi-GB) node array.
    fn derive(&mut self) {
        let n = self.nodes.len();
        assert!(n < 1 << 31, "tree too large for u32 intervals");
        let parents = &self.parents;
        let removed = &self.removed;
        let gone = |id: usize| !removed.is_empty() && removed[id];

        let mut child_len = vec![0u32; n];
        for id in 1..n {
            if !gone(id) {
                child_len[parents[id] as usize] += 1;
            }
        }
        let mut child_start = Vec::with_capacity(n);
        let mut acc = 0u32;
        for &l in &child_len {
            child_start.push(acc);
            acc += l;
        }
        let mut children = vec![0 as NodeId; acc as usize];
        let mut cursor = child_start.clone();
        for id in 1..n {
            if gone(id) {
                continue;
            }
            let c = &mut cursor[parents[id] as usize];
            children[*c as usize] = id as NodeId;
            *c += 1;
        }
        drop(cursor);

        let mut count: Vec<u32> = (0..n).map(|id| !gone(id) as u32).collect(); // subtree size, self included
        for id in (1..n).rev() {
            count[parents[id] as usize] += count[id];
        }

        // Nested-set numbering of a DFS that visits children last to first.
        let mut lft = vec![0u32; n]; // stays 0 for removed nodes, outside every interval
        lft[0] = 1;
        let mut depth = vec![0u32; n];
        for p in 0..n {
            if gone(p) {
                continue;
            }
            let mut next = lft[p] + 1;
            let kids = child_start[p] as usize..(child_start[p] + child_len[p]) as usize;
            for &c in children[kids].iter().rev() {
                lft[c as usize] = next;
                depth[c as usize] = depth[p] + 1;
                next += 2 * count[c as usize];
            }
        }

        let extra = extra_links(&self.nodes, &lft);
        let threads = threads_for(n);
        let step = n.div_ceil(threads);
        let mut alloc = vec![0u64; n];
        let mut apparent = vec![0u64; n];
        std::thread::scope(|s| {
            for (((nodes, extra), alloc), apparent) in self
                .nodes
                .chunks(step)
                .zip(extra.chunks(step))
                .zip(alloc.chunks_mut(step))
                .zip(apparent.chunks_mut(step))
            {
                s.spawn(move || {
                    for (i, nd) in nodes.iter().enumerate() {
                        if extra[i] {
                            continue;
                        }
                        alloc[i] = nd.alloc;
                        if nd.kind != Kind::Dir {
                            apparent[i] = nd.size;
                        }
                    }
                });
            }
        });
        for id in (1..n).rev() {
            let p = parents[id] as usize;
            alloc[p] += alloc[id];
            apparent[p] += apparent[id];
        }

        std::thread::scope(|s| {
            for (k, nodes) in self.nodes.chunks_mut(step).enumerate() {
                let (lft, count, depth, child_start, child_len, alloc, apparent) =
                    (&lft, &count, &depth, &child_start, &child_len, &alloc, &apparent);
                s.spawn(move || {
                    for (i, nd) in nodes.iter_mut().enumerate() {
                        let id = k * step + i;
                        nd.lft = lft[id];
                        nd.rgt = (lft[id] + 2 * count[id]).saturating_sub(1);
                        nd.depth = depth[id];
                        nd.child_start = child_start[id];
                        nd.child_len = child_len[id];
                        nd.subtree_total = alloc[id];
                        nd.apparent_total = apparent[id];
                    }
                });
            }
        });
        self.children_flat = children;
    }

    /// Take `ids` and everything below them out, as if they had never been scanned. If another
    /// link to a removed file's data remains, that link now carries its size.
    pub fn remove(&mut self, ids: &[NodeId]) {
        self.removed.resize(self.nodes.len(), false);
        for &id in ids {
            if id != ROOT_ID {
                self.removed[id as usize] = true;
            }
        }
        for id in 1..self.nodes.len() {
            self.removed[id] |= self.removed[self.parents[id] as usize];
        }
        self.derive();
    }
    pub fn is_removed(&self, id: NodeId) -> bool {
        self.removed.get(id as usize).copied().unwrap_or(false)
    }
    pub(crate) fn has_removed(&self) -> bool {
        !self.removed.is_empty()
    }
}

fn threads_for(nodes: usize) -> usize {
    if nodes < 100_000 {
        1
    } else {
        std::thread::available_parallelism().map_or(1, |n| n.get())
    }
}

// Marks removed nodes, and every hardlink but the first in DFS order (lowest lft) of its (dev, inode):
// only that one contributes to totals.
fn extra_links(nodes: &[Node], lft: &[u32]) -> Vec<bool> {
    let threads = threads_for(nodes.len());
    let part = |inode: u64| (inode.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as usize % threads;
    let step = nodes.len().div_ceil(threads);
    // Split links by inode so that each thread below owns all links of its inodes.
    let split: Vec<Vec<Vec<NodeId>>> = std::thread::scope(|s| {
        let hs: Vec<_> = nodes
            .chunks(step)
            .enumerate()
            .map(|(k, chunk)| {
                s.spawn(move || {
                    let mut out = vec![Vec::new(); threads];
                    for (i, nd) in chunk.iter().enumerate() {
                        if nd.nlink > 1 && lft[k * step + i] > 0 {
                            out[part(nd.inode)].push((k * step + i) as NodeId);
                        }
                    }
                    out
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let losers: Vec<Vec<NodeId>> = std::thread::scope(|s| {
        let split = &split;
        let hs: Vec<_> = (0..threads)
            .map(|t| {
                s.spawn(move || {
                    let mut first: HashMap<(u32, u64), NodeId, BuildHasherDefault<FxHasher>> =
                        HashMap::default();
                    let mut losers = Vec::new();
                    for &id in split.iter().flat_map(|c| &c[t]) {
                        let nd = &nodes[id as usize];
                        first
                            .entry((nd.dev, nd.inode))
                            .and_modify(|best| {
                                if lft[id as usize] < lft[*best as usize] {
                                    losers.push(std::mem::replace(best, id));
                                } else {
                                    losers.push(id);
                                }
                            })
                            .or_insert(id);
                    }
                    losers
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut extra: Vec<bool> = lft.iter().map(|&l| l == 0).collect();
    for id in losers.into_iter().flatten() {
        extra[id as usize] = true;
    }
    extra
}

impl MemTree {
    pub fn len(&self) -> usize {
        self.nodes.len()
    }
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
    pub fn children(&self, id: NodeId) -> &[NodeId] {
        let n = &self.nodes[id as usize];
        &self.children_flat[n.child_start as usize..(n.child_start + n.child_len) as usize]
    }
    pub fn name(&self, id: NodeId) -> &[u8] {
        let n = &self.nodes[id as usize];
        &self.names[n.name_off as usize..n.name_off as usize + n.name_len as usize]
    }
    pub fn parent(&self, id: NodeId) -> NodeId {
        self.parents[id as usize]
    }
    pub fn interval(&self, id: NodeId) -> (u64, u64) {
        let n = &self.nodes[id as usize];
        (n.lft as u64, n.rgt as u64)
    }
    pub fn subtree_total(&self, id: NodeId) -> u64 {
        self.nodes[id as usize].subtree_total
    }
    pub fn apparent_total(&self, id: NodeId) -> u64 {
        self.nodes[id as usize].apparent_total
    }
    pub fn depth(&self, id: NodeId) -> u32 {
        self.nodes[id as usize].depth
    }
    pub fn subtree_count(&self, id: NodeId) -> u64 {
        let n = &self.nodes[id as usize];
        (n.rgt - n.lft).div_ceil(2) as u64
    }
    pub fn inode(&self, id: NodeId) -> (u64, u64) {
        let n = &self.nodes[id as usize];
        (n.dev as u64, n.inode)
    }
    /// The entry's own length in bytes.
    pub fn own_size(&self, id: NodeId) -> u64 {
        self.nodes[id as usize].size
    }
    /// The entry's own allocated bytes, whether or not another link already accounts for them.
    pub fn own_alloc(&self, id: NodeId) -> u64 {
        self.nodes[id as usize].alloc
    }
    pub fn mtime(&self, id: NodeId) -> i64 {
        self.nodes[id as usize].mtime
    }
    /// Status-change time: when this entry last changed on this disk, which (unlike mtime) archives
    /// and package managers can't backdate. 0 if unknown.
    pub fn ctime(&self, id: NodeId) -> u32 {
        self.nodes[id as usize].ctime
    }
    pub fn nlink(&self, id: NodeId) -> u64 {
        self.nodes[id as usize].nlink as u64
    }
    pub fn kind(&self, id: NodeId) -> Kind {
        self.nodes[id as usize].kind
    }

    pub(crate) fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id as usize]
    }
    pub(crate) fn names_blob(&self) -> &[u8] {
        &self.names
    }
    pub(crate) fn children_flat(&self) -> &[NodeId] {
        &self.children_flat
    }
    /// `xxh3_64(&store::path(self, id))` for every node, in one walk instead of one per node.
    pub(crate) fn path_hashes(&self) -> Vec<u64> {
        let mut out = vec![0u64; self.len()];
        let mut buf: Vec<u8> = Vec::with_capacity(4096);
        enum F {
            Enter(NodeId),
            Exit(usize),
        }
        let mut stack = vec![F::Enter(ROOT_ID)];
        while let Some(f) = stack.pop() {
            match f {
                F::Enter(id) => {
                    let keep = buf.len();
                    if id == ROOT_ID {
                        buf.extend_from_slice(self.name(id));
                    } else {
                        buf.push(b'/');
                        buf.extend_from_slice(self.name(id));
                    }
                    out[id as usize] = xxh3_64(&buf);
                    stack.push(F::Exit(keep));
                    for &c in self.children(id) {
                        stack.push(F::Enter(c));
                    }
                }
                F::Exit(keep) => buf.truncate(keep),
            }
        }
        out
    }
}

impl crate::store::Store for MemTree {
    fn parent_id(&self, id: NodeId) -> NodeId {
        self.parent(id)
    }
    fn child_ids(&self, id: NodeId) -> Vec<NodeId> {
        self.children(id).to_vec()
    }
    fn subtree_total(&self, id: NodeId) -> u64 {
        MemTree::subtree_total(self, id)
    }
    fn name(&self, id: NodeId) -> Vec<u8> {
        MemTree::name(self, id).to_vec()
    }
    fn meta(&self, id: NodeId) -> NodeMeta {
        let n = &self.nodes[id as usize];
        NodeMeta {
            name: self.name(id).to_vec(),
            kind: n.kind,
            inode: n.inode,
            dev: n.dev as u64,
            nlink: n.nlink as u64,
            size: n.size,
            alloc: n.alloc,
            mtime: n.mtime,
            uid: n.uid,
            gid: n.gid,
            subtree_total: n.subtree_total,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Build:  root/(a[file 100], d[dir]/(b[file 50]))
    fn sample() -> MemTree {
        let mut b = MemTreeBuilder::new(b"/root".to_vec(), 0xDE);
        b.add(ROOT_ID, b"a", Kind::File, 1, 0xDE, 1, 100, 100, 0, 0, 0);
        let d = b.add(ROOT_ID, b"d", Kind::Dir, 2, 0xDE, 1, 4096, 4096, 0, 0, 0);
        b.add(d, b"b", Kind::File, 3, 0xDE, 1, 50, 50, 0, 0, 0);
        b.finish()
    }

    #[test]
    fn children_and_names() {
        let t = sample();
        let kids = t.children(ROOT_ID);
        assert_eq!(kids.len(), 2);
        let names: Vec<&[u8]> = kids.iter().map(|&c| t.name(c)).collect();
        assert!(names.contains(&&b"a"[..]) && names.contains(&&b"d"[..]));
        assert_eq!(t.name(ROOT_ID), b"/root");
    }

    #[test]
    fn dfs_intervals_and_totals() {
        let t = sample(); // root + a(100) + d(4096) + b(50)
        let (rl, rr) = t.interval(ROOT_ID);
        for id in 1..t.len() as u32 {
            let (l, r) = t.interval(id);
            assert!(rl < l && r < rr, "node {id} not inside root");
        }
        // subtree_total(root) = root.alloc(0) + a(100) + d(4096) + b(50) = 4246
        assert_eq!(t.subtree_total(ROOT_ID), 4246);
    }

    #[test]
    fn hardlink_counted_once() {
        let mut b = MemTreeBuilder::new(b"/r".to_vec(), 0xDE);
        // two names, same (dev,ino), nlink=2, alloc 200 each -> counted once
        b.add(ROOT_ID, b"x", Kind::File, 7, 0xDE, 2, 200, 200, 0, 0, 0);
        b.add(ROOT_ID, b"y", Kind::File, 7, 0xDE, 2, 200, 200, 0, 0, 0);
        let t = b.finish();
        assert_eq!(t.subtree_total(ROOT_ID), 200);
    }

    #[test]
    fn subtree_count_and_kind() {
        let mut b = MemTreeBuilder::new(b"/r".to_vec(), 9);
        b.set_root_meta(1, 1, 4096, 4096, 0, 0, 0);
        let d = b.add(ROOT_ID, b"d", Kind::Dir, 2, 9, 1, 0, 0, 0, 0, 0);
        let f = b.add(d, b"f", Kind::File, 3, 9, 1, 0, 0, 0, 0, 0);
        let t = b.finish();
        // self-inclusive counts: root=3 (root,d,f), d=2 (d,f), f=1 (f)
        assert_eq!(t.subtree_count(ROOT_ID), 3);
        assert_eq!(t.subtree_count(d), 2);
        assert_eq!(t.subtree_count(f), 1);
        assert_eq!(t.kind(d), Kind::Dir);
        assert_eq!(t.kind(f), Kind::File);
    }

    #[test]
    fn path_hashes_match_store_path() {
        use crate::store::path;
        // a tree with depth and multiple children to exercise separators
        let mut b = MemTreeBuilder::new(b"/r".to_vec(), 9);
        b.set_root_meta(1, 1, 4096, 4096, 0, 0, 0);
        let d = b.add(ROOT_ID, b"d", Kind::Dir, 2, 9, 1, 4096, 4096, 0, 0, 0);
        b.add(d, b"f.txt", Kind::File, 3, 9, 1, 10, 512, 0, 0, 0);
        b.add(ROOT_ID, b"y", Kind::File, 4, 9, 1, 20, 1024, 0, 0, 0);
        let t = b.finish();
        let phs = t.path_hashes();
        assert_eq!(phs.len(), t.len());
        for id in 0..t.len() as NodeId {
            assert_eq!(
                phs[id as usize],
                xxhash_rust::xxh3::xxh3_64(&path(&t, id)),
                "path_hash mismatch at id {id}"
            );
        }
    }

    #[test]
    fn apparent_total_excludes_dirs_and_dedups_hardlinks() {
        let mut b = MemTreeBuilder::new(b"/r".to_vec(), 9);
        b.set_root_meta(1, 1, 4096, 4096, 0, 0, 0);
        let d = b.add(ROOT_ID, b"d", Kind::Dir, 2, 9, 1, 4096, 4096, 0, 0, 0);
        b.add(d, b"f", Kind::File, 3, 9, 1, 100, 512, 0, 0, 0);
        b.add(ROOT_ID, b"x", Kind::File, 7, 9, 2, 200, 1024, 0, 0, 0);
        b.add(ROOT_ID, b"y", Kind::File, 7, 9, 2, 200, 1024, 0, 0, 0); // hardlink of x
        let t = b.finish();
        // apparent(root) = f(100) + x/y once(200) = 300; dirs (root,d) excluded
        assert_eq!(t.apparent_total(ROOT_ID), 300);
        assert_eq!(t.apparent_total(d), 100);
    }

    // (lft, rgt, depth, subtree_total, apparent_total) per node by the textbook DFS: children last
    // to first, a hardlinked inode counting where it is first entered.
    fn dfs(t: &MemTree) -> Vec<(u64, u64, u32, u64, u64)> {
        fn enter(
            t: &MemTree,
            id: NodeId,
            depth: u32,
            counter: &mut u64,
            seen: &mut std::collections::HashSet<(u32, u64)>,
            out: &mut Vec<(u64, u64, u32, u64, u64)>,
        ) {
            *counter += 1;
            let lft = *counter;
            let nd = &t.nodes[id as usize];
            let counts = nd.nlink <= 1 || seen.insert((nd.dev, nd.inode));
            let mut alloc = if counts { nd.alloc } else { 0 };
            let mut app = if counts && nd.kind != Kind::Dir { nd.size } else { 0 };
            for &c in t.children(id).iter().rev() {
                enter(t, c, depth + 1, counter, seen, out);
                alloc += out[c as usize].3;
                app += out[c as usize].4;
            }
            *counter += 1;
            out[id as usize] = (lft, *counter, depth, alloc, app);
        }
        let mut out = vec![Default::default(); t.len()];
        enter(t, ROOT_ID, 0, &mut 0, &mut Default::default(), &mut out);
        out
    }

    // Removing must leave exactly what a scan without those entries would have built.
    #[test]
    fn remove_matches_a_tree_without_them() {
        let build = |skip: &[u64]| {
            let mut b = MemTreeBuilder::new(b"/r".to_vec(), 9);
            b.set_root_meta(1, 1, 4096, 4096, 0, 0, 0);
            let mut ids = vec![Some(ROOT_ID)];
            let mut x = 88172645463325252u64;
            for i in 1..4000u64 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let parent = ids[(x >> 20) as usize % ids.len()].filter(|_| !skip.contains(&i));
                let link = x.is_multiple_of(4);
                let (ino, nlink) = if link { (x >> 50, 3) } else { (1 << 40 | i, 1) };
                // Everything is a folder here, so that any node can have children.
                ids.push(parent.map(|p| {
                    b.add(
                        p,
                        format!("n{i}"),
                        if link { Kind::File } else { Kind::Dir },
                        ino,
                        9,
                        nlink,
                        ino & 0xFFFF,
                        (ino & 0xFFFF) * 512,
                        0,
                        0,
                        0,
                    )
                }));
            }
            (b.finish(), ids)
        };
        let (mut t, ids) = build(&[]);
        let mut skip: Vec<u64> = vec![];
        for batch in [&[7u64, 1200, 3999][..], &[2, 55]] {
            skip.extend(batch);
            t.remove(&batch.iter().map(|&i| ids[i as usize].unwrap()).collect::<Vec<_>>());
            let (want, want_ids) = build(&skip);
            assert!(want.len() < t.len());
            for (i, (&id, &w)) in ids.iter().zip(&want_ids).enumerate() {
                let id = id.unwrap();
                assert_eq!(t.is_removed(id), w.is_none(), "node {i}");
                let Some(w) = w else { continue };
                assert_eq!(
                    (
                        t.interval(id),
                        t.depth(id),
                        t.subtree_total(id),
                        t.apparent_total(id),
                        t.subtree_count(id)
                    ),
                    (
                        want.interval(w),
                        want.depth(w),
                        want.subtree_total(w),
                        want.apparent_total(w),
                        want.subtree_count(w)
                    ),
                    "node {i}"
                );
                let names =
                    |t: &MemTree, id| t.children(id).iter().map(|&c| t.name(c).to_vec()).collect::<Vec<_>>();
                assert_eq!(names(&t, id), names(&want, w), "node {i}");
            }
        }
    }

    #[test]
    fn finish_matches_dfs() {
        for n in [1u64, 2, 3_000, 150_000] {
            // the last one takes the multi-threaded path
            let mut b = MemTreeBuilder::new(b"/r".to_vec(), 9);
            b.set_root_meta(1, 1, 4096, 4096, 0, 0, 0);
            let mut dirs = vec![ROOT_ID];
            let mut x = 88172645463325252u64;
            for i in 1..n {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let link = x.is_multiple_of(3);
                let (ino, nlink) = if link { (x >> 40 & 0x3FFF, 5) } else { (1 << 40 | i, 1) };
                let kind = if !link && x.is_multiple_of(7) { Kind::Dir } else { Kind::File };
                let id = b.add(
                    dirs[(x >> 20) as usize % dirs.len()],
                    format!("n{i}"),
                    kind,
                    ino,
                    9 + (x >> 60 & 1),
                    nlink,
                    (ino & 0xFFFFF) * 3,
                    (ino & 0xFFFFF) * 512,
                    0,
                    0,
                    0,
                );
                if kind == Kind::Dir {
                    dirs.push(id);
                }
            }
            let t = b.finish();
            let want = dfs(&t);
            for id in 0..t.len() as NodeId {
                let (l, r) = t.interval(id);
                assert_eq!(
                    (l, r, t.depth(id), t.subtree_total(id), t.apparent_total(id)),
                    want[id as usize],
                    "n={n} id={id}"
                );
            }
        }
    }
}
