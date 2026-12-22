//! The Copies tab: files with identical contents.

use super::{App, Tab};
use crate::tui::cleanup;
use chonker_core::dupes::{self, Group};
use chonker_core::memtree::MemTree;
use chonker_core::meta::NodeId;

impl App {
    pub fn selected_group(&self) -> Option<usize> {
        if self.tab == Tab::Copies && self.group.is_none() {
            self.selected_row().map(|r| r as usize)
        } else {
            None
        }
    }

    pub fn group(&self, i: usize) -> &Group {
        &self.groups[i]
    }

    pub fn in_group(&self) -> bool {
        self.group.is_some()
    }

    /// Whether contents have been compared for the open folder.
    pub fn searched(&self) -> bool {
        self.searched.is_some_and(|d| self.within(self.dir, d))
    }

    /// Files worth comparing below the open folder.
    pub fn candidates(&self) -> Vec<Vec<NodeId>> {
        dupes::candidates(&self.tree, self.dir, |id| {
            // System folders sit near the top; deeper ones needn't have their path spelled out.
            self.tree.name(id) == b".git"
                || self.tree.depth(id) <= 3
                    && cleanup::off_limits(&cleanup::path_of(&self.tree, id)).is_some()
        })
    }

    pub fn set_groups(&mut self, groups: Vec<Group>) {
        self.searched = Some(self.dir);
        self.groups = groups;
        self.tidy_groups();
        self.found[Tab::Copies as usize] = None;
        self.group = None;
        self.go(self.dir, None);
    }

    // The rows of the open group, or the groups with a file in the open folder and what they waste.
    pub(super) fn duplicates(&self) -> (Vec<u32>, i64) {
        if !self.searched() {
            return (vec![], 0);
        }
        if let Some(g) = self.group {
            return (self.groups[g].files.clone(), 0);
        }
        let here = |g: &Group| g.files.iter().any(|&f| self.within(f, self.dir));
        let rows: Vec<u32> =
            (0..self.groups.len() as u32).filter(|&g| here(&self.groups[g as usize])).collect();
        let total: u64 = rows.iter().map(|&g| wasted(&self.tree, &self.groups[g as usize])).sum();
        (rows, total as i64)
    }

    // Drop what's gone, put the copy to keep first, and the most wasteful group on top.
    pub(super) fn tidy_groups(&mut self) {
        let t = &*self.tree;
        for g in &mut self.groups {
            g.files.retain(|&f| !t.is_removed(f));
            // The oldest is most likely the original.
            g.files.sort_by_key(|&f| (t.mtime(f), t.depth(f), f));
        }
        self.groups.retain(|g| g.files.len() > 1);
        self.groups.sort_by_key(|g| (std::cmp::Reverse(wasted(t, g)), g.files[0]));
    }

    // Mark every copy but the first, or unmark them if they all are.
    pub(super) fn toggle_group(&mut self, i: usize) {
        if let Some(why) = self.locked {
            self.notice = Some(why.into());
            return;
        }
        let extra = self.groups[i].files[1..].to_vec();
        if extra.iter().all(|&f| self.marks.contains(&f)) {
            let rest = self.marks.iter().copied().filter(|m| !extra.contains(m)).collect();
            return self.set_marks(rest);
        }
        let home = cleanup::home();
        let ok = |f: NodeId| cleanup::protected(&cleanup::path_of(&self.tree, f), home.as_deref()).is_none();
        let kept = self.groups[i].files[0];
        let mut all: Vec<NodeId> = self.marks.iter().copied().filter(|&m| m != kept).collect();
        all.extend(extra.into_iter().filter(|&f| ok(f)));
        self.set_marks(all);
        self.step_down(1);
    }

    /// Marked duplicates with the copies that stay, and how many files would lose every copy.
    pub fn copies(&self) -> (cleanup::Copies, usize) {
        let mut stay = cleanup::Copies::new();
        let mut lost = 0;
        for g in &self.groups {
            let (go, keep): (Vec<NodeId>, Vec<NodeId>) =
                g.files.iter().partition(|&&f| self.marked(f).is_some());
            if keep.is_empty() {
                lost += 1;
                continue;
            }
            for f in go {
                stay.insert(f, keep.clone());
            }
        }
        (stay, lost)
    }
}

/// What deleting all but one copy frees.
pub fn wasted(t: &MemTree, g: &Group) -> u64 {
    g.files[1..].iter().map(|&f| t.own_alloc(f)).sum()
}
