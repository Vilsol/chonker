//! Fills a folder with one of several extreme shapes, the same way every time. Used by
//! scripts/gen-fixtures.sh.

use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

// splitmix64
fn mix(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E3779B97F4A7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    z ^ (z >> 31)
}

// Up to 64 bytes, so every file takes one block.
fn write_file(p: &Path, seed: &mut u64) -> io::Result<()> {
    let len = mix(*seed) % 64 + 1;
    let data: Vec<u8> = (0..len).map(|i| mix(*seed ^ i) as u8).collect();
    *seed += 1;
    fs::write(p, data)
}

fn branches(dir: &Path, depth: usize, branch: usize, seed: &mut u64) -> io::Result<()> {
    if depth == 0 {
        return write_file(&dir.join("leaf"), seed);
    }
    for b in 0..branch {
        let sub = dir.join(format!("b{b}"));
        fs::create_dir_all(&sub)?;
        branches(&sub, depth - 1, branch, seed)?;
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let [_, shape, out, ..] = &args[..] else {
        eprintln!("usage: genfixtures <shape> <out_dir> [--files N] [--depth D] [--branch B]");
        std::process::exit(2);
    };
    let out = PathBuf::from(out);
    let opt = |name: &str, default: usize| {
        let value = args.iter().position(|a| a == name).and_then(|i| args.get(i + 1));
        value.and_then(|v| v.parse().ok()).unwrap_or(default)
    };
    let files = opt("--files", 100_000);
    let seed = &mut 1;

    fs::create_dir_all(&out)?;
    match shape.as_str() {
        "wide-flat" => {
            for i in 0..files {
                write_file(&out.join(format!("f{i}")), seed)?;
            }
        }
        "many-tiny" => {
            let dirs = files.isqrt() + 1;
            for d in 0..dirs {
                fs::create_dir_all(out.join(format!("d{d}")))?;
            }
            for i in 0..files {
                write_file(&out.join(format!("d{}/f{i}", i % dirs)), seed)?;
            }
        }
        "many-dirs" => {
            for i in 0..files {
                let dir = out.join(format!("d{i}"));
                fs::create_dir_all(&dir)?;
                write_file(&dir.join("f"), seed)?;
            }
        }
        "deep-narrow" => {
            let mut dir = out;
            for d in 0..opt("--depth", 500) {
                dir = dir.join(format!("d{d}"));
                if fs::create_dir_all(&dir).and_then(|_| write_file(&dir.join("f"), seed)).is_err() {
                    eprintln!("deep-narrow: stopped at depth {d}, the longest path possible");
                    break;
                }
            }
        }
        "balanced" => branches(&out, opt("--depth", 6), opt("--branch", 8), seed)?,
        "hardlink-heavy" => {
            for i in 0..files {
                let file = out.join(format!("f{i}"));
                write_file(&file, seed)?;
                for j in 1..opt("--branch", 4) {
                    fs::hard_link(&file, out.join(format!("f{i}_{j}")))?;
                }
            }
        }
        "symlink-heavy" => {
            for i in 0..files {
                write_file(&out.join(format!("f{i}")), seed)?;
                symlink(format!("f{i}"), out.join(format!("l{i}")))?;
            }
        }
        other => {
            eprintln!("unknown shape: {other}");
            std::process::exit(2);
        }
    }
    Ok(())
}
