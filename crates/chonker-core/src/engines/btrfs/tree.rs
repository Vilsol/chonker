//! From inodes and names in the order of the metadata tree to a `MemTree`.

use super::search::{u64le, Key, INODE_EXTREF, INODE_REF};
use super::{Entry, Inode};
use crate::memtree::MemTreeBuilder;
use crate::meta::{Kind, NodeId, ROOT_ID};

/// What one thread read.
#[derive(Default)]
pub struct Found {
    pub inodes: Vec<Inode>,
    names: Vec<Name>,
    text: Vec<u8>,
}

struct Name {
    /// Inode of the folder it is in.
    parent: u64,
    /// Position among the folder's entries, in the order the kernel lists them.
    position: u64,
    /// Index into `inodes`.
    inode: u32,
    text_start: u32,
    text_len: u16,
    is_dir: bool,
}

impl Found {
    /// Give the inode added last the names in `item`, if that is what it holds; returns how many.
    pub fn add_names(&mut self, key: Key, item: &[u8]) -> u64 {
        let Some(inode) = self.inodes.last().filter(|i| i.ino == key.objectid) else { return 0 };
        if !matches!(key.typ, INODE_REF | INODE_EXTREF) {
            return 0;
        }
        let is_dir = inode.kind == Kind::Dir;
        let before = self.names.len();
        let mut rest = item;
        while !rest.is_empty() {
            let mut parent = key.offset;
            if key.typ == INODE_EXTREF {
                parent = u64le(rest, 0);
                rest = &rest[8..];
            }
            let len = u16::from_le_bytes([rest[8], rest[9]]);
            let (name, after) = rest[10..].split_at(len as usize);
            // The top folder is in itself.
            if parent != key.objectid {
                self.names.push(Name {
                    parent,
                    position: u64le(rest, 0),
                    inode: self.inodes.len() as u32 - 1,
                    text_start: self.text.len() as u32,
                    text_len: len,
                    is_dir,
                });
                self.text.extend_from_slice(name);
            }
            rest = after;
        }
        (self.names.len() - before) as u64
    }
}

/// Add everything below the folder with inode `top`, the root of `b`, except `hidden`.
pub fn add_all(
    b: &mut MemTreeBuilder,
    found: &[Found],
    top: u64,
    dev: u64,
    hidden: &[Entry],
    threads: usize,
) {
    let mut dirs: Vec<u64> =
        found.iter().flat_map(|f| &f.inodes).filter(|i| i.kind == Kind::Dir).map(|i| i.ino).collect();
    dirs.sort_unstable();

    // Per name, its folder's place in `dirs`. Neighbors mostly share a folder.
    let parents: Vec<Vec<Option<u32>>> = std::thread::scope(|s| {
        let find = |f: &Found| {
            let mut last = (0, None);
            f.names
                .iter()
                .map(|n| {
                    if last.0 != n.parent {
                        last = (n.parent, dirs.binary_search(&n.parent).ok().map(|d| d as u32));
                    }
                    last.1
                })
                .collect()
        };
        let threads: Vec<_> = found.iter().map(|f| s.spawn(move || find(f))).collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });

    // Group the names by folder: those in `dirs[d]` go from `starts[d]` to `starts[d + 1]`.
    let mut starts = vec![0u32; dirs.len() + 1];
    for &d in parents.iter().flatten().flatten() {
        starts[d as usize + 1] += 1;
    }
    for d in 0..dirs.len() {
        starts[d + 1] += starts[d];
    }
    let mut next = starts.clone();
    let mut entries = vec![(0u64, 0u32, 0u32); starts[dirs.len()] as usize]; // position, thread, name
    for (t, (f, parents)) in found.iter().zip(&parents).enumerate() {
        for (n, (name, d)) in f.names.iter().zip(parents).enumerate() {
            let Some(d) = d else { continue };
            let at = &mut next[*d as usize];
            entries[*at as usize] = (name.position, t as u32, n as u32);
            *at += 1;
        }
    }

    // Inodes are far apart in memory by now, so filling them in is left to several threads.
    let mut nodes: Vec<((u32, u32), NodeId)> = Vec::with_capacity(entries.len());
    let mut todo: Vec<(NodeId, u64)> = vec![(ROOT_ID, top)];
    let mut done = vec![false; dirs.len()];
    let mut at = 0;
    while let Some(&(id, ino)) = todo.get(at) {
        at += 1;
        let Ok(d) = dirs.binary_search(&ino) else { continue };
        // Folders moved during the scan can seem to be inside each other, which would go on forever.
        if std::mem::replace(&mut done[d], true) {
            continue;
        }
        let list = &mut entries[starts[d] as usize..starts[d + 1] as usize];
        list.sort_unstable();
        let hidden: Vec<&[u8]> = hidden.iter().filter(|h| h.0 == ino).map(|h| &h.1[..]).collect();
        for &(_, t, n) in &*list {
            let f = &found[t as usize];
            let n = &f.names[n as usize];
            let name = &f.text[n.text_start as usize..][..n.text_len as usize];
            if hidden.contains(&name) {
                continue;
            }
            let child = b.add(id, name, Kind::Other, 0, dev, 1, 0, 0, 0, 0, 0);
            nodes.push(((t, n.inode), child));
            if n.is_dir {
                todo.push((child, f.inodes[n.inode as usize].ino));
            }
        }
    }
    b.update_nodes(&nodes, threads, |(t, i), _, node| {
        let i = &found[t as usize].inodes[i as usize];
        node.inode = i.ino;
        node.set_meta(i.kind, i.nlink as u64, i.size, i.alloc, i.mtime, i.uid, i.gid);
        node.set_ctime(i.ctime);
    });
}

#[cfg(test)]
mod tests {
    use super::super::{parse_inode, tests::inode_item};
    use super::*;
    use crate::store::path;

    fn add(f: &mut Found, ino: u64, mode: u32, typ: u32, offset: u64, item: &[u8]) -> u64 {
        f.inodes.push(parse_inode(ino, &inode_item(mode, 1, 0, 0), 4096));
        f.add_names(Key { objectid: ino, typ, offset }, item)
    }

    fn name(position: u64, name: &[u8]) -> Vec<u8> {
        [&position.to_le_bytes()[..], &(name.len() as u16).to_le_bytes(), name].concat()
    }

    fn paths(found: &[Found], hidden: &[Entry]) -> Vec<String> {
        let mut b = MemTreeBuilder::new(b"/r".to_vec(), 9);
        add_all(&mut b, found, 256, 9, hidden, 2);
        let t = b.finish();
        (0..t.len() as NodeId).map(|id| String::from_utf8(path(&t, id)).unwrap()).collect()
    }

    const DIR: u32 = libc::S_IFDIR;
    const FILE: u32 = libc::S_IFREG;

    #[test]
    fn reads_all_names_of_an_inode() {
        let mut f = Found::default();
        let refs = [name(5, b"one"), name(6, b"two")].concat();
        assert_eq!(add(&mut f, 300, FILE, INODE_REF, 256, &refs), 2);
        // Once there are too many names for one item, each says which folder it is in.
        let more: Vec<u8> = [(257u64, "three"), (258, "four")]
            .iter()
            .flat_map(|(parent, n)| [&parent.to_le_bytes()[..], &name(7, n.as_bytes())].concat())
            .collect();
        assert_eq!(f.add_names(Key { objectid: 300, typ: INODE_EXTREF, offset: 0xabc }, &more), 2);
        let got: Vec<(u64, u64, &[u8])> = f
            .names
            .iter()
            .map(|n| (n.parent, n.position, &f.text[n.text_start as usize..][..n.text_len as usize]))
            .collect();
        let want: [(u64, u64, &[u8]); 4] =
            [(256, 5, b"one"), (256, 6, b"two"), (257, 7, b"three"), (258, 7, b"four")];
        assert_eq!(got, want);

        assert_eq!(f.add_names(Key { objectid: 300, typ: 108, offset: 0 }, &refs), 0, "an extent");
        assert_eq!(f.add_names(Key { objectid: 301, typ: INODE_REF, offset: 256 }, &refs), 0, "no inode");
        assert_eq!(add(&mut f, 256, DIR, INODE_REF, 256, &name(0, b"..")), 0, "the top folder");
    }

    #[test]
    fn puts_everything_in_its_folder() {
        // Folders come after what is in them if that was moved there, and from another thread.
        let (mut a, mut b) = (Found::default(), Found::default());
        add(&mut a, 256, DIR, INODE_REF, 256, &name(0, b".."));
        add(&mut a, 257, FILE, INODE_REF, 300, &name(4, b"late"));
        add(&mut a, 258, FILE, INODE_REF, 300, &name(2, b"early"));
        add(&mut a, 259, FILE, INODE_REF, 999, &name(2, b"folder is gone"));
        add(&mut b, 300, DIR, INODE_REF, 256, &name(3, b"dir"));
        add(&mut b, 301, FILE, INODE_REF, 256, &name(2, b"top"));
        let found = [a, b];
        assert_eq!(paths(&found, &[]), ["/r", "/r/top", "/r/dir", "/r/dir/early", "/r/dir/late"]);
        assert_eq!(paths(&found, &[(256, b"dir".to_vec())]), ["/r", "/r/top"]);
        assert_eq!(paths(&found, &[(300, b"top".to_vec())]).len(), 5, "in another folder");
    }

    #[test]
    fn folders_inside_each_other_end() {
        let mut f = Found::default();
        add(&mut f, 256, DIR, INODE_REF, 256, &name(0, b".."));
        add(&mut f, 257, DIR, INODE_REF, 256, &name(2, b"a"));
        f.add_names(Key { objectid: 257, typ: INODE_REF, offset: 258 }, &name(2, b"a"));
        add(&mut f, 258, DIR, INODE_REF, 257, &name(2, b"b"));
        assert_eq!(paths(&[f], &[]), ["/r", "/r/a", "/r/a/b", "/r/a/b/a"]);
    }
}
