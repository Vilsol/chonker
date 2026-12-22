mod cli;
mod output;
mod report;
mod tui;

use anyhow::Result;
use chonker_core::cache_store::{read_header, write_cache, MmapStore};
use chonker_core::engines::{scan_path_from, total};
use chonker_core::sqlite_store::{write_index, SqliteStore};
use chonker_core::store::Store;
use chonker_core::{cache, history, timed, Timings};
use clap::Parser;
use std::io::{BufWriter, IsTerminal, Write};
use std::process::ExitCode;

#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> ExitCode {
    run().unwrap_or_else(|e| {
        eprintln!("chonker: {e:#}");
        ExitCode::FAILURE
    })
}

fn run() -> Result<ExitCode> {
    let args = cli::Args::parse();
    let at_terminal = std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && std::env::var_os("TERM").is_some_and(|t| t != "dumb");
    if args.wants_tui(at_terminal) {
        return tui::run(&args);
    }
    let timings = args.timings.map(|_| Timings::default());
    let start = std::time::Instant::now();
    let code = print(&args, timings.as_ref());
    if let (Some(t), Some(format)) = (&timings, args.timings) {
        let target = args.resolved_path().display().to_string();
        let _ = report::render(t, start.elapsed(), format, &target, &mut std::io::stderr());
    }
    code
}

fn print(args: &cli::Args, timings: Option<&Timings>) -> Result<ExitCode> {
    let mut out = BufWriter::new(std::io::stdout().lock());

    if let Some(db) = &args.open {
        let s = timed(timings, "load_index", || SqliteStore::open(db))?;
        print_tree(&s, args, timings, &mut out)?;
        return Ok(ExitCode::SUCCESS);
    }

    let path = args.resolved_path();
    if args.total {
        let (bytes, skipped) = total(&path)?;
        writeln!(out, "{}", if args.bytes { bytes.to_string() } else { output::human(bytes) })?;
        return Ok(report_skipped(skipped));
    }

    let cache_db = cache::cache_path(&path, args.cross_mounts);
    let may_reuse = !args.force && !args.no_index && args.compare.is_none() && args.save.is_none();
    if may_reuse && cache::is_fresh(&cache_db, &path, args.ttl()) {
        if let Ok(s) = timed(timings, "cache_load", || MmapStore::open(&cache_db)) {
            print_tree(&s, args, timings, &mut out)?;
            return Ok(ExitCode::SUCCESS);
        }
    }

    // Even a stale cache (or one bypassed by --force) saves re-reading the dirs that haven't changed.
    let prev = if !args.no_index && read_header(&cache_db).is_some_and(|h| h.reusable) {
        timed(timings, "cache/open", || MmapStore::open(&cache_db)).ok()
    } else {
        None
    };
    let past = args.compare.as_deref().map(history::Past::from_saved).transpose()?;
    let opts = args.scan_opts();
    let scan = timed(timings, "scan/total", || scan_path_from(&path, &opts, prev.as_ref(), None, timings))?;
    match &past {
        Some(past) => timed(timings, "render", || -> Result<()> {
            output::render_changes(&scan.tree, past, args.bytes, &mut out)?;
            Ok(out.flush()?)
        })?,
        None => print_tree(&scan.tree, args, timings, &mut out)?,
    }

    // The cache and --save both only read the finished tree, so write them side by side.
    let (fs, dev) = (scan.fs.to_string(), scan.tree.scan_dev);
    std::thread::scope(|s| {
        if !args.no_index {
            s.spawn(|| {
                let _ = std::fs::create_dir_all(cache::cache_dir());
                let _ = write_cache(&scan.tree, &cache_db, &fs, scan.engine, dev, timings);
                if let Some(dir) = history::dir() {
                    let _ = history::store(&dir, &history::Past::of(&scan.tree, chonker_core::unix_now()));
                }
            });
        }
        match &args.save {
            Some(save) => write_index(&scan.tree, save, &fs, scan.engine, dev, timings),
            None => Ok(()),
        }
    })?;
    Ok(report_skipped(scan.skipped.len()))
}

fn report_skipped(paths: usize) -> ExitCode {
    if paths == 0 {
        return ExitCode::SUCCESS;
    }
    eprintln!("chonker: skipped {paths} unreadable path(s)");
    ExitCode::FAILURE
}

fn print_tree(
    s: &impl Store,
    args: &cli::Args,
    timings: Option<&Timings>,
    out: &mut impl Write,
) -> Result<()> {
    timed(timings, "render", || {
        output::render(s, args.depth, args.apparent, args.bytes, out)?;
        Ok(out.flush()?)
    })
}
