//! What the browser shows and how it reacts, without drawing any of it.

mod changes;
mod copies;
mod input;
mod list;
mod marks;
#[cfg(test)]
mod tests;

pub use copies::wasted;
pub use list::LIMIT;
pub use marks::{Review, CONFIRM};

use super::cleanup::How;
use super::text::items;
use changes::Base;
use chonker_core::dupes::Group;
use chonker_core::history::{Change, Past};
use chonker_core::insight::{Ext, Freed, TypeStat};
use chonker_core::memtree::MemTree;
use chonker_core::meta::{Kind, NodeId, ROOT_ID};
use list::Found;
use ratatui::layout::{Position, Rect};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sort {
    Size,
    Name,
    Items,
    Modified,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Unit {
    Alloc,
    Apparent,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Quit,
    Rescan,
    Clean(How),
    Compare,
}

/// What the list shows. All but `Folders` cover everything below the open folder.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Folders,
    Files,
    Types,
    Old,
    Changed,
    Copies,
}
pub const TABS: [Tab; 6] = [Tab::Folders, Tab::Files, Tab::Types, Tab::Old, Tab::Changed, Tab::Copies];

/// Something on screen that reacts to the mouse. Recorded by the last draw.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Whole,
    Row(usize),
    Crumb(NodeId),
    Column(Sort),
    Tile(NodeId),
    Type(usize),
    Tab(Tab),
    Older,
    Newer,
    Review,
    Button(Button),
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Button {
    Trash,
    Forever,
    Back,
}

pub fn size_of(t: &MemTree, id: NodeId, unit: Unit) -> u64 {
    match unit {
        Unit::Alloc => t.subtree_total(id),
        Unit::Apparent => t.apparent_total(id),
    }
}

pub struct App {
    /// Changes whenever `tree` does.
    pub version: u64,
    /// Marked for deletion; never one inside another.
    marks: Vec<NodeId>,
    freed: Freed,
    pub review: Option<Review>,
    /// Shown until the next key or click.
    pub notice: Option<String>,
    /// Why nothing can be deleted here, if so.
    pub locked: Option<&'static str>,
    pub tree: Arc<MemTree>,
    dir: NodeId,
    pub tab: Tab,
    /// Everything in the list, sorted; `rows` is the part matching the filter. Node ids, except on
    /// the Types and Changed tabs, and on Copies until a group is opened, where they index `types`,
    /// `changed` and `groups`.
    all: Vec<u32>,
    rows: Vec<u32>,
    /// Files tab: only this type.
    pub only: Option<Ext>,
    types: Vec<TypeStat>,
    /// What each tab last found, and for which question.
    found: [Option<Found>; TABS.len()],
    /// Per node, when anything in it last changed. Computed on first use.
    last_changes: Vec<u32>,
    /// Earlier scans to compare with, oldest first, and which one is.
    bases: Vec<Base>,
    base: usize,
    past: Option<Arc<Past>>,
    changed: Vec<Change>,
    was: HashMap<NodeId, u64>,
    /// Files with identical contents, most wasteful first, and the folder they were looked for in.
    groups: Vec<Group>,
    searched: Option<NodeId>,
    /// Copies tab: the group whose files are listed.
    group: Option<usize>,
    /// When `tree` was scanned.
    pub scanned_at: i64,
    /// Selection to return to on the Folders tab.
    folder_sel: Option<NodeId>,
    sel: usize,
    /// The open folder itself is selected (its own pinned row) rather than one of `rows`.
    whole: bool,
    scroll: usize,
    pub sort: Sort,
    pub reversed: bool,
    pub unit: Unit,
    pub filter: String,
    pub typing: bool,
    pub help: bool,
    pub action: Option<Action>,
    pub hits: Vec<(Rect, Hit)>,
    pub mouse: Option<Position>,
    page: usize,
}

impl App {
    pub fn new(tree: Arc<MemTree>, unit: Unit) -> Self {
        let mut app = App {
            version: 0,
            marks: vec![],
            freed: Freed::default(),
            review: None,
            notice: None,
            locked: None,
            tree,
            dir: ROOT_ID,
            tab: Tab::Folders,
            only: None,
            types: vec![],
            found: [const { None }; TABS.len()],
            last_changes: vec![],
            bases: vec![],
            base: 0,
            past: None,
            changed: vec![],
            was: HashMap::new(),
            scanned_at: 0,
            groups: vec![],
            searched: None,
            group: None,
            folder_sel: None,
            all: vec![],
            rows: vec![],
            sel: 0,
            whole: true,
            scroll: 0,
            sort: Sort::Size,
            reversed: false,
            unit,
            filter: String::new(),
            typing: false,
            help: false,
            action: None,
            hits: vec![],
            mouse: None,
            page: 1,
        };
        app.go(ROOT_ID, Some(ROOT_ID));
        app
    }

    pub fn dir(&self) -> NodeId {
        self.dir
    }

    pub fn rows(&self) -> &[u32] {
        &self.rows
    }

    pub fn total_rows(&self) -> usize {
        self.all.len()
    }

    pub fn sel(&self) -> Option<usize> {
        (!self.whole).then_some(self.sel)
    }

    pub fn scroll(&self) -> usize {
        self.scroll
    }

    pub fn selected(&self) -> Option<NodeId> {
        match self.tab {
            Tab::Types => None,
            Tab::Copies if self.group.is_none() => None,
            Tab::Changed => self.changed.get(self.selected_row()? as usize)?.node,
            _ => self.selected_row(),
        }
    }

    pub fn selected_type(&self) -> Option<usize> {
        if self.tab == Tab::Types {
            self.selected_row().map(|i| i as usize)
        } else {
            None
        }
    }

    fn selected_row(&self) -> Option<u32> {
        if self.whole {
            Some(self.dir)
        } else {
            self.rows.get(self.sel).copied()
        }
    }

    pub fn types(&self) -> &[TypeStat] {
        &self.types
    }

    /// When anything in `id` last changed (0 until the Old tab has been opened).
    pub fn last_change(&self, id: NodeId) -> i64 {
        self.last_changes.get(id as usize).copied().unwrap_or(0) as i64
    }

    /// Path of `id`'s folder relative to the open one.
    pub fn place(&self, id: NodeId) -> String {
        let mut names = vec![];
        let mut at = self.tree.parent(id);
        while at != self.dir && at != ROOT_ID {
            names.push(String::from_utf8_lossy(self.tree.name(at)));
            at = self.tree.parent(at);
        }
        names.reverse();
        names.join("/")
    }

    pub fn size(&self, id: NodeId) -> u64 {
        size_of(&self.tree, id, self.unit)
    }

    pub fn items(&self, id: NodeId) -> u64 {
        self.tree.subtree_count(id) - 1
    }

    pub fn hovered(&self) -> Option<Hit> {
        let at = self.mouse?;
        self.hits.iter().rev().find(|(r, _)| r.contains(at)).map(|h| h.1)
    }

    /// From the scan root down to the open folder.
    pub fn trail(&self) -> Vec<NodeId> {
        let mut out = vec![self.dir];
        while *out.last().unwrap() != ROOT_ID {
            out.push(self.tree.parent(*out.last().unwrap()));
        }
        out.reverse();
        out
    }

    fn within(&self, id: NodeId, outer: NodeId) -> bool {
        let (l, r) = self.tree.interval(outer);
        (l..=r).contains(&self.tree.interval(id).0)
    }

    /// Open folder `dir` with `select` (or the first row) selected; `dir` itself selects the whole folder.
    pub fn go(&mut self, dir: NodeId, select: Option<NodeId>) {
        self.dir = dir;
        self.filter.clear();
        self.typing = false;
        self.scroll = 0;
        self.resort(select);
    }

    /// Say so if a scan had to leave things out.
    pub fn warn_skipped(&mut self, paths: usize) {
        if paths > 0 {
            let n = items(paths as u64);
            self.notice = Some(format!("{n} couldn't be read, so the sizes here may be too low"));
        }
    }

    /// Switch tabs, staying in the same folder.
    pub fn show(&mut self, tab: Tab) {
        if self.tab == Tab::Folders {
            self.folder_sel = self.selected();
        }
        self.tab = tab;
        self.only = None;
        self.group = None;
        (self.sort, self.reversed) = (Sort::Size, false);
        let back = self
            .folder_sel
            .filter(|&id| !self.tree.is_removed(id))
            .filter(|&id| id == self.dir || self.tree.parent(id) == self.dir);
        // The other tabs' rows aren't this folder's entries, and may not even be nodes.
        self.go(self.dir, if tab == Tab::Folders { back.or(Some(self.dir)) } else { None });
    }

    // Show `id` where it lives, on the Folders tab.
    fn jump(&mut self, id: NodeId) {
        if self.tab != Tab::Folders {
            self.show(Tab::Folders);
        }
        self.go(self.tree.parent(id), Some(id));
    }

    /// The list is `height` rows tall; called on every draw.
    pub fn set_page(&mut self, height: usize) {
        if self.page != height.max(1) {
            self.page = height.max(1);
            self.reveal();
        }
    }

    fn reveal(&mut self) {
        self.scroll = self
            .scroll
            .clamp((self.sel + 1).saturating_sub(self.page), self.sel)
            .min(self.rows.len().saturating_sub(self.page));
    }

    fn select(&mut self, i: usize) {
        self.whole = false;
        self.sel = i.min(self.rows.len().saturating_sub(1));
        self.reveal();
    }

    fn step_up(&mut self, n: usize) {
        if self.sel == 0 {
            self.whole = self.tab == Tab::Folders
        } else if !self.whole {
            self.select(self.sel.saturating_sub(n))
        }
    }

    fn step_down(&mut self, n: usize) {
        self.select(if self.whole { n - 1 } else { self.sel + n });
    }

    fn top(&mut self) {
        self.select(0);
        self.whole = self.tab == Tab::Folders;
    }

    fn open(&mut self) {
        if self.whole {
            return self.select(0);
        }
        if let Some(i) = self.selected_type() {
            let ext = self.types[i].ext;
            self.show(Tab::Files);
            self.only = Some(ext);
            return self.go(self.dir, None);
        }
        if self.tab == Tab::Copies && !self.searched() {
            self.action = Some(Action::Compare);
            return;
        }
        if let Some(g) = self.selected_group() {
            self.group = Some(g);
            return self.go(self.dir, None);
        }
        if let Some(&Change { node: None, past: Some(p), .. }) = self.selected_change() {
            return self.visit_grave(p);
        }
        if self.tab != Tab::Folders {
            return self.selected().into_iter().for_each(|id| self.jump(id));
        }
        if let Some(id) = self.selected().filter(|&id| self.tree.kind(id) == Kind::Dir) {
            self.go(id, None);
        }
    }

    fn up(&mut self) {
        if let Some(g) = self.group.take() {
            self.go(self.dir, None);
            return self.select(self.rows.iter().position(|&r| r == g as u32).unwrap_or(0));
        }
        if let Some(ext) = self.only {
            self.show(Tab::Types);
            let row = self
                .types
                .iter()
                .position(|t| t.ext == ext)
                .and_then(|i| self.rows.iter().position(|&r| r == i as u32));
            return self.select(row.unwrap_or(0));
        }
        if self.dir != ROOT_ID {
            self.go(self.tree.parent(self.dir), Some(self.dir));
        }
    }

    /// Swap in a scan made at `scanned_at`, reopening the same folder and selection where they still exist.
    pub fn replace_tree(&mut self, tree: Arc<MemTree>, scanned_at: i64) {
        let folders: Vec<Vec<u8>> = self.trail()[1..].iter().map(|&id| self.tree.name(id).to_vec()).collect();
        let mut row = self.selected().filter(|_| !self.whole).map(|id| self.tree.name(id).to_vec());
        let marks: Vec<Vec<Vec<u8>>> = self
            .marks
            .iter()
            .map(|&m| {
                let mut names = vec![];
                let mut at = m;
                while at != ROOT_ID {
                    names.push(self.tree.name(at).to_vec());
                    at = self.tree.parent(at);
                }
                names.reverse();
                names
            })
            .collect();
        self.tree = tree;
        self.version += 1;
        self.scanned_at = scanned_at;
        let given =
            self.bases.iter().find_map(|b| if let Base::Given(p) = b { Some(Arc::clone(p)) } else { None });
        self.load_history(given);
        self.found = [const { None }; TABS.len()];
        self.last_changes = vec![];
        self.folder_sel = None;
        (self.groups, self.searched, self.group) = (vec![], None, None);
        let find = |dir: NodeId, name: &[u8]| {
            self.tree.children(dir).iter().copied().find(|&c| self.tree.name(c) == name)
        };
        let still = marks
            .iter()
            .filter_map(|names| names.iter().try_fold(ROOT_ID, |dir, name| find(dir, name)))
            .collect();
        let mut dir = ROOT_ID;
        for name in &folders {
            let Some(next) = find(dir, name).filter(|&n| self.tree.kind(n) == Kind::Dir) else {
                row = None;
                break;
            };
            dir = next;
        }
        let select = row.map_or(Some(dir), |name| find(dir, &name));
        self.set_marks(still);
        self.go(dir, select);
    }
}
