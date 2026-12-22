//! The Changed tab: comparing with an earlier scan.

use super::{App, Tab, LIMIT};
use crate::tui::cleanup;
use chonker_core::history::{self, Change, Past, Record};
use chonker_core::meta::{Kind, NodeId, ROOT_ID};
use std::os::unix::ffi::OsStrExt;
use std::sync::Arc;

/// An earlier scan to compare with.
pub(super) enum Base {
    Stored(Record),
    /// From --compare.
    Given(Arc<Past>),
}
impl Base {
    fn time(&self) -> i64 {
        match self {
            Base::Stored(r) => r.time,
            Base::Given(p) => p.time,
        }
    }
}

impl App {
    /// Find what to compare with: `given`, if any, or by default the last scan from the day before.
    pub fn load_history(&mut self, given: Option<Arc<Past>>) {
        let root = cleanup::path_of(&self.tree, ROOT_ID);
        let stored = history::dir().map_or(vec![], |d| history::covering(&d, &root));
        self.set_bases(
            stored.into_iter().map(Base::Stored).chain(given.clone().map(Base::Given)).collect(),
            given.is_some(),
        );
    }

    pub(super) fn set_bases(&mut self, mut bases: Vec<Base>, given: bool) {
        bases.retain(|b| matches!(b, Base::Given(_)) || b.time() < self.scanned_at - 60);
        bases.sort_by_key(|b| b.time());
        self.base = if given {
            bases.iter().position(|b| matches!(b, Base::Given(_)))
        } else {
            bases.iter().rposition(|b| self.scanned_at - b.time() >= 20 * 3600)
        }
        .unwrap_or(0);
        self.bases = bases;
        self.past = None;
        self.found[Tab::Changed as usize] = None;
    }

    /// Time of the compared scan, and whether there are older and newer ones.
    pub fn base(&self) -> Option<(i64, bool, bool)> {
        self.bases.get(self.base).map(|b| (b.time(), self.base > 0, self.base + 1 < self.bases.len()))
    }

    pub(super) fn step_base(&mut self, newer: bool) {
        let to = if newer { self.base + 1 } else { self.base.wrapping_sub(1) };
        if self.tab != Tab::Changed || to >= self.bases.len() {
            return;
        }
        self.base = to;
        self.past = None;
        self.resort(None);
    }

    // The rows of the Changed tab, which index `changed`, and the change in all.
    pub(super) fn compare(&mut self) -> (Vec<u32>, i64) {
        self.changed.clear();
        self.was.clear();
        if self.past.is_none() {
            self.past = match self.bases.get(self.base) {
                Some(Base::Stored(r)) => history::load(r).map(Arc::new),
                Some(Base::Given(p)) => Some(Arc::clone(p)),
                None => None,
            };
        }
        let Some(past) = &self.past else { return (vec![], 0) };
        // A folder that wasn't there, or was too small to be recorded, is all new.
        let Some(top) = past.find(&cleanup::path_of(&self.tree, self.dir)) else {
            let size = self.tree.subtree_total(self.dir) as i64;
            self.changed.push(Change {
                node: Some(self.dir),
                past: None,
                delta: size,
                rest: false,
                moved_from: None,
            });
            return (vec![0], size);
        };
        let d = history::diff(&self.tree, self.dir, past, top);
        (self.changed, self.was) = (d.changes, d.was);
        self.changed.sort_by_key(|c| std::cmp::Reverse(c.delta.unsigned_abs()));
        self.changed.truncate(LIMIT);
        ((0..self.changed.len() as u32).collect(), d.total)
    }

    pub fn change(&self, row: u32) -> &Change {
        &self.changed[row as usize]
    }

    pub fn selected_change(&self) -> Option<&Change> {
        if self.tab == Tab::Changed {
            self.changed.get(self.selected_row()? as usize)
        } else {
            None
        }
    }

    pub fn past(&self) -> Option<&Past> {
        self.past.as_deref()
    }

    /// Size at the compared scan, for entries that were there.
    pub fn size_then(&self, id: NodeId) -> Option<u64> {
        self.was.get(&id).copied()
    }

    /// Folder a vanished entry was in, relative to the open one.
    pub fn past_place(&self, i: u32) -> String {
        let Some(past) = &self.past else { return String::new() };
        let top = past.find(&cleanup::path_of(&self.tree, self.dir)).unwrap_or(0);
        past.path(i, top).parent().map_or(String::new(), |p| p.display().to_string())
    }

    // Where a vanished entry was, or the closest folder above that still exists.
    pub(super) fn visit_grave(&mut self, i: u32) {
        let Some(past) = self.past.clone() else { return };
        let root = cleanup::path_of(&self.tree, ROOT_ID);
        let Ok(rel) = past.root.join(past.path(i, 0)).strip_prefix(&root).map(|p| p.to_path_buf()) else {
            return;
        };
        let mut dir = ROOT_ID;
        for part in rel.parent().into_iter().flat_map(|p| p.components()) {
            let next = self.tree.children(dir).iter().copied().find(|&c| {
                self.tree.kind(c) == Kind::Dir && self.tree.name(c) == part.as_os_str().as_bytes()
            });
            let Some(next) = next else { break };
            dir = next;
        }
        self.show(Tab::Folders);
        self.go(dir, Some(dir));
    }
}
