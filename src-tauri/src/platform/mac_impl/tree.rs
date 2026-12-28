//! Watching a folder on a Mac (#111, D137, D272): FSEvents for what changes
//! in it, and a descriptor on the folder itself for the folder's own going.
//!
//! **An eject is not refused.** FSEvents holds nothing open on the drive, and
//! the descriptor is one macOS lets an eject go past (`O_EVTONLY`). So on a
//! Mac, as on Linux, a watch never reports `Released`.
//!
//! **The descriptor is what hears a drive go.** FSEvents says so only of a
//! folder that is the top of its drive. Of one further down it says nothing,
//! drive ejected or pulled out, and a second drive at the same place is then
//! reported as if it were the first.
//!
//! **FSEvents is what hears a folder above it renamed**, which the descriptor
//! does not. By its capitals alone is enough: the folder still opens by its
//! old path, and nothing in it is told of by that path any more.
//!
//! **No watch ends when a stick is renamed.** The descriptor hears nothing,
//! and FSEvents tells only of the top of the stick itself. The ten-second
//! round finds the root at its new place, and the watch is started anew there
//! (`watch::Roots::keep`).
//!
//! **A name is given as the folder lists it.** A stick as it is sold (exFAT,
//! FAT) lists an accent as a letter of its own after the one it is on, and
//! FSEvents gives the name as the program that wrote the file spelled it,
//! which is mostly in one. A scan lists. So the same song had two names, and
//! would have been in the library twice.
//!
//! **A write is told of when the file is closed**, and when it was made, with
//! nothing in between. What is still being written is for `in_use` to say.
//!
//! **Stopping is prompt.** All of it runs on one queue of the watch's own, in
//! turn, and so does the stop: dropping the `TreeWatch` waits for that queue,
//! and nothing is said after.

use super::super::{TreeEvent, TreeWatch};
use super::contained;
use dispatch2::{
    DispatchObject, DispatchQueue, DispatchRetained, DispatchSource, _dispatch_source_type_vnode,
    dispatch_source_vnode_flags_t as Going,
};
use objc2_core_foundation::{CFArray, CFString};
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, OsStr, OsString};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

type Stream = *mut c_void;

/// How long FSEvents gathers changes before it tells of them, in seconds. The
/// first after a quiet while is told at once.
const GATHER: f64 = 0.5;
/// From now on, and nothing from before.
const SINCE_NOW: u64 = u64::MAX;
/// kFSEventStreamCreateFlagNoDefer, WatchRoot and FileEvents: by file, not
/// by folder, and say when the path leads elsewhere. For the last it keeps a
/// descriptor on every folder on the way to the root, nine or so for each
/// watch, which is what `room_for_files` is for.
const HOW: u32 = 0x02 | 0x04 | 0x10;
/// RootChanged: the folder, or one above it, has another name.
const RENAMED: u32 = 0x20;
/// MustScanSubDirs, UserDropped, KernelDropped: more changed than was kept.
const LOST: u32 = 0x01 | 0x02 | 0x04;

#[repr(C)]
struct Context {
    version: isize,
    info: *mut c_void,
    retain: *const c_void,
    release: Option<extern "C" fn(*const c_void)>,
    describe: *const c_void,
}

type Told = extern "C" fn(Stream, *mut c_void, usize, *const *const c_char, *const u32, *const u64);

#[link(name = "CoreServices", kind = "framework")]
extern "C" {
    fn FSEventStreamCreate(
        allocator: *const c_void,
        told: Told,
        context: *const Context,
        paths: &CFArray<CFString>,
        since: u64,
        latency: f64,
        flags: u32,
    ) -> Stream;
    fn FSEventStreamSetDispatchQueue(stream: Stream, queue: &DispatchQueue);
    fn FSEventStreamStart(stream: Stream) -> u8;
    fn FSEventStreamStop(stream: Stream);
    fn FSEventStreamInvalidate(stream: Stream);
    fn FSEventStreamRelease(stream: Stream);
}

/// What macOS keeps for itself at the top of a drive, besides the bin. It
/// writes there for as long as it is indexing a new one, and a root is looked
/// at when it has been quiet for a while.
const ITS_OWN: [&str; 4] = [
    ".Spotlight-V100",
    ".fseventsd",
    ".TemporaryItems",
    ".DocumentRevisions-V100",
];

/// What both halves of the watch have. The stream and the source each keep it
/// for as long as they are there, and only what runs on the queue asks for it.
struct Heard {
    /// The folder, as FSEvents has it.
    at: PathBuf,
    on_event: Box<dyn FnMut(TreeEvent) + Send>,
    /// It has gone and was said to have, or nobody is to hear any more.
    ended: bool,
}

type Shared = Mutex<Heard>;

impl Heard {
    fn told(&mut self, changes: impl Iterator<Item = (PathBuf, u32)>) {
        let mut listed = Listed::default();
        let mut lost = false;
        for (path, flags) in changes {
            if self.ended {
                return;
            }
            if flags & RENAMED != 0 {
                return self.gone();
            }
            let Some(rel) = self.below(&path).filter(|_| flags & LOST == 0) else {
                lost = true;
                continue;
            };
            // Of the folder itself there is nothing to say: what is in it is
            // told of by itself.
            let its_own = rel
                .iter()
                .next()
                .is_none_or(|top| ITS_OWN.iter().any(|own| top == *own));
            if !its_own && !crate::localimport::in_bin(&rel) {
                (self.on_event)(TreeEvent::Changed(listed.spell(&self.at, rel)));
            }
        }
        if lost {
            (self.on_event)(TreeEvent::Overflow);
        }
    }

    /// Where a path is under the folder. By how far down the folder is once
    /// the two are the same but for how they are written: its own name has
    /// the same two spellings as a file's.
    fn below(&self, path: &Path) -> Option<PathBuf> {
        let deep = self.at.iter().count();
        let top: PathBuf = path.iter().take(deep).collect();
        let letters = |p: &Path| crate::localimport::letters(&p.to_string_lossy());
        (top == self.at || letters(&top) == letters(&self.at))
            .then(|| path.iter().skip(deep).collect())
    }

    fn gone(&mut self) {
        if !self.ended {
            self.ended = true;
            (self.on_event)(TreeEvent::Ended);
        }
    }
}

/// The lock is for the compiler: one queue asks for it, in turn. One that a
/// panic left locked (`contained`) goes on being heard from.
fn with(heard: &Shared, f: impl FnOnce(&mut Heard)) {
    f(&mut heard.lock().unwrap_or_else(|e| e.into_inner()));
}

/// A name with each accent as a letter of its own after the one it is on.
/// Every disk a Mac writes to takes this and the other way of writing it for
/// one name.
pub fn apart(name: &str) -> String {
    let apart = icu_normalizer::DecomposingNormalizerBorrowed::new_nfd();
    apart.normalize(name).into_owned()
}

/// What folders list, for as long as one call from FSEvents is handled: the
/// names that are more than plain letters, by what `apart` makes of them.
#[derive(Default)]
pub struct Listed(HashMap<PathBuf, HashMap<String, OsString>>);

impl Listed {
    /// `rel` in the letters a walk of `root` would give it. What is no longer
    /// there is left as it is.
    pub fn spell(&mut self, root: &Path, rel: PathBuf) -> PathBuf {
        if rel.as_os_str().is_ascii() {
            return rel;
        }
        let mut at = PathBuf::new();
        for name in &rel {
            let listed = if name.is_ascii() {
                None
            } else {
                let names = self
                    .0
                    .entry(at.clone())
                    .or_insert_with(|| list(&root.join(&at)));
                names.get(&apart(&name.to_string_lossy())).cloned()
            };
            at.push(listed.as_deref().unwrap_or(name));
        }
        at
    }
}

fn list(dir: &Path) -> HashMap<String, OsString> {
    let there = std::fs::read_dir(dir).into_iter().flatten().flatten();
    there
        .map(|entry| entry.file_name())
        .filter(|name| !name.is_ascii())
        .map(|name| (apart(&name.to_string_lossy()), name))
        .collect()
}

extern "C" fn told(
    _: Stream,
    heard: *mut c_void,
    n: usize,
    paths: *const *const c_char,
    flags: *const u32,
    _: *const u64,
) {
    contained("a change in a folder", || {
        // SAFETY: `n` paths and as many flags, for as long as this call, and
        // what the stream was given to keep (`give_back`).
        let (heard, paths, flags) = unsafe {
            (
                &*heard.cast::<Shared>(),
                std::slice::from_raw_parts(paths, n),
                std::slice::from_raw_parts(flags, n),
            )
        };
        let changes = paths.iter().zip(flags).map(|(path, flags)| {
            // SAFETY: a NUL-terminated path, as above.
            let path = unsafe { CStr::from_ptr(*path) };
            (PathBuf::from(OsStr::from_bytes(path.to_bytes())), *flags)
        });
        with(heard, |heard| heard.told(changes));
    });
}

/// The stream is gone, and nothing of it will run again.
extern "C" fn give_back(heard: *const c_void) {
    // SAFETY: the count `watch` gave the stream, given back once.
    drop(unsafe { Arc::from_raw(heard.cast::<Shared>()) });
}

/// What the folder's own source has. The descriptor is closed when the system
/// says that it has let go of it.
struct Itself {
    _folder: OwnedFd,
    heard: Arc<Shared>,
}

extern "C" fn gone(itself: *mut c_void) {
    contained("a folder that went", || {
        // SAFETY: the source's own, until `let_go`.
        let itself = unsafe { &*itself.cast::<Itself>() };
        with(&itself.heard, Heard::gone);
    });
}

extern "C" fn let_go(itself: *mut c_void) {
    // SAFETY: the box `watch` made, given back once, by the last call.
    drop(unsafe { Box::from_raw(itself.cast::<Itself>()) });
}

/// The watch's handle: dropping it stops both, on the queue they run on.
struct Guard {
    stream: Stream,
    started: bool,
    folder: DispatchRetained<DispatchSource>,
    queue: DispatchRetained<DispatchQueue>,
    heard: Arc<Shared>,
}

// SAFETY: the stream is used by nobody else, and on its own queue.
unsafe impl Send for Guard {}
// SAFETY: a shared one gives nothing to do.
unsafe impl Sync for Guard {}

impl Drop for Guard {
    fn drop(&mut self) {
        let this: &Guard = self;
        this.queue.exec_sync(|| {
            with(&this.heard, |heard| heard.ended = true);
            // SAFETY: given back once, in the order FSEvents asks for, and
            // stopped only where it was started.
            unsafe {
                if this.started {
                    FSEventStreamStop(this.stream);
                }
                FSEventStreamInvalidate(this.stream);
                FSEventStreamRelease(this.stream);
            }
            this.folder.cancel();
        });
    }
}

/// The folder, open for nothing but to hear of it, and its path as FSEvents
/// gives it: the real one, without the volume it is really on
/// (`/System/Volumes/Data`).
fn open(root: &Path) -> std::io::Result<(OwnedFd, PathBuf)> {
    let c = std::ffi::CString::new(root.as_os_str().as_bytes())?;
    let how = libc::O_EVTONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
    let mut path = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: a NUL-terminated path; a descriptor that is this function's
    // from there; and the room F_GETPATH asks for.
    unsafe {
        let fd = libc::open(c.as_ptr(), how);
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let fd = OwnedFd::from_raw_fd(fd);
        if libc::fcntl(fd.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) < 0 {
            return Err(std::io::Error::last_os_error());
        }
        path.truncate(path.iter().position(|b| *b == 0).unwrap_or(0));
        Ok((fd, PathBuf::from(OsString::from_vec(path))))
    }
}

pub fn watch(root: &Path, on_event: Box<dyn FnMut(TreeEvent) + Send>) -> Result<TreeWatch, String> {
    let (folder, at) = open(root).map_err(|e| format!("couldn't watch {}: {e}", root.display()))?;
    let name = at
        .to_str()
        .ok_or_else(|| format!("{} has no name macOS can watch it by", root.display()))?;
    let paths = CFArray::from_retained_objects(&[CFString::from_str(name)]);

    let queue = DispatchQueue::new("hp-tree-watch", None);
    let heard = Arc::new(Mutex::new(Heard {
        at,
        on_event,
        ended: false,
    }));
    let context = Context {
        version: 0,
        info: Arc::into_raw(heard.clone()).cast_mut().cast(),
        retain: std::ptr::null(),
        release: Some(give_back),
        describe: std::ptr::null(),
    };
    // SAFETY: everything handed over is alive for the call, and the stream
    // has a count of its own of what it is to keep.
    let stream = unsafe {
        let none = std::ptr::null();
        FSEventStreamCreate(none, told, &context, &paths, SINCE_NOW, GATHER, HOW)
    };
    if stream.is_null() {
        // Whether the count was given back is not written down anywhere, so
        // it is left: a few bytes, for a thing that does not happen.
        return Err(format!("macOS would not watch {}", root.display()));
    }

    let mask = Going::DISPATCH_VNODE_DELETE.0
        | Going::DISPATCH_VNODE_RENAME.0
        | Going::DISPATCH_VNODE_REVOKE.0;
    // SAFETY: a descriptor that stays open until the source has let go of it
    // (`let_go`), and a box that is given back there.
    let source = unsafe {
        let kind = (&raw const _dispatch_source_type_vnode).cast_mut();
        let fd = folder.as_raw_fd() as usize;
        let source = DispatchSource::new(kind, fd, mask as usize, Some(&queue));
        let itself = Itself {
            _folder: folder,
            heard: heard.clone(),
        };
        source.set_context(Box::into_raw(Box::new(itself)).cast());
        source.set_event_handler_f(gone);
        source.set_cancel_handler_f(let_go);
        source
    };
    source.activate();

    // SAFETY: a stream this function made, not started yet.
    let started = unsafe {
        FSEventStreamSetDispatchQueue(stream, &queue);
        FSEventStreamStart(stream) != 0
    };
    let guard = Guard {
        stream,
        started,
        folder: source,
        queue,
        heard,
    };
    if !started {
        return Err(format!("macOS would not watch {}", root.display()));
    }
    Ok(TreeWatch::new(Box::new(guard)))
}

#[cfg(test)]
mod tests {
    use super::super::stick::Stick;
    use super::*;
    use crate::platform::WindowPlatform;
    use std::sync::mpsc::{channel, Receiver};
    use std::time::{Duration, Instant};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hp-tree-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn wait_for(rx: &Receiver<TreeEvent>, want: &TreeEvent) -> bool {
        let until = Instant::now() + Duration::from_secs(5);
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(ev) if &ev == want => return true,
                Ok(_) => continue,
                Err(_) => return false,
            }
        }
        false
    }

    fn watching(dir: &Path) -> (TreeWatch, Receiver<TreeEvent>) {
        let (tx, rx) = channel();
        let w = watch(
            dir,
            Box::new(move |ev| {
                let _ = tx.send(ev);
            }),
        )
        .unwrap();
        (w, rx)
    }

    fn changed(rel: &str) -> TreeEvent {
        TreeEvent::Changed(PathBuf::from(rel))
    }

    /// The real call, on a real folder: a file dropped in a subfolder made
    /// just before it is reported by its path under the root.
    #[test]
    fn a_file_dropped_in_a_subfolder_is_reported_by_its_path() {
        let dir = scratch("drop");
        let (w, rx) = watching(&dir);
        std::fs::create_dir(dir.join("Album")).unwrap();
        std::fs::write(dir.join("Album").join("song.mp3"), b"x").unwrap();
        assert!(wait_for(
            &rx,
            &TreeEvent::Changed(PathBuf::from("Album/song.mp3"))
        ));
        drop(w);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What happens the moment the watch is there is heard. Many times over,
    /// since one that is sometimes late would pass a test that tries once.
    #[test]
    fn the_first_moment_is_heard() {
        let dir = scratch("first");
        for i in 0..25 {
            let (w, rx) = watching(&dir);
            let name = format!("{i}.mp3");
            std::fs::write(dir.join(&name), b"x").unwrap();
            assert!(wait_for(&rx, &changed(&name)), "{name}");
            drop(w);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A folder renamed within the root is heard under its new name after.
    #[test]
    fn a_folder_renamed_is_heard_by_its_new_name() {
        let dir = scratch("rename");
        std::fs::create_dir(dir.join("Old")).unwrap();
        let (w, rx) = watching(&dir);
        std::fs::rename(dir.join("Old"), dir.join("New")).unwrap();
        assert!(wait_for(&rx, &TreeEvent::Changed(PathBuf::from("New"))));
        std::fs::write(dir.join("New/song.mp3"), b"x").unwrap();
        assert!(wait_for(
            &rx,
            &TreeEvent::Changed(PathBuf::from("New/song.mp3"))
        ));
        drop(w);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A folder moved in is one change, with its files already in it: the look
    /// walks it. What is written into it after is heard by itself.
    #[test]
    fn a_folder_moved_in_is_reported_and_watched() {
        let dir = scratch("move-in");
        let outside = scratch("move-in-outside");
        std::fs::create_dir_all(outside.join("Album/Disc 1")).unwrap();
        let (w, rx) = watching(&dir);
        std::fs::rename(outside.join("Album"), dir.join("Album")).unwrap();
        assert!(wait_for(&rx, &changed("Album")));
        std::fs::write(dir.join("Album/Disc 1/two.mp3"), b"x").unwrap();
        assert!(wait_for(&rx, &changed("Album/Disc 1/two.mp3")));
        drop(w);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// The root going away ends the watch.
    #[test]
    fn the_root_removed_ends_the_watch() {
        let dir = scratch("gone");
        let (w, rx) = watching(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(wait_for(&rx, &TreeEvent::Ended));
        drop(w);
    }

    /// Moved or renamed, a root is not where the library has it any more, and
    /// what happens in it is heard by no name of its.
    #[test]
    fn the_root_renamed_ends_the_watch() {
        let dir = scratch("renamed");
        let to = dir.with_extension("moved");
        let _ = std::fs::remove_dir_all(&to);
        let (w, rx) = watching(&dir);
        std::fs::rename(&dir, &to).unwrap();
        assert!(wait_for(&rx, &TreeEvent::Ended));
        std::fs::write(to.join("song.mp3"), b"x").unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(1)).ok(), None);
        drop(w);
        let _ = std::fs::remove_dir_all(&to);
    }

    /// A folder above the root renamed by its capitals. The root still opens
    /// by its old path, so nobody else would find that the watch is deaf.
    #[test]
    fn a_folder_above_renamed_by_its_capitals_ends_the_watch() {
        let dir = scratch("above");
        let root = dir.join("Media/Tunes");
        std::fs::create_dir_all(&root).unwrap();
        let (w, rx) = watching(&root);
        std::fs::rename(dir.join("Media"), dir.join("media")).unwrap();
        assert!(wait_for(&rx, &TreeEvent::Ended));
        drop(w);
        // As the next round starts it.
        let (w, rx) = watching(&root);
        std::fs::write(root.join("song.mp3"), b"x").unwrap();
        assert!(wait_for(&rx, &changed("song.mp3")));
        drop(w);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// FSEvents gives the real path, and a root may be a link or have one on
    /// the way, as everything in `/tmp` and `/var` has.
    #[test]
    fn a_root_by_way_of_a_link_is_heard_by_its_own_paths() {
        let dir = scratch("linked");
        let link = dir.with_extension("link");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        let (w, rx) = watching(&link);
        std::fs::write(dir.join("song.mp3"), b"x").unwrap();
        assert!(wait_for(&rx, &changed("song.mp3")));
        drop(w);
        let _ = std::fs::remove_file(&link);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Nothing is said after the drop, which comes back at once, in the
    /// middle of as many changes as there may be.
    #[test]
    fn dropping_the_watch_stops_it_and_nothing_is_said_after() {
        let dir = scratch("stop");
        let (w, rx) = watching(&dir);
        for i in 0..500 {
            std::fs::write(dir.join(format!("{i}.mp3")), b"x").unwrap();
        }
        let started = Instant::now();
        drop(w);
        assert!(started.elapsed() < Duration::from_secs(2));
        while rx.try_recv().is_ok() {}
        std::fs::write(dir.join("after.mp3"), b"x").unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(1)).ok(), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_that_is_not_there_is_refused() {
        let dir = scratch("refused");
        std::fs::write(dir.join("song.mp3"), b"x").unwrap();
        for at in [dir.join("no-such-folder"), dir.join("song.mp3")] {
            assert!(watch(&at, Box::new(|_| {})).is_err(), "{}", at.display());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What FSEvents may say, as the look is told it.
    #[test]
    fn what_is_heard_is_told_by_its_place_under_the_root() {
        let heard = |changes: &[(&str, u32)]| {
            let (tx, rx) = channel();
            let mut heard = Heard {
                at: PathBuf::from("/Volumes/Cl\u{e9}"),
                on_event: Box::new(move |ev| tx.send(ev).unwrap()),
                ended: false,
            };
            heard.told(
                changes
                    .iter()
                    .map(|(path, flags)| (PathBuf::from(path), *flags)),
            );
            drop(heard);
            rx.iter().collect::<Vec<_>>()
        };
        const CREATED: u32 = 0x100;
        assert_eq!(
            heard(&[
                ("/Volumes/Cl\u{e9}/a.mp3", CREATED),
                ("/Volumes/Cle\u{301}/Album/b.mp3", CREATED),
                ("/Volumes/Cl\u{e9}", CREATED),
                ("/Volumes/Cl\u{e9}/.Trashes/501/c.mp3", CREATED),
                ("/Volumes/Cl\u{e9}/.Spotlight-V100/Store-V2/x", CREATED),
                ("/Volumes/Cl\u{e9}/A drive mounted here", 0x40),
            ]),
            [
                changed("a.mp3"),
                changed("Album/b.mp3"),
                changed("A drive mounted here")
            ]
        );
        // Too much to list, wherever it says so, is the whole root once.
        assert_eq!(
            heard(&[
                ("/Volumes/Cl\u{e9}/a.mp3", CREATED),
                ("/", 0x01 | 0x04),
                ("/Volumes/Cl\u{e9}/Album", 0x01 | 0x02),
            ]),
            [changed("a.mp3"), TreeEvent::Overflow]
        );
        // As is a path that is not under it, which nobody has seen.
        assert_eq!(heard(&[("/Users/a.mp3", CREATED)]), [TreeEvent::Overflow]);
        // The path leads elsewhere, and there is nothing more to say.
        assert_eq!(
            heard(&[
                ("/Volumes/Cl\u{e9}", RENAMED),
                ("/Volumes/Cl\u{e9}/a.mp3", CREATED),
            ]),
            [TreeEvent::Ended]
        );
    }

    /// The whole of a stick as it is sold: a name with an accent is told as
    /// the stick lists it, however it was written, and an eject goes through
    /// and ends the watch, for the stick and for a folder on it.
    #[test]
    fn a_stick_is_heard_as_it_lists_and_let_go() {
        let stick = Stick::new("watched", "ExFAT");
        let at = stick.plug("in");
        std::fs::create_dir(at.join("M\u{fa}sica")).unwrap();
        // Renamed by its capitals before the stick goes out and comes back,
        // which is when a path is given back as it was last asked for.
        std::fs::write(at.join("tone.mp3"), b"x").unwrap();
        std::fs::rename(at.join("tone.mp3"), at.join("Tone.mp3")).unwrap();
        assert!(stick.eject(&at));
        let mac = super::super::MacPlatform;
        let at = stick.plug("in");
        at.join("tone.mp3").canonicalize().unwrap();
        assert!(mac.as_spelled(&at, Path::new("Tone.mp3")));
        assert!(!mac.as_spelled(&at, Path::new("tone.mp3")));
        std::fs::remove_file(at.join("Tone.mp3")).unwrap();
        assert!(stick.eject(&at));

        for leave in [Stick::eject, Stick::pull] {
            let at = stick.plug("in");
            let music = at.join("M\u{fa}sica");
            let (top, top_rx) = watching(&at);
            let (below, below_rx) = watching(&music);
            for name in ["Caf\u{e9}.mp3", "Cafe\u{301} 2.mp3", "Plain.mp3"] {
                std::fs::write(music.join(name), b"x").unwrap();
            }
            let listed = |dir: &Path| {
                let mut names: Vec<_> = std::fs::read_dir(dir)
                    .unwrap()
                    .map(|e| PathBuf::from(e.unwrap().file_name()))
                    .filter(|n| !n.to_string_lossy().starts_with('.'))
                    .collect();
                names.sort();
                names
            };
            let folder = listed(&at).pop().unwrap();
            let songs = listed(&music);
            assert_eq!(songs.len(), 3);
            // A finished download is entered by the name it is listed by.
            let as_listed = mac.as_listed(&music, Path::new("Caf\u{e9}.mp3"));
            assert!(songs.contains(&as_listed), "{as_listed:?}");
            let all = |rx: &Receiver<TreeEvent>, under: &Path| {
                let mut wanted: Vec<_> = songs.iter().map(|song| under.join(song)).collect();
                while !wanted.is_empty() {
                    match rx.recv_timeout(Duration::from_secs(5)) {
                        Ok(TreeEvent::Changed(at)) => wanted.retain(|song| *song != at),
                        other => panic!("{other:?}, and never heard of {wanted:?}"),
                    }
                }
            };
            all(&top_rx, &folder);
            all(&below_rx, Path::new(""));
            assert!(leave(&stick, &at), "refused");
            assert!(wait_for(&top_rx, &TreeEvent::Ended));
            assert!(wait_for(&below_rx, &TreeEvent::Ended));
            drop((top, below));
        }
    }
}
