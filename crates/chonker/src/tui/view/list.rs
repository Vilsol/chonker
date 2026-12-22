//! The list of entries.

use super::{bar_in, put, put_right, View};
use crate::tui::app::{App, Hit, Sort, Tab, Unit};
use crate::tui::text::*;
use crate::tui::theme::Theme;
use chonker_core::meta::{Kind, NodeId};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

/// Where each column is: names start at `name_x`, the others end at their position. What there is no
/// room for is left out.
struct Columns {
    bar_width: u16,
    size_end: u16,
    name_x: u16,
    name_end: u16,
    items_end: Option<u16>,
    date_end: Option<u16>,
}

fn columns(area: Rect, app: &App) -> Columns {
    let (w, tab) = (area.width, app.tab);
    let groups = lists_groups(app);
    let bar_width = match w {
        90.. => 20,
        60.. => 14,
        44.. => 8,
        _ => 0,
    };
    let dates = match tab {
        Tab::Types => false,
        Tab::Copies if groups => false,
        Tab::Old => w >= 60,
        _ => w >= 84,
    };
    let items = match tab {
        Tab::Files => false,
        Tab::Copies => groups && w >= 60,
        Tab::Old => w >= 84,
        Tab::Changed => w >= 68,
        _ => w >= 60,
    };
    let right = area.right() - 2;
    let before_dates = if dates { right - 13 } else { right };
    let items_width = if tab == Tab::Changed { 12 } else { 9 };
    let size_end = area.x + 2 + bar_width + (bar_width > 0) as u16 + 10;
    Columns {
        bar_width,
        size_end,
        name_x: size_end + 8,
        name_end: if items { before_dates - items_width } else { before_dates },
        items_end: items.then_some(before_dates),
        date_end: dates.then_some(right),
    }
}

impl Columns {
    fn name_room(&self) -> usize {
        self.name_end.saturating_sub(self.name_x) as usize
    }
}

/// Rows are groups of duplicates.
fn lists_groups(app: &App) -> bool {
    app.tab == Tab::Copies && !app.in_group()
}

impl View {
    pub(super) fn list(
        &mut self,
        buf: &mut Buffer,
        area: Rect,
        app: &mut App,
        th: Theme,
        hover: Option<Hit>,
    ) {
        let cols = columns(area, app);
        titles(buf, area, app, &cols, th, hover);

        let has_top = area.height > 2 && matches!(app.tab, Tab::Folders | Tab::Changed);
        let top = Rect { y: area.y + 1, height: has_top as u16, width: area.width - 1, ..area };
        if has_top && app.tab == Tab::Changed {
            compared_scan(buf, top, app, th, hover);
        } else if has_top {
            whole_folder(buf, top, app, &cols, th, hover);
        }

        let rows = Rect { y: top.bottom(), height: area.bottom() - top.bottom(), ..area };
        app.set_page(rows.height as usize);
        if app.rows().is_empty() {
            if app.tab == Tab::Copies && !app.searched() && app.filter.is_empty() {
                self.offer_compare(buf, rows, app, th);
            } else {
                put(buf, rows, rows.x + 2, rows.y + 1, why_empty(app), th.dim());
            }
            return;
        }
        let largest = app.rows().iter().map(|&row| app.row_size(row)).max().unwrap_or(0).max(1);
        let shown = app.scroll()..(app.scroll() + rows.height as usize).min(app.rows().len());
        for (index, y) in shown.zip(rows.y..) {
            let line = Rect { y, height: 1, width: area.width - 1, ..rows };
            app.hits.push((line, Hit::Row(index)));
            pointer(buf, line, Some(index) == app.sel(), hover == Some(Hit::Row(index)), th);
            draw_row(buf, line, app, &cols, app.rows()[index], largest, th);
        }
        scrollbar(buf, rows, app, th);
    }

    // Before any contents are read: how much there is to read, and how to start.
    fn offer_compare(&mut self, buf: &mut Buffer, area: Rect, app: &App, th: Theme) {
        let key = (app.version, app.dir());
        if self.to_compare.as_ref().is_none_or(|c| c.0 != key) {
            let all = app.candidates().concat();
            self.to_compare = Some((key, all.len() as u64, all.iter().map(|&f| app.tree.own_size(f)).sum()));
        }
        let (_, files, bytes) = self.to_compare.unwrap();
        let x = area.x + 2;
        if files == 0 {
            put(
                buf,
                area,
                x,
                area.y + 1,
                "No two files over 1 MiB here have the same size, so there are no duplicates",
                th.dim(),
            );
            return;
        }
        put(
            buf,
            area,
            x,
            area.y + 1,
            &format!("{} files over 1 MiB here share their size with another", count(files)),
            Style::new().add_modifier(Modifier::BOLD),
        );
        put(
            buf,
            area,
            x,
            area.y + 2,
            &format!("To tell which are identical, chonker has to read them: {} at most", size(bytes)),
            th.dim(),
        );
        let end = put(buf, area, x, area.y + 4, "enter", th.accent());
        let end = put(buf, area, end + 1, area.y + 4, "compare them", Style::new());
        put(buf, area, end + 3, area.y + 4, "system and .git folders are left out", th.dim());
    }
}

// Column titles; a click sorts by one.
fn titles(buf: &mut Buffer, area: Rect, app: &mut App, cols: &Columns, th: Theme, hover: Option<Hit>) {
    let size = match app.tab {
        Tab::Changed => "Change",
        _ if lists_groups(app) => "To gain",
        _ if app.unit == Unit::Alloc => "Size",
        _ => "Apparent",
    };
    let (name, items, date) = match app.tab {
        Tab::Types => ("Type", "Files", ""),
        Tab::Copies => ("Name", "Copies", "Modified"),
        Tab::Old => ("Name", "Items", "Last change"),
        Tab::Changed => ("Name", "Now", "Was"),
        _ => ("Name", "Items", "Modified"),
    };
    let all = [
        (size, Sort::Size, Some(cols.size_end)),
        (name, Sort::Name, Some(cols.name_x)),
        (items, Sort::Items, cols.items_end),
        (date, Sort::Modified, cols.date_end),
    ];
    for (label, sort, at) in all {
        let Some(at) = at else { continue };
        let active = app.sort == sort;
        let title = match (active, (sort == Sort::Name) != app.reversed) {
            (false, _) => label.to_string(),
            (true, true) => format!("{label} ▴"),
            (true, false) => format!("{label} ▾"),
        };
        let x = if sort == Sort::Name { at } else { at.saturating_sub(title.width() as u16) };
        let style = if active || hover == Some(Hit::Column(sort)) { th.accent() } else { th.dim() };
        let end = put(buf, area, x, area.y, &title, style);
        let hit = Rect { x, y: area.y, width: end.saturating_sub(x), height: 1 };
        app.hits.push((hit, Hit::Column(sort)));
    }
}

// The Changed tab's top line: which scan it compares with, and a way to pick another.
fn compared_scan(buf: &mut Buffer, line: Rect, app: &mut App, th: Theme, hover: Option<Hit>) {
    let Some((time, older, newer)) = app.base() else { return };
    let faint = Style::new().fg(th.faint());
    let mut x = line.x + 2;
    for (there, key, label, hit) in [(older, "<", "older", Hit::Older), (newer, ">", "newer", Hit::Newer)] {
        let (key_style, style) = match there {
            false => (faint, faint),
            true if hover == Some(hit) => (th.accent(), th.accent()),
            true => (th.accent(), th.dim()),
        };
        let end = put(buf, line, x, line.y, key, key_style);
        let end = put(buf, line, end + 1, line.y, label, style);
        if there {
            app.hits.push((Rect { x, width: end - x, ..line }, hit));
        }
        x = end + 2;
    }
    let total = app.found_total();
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let end = put(buf, line, x + 1, line.y, &signed(total), bold.fg(change_color(total, th)));
    put(buf, line, end + 1, line.y, &format!("since {}", when(time)), bold);
}

// The open folder itself, pinned above its contents.
fn whole_folder(buf: &mut Buffer, line: Rect, app: &mut App, cols: &Columns, th: Theme, hover: Option<Hit>) {
    let (id, y) = (app.dir(), line.y);
    app.hits.push((line, Hit::Whole));
    pointer(buf, line, app.sel().is_none(), hover == Some(Hit::Whole), th);
    let (n, unit) = size_parts(app.size(id));
    put_right(buf, line, cols.size_end - 4, y, &n, Style::new());
    put(buf, line, cols.size_end - 3, y, unit, th.dim());

    const TAIL: &str = "  whole folder";
    let room = cols.name_room();
    let name = fit(&printable(app.tree.name(id)), room.saturating_sub(TAIL.len()).max(room.min(8)));
    let x = put(buf, line, cols.name_x, y, &name, Style::new().add_modifier(Modifier::BOLD));
    if (x + TAIL.len() as u16) <= cols.name_end {
        put(buf, line, x, y, TAIL, th.dim());
    }
    if let Some(end) = cols.items_end {
        put_right(buf, line, end, y, &count(app.items(id)), th.dim());
    }
    if let Some(end) = cols.date_end {
        put_right(buf, line, end, y, &date(app.tree.mtime(id)), th.dim());
    }
}

fn why_empty(app: &App) -> &'static str {
    match app.tab {
        _ if !app.filter.is_empty() => "Nothing matches",
        Tab::Folders => "This folder is empty",
        Tab::Old => "Everything here has changed in the past year",
        Tab::Changed if app.base().is_none() => {
            "Nothing to compare with yet. chonker remembers each scan, so check back after the next one"
        }
        Tab::Changed => "Nothing here changed by more than 1 MiB",
        Tab::Copies => "No duplicates over 1 MiB here",
        Tab::Files | Tab::Types => "No files here",
    }
}

fn pointer(buf: &mut Buffer, line: Rect, selected: bool, hovered: bool, th: Theme) {
    if selected {
        buf.set_style(line, th.selected());
        put(buf, line, line.x, line.y, "▌", th.accent());
    } else if hovered {
        put(buf, line, line.x, line.y, "▌", Style::new().fg(th.faint()));
    }
}

fn draw_row(buf: &mut Buffer, line: Rect, app: &App, cols: &Columns, row: u32, largest: u64, th: Theme) {
    let y = line.y;
    if let Some(entirely) = mark(app, row) {
        put(buf, line, line.x + 1, y, "●", if entirely { th.warn() } else { th.dim() });
    }

    let size = app.row_size(row);
    let (mut n, mut unit) = size_parts(size);
    let mut color = None;
    if app.tab == Tab::Changed {
        let c = app.change(row);
        if c.moved_from.is_some() && c.delta == 0 {
            (n, unit) = ("moved".into(), "");
        } else {
            n.insert(0, if c.delta < 0 { '-' } else { '+' });
            color = Some(change_color(c.delta, th));
        }
    } else {
        let share = percent(size, app.size(app.dir()));
        put_right(buf, line, cols.size_end + 6, y, &share, th.dim());
    }
    if cols.bar_width > 0 {
        let share = size as f64 / largest as f64;
        bar_in(buf, line, (line.x + 2, y), cols.bar_width, share, th, color);
    }
    put_right(buf, line, cols.size_end - 4, y, &n, color.map_or(Style::new(), |c| Style::new().fg(c)));
    put(buf, line, cols.size_end - 3, y, unit, th.dim());

    let Some(e) = entry(app, row, th) else { return };
    let room = cols.name_room();
    if app.tab == Tab::Types {
        put(buf, line, cols.name_x, y, &fit(&e.name, room), e.style);
        if room > 26 {
            put(buf, line, cols.name_x + 14, y, &e.note, th.dim());
        }
    } else {
        // The name gives way so that the note keeps half.
        let name_room = if e.note.is_empty() || room < 18 {
            room
        } else {
            room.saturating_sub(e.note.width() + 2).max(room / 2)
        };
        let name = fit_name(&e.name, name_room.saturating_sub(e.tail.len()));
        let x = put(buf, line, cols.name_x, y, &name, e.style);
        let x = put(buf, line, x, y, e.tail, th.dim());
        let left = (cols.name_end.saturating_sub(x) as usize).saturating_sub(2);
        if left >= 6 {
            put(buf, line, x + 2, y, &fit_path(&e.note, left), th.dim());
        }
    }
    if let Some(end) = cols.items_end {
        put_right(buf, line, end, y, &e.items, th.dim());
    }
    if let Some(end) = cols.date_end {
        put_right(buf, line, end, y, &e.date, th.dim());
    }
}

// Whether a row is marked for deletion: entirely, in part or as part of something, or not at all.
fn mark(app: &App, row: u32) -> Option<bool> {
    match app.tab {
        Tab::Types => None,
        Tab::Changed => app.marked(app.change(row).node?),
        _ if lists_groups(app) => {
            let extra = &app.group(row as usize).files[1..];
            let marked = extra.iter().filter(|&&f| app.marked(f).is_some()).count();
            (marked > 0).then_some(marked == extra.len())
        }
        _ => app.marked(row),
    }
}

/// What a row says besides its size.
struct Entry {
    name: String,
    style: Style,
    tail: &'static str,
    /// Where it is, or what else there is to know about it.
    note: String,
    items: String,
    date: String,
}

fn entry(app: &App, row: u32, th: Theme) -> Option<Entry> {
    match app.tab {
        Tab::Types => {
            let stat = &app.types()[row as usize];
            let name = type_name(&stat.ext);
            Some(Entry {
                note: category(&name).into(),
                name,
                style: Style::new(),
                tail: "",
                items: count(stat.files),
                date: String::new(),
            })
        }
        Tab::Changed => changed_entry(app, row, th),
        _ if lists_groups(app) => {
            let files = &app.group(row as usize).files;
            let note = format!("{} each", size(app.tree.own_size(files[0])));
            Some(Entry { note, items: count(files.len() as u64), ..node_entry(app, files[0], th) })
        }
        Tab::Folders => Some(Entry { note: String::new(), ..node_entry(app, row, th) }),
        _ => Some(node_entry(app, row, th)),
    }
}

fn node_entry(app: &App, id: NodeId, th: Theme) -> Entry {
    let t = &app.tree;
    let kind = t.kind(id);
    Entry {
        name: printable(t.name(id)),
        style: th.name(kind),
        tail: match kind {
            Kind::Dir => "/",
            Kind::Symlink => "@",
            _ => "",
        },
        note: printable(app.place(id).as_bytes()),
        items: if kind == Kind::Dir { count(app.items(id)) } else { String::new() },
        date: date(if app.tab == Tab::Old { app.last_change(id) } else { t.mtime(id) }),
    }
}

fn changed_entry(app: &App, row: u32, th: Theme) -> Option<Entry> {
    let (c, past, t) = (app.change(row), app.past()?, &app.tree);
    let (name, kind, place) = match c.node {
        Some(id) => (t.name(id), t.kind(id), app.place(id)),
        None => {
            let p = c.past.unwrap_or(0);
            (past.name(p), past.kind(p), app.past_place(p))
        }
    };
    Some(Entry {
        name: printable(name),
        style: match c.node {
            Some(_) => th.name(kind),
            None => th.dim().add_modifier(Modifier::CROSSED_OUT),
        },
        tail: if kind == Kind::Dir { "/" } else { "" },
        note: match c.moved_from {
            Some(p) => format!("moved from {}", printable(past.path(p, 0).as_os_str().as_encoded_bytes())),
            None if c.rest => "many small changes".into(),
            None => printable(place.as_bytes()),
        },
        items: c.node.map_or("gone".into(), |id| size(t.subtree_total(id))),
        date: c.past.or(c.moved_from).map_or("-".into(), |p| size(past.size(p))),
    })
}

fn change_color(delta: i64, th: Theme) -> ratatui::style::Color {
    if delta < 0 {
        th.shrank()
    } else {
        th.grew()
    }
}

// Only when there is something to scroll.
fn scrollbar(buf: &mut Buffer, rows: Rect, app: &App, th: Theme) {
    let (total, page) = (app.rows().len(), rows.height as usize);
    if page == 0 || total <= page {
        return;
    }
    let len = (page * page / total).max(1);
    let top = app.scroll() * (page - len) / (total - page);
    for i in 0..page {
        let (s, style) = if (top..top + len).contains(&i) {
            ("┃", th.dim())
        } else {
            ("│", Style::new().fg(th.faint()))
        };
        put(buf, rows, rows.right() - 1, rows.y + i as u16, s, style);
    }
}
