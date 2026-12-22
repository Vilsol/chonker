//! The interactive browser: the terminal, and the work behind each screen.

mod app;
mod cleanup;
mod text;
mod theme;
mod treemap;
mod view;

use crate::cli::Args;
use anyhow::Result;
use app::{Action, App, Unit};
use chonker_core::cache_store::{read_header, write_cache, MmapStore};
use chonker_core::engines::{scan_path_from, Scan};
use chonker_core::memtree::MemTree;
use chonker_core::meta::ROOT_ID;
use chonker_core::sqlite_store::SqliteStore;
use chonker_core::{cache, dupes, history, unix_now, Progress};
use cleanup::How;
use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::{backend::CrosstermBackend, Terminal};
use std::io::{stdout, IsTerminal};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Once};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use terminal_colorsaurus::{theme_mode, QueryOptions, ThemeMode};
use theme::{Background, Theme};

static RESTORE: Once = Once::new();

fn restore_terminal() {
    RESTORE.call_once(|| {
        let _ = disable_raw_mode();
        let _ = execute!(stdout(), DisableMouseCapture, LeaveAlternateScreen, crossterm::cursor::Show);
    });
}

struct TermGuard;
impl Drop for TermGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

type Term = Terminal<CrosstermBackend<std::io::Stdout>>;

// Run `work` on its own thread behind the scan screen. Quitting there ends the program.
fn wait_for<T: Send + 'static>(
    term: &mut Term,
    th: Theme,
    path: &str,
    loading: bool,
    work: impl FnOnce(&Progress) -> Result<T> + Send + 'static,
) -> Result<T> {
    let progress = Arc::new(Progress::default());
    let worker = {
        let p = Arc::clone(&progress);
        std::thread::spawn(move || work(&p))
    };
    let start = Instant::now();
    while !worker.is_finished() {
        let status = view::ScanStatus {
            path,
            loading,
            stage: progress.stage(),
            fraction: progress.fraction(),
            items: progress.items.load(Relaxed),
            bytes: progress.bytes.load(Relaxed),
            elapsed: start.elapsed().as_secs_f64(),
        };
        // Nothing flashes up for work that finishes at once.
        if start.elapsed() > Duration::from_millis(80) {
            term.draw(|f| view::draw_scan(f, &status, th))?;
        }
        if event::poll(Duration::from_millis(40))? {
            if let Event::Key(k) = event::read()? {
                if k.code == KeyCode::Char('q')
                    || (k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL))
                {
                    restore_terminal();
                    std::process::exit(130);
                }
            }
        }
    }
    worker.join().unwrap_or_else(|_| anyhow::bail!("scan thread panicked"))
}

struct Scanned {
    tree: Arc<MemTree>,
    /// When it was scanned.
    at: i64,
    /// Paths that could not be read.
    skipped: usize,
    /// Saves it for next time, unless it came from there.
    saver: Option<JoinHandle<()>>,
}

fn scan(term: &mut Term, th: Theme, args: &Args) -> Result<Scanned> {
    let path = args.resolved_path();
    let cache_db = cache::cache_path(&path, args.cross_mounts);
    let (opts, no_index) = (args.scan_opts(), args.no_index);
    let shown = path.display().to_string();
    let db = cache_db.clone();
    let Scan { tree, fs, engine, skipped } = wait_for(term, th, &shown, false, move |progress| {
        let prev = if !no_index && read_header(&db).is_some_and(|h| h.reusable) {
            MmapStore::open(&db).ok()
        } else {
            None
        };
        Ok(scan_path_from(&path, &opts, prev.as_ref(), Some(progress), None)?)
    })?;
    let tree = Arc::new(tree);
    let scanned_at = unix_now();
    let saver = (!no_index).then(|| {
        let tree = Arc::clone(&tree);
        std::thread::spawn(move || {
            std::fs::create_dir_all(cache::cache_dir()).ok();
            let _ = write_cache(&tree, &cache_db, &fs.to_string(), engine, tree.scan_dev, None);
            if let Some(dir) = history::dir() {
                let _ = history::store(&dir, &history::Past::of(&tree, scanned_at));
            }
        })
    });
    Ok(Scanned { tree, at: scanned_at, skipped: skipped.len(), saver })
}

fn first_tree(term: &mut Term, th: Theme, args: &Args) -> Result<Scanned> {
    let saved =
        |term: &mut Term, shown: &str, scanned_at: i64, load: Box<dyn FnOnce() -> Result<MemTree> + Send>| {
            wait_for(term, th, shown, true, move |_| load()).map(|t| Scanned {
                tree: Arc::new(t),
                at: scanned_at,
                skipped: 0,
                saver: None,
            })
        };
    if let Some(p) = args.open.clone() {
        return saved(
            term,
            &p.display().to_string(),
            SqliteStore::scanned_at(&p)?,
            Box::new(move || Ok(MemTree::load_index(&p)?)),
        );
    }
    let path = args.resolved_path();
    let cache_db = cache::cache_path(&path, args.cross_mounts);
    if !args.force && !args.no_index && cache::is_fresh(&cache_db, &path, args.ttl()) {
        // An unreadable cache just means scanning.
        let scanned_at = read_header(&cache_db).map_or(0, |h| h.scanned_at);
        if let Ok(t) = saved(
            term,
            &path.display().to_string(),
            scanned_at,
            Box::new(move || Ok(MemTree::load_chonk(&cache_db)?)),
        ) {
            return Ok(t);
        }
    }
    scan(term, th, args)
}

// Delete what's marked, behind a progress screen, and show what became of it.
fn clean(term: &mut Term, th: Theme, app: &mut App, how: How) -> Result<()> {
    let ids = app.review.as_ref().map_or(vec![], |r| r.rows.clone());
    let copies = app.copies().0;
    let (total, progress) = (ids.len(), Arc::new(cleanup::Progress::default()));
    let worker = {
        let (tree, progress) = (Arc::clone(&app.tree), Arc::clone(&progress));
        std::thread::spawn(move || {
            // First, so that a crash can't leave a saved scan claiming to be fresh.
            cache::expire_covering(&cleanup::path_of(&tree, ROOT_ID));
            cleanup::run(&tree, &ids, how, &copies, &progress)
        })
    };
    let start = Instant::now();
    while !worker.is_finished() {
        let title = if how == How::Trash { "Moving to the trash" } else { "Deleting" };
        if start.elapsed() > Duration::from_millis(80) {
            let done = progress.done.load(Relaxed);
            let stop =
                if progress.stop.load(Relaxed) { "stopping after this one" } else { "stop after this one" };
            term.draw(|f| {
                view::draw_working(
                    f,
                    title,
                    &format!("{done} of {total}"),
                    done as f64 / total.max(1) as f64,
                    stop,
                    th,
                )
            })?;
        }
        if event::poll(Duration::from_millis(40))? {
            // Quitting half-way through a folder would be worse than waiting for it.
            if let Event::Key(k) = event::read()? {
                if matches!(k.code, KeyCode::Esc | KeyCode::Char('q' | 'c')) {
                    progress.stop.store(true, Relaxed);
                }
            }
        }
    }
    let outcome = worker.join().map_err(|_| anyhow::anyhow!("deleting failed unexpectedly"))?;
    app.cleaned(how, outcome);
    Ok(())
}

// Read the open folder's possible duplicates to find the real ones.
fn find_duplicates(term: &mut Term, th: Theme, app: &mut App) -> Result<()> {
    let candidates = app.candidates();
    let progress = Arc::new(dupes::Progress::default());
    let worker = {
        let (tree, progress) = (Arc::clone(&app.tree), Arc::clone(&progress));
        std::thread::spawn(move || {
            dupes::compare(&tree, candidates, |id| cleanup::path_of(&tree, id), &progress)
        })
    };
    let start = Instant::now();
    while !worker.is_finished() {
        let (done, total) = (progress.done.load(Relaxed), progress.total.load(Relaxed));
        let state = if total == 0 {
            "taking samples".into()
        } else {
            format!("{} of {}", text::size(done), text::size(total))
        };
        // Nothing flashes up for work that is done in a moment.
        if start.elapsed() > Duration::from_millis(300) {
            term.draw(|f| {
                view::draw_working(
                    f,
                    "Comparing files",
                    &state,
                    done as f64 / total.max(1) as f64,
                    "stop",
                    th,
                )
            })?;
        }
        if event::poll(Duration::from_millis(60))? {
            if let Event::Key(k) = event::read()? {
                if matches!(k.code, KeyCode::Esc | KeyCode::Char('q' | 'c')) {
                    progress.stop.store(true, Relaxed);
                }
            }
        }
    }
    match worker.join().map_err(|_| anyhow::anyhow!("comparing failed unexpectedly"))? {
        Some(groups) => app.set_groups(groups),
        None => app.notice = Some("Stopped comparing".into()),
    }
    Ok(())
}

pub fn run(args: &Args) -> Result<std::process::ExitCode> {
    let detected = if args.light || args.dark {
        None
    } else {
        let mut options = QueryOptions::default();
        options.timeout = Duration::from_millis(100);
        match theme_mode(options) {
            Ok(ThemeMode::Light) => Some(Background::Light),
            Ok(ThemeMode::Dark) => Some(Background::Dark),
            Err(_) => None,
        }
    };
    let th = Theme {
        depth: theme::detect_depth(args.no_color, stdout().is_terminal()),
        bg: theme::resolve_background(args.light, args.dark, detected),
    };

    let given = args.compare.as_deref().map(history::Past::from_saved).transpose()?.map(Arc::new);

    enable_raw_mode()?;
    let _guard = TermGuard;
    execute!(stdout(), EnterAlternateScreen, EnableMouseCapture)?;
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        prev(info);
    }));
    let mut term = Terminal::new(CrosstermBackend::new(stdout()))?;

    let Scanned { tree, at: scanned_at, skipped, mut saver } = first_tree(&mut term, th, args)?;
    let mut app = App::new(tree, if args.apparent { Unit::Apparent } else { Unit::Alloc });
    app.scanned_at = scanned_at;
    if given.is_some() {
        app.show(app::Tab::Changed);
    }
    app.load_history(given);
    app.refresh();
    app.warn_skipped(skipped);
    if args.open.is_some() {
        app.locked = Some("This is a saved scan, so nothing can be deleted from here");
    }
    let mut view = view::View::default();
    loop {
        let saving = saver.as_ref().is_some_and(|s| !s.is_finished());
        term.draw(|f| view.draw(f, &mut app, th, saving.then_some("saving for next time…")))?;
        // Nothing moves on its own except the saving note.
        if saving && !event::poll(Duration::from_millis(200))? {
            continue;
        }
        app.handle(event::read()?);
        // Mouse motion arrives in floods: take all that's queued before drawing again.
        while app.action.is_none() && event::poll(Duration::ZERO)? {
            app.handle(event::read()?);
        }
        match app.action.take() {
            Some(Action::Quit) => break,
            Some(Action::Compare) if app.locked.is_some() => {
                app.notice = Some("This is a saved scan, so there are no files to compare".into())
            }
            Some(Action::Compare) => find_duplicates(&mut term, th, &mut app)?,
            Some(Action::Clean(how)) => {
                // The saver holds the tree, and would write what is about to be deleted.
                if let Some(s) = saver.take() {
                    let _ = s.join();
                }
                clean(&mut term, th, &mut app, how)?;
            }
            Some(Action::Rescan) if args.open.is_none() => {
                if let Some(s) = saver.take() {
                    let _ = s.join();
                }
                let new = scan(&mut term, th, args)?;
                app.replace_tree(new.tree, new.at);
                app.warn_skipped(new.skipped);
                saver = new.saver;
            }
            _ => {}
        }
    }
    restore_terminal();
    if let Some(s) = saver {
        let _ = s.join();
    }
    Ok(std::process::ExitCode::SUCCESS)
}
