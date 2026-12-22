//! Colors, for every kind of terminal.

use chonker_core::meta::Kind;
use ratatui::style::{Color, Modifier, Style};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Depth {
    True,
    C256,
    C16,
    Mono,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Background {
    Dark,
    Light,
}

/// Every color the UI uses. Text and the screen background stay the terminal's own.
#[derive(Clone, Copy)]
pub struct Theme {
    pub depth: Depth,
    pub bg: Background,
}

type Rgb = (u8, u8, u8);

// Treemap hues (OKLCH degrees) by size rank. Lightness and chroma are shared so no tile shouts;
// yellows are left out because they turn to mud at the lightness white labels need.
const HUES: [f64; 7] = [285.0, 245.0, 195.0, 160.0, 45.0, 10.0, 325.0];
const TILES_16: [Color; 6] =
    [Color::Magenta, Color::Blue, Color::Cyan, Color::Green, Color::Yellow, Color::Red];

impl Theme {
    fn pick(self, dark: Rgb, light: Rgb, c16: Color) -> Color {
        self.rgb(if self.bg == Background::Dark { dark } else { light }, c16)
    }
    fn rgb(self, (r, g, b): Rgb, c16: Color) -> Color {
        match self.depth {
            Depth::True => Color::Rgb(r, g, b),
            Depth::C256 => Color::Indexed(to_256((r, g, b))),
            Depth::C16 => c16,
            Depth::Mono => Color::Reset,
        }
    }

    pub fn dim(self) -> Style {
        if self.depth == Depth::Mono {
            return Style::new().add_modifier(Modifier::DIM);
        }
        Style::new().fg(self.pick((127, 132, 156), (108, 111, 133), Color::DarkGray))
    }
    /// Quiet structure: rules, bar tracks.
    pub fn faint(self) -> Color {
        self.pick((52, 54, 72), (214, 217, 226), Color::DarkGray)
    }
    pub fn accent(self) -> Style {
        Style::new()
            .fg(self.pick((180, 160, 250), (114, 66, 214), Color::Magenta))
            .add_modifier(Modifier::BOLD)
    }
    /// Marked for deletion, and failures.
    pub fn warn(self) -> Style {
        Style::new().fg(self.pick((250, 150, 160), (200, 30, 70), Color::Red)).add_modifier(Modifier::BOLD)
    }
    pub fn badge(self) -> Style {
        if self.depth == Depth::Mono {
            return Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD);
        }
        let ink = if self.bg == Background::Dark {
            self.rgb((24, 22, 38), Color::Black)
        } else {
            self.rgb((255, 255, 255), Color::White)
        };
        self.accent().bg(ink).add_modifier(Modifier::REVERSED)
    }
    pub fn selected(self) -> Style {
        match self.depth {
            Depth::Mono | Depth::C16 => Style::new().add_modifier(Modifier::REVERSED),
            _ => Style::new()
                .bg(self.pick((49, 50, 72), (228, 226, 244), Color::Reset))
                .add_modifier(Modifier::BOLD),
        }
    }
    pub fn name(self, kind: Kind) -> Style {
        match kind {
            Kind::Dir => Style::new().fg(self.pick((137, 180, 250), (30, 84, 214), Color::Blue)),
            Kind::Symlink => Style::new().fg(self.pick((130, 205, 205), (10, 120, 130), Color::Cyan)),
            Kind::Other => self.dim(),
            Kind::File => Style::new(),
        }
    }

    /// Color at `x` (0..=1) along the size gradient, cool to warm.
    pub fn gradient(self, x: f64) -> Color {
        let stops: [Rgb; 3] = if self.bg == Background::Dark {
            [(116, 160, 250), (186, 140, 247), (245, 140, 190)]
        } else {
            [(40, 100, 225), (130, 70, 215), (205, 50, 130)]
        };
        let p = x.clamp(0.0, 1.0) * 2.0;
        let i = (p as usize).min(1);
        let mix = |a: u8, b: u8| (a as f64 + (b as f64 - a as f64) * (p - i as f64)).round() as u8;
        let (a, b) = (stops[i], stops[i + 1]);
        self.rgb(
            (mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2)),
            if x > 0.6 { Color::Magenta } else { Color::Blue },
        )
    }

    /// Fill for a treemap tile. `ranks` are the size ranks from the outermost tile inward: the first
    /// sets the hue, deeper ones drift from it and get lighter. Empty means a pooled "more" tile.
    pub fn tile(self, ranks: &[usize], hover: bool) -> Color {
        let dark = self.bg == Background::Dark;
        let level = ranks.len().saturating_sub(1);
        let drift: f64 = ranks.iter().skip(1).map(|r| [0.0, -22.0, 22.0, -44.0, 44.0][r % 5]).sum();
        let mut l = if dark { 0.40 + 0.045 * level as f64 } else { 0.88 - 0.05 * level as f64 };
        if hover {
            l += if dark { 0.16 } else { -0.14 };
        }
        let (c, h) = ranks
            .first()
            .map_or((0.012, 285.0), |r| (if dark { 0.1 } else { 0.07 }, HUES[r % HUES.len()] + drift));
        let c16 = match ranks {
            _ if hover => Color::White,
            [] => Color::DarkGray,
            _ => TILES_16[ranks.iter().map(|r| r + 1).sum::<usize>() % 6],
        };
        self.rgb(oklch(l, c, h), c16)
    }
    pub fn grew(self) -> Color {
        self.pick((245, 150, 140), (200, 60, 40), Color::Red)
    }
    pub fn shrank(self) -> Color {
        self.pick((120, 205, 160), (20, 130, 80), Color::Green)
    }
    /// Fill for a tile by how its size changed: -1 (gone) to 1 (new), 0 unchanged.
    pub fn growth(self, change: f64, level: usize, hover: bool) -> Color {
        let dark = self.bg == Background::Dark;
        let mut l = if dark { 0.36 + 0.04 * level as f64 } else { 0.88 - 0.05 * level as f64 };
        if hover {
            l += if dark { 0.16 } else { -0.14 };
        }
        let strength = change.abs().sqrt();
        let (h, c16) = if change > 0.0 { (25.0, Color::Red) } else { (160.0, Color::Green) };
        let c16 = if hover {
            Color::White
        } else if strength < 0.1 {
            Color::DarkGray
        } else {
            c16
        };
        self.rgb(oklch(l, 0.008 + if dark { 0.105 } else { 0.08 } * strength, h), c16)
    }
    pub fn on_tile(self) -> Style {
        match self.depth {
            Depth::Mono => Style::new().add_modifier(Modifier::REVERSED),
            Depth::C16 => Style::new().fg(Color::Black),
            _ => Style::new().fg(self.pick((240, 240, 250), (32, 32, 48), Color::Black)),
        }
    }
}

fn oklch(l: f64, c: f64, h: f64) -> Rgb {
    let (a, b) = (c * h.to_radians().cos(), c * h.to_radians().sin());
    let lms = [
        l + 0.3963377774 * a + 0.2158037573 * b,
        l - 0.1055613458 * a - 0.0638541728 * b,
        l - 0.0894841775 * a - 1.2914855480 * b,
    ]
    .map(|v| v * v * v);
    let rgb = [
        4.0767416621 * lms[0] - 3.3077115913 * lms[1] + 0.2309699292 * lms[2],
        -1.2684380046 * lms[0] + 2.6097574011 * lms[1] - 0.3413193965 * lms[2],
        -0.0041960863 * lms[0] - 0.7034186147 * lms[1] + 1.7076147010 * lms[2],
    ];
    let [r, g, b] = rgb.map(|v: f64| {
        let v = v.clamp(0.0, 1.0);
        ((if v <= 0.0031308 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }) * 255.0).round() as u8
    });
    (r, g, b)
}

// Nearest of xterm's 6x6x6 cube and 24 greys.
fn to_256((r, g, b): Rgb) -> u8 {
    const LEVELS: [i32; 6] = [0, 95, 135, 175, 215, 255];
    let near = |v: u8| (0..6).min_by_key(|&i| (LEVELS[i] - v as i32).abs()).unwrap();
    let dist = |x: i32, y: i32, z: i32| (x - r as i32).pow(2) + (y - g as i32).pow(2) + (z - b as i32).pow(2);
    let (i, j, k) = (near(r), near(g), near(b));
    let grey = (((r as i32 + g as i32 + b as i32) / 3 - 8).max(0) / 10).min(23);
    let v = 8 + 10 * grey;
    if dist(v, v, v) < dist(LEVELS[i], LEVELS[j], LEVELS[k]) {
        232 + grey as u8
    } else {
        (16 + 36 * i + 6 * j + k) as u8
    }
}

/// What was asked for, else what was detected, else dark.
pub fn resolve_background(light: bool, dark: bool, detected: Option<Background>) -> Background {
    if light {
        Background::Light
    } else if dark {
        Background::Dark
    } else {
        detected.unwrap_or(Background::Dark)
    }
}

// `colorterm` and `term` are the environment variables.
fn depth(colorterm: Option<&str>, term: Option<&str>, no_color: bool, is_tty: bool) -> Depth {
    if no_color || !is_tty {
        return Depth::Mono;
    }
    if matches!(colorterm, Some("truecolor") | Some("24bit")) {
        return Depth::True;
    }
    if term.is_some_and(|t| t.contains("256color")) {
        return Depth::C256;
    }
    Depth::C16
}

pub fn detect_depth(no_color_flag: bool, is_tty: bool) -> Depth {
    let no_color = no_color_flag || std::env::var_os("NO_COLOR").is_some();
    depth(std::env::var("COLORTERM").ok().as_deref(), std::env::var("TERM").ok().as_deref(), no_color, is_tty)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_depth_and_background() {
        assert_eq!(depth(Some("truecolor"), None, false, true), Depth::True);
        assert_eq!(depth(None, Some("xterm-256color"), false, true), Depth::C256);
        assert_eq!(depth(None, Some("xterm"), false, true), Depth::C16);
        assert_eq!(depth(Some("truecolor"), None, true, true), Depth::Mono);
        assert_eq!(depth(Some("truecolor"), None, false, false), Depth::Mono);
        assert_eq!(resolve_background(true, false, Some(Background::Dark)), Background::Light);
        assert_eq!(resolve_background(false, false, Some(Background::Light)), Background::Light);
        assert_eq!(resolve_background(false, false, None), Background::Dark);
    }

    #[test]
    fn converts_colors() {
        assert_eq!(oklch(1.0, 0.0, 0.0), (255, 255, 255));
        assert_eq!(oklch(0.0, 0.0, 0.0), (0, 0, 0));
        assert_eq!(to_256((255, 0, 0)), 196);
        assert_eq!(to_256((128, 128, 128)), 244);
    }

    // WCAG contrast of the label color on every tile shade.
    #[test]
    fn tile_labels_are_readable() {
        let lum = |c: Color| {
            let Color::Rgb(r, g, b) = c else { panic!("true color expected") };
            let f = |v: u8| {
                let v = v as f64 / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b)
        };
        for bg in [Background::Dark, Background::Light] {
            let th = Theme { depth: Depth::True, bg };
            for (change, level) in (-10..=10).flat_map(|c| (0..3).map(move |l| (c as f64 / 10.0, l))) {
                let (a, b) = (lum(th.growth(change, level, false)), lum(th.on_tile().fg.unwrap()));
                assert!((a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5, "{bg:?} growth {change} {level}");
            }
            let deep = (0..7).flat_map(|a| (0..5).flat_map(move |b| (0..5).map(move |c| vec![a, b, c])));
            for ranks in deep.flat_map(|r| [r[..1].to_vec(), r[..2].to_vec(), r]).chain([vec![]]) {
                let (a, b) = (lum(th.tile(&ranks, false)), lum(th.on_tile().fg.unwrap()));
                let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(contrast >= 4.5, "{bg:?} {ranks:?}: {contrast:.1}");
            }
        }
    }
}
