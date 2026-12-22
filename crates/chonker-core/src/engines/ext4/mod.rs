//! Reads ext4 metadata straight off the block device, bypassing the kernel's per-file calls. Needs read
//! access to the device; on any failure the caller falls back to walking the filesystem.

mod batch;
mod disk;
mod level;
mod total;

pub use total::total;

use crate::cache_store::MmapStore;
use crate::engines::{ScanOpts, ScanResult};
use crate::memtree::MemTreeBuilder;
use crate::meta::{Kind, NodeId, ROOT_ID};
use crate::progress::{Progress, Stage};
use crate::{timed, unix_now, Error, Timings};
use batch::read_batch;
use disk::{kind_from_mode, DirInfo, Ext4, ROOT_INO};
use level::{read_now, InoSet, Level, Listing, Prev};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{atomic::Ordering::Relaxed, mpsc, Mutex};
use std::time::{Duration, Instant};

// ext4 picks a file's blocks, and updates its on-disk size, only when the data is written out: 30 s
// after the write by default, later if the disk is swamped. Files changed this recently (seconds)
// get their size from the kernel instead.
const UNSETTLED: i64 = 300;

pub fn scan_ext4(
    root: &Path,
    opts: &ScanOpts,
    prev: Option<&MmapStore>,
    progress: Option<&Progress>,
    timings: Option<&Timings>,
) -> crate::Result<ScanResult> {
    let settled = unix_now() - 2;
    let info = crate::filesystem::detect_fs(root)?;
    if info.source.is_empty() {
        return Err(Error::Unsupported("no block device for ext4 mount".into()));
    }
    let fs = timed(timings, "ext4/open", || Ext4::open(&info.source))?;
    let md = std::fs::symlink_metadata(root)?;
    let scan = Scan {
        fs: &fs,
        root: root.as_os_str().as_bytes(),
        root_ino: md.ino() as u32,
        dev: md.dev(),
        threads: opts.threads.max(1),
        settled,
        mounted: true,
        progress,
        timings,
    };
    scan.run(prev)
}

// Run `f`, adding the time it took to `d` if `on`.
fn acc<T>(on: bool, d: &mut Duration, f: impl FnOnce() -> T) -> T {
    if !on {
        return f();
    }
    let s = Instant::now();
    let r = f();
    *d += s.elapsed();
    r
}

struct Scan<'a> {
    fs: &'a Ext4,
    root: &'a [u8],
    root_ino: u32,
    dev: u64,
    threads: usize,
    /// Folders changed after this (seconds) may still be changing: their listing is not reused.
    settled: i64,
    /// `root` is a path the kernel can be asked about, not a bare image.
    mounted: bool,
    progress: Option<&'a Progress>,
    timings: Option<&'a Timings>,
}

struct Walked {
    b: MemTreeBuilder,
    /// Entries still without metadata: (inode, node).
    deferred: Vec<(u32, NodeId)>,
    skipped: Vec<Vec<u8>>,
}

impl Scan<'_> {
    fn run(&self, prev: Option<&MmapStore>) -> crate::Result<ScanResult> {
        let inode = self
            .fs
            .read_inode(self.root_ino)
            .ok_or_else(|| Error::Unsupported("root inode unreadable".into()))?;
        let root = self.fs.child_meta(&inode);
        if kind_from_mode(root.mode) != Kind::Dir {
            return Err(Error::Unsupported("root is not a directory".into()));
        }
        let ino = self.root_ino as u64;
        let mut b = MemTreeBuilder::new(self.root.to_vec(), self.dev);
        b.set_root_meta(ino, root.nlink, root.size, root.alloc, root.mtime, root.uid, root.gid);
        b.set_ctime(ROOT_ID, root.ctime);

        let prev = prev.and_then(|p| Prev::new(p, self.dev, self.inode_limit()));
        if let Some(p) = self.progress {
            // Best guess at the entry count: last time's, else (for a whole fs) the inodes in use.
            let whole_fs = if self.root_ino == ROOT_INO { self.fs.inodes_used } else { 0 };
            p.enter(Stage::Listing, prev.as_ref().map_or(whole_fs, |p| p.store.inodes().len() as u64));
        }
        let Walked { mut b, deferred, skipped } = self.walk(b, root.dir, prev.as_ref())?;
        self.read_files(&mut b, &deferred)?;
        let tree = timed(self.timings, "ext4/finish", || b.finish());
        Ok(ScanResult { tree, skipped })
    }

    // Inode numbers are below this.
    fn inode_limit(&self) -> usize {
        self.fs.inode_table.len() * self.fs.inodes_per_group as usize + 1
    }

    fn count_items(&self, n: usize) {
        if let Some(p) = self.progress {
            p.items.fetch_add(n as u64, Relaxed);
            p.step(n as u64);
        }
    }

    // Add every entry to the tree, level by level: each level's dir blocks, then its subdirs' inodes,
    // are read as one sorted, coalesced, deep-queue batch. Other inodes aren't needed to keep walking,
    // so those entries get placeholder metadata, to be read in one go at the end: a level's inodes
    // share table pages with other levels', and those pages were re-read 2.5 times over (10.3 GB for
    // 4.1 GB of unique pages on a full /).
    //
    // Finished levels go to a builder thread, so adding nodes overlaps the next level's reads. Node
    // ids are add order, hence predictable: `next_id` numbers entries exactly as the builder will.
    fn walk(
        &self,
        mut b: MemTreeBuilder,
        root_dir: Option<DirInfo>,
        prev: Option<&Prev>,
    ) -> crate::Result<Walked> {
        let (fs, dev) = (self.fs, self.dev);
        let (block_len, inode_len) = (fs.block_size as u32, fs.inode_size as u32);
        let on = self.timings.is_some();
        let (mut t_dir, mut t_inode, mut t_add) = (Duration::ZERO, Duration::ZERO, Duration::ZERO);
        let listing = |ino: u32, now: DirInfo| match prev {
            Some(p) => p.listing(ino, now),
            None => Listing::Read(now),
        };
        let mut skipped: Vec<Vec<u8>> = Vec::new();
        let mut stamps: Vec<(NodeId, u64)> = Vec::new();
        let mut dirs: Vec<(NodeId, Listing)> = Vec::new();
        match root_dir {
            Some(d) => dirs.push((ROOT_ID, listing(self.root_ino, d))),
            None => skipped.push(b"<inline-data-dir>".to_vec()),
        }

        let (mut b, deferred) = std::thread::scope(|s| -> crate::Result<_> {
            let (tx, rx) = mpsc::channel::<Level>();
            let builder = s.spawn(move || {
                let mut deferred: Vec<(u32, NodeId)> = Vec::new();
                for level in rx {
                    level.add_to(&mut b, &mut deferred, dev);
                }
                (b, deferred)
            });
            let mut next_id = ROOT_ID + 1;
            while !dirs.is_empty() {
                let blk_reqs: Vec<(u64, u32)> = dirs
                    .iter()
                    .filter_map(|(_, l)| if let Listing::Read(d) = l { Some(&d.blocks) } else { None })
                    .flat_map(|blks| blks.iter().map(|&pb| (pb * fs.block_size, block_len)))
                    .collect();
                let blocks = acc(on, &mut t_dir, || {
                    read_batch(&fs.file, &blk_reqs, self.threads, |d| {
                        let block = fs.parse_dir_block(d);
                        self.count_items(block.ents.len());
                        block
                    })
                })?;
                for (_, l) in &dirs {
                    if let (Listing::Cached { old, .. }, Some(p)) = (l, prev) {
                        self.count_items(p.store.children_of(*old).len());
                    }
                }
                let mut level = Level { prev: prev.map(|p| p.store), dirs, blocks, metas: Vec::new() };

                let mut ino_reqs: Vec<(u64, u32)> = Vec::new();
                level.for_each(|_, ino, ft, _| {
                    if read_now(ft) {
                        ino_reqs.push((fs.inode_off(ino).unwrap(), inode_len))
                    }
                });
                let mut metas = acc(on, &mut t_inode, || {
                    read_batch(&fs.file, &ino_reqs, self.threads, |d| fs.child_meta(d))
                })?;

                let mut next = Vec::new();
                let mut incomplete = Vec::new(); // dirs missing a child whose inode was unreadable
                let mut m = metas.iter_mut();
                level.for_each(|parent, ino, ft, _| {
                    if read_now(ft) {
                        let Some(m) = m.next().unwrap() else {
                            incomplete.push(parent);
                            return;
                        };
                        if kind_from_mode(m.mode) == Kind::Dir {
                            match m.dir.take() {
                                Some(d) => next.push((next_id, listing(ino, d))),
                                None => skipped.push(b"<inline-data-dir>".to_vec()),
                            }
                        }
                    }
                    next_id += 1;
                });
                level.stamps(&incomplete, self.settled, &mut stamps);
                level.metas = metas;
                tx.send(level).expect("builder thread is alive");
                dirs = next;
            }
            drop(tx);
            // Only the wait shows up in the timings; the rest of the building overlapped the reads.
            Ok(acc(on, &mut t_add, || builder.join().unwrap()))
        })?;
        b.set_dir_stamps(stamps);
        if let Some(t) = self.timings {
            t.record("ext4/read-dir", t_dir);
            t.record("ext4/read-inode", t_inode);
            t.record("ext4/tree-add", t_add);
        }
        Ok(Walked { b, deferred, skipped })
    }

    // Fill in the entries `walk` left without metadata. Hardlinks are read once, and so is each
    // inode-table page. An unreadable inode leaves its node at zero size.
    fn read_files(&self, b: &mut MemTreeBuilder, deferred: &[(u32, NodeId)]) -> crate::Result<()> {
        let start = Instant::now();
        let (fs, inode_len) = (self.fs, self.fs.inode_size as u32);
        let inos = InoSet::new(self.inode_limit(), deferred.iter().map(|d| d.0));
        let reqs: Vec<(u64, u32)> = inos.iter().map(|ino| (fs.inode_off(ino).unwrap(), inode_len)).collect();
        if let Some(p) = self.progress {
            p.enter(Stage::Sizes, reqs.len() as u64);
        }
        let metas = read_batch(&fs.file, &reqs, self.threads, |d| {
            let m = fs.child_meta(d);
            if let Some(p) = self.progress {
                p.bytes.fetch_add(m.alloc, Relaxed);
                p.step(1);
            }
            m
        })?;
        if let Some(p) = self.progress {
            p.enter(Stage::Tree, 0);
        }
        let since = if self.mounted { unix_now() - UNSETTLED } else { i64::MAX };
        let recent = Mutex::new(Vec::new());
        b.update_nodes(deferred, self.threads, |ino, id, node| {
            if let Some(m) = &metas[inos.index(ino).unwrap()] {
                node.set_meta(kind_from_mode(m.mode), m.nlink, m.size, m.alloc, m.mtime, m.uid, m.gid);
                node.set_ctime(m.ctime);
                if m.ctime >= since {
                    recent.lock().unwrap().push(id);
                }
            }
        });
        let mut recent = recent.into_inner().unwrap();
        recent.sort_unstable();
        if let Some(t) = self.timings {
            t.record("ext4/read-files", start.elapsed());
        }
        timed(self.timings, "ext4/recent", || self.ask_kernel(b, &recent));
        Ok(())
    }

    // Replace what the disk said about `recent` (ascending ids) by what the kernel knows. Files that
    // are gone, replaced or out of reach keep their on-disk numbers.
    fn ask_kernel(&self, b: &mut MemTreeBuilder, recent: &[NodeId]) {
        let paths: Vec<(PathBuf, NodeId)> = recent.iter().map(|&id| (b.path(id), id)).collect();
        let items: Vec<(&Path, NodeId)> = paths.iter().map(|(p, id)| (p.as_path(), *id)).collect();
        b.update_nodes(&items, self.threads, |path, _, node| {
            let Ok(md) = std::fs::symlink_metadata(path) else { return };
            if md.dev() != self.dev || md.ino() != node.inode {
                return;
            }
            let alloc = md.blocks() * 512;
            if let Some(p) = self.progress {
                p.bytes.fetch_add(alloc.saturating_sub(node.alloc), Relaxed);
            }
            let kind = kind_from_mode(md.mode() as u16);
            node.set_meta(kind, md.nlink(), md.size(), alloc, md.mtime(), md.uid(), md.gid());
            node.set_ctime(md.ctime());
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memtree::MemTree;

    // Scan an image: a file is a block device as far as the parser cares, so this needs no root.
    pub fn scan_image(img: &str, prev: Option<&MmapStore>, settled: i64) -> MemTree {
        let fs = Ext4::open(img).unwrap();
        let scan = Scan {
            fs: &fs,
            root: b"/",
            root_ino: ROOT_INO,
            dev: 9,
            threads: 3,
            settled,
            mounted: false,
            progress: None,
            timings: None,
        };
        scan.run(prev).unwrap().tree
    }

    pub fn sh(cmd: &str, args: &[&str]) -> bool {
        std::process::Command::new(cmd)
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    type Row = (NodeId, Vec<u8>, Vec<u8>, u64, u64, u64, u64);
    fn rows(t: &MemTree) -> Vec<Row> {
        (0..t.len() as NodeId)
            .map(|id| {
                let m = crate::store::Store::meta(t, id);
                (
                    t.parent(id),
                    m.name,
                    format!("{:?}", m.kind).into_bytes(),
                    m.inode,
                    m.size,
                    m.alloc,
                    t.subtree_total(id),
                )
            })
            .collect()
    }

    // The kernel holds back sizes of files just written; the raw scan has to agree with it anyway.
    #[test]
    fn sees_files_the_kernel_has_not_written_yet() {
        use std::os::unix::fs::MetadataExt;
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..300 {
            std::fs::write(tmp.path().join(format!("f{i}")), vec![1u8; 5000 + i]).unwrap();
        }
        std::fs::hard_link(tmp.path().join("f0"), tmp.path().join("link")).unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let Ok(scan) = scan_ext4(&root, &ScanOpts::default(), None, None, None) else {
            eprintln!("skipped: needs the temp folder on ext4 and read access to its device");
            return;
        };
        for id in 1..scan.tree.len() as NodeId {
            let md = std::fs::symlink_metadata(root.join(std::str::from_utf8(scan.tree.name(id)).unwrap()))
                .unwrap();
            assert_eq!((scan.tree.own_size(id), scan.tree.own_alloc(id)), (md.size(), md.blocks() * 512));
            assert!(md.blocks() > 0);
        }
    }

    // debugfs edits directories without touching their ctime, which lets each half of the rule be
    // tested: same ctime -> listing reused, new ctime -> listing re-read.
    #[test]
    fn incremental_scan_matches_full_scan() {
        if !sh("mkfs.ext4", &["-V"]) || !sh("debugfs", &["-V"]) {
            eprintln!("skipped: needs mkfs.ext4 and debugfs");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let (src, img, cache) = (tmp.path().join("src"), tmp.path().join("img"), tmp.path().join("c.chonk"));
        for d in ["same/deep/er", "changed/sub", "many"] {
            std::fs::create_dir_all(src.join(d)).unwrap();
        }
        for i in 0..600 {
            std::fs::write(src.join(format!("many/a-rather-long-file-name-{i}")), "x").unwrap();
        }
        for f in ["same/f", "same/deep/er/g", "changed/old", "changed/sub/h"] {
            std::fs::write(src.join(f), [7u8; 5000]).unwrap();
        }
        std::fs::hard_link(src.join("same/f"), src.join("changed/link")).unwrap();
        std::fs::write(tmp.path().join("new"), [1u8; 9000]).unwrap();
        let (src, img, new) = (src.to_str().unwrap(), img.to_str().unwrap(), tmp.path().join("new"));
        assert!(sh("truncate", &["-s", "32M", img]) && sh("mkfs.ext4", &["-q", "-F", "-d", src, img]));

        let scan = |prev: Option<&MmapStore>, settled: i64| scan_image(img, prev, settled);
        let save = |t: &MemTree| {
            crate::write_cache(t, &cache, "ext4", "ext4-raw", 9, None).unwrap();
            MmapStore::open(&cache).unwrap()
        };
        let edit = |cmds: &[&str]| {
            for c in cmds {
                assert!(sh("debugfs", &["-w", "-R", c, img]), "{c}");
            }
        };
        let has = |t: &MemTree, name: &[u8]| (0..t.len() as NodeId).any(|id| t.name(id) == name);
        const LATER: i64 = i64::MAX;

        let first = scan(None, LATER);
        assert!(first.len() > 610);
        let n_dirs = (0..first.len() as NodeId).filter(|&id| first.kind(id) == Kind::Dir).count();
        assert_eq!(first.dir_stamps.len(), n_dirs, "every dir is reusable");
        assert_eq!(scan(None, 0).dir_stamps.len(), 0, "recently changed dirs are not");
        let prev = save(&first);
        let again = scan(Some(&prev), LATER);
        assert_eq!(rows(&again), rows(&first));
        assert_eq!(again.dir_stamps, first.dir_stamps, "reused listings stay reusable");

        // Listing changed but ctime didn't: the stale listing coming back proves it was reused.
        let write = format!("write {} changed/added", new.to_str().unwrap());
        edit(&[&write, "rm changed/old", "mkdir changed/newdir", "sif same/f size 4321"]);
        let hidden = scan(Some(&prev), LATER);
        assert!(has(&hidden, b"old") && !has(&hidden, b"added"));
        // File metadata is fresh even where the listing is reused.
        let f = (0..hidden.len() as NodeId).find(|&id| hidden.name(id) == b"f").unwrap();
        assert_eq!(hidden.own_size(f), 4321);

        // With the ctime moved, as the kernel does, the result is exactly a full scan's.
        edit(&["sif changed ctime 20300101000000"]);
        let full = scan(None, LATER);
        assert!(has(&full, b"added") && has(&full, b"newdir") && !has(&full, b"old"));
        let inc = scan(Some(&prev), LATER);
        assert_eq!(rows(&inc), rows(&full));
        assert_eq!(
            rows(&scan(Some(&save(&inc)), LATER)),
            rows(&full),
            "and again from the incremental result"
        );

        // Another device's cache is ignored.
        let other = {
            crate::write_cache(&first, &cache, "ext4", "ext4-raw", 10, None).unwrap();
            MmapStore::open(&cache).unwrap()
        };
        assert_eq!(rows(&scan(Some(&other), LATER)), rows(&full));
    }
}
