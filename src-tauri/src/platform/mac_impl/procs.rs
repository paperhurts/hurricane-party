//! Processes on a Mac, read through libproc (#187, D264): Linux's way of
//! ending a download (D117, D221), with the Mac's own calls under it.

use super::super::family::descendants;
use super::super::ProcessTree;
use std::mem::{size_of, zeroed};

/// What the kernel says of a process: its parent, and when it was started.
/// None for one that has ended, and for another user's.
fn info(pid: u32) -> Option<libc::proc_bsdinfo> {
    // SAFETY: a struct of plain numbers, and the kernel is told its size.
    unsafe {
        let mut info: libc::proc_bsdinfo = zeroed();
        let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let at = (&raw mut info).cast();
        let got = libc::proc_pidinfo(pid as libc::c_int, libc::PROC_PIDTBSDINFO, 0, at, size);
        (got == size).then_some(info)
    }
}

/// When a process was started, in microseconds. The same for as long as it
/// lives, whatever program it goes on to run.
fn started(pid: u32) -> Option<u64> {
    info(pid).map(|i| i.pbi_start_tvsec * 1_000_000 + i.pbi_start_tvusec)
}

/// Every pid of this user's and its parent, as they are now.
fn table() -> Vec<(u32, u32)> {
    // SAFETY: asked for a number first, then given room for that many and
    // some more, and told how much room there is.
    let pids = unsafe {
        let there = libc::proc_listallpids(std::ptr::null_mut(), 0).max(0) as usize;
        let mut pids: Vec<libc::pid_t> = vec![0; there + 64];
        let room = (pids.len() * size_of::<libc::pid_t>()) as libc::c_int;
        let got = libc::proc_listallpids(pids.as_mut_ptr().cast(), room);
        pids.truncate(got.max(0) as usize);
        pids
    };
    pids.into_iter()
        .filter_map(|p| {
            let pid = u32::try_from(p).ok()?;
            Some((pid, info(pid)?.pbi_ppid))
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
/// walk. Then all of them are killed.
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
    // SAFETY, both times: a signal to a pid that was in the table a moment
    // ago, and stays there once it is stopped.
    let stop = |p: u32| unsafe {
        libc::kill(p as libc::pid_t, libc::SIGSTOP);
    };
    for p in stop_all(pid, table, stop) {
        unsafe { libc::kill(p as libc::pid_t, libc::SIGKILL) };
    }
}

/// `kill_tree`'s walk: stops everything under `pid`, and it, and says what
/// that was.
fn stop_all(pid: u32, mut table: impl FnMut() -> Vec<(u32, u32)>, stop: impl Fn(u32)) -> Vec<u32> {
    /// Against a program that starts others without end.
    const ROUNDS: usize = 20;
    let mut stopped: Vec<u32> = Vec::new();
    let mut quiet = 0;
    for _ in 0..ROUNDS {
        let mut new = descendants(pid, &table());
        new.retain(|p| !stopped.contains(p));
        if new.is_empty() {
            quiet += 1;
            if quiet == 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        } else {
            quiet = 0;
            new.iter().for_each(|p| stop(*p));
            stopped.extend(new);
        }
    }
    stopped
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command};
    use std::time::{Duration, Instant};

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

    /// A shell that starts a child, as yt-dlp starts ffmpeg, and the child.
    fn family() -> (Child, u32) {
        let shell = Command::new("sh")
            .args(["-c", "sleep 60 & wait"])
            .spawn()
            .unwrap();
        let child = soon("the shell never started sleep", || {
            descendants(shell.id(), &table()).get(1).copied()
        });
        (shell, child)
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
        soon("the child outlived the kill", || {
            started(child).is_none().then_some(())
        });
    }

    /// D221: a pid is this program's for as long as it was started when this
    /// program was. `sleep` stands in for whatever has the pid later.
    #[test]
    fn a_pid_that_has_gone_to_another_program_is_let_be() {
        let mut child = Command::new("sleep").arg("60").spawn().unwrap();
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
        assert_eq!(stopped, [10, 11, 12]);
        assert_eq!(*told.borrow(), stopped);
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
        let start = format!("i=0; while [ $i -lt 300 ]; do i=$((i+1)); sleep {mark} & done; wait");
        let mut busy = Command::new("sh")
            .args(["-c", &start])
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        soon("it started nothing", || {
            (descendants(busy.id(), &table()).len() > 5).then_some(())
        });
        Tree::new(busy.id()).end();
        busy.wait().unwrap();
        soon("some outlived the kill", || {
            let left = Command::new("pgrep")
                .args(["-f", &format!("sleep {mark}")])
                .output()
                .unwrap();
            left.stdout.is_empty().then_some(())
        });
    }
}
