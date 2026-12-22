//! The on-disk format, as far as a scan needs it: superblock, group descriptors, inodes and directory
//! blocks. Offsets are those of <https://docs.kernel.org/filesystems/ext4/>.

use crate::meta::Kind;
use std::fs::File;
use std::os::unix::fs::FileExt;

const SB_OFFSET: u64 = 1024;
const EXT4_MAGIC: u16 = 0xEF53;
const EXTENTS_FL: u32 = 0x8_0000; // 1<<19
const HUGE_FILE_FL: u32 = 0x4_0000; // 1<<18
const INLINE_DATA_FL: u32 = 0x1000_0000; // 1<<28
const EA_INODE_FL: u32 = 0x20_0000; // 1<<21: holds another inode's xattr, in no directory
const COMPAT_ORPHAN_FILE: u32 = 0x1000;
const ROCOMPAT_PROJECT: u32 = 0x2000;
const BG_INODE_UNINIT: u16 = 0x1;
pub const ROOT_INO: u32 = 2;
const ROCOMPAT_HUGE_FILE: u32 = 0x8;
const S_IFMT: u16 = 0xF000;
const S_IFDIR: u16 = 0x4000;
const S_IFREG: u16 = 0x8000;
const S_IFLNK: u16 = 0xA000;
pub const FT_UNKNOWN: u8 = 0; // ext4_dir_entry_2 file_type
pub const FT_FILE: u8 = 1;
pub const FT_DIR: u8 = 2;

fn rd_u16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn rd_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

pub struct Ext4 {
    pub file: File,
    pub block_size: u64,
    pub inode_size: u64,
    pub inodes_per_group: u32,
    rocompat_huge: bool,
    pub inode_table: Vec<u64>, // per-group inode-table start block
    pub inodes_used: u64,
    pub inode_bitmap: Vec<Option<u64>>, // per-group inode-bitmap block; None if no inode was ever used
    pub hidden: Vec<u32>,               // allocated inodes in no directory: journal, quota files, ...
}

impl Ext4 {
    pub fn open(path: &str) -> crate::Result<Ext4> {
        let file = File::open(path)?;
        // Metadata reads are scattered: block-device readahead only inflates them (cold /: 21.2 GB
        // read without this, 16.3 GB with). Buffered beats O_DIRECT here: inode-table pages are
        // shared across levels, and warm re-scans stay in RAM (cold 11.0 vs 12.0 s, warm 7.3 vs 11.8 s).
        rustix::fs::fadvise(&file, 0, 0, rustix::fs::Advice::Random)?;
        let mut sb = [0u8; 1024];
        file.read_exact_at(&mut sb, SB_OFFSET)?;
        if rd_u16(&sb, 56) != EXT4_MAGIC {
            return Err(crate::Error::Unsupported("not ext4 (bad magic)".into()));
        }

        let log_bs = rd_u32(&sb, 24);
        let block_size = 1024u64 << log_bs;
        let inodes_count = rd_u32(&sb, 0);
        let inodes_per_group = rd_u32(&sb, 40);
        let rev = rd_u32(&sb, 76);
        let inode_size = if rev >= 1 { rd_u16(&sb, 88) as u64 } else { 128 };
        let incompat = rd_u32(&sb, 96); // s_feature_incompat (0x60)
        let rocompat = rd_u32(&sb, 100); // s_feature_ro_compat (0x64)
        let is_64bit = incompat & 0x80 != 0;
        let desc_size = if is_64bit {
            match rd_u16(&sb, 254) as u64 {
                0 => 64,
                size => size,
            }
        } else {
            32
        };
        let first_data_block = rd_u32(&sb, 20) as u64;
        let n_groups = (inodes_count as u64).div_ceil(inodes_per_group as u64) as usize;

        // Group descriptor table starts in the block after the superblock.
        let gdt_off = (first_data_block + 1) * block_size;
        let mut gdt = vec![0u8; n_groups * desc_size as usize];
        file.read_exact_at(&mut gdt, gdt_off)?;

        let first_ino = if rev >= 1 { rd_u32(&sb, 84) } else { 11 };
        let mut hidden: Vec<u32> = (1..first_ino).filter(|&i| i != ROOT_INO).collect();
        if rd_u32(&sb, 92) & COMPAT_ORPHAN_FILE != 0 {
            hidden.push(rd_u32(&sb, 0x280));
        }
        if rocompat & ROCOMPAT_PROJECT != 0 {
            hidden.push(rd_u32(&sb, 0x26C));
        }
        hidden.retain(|&i| i != 0);
        hidden.sort_unstable();
        hidden.dedup();

        let mut inode_table = Vec::with_capacity(n_groups);
        let mut inode_bitmap = Vec::with_capacity(n_groups);
        for g in 0..n_groups {
            let d = &gdt[g * desc_size as usize..];
            let lo = rd_u32(d, 8) as u64;
            let hi = if desc_size >= 64 { rd_u32(d, 40) as u64 } else { 0 };
            inode_table.push(lo | (hi << 32));
            let bitmap_hi = if desc_size >= 64 { rd_u32(d, 36) as u64 } else { 0 };
            let used = rd_u16(d, 18) & BG_INODE_UNINIT == 0;
            inode_bitmap.push(used.then_some(rd_u32(d, 4) as u64 | (bitmap_hi << 32)));
        }

        Ok(Ext4 {
            file,
            block_size,
            inode_size,
            inodes_per_group,
            rocompat_huge: rocompat & ROCOMPAT_HUGE_FILE != 0,
            inode_table,
            inodes_used: (inodes_count - rd_u32(&sb, 16)) as u64,
            inode_bitmap,
            hidden,
        })
    }

    pub fn read_inode(&self, ino: u32) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; self.inode_size as usize];
        self.file.read_exact_at(&mut buf, self.inode_off(ino)?).ok()?;
        Some(buf)
    }

    fn inode_alloc_bytes(&self, inode: &[u8]) -> u64 {
        let flags = rd_u32(inode, 32);
        let blocks_lo = rd_u32(inode, 28) as u64;
        let blocks_hi = rd_u16(inode, 116) as u64;
        let blocks = blocks_lo | (blocks_hi << 32);
        if self.rocompat_huge && (flags & HUGE_FILE_FL != 0) {
            blocks * self.block_size // i_blocks counts fs blocks
        } else {
            blocks * 512
        }
    }

    fn inode_size_bytes(&self, inode: &[u8]) -> u64 {
        rd_u32(inode, 4) as u64 | ((rd_u32(inode, 108) as u64) << 32)
    }

    // What an inode adds to the filesystem's total: nothing if it's free, deleted but still open
    // (no links left), or an xattr holder. A hardlinked inode is one inode, so it counts once.
    pub fn counted_bytes(&self, inode: &[u8]) -> u64 {
        let in_tree = rd_u16(inode, 26) > 0 && rd_u32(inode, 32) & EA_INODE_FL == 0;
        if in_tree {
            self.inode_alloc_bytes(inode)
        } else {
            0
        }
    }

    // Physical addresses of the data blocks below an extent tree node.
    fn walk_extents(&self, node: &[u8], out: &mut Vec<u64>) {
        if rd_u16(node, 0) != 0xF30A {
            return; // not an extent tree
        }
        let entries = rd_u16(node, 2) as usize;
        let depth = rd_u16(node, 6);
        for i in 0..entries {
            let e = &node[12 + i * 12..];
            if depth == 0 {
                let ee_len = rd_u16(e, 4);
                let len = if ee_len > 32768 { ee_len - 32768 } else { ee_len } as u64;
                let start = rd_u32(e, 8) as u64 | ((rd_u16(e, 6) as u64) << 32);
                out.extend(start..start + len);
            } else {
                let child = rd_u32(e, 4) as u64 | ((rd_u16(e, 8) as u64) << 32);
                let mut blk = vec![0u8; self.block_size as usize];
                if self.file.read_exact_at(&mut blk, child * self.block_size).is_ok() {
                    self.walk_extents(&blk, out);
                }
            }
        }
    }

    // Physical addresses of a directory's data blocks. False if it has none, its entries being in the
    // inode itself (inline data), which isn't parsed here.
    fn dir_block_addrs(&self, inode: &[u8], out: &mut Vec<u64>) -> bool {
        let flags = rd_u32(inode, 32);
        if flags & INLINE_DATA_FL != 0 {
            return false;
        }
        if flags & EXTENTS_FL != 0 {
            self.walk_extents(&inode[40..40 + 60], out);
        } else {
            self.blockmap_blocks(inode, out);
        }
        true
    }

    // The ext2/3 block map: 12 direct + single/double/triple indirect.
    fn blockmap_blocks(&self, inode: &[u8], out: &mut Vec<u64>) {
        let ib = &inode[40..40 + 60];
        for i in 0..12 {
            let b = rd_u32(ib, i * 4) as u64;
            if b != 0 {
                out.push(b);
            }
        }
        for (slot, level) in [(12usize, 1u32), (13, 2), (14, 3)] {
            let b = rd_u32(ib, slot * 4) as u64;
            if b != 0 {
                self.read_indirect(b, level, out);
            }
        }
    }

    fn read_indirect(&self, blk: u64, level: u32, out: &mut Vec<u64>) {
        let mut buf = vec![0u8; self.block_size as usize];
        if self.file.read_exact_at(&mut buf, blk * self.block_size).is_err() {
            return;
        }
        let n = (self.block_size / 4) as usize;
        for i in 0..n {
            let ptr = rd_u32(&buf, i * 4) as u64;
            if ptr == 0 {
                continue;
            }
            if level == 1 {
                out.push(ptr);
            } else {
                self.read_indirect(ptr, level - 1, out);
            }
        }
    }

    pub fn inode_off(&self, ino: u32) -> Option<u64> {
        if ino == 0 {
            return None;
        }
        let g = ((ino - 1) / self.inodes_per_group) as usize;
        let idx = ((ino - 1) % self.inodes_per_group) as u64;
        Some(self.inode_table.get(g)? * self.block_size + idx * self.inode_size)
    }

    // Parse (child_ino, file_type, name) from one directory data block (ext4_dir_entry_2), skipping
    // . and .. and entries whose inode number can't map to an inode table. Names go into one
    // per-block buffer rather than a Vec each (~19M names on /).
    pub fn parse_dir_block(&self, blk: &[u8]) -> DirBlock {
        let mut out = DirBlock::default();
        let mut off = 0usize;
        while off + 8 <= blk.len() {
            let ino = rd_u32(blk, off);
            let rec_len = rd_u16(blk, off + 4) as usize;
            let name_len = blk[off + 6] as usize;
            let ftype = blk[off + 7];
            if rec_len < 8 {
                break;
            }
            if ino != 0 && name_len > 0 && off + 8 + name_len <= blk.len() {
                let name = &blk[off + 8..off + 8 + name_len];
                if name != b"." && name != b".." && self.inode_off(ino).is_some() {
                    out.ents.push((ino, ftype, out.names.len() as u32, name_len as u8));
                    out.names.extend_from_slice(name);
                }
            }
            off += rec_len;
        }
        out
    }

    pub fn child_meta(&self, inode: &[u8]) -> Child {
        let mode = rd_u16(inode, 0);
        let dir = if mode & S_IFMT == S_IFDIR { self.dir_info(inode) } else { None };
        Child {
            mode,
            nlink: rd_u16(inode, 26) as u64,
            size: self.inode_size_bytes(inode),
            alloc: self.inode_alloc_bytes(inode),
            mtime: inode_mtime(inode),
            ctime: inode_ctime(inode),
            uid: rd_u16(inode, 2) as u32 | (rd_u16(inode, 120) as u32) << 16,
            gid: rd_u16(inode, 24) as u32 | (rd_u16(inode, 122) as u32) << 16,
            dir,
        }
    }

    // None for inline-data dirs.
    fn dir_info(&self, inode: &[u8]) -> Option<DirInfo> {
        let mut blocks = Vec::new();
        if !self.dir_block_addrs(inode, &mut blocks) {
            return None;
        }
        // i_ctime plus, on 256-byte inodes, i_ctime_extra: nanoseconds and 2 more bits of seconds.
        let extra = if inode.len() > 128 && rd_u16(inode, 128) >= 8 { rd_u32(inode, 132) } else { 0 };
        let sec = rd_u32(inode, 12);
        Some(DirInfo {
            all_blocks: blocks.len() as u64 * self.block_size == self.inode_size_bytes(inode),
            blocks,
            stamp: (extra as u64) << 32 | sec as u64,
            ctime: sec as i32 as i64 + ((extra as i64 & 3) << 32),
        })
    }
}

// Where a dir's entries are, and what says whether they changed: ctime moves on every add, remove
// or rename in the dir, and unlike mtime it can't be set back from user space.
pub struct DirInfo {
    pub blocks: Vec<u64>,
    pub all_blocks: bool, // false if part of the block map was unreadable
    pub stamp: u64,       // full-resolution ctime, compared for equality only
    pub ctime: i64,       // seconds
}

#[derive(Default)]
pub struct DirBlock {
    pub ents: Vec<(u32, u8, u32, u8)>, // ino, file_type, name offset in `names`, name length
    pub names: Vec<u8>,
}

// One child inode's metadata. `dir` is Some for a directory whose entries live in data blocks; None
// for non-dirs and inline-data dirs.
pub struct Child {
    pub mode: u16,
    pub nlink: u64,
    pub size: u64,
    pub alloc: u64,
    pub mtime: i64,
    pub ctime: i64,
    pub uid: u32,
    pub gid: u32,
    pub dir: Option<DirInfo>,
}

pub fn inode_ctime(inode: &[u8]) -> i64 {
    rd_u32(inode, 12) as i64
}

// Signed seconds, which on inodes with room for i_mtime_extra get two more bits from it.
fn inode_mtime(inode: &[u8]) -> i64 {
    let extra = if inode.len() > 128 && rd_u16(inode, 128) >= 12 { rd_u32(inode, 136) } else { 0 };
    rd_u32(inode, 16) as i32 as i64 + ((extra as i64 & 3) << 32)
}

pub fn kind_from_mode(mode: u16) -> Kind {
    match mode & S_IFMT {
        S_IFDIR => Kind::Dir,
        S_IFREG => Kind::File,
        S_IFLNK => Kind::Symlink,
        _ => Kind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_meta_reads_mtime_not_ctime() {
        let fs = Ext4 {
            file: tempfile::tempfile().unwrap(),
            block_size: 4096,
            inode_size: 256,
            inodes_per_group: 8192,
            rocompat_huge: false,
            inode_table: vec![1],
            inodes_used: 0,
            inode_bitmap: vec![None],
            hidden: vec![],
        };
        let mut inode = [0u8; 256];
        inode[8..12].copy_from_slice(&1u32.to_le_bytes()); // i_atime
        inode[12..16].copy_from_slice(&2u32.to_le_bytes()); // i_ctime
        inode[16..20].copy_from_slice(&3u32.to_le_bytes()); // i_mtime
        let m = fs.child_meta(&inode);
        assert_eq!((m.ctime, m.mtime), (2, 3));

        inode[2..4].copy_from_slice(&1u16.to_le_bytes()); // i_uid, low and high half
        inode[120..122].copy_from_slice(&2u16.to_le_bytes());
        inode[24..26].copy_from_slice(&3u16.to_le_bytes()); // i_gid
        inode[122..124].copy_from_slice(&4u16.to_le_bytes());
        inode[16..20].copy_from_slice(&(-5i32).to_le_bytes());
        let m = fs.child_meta(&inode);
        assert_eq!((m.uid, m.gid, m.mtime), (0x2_0001, 0x4_0003, -5));
        inode[128..130].copy_from_slice(&32u16.to_le_bytes()); // i_extra_isize
        inode[136..140].copy_from_slice(&1u32.to_le_bytes()); // i_mtime_extra: one epoch later
        assert_eq!(fs.child_meta(&inode).mtime, (1 << 32) - 5);
    }
}
