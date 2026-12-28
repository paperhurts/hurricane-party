//! Where yt-dlp unpacks itself (D226).
//!
//! yt-dlp is one file that unpacks itself to run, 24 MB into the temp folder,
//! and removes that when it leaves by itself. Ended from outside, by a Pause,
//! a Cancel or a quit (D117, D221), it does not, and nothing else ever does.
//! A cookie read leaves more than space: the copy of the browser's cookie
//! database it was reading. So each yt-dlp is given a folder of its own for
//! its temp folder, and the folder goes when it has gone. On a Mac yt-dlp is a
//! folder and unpacks nothing (D262); its temp folder there is for the cookies.
//!
//! The folders are in the app's own cache folder and not in the system's temp
//! folder: on Linux anyone may write there, and a name another user can guess
//! is one they can make first, with a library of theirs in it.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// Held locked in each folder for as long as it is in use, so that a sweep
/// can tell. The OS lets go of it when the app goes, however it goes.
const HELD: &str = "in-use";

/// How long the files of a program just ended may take to be let go of.
const PATIENCE: Duration = Duration::from_secs(2);

/// The name each yt-dlp is given its temp folder under, on both systems.
pub const TEMP_NAMES: [&str; 3] = ["TMP", "TEMP", "TMPDIR"];

/// How old a folder is before a sweep looks at it. One that is only just made
/// has nothing in it to say that it is in use yet.
pub const SETTLED: Duration = Duration::from_secs(60);

/// One yt-dlp's temp folder. Removed, with what is in it, when this is
/// dropped, so this is dropped after the program has ended.
pub struct Unpacked {
    dir: PathBuf,
    held: Option<File>,
}

impl Unpacked {
    /// A new folder in `under`.
    pub fn new(under: &Path) -> io::Result<Unpacked> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        fs::create_dir_all(under)?;
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = under.join(format!("{}-{n}", std::process::id()));
            match fs::create_dir(&dir) {
                Ok(()) => {
                    // Removed again if the rest fails.
                    let mut made = Unpacked { dir, held: None };
                    let held = File::create(made.dir.join(HELD))?;
                    held.try_lock()?;
                    made.held = Some(held);
                    return Ok(made);
                }
                // A crash left one by this name, and the sweep has not come
                // to it.
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Unpacked {
    fn drop(&mut self) {
        self.held = None;
        // Windows says a program has ended a moment before it lets go of the
        // libraries that program had loaded.
        let give_up = Instant::now() + PATIENCE;
        while fs::remove_dir_all(&self.dir).is_err() && self.dir.exists() {
            if Instant::now() > give_up {
                return; // the next launch's sweep has it
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Whether this was last changed longer than `age` ago. Not when nobody can
/// say.
pub fn older_than(path: &Path, age: Duration) -> bool {
    let changed = fs::symlink_metadata(path).and_then(|m| m.modified());
    changed.is_ok_and(|at| at.elapsed().is_ok_and(|e| e >= age))
}

/// Remove what a crash left in `under`, at launch, if it is older than `age`.
/// A folder in use is let be: a second player may be running on the same
/// machine.
pub fn sweep(under: &Path, age: Duration) {
    let Ok(left) = fs::read_dir(under) else {
        return;
    };
    for dir in left.flatten().map(|e| e.path()) {
        if !older_than(&dir, age) {
            continue;
        }
        let held = OpenOptions::new().write(true).open(dir.join(HELD));
        if held.is_ok_and(|f| f.try_lock().is_err()) {
            continue;
        }
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn under(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hp-unpacked-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_folder_goes_with_all_that_is_in_it() {
        let under = under("goes");
        let one = Unpacked::new(&under).unwrap();
        let two = Unpacked::new(&under).unwrap();
        assert_ne!(one.path(), two.path());
        let deep = one.path().join("_MEI1").join("lib");
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("a.dll"), b"x").unwrap();

        let gone = one.path().to_path_buf();
        drop(one);
        assert!(!gone.exists());
        assert!(two.path().exists(), "another program's went too");
        drop(two);
        let _ = fs::remove_dir_all(&under);
    }

    /// What a crash left goes at the next launch, whatever state it is in,
    /// and a folder a running player is using does not.
    #[test]
    fn a_sweep_takes_what_is_left_and_nothing_in_use() {
        let under = under("sweep");
        let in_use = Unpacked::new(&under).unwrap();
        fs::write(in_use.path().join("a.dll"), b"x").unwrap();
        let crashed = under.join("1-0");
        fs::create_dir_all(crashed.join("_MEI1")).unwrap();
        fs::write(crashed.join(HELD), b"").unwrap();
        let half_made = under.join("1-1");
        fs::create_dir_all(&half_made).unwrap();

        // They may be another player's, made this moment.
        sweep(&under, SETTLED);
        assert!(crashed.exists() && half_made.exists());

        sweep(&under, Duration::ZERO);
        assert!(!crashed.exists() && !half_made.exists());
        assert!(in_use.path().join("a.dll").exists());

        drop(in_use);
        sweep(&under.join("not there"), Duration::ZERO);
        let _ = fs::remove_dir_all(&under);
    }
}
