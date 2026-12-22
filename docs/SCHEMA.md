# The saved scan format

`chonker PATH --save scan.db` writes the whole scan to a SQLite database. Any SQLite tool can
open it. This page describes schema version 1, which is stored as `PRAGMA user_version`.

## `scan`

One row about the scan itself.

| Column | |
|---|---|
| `root` | Full path of the scanned folder, as a blob |
| `scanned_at` | Unix time in seconds |
| `fs_type` | `ext4`, `xfs`, `btrfs`, `zfs` or `other` |
| `engine` | `ext4-raw`, `btrfs-tree`, `xfs-readahead`, `vfs-pipeline` (the ordinary walk), or `single-file` |
| `tool_ver` | chonker version |
| `total_bytes` | Space on disk of everything, hardlinked files counted once |
| `node_count` | Number of rows in `nodes` |
| `dev` | Device number of the root |
| `complete` | Always 1; a file that isn't finished never gets its final name |
| `profile` | Always `full` |

## `nodes`

One row per file, folder, symlink and so on.

| Column | |
|---|---|
| `id` | The root is 0; a parent's id is always lower than its children's |
| `parent_id` | `NULL` for the root |
| `name` | Name as a blob, since file names need not be valid UTF-8. The root has its full path here |
| `path_hash` | 64-bit XXH3 hash of the full path, for matching entries between two scans of the same folder |
| `lft`, `rgt` | Everything inside a folder has a `lft` between the folder's `lft` and `rgt` |
| `depth` | 0 for the root |
| `kind` | 0 folder, 1 file, 2 symlink, 3 anything else |
| `inode`, `nlink` | Inode number and number of hardlinks |
| `dev` | Device number, or `NULL` if it is the same as `scan.dev` |
| `size` | File size in bytes |
| `alloc` | Space on disk in bytes. Every name of a hardlinked file has the full amount |
| `subtree_total` | Space on disk including everything inside. Of a hardlinked file's names, only one has the amount and the rest have 0 |
| `mtime` | Modification time, Unix seconds |
| `uid`, `gid` | Owner |
| `shared`, `exclusive` | Reserved, always `NULL` |

To add files up, use `subtree_total` with `kind = 1`. Adding up `alloc` counts hardlinked files more
than once.

There are three indexes: `ix_child` for the contents of a folder, `ix_lft` for everything below one,
and `ix_phash` for comparing scans.

## `paths`

A view with the columns `id` and `path`. It works out the path of every entry whenever you use it, so
on a large scan prefer the second query below. If you scanned `/`, paths from either start with two
slashes.

## Queries

The largest entries directly inside the scanned folder:

```sql
SELECT CAST(name AS TEXT), subtree_total
FROM nodes
WHERE parent_id = 0
ORDER BY subtree_total DESC
LIMIT 20;
```

The path of one entry, here number 7:

```sql
WITH RECURSIVE up(id, parent_id, path) AS (
  SELECT id, parent_id, CAST(name AS TEXT) FROM nodes WHERE id = 7
  UNION ALL
  SELECT n.id, n.parent_id, CAST(n.name AS TEXT) || '/' || up.path
  FROM nodes n JOIN up ON n.id = up.parent_id
)
SELECT path FROM up WHERE parent_id IS NULL;
```

The largest files anywhere below the folder `photos`:

```sql
SELECT CAST(n.name AS TEXT), n.subtree_total
FROM nodes d JOIN nodes n ON n.lft BETWEEN d.lft AND d.rgt
WHERE d.parent_id = 0 AND d.name = CAST('photos' AS BLOB) AND n.kind = 1
ORDER BY n.subtree_total DESC
LIMIT 20;
```

Space by owner:

```sql
SELECT uid, sum(iif(kind = 0, alloc, subtree_total)) AS bytes
FROM nodes
GROUP BY uid
ORDER BY bytes DESC;
```

Folders that grew between two scans. Run it on the newer file, with the older one next to it:

```sql
ATTACH 'before.db' AS old;

SELECT CAST(n.name AS TEXT), n.subtree_total - o.subtree_total AS grew
FROM nodes n JOIN old.nodes o USING (path_hash)
WHERE n.kind = 0 AND grew > 0
ORDER BY grew DESC
LIMIT 20;
```
