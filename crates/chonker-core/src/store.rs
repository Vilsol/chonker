use crate::meta::{NodeId, NodeMeta, ROOT_ID};

/// A scanned tree, in memory or on disk. The root's name is its full path.
pub trait Store {
    fn parent_id(&self, id: NodeId) -> NodeId;
    fn child_ids(&self, id: NodeId) -> Vec<NodeId>;
    fn meta(&self, id: NodeId) -> NodeMeta;
    fn name(&self, id: NodeId) -> Vec<u8>;
    fn subtree_total(&self, id: NodeId) -> u64;
}

/// Full path of an entry.
pub fn path<S: Store + ?Sized>(s: &S, id: NodeId) -> Vec<u8> {
    let mut chain = vec![id];
    let mut at = id;
    // A damaged file could hold a parent loop.
    while at != ROOT_ID && chain.len() <= 1 << 20 {
        let parent = s.parent_id(at);
        if parent == at {
            break;
        }
        chain.push(parent);
        at = parent;
    }
    let names: Vec<Vec<u8>> = chain.iter().rev().map(|&id| s.name(id)).collect();
    names.join(&b'/')
}

#[cfg(test)]
mod tests {
    use crate::memtree::*;
    use crate::meta::{Kind, ROOT_ID};
    use crate::store::{path, Store};

    #[test]
    fn path_walks_to_root() {
        let mut b = MemTreeBuilder::new(b"/root".to_vec(), 0);
        let d = b.add(ROOT_ID, b"d", Kind::Dir, 2, 0, 1, 0, 0, 0, 0, 0);
        let f = b.add(d, b"f.txt", Kind::File, 3, 0, 1, 0, 0, 0, 0, 0);
        let t = b.finish();
        assert_eq!(path(&t, f), b"/root/d/f.txt".to_vec());
        assert_eq!(path(&t, ROOT_ID), b"/root".to_vec());
        assert_eq!(t.meta(f).name, b"f.txt".to_vec());
    }
}
