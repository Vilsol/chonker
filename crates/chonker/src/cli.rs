use chonker_core::engines::ScanOpts;
use clap::Parser;
use std::path::PathBuf;

const MODES: &str = "\
At a terminal, chonker opens an interactive browser. When its output goes elsewhere, or with --save or
one of the printing options, it prints the sizes of what is directly inside PATH, largest first.";

/// Show what takes up disk space
#[derive(Parser, Debug)]
#[command(name = "chonker", version, after_help = MODES)]
pub struct Args {
    /// Folder to scan [default: the current one]
    pub path: Option<PathBuf>,

    /// Also scan other filesystems mounted below PATH
    #[arg(short = 'x', long, help_heading = "Scanning")]
    pub cross_mounts: bool,
    /// Worker threads; up to 8 times as many wait for the disk [default: one per core]
    #[arg(short = 'j', long, value_name = "N", help_heading = "Scanning")]
    pub threads: Option<usize>,
    /// Scan even if there is a recent cached scan; listings of unchanged folders are still reused
    #[arg(long, help_heading = "Scanning")]
    pub force: bool,
    /// Scan from scratch: neither read nor write the cache
    #[arg(long, help_heading = "Scanning")]
    pub no_index: bool,
    /// Accept a cached scan up to this old [env: CHONKER_CACHE_TTL] [default: 86400, one day]
    #[arg(long, value_name = "SECONDS", help_heading = "Scanning")]
    pub cache_ttl: Option<u64>,

    /// Show file sizes rather than the disk space they take
    #[arg(long)]
    pub apparent: bool,

    /// Print, even at a terminal
    #[arg(short = 'p', long, help_heading = "Printing")]
    pub print: bool,
    /// Print this many levels of folders; 0 for just the total [default: 1]
    #[arg(short = 'd', long, value_name = "N", help_heading = "Printing")]
    pub depth: Option<u32>,
    /// Print exact byte counts
    #[arg(short = 'b', long, help_heading = "Printing")]
    pub bytes: bool,
    /// Print only the total; much faster if PATH is the top of a filesystem
    #[arg(long, help_heading = "Printing")]
    pub total: bool,
    /// Also print to stderr how long each part of the scan took
    #[arg(
        long,
        value_name = "FORMAT",
        num_args(0..=1),
        require_equals = true,
        default_missing_value = "table",
        value_enum,
        help_heading = "Printing"
    )]
    pub timings: Option<TimingFmt>,

    /// Save the scan to FILE, an SQLite database
    #[arg(long, value_name = "FILE", help_heading = "Saved scans")]
    pub save: Option<PathBuf>,
    /// Show a saved scan instead of scanning
    #[arg(long, value_name = "FILE", help_heading = "Saved scans")]
    pub open: Option<PathBuf>,
    /// Show what changed since a saved scan; the browser also remembers earlier scans by itself
    #[arg(long, value_name = "FILE", conflicts_with_all = ["total", "open"], help_heading = "Saved scans")]
    pub compare: Option<PathBuf>,

    /// Open the browser even when printing would be the default
    #[arg(long, conflicts_with = "print", help_heading = "Browser")]
    pub tui: bool,
    /// Use no colors; so does setting NO_COLOR
    #[arg(long, help_heading = "Browser")]
    pub no_color: bool,
    /// Use the colors for light backgrounds
    #[arg(long, help_heading = "Browser")]
    pub light: bool,
    /// Use the colors for dark backgrounds
    #[arg(long, help_heading = "Browser")]
    pub dark: bool,
}

#[derive(Clone, Copy, Debug, clap::ValueEnum, PartialEq, Eq)]
pub enum TimingFmt {
    Table,
    Json,
}

impl Args {
    /// The browser is the default at a terminal, unless a flag only makes sense for printed output.
    pub fn wants_tui(&self, at_terminal: bool) -> bool {
        let printed = self.print
            || self.total
            || self.bytes
            || self.depth.is_some()
            || self.save.is_some()
            || self.timings.is_some();
        self.tui || at_terminal && !printed
    }
    pub fn resolved_path(&self) -> PathBuf {
        self.path.clone().unwrap_or_else(|| PathBuf::from("."))
    }
    pub fn ttl(&self) -> u64 {
        self.cache_ttl
            .or_else(|| std::env::var("CHONKER_CACHE_TTL").ok().and_then(|s| s.parse().ok()))
            .unwrap_or(86_400)
    }
    pub fn scan_opts(&self) -> ScanOpts {
        ScanOpts {
            one_file_system: !self.cross_mounts,
            threads: self.threads.unwrap_or_else(|| ScanOpts::default().threads),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_is_the_default_only_at_a_terminal() {
        let tui = |args: &str, at_terminal| {
            Args::parse_from(format!("chonker {args}").split_whitespace()).wants_tui(at_terminal)
        };
        for args in [
            "",
            "/",
            "/ --force",
            "--open x.db",
            "/ --compare x.db",
            "--apparent",
            "-x -j 4 --no-index",
            "--light",
        ] {
            assert!(tui(args, true), "{args}");
            assert!(!tui(args, false), "{args} piped");
        }
        for args in [
            "-p",
            "--total /",
            "-b",
            "-d 1",
            "/ --force --save x.db",
            "--timings",
            "--timings /",
            "--timings=json /",
        ] {
            assert!(!tui(args, true), "{args}");
        }
        assert!(tui("--tui -b", true) && tui("--tui", false), "asking for it wins");
        assert!(Args::try_parse_from(["chonker", "--tui", "-p"]).is_err());
    }
}
