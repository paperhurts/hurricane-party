//! A stick for the tests: a disk image, which macOS takes for a drive that
//! was plugged in. Out of Finder's sight, in the tests' own folder.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub struct Stick {
    /// Where its image is, and the places it is plugged in at.
    base: PathBuf,
    format: &'static str,
}

/// Tried for five seconds, since a program of the system's may have a new
/// image open for a moment, which GitHub's Macs are known for. What a test
/// itself holds open is held for longer than that.
fn hdiutil(args: &[&str], at: &Path, done: impl Fn() -> bool) -> bool {
    for _ in 0..10 {
        let out = Command::new("/usr/bin/hdiutil").args(args).arg(at).output();
        let out = out.unwrap();
        if out.status.success() || done() {
            return true;
        }
        eprintln!("{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        std::thread::sleep(Duration::from_millis(500));
    }
    false
}

/// Nothing is mounted there. Asked of the folder and not of the drive, which
/// may be in and have no id.
fn out(at: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let on = |p: &Path| p.metadata().ok().map(|m| m.dev());
    on(at).is_none() || on(at) == at.parent().and_then(on)
}

impl Stick {
    /// `format` is how Disk Utility calls it: a stick as it is sold is
    /// `ExFAT`.
    pub fn new(name: &str, format: &'static str) -> Stick {
        let stick = Stick::none_yet(name, format);
        let args = "create -ov -quiet -size 40m -volname HP -fs".split(' ');
        let args: Vec<_> = args.chain([format]).collect();
        assert!(hdiutil(&args, &stick.image(), || false));
        stick
    }

    /// Another with the same on it, to its serial number.
    pub fn copy(&self, name: &str) -> Stick {
        let stick = Stick::none_yet(name, self.format);
        std::fs::copy(self.image(), stick.image()).unwrap();
        stick
    }

    fn none_yet(name: &str, format: &'static str) -> Stick {
        let base = std::env::temp_dir().join(format!("hp-stick-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let base = base.canonicalize().unwrap();
        Stick { base, format }
    }

    fn image(&self) -> PathBuf {
        self.base.join(format!("{}.dmg", self.format))
    }

    /// Plugged in, at a place of this name.
    pub fn plug(&self, place: &str) -> PathBuf {
        let at = self.base.join(place);
        std::fs::create_dir_all(&at).unwrap();
        let args = "attach -quiet -nobrowse -mountpoint".split(' ');
        let args: Vec<_> = args.chain(at.to_str()).collect();
        assert!(hdiutil(&args, &self.image(), || !out(&at)));
        at
    }

    /// Where this one is mounted, by its id. Not every mount with the id: two
    /// formatted in the same second are given the same one, and the tests
    /// make theirs side by side.
    pub fn mounts(&self, id: &str) -> Vec<PathBuf> {
        let mut all = super::drives::mounts_of(id);
        all.retain(|at| at.starts_with(&self.base));
        all
    }

    /// Ejected, which macOS refuses while a program holds something open.
    pub fn eject(&self, at: &Path) -> bool {
        hdiutil(&["detach", "-quiet"], at, || out(at))
    }

    /// Pulled out without a word.
    pub fn pull(&self, at: &Path) -> bool {
        hdiutil(&["detach", "-quiet", "-force"], at, || out(at))
    }
}

impl Drop for Stick {
    fn drop(&mut self) {
        for at in std::fs::read_dir(&self.base)
            .into_iter()
            .flatten()
            .flatten()
        {
            if !out(&at.path()) {
                self.pull(&at.path());
            }
        }
        let _ = std::fs::remove_dir_all(&self.base);
    }
}
