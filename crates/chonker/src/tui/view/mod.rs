//! Draws the browser, and notes where on screen everything clickable is.

mod list;
mod map;
mod progress;
mod review;
mod side;

pub use progress::{draw_scan, draw_working, ScanStatus};

use super::app::{App, Hit, Tab, Unit, LIMIT, TABS};
use super::text::*;
use super::theme::{Depth, Theme};
use super::treemap::Tile;
use chonker_core::meta::{Kind, NodeId};
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, BorderType, Clear, Widget};
use ratatui::Frame;
use std::sync::Arc;
use unicode_width::UnicodeWidthStr;

type MapKey = (u64, Tab, NodeId, Unit, u16, u16);

/// Draws the app, keeping the treemap between frames: laying out a folder with millions of entries
/// is too slow to repeat on every mouse move.
#[derive(Default)]
pub struct View {
    map: Option<(MapKey, Vec<Tile>)>,
    /// How many files, and bytes, comparing the open folder would read.
    to_compare: Option<((u64, NodeId), u64, u64)>,
}

// Write `s` at (x, y), clipped to `area`; returns the column after it.
fn put(buf: &mut Buffer, area: Rect, x: u16, y: u16, s: &str, style: Style) -> u16 {
    if y < area.y || y >= area.bottom() || x < area.x || x >= area.right() {
        return x;
    }
    buf.set_stringn(x, y, s, (area.right() - x) as usize, style).0
}
fn put_right(buf: &mut Buffer, area: Rect, right: u16, y: u16, s: &str, style: Style) {
    put(buf, area, right.saturating_sub(s.width() as u16), y, s, style);
}

// A slim bar `width` columns wide, filled to the half column, colored along the size gradient.
fn bar(buf: &mut Buffer, area: Rect, x: u16, y: u16, width: u16, frac: f64, th: Theme) {
    bar_in(buf, area, (x, y), width, frac, th, None);
}
fn bar_in(
    buf: &mut Buffer,
    area: Rect,
    (x, y): (u16, u16),
    width: u16,
    frac: f64,
    th: Theme,
    only: Option<Color>,
) {
    let halves = (frac.clamp(0.0, 1.0) * width as f64 * 2.0).round() as u16;
    for i in 0..width {
        let color = only.unwrap_or_else(|| th.gradient(i as f64 / (width.max(2) - 1) as f64));
        let (s, color) = match halves.saturating_sub(i * 2) {
            0 => (if th.depth == Depth::Mono { " " } else { "━" }, th.faint()),
            1 => ("╸", color),
            _ => ("━", color),
        };
        put(buf, area, x + i, y, s, Style::new().fg(color));
    }
}

impl View {
    pub fn draw(&mut self, f: &mut Frame, app: &mut App, th: Theme, note: Option<&str>) {
        let area = f.area();
        let hover = app.hovered(); // against what was on screen when the mouse last moved
        app.hits.clear();
        let buf = f.buffer_mut();
        if area.width < 24 || area.height < 6 {
            put(buf, area, area.x, area.y, "Window too small", th.dim());
            return;
        }
        let (roomy, tabbed) = ((area.height >= 18) as u16, (area.height >= 9) as u16);
        let [head, _, bar, _, body, _, foot] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(roomy),
            Constraint::Length(tabbed),
            Constraint::Length(roomy),
            Constraint::Min(1),
            Constraint::Length(roomy),
            Constraint::Length(1),
        ])
        .areas(area);
        header(buf, head, app, th, hover);
        if let Some(r) = app.review.take() {
            let area = Rect { y: bar.y, height: foot.bottom() - bar.y, ..area };
            app.hits.clear(); // nothing behind the review reacts
            review::draw(buf, area, app, &r, th, hover);
            app.review = Some(r);
            return;
        }
        if tabbed > 0 {
            tabs(buf, bar, app, th, hover);
        }
        let undecided = app.tab == Tab::Copies && !app.searched(); // nothing to show beside the offer
        if body.width >= 96 && body.height >= 12 && !undecided {
            let [list, _, side] =
                Layout::horizontal([Constraint::Percentage(56), Constraint::Length(2), Constraint::Min(1)])
                    .areas(body);
            self.list(buf, list, app, th, hover);
            let side = Rect { width: side.width - 1, ..side };
            if app.tab == Tab::Types {
                self.type_side(buf, side, app, th, hover);
            } else if let Some(g) = app.selected_group() {
                side::group(buf, side, app, g, th, hover);
            } else {
                self.side(buf, side, app, th, hover);
            }
        } else {
            self.list(buf, body, app, th, hover);
        }
        footer(buf, foot, app, th, note, hover);
        if app.help {
            help(buf, area, th);
        }
    }
}

fn header(buf: &mut Buffer, area: Rect, app: &mut App, th: Theme, hover: Option<Hit>) {
    let mut x = put(buf, area, area.x, area.y, " chonker ", th.badge()) + 1;
    let total = format!("{} · {} ", size(app.size(app.dir())), items(app.items(app.dir())));
    let limit = if area.width >= 60 { area.right() - total.width() as u16 - 2 } else { area.right() };
    if area.width >= 60 {
        put_right(buf, area, area.right(), area.y, &total, Style::new().add_modifier(Modifier::BOLD));
    }

    let t = Arc::clone(&app.tree);
    let trail = app.trail();
    let names: Vec<String> = trail.iter().map(|&id| printable(t.name(id))).collect();
    let room = limit.saturating_sub(x) as usize;
    // Drop folders from the front until the rest fits; the open one always shows.
    let mut from = 0;
    while from + 1 < names.len()
        && names[from..].iter().map(|n| n.width() + 3).sum::<usize>() > room + 3 - 2 * (from > 0) as usize
    {
        from += 1;
    }
    if from > 0 {
        x = put(buf, area, x, area.y, "… ", th.dim());
    }
    for i in from..names.len() {
        let last = i + 1 == names.len();
        let style = if hover == Some(Hit::Crumb(trail[i])) {
            th.accent()
        } else if last {
            Style::new().add_modifier(Modifier::BOLD)
        } else {
            th.name(Kind::Dir)
        };
        let end = put(buf, area, x, area.y, &fit(&names[i], limit.saturating_sub(x) as usize), style);
        app.hits.push((Rect { x, y: area.y, width: end.saturating_sub(x), height: 1 }, Hit::Crumb(trail[i])));
        x = if last { end } else { put(buf, area, end, area.y, " › ", th.dim()) };
    }
}

fn tabs(buf: &mut Buffer, area: Rect, app: &mut App, th: Theme, hover: Option<Hit>) {
    let mut x = area.x + 1;
    let short = area.width < 122;
    for (i, tab) in TABS.into_iter().enumerate() {
        let label = match (tab, short) {
            (Tab::Folders, _) => "Folders".to_string(),
            (Tab::Files, true) => "Files".into(),
            (Tab::Files, false) => match app.only {
                None => "Biggest files".into(),
                Some(e) if e[0] == 0 => "Biggest without extension".into(),
                Some(e) => format!("Biggest {} files", type_name(&e)),
            },
            (Tab::Types, true) => "Types".into(),
            (Tab::Types, false) => "File types".into(),
            (Tab::Old, true) => "Untouched".into(),
            (Tab::Old, false) => "Untouched for a year".into(),
            (Tab::Changed, true) => "Changed".into(),
            (Tab::Changed, false) => "What changed".into(),
            (Tab::Copies, true) => "Copies".into(),
            (Tab::Copies, false) => "Duplicates".into(),
        };
        let on = app.tab == tab;
        let start = x;
        x = put(buf, area, x, area.y, &format!("{} ", i + 1), if on { th.accent() } else { th.dim() });
        let style = if on {
            th.accent().add_modifier(Modifier::UNDERLINED)
        } else if hover == Some(Hit::Tab(tab)) {
            th.accent()
        } else {
            th.dim()
        };
        x = put(buf, area, x, area.y, &label, style);
        app.hits
            .push((Rect { x: start, y: area.y, width: x.saturating_sub(start), height: 1 }, Hit::Tab(tab)));
        x += 3;
    }
    let total = app.found_total();
    let note = match app.tab {
        Tab::Folders | Tab::Changed => return,
        Tab::Copies if !app.searched() || app.in_group() => return,
        Tab::Copies => format!("{} to gain", size(total as u64)),
        Tab::Files if total as usize == LIMIT => format!("top {}", count(LIMIT as u64)),
        Tab::Files => format!("{} files", count(total as u64)),
        Tab::Types => format!("{} types", count(total as u64)),
        Tab::Old => format!("{} in all", size(total as u64)),
    };
    if x + note.width() as u16 + 1 < area.right() {
        put_right(buf, area, area.right() - 1, area.y, &note, th.dim());
    }
}

fn footer(buf: &mut Buffer, area: Rect, app: &mut App, th: Theme, note: Option<&str>, hover: Option<Hit>) {
    let mut right = area.right();
    if let Some(n) = note {
        put_right(buf, area, right - 1, area.y, n, th.dim());
        right -= n.width() as u16 + 3;
    }
    if let Some(n) = &app.notice {
        put(
            buf,
            area,
            area.x + 1,
            area.y,
            &fit(n, right.saturating_sub(area.x + 2) as usize),
            Style::new().add_modifier(Modifier::BOLD),
        );
        return;
    }
    if app.typing || !app.filter.is_empty() {
        let x = put(buf, area, area.x + 1, area.y, "/", th.accent());
        let x = put(buf, area, x, area.y, &app.filter, Style::new().add_modifier(Modifier::BOLD));
        let x = put(buf, area, x, area.y, if app.typing { "▏" } else { " " }, th.accent());
        let hint = if app.typing { "enter keep · esc clear" } else { "esc clear" };
        put(
            buf,
            area,
            x + 1,
            area.y,
            &format!("{} of {} · {hint}", app.rows().len(), app.total_rows()),
            th.dim(),
        );
        return;
    }
    let mut x = area.x + 1;
    if !app.marks().is_empty() {
        let text = format!("● {} marked, frees {}", app.marks().len(), size(app.freed().bytes));
        let end = put(buf, area, x, area.y, &text, th.warn());
        let end = put(buf, area, end + 3, area.y, "d", th.accent());
        let end = put(
            buf,
            area,
            end + 1,
            area.y,
            "review",
            if hover == Some(Hit::Review) { th.accent() } else { th.dim() },
        );
        app.hits.push((Rect { x, y: area.y, width: end - x, height: 1 }, Hit::Review));
        let end = put(buf, area, end + 3, area.y, "u", th.accent());
        x = put(buf, area, end + 1, area.y, "unmark all", th.dim()) + 3;
    }
    let (open, back) = match app.tab {
        Tab::Folders => ("open", "back"),
        Tab::Types => ("its files", "parent folder"),
        Tab::Copies if !app.searched() => ("compare", "parent folder"),
        Tab::Copies if !app.in_group() => ("choose", "parent folder"),
        Tab::Copies => ("show in folder", "all duplicates"),
        Tab::Files if app.only.is_some() => ("show in folder", "all types"),
        _ => ("show in folder", "parent folder"),
    };
    for (key, what) in [
        ("↑↓", "move"),
        ("→", open),
        ("←", back),
        ("space", "mark"),
        ("1-6", "views"),
        ("/", "filter"),
        ("s n c m", "sort"),
        ("a", if app.unit == Unit::Alloc { "file sizes" } else { "disk usage" }),
        ("r", "rescan"),
        ("?", "help"),
        ("q", "quit"),
    ] {
        if x + (key.width() + what.width() + 1) as u16 > right {
            break;
        }
        x = put(buf, area, x, area.y, key, th.accent());
        x = put(buf, area, x + 1, area.y, what, th.dim()) + 3;
    }
}

const HELP: [(&str, &str); 19] = [
    ("↑ ↓   j k", "move"),
    ("→ enter   l", "open folder"),
    ("← backspace   h", "back to parent"),
    ("pgup pgdn home end", "jump"),
    ("1 to 6   tab", "switch view"),
    ("<  >", "compare with older or newer scan"),
    ("/", "filter this list"),
    ("s  n  c  m", "sort by size, name, items, date"),
    ("", "press again to reverse"),
    ("space", "mark for deletion"),
    ("d", "review and delete"),
    ("u", "unmark all"),
    ("a", "disk usage or file sizes"),
    ("r", "rescan"),
    ("q", "quit"),
    ("", ""),
    ("click", "select, click again to open"),
    ("right click", "back to parent"),
    ("click a tile", "go to it"),
];

fn help(buf: &mut Buffer, area: Rect, th: Theme) {
    let (w, h) = (58.min(area.width), (HELP.len() as u16 + 4).min(area.height));
    let rect =
        Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h };
    Clear.render(rect, buf);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(th.dim())
        .title(" Keys and mouse ")
        .title_style(th.accent());
    let inner = block.inner(rect);
    block.render(rect, buf);
    for (i, (key, what)) in HELP.iter().enumerate() {
        let y = inner.y + 1 + i as u16;
        put(buf, inner, inner.x + 2, y, key, th.accent());
        put(buf, inner, inner.x + 23, y, what, Style::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app::Sort;
    use crate::tui::theme::Background;
    use chonker_core::memtree::MemTreeBuilder;
    use chonker_core::meta::ROOT_ID;
    use chonker_core::Stage;
    use ratatui::{backend::TestBackend, layout::Position, Terminal};

    const TH: Theme = Theme { depth: Depth::True, bg: Background::Dark };

    fn app() -> App {
        let mut b = MemTreeBuilder::new(b"/home/me".to_vec(), 9);
        let d = b.add(ROOT_ID, "Projects", Kind::Dir, 2, 9, 1, 0, 4096, 1_700_000_000, 0, 0);
        for i in 0..40u64 {
            b.add(d, format!("file{i}"), Kind::File, 10 + i, 9, 1, 0, 1 << (12 + i / 3), 0, 0, 0);
        }
        let e = b.add(d, "nested", Kind::Dir, 3, 9, 1, 0, 0, 0, 0, 0);
        for i in 0..4 {
            b.add(e, format!("deep{i}"), Kind::File, 90 + i, 9, 1, 0, 40_000_000, 0, 0, 0);
        }
        b.add(ROOT_ID, "evil\x1b[31m\n.txt", Kind::File, 4, 9, 3, 10, 8192, 0, 0, 0);
        b.add(ROOT_ID, "你好世界".repeat(20), Kind::File, 5, 9, 1, 10, 4096, 0, 0, 0);
        App::new(Arc::new(b.finish()), Unit::Alloc)
    }
    fn screen(app: &mut App, w: u16, h: u16, th: Theme) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let mut view = View::default();
        term.draw(|f| view.draw(f, app, th, Some("saving"))).unwrap();
        let buf = term.backend().buffer().clone();
        (0..h).map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>() + "\n").collect()
    }

    #[test]
    fn shows_list_map_and_totals() {
        let s = screen(&mut app(), 140, 40, TH);
        for want in [
            " chonker ",
            "/home/me",
            "Projects/",
            "Size ▾",
            "48 items",
            "whole folder",
            "nested",
            "deep0",
            "file39",
            "saving",
        ] {
            assert!(s.contains(want), "{want:?} missing:\n{s}");
        }
        assert!(!s.contains('\x1b'), "escape codes in names must not reach the terminal");
    }

    #[test]
    fn draws_at_any_size_and_color_depth() {
        for depth in [Depth::True, Depth::C256, Depth::C16, Depth::Mono] {
            for w in [1, 10, 24, 43, 44, 59, 60, 83, 84, 95, 96, 120, 260] {
                for h in [1, 5, 6, 11, 12, 15, 16, 50] {
                    let th = Theme { depth, bg: Background::Light };
                    let mut a = app();
                    for tab in TABS {
                        a.show(tab);
                        screen(&mut a, w, h, th);
                    }
                    a.show(Tab::Folders);
                    for key in "jj dp".chars() {
                        a.handle(crossterm::event::Event::Key(crossterm::event::KeyCode::Char(key).into()));
                        screen(&mut a, w, h, th);
                    }
                    assert!(a.review.is_some());
                    for _ in 0..2 {
                        a.handle(crossterm::event::Event::Key(crossterm::event::KeyCode::Esc.into()));
                    }
                    a.help = true;
                    a.go(a.rows()[0], None);
                    screen(&mut a, w, h, th);
                    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
                    for stage in [Stage::Listing, Stage::Sizes, Stage::Tree] {
                        let s = ScanStatus {
                            path: "/",
                            loading: h == 1,
                            stage,
                            fraction: Some(0.5),
                            items: 5,
                            bytes: 9,
                            elapsed: 1.0,
                        };
                        term.draw(|f| draw_scan(f, &s, th)).unwrap();
                    }
                }
            }
        }
    }

    #[test]
    fn whole_subtree_tabs_show_their_columns() {
        let mut a = app();
        for (tab, want) in [
            (Tab::Files, &["Biggest files", "deep0", "Projects/nested", "Modified"][..]),
            (Tab::Types, &["no extension", ".txt", "document", "Files", "2 types", "biggest:"]),
            (Tab::Old, &["Last change", "in all"]),
        ] {
            a.show(tab);
            let s = screen(&mut a, 170, 40, TH);
            for w in want {
                assert!(s.contains(w), "{tab:?}: {w:?} missing:\n{s}");
            }
        }
    }

    #[test]
    fn everything_clickable_is_where_it_is_drawn() {
        let mut a = app();
        let s = screen(&mut a, 140, 40, TH);
        let lines: Vec<&str> = s.lines().collect();
        let find = |text: &str| {
            lines
                .iter()
                .enumerate()
                .find_map(|(y, l)| {
                    l.find(text).map(|b| Position::new(l[..b].chars().count() as u16, y as u16))
                })
                .unwrap()
        };
        for (text, want) in [
            ("Projects/", Hit::Row(0)),
            ("/home/me", Hit::Crumb(ROOT_ID)),
            ("Items", Hit::Column(Sort::Items)),
            ("whole folder", Hit::Whole),
        ] {
            a.mouse = Some(find(text));
            assert_eq!(a.hovered(), Some(want), "{text}");
        }
        a.mouse = Some(find("deep0"));
        let Some(Hit::Tile(id)) = a.hovered() else { panic!("no tile under deep0") };
        assert_eq!(a.tree.name(id), b"deep0", "the nested tile wins over its parent");
    }
}
