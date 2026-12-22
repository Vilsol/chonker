//! The scan cache: a `.chonk` file holds one tree as flat little-endian columns that can be used
//! straight from a memory map.
//!
//! ```text
//! Header                                                   128 bytes
//! subtree_total inode dev nlink size alloc mtime           8 bytes x node_count each
//! dir_stamp                                                8 bytes x dir_count
//! parent name_off child_start child_len uid gid ctime      4 bytes x node_count each
//! dir_id                                                   4 bytes x dir_count
//! name_len                                                 2 bytes x node_count
//! kind                                                     1 byte  x node_count
//! names                                                    names_len bytes, padded to 4
//! children                                                 4 bytes x (node_count - 1)
//! ```
//!
//! Columns are indexed by `NodeId`. `dir_id` and `dir_stamp` list the folders whose listing the next
//! scan may reuse. `file_xxh3` in the header covers everything but itself.

use crate::memtree::{MemTree, MemTreeBuilder};
use crate::meta::{Kind, NodeId, NodeMeta, ROOT_ID};
use crate::store::Store;
use crate::{timed, unix_now, Timings};
use bytemuck::Zeroable;
use std::path::Path;

const MAGIC: [u8; 6] = *b"CHONKC";
/// Bump on any change to `Header`, `offsets` or the columns written by `write_to`: other versions are
/// not read.
const FORMAT_VER: u16 = 3;
const HEADER_LEN: usize = 128;
const CKSUM_OFF: usize = 112; // byte offset of `file_xxh3` within the header

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Header {
    magic: [u8; 6],
    format_ver: u16,
    endian: u8,
    _rsvd: [u8; 7],
    node_count: u64,
    names_len: u64,
    children_len: u64,
    scan_dev: u64,
    total_bytes: u64,
    scanned_at: i64,
    root_mtime: i64,
    complete: u8,
    _rsvd2: [u8; 7],
    fs_type: [u8; 8],
    engine: [u8; 24],
    file_xxh3: u64,
    dir_count: u64,
}

#[derive(Clone, Copy)]
struct Offsets {
    subtree_total: usize,
    inode: usize,
    dev: usize,
    nlink: usize,
    size: usize,
    alloc: usize,
    mtime: usize,
    dir_stamp: usize,
    parent: usize,
    name_off: usize,
    child_start: usize,
    child_len: usize,
    uid: usize,
    gid: usize,
    ctime: usize,
    dir_id: usize,
    name_len: usize,
    kind: usize,
    names: usize,
    children: usize,
    file_len: usize,
}

/// Where each section starts, in file order; both writer and reader go by this. None on overflow.
fn offsets(nc: usize, names_len: usize, children_len: usize, dir_count: usize) -> Option<Offsets> {
    let mut end = HEADER_LEN;
    let mut section = |len: usize, width: usize| {
        let start = end;
        end = end.checked_add(len.checked_mul(width)?)?;
        Some(start)
    };
    let subtree_total = section(nc, 8)?;
    let inode = section(nc, 8)?;
    let dev = section(nc, 8)?;
    let nlink = section(nc, 8)?;
    let size = section(nc, 8)?;
    let alloc = section(nc, 8)?;
    let mtime = section(nc, 8)?;
    let dir_stamp = section(dir_count, 8)?;
    let parent = section(nc, 4)?;
    let name_off = section(nc, 4)?;
    let child_start = section(nc, 4)?;
    let child_len = section(nc, 4)?;
    let uid = section(nc, 4)?;
    let gid = section(nc, 4)?;
    let ctime = section(nc, 4)?;
    let dir_id = section(dir_count, 4)?;
    let name_len = section(nc, 2)?;
    let kind = section(nc, 1)?;
    let names = section(names_len, 1)?;
    let children = end.checked_add(3)? & !3;
    let file_len = children.checked_add(children_len.checked_mul(4)?)?;
    Some(Offsets {
        subtree_total,
        inode,
        dev,
        nlink,
        size,
        alloc,
        mtime,
        dir_stamp,
        parent,
        name_off,
        child_start,
        child_len,
        uid,
        gid,
        ctime,
        dir_id,
        name_len,
        kind,
        names,
        children,
        file_len,
    })
}

fn checksum(buf: &[u8]) -> u64 {
    use xxhash_rust::xxh3::Xxh3;
    let mut h = Xxh3::new();
    h.update(&buf[..CKSUM_OFF]);
    h.update(&buf[CKSUM_OFF + 8..]);
    h.digest()
}

fn corrupt(why: &str) -> crate::Error {
    crate::Error::Unsupported(format!("corrupt cache: {why}"))
}

/// Write `t` to `dest`, replacing it only once the new file is complete.
pub fn write_cache(
    t: &MemTree,
    dest: &Path,
    fs_type: &str,
    engine: &str,
    scan_dev: u64,
    timings: Option<&Timings>,
) -> crate::Result<()> {
    let tmp = dest.with_extension(format!("{}.tmp", std::process::id()));
    let written = timed(timings, "cache/write", || write_to(t, &tmp, fs_type, engine, scan_dev));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return written;
    }
    std::fs::rename(&tmp, dest)?;
    // Early versions kept their cache in a .db file of the same name.
    let _ = std::fs::remove_file(dest.with_extension("db"));
    Ok(())
}

fn put<const N: usize>(buf: &mut [u8], at: usize, bytes: [u8; N]) {
    buf[at..at + N].copy_from_slice(&bytes);
}

// Cut off or zero-padded to fit.
fn put_str(dst: &mut [u8], s: &str) {
    let n = s.len().min(dst.len());
    dst[..n].copy_from_slice(&s.as_bytes()[..n]);
}

fn write_to(t: &MemTree, tmp: &Path, fs_type: &str, engine: &str, scan_dev: u64) -> crate::Result<()> {
    if t.has_removed() {
        return Err(crate::Error::Unsupported("can't cache a tree with removed nodes".into()));
    }
    let nc = t.len();
    let names = t.names_blob();
    let children = t.children_flat();
    let dirs = &t.dir_stamps;
    let o = offsets(nc, names.len(), children.len(), dirs.len()).ok_or_else(|| corrupt("size overflow"))?;
    let mut buf = vec![0u8; o.file_len];

    let mut h = Header::zeroed();
    h.magic = MAGIC;
    h.format_ver = FORMAT_VER;
    h.endian = 1;
    h.node_count = nc as u64;
    h.names_len = names.len() as u64;
    h.children_len = children.len() as u64;
    h.dir_count = dirs.len() as u64;
    h.scan_dev = scan_dev;
    h.total_bytes = t.subtree_total(ROOT_ID);
    h.scanned_at = unix_now();
    h.root_mtime = t.mtime(ROOT_ID);
    h.complete = 1;
    put_str(&mut h.fs_type, fs_type);
    put_str(&mut h.engine, engine);
    buf[..HEADER_LEN].copy_from_slice(bytemuck::bytes_of(&h));

    for id in 0..nc as NodeId {
        let n = t.node(id);
        let i = id as usize;
        put(&mut buf, o.subtree_total + i * 8, n.subtree_total.to_le_bytes());
        put(&mut buf, o.inode + i * 8, n.inode.to_le_bytes());
        put(&mut buf, o.dev + i * 8, (n.dev as u64).to_le_bytes());
        put(&mut buf, o.nlink + i * 8, (n.nlink as u64).to_le_bytes());
        put(&mut buf, o.size + i * 8, n.size.to_le_bytes());
        put(&mut buf, o.alloc + i * 8, n.alloc.to_le_bytes());
        put(&mut buf, o.mtime + i * 8, n.mtime.to_le_bytes());
        put(&mut buf, o.parent + i * 4, t.parent(id).to_le_bytes());
        put(&mut buf, o.name_off + i * 4, n.name_off.to_le_bytes());
        put(&mut buf, o.child_start + i * 4, n.child_start.to_le_bytes());
        put(&mut buf, o.child_len + i * 4, n.child_len.to_le_bytes());
        put(&mut buf, o.uid + i * 4, n.uid.to_le_bytes());
        put(&mut buf, o.gid + i * 4, n.gid.to_le_bytes());
        put(&mut buf, o.ctime + i * 4, n.ctime.to_le_bytes());
        put(&mut buf, o.name_len + i * 2, n.name_len.to_le_bytes());
        buf[o.kind + i] = n.kind as u8;
    }
    for (i, &(id, stamp)) in dirs.iter().enumerate() {
        put(&mut buf, o.dir_stamp + i * 8, stamp.to_le_bytes());
        put(&mut buf, o.dir_id + i * 4, id.to_le_bytes());
    }
    buf[o.names..][..names.len()].copy_from_slice(names);
    let children: &[u8] = bytemuck::cast_slice(children);
    buf[o.children..][..children.len()].copy_from_slice(children);

    let sum = checksum(&buf);
    put(&mut buf, CKSUM_OFF, sum.to_le_bytes());
    std::fs::write(tmp, &buf)?;
    Ok(())
}

pub struct CacheHeader {
    pub complete: bool,
    pub scanned_at: i64,
    pub root_mtime: i64,
    /// The next scan can take folder listings from it.
    pub reusable: bool,
}

/// Read just the header: a cheap look at how old a cache is, without checking the rest. None if it
/// isn't one, or not of this version.
pub fn read_header(path: &Path) -> Option<CacheHeader> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = [0u8; HEADER_LEN];
    f.read_exact(&mut buf).ok()?;
    let h: Header = bytemuck::pod_read_unaligned(&buf);
    if h.magic != MAGIC || h.format_ver != FORMAT_VER || h.endian != 1 {
        return None;
    }
    Some(CacheHeader {
        complete: h.complete == 1,
        scanned_at: h.scanned_at,
        root_mtime: h.root_mtime,
        reusable: h.dir_count > 0,
    })
}

/// Make a cache count as stale, as when files it lists were deleted. It still speeds up the next
/// scan. If interrupted half-way, the checksum no longer matches and the cache is simply ignored.
pub fn expire(path: &Path) -> crate::Result<()> {
    use std::os::unix::fs::FileExt;
    let file = std::fs::OpenOptions::new().read(true).write(true).open(path)?;
    let mut buf = [0u8; HEADER_LEN];
    file.read_exact_at(&mut buf, 0)?;
    let mut h: Header = bytemuck::pod_read_unaligned(&buf);
    if h.magic != MAGIC || h.format_ver != FORMAT_VER {
        return Ok(()); // already never used
    }
    h.scanned_at = 0;
    file.write_all_at(bytemuck::bytes_of(&h), 0)?;
    // SAFETY: as in `MmapStore::open`; caches are only ever replaced by rename.
    let mmap = unsafe { memmap2::Mmap::map(&file)? };
    file.write_all_at(&checksum(&mmap).to_le_bytes(), CKSUM_OFF as u64)?;
    Ok(())
}

pub struct MmapStore {
    mmap: memmap2::Mmap,
    off: Offsets,
    node_count: usize,
    names_len: usize,
    dir_count: usize,
    scan_dev: u64,
}

impl MmapStore {
    /// Map a cache and check all of it, so that no accessor can panic on a damaged file later.
    pub fn open(path: &Path) -> crate::Result<MmapStore> {
        let file = std::fs::File::open(path)?;
        // SAFETY: caches are replaced by rename and never truncated, so the mapping stays valid.
        // Contents are validated below before use; any byte pattern is a valid integer.
        let mmap = unsafe { memmap2::Mmap::map(&file)? };
        if mmap.len() < HEADER_LEN {
            return Err(corrupt("short header"));
        }
        let h: Header = bytemuck::pod_read_unaligned(&mmap[..HEADER_LEN]);
        if h.magic != MAGIC {
            return Err(corrupt("magic"));
        }
        if h.format_ver != FORMAT_VER {
            return Err(corrupt("format_ver"));
        }
        if h.endian != 1 {
            return Err(corrupt("endian"));
        }
        if h.complete != 1 {
            return Err(corrupt("incomplete"));
        }
        if h.node_count < 1 {
            return Err(corrupt("node_count"));
        }
        if h.children_len != h.node_count - 1 {
            return Err(corrupt("children_len"));
        }
        if h.node_count > u32::MAX as u64 {
            return Err(corrupt("node_count too large"));
        }
        let nc = h.node_count as usize;
        let off = offsets(nc, h.names_len as usize, h.children_len as usize, h.dir_count as usize)
            .ok_or_else(|| corrupt("size overflow"))?;
        if off.file_len != mmap.len() {
            return Err(corrupt("length"));
        }
        if checksum(&mmap[..]) != h.file_xxh3 {
            return Err(corrupt("checksum"));
        }

        let s = MmapStore {
            mmap,
            off,
            node_count: nc,
            names_len: h.names_len as usize,
            dir_count: h.dir_count as usize,
            scan_dev: h.scan_dev,
        };
        s.validate_casts()?;
        s.validate_bounds()?;
        if s.subtree_total(ROOT_ID) != h.total_bytes {
            return Err(corrupt("integrity"));
        }
        Ok(s)
    }

    pub(crate) fn len(&self) -> usize {
        self.node_count
    }
    pub(crate) fn scan_dev(&self) -> u64 {
        self.scan_dev
    }

    /// (dir, change stamp) for each dir whose cached listing was complete and settled when scanned:
    /// while the dir's stamp is still the same, so are its entries.
    pub(crate) fn stamped_dirs(&self) -> impl Iterator<Item = (NodeId, u64)> + '_ {
        let ids: &[u32] = bytemuck::cast_slice(&self.mmap[self.off.dir_id..][..self.dir_count * 4]);
        let stamps: &[u64] = bytemuck::cast_slice(&self.mmap[self.off.dir_stamp..][..self.dir_count * 8]);
        ids.iter().copied().zip(stamps.iter().copied())
    }
    pub(crate) fn ctime(&self, id: NodeId) -> u32 {
        self.cu32(self.off.ctime)[id as usize]
    }
    pub(crate) fn inodes(&self) -> &[u64] {
        self.cu64(self.off.inode)
    }
    pub(crate) fn is_dir(&self, id: NodeId) -> bool {
        self.mmap[self.off.kind + id as usize] == Kind::Dir as u8
    }
    pub(crate) fn children_of(&self, id: NodeId) -> &[NodeId] {
        let start = self.cu32(self.off.child_start)[id as usize] as usize;
        &self.children()[start..start + self.cu32(self.off.child_len)[id as usize] as usize]
    }
    pub(crate) fn name_bytes(&self, id: NodeId) -> &[u8] {
        let start = self.cu32(self.off.name_off)[id as usize] as usize;
        &self.names()[start..start + self.cu16(self.off.name_len)[id as usize] as usize]
    }

    // Alignment and size of every section: the accessors below cast without checking.
    fn validate_casts(&self) -> crate::Result<()> {
        let nc = self.node_count;
        for &o in &[
            self.off.subtree_total,
            self.off.inode,
            self.off.dev,
            self.off.nlink,
            self.off.size,
            self.off.alloc,
            self.off.mtime,
        ] {
            bytemuck::try_cast_slice::<u8, u64>(&self.mmap[o..o + nc * 8])
                .map_err(|_| corrupt("u64 align"))?;
        }
        for &o in &[
            self.off.parent,
            self.off.name_off,
            self.off.child_start,
            self.off.child_len,
            self.off.uid,
            self.off.gid,
            self.off.ctime,
        ] {
            bytemuck::try_cast_slice::<u8, u32>(&self.mmap[o..o + nc * 4])
                .map_err(|_| corrupt("u32 align"))?;
        }
        bytemuck::try_cast_slice::<u8, u64>(&self.mmap[self.off.dir_stamp..][..self.dir_count * 8])
            .map_err(|_| corrupt("dir_stamp align"))?;
        bytemuck::try_cast_slice::<u8, u32>(&self.mmap[self.off.dir_id..][..self.dir_count * 4])
            .map_err(|_| corrupt("dir_id align"))?;
        bytemuck::try_cast_slice::<u8, u16>(&self.mmap[self.off.name_len..self.off.name_len + nc * 2])
            .map_err(|_| corrupt("u16 align"))?;
        let cl = self.node_count - 1;
        bytemuck::try_cast_slice::<u8, u32>(&self.mmap[self.off.children..self.off.children + cl * 4])
            .map_err(|_| corrupt("children align"))?;
        Ok(())
    }

    // Every id and range stored in the columns points inside the file.
    fn validate_bounds(&self) -> crate::Result<()> {
        let nc = self.node_count;
        let names_len = self.names_len;
        let children_len = nc - 1;
        let parent = self.cu32(self.off.parent);
        let name_off = self.cu32(self.off.name_off);
        let name_len = self.cu16(self.off.name_len);
        let child_start = self.cu32(self.off.child_start);
        let child_len = self.cu32(self.off.child_len);
        for i in 0..nc {
            if parent[i] as usize >= nc {
                return Err(corrupt("parent oob"));
            }
            let nend = (name_off[i] as usize)
                .checked_add(name_len[i] as usize)
                .ok_or_else(|| corrupt("name overflow"))?;
            if nend > names_len {
                return Err(corrupt("name range oob"));
            }
            let cend = (child_start[i] as usize)
                .checked_add(child_len[i] as usize)
                .ok_or_else(|| corrupt("child overflow"))?;
            if cend > children_len {
                return Err(corrupt("child range oob"));
            }
        }
        if self.stamped_dirs().any(|(id, _)| id as usize >= nc) {
            return Err(corrupt("dir id oob"));
        }
        for &c in self.children() {
            if c as usize >= nc {
                return Err(corrupt("child id oob"));
            }
        }
        Ok(())
    }

    // Whole columns, starting at `o`.
    fn cu64(&self, o: usize) -> &[u64] {
        bytemuck::cast_slice(&self.mmap[o..o + self.node_count * 8])
    }
    fn ci64(&self, o: usize) -> &[i64] {
        bytemuck::cast_slice(&self.mmap[o..o + self.node_count * 8])
    }
    fn cu32(&self, o: usize) -> &[u32] {
        bytemuck::cast_slice(&self.mmap[o..o + self.node_count * 4])
    }
    fn cu16(&self, o: usize) -> &[u16] {
        bytemuck::cast_slice(&self.mmap[o..o + self.node_count * 2])
    }
    fn names(&self) -> &[u8] {
        &self.mmap[self.off.names..self.off.names + self.names_len]
    }
    fn children(&self) -> &[u32] {
        let cl = self.node_count - 1;
        bytemuck::cast_slice(&self.mmap[self.off.children..self.off.children + cl * 4])
    }
}

impl Store for MmapStore {
    fn parent_id(&self, id: NodeId) -> NodeId {
        self.cu32(self.off.parent)[id as usize]
    }
    fn child_ids(&self, id: NodeId) -> Vec<NodeId> {
        self.children_of(id).to_vec()
    }
    fn name(&self, id: NodeId) -> Vec<u8> {
        self.name_bytes(id).to_vec()
    }
    fn subtree_total(&self, id: NodeId) -> u64 {
        self.cu64(self.off.subtree_total)[id as usize]
    }
    fn meta(&self, id: NodeId) -> NodeMeta {
        let i = id as usize;
        NodeMeta {
            name: self.name(id),
            kind: Kind::from_u8(self.mmap[self.off.kind + i]).unwrap_or(Kind::Other),
            inode: self.cu64(self.off.inode)[i],
            dev: self.cu64(self.off.dev)[i],
            nlink: self.cu64(self.off.nlink)[i],
            size: self.cu64(self.off.size)[i],
            alloc: self.cu64(self.off.alloc)[i],
            mtime: self.ci64(self.off.mtime)[i],
            uid: self.cu32(self.off.uid)[i],
            gid: self.cu32(self.off.gid)[i],
            subtree_total: self.cu64(self.off.subtree_total)[i],
        }
    }
}

impl MemTree {
    /// Rebuild a tree from its cache.
    pub fn load_chonk(path: &Path) -> crate::Result<MemTree> {
        let s = MmapStore::open(path)?;
        let r = s.meta(ROOT_ID);
        let mut b = MemTreeBuilder::new(r.name, s.scan_dev());
        b.set_root_meta(r.inode, r.nlink, r.size, r.alloc, r.mtime, r.uid, r.gid);
        b.set_ctime(ROOT_ID, s.ctime(ROOT_ID) as i64);
        for id in 1..s.len() as NodeId {
            let m = s.meta(id);
            b.add(
                s.parent_id(id),
                m.name,
                m.kind,
                m.inode,
                m.dev,
                m.nlink,
                m.size,
                m.alloc,
                m.mtime,
                m.uid,
                m.gid,
            );
            b.set_ctime(id, s.ctime(id) as i64);
        }
        let tree = b.finish();
        if tree.subtree_total(ROOT_ID) != s.subtree_total(ROOT_ID) {
            return Err(corrupt("totals don't add up"));
        }
        Ok(tree)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> crate::memtree::MemTree {
        let mut b = MemTreeBuilder::new(b"/r".to_vec(), 9);
        b.set_root_meta(1, 1, 4096, 4096, 0, 0, 0);
        let d = b.add(ROOT_ID, b"d", Kind::Dir, 2, 9, 1, 4096, 4096, 0, 0, 0);
        b.add(d, b"f", Kind::File, 3, 9, 1, 100, 512, 0, 0, 0);
        b.add(ROOT_ID, b"yy", Kind::File, 4, 9, 1, 20, 1024, 0, 0, 0);
        b.finish()
    }

    #[test]
    fn write_cache_produces_valid_header_and_length() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.chonk");
        let t = sample();
        write_cache(&t, &p, "ext4", "vfs", 9, None).unwrap();
        let bytes = std::fs::read(&p).unwrap();
        assert!(bytes.len() >= HEADER_LEN);
        let h: Header = bytemuck::pod_read_unaligned(&bytes[..HEADER_LEN]);
        assert_eq!(h.magic, MAGIC);
        assert_eq!(h.format_ver, FORMAT_VER);
        assert_eq!(h.endian, 1);
        assert_eq!(h.complete, 1);
        assert_eq!(h.node_count as usize, t.len());
        assert_eq!(h.children_len, h.node_count - 1);
        assert_eq!(h.total_bytes, t.subtree_total(ROOT_ID));
        let o =
            offsets(t.len(), h.names_len as usize, h.children_len as usize, h.dir_count as usize).unwrap();
        assert_eq!(o.file_len, bytes.len());
        assert_eq!(checksum(&bytes), h.file_xxh3);
    }

    #[test]
    fn header_is_128_bytes() {
        assert_eq!(std::mem::size_of::<Header>(), HEADER_LEN);
    }

    #[test]
    fn offsets_are_contiguous_and_aligned() {
        // 6-byte names blob chosen so names-end is NOT 4-aligned -> align() is exercised
        let nl = 6usize;
        let o = offsets(3, nl, 2, 0).unwrap();
        assert_eq!(o.subtree_total, HEADER_LEN);
        assert_eq!(o.inode, HEADER_LEN + 3 * 8);
        assert_eq!(o.parent, HEADER_LEN + 7 * 3 * 8); // after 7 u64 columns
        assert_eq!(o.name_len % 2, 0);
        assert_ne!((o.names + nl) % 4, 0, "precondition: names end not pre-aligned, so align() does work");
        assert_eq!(o.children, (o.names + nl + 3) & !3usize, "children = names-end padded up to 4");
        assert_eq!(o.children % 4, 0, "u32 section must be 4-aligned");
        assert_eq!(o.file_len, o.children + 2 * 4);
    }

    #[test]
    fn mmapstore_round_trips_tree() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.chonk");
        let t = sample();
        write_cache(&t, &p, "ext4", "vfs", 9, None).unwrap();
        let s = MmapStore::open(&p).unwrap();

        assert_eq!(s.subtree_total(ROOT_ID), t.subtree_total(ROOT_ID));
        for id in 0..t.len() as NodeId {
            assert_eq!(s.name(id), t.name(id).to_vec(), "name {id}");
            assert_eq!(s.parent_id(id), t.parent(id), "parent {id}");
            let m = s.meta(id);
            let tm = <crate::memtree::MemTree as Store>::meta(&t, id);
            assert_eq!(m, tm, "meta {id}");
            let mut sc = s.child_ids(id);
            sc.sort();
            let mut tc = t.children(id).to_vec();
            tc.sort();
            assert_eq!(sc, tc, "children {id}");
        }
    }

    #[test]
    fn load_chonk_round_trips_with_apparent() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.chonk");
        let mut b = MemTreeBuilder::new(b"/root".to_vec(), 0xDE);
        b.set_root_meta(1, 1, 4096, 4096, 0, 0, 0);
        b.add(ROOT_ID, b"a", Kind::File, 2, 0xDE, 1, 100, 512, 0, 0, 0);
        let d = b.add(ROOT_ID, b"d", Kind::Dir, 3, 0xDE, 1, 4096, 4096, 0, 0, 0);
        b.add(d, b"b", Kind::File, 4, 0xDE, 1, 50, 1024, 0, 0, 0);
        let orig = b.finish();
        write_cache(&orig, &p, "ext4", "vfs", 0xDE, None).unwrap();

        let rt = MemTree::load_chonk(&p).unwrap();
        assert_eq!(rt.len(), orig.len());
        assert_eq!(rt.subtree_total(ROOT_ID), orig.subtree_total(ROOT_ID));
        assert_eq!(rt.apparent_total(ROOT_ID), orig.apparent_total(ROOT_ID));
        for id in 0..orig.len() as NodeId {
            assert_eq!(rt.name(id), orig.name(id), "name {id}");
            assert_eq!(rt.kind(id), orig.kind(id), "kind {id}");
            assert_eq!(crate::store::path(&rt, id), crate::store::path(&orig, id), "path {id}");
        }
    }

    #[test]
    fn expired_cache_is_stale_but_readable() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.chonk");
        let t = sample();
        write_cache(&t, &p, "ext4", "vfs", 9, None).unwrap();
        expire(&p).unwrap();
        assert_eq!(read_header(&p).unwrap().scanned_at, 0);
        assert_eq!(MmapStore::open(&p).unwrap().len(), t.len());
        let mut t = t;
        t.remove(&[1]);
        assert!(write_cache(&t, &p, "ext4", "vfs", 9, None).is_err());
    }

    #[test]
    fn mmapstore_rejects_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.chonk");
        write_cache(&sample(), &p, "ext4", "vfs", 9, None).unwrap();
        let mut bytes = std::fs::read(&p).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xFF;
        std::fs::write(&p, &bytes).unwrap();
        assert!(MmapStore::open(&p).is_err());
    }

    #[test]
    fn mmapstore_rejects_bad_magic_and_short() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.chonk");
        std::fs::write(&p, b"not a chonk file").unwrap();
        assert!(MmapStore::open(&p).is_err());
        let p2 = dir.path().join("empty.chonk");
        std::fs::write(&p2, b"").unwrap();
        assert!(MmapStore::open(&p2).is_err());
    }

    fn rechecksum(bytes: &mut [u8]) {
        let ck = checksum(bytes);
        bytes[CKSUM_OFF..CKSUM_OFF + 8].copy_from_slice(&ck.to_le_bytes());
    }

    #[test]
    fn mmapstore_rejects_truncation() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.chonk");
        write_cache(&sample(), &p, "ext4", "vfs", 9, None).unwrap();
        let mut bytes = std::fs::read(&p).unwrap();
        bytes.truncate(bytes.len() - 1);
        std::fs::write(&p, &bytes).unwrap();
        assert!(MmapStore::open(&p).is_err()); // length check, no panic
    }

    #[test]
    fn mmapstore_rejects_oob_child_start_without_panic() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.chonk");
        let t = sample();
        write_cache(&t, &p, "ext4", "vfs", 9, None).unwrap();
        let mut bytes = std::fs::read(&p).unwrap();
        let h: Header = bytemuck::pod_read_unaligned(&bytes[..HEADER_LEN]);
        let o =
            offsets(t.len(), h.names_len as usize, h.children_len as usize, h.dir_count as usize).unwrap();
        // corrupt node 0's child_start to a huge value, then fix the checksum
        bytes[o.child_start..o.child_start + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        rechecksum(&mut bytes);
        std::fs::write(&p, &bytes).unwrap();
        assert!(MmapStore::open(&p).is_err()); // bounds check rejects, NO panic
    }
}
