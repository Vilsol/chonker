//! The screen between marking and deleting.

use super::{put, put_right};
use crate::tui::app::{App, Button, Hit, Review, CONFIRM};
use crate::tui::text::{count, fit_path, printable, size};
use crate::tui::theme::Theme;
use chonker_core::meta::{Kind, ROOT_ID};
use chonker_core::store::path;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

// Everything marked, what deleting it would do, and the ways to go about it.
pub(super) fn draw(buf: &mut Buffer, area: Rect, app: &mut App, r: &Review, th: Theme, hover: Option<Hit>) {
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let x = area.x + 1;
    let n = r.rows.len();
    let things = if n == 1 { "this item".to_string() } else { format!("these {n} items") };
    put(buf, area, x, area.y, &format!("Delete {things}?"), bold);
    let freed = app.freed();
    let (freed_bytes, items, kept) = (freed.bytes, freed.items, freed.kept);

    let foot = (area.height / 2).min(10);
    let list = Rect { y: area.y + 2, height: area.height.saturating_sub(foot + 3), ..area };
    let page = (list.height as usize).max(1);
    let from = r.sel.saturating_sub(page - 1).min(n.saturating_sub(page));
    let root = printable(app.tree.name(ROOT_ID));
    for (i, &id) in r.rows.iter().enumerate().skip(from).take(list.height as usize) {
        let y = list.y + (i - from) as u16;
        let line = Rect { y, height: 1, ..list };
        app.hits.push((line, Hit::Row(i)));
        if i == r.sel {
            buf.set_style(line, th.selected());
            put(buf, line, line.x, y, "▌", th.accent());
        }
        put_right(buf, line, x + 11, y, &size(app.size(id)), Style::new());
        let error = r.errors.get(&id);
        let room = (area.width as usize).saturating_sub(15 + error.map_or(0, |e| e.width() + 3));
        let path = printable(&path(&*app.tree, id));
        let path = path.strip_prefix(&root).unwrap_or(&path).trim_start_matches('/');
        let end = put(buf, line, x + 13, y, &fit_path(path, room.max(12)), th.name(app.tree.kind(id)));
        let end = if app.tree.kind(id) == Kind::Dir { put(buf, line, end, y, "/", th.dim()) } else { end };
        if let Some(e) = error {
            put(buf, line, end + 2, y, &printable(e.as_bytes()), th.warn());
        }
    }

    let mut y = area.bottom() - foot + 1;
    if let Some(n) = &app.notice {
        put(buf, area, x, y, n, th.warn());
    }
    y += 1;
    let end = put(buf, area, x, y, &format!("Frees {}", size(freed_bytes)), bold);
    put(
        buf,
        area,
        end + 2,
        y,
        &format!("{} file{} in all", count(items), if items == 1 { "" } else { "s and folders" }),
        th.dim(),
    );
    let lost = app.copies().1;
    if lost > 0 {
        let what = if lost == 1 { "a duplicated file" } else { "several duplicated files" };
        put(buf, area, x, y + 1, &format!("Careful: this removes every copy of {what}"), th.warn());
    } else if kept > 0 {
        put(
            buf,
            area,
            x,
            y + 1,
            &format!("{} more stays: names you haven't marked share that data", size(kept)),
            th.dim(),
        );
    }
    y += 3;
    if let Some(typed) = &r.typed {
        let end = put(buf, area, x, y, &format!("To erase {things} for good, type "), Style::new());
        let end = put(buf, area, end, y, CONFIRM, th.warn());
        put(buf, area, end, y, " and press enter", Style::new());
        let end = put(buf, area, x, y + 2, "› ", th.warn());
        let end = put(buf, area, end, y + 2, typed, bold);
        put(buf, area, end, y + 2, "▏", th.warn());
        put(buf, area, x + 14, y + 2, "esc", th.accent());
        put(buf, area, x + 18, y + 2, "back", th.dim());
        return;
    }
    let choices = [
        ("m", "Move to trash", "you can restore it; space is freed once you empty the trash", Button::Trash),
        ("p", "Delete forever", "frees space now; can't be undone", Button::Forever),
        ("esc", "Back", "space unmarks a row", Button::Back),
    ];
    for (i, (key, what, note, button)) in choices.into_iter().enumerate() {
        let y = y + i as u16;
        put(buf, area, x, y, key, th.accent());
        let end = put(
            buf,
            area,
            x + 5,
            y,
            what,
            if hover == Some(Hit::Button(button)) { th.accent() } else { bold },
        );
        app.hits.push((Rect { x, y, width: end.saturating_sub(x), height: 1 }, Hit::Button(button)));
        put(buf, area, x + 22, y, note, th.dim());
    }
}
