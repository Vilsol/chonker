//! What the list holds: the rows of the current tab, sorted and filtered.

use super::copies::wasted;
use super::{App, Sort, Tab, Unit};
use crate::tui::text::type_name;
use chonker_core::history::Change;
use chonker_core::insight::{self, Ext};
use chonker_core::meta::NodeId;
use chonker_core::unix_now;
use std::cmp::Reverse;

/// Longest list the whole-subtree tabs show.
pub const LIMIT: usize = 1000;
const YEAR: i64 = 365 * 86_400;

/// What a list depends on: folder, unit, file type, compared scan and duplicate group.
type Question = (NodeId, Unit, Option<Ext>, usize, Option<usize>);
/// The rows of a tab, kept until the question changes.
pub(super) struct Found {
    question: Question,
    rows: Vec<u32>,
    pub total: i64,
}

impl App {
    // The current tab's rows, unsorted. Only looked for again when the question is a new one.
    fn source(&mut self) -> Vec<u32> {
        if self.tab == Tab::Folders {
            return self.tree.children(self.dir).to_vec();
        }
        let question = (self.dir, self.unit, self.only, self.base, self.group);
        if let Some(f) = self.found[self.tab as usize].as_ref().filter(|f| f.question == question) {
            return f.rows.clone();
        }
        let (rows, total) = match self.tab {
            Tab::Changed => self.compare(),
            Tab::Copies => self.duplicates(),
            Tab::Old => self.untouched(),
            Tab::Types => {
                self.types = insight::types(&self.tree, self.dir, self.unit == Unit::Apparent);
                ((0..self.types.len() as u32).collect(), self.types.len() as i64)
            }
            Tab::Files | Tab::Folders => {
                let apparent = self.unit == Unit::Apparent;
                let ids = insight::biggest_files(&self.tree, self.dir, apparent, self.only, LIMIT);
                let n = ids.len() as i64;
                (ids, n)
            }
        };
        self.found[self.tab as usize] = Some(Found { question, rows: rows.clone(), total });
        rows
    }

    fn untouched(&mut self) -> (Vec<u32>, i64) {
        if self.last_changes.is_empty() {
            self.last_changes = insight::last_changes(&self.tree);
        }
        let cutoff = (unix_now() - YEAR).max(0) as u32;
        let mut ids = insight::untouched(&self.tree, &self.last_changes, self.dir, cutoff);
        let total = ids.iter().map(|&id| self.size(id)).sum::<u64>() as i64;
        if ids.len() > LIMIT {
            ids.select_nth_unstable_by_key(LIMIT, |&id| Reverse(self.size(id)));
            ids.truncate(LIMIT);
        }
        (ids, total)
    }

    // What to sort a row by, largest first; ties go by name.
    fn sort_key(&self, row: u32) -> u64 {
        match self.tab {
            _ if self.sort == Sort::Name => 0,
            Tab::Types if self.sort == Sort::Items => self.types[row as usize].files,
            Tab::Changed => {
                let c = &self.changed[row as usize];
                match self.sort {
                    Sort::Items => c.node.map_or(0, |id| self.tree.subtree_total(id)),
                    Sort::Modified => c.past.zip(self.past.as_ref()).map_or(0, |(p, past)| past.size(p)),
                    _ => c.delta.unsigned_abs(),
                }
            }
            Tab::Copies if self.group.is_none() && self.sort == Sort::Items => {
                self.groups[row as usize].files.len() as u64
            }
            _ if self.indexed() => self.row_size(row),
            _ => match self.sort {
                Sort::Items => self.tree.subtree_count(row),
                Sort::Modified if self.tab == Tab::Old => self.last_changes[row as usize] as u64,
                Sort::Modified => self.tree.mtime(row).max(0) as u64,
                _ => self.size(row),
            },
        }
    }

    pub(super) fn resort(&mut self, select: Option<u32>) {
        let mut keyed: Vec<(u64, u32)> =
            self.source().into_iter().map(|row| (self.sort_key(row), row)).collect();
        keyed.sort_unstable_by(|a, b| {
            b.0.cmp(&a.0).then_with(|| self.row_name(a.1).cmp(self.row_name(b.1))).then(a.1.cmp(&b.1))
        });
        self.all = keyed.into_iter().map(|k| k.1).collect();
        if self.reversed {
            self.all.reverse();
        }
        self.refilter(select);
    }

    pub(super) fn refilter(&mut self, select: Option<u32>) {
        if self.filter.is_empty() {
            self.rows = self.all.clone();
        } else {
            let want = self.filter.to_lowercase();
            let text = |row: u32| match self.tab {
                Tab::Types => type_name(&self.types[row as usize].ext),
                Tab::Folders => String::from_utf8_lossy(self.tree.name(row)).into_owned(),
                Tab::Copies if self.group.is_none() => self.groups[row as usize]
                    .files
                    .iter()
                    .map(|&f| format!("{}/{}\n", self.place(f), String::from_utf8_lossy(self.tree.name(f))))
                    .collect(),
                Tab::Changed => {
                    let c = &self.changed[row as usize];
                    let place =
                        c.node.map_or_else(|| self.past_place(c.past.unwrap_or(0)), |id| self.place(id));
                    format!("{place}/{}", String::from_utf8_lossy(self.row_name(row)))
                }
                _ => format!("{}/{}", self.place(row), String::from_utf8_lossy(self.tree.name(row))),
            };
            self.rows =
                self.all.iter().copied().filter(|&row| text(row).to_lowercase().contains(&want)).collect();
        }
        self.whole = self.tab == Tab::Folders && select == Some(self.dir);
        self.sel = select.and_then(|s| self.rows.iter().position(|&r| r == s)).unwrap_or(0);
        self.reveal();
    }

    /// Rebuild the current list.
    pub fn refresh(&mut self) {
        self.resort(self.selected_row());
    }

    pub(super) fn sort_by(&mut self, sort: Sort) {
        self.reversed = self.sort == sort && !self.reversed;
        self.sort = sort;
        self.resort(self.selected_row());
    }

    pub(super) fn row_name(&self, row: u32) -> &[u8] {
        match self.tab {
            Tab::Types => &self.types[row as usize].ext,
            Tab::Changed => match self.changed[row as usize] {
                Change { node: Some(id), .. } => self.tree.name(id),
                Change { past: Some(p), .. } => self.past.as_ref().map_or(&[], |past| past.name(p)),
                _ => &[],
            },
            Tab::Copies if self.group.is_none() => self.tree.name(self.groups[row as usize].files[0]),
            _ => self.tree.name(row),
        }
    }

    /// Size of a list row, whatever the tab.
    pub fn row_size(&self, row: u32) -> u64 {
        match self.tab {
            Tab::Types => self.types[row as usize].bytes,
            Tab::Changed => self.changed[row as usize].delta.unsigned_abs(),
            Tab::Copies if self.group.is_none() => wasted(&self.tree, &self.groups[row as usize]),
            Tab::Copies => self.tree.own_alloc(row),
            _ => self.size(row),
        }
    }

    /// Everything the current tab found: how many rows before `LIMIT`-ing, or how many bytes on Old
    /// and Changed.
    pub fn found_total(&self) -> i64 {
        self.found[self.tab as usize].as_ref().map_or(0, |f| f.total)
    }

    /// Rows are indices, not nodes.
    pub(super) fn indexed(&self) -> bool {
        matches!(self.tab, Tab::Types | Tab::Changed) || self.tab == Tab::Copies && self.group.is_none()
    }
}
