mod common;

use common::{chonker, chonker_at, du, first_number, text};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::process::{Command, Stdio};

#[test]
fn lists_what_is_inside() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), vec![0; 5000]).unwrap();
    let out = chonker(dir.path(), &[]);
    assert!(out.status.success());
    assert!(text(&out.stdout).contains("a.txt"));
}

#[test]
fn depth_zero_prints_only_the_total() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    fs::write(dir.path().join("sub/a"), vec![0; 100]).unwrap();
    let out = chonker(dir.path(), &["-d", "0"]);
    assert!(out.status.success());
    assert_eq!(text(&out.stdout).lines().count(), 1);
}

#[test]
fn bytes_match_du() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("a/b/c")).unwrap();
    fs::write(root.join("a/b/c/big"), vec![7; 1_000_003]).unwrap();
    fs::write(root.join("a/small"), vec![1; 17]).unwrap();
    fs::create_dir(root.join("empty")).unwrap();
    fs::hard_link(root.join("a/b/c/big"), root.join("a/b/c/big_link")).unwrap();
    symlink("a/small", root.join("link_to_small")).unwrap();
    assert_eq!(first_number(&chonker(root, &["--bytes", "-d", "0"])), du(root, &[]));
}

#[test]
fn apparent_adds_up_file_sizes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("a/b")).unwrap();
    fs::write(root.join("a/b/f1"), vec![0; 12345]).unwrap();
    fs::write(root.join("a/f2"), vec![0; 99]).unwrap();
    fs::write(root.join("top"), vec![0; 4000]).unwrap();
    fs::hard_link(root.join("top"), root.join("a/same")).unwrap();
    let out = chonker(root, &["--apparent", "--bytes", "-d", "1", "--no-index"]);
    let sizes: Vec<u64> =
        text(&out.stdout).lines().map(|l| l.split('\t').next().unwrap().parse().unwrap()).collect();
    let (total, rows) = sizes.split_last().unwrap();
    // Not compared with du: before coreutils 9.2 it also counts the folders themselves.
    assert_eq!(*total, 12345 + 99 + 4000);
    assert_eq!(rows.iter().sum::<u64>(), *total, "a file with two names counts under one of them");
}

#[test]
fn total_works_without_privileges() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("sub/x"), vec![0; 50000]).unwrap();
    let out = chonker(root, &["--total", "--bytes"]);
    assert!(out.status.success());
    assert_eq!(first_number(&out), du(root, &[]));
}

#[test]
fn unreadable_folder_fails_and_says_so() {
    if rustix::process::geteuid().is_root() {
        eprintln!("skipped: root can read everything");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("ok"), vec![0; 100]).unwrap();
    if text(&chonker(dir.path(), &["--no-index", "--timings"]).stderr).contains("ext4/") {
        eprintln!("skipped: the raw engine reads past permissions");
        return;
    }
    let locked = dir.path().join("locked");
    fs::create_dir(&locked).unwrap();
    fs::write(locked.join("hidden"), vec![0; 100]).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let out = chonker(dir.path(), &["--no-index"]);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap(); // or it can't be removed
    assert!(!out.status.success());
    assert!(text(&out.stderr).contains("skipped"));
}

// Which engine runs depends on the temp folder's filesystem and on access to its device.
fn has_walk_phase(err: &str) -> bool {
    ["scan/walk", "ext4/read-dir", "btrfs/read-tree"].iter().any(|phase| err.contains(phase))
}

#[test]
fn timings_leave_stdout_alone() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "hello").unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    fs::write(dir.path().join("sub/b.txt"), "world").unwrap();
    let base = chonker(dir.path(), &["--no-index"]);
    let timed = chonker(dir.path(), &["--no-index", "--timings"]);
    assert_eq!(base.stdout, timed.stdout);
    assert!(has_walk_phase(&text(&timed.stderr)));
}

#[test]
fn timings_json_counts_nothing_twice() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..50 {
        fs::write(dir.path().join(format!("f{i}")), "x").unwrap();
    }
    let json = text(&chonker(dir.path(), &["--no-index", "--timings=json"]).stderr);
    assert!(json.contains("\"phases\"") && has_walk_phase(&json), "{json}");
    let number = |key: &str| -> f64 {
        let rest = &json[json.find(key).unwrap() + key.len()..];
        rest[..rest.find(',').unwrap()].parse().unwrap()
    };
    let (total, wall) = (number("\"total_phases_ms\":"), number("\"wall_ms\":"));
    assert!(total <= wall + 1.0, "{total} ms of phases in {wall} ms");
    assert!(json.contains("\"label\":\"scan/total\",\"ms\":") && json.contains("\"leaf\":false"));
}

#[test]
fn timings_json_escapes_the_path() {
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("na\u{ef}ve\u{1f}x"); // JSON has no raw control characters
    fs::create_dir(&sub).unwrap();
    let json = text(&chonker(&sub, &["--no-index", "--timings=json"]).stderr);
    assert!(json.contains("na\u{ef}ve\\u001fx\""), "{json}");

    let parse = Command::new("python3")
        .args(["-c", "import sys, json; json.load(sys.stdin)"])
        .stdin(Stdio::piped())
        .spawn();
    if let Ok(mut python) = parse {
        python.stdin.take().unwrap().write_all(json.as_bytes()).unwrap();
        assert!(python.wait().unwrap().success(), "{json}");
    }
}

#[test]
fn save_writes_the_file_even_with_a_fresh_cache() {
    let (dir, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    fs::write(dir.path().join("a"), vec![0; 5000]).unwrap();
    assert!(chonker_at(home.path(), dir.path(), &[]).status.success());
    let db = home.path().join("scan.db");
    assert!(chonker_at(home.path(), dir.path(), &["--save", db.to_str().unwrap()]).status.success());
    let shown = chonker(dir.path(), &["--open", db.to_str().unwrap()]);
    assert!(text(&shown.stdout).contains("\ta\n"));
}

#[test]
fn opening_a_missing_file_fails_and_creates_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("typo.db");
    assert!(!chonker(dir.path(), &["--open", db.to_str().unwrap()]).status.success());
    assert!(!db.exists());
}

#[test]
fn timings_can_come_before_the_path() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_chonker"))
        .args(["--no-index", "--timings"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
}

#[test]
fn total_says_what_it_could_not_read() {
    if rustix::process::geteuid().is_root() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let locked = dir.path().join("locked");
    fs::create_dir(&locked).unwrap();
    fs::write(locked.join("f"), "x").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let raw = text(&chonker(dir.path(), &["--timings"]).stderr).contains("ext4/read-dir");
    let out = chonker(dir.path(), &["--total"]);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    // The raw engine reads past permissions.
    assert_eq!(out.status.success(), raw);
    assert_eq!(text(&out.stderr).contains("unreadable"), !raw);
}
