//! The `--save` format: a scan as an SQLite database (tables in `schema`).

use crate::memtree::{MemTree, MemTreeBuilder};
use crate::meta::{Kind, NodeId, NodeMeta, ROOT_ID};
use crate::schema::{INDEXES, SCHEMA_TABLES, SCHEMA_VERSION, VIEW_PATHS};
use crate::store::Store;
use crate::{sqlite_bulk, timed, unix_now, Error, Timings};
use rusqlite::{params, Connection, Row};
use std::path::Path;

/// Save `t` to `dest`, replacing it only once the new file is complete.
pub fn write_index(
    t: &MemTree,
    dest: &Path,
    fs_type: &str,
    engine: &str,
    scan_dev: u64,
    timings: Option<&Timings>,
) -> crate::Result<()> {
    let tmp = dest.with_extension(format!("{}.tmp", std::process::id()));
    let bulk = sqlite_bulk::supports(t).then(|| std::thread::available_parallelism().map_or(1, |n| n.get()));
    let written = write_to(t, &tmp, fs_type, engine, scan_dev, timings, bulk);
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return written;
    }
    Ok(std::fs::rename(&tmp, dest)?)
}

// With `bulk_threads`, SQLite only creates the schema and `sqlite_bulk` fills it in.
fn write_to(
    t: &MemTree,
    tmp: &Path,
    fs_type: &str,
    engine: &str,
    scan_dev: u64,
    timings: Option<&Timings>,
    bulk_threads: Option<usize>,
) -> crate::Result<()> {
    let path_hashes = timed(timings, "index/path_hash", || t.path_hashes());
    let mut conn = Connection::open(tmp)?;
    conn.pragma_update(None, "page_size", sqlite_bulk::PAGE as i64)?;
    conn.pragma_update(None, "journal_mode", "OFF")?;
    conn.pragma_update(None, "synchronous", "OFF")?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "cache_size", -262144)?;
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    conn.execute_batch(SCHEMA_TABLES)?;
    let tx = conn.transaction()?;
    if bulk_threads.is_none() {
        timed(timings, "index/insert", || insert_nodes(&tx, t, &path_hashes, scan_dev))?;
    }
    for (label, sql) in INDEXES {
        // Indexing an empty table isn't worth a line; the bulk writer reports its own times.
        timed(timings.filter(|_| bulk_threads.is_none()), label, || tx.execute_batch(sql))?;
    }
    tx.execute_batch(VIEW_PATHS)?;
    tx.execute(
        "INSERT INTO scan (root,scanned_at,fs_type,engine,tool_ver,total_bytes,node_count,
         dev,complete,profile)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,1,'full')",
        params![
            t.name(ROOT_ID),
            unix_now(),
            fs_type,
            engine,
            env!("CARGO_PKG_VERSION"),
            t.subtree_total(ROOT_ID) as i64,
            t.len() as i64,
            scan_dev as i64
        ],
    )?;
    timed(timings, "index/commit", || tx.commit())?;

    let Some(threads) = bulk_threads else { return Ok(()) };
    let root = |name: &str| {
        conn.query_row("SELECT rootpage FROM sqlite_master WHERE name=?1", [name], |r| r.get::<_, u32>(0))
    };
    let roots = sqlite_bulk::Roots {
        nodes: root("nodes")?,
        ix_child: root("ix_child")?,
        ix_lft: root("ix_lft")?,
        ix_phash: root("ix_phash")?,
    };
    drop(conn);
    let file = std::fs::OpenOptions::new().read(true).write(true).open(tmp)?;
    sqlite_bulk::fill(&file, t, &path_hashes, scan_dev, &roots, threads, timings)?;
    Ok(())
}

fn insert_nodes(conn: &Connection, t: &MemTree, path_hashes: &[u64], scan_dev: u64) -> crate::Result<()> {
    let mut stmt = conn.prepare(
        "INSERT INTO nodes (id,parent_id,name,path_hash,lft,rgt,depth,kind,inode,dev,
         nlink,size,alloc,mtime,uid,gid,shared,exclusive,subtree_total)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,NULL,NULL,?17)",
    )?;
    for id in 0..t.len() as NodeId {
        let m = t.meta(id);
        let (lft, rgt) = t.interval(id);
        stmt.execute(params![
            id as i64,
            (id != ROOT_ID).then(|| t.parent(id) as i64),
            m.name,
            path_hashes[id as usize] as i64,
            lft as i64,
            rgt as i64,
            t.depth(id) as i64,
            m.kind as u8 as i64,
            m.inode as i64,
            (m.dev != scan_dev).then_some(m.dev as i64),
            m.nlink as i64,
            m.size as i64,
            m.alloc as i64,
            m.mtime,
            m.uid as i64,
            m.gid as i64,
            m.subtree_total as i64
        ])?;
    }
    Ok(())
}

pub struct SqliteStore {
    conn: Connection,
    scan_dev: u64,
}

// By default SQLite creates what isn't there.
fn open_existing(p: &Path) -> crate::Result<Connection> {
    Ok(Connection::open_with_flags(p, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?)
}

impl SqliteStore {
    /// When the scan in `p` was made.
    pub fn scanned_at(p: &Path) -> crate::Result<i64> {
        Ok(open_existing(p)?.query_row("SELECT scanned_at FROM scan", [], |r| r.get(0))?)
    }
    pub fn open(p: &Path) -> crate::Result<Self> {
        let conn = open_existing(p)?;
        let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if v > SCHEMA_VERSION {
            return Err(Error::Unsupported(format!(
                "index schema v{v} newer than supported v{SCHEMA_VERSION}"
            )));
        }
        let complete: i64 = conn.query_row("SELECT complete FROM scan", [], |r| r.get(0)).unwrap_or(0);
        if complete != 1 {
            return Err(Error::Unsupported("incomplete index".into()));
        }
        let scan_dev: i64 = conn.query_row("SELECT dev FROM scan", [], |r| r.get(0)).unwrap_or(0);
        Ok(SqliteStore { conn, scan_dev: scan_dev as u64 })
    }

    // A row of `parent_id, name, kind, inode, dev, nlink, size, alloc, mtime, uid, gid, subtree_total`.
    fn node(&self, r: &Row) -> rusqlite::Result<(NodeId, NodeMeta)> {
        let parent = r.get::<_, Option<NodeId>>(0)?.unwrap_or(ROOT_ID);
        let kind: i64 = r.get(2)?;
        let meta = NodeMeta {
            name: r.get(1)?,
            kind: Kind::from_u8(kind as u8).ok_or(rusqlite::Error::IntegralValueOutOfRange(2, kind))?,
            inode: r.get::<_, i64>(3)? as u64,
            dev: r.get::<_, Option<i64>>(4)?.map_or(self.scan_dev, |v| v as u64),
            nlink: r.get::<_, i64>(5)? as u64,
            size: r.get::<_, i64>(6)? as u64,
            alloc: r.get::<_, i64>(7)? as u64,
            mtime: r.get(8)?,
            uid: r.get::<_, i64>(9)? as u32,
            gid: r.get::<_, i64>(10)? as u32,
            subtree_total: r.get::<_, i64>(11)? as u64,
        };
        Ok((parent, meta))
    }
}

impl Store for SqliteStore {
    fn parent_id(&self, id: NodeId) -> NodeId {
        self.conn
            .query_row("SELECT parent_id FROM nodes WHERE id=?1", [id], |r| r.get::<_, Option<NodeId>>(0))
            .unwrap()
            .unwrap_or(ROOT_ID)
    }
    fn child_ids(&self, id: NodeId) -> Vec<NodeId> {
        let mut stmt =
            self.conn.prepare_cached("SELECT id FROM nodes WHERE parent_id=?1 ORDER BY id").unwrap();
        stmt.query_map([id], |r| r.get(0)).unwrap().filter_map(|x| x.ok()).collect()
    }
    fn name(&self, id: NodeId) -> Vec<u8> {
        self.conn.query_row("SELECT name FROM nodes WHERE id=?1", [id], |r| r.get(0)).unwrap()
    }
    fn subtree_total(&self, id: NodeId) -> u64 {
        self.conn
            .query_row("SELECT subtree_total FROM nodes WHERE id=?1", [id], |r| r.get::<_, i64>(0))
            .unwrap() as u64
    }
    fn meta(&self, id: NodeId) -> NodeMeta {
        self.conn
            .query_row(
                "SELECT parent_id,name,kind,inode,dev,nlink,size,alloc,mtime,uid,gid,subtree_total
                 FROM nodes WHERE id=?1",
                [id],
                |r| self.node(r),
            )
            .unwrap()
            .1
    }
}

impl MemTree {
    /// Read a whole `--save` file.
    pub fn load_index(path: &Path) -> crate::Result<MemTree> {
        let s = SqliteStore::open(path)?;
        let total_bytes: i64 = s.conn.query_row("SELECT total_bytes FROM scan", [], |r| r.get(0))?;
        // Ids were handed out parent first, so each parent is in the tree before its children.
        let mut stmt = s.conn.prepare(
            "SELECT parent_id,name,kind,inode,dev,nlink,size,alloc,mtime,uid,gid,subtree_total
             FROM nodes ORDER BY id",
        )?;
        let mut rows = stmt.query([])?;
        let first = rows.next()?.ok_or_else(|| Error::Unsupported("incomplete index".into()))?;
        let (_, r) = s.node(first)?;
        let mut b = MemTreeBuilder::new(r.name, s.scan_dev);
        b.set_root_meta(r.inode, r.nlink, r.size, r.alloc, r.mtime, r.uid, r.gid);
        while let Some(row) = rows.next()? {
            let (parent, m) = s.node(row)?;
            b.add(parent, m.name, m.kind, m.inode, m.dev, m.nlink, m.size, m.alloc, m.mtime, m.uid, m.gid);
        }
        let tree = b.finish();
        if tree.subtree_total(ROOT_ID) != total_bytes as u64 {
            return Err(Error::Unsupported("index integrity check failed".into()));
        }
        Ok(tree)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> MemTree {
        let mut b = MemTreeBuilder::new(b"/r".to_vec(), 9);
        b.set_root_meta(1, 1, 4096, 4096, 0, 0, 0);
        let d = b.add(ROOT_ID, b"d", Kind::Dir, 2, 9, 1, 4096, 4096, 0, 0, 0);
        b.add(d, b"f", Kind::File, 3, 9, 1, 100, 100, 0, 0, 0);
        b.finish()
    }

    #[test]
    fn write_then_reopen_counts() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("scan.db");
        write_index(&sample(), &db, "ext4", "vfs", 9, None).unwrap();
        let conn = Connection::open(&db).unwrap();
        let nodes: i64 = conn.query_row("SELECT count(*) FROM nodes", [], |r| r.get(0)).unwrap();
        assert_eq!(nodes, 3);
        let complete: i64 = conn.query_row("SELECT complete FROM scan", [], |r| r.get(0)).unwrap();
        assert_eq!(complete, 1);
        let total: i64 = conn.query_row("SELECT total_bytes FROM scan", [], |r| r.get(0)).unwrap();
        assert_eq!(total, 8292); // 4096 root + 4096 d + 100 f
    }

    // Awkward on purpose: ids not grouped by parent, long and prefix-sharing names, hardlinks,
    // foreign devs, extreme integers, and a root name near the bulk writer's limit.
    fn big_sample(n: u64) -> MemTree {
        let mut b = MemTreeBuilder::new(vec![b'r'; 1900], 9);
        b.set_root_meta(1, 1, 4096, 4096, 0, 0, 0);
        let mut dirs = vec![ROOT_ID];
        let mut x = 88172645463325252u64;
        for i in 0..n {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let kind = if x.is_multiple_of(8) { Kind::Dir } else { Kind::File };
            let mut name = format!("shared-prefix-{}-{i}", x % 97).into_bytes();
            if x.is_multiple_of(5) {
                name.resize(255, b'\xff');
            }
            let parent = if x.is_multiple_of(3) { ROOT_ID } else { dirs[(x >> 20) as usize % dirs.len()] };
            let id = b.add(
                parent,
                name,
                kind,
                if x.is_multiple_of(11) { 7 } else { x >> 1 },
                9 + x.is_multiple_of(13) as u64,
                1 + x.is_multiple_of(11) as u64,
                x >> (x % 50 + 14),
                x >> (x % 40 + 24),
                (x as i64) >> (x % 64),
                (x >> 33) as u32,
                (x % 3) as u32,
            );
            if kind == Kind::Dir {
                dirs.push(id);
            }
        }
        b.finish()
    }

    #[test]
    fn bulk_writer_matches_sqlite_inserts() {
        let t = big_sample(15_000);
        assert!(sqlite_bulk::supports(&t));
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.db");
        write_to(&t, &a, "ext4", "vfs", 9, None, None).unwrap();
        let integrity = |conn: &Connection| -> String {
            conn.query_row("PRAGMA main.integrity_check", [], |r| r.get(0)).unwrap()
        };
        // 253 and 1000 leave uneven remainders; a chunk must never end up with an empty page.
        for threads in [1, 12, 253, 1000] {
            let b = dir.path().join(format!("b{threads}.db"));
            write_to(&t, &b, "ext4", "vfs", 9, None, Some(threads)).unwrap();
            let conn = Connection::open(&b).unwrap();
            assert_eq!(integrity(&conn), "ok", "{threads} threads");
            conn.execute("ATTACH ?1 AS a", [a.to_str().unwrap()]).unwrap();
            for (x, y) in [("main", "a"), ("a", "main")] {
                let extra: i64 = conn
                    .query_row(
                        &format!(
                            "SELECT count(*) FROM (SELECT * FROM {x}.nodes EXCEPT SELECT * FROM {y}.nodes)"
                        ),
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(extra, 0, "{threads} threads: rows in {x} missing from {y}");
            }
        }
        let b = dir.path().join("b12.db");
        assert_eq!(MemTree::load_index(&b).unwrap().len(), t.len());
        let conn = Connection::open(&b).unwrap();
        // The result must stay a normal, writable database.
        conn.execute("DELETE FROM nodes WHERE id % 3 = 1", []).unwrap();
        assert_eq!(integrity(&conn), "ok");
    }
}
