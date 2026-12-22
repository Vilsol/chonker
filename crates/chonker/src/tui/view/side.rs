//! The panel beside the list: what the selected entry is.

use super::map::{draw_map, MapLook};
use super::{put, put_right, View};
use crate::tui::app::{wasted, App, Hit, Tab};
use crate::tui::text::*;
use crate::tui::theme::{Depth, Theme};
use crate::tui::treemap::{self, Tile};
use chonker_core::history::MIN_SIZE;
use chonker_core::meta::{Kind, NodeId};
use chonker_core::store::path;
use chonker_core::unix_now;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use std::sync::Arc;
use unicode_width::UnicodeWidthStr;

impl View {
    // What the selected entry is: a treemap for a folder, plain facts for a file.
    pub(super) fn side(
        &mut self,
        buf: &mut Buffer,
        area: Rect,
        app: &mut App,
        th: Theme,
        hover: Option<Hit>,
    ) {
        let Some(id) = app.selected() else { return gone(buf, area, app, th) };
        let t = Arc::clone(&app.tree);
        let bold = Style::new().add_modifier(Modifier::BOLD);
        let total = size(app.size(id));
        let room = (area.width as usize).saturating_sub(total.width() + 2);
        let name = fit(&printable(t.name(id)), room);
        put(buf, area, area.x, area.y, &name, th.name(t.kind(id)).add_modifier(Modifier::BOLD));
        put_right(buf, area, area.right(), area.y, &total, bold);

        if t.kind(id) == Kind::Dir {
            put(buf, area, area.x, area.y + 1, &fit(&about_folder(app, id), area.width as usize), th.dim());
            let map = Rect { y: area.y + 3, height: area.height - 3, ..area };
            return self.folder_map(buf, map, app, th, hover, id);
        }
        let facts = about_file(app, id, (area.width as usize).saturating_sub(12));
        for ((label, fact), y) in facts.iter().zip(area.y + 2..) {
            put(buf, area, area.x, y, label, th.dim());
            put(buf, area, area.x + 12, y, fact, Style::new());
        }
        // The rest: the file among its neighbors.
        let top = area.y + 3 + facts.len() as u16;
        if area.bottom() > top + 6 {
            let folder = t.parent(id);
            let name = fit(&printable(t.name(folder)), room);
            put(buf, area, area.x, top, &name, th.name(Kind::Dir).add_modifier(Modifier::BOLD));
            put_right(buf, area, area.right(), top, &size(app.size(folder)), th.dim());
            let map = Rect { y: top + 1, height: area.bottom() - top - 1, ..area };
            self.folder_map(buf, map, app, th, hover, folder);
        }
    }

    // Treemap of folder `id` over a line naming the tile under the mouse. The selected entry stays
    // highlighted if it is in there.
    fn folder_map(
        &mut self,
        buf: &mut Buffer,
        area: Rect,
        app: &mut App,
        th: Theme,
        hover: Option<Hit>,
        id: NodeId,
    ) {
        let t = Arc::clone(&app.tree);
        let map = Rect { height: area.height - 2, ..area };
        let key = (app.version, Tab::Folders, id, app.unit, map.width, map.height);
        if self.map.as_ref().is_none_or(|m| m.0 != key) {
            // Nested tiles differ from their parent only in shade, which needs true color to show.
            let levels = if th.depth == Depth::True { 3 } else { 1 };
            self.map = Some((key, treemap::layout(&t, id, app.unit, map.width, map.height * 2, levels)));
        }
        let tiles = &self.map.as_ref().unwrap().1;
        let hot = match hover {
            Some(Hit::Tile(n)) => Some(n),
            _ => None,
        };
        // On the Changed tab color tells growth, not rank.
        let changes: Option<Vec<f64>> = (app.tab == Tab::Changed).then(|| {
            tiles
                .iter()
                .map(|tile| {
                    let Some(n) = tile.node else { return 0.0 };
                    let now = app.tree.subtree_total(n);
                    match app.size_then(n) {
                        Some(was) => (now as f64 - was as f64) / now.max(was).max(1) as f64,
                        None => (now >= MIN_SIZE) as u8 as f64,
                    }
                })
                .collect()
        });
        let colors = |i: usize, tile: &Tile, hover: bool| match &changes {
            Some(c) => th.growth(c[i], tile.ranks.len().saturating_sub(1), hover),
            None => th.tile(&tile.ranks, hover),
        };
        let lit = app.selected().filter(|&s| s != id);
        let look =
            MapLook { hot: hot.or(lit), label: &|n| printable(t.name(n)), hit: &Hit::Tile, color: &colors };
        draw_map(buf, map, &mut app.hits, tiles, look, th);
        let line = match hot {
            Some(n) => {
                let sz = size(app.size(n));
                let full = printable(&path(&*t, n));
                let rel = full
                    .strip_prefix(&printable(&path(&*t, id)))
                    .unwrap_or(&full)
                    .trim_start_matches('/')
                    .to_string();
                put_right(buf, area, area.right(), area.bottom() - 1, &sz, Style::new());
                fit(&rel, (area.width as usize).saturating_sub(sz.width() + 2))
            }
            None if tiles.is_empty() => "Nothing here takes up space".into(),
            None => "Point at a tile for its name, click to go there".into(),
        };
        put(buf, area, area.x, area.bottom() - 1, &line, if hot.is_some() { Style::new() } else { th.dim() });
    }

    // The selected type's biggest files, above a map of all types.
    pub(super) fn type_side(
        &mut self,
        buf: &mut Buffer,
        area: Rect,
        app: &mut App,
        th: Theme,
        hover: Option<Hit>,
    ) {
        let Some(i) = app.selected_type() else { return };
        let t = Arc::clone(&app.tree);
        let (bytes, files, top) = {
            let ty = &app.types()[i];
            (ty.bytes, ty.files, ty.top.clone())
        };
        let name = type_name(&app.types()[i].ext);
        let bold = Style::new().add_modifier(Modifier::BOLD);
        put(buf, area, area.x, area.y, &name, bold);
        put_right(buf, area, area.right(), area.y, &size(bytes), bold);
        let facts = format!(
            "{} files · {} of this folder · biggest:",
            count(files),
            percent(bytes, app.size(app.dir()))
        );
        put(buf, area, area.x, area.y + 1, &fit(&facts, area.width as usize), th.dim());
        let shown = top.len().min(if area.height >= 26 { 8 } else { 3 });
        for (n, &id) in top[..shown].iter().enumerate() {
            let y = area.y + 2 + n as u16;
            let sz = size(app.size(id));
            put_right(buf, area, area.x + 10, y, &sz, th.dim());
            let style = if hover == Some(Hit::Tile(id)) { th.accent() } else { th.name(Kind::File) };
            let x = put(
                buf,
                area,
                area.x + 12,
                y,
                &fit(&printable(t.name(id)), (area.width as usize).saturating_sub(12)),
                style,
            );
            let left = (area.right().saturating_sub(x) as usize).saturating_sub(2);
            if left >= 6 {
                put(buf, area, x + 2, y, &fit_path(&printable(app.place(id).as_bytes()), left), th.dim());
            }
            app.hits.push((Rect { y, height: 1, ..area }, Hit::Tile(id)));
        }
        let top = area.y + 3 + shown as u16;
        let map = Rect { y: top, height: area.bottom().saturating_sub(top), ..area };
        let key = (app.version, Tab::Types, app.dir(), app.unit, map.width, map.height);
        if self.map.as_ref().is_none_or(|m| m.0 != key) {
            let items = app.types().iter().enumerate().map(|(i, ty)| (ty.bytes, i as u32)).collect();
            self.map = Some((key, treemap::flat(items, map.width, map.height * 2)));
        }
        let hot = match hover {
            Some(Hit::Type(n)) => n,
            _ => i,
        };
        let names: Vec<String> = app.types().iter().map(|ty| type_name(&ty.ext)).collect();
        let look = MapLook {
            hot: Some(hot as u32),
            label: &|n| names[n as usize].clone(),
            hit: &|n| Hit::Type(n as usize),
            color: &|_, tile, hover| th.tile(&tile.ranks, hover),
        };
        draw_map(buf, map, &mut app.hits, &self.map.as_ref().unwrap().1, look, th);
    }
}

fn place_or_here(place: String) -> String {
    if place.is_empty() {
        "this folder".into()
    } else {
        printable(place.as_bytes())
    }
}

// An entry that no longer exists, on the Changed tab.
fn gone(buf: &mut Buffer, area: Rect, app: &App, th: Theme) {
    let (Some(p), Some(past)) = (app.selected_change().and_then(|c| c.past), app.past()) else { return };
    let width = area.width as usize;
    let crossed_out = th.dim().add_modifier(Modifier::BOLD | Modifier::CROSSED_OUT);
    put(buf, area, area.x, area.y, &fit(&printable(past.name(p)), width), crossed_out);
    put(buf, area, area.x, area.y + 2, &format!("Gone. It took {}", size(past.size(p))), Style::new());
    let place = format!("in {}", place_or_here(app.past_place(p)));
    put(buf, area, area.x, area.y + 3, &fit_path(&place, width), th.dim());
}

fn moved_from(app: &App, id: NodeId) -> Option<u32> {
    app.selected_change().filter(|c| c.node == Some(id))?.moved_from
}

// Where an entry was before it moved.
fn past_path(app: &App, entry: Option<u32>) -> String {
    let (Some(p), Some(past)) = (entry, app.past()) else { return String::new() };
    printable(past.path(p, 0).as_os_str().as_encoded_bytes())
}

fn about_folder(app: &App, id: NodeId) -> String {
    let moved_from = moved_from(app, id);
    let share = match (app.tab, app.size_then(id)) {
        _ if moved_from.is_some() => format!(" · moved from {}", past_path(app, moved_from)),
        (Tab::Changed, Some(was)) => format!(" · was {}", size(was)),
        (Tab::Changed, None) => " · new".into(),
        _ if id == app.dir() => String::new(),
        _ => format!(" · {} of this folder", percent(app.size(id), app.size(app.dir()))),
    };
    let touched = if app.tab == Tab::Old { app.last_change(id) } else { app.tree.mtime(id) };
    format!("{}{share} · changed {}", items(app.items(id)), ago(touched, unix_now()))
}

fn about_file(app: &App, id: NodeId, width: usize) -> Vec<(&'static str, String)> {
    let t = &app.tree;
    let links = match t.nlink(id) {
        0 | 1 => "none".to_string(),
        2 => "1 other name shares this data".into(),
        n => format!("{} other names share this data", n - 1),
    };
    let mut facts = vec![
        ("In", fit_path(&place_or_here(app.place(id)), width)),
        ("On disk", size(t.subtree_total(id))),
        ("File size", size(t.own_size(id))),
        ("Modified", format!("{}, {}", date(t.mtime(id)), ago(t.mtime(id), unix_now()))),
        ("Hardlinks", links),
    ];
    let moved_from = moved_from(app, id);
    if moved_from.is_some() {
        facts.insert(1, ("Moved from", fit_path(&past_path(app, moved_from), width)));
    }
    facts
}

// The copies in a group: which one stays, and where the others are.
pub(super) fn group(buf: &mut Buffer, area: Rect, app: &mut App, g: usize, th: Theme, hover: Option<Hit>) {
    let t = Arc::clone(&app.tree);
    let files = app.group(g).files.clone();
    let bold = Style::new().add_modifier(Modifier::BOLD);
    put(buf, area, area.x, area.y, &format!("{} identical files", files.len()), bold);
    put_right(buf, area, area.right(), area.y, &format!("{} to gain", size(wasted(&t, app.group(g)))), bold);
    put(buf, area, area.x, area.y + 1, "space marks all but the oldest; enter lets you choose", th.dim());
    let page = area.height.saturating_sub(4) as usize;
    for (i, &f) in files.iter().take(page).enumerate() {
        let y = area.y + 3 + i as u16;
        let line = Rect { y, height: 1, ..area };
        let marked = app.marked(f).is_some();
        if marked {
            put(buf, line, area.x, y, "●", th.warn());
        } else if i == 0 {
            put(buf, line, area.x, y, "✓", Style::new().fg(th.shrank()));
        }
        let path = [app.place(f), String::from_utf8_lossy(t.name(f)).into_owned()].join("/");
        let room = (area.width as usize).saturating_sub(14);
        let style = if hover == Some(Hit::Tile(f)) {
            th.accent()
        } else if marked {
            th.dim()
        } else {
            Style::new()
        };
        put(
            buf,
            line,
            area.x + 2,
            y,
            &fit_path(printable(path.as_bytes()).trim_start_matches('/'), room),
            style,
        );
        put_right(buf, line, area.right(), y, &date(t.mtime(f)), th.dim());
        app.hits.push((line, Hit::Tile(f)));
    }
    if files.len() > page {
        put(buf, area, area.x + 2, area.bottom() - 1, &format!("and {} more", files.len() - page), th.dim());
    }
}
