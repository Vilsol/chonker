//! XFS keeps inodes apart from the folders that list them. XFS_IOC_BULKSTAT hands them out in bulk and in
//! disk order, straight from what the kernel knows, which is all `--total` needs. A folder scan is the
//! ordinary walk, with the kernel told to read all inodes in the meantime: that takes it a fraction of a
//! second, while the walk alone would wait for a few of them at a time. Needs CAP_SYS_ADMIN.

use super::walk::scan_vfs;
use super::{ScanOpts, ScanResult};
use crate::{Error, Progress, Timings};
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering::Relaxed};
use std::time::Duration;

// _IOR('X', nr, a struct of `size` bytes)
const fn ior(nr: usize, size: usize) -> libc::c_ulong {
    ((2 << 30) | (size << 16) | ((b'X' as usize) << 8) | nr) as libc::c_ulong
}
const GEOMETRY: libc::c_ulong = ior(126, 256);
const BULKSTAT: libc::c_ulong = ior(127, HEADER);
const INUMBERS: libc::c_ulong = ior(128, HEADER);

const HEADER: usize = 64; // struct xfs_bulk_ireq, with the records right behind it
const STAT: usize = 192; // struct xfs_bulkstat
const CHUNK: usize = 24; // struct xfs_inumbers, about CHUNK_INODES numbers in a row
const CHUNK_INODES: usize = 64;

const ONE_GROUP: u32 = 1; // XFS_BULK_IREQ_AGNO
const SPECIAL: u32 = 2; // XFS_BULK_IREQ_SPECIAL
const SPECIAL_ROOT: u64 = 1;

/// Inodes asked for in one call. The kernel looks no further ahead on the disk than this.
const BATCH: usize = 2048;

fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

/// Asks for `n` records from inode number `from` on.
fn header(flags: u32, group: u32, from: u64, n: usize) -> [u8; HEADER] {
    let mut h = [0; HEADER];
    h[..8].copy_from_slice(&from.to_le_bytes());
    h[8..12].copy_from_slice(&flags.to_le_bytes());
    h[12..16].copy_from_slice(&(n as u32).to_le_bytes());
    h[20..24].copy_from_slice(&group.to_le_bytes());
    h
}

/// A bulk request and room for its answer.
struct Request {
    code: libc::c_ulong,
    record: usize,
    buf: Vec<u8>,
}

impl Request {
    fn new(code: libc::c_ulong, record: usize, records: usize) -> Self {
        Request { code, record, buf: vec![0; HEADER + records * record] }
    }

    /// The records, and where to go on after them.
    fn call(
        &mut self,
        fs: &File,
        flags: u32,
        group: u32,
        from: u64,
        n: usize,
    ) -> io::Result<(std::slice::ChunksExact<'_, u8>, u64)> {
        assert!(n <= (self.buf.len() - HEADER) / self.record);
        self.buf[..HEADER].copy_from_slice(&header(flags, group, from, n));
        if unsafe { libc::ioctl(fs.as_raw_fd(), self.code, self.buf.as_mut_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let (next, got) = (u64_at(&self.buf, 0), u32_at(&self.buf, 16) as usize);
        Ok((self.buf[HEADER..HEADER + got * self.record].chunks_exact(self.record), next))
    }
}

struct Geometry {
    block_size: u32,
    inode_size: u32,
    /// The parts the filesystem is split into, each with inodes of its own.
    groups: u32,
}

fn geometry(fs: &File) -> io::Result<Geometry> {
    let mut g = [0u8; 256]; // struct xfs_fsop_geom
    if unsafe { libc::ioctl(fs.as_raw_fd(), GEOMETRY, g.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Geometry { block_size: u32_at(&g, 0), inode_size: u32_at(&g, 24), groups: u32_at(&g, 12) })
}

/// Is `root` the top of its filesystem? Fails if bulk calls aren't allowed.
fn is_top(fs: &File, root: &Path) -> crate::Result<bool> {
    let mut req = Request::new(BULKSTAT, STAT, 1);
    let (mut found, _) = req.call(fs, SPECIAL, 0, SPECIAL_ROOT, 1)?;
    let top = found.next().ok_or_else(|| Error::Unsupported("no xfs root inode".into()))?;
    Ok(u64_at(top, 0) == std::fs::symlink_metadata(root)?.ino())
}

fn alloc(stat: &[u8]) -> u64 {
    u64_at(stat, 16) * u32_at(stat, 96) as u64
}

// Without file data, blocks for extended attributes aren't in `alloc`, only counted as extents.
fn attr_extents(stat: &[u8]) -> u32 {
    u32_at(stat, 120)
}

fn nlink(stat: &[u8]) -> u32 {
    u32_at(stat, 112)
}

/// Allocated bytes of the filesystem with its top at `root`.
pub fn total(root: &Path) -> crate::Result<u64> {
    let fs = File::open(root)?;
    if !is_top(&fs, root)? {
        return Err(Error::Unsupported("not a whole filesystem".into()));
    }
    let Geometry { block_size, groups, .. } = geometry(&fs)?;
    let taken = |stat: &[u8]| match (nlink(stat), alloc(stat)) {
        (0, _) => 0, // deleted, but still open
        // An extent of attributes is all but always one block.
        (_, 0) => attr_extents(stat) as u64 * block_size as u64,
        (_, alloc) => alloc,
    };
    // Two threads in one group would be slower than one: for each inode the kernel locks the group's header,
    // and they would mostly wait for each other.
    let next_group = AtomicU32::new(0);
    let sum_groups = || -> io::Result<u64> {
        let mut req = Request::new(BULKSTAT, STAT, BATCH);
        let mut sum = 0;
        loop {
            let group = next_group.fetch_add(1, Relaxed);
            if group >= groups {
                return Ok(sum);
            }
            let mut from = 0;
            loop {
                let (stats, next) = req.call(&fs, ONE_GROUP, group, from, BATCH)?;
                if stats.len() == 0 {
                    break;
                }
                sum += stats.map(taken).sum::<u64>();
                from = next;
            }
        }
    };
    let threads = ScanOpts::default().threads.min(groups as usize);
    std::thread::scope(|s| {
        let sums: Vec<_> = (0..threads).map(|_| s.spawn(sum_groups)).collect();
        Ok(sums.into_iter().map(|t| t.join().unwrap()).sum::<io::Result<u64>>()?)
    })
}

/// Chunks of inodes the kernel reads ahead of a call for BATCH inodes, at the least.
const AHEAD: usize = BATCH / CHUNK_INODES;

pub fn scan_xfs(
    root: &Path,
    opts: &ScanOpts,
    progress: Option<&Progress>,
    timings: Option<&Timings>,
) -> crate::Result<ScanResult> {
    let fs = File::open(root)?;
    let whole = is_top(&fs, root)?;
    let geometry = geometry(&fs)?;
    let stat = rustix::fs::fstatvfs(&fs)?;
    // Reading all inodes for a small folder isn't worth it, so first see that it has many of them.
    let threshold = if whole { 0 } else { stat.f_files.saturating_sub(stat.f_ffree) / 8 };

    let own = Progress::default();
    let progress = progress.unwrap_or(&own);
    let before = progress.items.load(Relaxed);
    let done = AtomicBool::new(false);
    let next_group = AtomicU32::new(0);
    let room = AtomicI64::new(available_memory() as i64 / 2);
    let read_ahead = || {
        while progress.items.load(Relaxed) - before < threshold && !done.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(2));
        }
        loop {
            let group = next_group.fetch_add(1, Relaxed);
            // Failing here only makes the walk slower.
            if group >= geometry.groups || read_group_ahead(&fs, &geometry, group, &room, &done).is_err() {
                return;
            }
        }
    };
    std::thread::scope(|s| {
        for _ in 0..opts.threads.min(geometry.groups as usize) {
            s.spawn(read_ahead);
        }
        let res = scan_vfs(root, opts, Some(progress), timings);
        done.store(true, Relaxed);
        res
    })
}

// Have the kernel start reading a group's inodes into its cache. Beyond the `room` for them, given in
// bytes, they would only push each other out.
fn read_group_ahead(
    fs: &File,
    geometry: &Geometry,
    group: u32,
    room: &AtomicI64,
    done: &AtomicBool,
) -> io::Result<()> {
    let mut req = Request::new(INUMBERS, CHUNK, 4096);
    let hint = Hint::new()?;
    let mut from = 0;
    loop {
        let (chunks, next) = req.call(fs, ONE_GROUP, group, from, 4096)?;
        if chunks.len() == 0 {
            return Ok(());
        }
        let used: Vec<u64> = chunks.filter(|c| c[16] > 0).map(|c| u64_at(c, 0)).collect();
        for run in used.chunks(AHEAD) {
            let bytes = (run.len() * CHUNK_INODES) as i64 * geometry.inode_size as i64;
            if done.load(Relaxed) || room.fetch_sub(bytes, Relaxed) < bytes {
                return Ok(());
            }
            hint.send(fs, group, run[0])?;
        }
        from = next;
    }
}

/// Makes the kernel read ahead for a bulk request but not answer it, which would take many times as long.
/// The request sits at the end of a buffer with nothing usable behind it, so the kernel gives up on
/// writing the first record.
struct Hint(*mut u8);

impl Hint {
    const SIZE: usize = 1 << 16; // a multiple of any page size

    fn new() -> io::Result<Self> {
        let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
        let buf = unsafe { libc::mmap(std::ptr::null_mut(), 2 * Self::SIZE, libc::PROT_NONE, flags, -1, 0) };
        if buf == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let hint = Hint(buf.cast());
        if unsafe { libc::mprotect(buf, Self::SIZE, libc::PROT_READ | libc::PROT_WRITE) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(hint)
    }

    fn send(&self, fs: &File, group: u32, from: u64) -> io::Result<()> {
        let ret = unsafe {
            let at = self.0.add(Self::SIZE - HEADER);
            at.cast::<[u8; HEADER]>().write(header(ONE_GROUP, group, from, BATCH));
            libc::ioctl(fs.as_raw_fd(), BULKSTAT, at)
        };
        match io::Error::last_os_error() {
            e if ret < 0 && e.raw_os_error() != Some(libc::EFAULT) => Err(e),
            _ => Ok(()),
        }
    }
}

impl Drop for Hint {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.0.cast(), 2 * Self::SIZE) };
    }
}

// Bytes that can be taken without swapping.
fn available_memory() -> u64 {
    let info = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let kb =
        info.lines().find_map(|l| l.strip_prefix("MemAvailable:")?.trim().strip_suffix(" kB")?.parse().ok());
    kb.unwrap_or(0u64) * 1024
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_available_memory() {
        assert!(available_memory() > 1 << 20);
    }

    // A failing hint would only make scans slower, so nothing else would notice.
    #[test]
    #[ignore]
    fn the_kernel_takes_hints() {
        let mnt = Path::new("/mnt/chonker-xfs");
        if !crate::filesystem::mounts().unwrap().iter().any(|m| m.point == mnt) {
            eprintln!(
                "skipped: {mnt:?} is not mounted (run: sudo bash crates/chonker/tests/fixtures/setup-fs.sh)"
            );
            return;
        }
        let fs = File::open(mnt).unwrap();
        let geometry = geometry(&fs).unwrap();
        let hint = Hint::new().unwrap();
        let mut inodes = 0;
        for group in 0..geometry.groups {
            let mut req = Request::new(INUMBERS, CHUNK, 4096);
            for chunk in req.call(&fs, ONE_GROUP, group, 0, 4096).unwrap().0 {
                inodes += chunk[16] as u64;
                hint.send(&fs, group, u64_at(chunk, 0)).unwrap();
            }
        }
        let stat = rustix::fs::fstatvfs(&fs).unwrap();
        // Three are the filesystem's own; there may be more that only it knows of.
        assert!(inodes > 3500 && inodes.abs_diff(stat.f_files - stat.f_ffree) < 10, "{inodes}");
        assert!(hint.send(&fs, geometry.groups, 0).is_err(), "no such group");

        let (room, done) = (AtomicI64::new(1 << 40), AtomicBool::new(false));
        for group in 0..geometry.groups {
            read_group_ahead(&fs, &geometry, group, &room, &done).unwrap();
        }
        let asked = (1 << 40) - room.load(Relaxed);
        assert!(asked >= inodes as i64 * geometry.inode_size as i64, "{asked} bytes for {inodes} inodes");
    }
}
