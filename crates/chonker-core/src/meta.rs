//! What is known about one scanned entry.

/// Position in the tree it came from. Parents have lower ids than their children.
pub type NodeId = u32;
pub const ROOT_ID: NodeId = 0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Kind {
    Dir = 0,
    File = 1,
    Symlink = 2,
    Other = 3,
}

impl Kind {
    pub fn from_u8(v: u8) -> Option<Kind> {
        match v {
            0 => Some(Kind::Dir),
            1 => Some(Kind::File),
            2 => Some(Kind::Symlink),
            3 => Some(Kind::Other),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeMeta {
    pub name: Vec<u8>,
    pub kind: Kind,
    pub inode: u64,
    pub dev: u64,
    pub nlink: u64,
    /// Length in bytes.
    pub size: u64,
    /// Bytes taken on disk.
    pub alloc: u64,
    /// Seconds since 1970.
    pub mtime: i64,
    pub uid: u32,
    pub gid: u32,
    /// Bytes on disk of this and everything below, hardlinked data once.
    pub subtree_total: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn kind_round_trips_u8() {
        for k in [Kind::Dir, Kind::File, Kind::Symlink, Kind::Other] {
            assert_eq!(Kind::from_u8(k as u8), Some(k));
        }
        assert_eq!(Kind::from_u8(9), None);
    }
}
