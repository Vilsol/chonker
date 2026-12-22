//! The printed report: tab-separated size and name, one entry per line.

use anyhow::{anyhow, Result};
use chonker_core::history::{diff, Past};
use chonker_core::memtree::MemTree;
use chonker_core::meta::{Kind, NodeId, ROOT_ID};
use chonker_core::store::{path, Store};
use std::cmp::Reverse;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

pub fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let (mut v, mut i) = (bytes as f64, 0);
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{v:.1} {}", UNITS[i])
}

fn show(bytes: u64, raw: bool) -> String {
    if raw {
        bytes.to_string()
    } else {
        human(bytes)
    }
}

/// Print what's below the root, `depth` levels deep (1 by default), largest first, then the total.
pub fn render(
    s: &impl Store,
    depth: Option<u32>,
    apparent: bool,
    raw: bool,
    out: &mut impl Write,
) -> io::Result<()> {
    let extra_links = if apparent { extra_links(s) } else { HashSet::new() };
    let mut p = Printer { s, apparent, extra_links, raw, out };
    p.below(ROOT_ID, depth.unwrap_or(1))?;
    p.row(&s.name(ROOT_ID), p.size(ROOT_ID))
}

struct Printer<'a, S, W> {
    s: &'a S,
    apparent: bool,
    /// Names of a file already counted under another name.
    extra_links: HashSet<NodeId>,
    raw: bool,
    out: &'a mut W,
}

// All names but one of each hardlinked file. The one that counts is the first when folders are walked
// last entry to first, as it is for `subtree_total`.
fn extra_links(s: &impl Store) -> HashSet<NodeId> {
    let mut seen = HashSet::new();
    let mut extra = HashSet::new();
    let mut stack = vec![ROOT_ID];
    while let Some(id) = stack.pop() {
        let m = s.meta(id);
        if m.kind == Kind::Dir {
            stack.extend(s.child_ids(id));
        } else if m.nlink > 1 && !seen.insert((m.dev, m.inode)) {
            extra.insert(id);
        }
    }
    extra
}

impl<S: Store, W: Write> Printer<'_, S, W> {
    // Names are written as they are, valid UTF-8 or not.
    fn row(&mut self, name: &[u8], size: u64) -> io::Result<()> {
        write!(self.out, "{}\t", show(size, self.raw))?;
        self.out.write_all(name)?;
        self.out.write_all(b"\n")
    }

    fn below(&mut self, id: NodeId, levels: u32) -> io::Result<()> {
        if levels == 0 {
            return Ok(());
        }
        let mut kids: Vec<(Reverse<u64>, Vec<u8>, NodeId)> =
            self.s.child_ids(id).into_iter().map(|c| (Reverse(self.size(c)), self.s.name(c), c)).collect();
        kids.sort();
        for (Reverse(size), name, kid) in kids {
            self.row(&name, size)?;
            self.below(kid, levels - 1)?;
        }
        Ok(())
    }

    // Like `du --apparent-size`, the apparent size leaves out the folders themselves.
    fn size(&self, id: NodeId) -> u64 {
        if !self.apparent {
            return self.s.subtree_total(id);
        }
        let mut total = 0;
        let mut stack = vec![id];
        while let Some(id) = stack.pop() {
            let m = self.s.meta(id);
            if m.kind != Kind::Dir && !self.extra_links.contains(&id) {
                total += m.size;
            }
            stack.extend(self.s.child_ids(id));
        }
        total
    }
}

/// What changed since `past`, largest change first, then the total: change, size now, path.
pub fn render_changes(t: &MemTree, past: &Past, raw: bool, out: &mut impl Write) -> Result<()> {
    let root = Path::new(OsStr::from_bytes(t.name(ROOT_ID)));
    let top = past.find(root).ok_or_else(|| {
        anyhow!("that scan was of {}, which doesn't cover {}", past.root.display(), root.display())
    })?;
    let mut d = diff(t, ROOT_ID, past, top);
    d.changes.sort_by_key(|c| Reverse(c.delta.unsigned_abs()));
    let signed = |d: i64| format!("{}{}", if d < 0 { "-" } else { "+" }, show(d.unsigned_abs(), raw));
    for c in &d.changes {
        let now = c.node.map_or("gone".into(), |id| show(t.subtree_total(id), raw));
        write!(out, "{}\t{now}\t", signed(c.delta))?;
        match c.node {
            Some(id) => {
                let path = path(t, id);
                // Below "/" the path starts with two slashes.
                out.write_all(if path.starts_with(b"//") { &path[1..] } else { &path })?
            }
            None => {
                out.write_all(past.root.join(past.path(c.past.unwrap_or(0), 0)).as_os_str().as_bytes())?
            }
        }
        match c.moved_from {
            Some(p) => writeln!(out, "  (moved from {})", past.root.join(past.path(p, 0)).display())?,
            None if c.rest => writeln!(out, "  (many small changes)")?,
            None => writeln!(out)?,
        }
    }
    writeln!(out, "{}\t{}\ttotal", signed(d.total), show(t.subtree_total(ROOT_ID), raw))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_binary_sizes() {
        assert_eq!(human(0), "0 B");
        assert_eq!(human(1023), "1023 B");
        assert_eq!(human(1024), "1.0 K");
        assert_eq!(human(1024 * 1024), "1.0 M");
        assert_eq!(human(1536), "1.5 K");
    }
}
