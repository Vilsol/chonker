//! Tables of a `--save` file.

pub const SCHEMA_VERSION: i64 = 1;

pub const SCHEMA_TABLES: &str = r#"
CREATE TABLE scan (
  root BLOB, scanned_at INTEGER, fs_type TEXT, engine TEXT, tool_ver TEXT,
  total_bytes INTEGER, node_count INTEGER, dev INTEGER, complete INTEGER,
  profile TEXT
);
CREATE TABLE nodes (
  id INTEGER PRIMARY KEY, parent_id INTEGER, name BLOB, path_hash INTEGER,
  lft INTEGER, rgt INTEGER, depth INTEGER, kind INTEGER,
  inode INTEGER, dev INTEGER, nlink INTEGER, size INTEGER, alloc INTEGER,
  mtime INTEGER, uid INTEGER, gid INTEGER, shared INTEGER, exclusive INTEGER,
  subtree_total INTEGER
);
"#;

/// (label in `--timings`, statement)
pub const INDEXES: &[(&str, &str)] = &[
    ("index/ix_child", "CREATE INDEX ix_child ON nodes(parent_id, name, kind, alloc, subtree_total);"),
    ("index/ix_lft", "CREATE INDEX ix_lft   ON nodes(lft);"),
    ("index/ix_phash", "CREATE INDEX ix_phash ON nodes(path_hash);"),
];

pub const VIEW_PATHS: &str = r#"
CREATE VIEW paths AS WITH RECURSIVE p(id, path) AS (
  SELECT id, name FROM nodes WHERE parent_id IS NULL
  UNION ALL SELECT n.id, p.path || '/' || n.name FROM nodes n JOIN p ON n.parent_id = p.id
) SELECT * FROM p;
"#;
