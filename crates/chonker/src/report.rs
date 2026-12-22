//! Prints what `--timings` measured.

use crate::cli::TimingFmt;
use chonker_core::Timings;
use std::time::Duration;

fn json_str(v: &str) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(v.len() + 2);
    s.push('"');
    for c in v.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            '\n' => s.push_str("\\n"),
            '\r' => s.push_str("\\r"),
            '\t' => s.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(s, "\\u{:04x}", c as u32);
            }
            c => s.push(c),
        }
    }
    s.push('"');
    s
}

pub fn render(
    t: &Timings,
    wall: Duration,
    fmt: TimingFmt,
    target: &str,
    w: &mut impl std::io::Write,
) -> std::io::Result<()> {
    let entries = t.entries();
    // scan/total covers whatever the engine timed on its own; counting both would count twice.
    let has_walk =
        entries.iter().any(|(l, _)| *l == "scan/walk" || l.starts_with("ext4/") || l.starts_with("btrfs/"));
    let is_parent = |label: &str| label == "scan/total" && has_walk;
    let leaf_total: Duration = entries.iter().filter(|(l, _)| !is_parent(l)).map(|(_, d)| *d).sum();
    let total_ms = leaf_total.as_secs_f64() * 1e3;
    match fmt {
        TimingFmt::Table => {
            writeln!(w, "{:<18} {:>8} {:>5}", "phase", "ms", "%")?;
            for (label, d) in &entries {
                let ms = d.as_secs_f64() * 1e3;
                if is_parent(label) {
                    writeln!(w, "{label:<18} {ms:8.1}   (parent)")?;
                } else {
                    let pct = if total_ms > 0.0 { ms / total_ms * 100.0 } else { 0.0 };
                    writeln!(w, "{label:<18} {ms:8.1} {pct:5.1}")?;
                }
            }
            writeln!(w, "{:<18} {:8.1}", "total (phases)", total_ms)?;
            writeln!(w, "{:<18} {:8.1}", "wall", wall.as_secs_f64() * 1e3)?;
        }
        TimingFmt::Json => {
            let phases: Vec<String> = entries
                .iter()
                .map(|(l, d)| {
                    format!(
                        "{{\"label\":{},\"ms\":{:.1},\"leaf\":{}}}",
                        json_str(l),
                        d.as_secs_f64() * 1e3,
                        !is_parent(l)
                    )
                })
                .collect();
            writeln!(
                w,
                "{{\"target\":{},\"profile\":\"scan\",\"wall_ms\":{:.1},\
                 \"total_phases_ms\":{total_ms:.1},\"phases\":[{}]}}",
                json_str(target),
                wall.as_secs_f64() * 1e3,
                phases.join(",")
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json_of(t: &Timings) -> String {
        let mut buf = Vec::new();
        render(t, Duration::from_millis(100), TimingFmt::Json, "/x", &mut buf).unwrap();
        String::from_utf8(buf).unwrap()
    }

    #[test]
    fn vfs_path_excludes_scan_total_parent() {
        let t = Timings::default();
        t.record("scan/walk", Duration::from_millis(40));
        t.record("scan/finish", Duration::from_millis(10));
        t.record("scan/total", Duration::from_millis(51));
        let j = json_of(&t);
        assert!(j.contains("\"label\":\"scan/total\",\"ms\":51.0,\"leaf\":false"));
        assert!(j.contains("\"total_phases_ms\":50.0"), "got {j}");
    }

    #[test]
    fn no_subphases_counts_scan_total_as_leaf() {
        let t = Timings::default();
        t.record("scan/total", Duration::from_millis(80));
        t.record("index/insert", Duration::from_millis(20));
        let j = json_of(&t);
        assert!(j.contains("\"label\":\"scan/total\",\"ms\":80.0,\"leaf\":true"), "got {j}");
        assert!(j.contains("\"total_phases_ms\":100.0"), "got {j}");
    }

    #[test]
    fn ext4_subphases_make_scan_total_parent() {
        let t = Timings::default();
        t.record("ext4/read-dir", Duration::from_millis(30));
        t.record("ext4/read-inode", Duration::from_millis(60));
        t.record("scan/total", Duration::from_millis(91));
        let j = json_of(&t);
        assert!(j.contains("\"label\":\"scan/total\",\"ms\":91.0,\"leaf\":false"), "got {j}");
        assert!(j.contains("\"total_phases_ms\":90.0"), "got {j}");
    }
}
