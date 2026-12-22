//! Keys and mouse.

use super::{Action, App, Hit, Sort, Unit, TABS};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Position;

impl App {
    pub fn handle(&mut self, ev: Event) {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                self.notice = None;
                if k.modifiers.contains(KeyModifiers::CONTROL) {
                    if k.code == KeyCode::Char('c') {
                        self.action = Some(Action::Quit);
                    }
                } else if self.review.is_some() {
                    self.review_key(k.code);
                } else if self.help {
                    self.help = false;
                } else if !self.movement(k.code) {
                    if self.typing {
                        self.type_key(k.code)
                    } else {
                        self.key(k.code)
                    }
                }
            }
            Event::Mouse(m) => self.on_mouse(m),
            _ => {}
        }
    }

    // Keys that move the selection, also while typing a filter.
    fn movement(&mut self, code: KeyCode) -> bool {
        match code {
            KeyCode::Down => self.step_down(1),
            KeyCode::Up => self.step_up(1),
            KeyCode::PageDown => self.step_down(self.page),
            KeyCode::PageUp => self.step_up(self.page),
            KeyCode::Home => self.top(),
            KeyCode::End => self.select(usize::MAX),
            _ => return false,
        }
        true
    }

    fn type_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char(c) => self.filter.push(c),
            KeyCode::Backspace => {
                self.filter.pop();
            }
            KeyCode::Enter => {
                self.typing = false;
                return;
            }
            KeyCode::Esc => {
                self.typing = false;
                self.filter.clear();
            }
            _ => return,
        }
        // Typing looks for an entry, so leave the whole-folder row for the first match.
        self.refilter(self.selected_row().filter(|_| !self.whole));
    }

    fn key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('q') => self.action = Some(Action::Quit),
            KeyCode::Char('r') => self.action = Some(Action::Rescan),
            KeyCode::Char('?') => self.help = true,
            KeyCode::Char(' ') => self.toggle_selected(),
            KeyCode::Char('d') | KeyCode::Delete => self.open_review(),
            KeyCode::Char('u') => self.set_marks(vec![]),
            KeyCode::Char('/') => self.typing = true,
            KeyCode::Esc if !self.filter.is_empty() => {
                self.filter.clear();
                self.refilter(self.selected_row());
            }
            KeyCode::Char('<' | ',') => self.step_base(false),
            KeyCode::Char('>' | '.') => self.step_base(true),
            KeyCode::Char(c @ '1'..='6') => self.show(TABS[c as usize - '1' as usize]),
            KeyCode::Tab => self.show(TABS[(self.tab as usize + 1) % TABS.len()]),
            KeyCode::BackTab => self.show(TABS[(self.tab as usize + TABS.len() - 1) % TABS.len()]),
            KeyCode::Char('s') => self.sort_by(Sort::Size),
            KeyCode::Char('n') => self.sort_by(Sort::Name),
            KeyCode::Char('c') => self.sort_by(Sort::Items),
            KeyCode::Char('m') => self.sort_by(Sort::Modified),
            KeyCode::Char('a') => {
                self.unit = if self.unit == Unit::Alloc { Unit::Apparent } else { Unit::Alloc };
                // Types are numbered by size, so a type's row changes with the unit.
                self.resort(self.selected());
            }
            KeyCode::Char('j') => self.step_down(1),
            KeyCode::Char('k') => self.step_up(1),
            KeyCode::Char('g') => self.top(),
            KeyCode::Char('G') => self.select(usize::MAX),
            KeyCode::Right | KeyCode::Enter | KeyCode::Char('l') => self.open(),
            KeyCode::Left | KeyCode::Backspace | KeyCode::Char('h') => self.up(),
            _ => {}
        }
    }

    fn on_mouse(&mut self, m: MouseEvent) {
        self.mouse = Some(Position::new(m.column, m.row));
        if let MouseEventKind::Down(_) = m.kind {
            self.notice = None;
        }
        if let Some(r) = &mut self.review {
            match (
                m.kind,
                self.hits.iter().rev().find(|(r, _)| r.contains(Position::new(m.column, m.row))).map(|h| h.1),
            ) {
                (MouseEventKind::ScrollDown, _) => r.sel = (r.sel + 1).min(r.rows.len() - 1),
                (MouseEventKind::ScrollUp, _) => r.sel = r.sel.saturating_sub(1),
                (MouseEventKind::Down(MouseButton::Left), Some(Hit::Row(i))) => r.sel = i,
                (MouseEventKind::Down(MouseButton::Left), Some(Hit::Button(b))) => self.press(b),
                _ => {}
            }
            return;
        }
        match m.kind {
            MouseEventKind::ScrollDown => self.step_down(3),
            MouseEventKind::ScrollUp => self.step_up(3),
            MouseEventKind::Down(MouseButton::Right) => self.up(),
            MouseEventKind::Down(MouseButton::Left) if self.help => self.help = false,
            MouseEventKind::Down(MouseButton::Left) => match self.hovered() {
                Some(Hit::Whole) => self.whole = true,
                Some(Hit::Row(i)) if Some(i) == self.sel() => self.open(),
                Some(Hit::Row(i)) => self.select(i),
                Some(Hit::Crumb(id)) => {
                    let trail = self.trail();
                    let from = trail.iter().position(|&t| t == id).and_then(|i| trail.get(i + 1)).copied();
                    self.go(id, from.or(Some(id)));
                }
                Some(Hit::Column(sort)) => self.sort_by(sort),
                Some(Hit::Tile(id)) => self.jump(id),
                Some(Hit::Type(i)) => {
                    if let Some(row) = self.rows.iter().position(|&r| r == i as u32) {
                        self.select(row)
                    }
                }
                Some(Hit::Tab(tab)) => self.show(tab),
                Some(Hit::Older) => self.step_base(false),
                Some(Hit::Newer) => self.step_base(true),
                Some(Hit::Review) => self.open_review(),
                Some(Hit::Button(_)) | None => {}
            },
            _ => {}
        }
    }
}
