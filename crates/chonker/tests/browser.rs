//! The interactive browser, run in a terminal of its own.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

const ENTER_SCREEN: &str = "\x1b[?1049h";
const LEAVE_SCREEN: &str = "\x1b[?1049l";

struct Terminal {
    keys: File,
    output: Receiver<Vec<u8>>,
    seen: String,
    chonker: Child,
    _home: tempfile::TempDir,
}

impl Terminal {
    fn open(folder: &Path) -> Self {
        let (mut ours, mut theirs) = (0, 0);
        let size = libc::winsize { ws_row: 30, ws_col: 120, ws_xpixel: 0, ws_ypixel: 0 };
        assert_eq!(unsafe { libc::openpty(&mut ours, &mut theirs, null_mut(), null(), &size) }, 0);
        let (ours, theirs) = unsafe { (File::from_raw_fd(ours), OwnedFd::from_raw_fd(theirs)) };
        let home = tempfile::tempdir().unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_chonker"));
        command
            .arg(folder)
            .env("TERM", "xterm-256color")
            .env("XDG_CACHE_HOME", home.path())
            .env("XDG_DATA_HOME", home.path())
            .stdin(theirs.try_clone().unwrap())
            .stdout(theirs.try_clone().unwrap())
            .stderr(theirs);
        unsafe {
            command.pre_exec(|| {
                // Make it the terminal chonker finds at /dev/tty, not the one the tests run in.
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let chonker = command.spawn().unwrap();
        drop(command); // and with it, our side's copies of its end

        let (tx, output) = channel();
        let mut screen = ours.try_clone().unwrap();
        std::thread::spawn(move || {
            let mut buf = [0; 4096];
            while let Ok(n @ 1..) = screen.read(&mut buf) {
                if tx.send(buf[..n].to_vec()).is_err() {
                    return;
                }
            }
        });
        Terminal { keys: ours, output, seen: String::new(), chonker, _home: home }
    }

    fn press(&mut self, keys: &str) {
        self.seen.clear();
        self.keys.write_all(keys.as_bytes()).unwrap();
    }

    fn wait_for(&mut self, text: &str) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !self.seen.contains(text) {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.output.recv_timeout(left) {
                Ok(bytes) => self.seen.push_str(&String::from_utf8_lossy(&bytes)),
                Err(_) => panic!("{text:?} didn't show up in {:?}", self.seen),
            }
        }
    }

    fn quits(&mut self) {
        self.wait_for(LEAVE_SCREEN);
        assert!(self.chonker.wait().unwrap().success());
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.chonker.kill();
        let _ = self.chonker.wait();
    }
}

fn folder() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("inner")).unwrap();
    fs::write(dir.path().join("inner/deepfile"), vec![1; 50_000]).unwrap();
    fs::write(dir.path().join("topfile"), vec![1; 9000]).unwrap();
    dir
}

#[test]
fn opens_a_folder_and_quits() {
    let dir = folder();
    let mut t = Terminal::open(dir.path());
    t.wait_for(ENTER_SCREEN);
    t.wait_for("topfile");
    t.press("\x1b[B\x1b[C"); // down to the largest entry, and into it
    t.wait_for("deepfile");
    t.press("q");
    t.quits();
}

// This terminal doesn't answer when asked for its background color, as some don't. Waiting for that must
// not eat what is typed.
#[test]
fn the_first_key_counts() {
    let dir = folder();
    let mut t = Terminal::open(dir.path());
    t.wait_for("topfile");
    t.press("q");
    t.quits();
}
