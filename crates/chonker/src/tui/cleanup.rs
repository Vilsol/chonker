//! Deleting what the user marked. Everything here errs towards refusing: the scan may be a day old,
//! and a wrong delete can't be taken back.

use chonker_core::dupes;
use chonker_core::filesystem::mounts;
use chonker_core::memtree::MemTree;
use chonker_core::meta::{Kind, NodeId, ROOT_ID};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum How {
    Trash,
    Forever,
}

#[derive(Default)]
pub struct Progress {
    pub done: AtomicUsize,
    pub stop: AtomicBool,
}

pub type Outcome = Vec<(NodeId, Result<(), String>)>;

pub fn path_of(t: &MemTree, id: NodeId) -> PathBuf {
    let mut names = vec![];
    let mut at = id;
    while at != ROOT_ID {
        names.push(OsStr::from_bytes(t.name(at)));
        at = t.parent(at);
    }
    let mut path = PathBuf::from(OsStr::from_bytes(t.name(ROOT_ID)));
    path.extend(names.iter().rev());
    path
}

/// Why nothing at or below `path` may be deleted, if so.
pub fn off_limits(path: &Path) -> Option<&'static str> {
    const SYSTEM: [&str; 15] = [
        "/proc", "/sys", "/dev", "/run", "/boot", "/efi", "/etc", "/usr", "/bin", "/sbin", "/lib", "/lib32",
        "/lib64", "/libx32", "/var/lib",
    ];
    if path.starts_with("/nix") {
        return Some("Nix manages this. Use nix-collect-garbage instead");
    }
    const NOT_SYSTEM: [&str; 2] = ["/dev/shm", "/run/media"]; // shared memory files; USB drives
    let ours = NOT_SYSTEM.iter().any(|s| path.starts_with(s) && path != Path::new(s));
    if !ours && SYSTEM.iter().any(|s| path.starts_with(s)) {
        return Some("That belongs to the system, so chonker won't delete it");
    }
    None
}

/// Why `path` itself must never be deleted from here, if so.
pub fn protected(path: &Path, home: Option<&Path>) -> Option<&'static str> {
    if let Some(why) = off_limits(path) {
        return Some(why);
    }
    if home.is_some_and(|h| h.starts_with(path)) || path.parent() == Some(Path::new("/home")) {
        return Some("That's a whole home folder, so chonker won't delete it");
    }
    if path.components().count() <= 2 {
        return Some("That's a top-level folder, so chonker won't delete it");
    }
    None
}

pub fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute())
}

fn home_trash() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home().map(|h| h.join(".local/share")))
        .map(|d| d.join("Trash"))
}

/// Files deleted as duplicates, each with the copies that are to stay.
pub type Copies = HashMap<NodeId, Vec<NodeId>>;

/// Delete `ids` one by one. Stops between items if asked to; those left are not in the result.
pub fn run(t: &MemTree, ids: &[NodeId], how: How, copies: &Copies, progress: &Progress) -> Outcome {
    let mut out = vec![];
    for &id in ids {
        if progress.stop.load(Relaxed) {
            break;
        }
        let result = if copy_remains(t, copies.get(&id)) {
            delete(t, id, how, home_trash().as_deref())
        } else {
            Err("the copy to keep is gone or has changed. Rescan first".into())
        };
        out.push((id, result));
        progress.done.fetch_add(1, Relaxed);
    }
    out
}

fn copy_remains(t: &MemTree, copies: Option<&Vec<NodeId>>) -> bool {
    copies.is_none_or(|c| {
        c.iter()
            .any(|&k| std::fs::symlink_metadata(path_of(t, k)).is_ok_and(|md| dupes::unchanged(t, k, &md)))
    })
}

fn delete(t: &MemTree, id: NodeId, how: How, home_trash: Option<&Path>) -> Result<(), String> {
    let path = path_of(t, id);
    if let Some(why) = protected(&path, home().as_deref()) {
        return Err(why.into());
    }
    let md = std::fs::symlink_metadata(&path).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => "already gone".to_string(),
        _ => reason(&e),
    })?;
    let (dev, ino) = t.inode(id);
    if md.ino() != ino || md.dev() as u32 as u64 != dev || md.is_dir() != (t.kind(id) == Kind::Dir) {
        return Err("something else is there now. Rescan first".into());
    }
    let mounts = mount_points().map_err(|e| format!("can't check for mounted drives: {}", reason(&e)))?;
    if let Some(m) = mounts.iter().find(|m| m.starts_with(&path)) {
        return Err(format!("another drive is mounted inside it, at {}", m.display()));
    }
    match how {
        How::Trash => trash(&path, &mounts, home_trash),
        How::Forever => {
            if md.is_file() && !dupes::unchanged(t, id, &md) {
                return Err("changed since the scan. Rescan first".into());
            }
            if !md.is_dir() {
                return std::fs::remove_file(&path).map_err(|e| reason(&e));
            }
            only_known_contents(t, id, &path)?;
            // Doesn't follow symlinks, also not ones swapped in while it runs.
            std::fs::remove_dir_all(&path)
                .map_err(|e| format!("{}. Some of it may be gone: rescan", reason(&e)))
        }
    }
}

fn reason(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::PermissionDenied => "permission denied".into(),
        _ => e.to_string(),
    }
}

// A folder may have gained files since the scan. Erase only what the user has been shown.
fn only_known_contents(t: &MemTree, id: NodeId, path: &Path) -> Result<(), String> {
    let mut stack = vec![(id, path.to_path_buf())];
    while let Some((id, path)) = stack.pop() {
        let known: HashMap<&[u8], NodeId> = t.children(id).iter().map(|&c| (t.name(c), c)).collect();
        let entries = std::fs::read_dir(&path).map_err(|e| format!("can't look inside: {}", reason(&e)))?;
        for e in entries {
            let e = e.map_err(|e| format!("can't look inside: {}", reason(&e)))?;
            let is_dir = e.file_type().map_err(|e| reason(&e))?.is_dir();
            match known.get(e.file_name().as_bytes()) {
                Some(&c) if is_dir == (t.kind(c) == Kind::Dir) => {
                    if is_dir {
                        stack.push((c, e.path()))
                    }
                }
                _ => {
                    return Err(format!(
                        "has new files since the scan, like {}. Rescan first",
                        e.file_name().to_string_lossy().escape_debug()
                    ))
                }
            }
        }
    }
    Ok(())
}

fn mount_points() -> io::Result<Vec<PathBuf>> {
    Ok(mounts()?.into_iter().map(|m| m.point).collect())
}

// ── Trash (https://specifications.freedesktop.org/trash-spec/) ─────────────────

// Move into the home trash, or the one on the same drive. Only ever a rename: copying to another
// drive could fill it up, and would lose hardlinks and ownership on the way.
fn trash(path: &Path, mounts: &[PathBuf], home_trash: Option<&Path>) -> Result<(), String> {
    let home_trash = home_trash.ok_or("no home folder to keep a trash in")?;
    if path.starts_with(home_trash) {
        return Err("already in the trash. Delete it forever instead".into());
    }
    if home_trash.starts_with(path) {
        return Err("the trash itself is inside it".into());
    }
    match move_into(path, home_trash, path) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {}
        r => return r.map_err(|e| reason(&e)),
    }
    let top = mounts
        .iter()
        .filter(|m| path.starts_with(m))
        .max_by_key(|m| m.components().count())
        .ok_or("can't tell which drive it's on")?;
    let uid = rustix::process::getuid().as_raw();
    let dir = top.join(format!(".Trash-{uid}"));
    if path.starts_with(&dir) {
        return Err("already in the trash. Delete it forever instead".into());
    }
    let no_trash =
        |e: io::Error| format!("this drive has no usable trash ({}). Delete it forever instead", reason(&e));
    make_dir(&dir).map_err(no_trash)?;
    // Someone else's folder, or a link leading elsewhere, is not our trash.
    let md = std::fs::symlink_metadata(&dir).map_err(no_trash)?;
    if !md.is_dir() || md.uid() != uid {
        return Err("this drive's trash belongs to someone else".into());
    }
    move_into(path, &dir, path.strip_prefix(top).unwrap()).map_err(no_trash)
}

fn make_dir(p: &Path) -> io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(p)
}

fn move_into(path: &Path, trash: &Path, recorded: &Path) -> io::Result<()> {
    let (files, info) = (trash.join("files"), trash.join("info"));
    make_dir(&files)?;
    make_dir(&info)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?.as_bytes();
    // Room for a counter and ".trashinfo" within the 255-byte limit on names.
    let name = &name[..name.len().min(230)];
    for n in 1.. {
        let mut unique = name.to_vec();
        if n > 1 {
            unique.extend(format!(".{n}").bytes());
        }
        let unique = OsString::from_vec(unique);
        let mut info_name = unique.clone();
        info_name.push(".trashinfo");
        let info_path = info.join(info_name);
        // Creating the info file is what reserves the name.
        let mut f = match std::fs::OpenOptions::new().write(true).create_new(true).open(&info_path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            r => r?,
        };
        let moved =
            write!(f, "[Trash Info]\nPath={}\nDeletionDate={}\n", percent_encode(recorded), local_time())
                .and_then(|_| {
                    rustix::fs::renameat_with(
                        rustix::fs::CWD,
                        path,
                        rustix::fs::CWD,
                        files.join(&unique),
                        rustix::fs::RenameFlags::NOREPLACE,
                    )
                    .map_err(io::Error::from)
                });
        let Err(e) = moved else { return Ok(()) };
        std::fs::remove_file(&info_path)?;
        if e.kind() != io::ErrorKind::AlreadyExists {
            return Err(e);
        }
    }
    unreachable!("names never run out")
}

fn percent_encode(p: &Path) -> String {
    p.as_os_str()
        .as_bytes()
        .iter()
        .map(|&b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn local_time() -> String {
    // SAFETY: `time` accepts null; `localtime_r` only writes to the `tm` it is given.
    let tm = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        tm
    };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

/// `ids` without those inside another of them.
pub fn outermost(t: &MemTree, ids: impl IntoIterator<Item = NodeId>) -> Vec<NodeId> {
    let all: HashSet<NodeId> = ids.into_iter().collect();
    let inside = |mut id: NodeId| {
        while id != ROOT_ID {
            id = t.parent(id);
            if all.contains(&id) {
                return true;
            }
        }
        false
    };
    let mut out: Vec<NodeId> = all.iter().copied().filter(|&id| !inside(id)).collect();
    out.sort_unstable();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chonker_core::engines::{scan_vfs, ScanOpts};
    use std::fs;

    fn scan(dir: &Path) -> MemTree {
        scan_vfs(&dir.canonicalize().unwrap(), &ScanOpts::default(), None, None).unwrap().tree
    }
    fn find(t: &MemTree, name: &str) -> NodeId {
        (0..t.len() as NodeId).find(|&id| t.name(id) == name.as_bytes()).unwrap()
    }

    #[test]
    fn protects_system_and_home_folders() {
        let home = Some(Path::new("/home/me"));
        for p in [
            "/",
            "/home",
            "/home/me",
            "/home/other",
            "/tmp",
            "/nix/store/abc",
            "/etc/passwd",
            "/usr/lib/x",
            "/var/lib/docker",
            "/var",
            "/boot/efi/x",
            "/data",
            "/dev/shm",
            "/run/media",
            "/dev/sda",
        ] {
            assert!(protected(Path::new(p), home).is_some(), "{p}");
        }
        for p in [
            "/home/me/Downloads",
            "/home/me/.cache",
            "/tmp/x",
            "/var/cache/x",
            "/var/log/a",
            "/data/films",
            "/home/me/etc",
            "/usrlocal/x",
            "/run/media/me/usb/x",
            "/dev/shm/x",
        ] {
            assert_eq!(protected(Path::new(p), home), None, "{p}");
        }
        assert!(
            protected(Path::new("/srv/homes/me"), Some(Path::new("/srv/homes/me/sub"))).is_some(),
            "above an unusual home"
        );
    }

    #[test]
    fn forever_deletes_only_what_was_scanned() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, outside) = (tmp.path().join("in"), tmp.path().join("outside"));
        fs::create_dir_all(dir.join("old/sub")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("precious"), "x").unwrap();
        fs::write(dir.join("old/sub/f"), "x").unwrap();
        fs::write(dir.join("single"), "x").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("old/link")).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("toplink")).unwrap();
        let t = scan(&dir);
        let gone = |name: &str| delete(&t, find(&t, name), How::Forever, None);

        fs::write(dir.join("old/sub/new"), "x").unwrap();
        assert!(gone("old").unwrap_err().contains("new files since the scan"));
        assert!(dir.join("old/sub/f").exists(), "nothing was touched");
        fs::remove_file(dir.join("old/sub/new")).unwrap();
        gone("old").unwrap();
        gone("toplink").unwrap();
        gone("single").unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        assert!(outside.join("precious").exists(), "links are removed, not followed");
        assert_eq!(gone("single").unwrap_err(), "already gone");
    }

    #[test]
    fn duplicates_go_only_while_a_copy_stays() {
        let tmp = tempfile::tempdir().unwrap();
        for n in ["a", "b", "c"] {
            fs::write(tmp.path().join(n), "same").unwrap();
        }
        let t = scan(tmp.path());
        let [a, b, c] = ["a", "b", "c"].map(|n| find(&t, n));
        let go = |id, keep: Vec<NodeId>| {
            run(&t, &[id], How::Forever, &Copies::from([(id, keep)]), &Progress::default()).remove(0).1
        };
        fs::write(tmp.path().join("b"), "different").unwrap();
        assert!(go(a, vec![b]).unwrap_err().contains("copy to keep"));
        assert!(go(b, vec![a]).unwrap_err().contains("changed since the scan"));
        go(a, vec![b, c]).unwrap();
        assert!(go(c, vec![a]).unwrap_err().contains("copy to keep"));
        assert!(!tmp.path().join("a").exists() && tmp.path().join("c").exists());
    }

    #[test]
    fn refuses_what_was_replaced_since() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("d")).unwrap();
        fs::write(tmp.path().join("f"), "old").unwrap();
        let t = scan(tmp.path());
        fs::write(tmp.path().join("f2"), "new").unwrap();
        fs::rename(tmp.path().join("f2"), tmp.path().join("f")).unwrap();
        fs::rename(tmp.path().join("d"), tmp.path().join("d_old")).unwrap();
        fs::create_dir(tmp.path().join("d")).unwrap();
        for how in [How::Forever, How::Trash] {
            for name in ["f", "d"] {
                assert!(
                    delete(&t, find(&t, name), how, Some(&tmp.path().join("T")))
                        .unwrap_err()
                        .contains("something else"),
                    "{name} {how:?}"
                );
            }
        }
        assert!(tmp.path().join("f").exists() && tmp.path().join("d").exists());
    }

    #[test]
    fn trash_keeps_everything_and_never_overwrites() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, bin) = (tmp.path().join("in"), tmp.path().join("Trash"));
        fs::create_dir_all(dir.join("a/x")).unwrap();
        fs::create_dir_all(dir.join("b/x")).unwrap();
        fs::write(dir.join("a/x/one"), "1").unwrap();
        fs::write(dir.join("b/x/two"), "2").unwrap();
        fs::write(dir.join("né w%\n"), "3").unwrap();
        fs::write(dir.join("L".repeat(255)), "4").unwrap();
        let t = scan(&dir);
        for id in 1..t.len() as NodeId {
            if t.name(id) == b"x" || t.kind(id) == Kind::File && t.parent(id) == ROOT_ID {
                delete(&t, id, How::Trash, Some(&bin)).unwrap();
            }
        }
        let read = |p: &str| fs::read_to_string(bin.join(p)).unwrap();
        let mut both = [
            fs::read_dir(bin.join("files/x")).unwrap().next().unwrap().unwrap().file_name(),
            fs::read_dir(bin.join("files/x.2")).unwrap().next().unwrap().unwrap().file_name(),
        ];
        both.sort();
        assert_eq!(both, ["one", "two"]);
        assert_eq!(read("files/né w%\n"), "3");
        let info = read("info/né w%\n.trashinfo");
        assert!(
            info.starts_with("[Trash Info]\nPath=/")
                && info.contains("/in/n%C3%A9%20w%25%0A\nDeletionDate=20"),
            "{info}"
        );
        assert_eq!(fs::read_dir(bin.join("info")).unwrap().count(), 4);
        let mode = fs::metadata(&bin).unwrap().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn trash_refuses_itself() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().canonicalize().unwrap().join("share/Trash");
        fs::create_dir_all(bin.join("files/thing")).unwrap();
        let t = scan(tmp.path());
        assert!(delete(&t, find(&t, "thing"), How::Trash, Some(&bin))
            .unwrap_err()
            .contains("already in the trash"));
        assert!(delete(&t, find(&t, "share"), How::Trash, Some(&bin)).unwrap_err().contains("trash itself"));
        assert!(bin.join("files/thing").exists());
    }

    #[test]
    fn outermost_drops_nested() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("a/b/c")).unwrap();
        fs::create_dir_all(tmp.path().join("z")).unwrap();
        let t = scan(tmp.path());
        let [a, c, z] = ["a", "c", "z"].map(|n| find(&t, n));
        let mut want = vec![a, z];
        want.sort();
        assert_eq!(outermost(&t, [c, z, a]), want);
    }
}
