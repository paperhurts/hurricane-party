//! Processes on a Mac, read through libproc (#187, D264): Linux's way of
//! ending a download (D117, D221), with the Mac's own calls under it.

use super::super::family::descendants;
use super::super::ProcessTree;
use std::collections::HashSet;
use std::mem::{size_of, zeroed};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// What the kernel says of a process: its parent, and when it was started.
/// None for one that has ended, and for another user's.
fn info(pid: u32) -> Option<libc::proc_bsdinfo> {
    ask(pid, false)
}

/// Whether a process has ended, all of it: its parent has yet to hear of it,
/// or has heard and the pid is gone. `info` has no answer from the moment a
/// process begins to end, and the kernel looks at who its parent is, for the
/// group's count (`end_all`), only after that.
fn ended(pid: u32) -> bool {
    ask(pid, true).is_none_or(|i| i.pbi_status == libc::SZOMB)
}

fn ask(pid: u32, ended_too: bool) -> Option<libc::proc_bsdinfo> {
    // SAFETY: a struct of plain numbers, and the kernel is told its size.
    unsafe {
        let mut info: libc::proc_bsdinfo = zeroed();
        let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let at = (&raw mut info).cast();
        let got = libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            u64::from(ended_too),
            at,
            size,
        );
        (got == size).then_some(info)
    }
}

/// When a process was started, in microseconds. The same for as long as it
/// lives, whatever program it goes on to run.
fn started(pid: u32) -> Option<u64> {
    info(pid).map(|i| i.pbi_start_tvsec * 1_000_000 + i.pbi_start_tvusec)
}

/// Every pid there is.
fn pids() -> Vec<libc::pid_t> {
    // SAFETY: asked for a number first, then given room for that many and
    // some more, and told how much room there is.
    unsafe {
        let there = libc::proc_listallpids(std::ptr::null_mut(), 0).max(0) as usize;
        let mut pids: Vec<libc::pid_t> = vec![0; there + 64];
        let room = (pids.len() * size_of::<libc::pid_t>()) as libc::c_int;
        let got = libc::proc_listallpids(pids.as_mut_ptr().cast(), room);
        pids.truncate(got.max(0) as usize);
        pids
    }
}

/// Every pid of this user's and its parent, as they are now. One that is
/// ending is among them until its parent has heard.
fn table() -> Vec<(u32, u32)> {
    pids()
        .into_iter()
        .filter_map(|p| {
            let pid = u32::try_from(p).ok()?;
            Some((pid, ask(pid, true)?.pbi_ppid))
        })
        .collect()
}

/// A program the app started. Nothing is held, as on Linux: the tree is
/// looked for when it is to be ended, and a pid that has gone to another
/// program since is let be.
pub struct Tree {
    pid: u32,
    started: Option<u64>,
}

impl Tree {
    /// For a program just started.
    pub fn new(pid: u32) -> Tree {
        let started = started(pid);
        Tree { pid, started }
    }
}

impl ProcessTree for Tree {
    fn end(&self) {
        if self.started.is_some() && started(self.pid) == self.started {
            kill_tree(self.pid)
        }
    }
}

/// yt-dlp's Mac build is one process, and the deno and the ffmpeg it starts
/// are its children: a Pause in the middle of a merge has to end that too.
/// Each is stopped as it is found, so that none can start another behind the
/// walk. Then all of them are killed (`end_all`).
///
/// One round that finds nothing new is not the end of it: a process that
/// reads as stopped can still be finishing a `fork`, and its child is there a
/// moment later. So the walk ends with the second such round in a row, ten
/// milliseconds on. Ending with the first left one behind in one try of
/// twenty against a program that starts others all the time.
///
/// **Whatever was stopped is killed here, the first one too.** The shell
/// plugin waits on its child by `waitid`, which on a Mac answers for one that
/// is only stopped. It then holds the child's lock until the child ends, and
/// `CommandChild::kill`, which the caller runs next, waits for that lock.
fn kill_tree(pid: u32) {
    // SAFETY: a signal to a pid that was in the table a moment ago, and stays
    // there once it is stopped.
    let send = |p: u32, signal| unsafe {
        libc::kill(p as libc::pid_t, signal);
    };
    let stopped = stop_all(pid, table, |p| send(p, libc::SIGSTOP));
    end_all(&stopped, |p| send(p, libc::SIGKILL), ended);
}

/// Kills what `stop_all` stopped, the last found first, and each once the
/// ones it started have ended.
///
/// **Invariant (D264): nobody is left without a parent on the way.** A Mac
/// counts what ties a process group to the rest of its session, and counts
/// wrong where a parent goes first: its child is launchd's then, and the end
/// of that child is taken off a count it was never on. An app opened from
/// Finder starts with a count of one. At none, with anything in the group
/// still stopped, everything in the group is told to hang up, and the player
/// is in the same group as its downloads.
fn end_all(tree: &[(u32, u32)], mut kill: impl FnMut(u32), ended: impl Fn(u32) -> bool) {
    /// For the whole of it. One that will not go, held by a drive that has
    /// stopped answering, does not keep the others.
    const PATIENCE: Duration = Duration::from_millis(500);
    let until = Instant::now() + PATIENCE;
    for (p, _) in tree.iter().rev() {
        let left = || tree.iter().any(|(c, parent)| parent == p && !ended(*c));
        while left() && Instant::now() < until {
            std::thread::sleep(Duration::from_micros(200));
        }
        kill(*p);
    }
}

/// `kill_tree`'s walk: stops everything under `pid`, and it, and says what
/// that was, each with its parent, and parents before children.
fn stop_all(
    pid: u32,
    mut table: impl FnMut() -> Vec<(u32, u32)>,
    stop: impl Fn(u32),
) -> Vec<(u32, u32)> {
    /// Against a program that starts others without end.
    const ROUNDS: usize = 20;
    let mut stopped: Vec<u32> = Vec::new();
    let mut seen = Vec::new();
    let mut quiet = 0;
    for _ in 0..ROUNDS {
        seen = table();
        let mut new = descendants(pid, &seen);
        new.retain(|p| !stopped.contains(p));
        if new.is_empty() {
            quiet += 1;
            if quiet == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        } else {
            quiet = 0;
            new.iter().for_each(|p| stop(*p));
            stopped.extend(new);
        }
    }
    // One that is not in the last table has ended by itself.
    let row = |p: &u32| seen.iter().find(|(q, _)| q == p).copied();
    stopped.iter().filter_map(row).collect()
}

/// A file, by its drive and its number there.
type FileId = (u32, u64);

/// #111 on a Mac, where nothing refuses an open the way Windows does while a
/// copy is writing. FSEvents tells of a file when it is made and again when it
/// is closed, and of nothing in between: a slow copy looks settled from its
/// third second on, and this is all that says otherwise. It is any of three.
///
/// - **Finder's own mark**, which it puts on a file it has not finished. It
///   stays on one whose copy was cut off, which nobody has open any more.
/// - **It was changed a moment ago**, whoever by. Finder may leave a copy to a
///   program of the system's, whose files the next one cannot see.
/// - **Another program has it open to write in**, as on Linux (D194). Only
///   this user's programs can be seen.
///
/// The last is asked of `Looks`.
pub fn in_use(path: &Path) -> bool {
    static LOOKS: Looks = Looks(Mutex::new(None));
    let Ok(file) = std::fs::metadata(path) else {
        return false;
    };
    if marked_unfinished(path) || changed_just_now(&file) {
        return true;
    }
    LOOKS.find((file.dev() as u32, file.ino()), being_written)
}

/// How long one look at every program does for. It takes about ten
/// milliseconds, and a folder of a thousand songs asks a thousand times.
const FRESH: Duration = Duration::from_millis(250);
/// How long a look is waited for. Both together are less than the two seconds
/// that a file has been let be when it is asked about, so whoever has it open
/// had it open when the look began.
const LONGEST: Duration = Duration::from_secs(1);

/// The look at what every program has open, on a thread of its own. macOS
/// asks a file's own drive about it, whoever has it open and wherever it is,
/// and one on a server that has gone answers when the server does. The thread
/// that asks holds every watch (D218). So it goes on without the answer after
/// `LONGEST`, by the first two signs alone, and there is one such look at a
/// time, however many files are asked about behind it.
struct Looks(Mutex<Option<Look>>);

struct Look {
    began: Instant,
    files: Receiver<HashSet<FileId>>,
    /// When it was done, and what it saw.
    seen: Option<(Instant, HashSet<FileId>)>,
}

impl Looks {
    fn find(&self, file: FileId, look: impl FnOnce() -> HashSet<FileId> + Send + 'static) -> bool {
        let mut last = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let over = match last.as_ref() {
            None => true,
            Some(Look { seen: Some(s), .. }) => s.0.elapsed() > FRESH,
            // One that comes too late is from before the file was let be.
            Some(l) if l.began.elapsed() > LONGEST => {
                !matches!(l.files.try_recv(), Err(TryRecvError::Empty))
            }
            Some(_) => false,
        };
        if over {
            let (done, files) = channel();
            let began = Instant::now();
            // With no thread to be had there is no answer, as from a server.
            let _ = std::thread::Builder::new()
                .name("hp-open-files".into())
                .spawn(move || done.send(look()));
            *last = Some(Look {
                began,
                files,
                seen: None,
            });
        }
        let Some(l) = last.as_mut() else {
            return false;
        };
        if l.seen.is_none() {
            let left = LONGEST.checked_sub(l.began.elapsed());
            let files = left.and_then(|left| l.files.recv_timeout(left).ok());
            l.seen = files.map(|files| (Instant::now(), files));
        }
        l.seen
            .as_ref()
            .is_some_and(|(_, files)| files.contains(&file))
    }
}

/// Whether Finder has marked the file as one it is still writing: the type
/// `brok`, or one of the older `bzy ` to `bzy?` that Apple's headers name for
/// any program to use.
fn marked_unfinished(path: &Path) -> bool {
    let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let mut info = [0u8; 32];
    // SAFETY: NUL-terminated names, and the kernel is told how much room
    // there is.
    let got = unsafe {
        let name = c"com.apple.FinderInfo".as_ptr();
        libc::getxattr(c.as_ptr(), name, info.as_mut_ptr().cast(), info.len(), 0, 0)
    };
    got >= 4 && (info.starts_with(b"brok") || info.starts_with(b"bzy"))
}

/// Whether the file was written to in the last two seconds, which is as long
/// as the watch waits for quiet. By when anything of it changed and not by
/// when it says it was written, which a copy sets to the first one's. On a
/// stick those are one and the same (exFAT, FAT), so a copy that has set the
/// date is not held by this one there.
fn changed_just_now(file: &std::fs::Metadata) -> bool {
    let at = Duration::new(file.ctime().max(0) as u64, file.ctime_nsec().max(0) as u32);
    (std::time::UNIX_EPOCH + at)
        .elapsed()
        .is_ok_and(|ago| ago < Duration::from_secs(2))
}

/// `struct vnode_fdinfo` of `sys/proc_info.h`, which libc does not have: what
/// a descriptor may do, and the file behind it.
#[repr(C)]
struct OpenFile {
    flags: u32,
    _status: u32,
    _offset: libc::off_t,
    _kind: i32,
    _guard: u32,
    file: libc::vnode_info,
}

/// Every file that a program other than this one has open to write in.
fn being_written() -> HashSet<FileId> {
    let me = std::process::id() as libc::pid_t;
    let others = pids().into_iter().filter(|pid| *pid != me);
    others.flat_map(written_by).collect()
}

/// PROC_PIDFDVNODEINFO and FWRITE, which libc does not have either.
const OF_A_FILE: libc::c_int = 1;
const MAY_WRITE: u32 = 0x2;

fn written_by(pid: libc::pid_t) -> Vec<FileId> {
    let of_a_file = |fd: &libc::proc_fdinfo| fd.proc_fdtype == libc::PROX_FDTYPE_VNODE as u32;
    let file = |fd: libc::proc_fdinfo| {
        let size = size_of::<OpenFile>() as libc::c_int;
        // SAFETY: a struct of plain numbers, and the kernel is told its size.
        let (got, open) = unsafe {
            let mut open: OpenFile = zeroed();
            let at = (&raw mut open).cast();
            let got = libc::proc_pidfdinfo(pid, fd.proc_fd, OF_A_FILE, at, size);
            (got, open)
        };
        let stat = &open.file.vi_stat;
        let regular = stat.vst_mode & libc::S_IFMT == libc::S_IFREG;
        (got == size && open.flags & MAY_WRITE != 0 && regular)
            .then_some((stat.vst_dev, stat.vst_ino))
    };
    descriptors(pid)
        .into_iter()
        .filter(of_a_file)
        .filter_map(file)
        .collect()
}

/// What a program has open. None of another user's.
fn descriptors(pid: libc::pid_t) -> Vec<libc::proc_fdinfo> {
    let each = size_of::<libc::proc_fdinfo>();
    // SAFETY: as in `pids`, in bytes. The room is of plain numbers.
    unsafe {
        let ask = |at: *mut libc::c_void, room: usize| {
            libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, at, room as libc::c_int).max(0)
                as usize
        };
        let there = ask(std::ptr::null_mut(), 0) / each;
        if there == 0 {
            return Vec::new();
        }
        let mut fds: Vec<libc::proc_fdinfo> = (0..there + 16).map(|_| zeroed()).collect();
        let got = ask(fds.as_mut_ptr().cast(), fds.len() * each);
        fds.truncate(got / each);
        fds
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};

    /// Waits for something, five seconds at most.
    fn soon<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(found) = look() {
                return found;
            }
            assert!(Instant::now() < until, "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A program in a process group of its own. What these tests stop and
    /// kill is then never in the group of whoever runs them: on GitHub's Macs
    /// that is the runner, and a wrong order here took it down, log and all.
    fn apart(program: &str, args: &[&str]) -> Child {
        Command::new(program)
            .args(args)
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap()
    }

    /// A shell that starts others as fast as it can, `many` of them, for
    /// `mark` seconds each. It has started a few by the time this returns.
    fn busy(many: u32, mark: &str) -> Child {
        let start =
            format!("i=0; while [ $i -lt {many} ]; do i=$((i+1)); sleep {mark} & done; wait");
        let shell = apart("sh", &["-c", &start]);
        soon("it started nothing", || {
            (descendants(shell.id(), &table()).len() > 5).then_some(())
        });
        shell
    }

    /// A shell that starts a child, as yt-dlp starts ffmpeg, and the child.
    fn family() -> (Child, u32) {
        let shell = apart("sh", &["-c", "sleep 60 & wait"]);
        let child = soon("the shell never started sleep", || {
            descendants(shell.id(), &table()).get(1).copied()
        });
        (shell, child)
    }

    fn id(path: &Path) -> FileId {
        let meta = std::fs::metadata(path).unwrap();
        (meta.dev() as u32, meta.ino())
    }

    /// #111: a file another program is writing is in use, and one that is
    /// only being played is not. Two seconds are waited out first, in which
    /// any file is.
    #[test]
    fn a_file_is_in_use_while_another_program_writes_it() {
        let dir = std::env::temp_dir().join(format!("hp-in-use-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str| {
            let path = dir.join(name);
            std::fs::write(&path, b"x").unwrap();
            path
        };
        let (copied, played, ours) = (file("copied.mp3"), file("played.mp3"), file("ours.mp3"));
        assert!(in_use(&played), "written this moment");

        let hold = |how: &str, path: &Path| {
            apart(
                "sh",
                &[
                    "-c",
                    &format!("exec 3{how}'{}'; exec sleep 20", path.display()),
                ],
            )
        };
        let mut held = [hold(">>", &copied), hold("<", &played)];
        let _mine = std::fs::File::options().append(true).open(&ours).unwrap();
        soon("the writer never opened it", || {
            being_written().contains(&id(&copied)).then_some(())
        });
        std::thread::sleep(Duration::from_millis(2100));
        assert!(being_written().contains(&id(&copied)));
        // A look may come too late on a busy Mac, and is done without. The
        // next one is not.
        soon("no look ever said so", || in_use(&copied).then_some(()));
        assert!(!in_use(&played), "a reader");
        assert!(!in_use(&ours), "this program's own");
        assert!(!in_use(&dir.join("gone.mp3")));
        for child in &mut held {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        std::thread::sleep(Duration::from_millis(300));
        assert!(!in_use(&copied), "closed");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A look that waits for a server that has gone holds the first file up
    /// for a second and the ones behind it not at all, no second look is
    /// begun beside it, and what it says in the end is not listened to.
    #[test]
    fn a_look_that_does_not_come_back_is_done_without() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        let looks = Looks(Mutex::new(None));
        let begun = Arc::new(AtomicUsize::new(0));
        let (server, gone) = channel::<()>();
        let mut gone = Some(gone);
        let mut find = |file: FileId| {
            let (begun, gone) = (begun.clone(), gone.take());
            let started = Instant::now();
            let found = looks.find(file, move || {
                begun.fetch_add(1, Ordering::SeqCst);
                let of = gone.map_or(2, |server| server.recv().map_or(1, |_| 1));
                HashSet::from([(of, 1)])
            });
            (found, started.elapsed())
        };
        let (found, took) = find((1, 1));
        assert!(!found && took >= LONGEST, "{took:?}");
        for _ in 0..20 {
            let (found, took) = find((1, 1));
            assert!(!found && took < LONGEST / 2, "{took:?}");
        }
        assert_eq!(begun.load(Ordering::SeqCst), 1);
        server.send(()).unwrap();
        // The next look is one of its own, and does for a moment.
        soon("no look after the server was back", || {
            find((2, 1)).0.then_some(())
        });
        assert!(!find((1, 1)).0, "what the late one said");
        assert_eq!(begun.load(Ordering::SeqCst), 2);
        std::thread::sleep(FRESH * 2);
        assert!(find((2, 1)).0);
        assert_eq!(begun.load(Ordering::SeqCst), 3);
    }

    /// A copy of Finder's that was cut off, which no program has open and
    /// nobody has touched for a while.
    #[test]
    fn a_file_finder_has_not_finished_is_in_use() {
        let named = |n| format!("hp-brok-{}-{n}.mp3", std::process::id());
        let marks = [
            (b"brokMACS", true),
            (b"bzy MACS", true),
            (b"MP3 hook", false),
        ];
        let files = [0, 1, 2].map(|n| std::env::temp_dir().join(named(n)));
        for ((mark, _), path) in marks.iter().zip(&files) {
            std::fs::write(path, b"x").unwrap();
            let mut info = [0u8; 32];
            info[..8].copy_from_slice(*mark);
            let c = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
            let name = c"com.apple.FinderInfo".as_ptr();
            // SAFETY: NUL-terminated names, and as many bytes as there are.
            let set = unsafe { libc::setxattr(c.as_ptr(), name, info.as_ptr().cast(), 32, 0, 0) };
            assert_eq!(set, 0);
        }
        std::thread::sleep(Duration::from_millis(2100));
        for ((mark, want), path) in marks.iter().zip(&files) {
            assert_eq!(in_use(path), *want, "{}", mark.escape_ascii());
            std::fs::remove_file(path).unwrap();
            assert!(!marked_unfinished(path));
        }
    }

    #[test]
    fn this_process_and_its_parent_are_in_the_table() {
        let me = std::process::id();
        let parent = std::os::unix::process::parent_id();
        assert!(table().contains(&(me, parent)));
        assert!(started(me).is_some());
    }

    #[test]
    fn the_whole_tree_is_ended() {
        let (mut shell, child) = family();
        Tree::new(shell.id()).end();
        shell.wait().unwrap();
        // A parent stopped inside its `wait` still takes note of a child's
        // end, and the pid is gone. Not to see that as ended cost half a
        // second a stop, and the order with it.
        assert!(ended(shell.id()), "its parent has heard of it");
        soon("the child outlived the kill", || {
            started(child).is_none().then_some(())
        });
    }

    /// D221: a pid is this program's for as long as it was started when this
    /// program was. `sleep` stands in for whatever has the pid later.
    #[test]
    fn a_pid_that_has_gone_to_another_program_is_let_be() {
        let mut child = apart("sleep", &["60"]);
        let ours = Tree::new(child.id());
        assert!(ours.started.is_some());
        for started in [ours.started.map(|t| t - 1), None] {
            Tree { started, ..ours }.end();
        }
        std::thread::sleep(Duration::from_millis(100));
        assert!(child.try_wait().unwrap().is_none(), "a stranger was ended");
        ours.end();
        assert!(!child.wait().unwrap().success());
    }

    /// A child whose parent was stopped in the middle of its `fork` is in the
    /// table one look later, when nothing new was seen in between.
    #[test]
    fn a_child_that_shows_late_is_stopped_too() {
        let mut looks = 0;
        let table = || {
            looks += 1;
            let mut seen = vec![(10, 1), (11, 10)];
            if looks > 2 {
                seen.push((12, 11));
            }
            seen
        };
        let told = std::cell::RefCell::new(Vec::new());
        let stopped = stop_all(10, table, |p| told.borrow_mut().push(p));
        assert_eq!(stopped, [(10, 1), (11, 10), (12, 11)]);
        assert_eq!(*told.borrow(), [10, 11, 12]);
        assert_eq!(looks, 5, "two quiet looks in a row end it");
    }

    /// One that never stops starting others is given up on, not waited for.
    #[test]
    fn a_walk_without_end_ends() {
        let mut last = 10;
        let table = || {
            last += 1;
            (10..=last).map(|p| (p, p - 1)).collect()
        };
        assert_eq!(stop_all(10, table, |_| ()).len(), 21);
    }

    /// A program that starts others as fast as it can has none left. It stops
    /// at three hundred by itself, and they are gone in twenty seconds, for
    /// the day this fails.
    #[test]
    fn none_is_started_behind_the_walk() {
        let mark = format!("20.{}", std::process::id());
        let mut shell = busy(300, &mark);
        Tree::new(shell.id()).end();
        shell.wait().unwrap();
        soon("some outlived the kill", || {
            let left = Command::new("pgrep")
                .args(["-f", &format!("sleep {mark}")])
                .output()
                .unwrap();
            left.stdout.is_empty().then_some(())
        });
    }

    /// Nobody goes before the ones it started have gone, however long they
    /// take, and nobody waits for one that is not its own.
    #[test]
    fn a_parent_goes_after_its_children() {
        // 10 started 11 and 13, and 11 started 12.
        let tree = [(10, 1), (11, 10), (13, 10), (12, 11)];
        let killed = std::cell::RefCell::new(Vec::new());
        let looks = std::cell::Cell::new(0);
        let gone = |p| {
            looks.set(looks.get() + 1);
            assert!(killed.borrow().contains(&p), "{p} was never asked to go");
            looks.get() % 3 == 0 // each takes a while
        };
        let kill = |p| {
            let waited = [(12, 0), (13, 0), (11, 3)]
                .iter()
                .any(|w| *w == (p, looks.get()));
            assert!(waited || p == 10, "{p} after {} looks", looks.get());
            killed.borrow_mut().push(p);
        };
        end_all(&tree, kill, gone);
        assert_eq!(*killed.borrow(), [12, 13, 11, 10]);
    }

    /// One that will not go does not save the others.
    #[test]
    fn all_are_killed_though_one_will_not_go() {
        let mut killed = Vec::new();
        let start = Instant::now();
        let tree = [(10, 1), (11, 10), (12, 11)];
        end_all(&tree, |p| killed.push(p), |_| false);
        assert_eq!(killed, [12, 11, 10]);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    /// D264: the player is in one group with its downloads, and the end of
    /// one is not to reach it. Here a `sleep` is in the group of a tree that
    /// is ended, and has to be there afterwards, with the group's count down
    /// by the tree's first process and no other. It can only fail where
    /// launchd is in the session, as for an app opened from Finder and on
    /// GitHub's Macs; from a terminal it passes whatever the order.
    #[test]
    fn what_is_beside_the_tree_is_not_told_to_hang_up() {
        let mut shell = busy(100, "21");
        let mut beside = Command::new("sleep")
            .arg("60")
            .process_group(shell.id() as i32)
            .spawn()
            .unwrap();
        let ties = |c: &Child| info(c.id()).map(|i| i.pbi_pjobc as i32);
        let before = ties(&beside).unwrap();
        Tree::new(shell.id()).end();
        shell.wait().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let after = ties(&beside);
        let _ = beside.kill();
        let ended = beside.wait().unwrap();
        assert_eq!(after, Some(before - 1), "{ended}");
    }
}
