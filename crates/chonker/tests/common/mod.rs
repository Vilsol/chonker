use std::path::Path;
use std::process::{Command, Output};

/// Run chonker with a cache and history of its own, leaving the user's alone.
pub fn chonker(path: &Path, args: &[&str]) -> Output {
    chonker_at(tempfile::tempdir().unwrap().path(), path, args)
}

/// The same, keeping both in `home` so that one run can find what another left.
pub fn chonker_at(home: &Path, path: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_chonker"))
        .env("XDG_CACHE_HOME", home)
        .env("XDG_DATA_HOME", home)
        .arg(path)
        .args(args)
        .output()
        .unwrap()
}

pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The number an output starts with.
pub fn first_number(out: &Output) -> u64 {
    text(&out.stdout).split_whitespace().next().unwrap().parse().unwrap()
}

/// What du says `path` takes, in bytes.
pub fn du(path: &Path, args: &[&str]) -> u64 {
    first_number(&Command::new("du").args(["-sx", "--block-size=1"]).args(args).arg(path).output().unwrap())
}
