//! Draws a treemap.

use crate::tui::app::Hit;
use crate::tui::text::{count, fit, size};
use crate::tui::theme::Theme;
use crate::tui::treemap::{Area, Tile};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthStr;

/// What a treemap's tiles say and how they look, by their `node`.
pub(super) struct MapLook<'a> {
    /// The highlighted one.
    pub hot: Option<u32>,
    pub label: &'a dyn Fn(u32) -> String,
    pub hit: &'a dyn Fn(u32) -> Hit,
    /// Given a tile's position in the list, the tile, and whether it is highlighted.
    pub color: &'a dyn Fn(usize, &Tile, bool) -> Color,
}

// Tiles live on half-cells: paint those first, then turn each pair into one character cell.
pub(super) fn draw_map(
    buf: &mut Buffer,
    area: Rect,
    hits: &mut Vec<(Rect, Hit)>,
    tiles: &[Tile],
    look: MapLook,
    th: Theme,
) {
    let (w, h) = (area.width as usize, area.height as usize * 2);
    let mut px: Vec<Option<Color>> = vec![None; w * h];
    // One half-cell of gap to the right and below, unless that would erase the tile.
    let solid = |a: Area| (a.w - (a.w > 1) as u16, a.h - (a.h > 1) as u16);
    for (i, t) in tiles.iter().enumerate() {
        let color = (look.color)(i, t, look.hot.is_some() && t.node == look.hot);
        let (tw, tht) = solid(t.area);
        for y in t.area.y..t.area.y + tht {
            for x in t.area.x..t.area.x + tw {
                px[y as usize * w + x as usize] = Some(color);
            }
        }
    }
    for y in 0..h / 2 {
        for x in 0..w {
            let (s, style) = match (px[2 * y * w + x], px[(2 * y + 1) * w + x]) {
                (None, None) => continue,
                (Some(a), Some(b)) if a == b && a == Color::Reset => ("█", Style::new()),
                (Some(a), Some(b)) if a == b => (" ", Style::new().bg(a)),
                (Some(a), Some(b)) => ("▀", Style::new().fg(a).bg(b)),
                (Some(a), None) => ("▀", Style::new().fg(a)),
                (None, Some(b)) => ("▄", Style::new().fg(b)),
            };
            buf.set_string(area.x + x as u16, area.y + y as u16, s, style);
        }
    }
    for t in tiles {
        let (tw, tht) = solid(t.area);
        let (top, bottom) = (t.area.y.div_ceil(2), (t.area.y + tht) / 2); // whole text rows inside
        let screen = Rect {
            x: area.x + t.area.x,
            y: area.y + t.area.y / 2,
            width: tw,
            height: (t.area.y + tht).div_ceil(2) - t.area.y / 2,
        };
        if let Some(n) = t.node {
            hits.push((screen, (look.hit)(n)));
        }
        if tw < 5 || bottom <= top {
            continue;
        }
        let room = tw as usize - 2;
        let name = match t.node {
            Some(n) => (look.label)(n),
            None => Some(format!("{} more", count(t.pooled as u64)))
                .filter(|s| s.width() <= room)
                .unwrap_or_else(|| format!("+{}", count(t.pooled as u64))),
        };
        let bold = if t.ranks.len() == 1 { Modifier::BOLD } else { Modifier::empty() };
        // Drawn over the fill: keep each cell's background.
        let y = area.y + top;
        let end = buf.set_stringn(screen.x + 1, y, fit(&name, room), room, th.on_tile().add_modifier(bold)).0;
        let sz = size(t.size);
        if t.header_only {
            if (end + 2 + sz.width() as u16) < screen.right() {
                buf.set_string(screen.right() - 1 - sz.width() as u16, y, &sz, th.on_tile());
            }
        } else if bottom - top >= 2 && sz.width() <= room {
            buf.set_string(screen.x + 1, y + 1, &sz, th.on_tile());
        }
    }
}
