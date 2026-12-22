//! Marking entries, reviewing them and what became of them.

use super::{Action, App, Button, Tab, TABS};
use crate::tui::cleanup::{self, How, Outcome};
use crate::tui::text::{items, size};
use chonker_core::insight::{self, Freed};
use chonker_core::meta::{NodeId, ROOT_ID};
use crossterm::event::KeyCode;
use std::collections::HashMap;
use std::sync::Arc;

/// The screen between marking and deleting.
#[derive(Default)]
pub struct Review {
    /// The marked entries, largest first.
    pub rows: Vec<NodeId>,
    pub sel: usize,
    /// Set while asking for the word that confirms deleting forever.
    pub typed: Option<String>,
    /// Why entries could not be deleted.
    pub errors: HashMap<NodeId, String>,
    /// Opened straight from an unmarked entry, which leaving unmarks again.
    unasked: bool,
}
pub const CONFIRM: &str = "delete";

impl App {
    pub fn marks(&self) -> &[NodeId] {
        &self.marks
    }

    pub fn freed(&self) -> &Freed {
        &self.freed
    }

    /// Marked itself (`Some(true)`), or part of something marked (`Some(false)`).
    pub fn marked(&self, id: NodeId) -> Option<bool> {
        if self.marks.contains(&id) {
            return Some(true);
        }
        self.marks.iter().any(|&m| self.within(id, m)).then_some(false)
    }

    pub(super) fn set_marks(&mut self, marks: Vec<NodeId>) {
        self.marks = cleanup::outermost(&self.tree, marks);
        self.freed = insight::freed(&self.tree, &self.marks);
    }

    /// Mark or unmark `id`, saying why if that can't be done.
    fn toggle(&mut self, id: NodeId) -> bool {
        let why = if let Some(why) = self.locked {
            why
        } else if id == ROOT_ID {
            "That's the folder you opened. Mark what's inside it instead"
        } else {
            match self.marked(id) {
                Some(true) => {
                    let rest = self.marks.iter().copied().filter(|&m| m != id).collect();
                    self.set_marks(rest);
                    return true;
                }
                Some(false) => "Already part of a marked folder",
                None => {
                    match cleanup::protected(&cleanup::path_of(&self.tree, id), cleanup::home().as_deref()) {
                        Some(why) => why,
                        None => {
                            let all = [&self.marks[..], &[id]].concat();
                            self.set_marks(all);
                            return true;
                        }
                    }
                }
            }
        };
        self.notice = Some(why.into());
        false
    }

    pub(super) fn toggle_selected(&mut self) {
        if let Some(g) = self.selected_group() {
            return self.toggle_group(g);
        }
        let Some(id) = self.selected() else {
            self.notice = match self.tab {
                Tab::Types => Some("Open a type first, then mark its files".into()),
                Tab::Changed => Some("That's already gone".into()),
                _ => None,
            };
            return;
        };
        if self.toggle(id) && !self.whole {
            self.step_down(1);
        }
    }

    pub(super) fn open_review(&mut self) {
        let unasked = self.marks.is_empty();
        if unasked {
            if let Some(g) = self.selected_group() {
                self.toggle_group(g);
            } else if self.selected().is_none_or(|id| !self.toggle(id)) {
                return;
            }
            if self.marks.is_empty() {
                return;
            }
        }
        self.review = Some(Review { unasked, ..Review::default() });
        self.fill_review();
    }

    fn fill_review(&mut self) {
        let mut rows = self.marks.clone();
        rows.sort_by_key(|&id| (std::cmp::Reverse(self.size(id)), id));
        match &mut self.review {
            Some(r) if !rows.is_empty() => {
                r.sel = r.sel.min(rows.len() - 1);
                r.rows = rows;
            }
            r => *r = None,
        }
    }

    fn close_review(&mut self) {
        if self.review.take().is_some_and(|r| r.unasked) {
            self.set_marks(vec![]);
        }
    }

    pub(super) fn press(&mut self, button: Button) {
        let Some(r) = &mut self.review else { return };
        match button {
            Button::Trash => {
                r.typed = None;
                self.action = Some(Action::Clean(How::Trash));
            }
            Button::Forever => r.typed = Some(String::new()),
            Button::Back if r.typed.is_some() => r.typed = None,
            Button::Back => self.close_review(),
        }
    }

    pub(super) fn review_key(&mut self, code: KeyCode) {
        let Some(r) = &mut self.review else { return };
        if let Some(typed) = &mut r.typed {
            match code {
                KeyCode::Char(c) if typed.len() < CONFIRM.len() => typed.push(c),
                KeyCode::Backspace => {
                    typed.pop();
                }
                KeyCode::Enter if typed == CONFIRM => {
                    r.typed = None;
                    self.action = Some(Action::Clean(How::Forever));
                }
                KeyCode::Esc => r.typed = None,
                _ => {}
            }
            return;
        }
        match code {
            KeyCode::Down | KeyCode::Char('j') => r.sel = (r.sel + 1).min(r.rows.len() - 1),
            KeyCode::Up | KeyCode::Char('k') => r.sel = r.sel.saturating_sub(1),
            KeyCode::Char(' ') => {
                let id = r.rows[r.sel];
                self.toggle(id);
                self.fill_review();
            }
            // Neither key is a letter of CONFIRM: typing it blindly must not set anything off.
            KeyCode::Char('m') => self.press(Button::Trash),
            KeyCode::Char('p') => self.press(Button::Forever),
            KeyCode::Esc | KeyCode::Left | KeyCode::Char('q' | 'h' | 'd') => self.close_review(),
            _ => {}
        }
    }

    /// Take the results of a cleanup in: what's gone leaves the tree, what failed stays marked.
    pub fn cleaned(&mut self, how: How, outcome: Outcome) {
        let gone: Vec<NodeId> = outcome.iter().filter(|o| o.1.is_ok()).map(|o| o.0).collect();
        let errors: HashMap<NodeId, String> =
            outcome.into_iter().filter_map(|(id, r)| Some((id, r.err()?))).collect();
        let freed = size(insight::freed(&self.tree, &gone).bytes);
        let items = |n: usize| items(n as u64);
        let done = match how {
            How::Trash => format!("Moved {} to the trash. Empty it to free {freed}", items(gone.len())),
            How::Forever => format!("Deleted {}, freeing {freed}", items(gone.len())),
        };
        self.notice = Some(match (gone.len(), errors.len()) {
            (0, 0) => "Stopped before deleting anything".into(),
            (0, n) => format!("Couldn't delete {}", items(n)),
            (_, 0) => done,
            (_, n) => format!("{done}. {} couldn't be deleted", items(n)),
        });
        let selected = self.selected_row().filter(|_| !self.indexed());
        let at = self.sel;
        if !gone.is_empty() {
            Arc::get_mut(&mut self.tree).expect("nothing else holds the tree").remove(&gone);
            self.version += 1;
            self.found = [const { None }; TABS.len()];
            self.tidy_groups();
            self.group = None;
        }
        let left: Vec<NodeId> = self.marks.iter().copied().filter(|&m| !self.tree.is_removed(m)).collect();
        self.set_marks(left);
        self.review = (!errors.is_empty()).then(|| Review { errors, ..Review::default() });
        self.fill_review();
        while self.tree.is_removed(self.dir) {
            self.dir = self.tree.parent(self.dir);
        }
        self.resort(selected.filter(|&id| !self.tree.is_removed(id)));
        // The selected row is gone: carry on from where it was.
        if !self.whole && selected.is_none_or(|id| self.tree.is_removed(id)) {
            self.select(at);
        }
    }
}
