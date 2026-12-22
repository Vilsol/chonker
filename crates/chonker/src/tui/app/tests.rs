use super::{Tab, *};
use crate::tui::text::type_name;
use chonker_core::memtree::MemTreeBuilder;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use KeyCode::*;

fn tree(extra: bool) -> Arc<MemTree> {
    let mut b = MemTreeBuilder::new(b"/r".to_vec(), 9);
    if extra {
        b.add(ROOT_ID, "new", Kind::File, 9, 9, 1, 1, 1, 0, 0, 0);
    }
    b.add(ROOT_ID, "Big", Kind::File, 2, 9, 1, 300, 300, 5, 0, 0);
    let d = b.add(ROOT_ID, "dir", Kind::Dir, 3, 9, 1, 0, 0, 9, 0, 0);
    b.add(d, "inner", Kind::File, 4, 9, 1, 500, 50, 0, 0, 0);
    b.add(d, "other", Kind::File, 6, 9, 1, 5, 5, 0, 0, 0);
    b.add(ROOT_ID, "small", Kind::File, 5, 9, 1, 100, 100, 7, 0, 0);
    Arc::new(b.finish())
}
// With the first row selected, not the whole folder.
fn app() -> App {
    let mut a = App::new(tree(false), Unit::Alloc);
    press(&mut a, &[KeyCode::Down]);
    a
}
fn press(a: &mut App, codes: &[KeyCode]) {
    for &c in codes {
        a.handle(Event::Key(KeyEvent::new(c, KeyModifiers::NONE)));
    }
}
fn names(a: &App) -> Vec<String> {
    a.rows().iter().map(|&r| String::from_utf8_lossy(a.tree.name(r)).into()).collect()
}
fn selected(a: &App) -> String {
    names(a)[a.sel().unwrap()].clone()
}
#[test]
fn sorts_every_way_and_keeps_the_selection() {
    let mut a = app();
    assert_eq!(names(&a), ["Big", "small", "dir"]);
    press(&mut a, &[Down]);
    for (key, want) in [
        ('n', ["Big", "dir", "small"]),
        ('n', ["small", "dir", "Big"]),
        ('c', ["dir", "Big", "small"]),
        ('m', ["dir", "small", "Big"]),
        ('s', ["Big", "small", "dir"]),
        ('a', ["dir", "Big", "small"]),
    ] {
        press(&mut a, &[Char(key)]);
        assert_eq!(names(&a), want, "after {key}");
        assert_eq!(selected(&a), "small");
    }
}

#[test]
fn opens_and_leaves_folders() {
    let mut a = app();
    press(&mut a, &[Enter]); // a file: nothing to open
    assert_eq!(a.dir(), ROOT_ID);
    press(&mut a, &[End, Right]);
    assert_eq!(names(&a), ["inner", "other"]);
    assert_eq!(a.trail().len(), 2);
    press(&mut a, &[Left]);
    assert_eq!((a.dir(), selected(&a).as_str()), (ROOT_ID, "dir"));
    press(&mut a, &[Left, Backspace]);
    assert_eq!(a.dir(), ROOT_ID);
}

#[test]
fn filter_ignores_case_and_q_types() {
    let mut a = app();
    press(&mut a, &[Char('/'), Char('b'), Char('I')]);
    assert_eq!(names(&a), ["Big"]);
    press(&mut a, &[Char('q')]);
    assert!(a.action.is_none() && a.rows().is_empty() && a.selected().is_none());
    press(&mut a, &[Down, Up, End, Enter, Enter]); // nothing selected: no panic
    press(&mut a, &[Esc]);
    assert_eq!(a.rows().len(), 3);
    press(&mut a, &[Char('q')]);
    assert_eq!(a.action, Some(Action::Quit));
}

#[test]
fn mouse_selects_opens_and_jumps() {
    let mut a = app();
    let dir = a.rows()[2];
    let inner = a.tree.children(dir)[0];
    let cell = |x| Rect { x, y: 0, width: 1, height: 1 };
    let hits = vec![
        (cell(0), Hit::Row(2)),
        (cell(1), Hit::Tile(inner)),
        (cell(2), Hit::Crumb(ROOT_ID)),
        (cell(3), Hit::Column(Sort::Name)),
    ];
    let click = |a: &mut App, column| {
        a.hits = hits.clone();
        a.handle(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row: 0,
            modifiers: KeyModifiers::NONE,
        }));
    };
    click(&mut a, 0);
    assert_eq!((a.sel(), a.dir()), (Some(2), ROOT_ID));
    click(&mut a, 0);
    assert_eq!(a.dir(), dir, "a second click opens");
    a.go(ROOT_ID, None);
    click(&mut a, 1);
    assert_eq!((a.dir(), a.selected()), (dir, Some(inner)));
    click(&mut a, 2);
    assert_eq!((a.dir(), a.selected()), (ROOT_ID, Some(dir)));
    click(&mut a, 3);
    assert_eq!(a.sort, Sort::Name);
}

#[test]
fn scrolling_keeps_the_selection_visible() {
    let mut b = MemTreeBuilder::new(b"/r".to_vec(), 9);
    for i in 0..100u64 {
        b.add(ROOT_ID, format!("{i}"), Kind::File, i + 2, 9, 1, 1, 1000 - i, 0, 0, 0);
    }
    let mut a = App::new(Arc::new(b.finish()), Unit::Alloc);
    a.set_page(10);
    for keys in [&[End][..], &[PageUp, Up], &[Home], &[PageDown, PageDown, Down], &[Char('n')]] {
        press(&mut a, keys);
        assert!(
            (a.scroll()..a.scroll() + 10).contains(&a.sel().unwrap_or(0)),
            "{} {:?}",
            a.scroll(),
            a.sel()
        );
    }
    press(&mut a, &[End]);
    assert_eq!(a.scroll(), 90, "no blank rows at the end");
}

#[test]
fn the_folder_itself_can_be_selected() {
    let mut a = App::new(tree(false), Unit::Alloc);
    assert_eq!((a.selected(), a.sel()), (Some(ROOT_ID), None), "starts on the whole root");
    press(&mut a, &[Up, Left, PageUp]);
    assert_eq!(a.selected(), Some(ROOT_ID));
    press(&mut a, &[Char('n'), Char('a'), Char('a'), Char('s')]);
    assert_eq!(a.selected(), Some(ROOT_ID), "sorting keeps it");
    press(&mut a, &[Down]);
    assert_eq!(selected(&a), "Big", "down goes to the first row");
    press(&mut a, &[Down, Up, Up]);
    assert_eq!(a.selected(), Some(ROOT_ID), "up from the first row comes back");
    press(&mut a, &[Enter]);
    assert_eq!(selected(&a), "Big");
    press(&mut a, &[End, Enter, Home]);
    assert_eq!(
        (a.dir(), a.selected()),
        (a.rows().first().map(|&r| a.tree.parent(r)).unwrap(), Some(a.dir()))
    );
    a.replace_tree(tree(true), 0);
    assert_eq!((a.tree.name(a.dir()), a.selected()), (&b"dir"[..], Some(a.dir())), "a rescan keeps it");
    press(&mut a, &[Char('/'), Char('o')]);
    assert_eq!(selected(&a), "other", "filtering moves to the first match");
}

#[test]
fn marks_never_nest_and_survive_a_rescan() {
    let mut a = app();
    let dir = a.rows()[2];
    press(&mut a, &[End, Right, Char(' ')]); // dir/inner
    assert_eq!(
        (a.marks().len(), a.freed().bytes, a.sel()),
        (1, 50, Some(1)),
        "marking moves on to the next row"
    );
    press(&mut a, &[Left, Char(' ')]);
    assert_eq!(
        (a.marks(), a.freed().bytes),
        (&[dir][..], 55),
        "the folder replaces what was marked inside it"
    );
    press(&mut a, &[End, Right, Char(' ')]);
    assert!(a.notice.as_ref().unwrap().contains("part of a marked folder"));
    assert_eq!(a.marked(a.rows()[0]), Some(false));
    a.replace_tree(tree(true), 0);
    assert_eq!(a.marks().iter().map(|&m| a.tree.name(m)).collect::<Vec<_>>(), [b"dir"]);
    press(&mut a, &[Home, Char(' ')]);
    assert!(a.marks().is_empty(), "unmarks the open folder itself");
    press(&mut a, &[Left, Home, Char(' ')]);
    assert!(a.notice.is_some() && a.marks().is_empty(), "but never the scan's root");
    a.locked = Some("no");
    press(&mut a, &[Down, Char(' '), Char('d')]);
    assert!(a.marks().is_empty() && a.review.is_none());
}

#[test]
fn deleting_forever_takes_the_whole_word() {
    let mut a = app();
    press(&mut a, &[Char('d')]);
    assert_eq!(a.review.as_ref().unwrap().rows.len(), 1);
    press(&mut a, &[Esc]);
    assert!(a.review.is_none() && a.marks().is_empty(), "leaving undoes the implied mark");
    press(&mut a, &[Char(' '), Char('d'), Char('p'), Enter]);
    for c in "delet".chars() {
        press(&mut a, &[Char(c), Enter]);
    }
    assert_eq!(a.action, None);
    press(&mut a, &[Char('q'), Enter, Backspace, Char('e'), Enter]);
    assert_eq!(a.action.take(), Some(Action::Clean(How::Forever)));
    press(&mut a, &[Esc]);
    assert_eq!(a.marks().len(), 1, "asked-for marks stay");
    press(&mut a, &[Char('d'), Char('m')]);
    assert_eq!(a.action, Some(Action::Clean(How::Trash)));
}

#[test]
fn typing_the_confirmation_out_of_place_does_nothing() {
    for start in [&[][..], &[Down], &[Char(' ')], &[Char('d')], &[Char('2')], &[Char('3')]] {
        let mut a = app();
        press(&mut a, start);
        for c in CONFIRM.chars() {
            press(&mut a, &[Char(c)]);
        }
        press(&mut a, &[Enter]);
        assert_eq!(a.action, None, "after {start:?}");
    }
}

#[test]
fn cleaned_updates_the_lists_and_keeps_failures() {
    let mut a = app();
    let [big, small, dir] = a.rows().try_into().unwrap();
    press(&mut a, &[Home, Down, Char(' '), Char(' '), Char('d')]);
    a.cleaned(How::Forever, vec![(big, Ok(())), (small, Err("busy".into()))]);
    assert_eq!(names(&a), ["small", "dir"]);
    assert_eq!((a.size(ROOT_ID), a.marks()), (155, &[small][..]));
    assert_eq!(a.review.as_ref().unwrap().errors[&small], "busy");
    assert!(a.notice.as_ref().unwrap().starts_with("Deleted 1 item, freeing 300 B. 1 item couldn't"));
    press(&mut a, &[Esc, Char('u'), End, Right, Home, Char(' '), Char('2')]);
    a.cleaned(How::Trash, vec![(dir, Ok(()))]);
    assert_eq!(
        (a.dir(), names(&a), a.marks().len()),
        (ROOT_ID, vec!["small".to_string()], 0),
        "leaves a deleted folder"
    );
    press(&mut a, &[Char('1')]);
    assert_eq!(names(&a), ["small"]);
}

#[test]
fn compares_with_earlier_scans() {
    const M: u64 = 1 << 20;
    let build = |grown: bool| {
        let mut b = MemTreeBuilder::new(b"/r".to_vec(), 9);
        let d = b.add(ROOT_ID, "dir", Kind::Dir, 2, 9, 1, 0, 0, 0, 0, 0);
        b.add(d, "log", Kind::File, 3, 9, 1, 0, if grown { 50 * M } else { 10 * M }, 0, 0, 0);
        b.add(d, "steady", Kind::File, 4, 9, 1, 0, 70 * M, 0, 0, 0);
        if !grown {
            b.add(d, "gone", Kind::File, 5, 9, 1, 0, 20 * M, 0, 0, 0);
        }
        b.finish()
    };
    let mut a = App::new(Arc::new(build(true)), Unit::Alloc);
    a.scanned_at = 1_000_000;
    press(&mut a, &[Char('5')]);
    assert!(a.rows().is_empty() && a.base().is_none(), "no history yet");
    let at = |t, grown| Base::Given(Arc::new(Past::of(&build(grown), t)));
    a.set_bases(vec![at(900_000, false), at(800_000, false), at(990_000, true)], false);
    assert_eq!(a.base(), Some((900_000, true, true)), "yesterday, not an hour ago");
    press(&mut a, &[Char('1'), Char('5')]);
    let rows = |a: &App| {
        a.rows()
            .iter()
            .map(|&r| (String::from_utf8_lossy(a.row_name(r)).to_string(), a.change(r).delta / M as i64))
            .collect::<Vec<_>>()
    };
    assert_eq!(rows(&a), [("log".into(), 40), ("gone".into(), -20)]);
    assert_eq!((a.found_total(), a.size_then(a.selected().unwrap())), (20 * M as i64, Some(10 * M)));
    press(&mut a, &[Down]);
    assert_eq!(
        (a.selected(), a.past_place(a.selected_change().unwrap().past.unwrap())),
        (None, "dir".into())
    );
    press(&mut a, &[Char(' ')]);
    assert!(a.notice.is_some() && a.marks().is_empty());
    press(&mut a, &[Enter]);
    assert_eq!((a.tab, a.tree.name(a.dir())), (Tab::Folders, &b"dir"[..]), "shows where it was");
    press(&mut a, &[Char('5')]);
    assert_eq!(rows(&a).len(), 2, "works inside a folder too");
    press(&mut a, &[Char('>')]);
    assert!(rows(&a).is_empty() && a.base() == Some((990_000, true, false)));
    press(&mut a, &[Char('>'), Char('<'), Char('<'), Char('<')]);
    assert_eq!(a.base(), Some((800_000, false, true)));
}

#[test]
fn duplicates_keep_one_copy() {
    const M: u64 = 1 << 20;
    let mut b = MemTreeBuilder::new(b"/r".to_vec(), 9);
    let d = b.add(ROOT_ID, "dir", Kind::Dir, 2, 9, 1, 0, 0, 0, 0, 0);
    let mut file = |p, n: &str, ino, mtime| b.add(p, n, Kind::File, ino, 9, 1, 5 * M, 5 * M, mtime, 0, 0);
    let (new, old, mid) = (file(ROOT_ID, "new", 3, 30), file(d, "old", 4, 10), file(d, "mid", 5, 20));
    let (x, y) = (file(ROOT_ID, "x", 6, 1), file(ROOT_ID, "y", 7, 2));
    let mut a = App::new(Arc::new(b.finish()), Unit::Alloc);
    press(&mut a, &[Char('6')]);
    assert!(a.rows().is_empty() && !a.searched());
    assert_eq!(a.candidates().concat().len(), 5);
    press(&mut a, &[Enter]);
    assert_eq!(a.action.take(), Some(Action::Compare), "only starts when asked");
    a.set_groups(vec![Group { files: vec![y, x] }, Group { files: vec![new, old, mid] }]);
    assert_eq!(
        (a.rows().len(), a.found_total(), a.group(0).files[0]),
        (2, 15 * M as i64, old),
        "oldest is kept, biggest waste first"
    );

    press(&mut a, &[Char(' ')]);
    assert_eq!((a.marks().len(), a.freed().bytes, a.sel()), (2, 10 * M, Some(1)));
    assert!(a.marked(old).is_none());
    let (stay, lost) = a.copies();
    assert_eq!((stay[&new].as_slice(), stay[&mid].as_slice(), lost), (&[old][..], &[old][..], 0));
    press(&mut a, &[Up, Char(' ')]);
    assert!(a.marks().is_empty(), "again unmarks");
    press(&mut a, &[Home, Enter, Char(' '), Char(' '), Char(' ')]);
    assert_eq!((a.marks().len(), a.copies().1), (3, 1), "marking each one by hand is noticed");
    press(&mut a, &[Left]);
    assert_eq!(a.selected_group(), Some(0));

    press(&mut a, &[Char('d')]);
    a.cleaned(How::Trash, vec![(new, Ok(())), (mid, Ok(())), (old, Err("busy".into()))]);
    assert_eq!(a.rows().len(), 1, "a file with one copy left is no duplicate");
    press(&mut a, &[Esc, Char('u'), Char('1'), Down, Right, Char('6')]);
    assert!(a.searched() && a.rows().is_empty(), "covers subfolders; none in this one");
}

#[test]
fn whole_subtree_tabs() {
    let mut b = MemTreeBuilder::new(b"/r".to_vec(), 9);
    let fresh = u32::MAX as i64;
    let mut add = |p, n: &str, k, size, ctime| {
        let id = b.add(p, n, k, size, 9, 1, size, size, 0, 0, 0);
        b.set_ctime(id, ctime);
        id
    };
    let a_dir = add(ROOT_ID, "a", Kind::Dir, 1, fresh);
    let movie = add(a_dir, "movie.MKV", Kind::File, 900, fresh);
    add(a_dir, "clip.mkv", Kind::File, 50, fresh);
    let attic = add(ROOT_ID, "attic", Kind::Dir, 2, 5);
    add(attic, "big.iso", Kind::File, 930, 5);
    add(ROOT_ID, "note.txt", Kind::File, 7, fresh);
    let mut a = App::new(Arc::new(b.finish()), Unit::Alloc);

    press(&mut a, &[Down, Down, Char('2')]);
    assert_eq!(names(&a), ["big.iso", "movie.MKV", "clip.mkv", "note.txt"]);
    press(&mut a, &[Up, Home]);
    assert_eq!(a.sel(), Some(0), "no whole-folder row here");
    assert_eq!(a.place(movie), "a");
    press(&mut a, &[Down, Enter]);
    assert_eq!(
        (a.tab, a.dir(), a.selected()),
        (Tab::Folders, a_dir, Some(movie)),
        "enter shows a file in its folder"
    );
    press(&mut a, &[KeyCode::Tab, KeyCode::Tab]);
    let types = |a: &App| a.rows().iter().map(|&i| type_name(&a.types()[i as usize].ext)).collect::<Vec<_>>();
    assert_eq!((a.tab, types(&a)), (Tab::Types, vec![".mkv".to_string()]), "covers the open folder only");
    press(&mut a, &[Left]);
    assert_eq!(types(&a), [".mkv", ".iso", ".txt"], "back widens to the parent");
    press(&mut a, &[Char('n')]);
    assert_eq!(types(&a), [".iso", ".mkv", ".txt"]);
    press(&mut a, &[Down, Right]);
    assert_eq!(
        (a.tab, names(&a)),
        (Tab::Files, vec!["movie.MKV".into(), "clip.mkv".into()]),
        "a type opens its files"
    );
    press(&mut a, &[Left]);
    assert_eq!((a.tab, a.selected_type()), (Tab::Types, Some(0)), "and back to that type");
    press(&mut a, &[Char('4')]);
    assert_eq!(
        (names(&a), a.found_total()),
        (vec!["attic".into()], 932),
        "the whole stale folder, not its files"
    );
    press(&mut a, &[Char('/'), Char('z'), Esc, Char('1')]);
    assert_eq!((a.tab, a.selected()), (Tab::Folders, Some(ROOT_ID)));
    a.replace_tree(tree(false), 0);
    press(&mut a, &[Char('3')]);
    assert_eq!(types(&a), ["no extension"]);
}

#[test]
fn rescan_reopens_the_same_place() {
    let mut a = app();
    press(&mut a, &[End, Right, Down]);
    a.replace_tree(tree(true), 0);
    assert_eq!((names(&a).len(), selected(&a).as_str()), (2, "other"));
    press(&mut a, &[Left]);
    assert_eq!(a.rows().len(), 4);
}

#[test]
fn switching_tabs_starts_at_the_top() {
    let mut a = app();
    // A selected folder's id must not be taken for a row number on tabs that list other things.
    for select in 0..3 {
        for tab in TABS {
            a.go(ROOT_ID, Some(a.tree.children(ROOT_ID)[select]));
            a.show(tab);
            if tab != Tab::Folders {
                assert_eq!(a.sel().unwrap_or(0), 0, "{tab:?}");
            }
            a.show(Tab::Folders);
        }
    }
}
