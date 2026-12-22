//! What `--save` writes, read back every way it can be.

use chonker_core::memtree::{MemTree, MemTreeBuilder};
use chonker_core::meta::{Kind, NodeId, ROOT_ID};
use chonker_core::sqlite_store::{write_index, SqliteStore};
use chonker_core::store::{path, Store};
use chonker_core::Timings;
use rusqlite::Connection;
use std::path::PathBuf;

fn sample() -> MemTree {
    let mut b = MemTreeBuilder::new(b"/r".to_vec(), 9);
    b.set_root_meta(1, 1, 4096, 4096, 0, 0, 0);
    let d = b.add(ROOT_ID, "d", Kind::Dir, 2, 9, 1, 4096, 4096, 0, 0, 0);
    b.add(d, "f", Kind::File, 3, 9, 1, 100, 512, 0, 0, 0);
    b.add(ROOT_ID, "y", Kind::File, 4, 9, 1, 20, 1024, 0, 0, 0);
    b.add(ROOT_ID, "mnt", Kind::Dir, 5, 99, 1, 4096, 4096, 0, 0, 0);
    b.finish()
}

fn save(t: &MemTree, timings: Option<&Timings>) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("scan.db");
    write_index(t, &db, "ext4", "vfs", 9, timings).unwrap();
    (dir, db)
}

#[test]
fn has_the_whole_schema() {
    let (_dir, db) = save(&sample(), None);
    let c = Connection::open(&db).unwrap();
    let count = |sql: &str| c.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(
        count("SELECT count(*) FROM sqlite_master WHERE name IN ('ix_child', 'ix_lft', 'ix_phash', 'paths')"),
        4
    );
    assert_eq!(count("SELECT count(*) FROM nodes WHERE path_hash IS NULL"), 0);
    let profile: String = c.query_row("SELECT profile FROM scan", [], |r| r.get(0)).unwrap();
    assert_eq!(profile, "full");
}

#[test]
fn reports_what_took_time() {
    let t = Timings::default();
    save(&sample(), Some(&t));
    let labels: Vec<&str> = t.entries().iter().map(|(l, _)| *l).collect();
    for want in ["index/path_hash", "index/insert", "index/ix_child", "index/commit"] {
        assert!(labels.contains(&want), "missing {want}; got {labels:?}");
    }
}

#[test]
fn nested_sets_match_the_tree() {
    let t = sample();
    let (_dir, db) = save(&t, None);
    let c = Connection::open(&db).unwrap();
    for id in 0..t.len() as NodeId {
        let row = c
            .query_row("SELECT lft, rgt, depth FROM nodes WHERE id=?1", [id], |r| {
                Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64, r.get::<_, u32>(2)?))
            })
            .unwrap();
        let (lft, rgt) = t.interval(id);
        assert_eq!(row, (lft, rgt, t.depth(id)), "node {id}");
    }
}

#[test]
fn sqlite_store_agrees_with_the_tree() {
    let t = sample();
    let (_dir, db) = save(&t, None);
    let s = SqliteStore::open(&db).unwrap();
    for id in 0..t.len() as NodeId {
        assert_eq!(t.meta(id), s.meta(id), "meta of {id}");
        assert_eq!(t.subtree_total(id), s.subtree_total(id), "total of {id}");
        assert_eq!(path(&t, id), path(&s, id), "path of {id}");
        assert_eq!(t.child_ids(id), s.child_ids(id), "children of {id}");
    }
}

#[test]
fn load_index_round_trips() {
    let t = sample();
    let (_dir, db) = save(&t, None);
    let loaded = MemTree::load_index(&db).unwrap();
    assert_eq!(loaded.len(), t.len());
    for id in 0..t.len() as NodeId {
        assert_eq!(loaded.meta(id), t.meta(id), "meta of {id}");
        assert_eq!(loaded.apparent_total(id), t.apparent_total(id), "apparent size of {id}");
        assert_eq!(loaded.subtree_count(id), t.subtree_count(id), "count of {id}");
    }
}

#[test]
fn load_index_rejects_missing_file() {
    assert!(MemTree::load_index(std::path::Path::new("/nonexistent/x.db")).is_err());
}
