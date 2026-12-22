//! What filesystem a path is on.

use std::ffi::OsString;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FsKind {
    Ext4,
    Xfs,
    Btrfs,
    Zfs,
    Other,
}

impl std::fmt::Display for FsKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            FsKind::Ext4 => "ext4",
            FsKind::Xfs => "xfs",
            FsKind::Btrfs => "btrfs",
            FsKind::Zfs => "zfs",
            FsKind::Other => "other",
        })
    }
}

pub struct FsInfo {
    pub kind: FsKind,
    /// The mounted device, or whatever the filesystem goes by, like a ZFS dataset.
    pub source: String,
}

pub fn detect_fs(p: &Path) -> crate::Result<FsInfo> {
    let st = rustix::fs::statfs(p)?;
    let kind = match st.f_type as i64 {
        0xEF53 => FsKind::Ext4,
        0x58465342 => FsKind::Xfs,
        0x9123683E => FsKind::Btrfs,
        0x2fc12fc1 => FsKind::Zfs,
        _ => FsKind::Other,
    };
    Ok(FsInfo { kind, source: mount_source(p).unwrap_or_default() })
}

pub struct Mount {
    pub point: PathBuf,
    pub source: String,
}

/// Everything mounted, in the order it was mounted.
pub fn mounts() -> io::Result<Vec<Mount>> {
    Ok(parse_mounts(&std::fs::read("/proc/self/mountinfo")?))
}

fn parse_mounts(info: &[u8]) -> Vec<Mount> {
    info.split(|&b| b == b'\n')
        .filter_map(|line| {
            // 36 35 98:0 /root /mount/point rw,noatime master:1 - ext4 /dev/sda1 rw
            let fields: Vec<&[u8]> = line.split(|&b| b == b' ').collect();
            let dash = fields.iter().position(|&f| f == b"-")?;
            Some(Mount {
                point: OsString::from_vec(unescape(fields.get(4)?)).into(),
                source: String::from_utf8_lossy(&unescape(fields.get(dash + 2)?)).into_owned(),
            })
        })
        .collect()
}

// Spaces, tabs, newlines and backslashes are written as \ooo.
fn unescape(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let octal =
            raw.get(i + 1..i + 4).filter(|o| raw[i] == b'\\' && o.iter().all(|b| (b'0'..=b'7').contains(b)));
        match octal {
            Some(o) => {
                out.push(o.iter().fold(0u32, |v, b| v * 8 + (b - b'0') as u32) as u8);
                i += 4;
            }
            None => {
                out.push(raw[i]);
                i += 1;
            }
        }
    }
    out
}

// The source of the innermost mount that holds `p`; of several on one spot, the last is on top.
fn mount_source(p: &Path) -> Option<String> {
    let real = std::fs::canonicalize(p).ok()?;
    let holding = mounts().ok()?.into_iter().filter(|m| real.starts_with(&m.point));
    holding.max_by_key(|m| m.point.components().count()).map(|m| m.source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_a_mount() {
        let fs = detect_fs(Path::new("/proc")).unwrap();
        assert_eq!(fs.kind, FsKind::Other);
        assert!(!fs.source.is_empty());
    }

    #[test]
    fn reads_mounts() {
        let info = b"36 35 98:0 / /mnt/my\\040disk rw master:1 - ext4 /dev/sda1 rw\n\
                     37 35 0:5 / /dev rw - devtmpfs x rw\n";
        let found: Vec<_> = parse_mounts(info).into_iter().map(|m| (m.point, m.source)).collect();
        assert_eq!(found, [("/mnt/my disk".into(), "/dev/sda1".to_string()), ("/dev".into(), "x".into())]);
        assert!(mounts().unwrap().iter().any(|m| m.point == Path::new("/")));
    }
}
