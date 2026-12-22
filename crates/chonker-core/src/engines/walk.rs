//! Walks any filesystem through the kernel, on many threads: each lists folders, stats what is in them
//! and queues the folders it finds. The tree is put together at the end.

use crate::engines::ScanOpts;
use crate::memtree::{MemTree, MemTreeBuilder};
use crate::meta::{Kind, NodeId, ROOT_ID};
use crate::{timed, Progress, Timings};
use rustix::fs::{makedev, open, statx, AtFlags, Mode, OFlags, RawDir, StatxFlags};
use std::collections::VecDeque;
use std::ffi::{CStr, OsStr};
use std::mem::MaybeUninit;
use std::ops::Range;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex};

pub struct ScanResult {
    pub tree: MemTree,
    pub skipped: Vec<Vec<u8>>,
}

struct Entry {
    name_start: usize,
    name_len: u16,
    kind: Kind,
    /// Number of the folder this is; only for folders.
    folder: u32,
    inode: u64,
    dev: u64,
    nlink: u64,
    size: u64,
    alloc: u64,
    mtime: i64,
    ctime: i64,
    uid: u32,
    gid: u32,
}

// None if the entry can't be read, as when it was deleted since the folder was listed. Symlinks are
// not followed.
fn statx_entry(dfd: impl AsFd, name: &CStr) -> Option<Entry> {
    let sx = statx(dfd, name, AtFlags::SYMLINK_NOFOLLOW, StatxFlags::BASIC_STATS).ok()?;
    Some(Entry {
        name_start: 0,
        name_len: name.to_bytes().len() as u16,
        kind: kind_from_mode(sx.stx_mode as u32),
        folder: 0,
        inode: sx.stx_ino,
        dev: makedev(sx.stx_dev_major, sx.stx_dev_minor),
        nlink: sx.stx_nlink as u64,
        size: sx.stx_size,
        alloc: sx.stx_blocks * 512,
        mtime: sx.stx_mtime.tv_sec,
        ctime: sx.stx_ctime.tv_sec,
        uid: sx.stx_uid,
        gid: sx.stx_gid,
    })
}

fn kind_from_mode(mode: u32) -> Kind {
    match mode & libc::S_IFMT {
        libc::S_IFDIR => Kind::Dir,
        libc::S_IFREG => Kind::File,
        libc::S_IFLNK => Kind::Symlink,
        _ => Kind::Other,
    }
}

/// What one thread read.
#[derive(Default)]
struct Found {
    entries: Vec<Entry>,
    names: Vec<u8>,
    /// Folders by number, and where in `entries` their contents are.
    folders: Vec<(u32, Range<usize>)>,
    skipped: Vec<Vec<u8>>,
}

struct Walk<'a> {
    queue: Mutex<Queue>,
    changed: Condvar,
    scan_dev: u64,
    one_fs: bool,
    /// Entries listed so far; past `limit` the walk stops.
    listed: AtomicU64,
    limit: u64,
    progress: Option<&'a Progress>,
}

struct Queue {
    /// Folders to read. First in, first out: neighbors tend to be close on the disk too.
    todo: VecDeque<(u32, PathBuf)>,
    /// Threads that are reading a folder, and so may find more.
    busy: usize,
    idle: usize,
    /// Folders numbered so far.
    folders: u32,
}

impl Walk<'_> {
    fn work(&self) -> Found {
        let mut out = Found::default();
        let mut buf = vec![MaybeUninit::uninit(); 64 << 10];
        while let Some((number, path)) = self.take() {
            let inside = self.read_folder(&path, &mut buf, &mut out);
            self.queue_folders(&path, &mut out, inside.clone());
            out.folders.push((number, inside));
        }
        out
    }

    /// The next folder to read; None once there are no more.
    fn take(&self) -> Option<(u32, PathBuf)> {
        let mut q = self.queue.lock().unwrap();
        loop {
            if self.listed.load(Relaxed) > self.limit {
                q.todo.clear();
            }
            if let Some(folder) = q.todo.pop_front() {
                q.busy += 1;
                return Some(folder);
            }
            if q.busy == 0 {
                return None;
            }
            q.idle += 1;
            q = self.changed.wait(q).unwrap();
            q.idle -= 1;
        }
    }

    // List one folder and stat its entries, leaving out those on other filesystems if `one_fs`.
    fn read_folder(&self, path: &Path, buf: &mut [MaybeUninit<u8>], out: &mut Found) -> Range<usize> {
        let start = out.entries.len();
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let Ok(fd) = open(path, flags, Mode::empty()) else {
            out.skipped.push(path.as_os_str().as_bytes().to_vec());
            return start..start;
        };
        let mut dir = RawDir::new(&fd, buf);
        let (mut listed, mut bytes) = (0, 0);
        while let Some(entry) = dir.next() {
            let Ok(entry) = entry else {
                out.skipped.push(path.as_os_str().as_bytes().to_vec());
                break;
            };
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            listed += 1;
            if listed > self.limit {
                break;
            }
            let Some(mut e) = statx_entry(&fd, name) else { continue };
            if self.one_fs && e.dev != self.scan_dev {
                continue;
            }
            e.name_start = out.names.len();
            out.names.extend_from_slice(name.to_bytes());
            bytes += e.alloc;
            out.entries.push(e);
        }
        self.listed.fetch_add(listed, Relaxed);
        if let Some(p) = self.progress {
            p.items.fetch_add((out.entries.len() - start) as u64, Relaxed);
            p.bytes.fetch_add(bytes, Relaxed);
        }
        start..out.entries.len()
    }

    // Number and queue the folders among the entries just read in `path`, and be done with that one.
    fn queue_folders(&self, path: &Path, out: &mut Found, inside: Range<usize>) {
        let names = &out.names;
        let mut found: Vec<(u32, PathBuf)> = Vec::new();
        for e in out.entries[inside.clone()].iter().filter(|e| e.kind == Kind::Dir) {
            found.push((0, path.join(OsStr::from_bytes(&names[e.name_start..][..e.name_len as usize]))));
        }
        let mut q = self.queue.lock().unwrap();
        let first = q.folders;
        q.folders += found.len() as u32;
        for (i, folder) in found.iter_mut().enumerate() {
            folder.0 = first + i as u32;
        }
        let wake = found.len().min(q.idle);
        q.todo.extend(found);
        q.busy -= 1;
        let finished = q.busy == 0 && q.todo.is_empty();
        drop(q);
        if finished {
            self.changed.notify_all();
        } else {
            (0..wake).for_each(|_| self.changed.notify_one());
        }
        for (i, e) in out.entries[inside].iter_mut().filter(|e| e.kind == Kind::Dir).enumerate() {
            e.folder = first + i as u32;
        }
    }
}

pub fn scan_vfs(
    root: &Path,
    opts: &ScanOpts,
    progress: Option<&Progress>,
    timings: Option<&Timings>,
) -> crate::Result<ScanResult> {
    Ok(walk_up_to(u64::MAX, root, opts, progress, timings)?.expect("no limit"))
}

/// `scan_vfs`, but gives up, returning None, on finding more than `limit` entries.
pub fn walk_up_to(
    limit: u64,
    root: &Path,
    opts: &ScanOpts,
    progress: Option<&Progress>,
    timings: Option<&Timings>,
) -> crate::Result<Option<ScanResult>> {
    let md = std::fs::symlink_metadata(root)?;
    let scan_dev = md.dev();
    let walk = Walk {
        queue: Mutex::new(Queue {
            todo: VecDeque::from([(0, root.to_path_buf())]),
            busy: 0,
            idle: 0,
            folders: 1,
        }),
        changed: Condvar::new(),
        scan_dev,
        one_fs: opts.one_file_system,
        listed: AtomicU64::new(0),
        limit,
        progress,
    };
    let mut found: Vec<Found> = timed(timings, "scan/walk", || {
        std::thread::scope(|s| {
            let workers: Vec<_> = (0..opts.waiting_threads()).map(|_| s.spawn(|| walk.work())).collect();
            workers.into_iter().map(|w| w.join().unwrap()).collect()
        })
    });
    if walk.listed.into_inner() > limit {
        return Ok(None);
    }

    let mut b = MemTreeBuilder::new(root.as_os_str().as_bytes().to_vec(), scan_dev);
    b.set_root_meta(md.ino(), md.nlink(), md.size(), md.blocks() * 512, md.mtime(), md.uid(), md.gid());
    b.set_ctime(ROOT_ID, md.ctime());
    let folders = walk.queue.into_inner().unwrap().folders;
    timed(timings, "scan/tree-add", || add_all(&mut b, &found, folders));
    let skipped = found.iter_mut().flat_map(|f| std::mem::take(&mut f.skipped)).collect();
    drop(found);
    let tree = timed(timings, "scan/finish", || b.finish());
    Ok(Some(ScanResult { tree, skipped }))
}

// Breadth-first, so that the order doesn't depend on which thread was faster.
fn add_all(b: &mut MemTreeBuilder, found: &[Found], folders: u32) {
    let mut contents = vec![(0, 0..0); folders as usize];
    for (thread, f) in found.iter().enumerate() {
        for (number, inside) in &f.folders {
            contents[*number as usize] = (thread, inside.clone());
        }
    }
    let mut todo: VecDeque<(NodeId, u32)> = VecDeque::from([(ROOT_ID, 0)]);
    while let Some((parent, number)) = todo.pop_front() {
        let (thread, inside) = contents[number as usize].clone();
        let f = &found[thread];
        for e in &f.entries[inside] {
            let name = &f.names[e.name_start..][..e.name_len as usize];
            let id =
                b.add(parent, name, e.kind, e.inode, e.dev, e.nlink, e.size, e.alloc, e.mtime, e.uid, e.gid);
            b.set_ctime(id, e.ctime);
            if e.kind == Kind::Dir {
                todo.push_back((id, e.folder));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{path, Store};
    use std::ffi::CString;

    #[test]
    fn statx_entry_reads_file_metadata() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f.bin"), vec![7u8; 5000]).unwrap();
        let std_md = std::fs::symlink_metadata(dir.path().join("f.bin")).unwrap();

        let dfd =
            open(dir.path(), OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty()).unwrap();
        let name = CString::new("f.bin").unwrap();
        let em = statx_entry(&dfd, &name).unwrap();

        assert_eq!(em.kind, Kind::File);
        assert_eq!(em.size, std_md.size());
        assert_eq!(em.alloc, std_md.blocks() * 512);
        assert_eq!(em.inode, std_md.ino());
        assert_eq!(em.dev, std_md.dev());
    }

    #[test]
    fn classifies_mode_bits() {
        assert_eq!(kind_from_mode(libc::S_IFDIR), Kind::Dir);
        assert_eq!(kind_from_mode(libc::S_IFREG), Kind::File);
        assert_eq!(kind_from_mode(libc::S_IFLNK), Kind::Symlink);
        assert_eq!(kind_from_mode(libc::S_IFSOCK), Kind::Other);
        // mode carries permission bits too; only the type field matters
        assert_eq!(kind_from_mode(libc::S_IFREG | 0o755), Kind::File);
    }

    fn scan(root: &Path) -> ScanResult {
        scan_vfs(root, &ScanOpts::default(), None, None).unwrap()
    }

    #[test]
    fn finds_everything_in_the_same_order_each_time() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..300 {
            let sub = dir.path().join(format!("{}/{}", i % 7, i));
            std::fs::create_dir_all(&sub).unwrap();
            std::fs::write(sub.join("file"), vec![1; i]).unwrap();
        }
        std::os::unix::fs::symlink("0", dir.path().join("link")).unwrap();
        let paths = |t: &MemTree| (0..t.len() as NodeId).map(|id| path(t, id)).collect::<Vec<_>>();
        let first = scan(dir.path());
        assert_eq!(first.tree.len(), 1 + 7 + 300 + 300 + 1);
        assert!(first.skipped.is_empty());
        for id in 0..first.tree.len() as NodeId {
            let md = std::fs::symlink_metadata(OsStr::from_bytes(&path(&first.tree, id))).unwrap();
            let meta = first.tree.meta(id);
            assert_eq!((meta.inode, meta.size), (md.ino(), md.size()));
        }
        for _ in 0..20 {
            assert_eq!(paths(&scan(dir.path()).tree), paths(&first.tree));
        }
    }

    #[test]
    fn gives_up_past_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        for d in ["a", "b", "c"] {
            std::fs::create_dir(dir.path().join(d)).unwrap();
            for i in 0..40 {
                std::fs::write(dir.path().join(d).join(i.to_string()), "").unwrap();
            }
        }
        let up_to = |limit| walk_up_to(limit, dir.path(), &ScanOpts::default(), None, None).unwrap();
        assert_eq!(up_to(123).unwrap().tree.len(), 124);
        for limit in [122, 41, 20, 0] {
            assert!(up_to(limit).is_none(), "{limit}");
        }
    }

    #[test]
    fn reports_folders_it_cannot_read() {
        let dir = tempfile::tempdir().unwrap();
        // Too long a path to open, whoever runs this.
        let mut deep = std::fs::File::open(dir.path()).unwrap();
        for _ in 0..20 {
            let name = CString::new(vec![b'n'; 250]).unwrap();
            rustix::fs::mkdirat(&deep, &name, Mode::RWXU).unwrap();
            let flags = OFlags::RDONLY | OFlags::DIRECTORY;
            deep = rustix::fs::openat(&deep, &name, flags, Mode::empty()).unwrap().into();
        }
        let res = scan(dir.path());
        assert_eq!(res.skipped.len(), 1);
        assert_eq!(res.tree.len(), res.skipped[0].len().div_ceil(251));
    }
}
