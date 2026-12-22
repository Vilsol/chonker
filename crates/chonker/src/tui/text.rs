//! Turning numbers, dates and names into short text.

use chonker_core::insight::Ext;
use chonker_core::unix_now;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Bytes in the largest unit that keeps the number at least 1, split so the unit can be dimmed.
pub fn size_parts(bytes: u64) -> (String, &'static str) {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let (mut v, mut i) = (bytes as f64, 0);
    while v >= 999.95 && i + 1 < UNITS.len() {
        v /= 1024.0;
        i += 1;
    }
    (if i == 0 { format!("{bytes}") } else { format!("{v:.1}") }, UNITS[i])
}

pub fn size(bytes: u64) -> String {
    let (n, u) = size_parts(bytes);
    format!("{n} {u}")
}

pub fn signed(delta: i64) -> String {
    format!("{}{}", if delta < 0 { "-" } else { "+" }, size(delta.unsigned_abs()))
}

pub fn count(n: u64) -> String {
    match n {
        0..=9_999 => n.to_string(),
        10_000..=999_949 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

/// "1 item", "2 items", "3.4k items".
pub fn items(n: u64) -> String {
    format!("{} item{}", count(n), if n == 1 { "" } else { "s" })
}

pub fn percent(part: u64, whole: u64) -> String {
    if part == 0 || whole == 0 {
        return "0%".into();
    }
    let p = part as f64 / whole as f64 * 100.0;
    if p < 1.0 {
        "<1%".into()
    } else {
        format!("{p:.0}%")
    }
}

/// An extension as shown to people.
pub fn type_name(ext: &Ext) -> String {
    let s: String = ext.iter().take_while(|&&b| b != 0).map(|&b| b as char).collect();
    if s.is_empty() {
        "no extension".into()
    } else {
        format!(".{s}")
    }
}

// What a file type is, in a word.
pub fn category(ext: &str) -> &'static str {
    match ext.trim_start_matches('.') {
        "mkv" | "mp4" | "avi" | "mov" | "webm" | "m4v" | "wmv" | "flv" | "mpg" | "mpeg" => "video",
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "avif" | "bmp" | "tif" | "tiff" | "svg"
        | "ico" | "raw" | "cr2" | "nef" | "dng" | "psd" | "xcf" | "kra" => "image",
        "mp3" | "flac" | "ogg" | "opus" | "wav" | "m4a" | "aac" | "wma" => "audio",
        "zip" | "gz" | "xz" | "zst" | "bz2" | "7z" | "rar" | "tar" | "tgz" | "lz4" | "br" | "jar" | "whl"
        | "deb" | "rpm" | "nar" | "crate" | "pack" => "archive",
        "iso" | "img" | "qcow2" | "vmdk" | "vdi" | "vhd" | "vhdx" | "ova" | "squashfs" | "appimage" => {
            "disk image"
        }
        "gguf" | "safetensors" | "onnx" | "pt" | "pth" | "ckpt" => "AI model",
        "db" | "sqlite" | "sqlite3" | "ldb" | "mdb" | "parquet" | "duckdb" | "sst" | "chonk" | "wal" => {
            "database"
        }
        "so" | "dll" | "a" | "o" | "rlib" | "rmeta" | "exe" | "lib" | "bin" | "node" | "wasm" | "dylib"
        | "pdb" | "dwo" | "elf" | "obj" | "pyc" | "class" => "compiled",
        "rs" | "go" | "py" | "js" | "ts" | "jsx" | "tsx" | "mjs" | "cjs" | "c" | "h" | "cc" | "cpp"
        | "hpp" | "java" | "kt" | "swift" | "lua" | "rb" | "php" | "cs" | "nix" | "sh" | "css" | "scss"
        | "html" | "vue" | "svelte" | "sql" | "zig" => "code",
        "pdf" | "doc" | "docx" | "odt" | "xls" | "xlsx" | "ppt" | "pptx" | "epub" | "md" | "txt" | "rst"
        | "tex" => "document",
        "json" | "jsonl" | "yaml" | "yml" | "toml" | "xml" | "csv" | "tsv" | "map" | "lock" | "drv" => "data",
        "log" => "log",
        "ttf" | "otf" | "woff" | "woff2" => "font",
        "pak" | "vpk" | "bundle" | "assets" | "ucas" | "utoc" | "unity3d" | "bank" | "ggpk" | "wad"
        | "bsa" | "ba2" => "game data",
        _ => "",
    }
}

fn local(secs: i64) -> libc::tm {
    // SAFETY: `localtime_r` only reads the time and writes the `tm` it is given.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&secs, &mut tm);
        tm
    }
}

pub fn date(secs: i64) -> String {
    let tm = local(secs);
    format!("{:04}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday)
}

// Local date and time, as short as it can be without being ambiguous.
pub fn when(secs: i64) -> String {
    let (tm, today, yesterday) = (local(secs), local(unix_now()), local(unix_now() - 86_400));
    let clock = format!("{:02}:{:02}", tm.tm_hour, tm.tm_min);
    let same = |d: libc::tm| (tm.tm_year, tm.tm_yday) == (d.tm_year, d.tm_yday);
    if same(today) {
        return format!("today {clock}");
    }
    if same(yesterday) {
        return format!("yesterday {clock}");
    }
    format!("{} {clock}", date(secs))
}

pub fn ago(secs: i64, now: i64) -> String {
    let d = now - secs;
    let (n, unit) = match d {
        i64::MIN..=59 => return "just now".into(),
        60..=3_599 => (d / 60, "minute"),
        3_600..=86_399 => (d / 3_600, "hour"),
        86_400..=2_591_999 => (d / 86_400, "day"),
        2_592_000..=31_535_999 => (d / 2_592_000, "month"),
        _ => (d / 31_536_000, "year"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

/// A name safe to print: lossy UTF-8, with control characters (escape codes!) neutralized.
pub fn printable(name: &[u8]) -> String {
    String::from_utf8_lossy(name).chars().map(|c| if c.is_control() { '\u{FFFD}' } else { c }).collect()
}

/// Cut to `width` columns, ending in `…` if anything was dropped.
pub fn fit(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 1;
    for c in s.chars() {
        used += c.width().unwrap_or(0);
        if used > width {
            break;
        }
        out.push(c);
    }
    if width > 0 {
        out.push('…');
    }
    out
}

/// Like `fit`, but keeps the end: for paths, where the last folders say the most.
pub fn fit_end(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    let mut out: Vec<char> = Vec::new();
    let mut used = 1;
    for c in s.chars().rev() {
        used += c.width().unwrap_or(0);
        if used > width {
            break;
        }
        out.push(c);
    }
    if width > 0 {
        out.push('…');
    }
    out.into_iter().rev().collect()
}

/// Cut the middle out of a path, keeping its first folder (which project?) and its end.
pub fn fit_path(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    match s.split_once('/') {
        Some((first, rest)) if first.width() + 5 <= width => {
            format!("{first}/{}", fit_end(rest, width - first.width() - 1))
        }
        _ => fit(s, width),
    }
}

/// Cut the middle out of a name, keeping its extension.
pub fn fit_name(s: &str, width: usize) -> String {
    if s.width() <= width || width < 12 {
        return fit(s, width);
    }
    let end = fit_end(s, width / 3 + 1);
    format!("{}{end}", fit(s, width - end.width() + 1).trim_end_matches('…'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(
            [0, 999, 1023, 1024, 1 << 30, 1023 << 20].map(size),
            ["0 B", "999 B", "1.0 KiB", "1.0 KiB", "1.0 GiB", "1.0 GiB"]
        );
        assert_eq!([9_999, 10_000, 999_949, 999_950].map(count), ["9999", "10.0k", "999.9k", "1.0M"]);
        assert_eq!([43_200, 951_825_600, -43_200].map(date), ["1970-01-01", "2000-02-29", "1969-12-31"]); // noon UTC: same day almost anywhere
        assert_eq!(
            [ago(100, 130), ago(0, 7200), ago(0, 86_400), ago(0, 800 * 86_400)],
            ["just now", "2 hours ago", "1 day ago", "2 years ago"]
        );
        assert_eq!(
            [fit("hello", 5), fit("hello", 4), fit("你好", 3), fit("x", 0)],
            ["hello", "hel…", "你…", ""]
        );
        assert_eq!(
            [fit_end("a/b/cd", 6), fit_end("a/b/cd", 4), fit_end("x", 0)],
            ["a/b/cd", "/cd", ""].map(|s| if s == "/cd" { "…/cd".into() } else { s.to_string() })
        );
        assert_eq!(
            [fit_path("proj/a/b/c/d", 9), fit_path("proj/x", 9), fit_path("a-long-first/b", 9)],
            ["proj/…c/d", "proj/x", "a-long-f…"]
        );
        assert_eq!(
            [fit_name("pack-1234567890.pack", 12), fit_name("abc", 12), fit_name("abcdefgh", 5)],
            ["pack-12…pack", "abc", "abcd…"]
        );
        assert_eq!([percent(1, 1000), percent(1, 2), percent(0, 5)], ["<1%", "50%", "0%"]);
    }
}
