//! Screens shown while something runs.

use super::{bar, put, put_right};
use crate::tui::text::{fit, items, printable, size};
use crate::tui::theme::Theme;
use chonker_core::Stage;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::Frame;

pub struct ScanStatus<'a> {
    pub path: &'a str,
    pub loading: bool, // reading a saved scan rather than the disk
    pub stage: Stage,
    pub fraction: Option<f64>,
    pub items: u64,
    pub bytes: u64,
    pub elapsed: f64,
}

pub fn draw_scan(f: &mut Frame, s: &ScanStatus, th: Theme) {
    const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    let area = f.area();
    let buf = f.buffer_mut();
    let w = 56.min(area.width);
    let card = Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + area.height.saturating_sub(9) / 2,
        width: w,
        height: area.height.min(9),
    }
    .intersection(area);
    let spin = SPIN[(s.elapsed * 12.0) as usize % SPIN.len()];
    put(buf, card, card.x, card.y, " chonker ", th.badge());
    put(
        buf,
        card,
        card.x + 10,
        card.y,
        &fit(&printable(s.path.as_bytes()), w.saturating_sub(18) as usize),
        Style::new().add_modifier(Modifier::BOLD),
    );
    put_right(buf, card, card.right(), card.y, &format!("{:.1}s", s.elapsed), th.dim());
    if s.loading {
        put(buf, card, card.x, card.y + 2, spin, th.accent());
        put(buf, card, card.x + 2, card.y + 2, "Opening the last scan", Style::new());
        return;
    }
    let steps = [
        (Stage::Listing, "Listing folders", items(s.items)),
        (Stage::Sizes, "Reading sizes", if s.bytes > 0 { size(s.bytes) } else { String::new() }),
        (Stage::Tree, "Adding it up", String::new()),
    ];
    for (i, (stage, label, detail)) in steps.iter().enumerate() {
        let y = card.y + 2 + i as u16;
        let (mark, mark_style, style) = if *stage < s.stage {
            ("✓", th.accent(), th.dim())
        } else if *stage == s.stage {
            (spin, th.accent(), Style::new())
        } else {
            ("·", th.dim(), th.dim())
        };
        put(buf, card, card.x, y, mark, mark_style);
        put(buf, card, card.x + 2, y, label, style);
        put_right(buf, card, card.right(), y, detail, style);
    }
    // Listing is most of the work; an unknown share shows no bar rather than an invented one.
    let done = match (s.stage, s.fraction) {
        (Stage::Listing, Some(p)) => Some(p * 0.65),
        (Stage::Sizes, Some(p)) => Some(0.65 + p * 0.25),
        (Stage::Tree, _) => Some(0.95),
        _ => None,
    };
    if let Some(p) = done {
        bar(buf, card, card.x, card.y + 6, w, p, th);
    }
    put(buf, card, card.x, card.y + 8, "q", th.accent());
    put(buf, card, card.x + 2, card.y + 8, "cancel", th.dim());
}

/// Behind long work that can be stopped: how far it is.
pub fn draw_working(f: &mut Frame, title: &str, state: &str, frac: f64, stop: &str, th: Theme) {
    let area = f.area();
    let buf = f.buffer_mut();
    let w = 56.min(area.width);
    let card = Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + area.height.saturating_sub(5) / 2,
        width: w,
        height: 5,
    }
    .intersection(area);
    put(buf, card, card.x, card.y, title, Style::new().add_modifier(Modifier::BOLD));
    put_right(buf, card, card.right(), card.y, state, th.dim());
    bar(buf, card, card.x, card.y + 2, w, frac, th);
    let end = put(buf, card, card.x, card.y + 4, "esc", th.accent());
    put(buf, card, end + 1, card.y + 4, stop, th.dim());
}
