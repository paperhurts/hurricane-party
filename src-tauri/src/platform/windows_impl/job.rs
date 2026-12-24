//! Ending what the app started, and nothing else (D221).
//!
//! A job object is Windows' own word for a program and everything it starts.
//! A process put in one is joined there by every process it goes on to start,
//! by the kernel, as they start. Ending the job ends exactly those. The other
//! way to find a tree, and the one D117 used (`taskkill /T`), is to read the
//! process table for whose parent is whose. That table is a list of numbers:
//! a parent's number is kept after the parent has gone, and Windows gives
//! numbers out again, so a program whose long-gone parent once had the number
//! a download has now is in the download's tree by that reading, and is ended
//! with it.

use super::super::ProcessTree;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, PROCESS_ACCESS_RIGHTS,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
};

/// A job object that ends what is in it when its last handle closes. This is
/// the only handle, so that is when this is dropped, or when the app itself
/// has gone, however it went: closed, crashed, or ended from outside.
struct Job(HANDLE);

// SAFETY: a job handle is a number the kernel looks up; any thread of the
// process may use it or close it, and it is closed once, in `drop`.
unsafe impl Send for Job {}

/// A process, opened. While it is open its number is given to no other.
struct Process(HANDLE);

impl Process {
    /// To put it in a job, and end it.
    fn open(pid: u32) -> windows::core::Result<Process> {
        let rights = PROCESS_SET_QUOTA | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION;
        Process::with(rights, pid)
    }

    /// Only to ask about it.
    fn look(pid: u32) -> windows::core::Result<Process> {
        Process::with(PROCESS_QUERY_LIMITED_INFORMATION, pid)
    }

    fn with(rights: PROCESS_ACCESS_RIGHTS, pid: u32) -> windows::core::Result<Process> {
        // SAFETY: opens a handle no child inherits; `drop` closes it.
        unsafe { OpenProcess(rights, false, pid) }.map(Process)
    }

    /// When it was started, in Windows' own ticks.
    fn started(&self) -> Option<u64> {
        let [mut made, mut left, mut kernel, mut user] = [FILETIME::default(); 4];
        // SAFETY: four times to fill, all of which outlive the call.
        unsafe { GetProcessTimes(self.0, &mut made, &mut left, &mut kernel, &mut user) }.ok()?;
        Some(ticks(made))
    }

    /// The program it runs, by its whole path.
    fn program(&self) -> Option<String> {
        let mut path = [0u16; 1024];
        let mut len = path.len() as u32;
        let into = PWSTR(path.as_mut_ptr());
        // SAFETY: the call is told how much room there is, and says how much
        // it used.
        unsafe { QueryFullProcessImageNameW(self.0, PROCESS_NAME_WIN32, into, &mut len) }.ok()?;
        Some(String::from_utf16_lossy(&path[..len as usize]))
    }
}

fn ticks(t: FILETIME) -> u64 {
    u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)
}

/// Whether a process started at `theirs`, whose parent had our child's
/// number, was started by our child, itself started at `ours`: not before it,
/// and not after `now`. The second is for a clock that has been set back: a
/// program from before that says it was started later than it was.
fn is_its_child(ours: Option<u64>, theirs: Option<u64>, now: u64) -> bool {
    matches!((ours, theirs), (Some(ours), Some(theirs)) if (ours..=now).contains(&theirs))
}

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: opened in `with`, and closed nowhere else.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// The processes whose parent had this number when they were started.
fn children_of(pid: u32) -> Vec<u32> {
    let mut found = Vec::new();
    // SAFETY: a snapshot of the process table, read to its end and closed.
    // The entry says its own size, as the calls require.
    unsafe {
        let Ok(table) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return found;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut read = Process32FirstW(table, &mut entry);
        while read.is_ok() {
            if entry.th32ParentProcessID == pid {
                found.push(entry.th32ProcessID);
            }
            read = Process32NextW(table, &mut entry);
        }
        let _ = CloseHandle(table);
    }
    found
}

/// Whether `child` is a helper `parent` has started: the same program, both
/// running (D232). Asked with both open, so that neither number can go to
/// another program. Not by when they were started, as a download's child is
/// (`is_its_child`): a helper can be started hours after its parent, and a
/// clock set back in between would make it no child for as long as it runs.
/// Nothing is ended on this answer, so being the same program is enough.
pub fn is_helper(parent: u32, child: u32) -> bool {
    let (Ok(ours), Ok(theirs)) = (Process::look(parent), Process::look(child)) else {
        return false;
    };
    let same = matches!(
        (ours.program(), theirs.program()),
        (Some(ours), Some(theirs)) if ours.eq_ignore_ascii_case(&theirs)
    );
    // Last: it reads the whole process table.
    same && children_of(parent).contains(&child)
}

impl Job {
    /// A new job with this process in it, and with whatever it had time to
    /// start before it was. yt-dlp starts its downloader a tenth of a second
    /// after it is started itself, which on a machine with every core busy
    /// is not always longer than getting here takes.
    fn holding(pid: u32) -> windows::core::Result<Job> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the job has no name and no attributes, so nothing else can
        // open it and no child inherits it. `limits` is the structure this
        // class of information takes, and outlives the call that is told its
        // size.
        let job = unsafe {
            let job = Job(CreateJobObjectW(None, PCWSTR::null())?);
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )?;
            job
        };
        let ours = Process::open(pid)?;
        job.take(&ours)?;
        // From here on the kernel puts in what it starts. What it started
        // before is looked for once, and is believed to be its child only if
        // it was started after it: its number has been its own since then.
        // Asked again with the child open, so that the number has not gone to
        // another program between the two.
        for child in children_of(pid) {
            let Ok(theirs) = Process::open(child) else {
                continue;
            };
            // SAFETY: reads the clock.
            let now = ticks(unsafe { GetSystemTimePreciseAsFileTime() });
            if is_its_child(ours.started(), theirs.started(), now)
                && children_of(pid).contains(&child)
            {
                // Refused for one the kernel has put in already.
                let _ = job.take(&theirs);
            }
        }
        Ok(job)
    }

    fn take(&self, process: &Process) -> windows::core::Result<()> {
        // SAFETY: both handles are open for as long as their owners are.
        unsafe { AssignProcessToJobObject(self.0, process.0) }
    }

    fn end(&self) {
        // SAFETY: the handle is open for as long as this is.
        let _ = unsafe { TerminateJobObject(self.0, 1) };
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: opened in `holding`, and closed nowhere else.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// A program the app has just started, in a job of its own.
pub struct JobTree {
    /// `None` when Windows would not put it in one, which has not been seen:
    /// it is what a process that has already gone answers.
    job: Option<Job>,
    pid: u32,
}

impl JobTree {
    /// Hold a process the caller has just started and still has a handle to:
    /// while it has, no other process can be given this number.
    pub fn new(pid: u32) -> JobTree {
        let job = Job::holding(pid)
            .inspect_err(|e| eprintln!("a program could not be put in a job: {e}"))
            .ok();
        JobTree { job, pid }
    }
}

impl ProcessTree for JobTree {
    fn end(&self) {
        match &self.job {
            Some(job) => job.end(),
            None => taskkill(self.pid),
        }
    }
}

/// D117's way, kept for a program that is in no job: to end the bootloader
/// alone would leave the downloader writing the file a Resume opens next.
fn taskkill(pid: u32) {
    use std::os::windows::process::CommandExt;
    // No window: a console flashing up on a Pause would be a bug of its own.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Some(exe) = in_system_folder("taskkill.exe") else {
        return;
    };
    let _ = std::process::Command::new(exe)
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// One of Windows' own programs, by its whole path. By name alone, the
/// folder the app is in is searched before Windows' own, and the app is a
/// zip a person unpacks wherever they like: into Downloads, beside whatever
/// else has landed there.
fn in_system_folder(exe: &str) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buffer = [0u16; 260];
    // SAFETY: the call is told the buffer's length by the slice.
    let len = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
    let folder = buffer.get(..len).filter(|f| !f.is_empty())?;
    Some(std::path::PathBuf::from(std::ffi::OsString::from_wide(folder)).join(exe))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};
    use windows::Win32::System::JobObjects::{
        JobObjectBasicProcessIdList, QueryInformationJobObject,
    };

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// The programs in the job now, by file name. By name and not by number:
    /// every console program started with no window has a `conhost.exe` of its
    /// own in the job long before it starts anything itself.
    fn alive(tree: &JobTree) -> Vec<String> {
        #[repr(C)]
        #[derive(Default)]
        struct Pids {
            assigned: u32,
            listed: u32,
            pids: [usize; 32],
        }
        let job = tree.job.as_ref().expect("not in a job");
        let mut said = Pids::default();
        // SAFETY: the structure this class of information fills, with room
        // for 32, and its size.
        unsafe {
            QueryInformationJobObject(
                Some(job.0),
                JobObjectBasicProcessIdList,
                (&raw mut said).cast(),
                size_of_val(&said) as u32,
                None,
            )
        }
        .unwrap();
        let listed = &said.pids[..said.listed as usize];
        listed.iter().map(|pid| name_of(*pid as u32)).collect()
    }

    /// The file name of a program, or of one that has just gone, nothing.
    fn name_of(pid: u32) -> String {
        let path = Process::open(pid).ok().and_then(|p| p.program());
        let path = path.unwrap_or_default();
        path.rsplit('\\').next().unwrap_or_default().to_lowercase()
    }

    fn has(names: &[String], program: &str) -> bool {
        names.iter().any(|n| n == program)
    }

    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let give_up = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < give_up, "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A shell that waits for a line, then starts a program that runs for a
    /// minute, as yt-dlp's bootloader starts the downloader.
    fn shell() -> Child {
        shell_that("set /p x= & ping -n 60 127.0.0.1 > nul")
    }

    fn shell_that(does: &str) -> Child {
        Command::new(in_system_folder("cmd.exe").unwrap())
            .args(["/d", "/q", "/c", does])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn go(shell: &mut Child) {
        shell.stdin.as_mut().unwrap().write_all(b"\r\n").unwrap();
    }

    /// D232: a helper is the same program and was started by the one asked
    /// about: not another of the same program that only runs beside it, and
    /// not a different program it started.
    #[test]
    fn a_helper_is_the_same_program_started_by_it() {
        let mut one = shell_that("set /p x= & cmd /d /q /c set /p y=");
        let mut other = shell();
        let trees = [&one, &other].map(|s| JobTree::new(s.id()));
        go(&mut one);
        let mut helper = None;
        until("the shell never started another", || {
            let started = children_of(one.id());
            helper = started.into_iter().find(|pid| name_of(*pid) == "cmd.exe");
            helper.is_some()
        });
        let helper = helper.unwrap();
        assert!(is_helper(one.id(), helper));
        assert!(!is_helper(other.id(), helper));
        assert!(!is_helper(one.id(), other.id()));
        assert!(!is_helper(helper, one.id()));
        assert!(!is_helper(one.id(), one.id()));
        // This test started the shell, and is another program.
        assert!(children_of(std::process::id()).contains(&one.id()));
        assert!(!is_helper(std::process::id(), one.id()));
        for (tree, shell) in trees.iter().zip([&mut one, &mut other]) {
            tree.end();
            shell.wait().unwrap();
        }
    }

    /// D221: the program and what it started are ended, and a program the
    /// app started for something else is not. Every process here is one this
    /// test started, and is ended through its own handle or its own job.
    #[test]
    fn ending_a_tree_ends_what_it_started_and_nothing_else() {
        let mut other = shell();
        go(&mut other);
        let others = JobTree::new(other.id());

        let mut ours = shell();
        let tree = JobTree::new(ours.id());
        go(&mut ours);
        for tree in [&tree, &others] {
            until("the shell never started its program", || {
                has(&alive(tree), "ping.exe")
            });
        }

        tree.end();
        assert!(!ours.wait().unwrap().success());
        until("what the shell started outlived it", || {
            alive(&tree).is_empty()
        });
        assert!(other.try_wait().unwrap().is_none(), "another tree went too");
        assert!(has(&alive(&others), "ping.exe"), "another tree went too");

        others.end();
        other.wait().unwrap();
    }

    /// D221: what a program had already started when it was put in its job is
    /// put in with it, so a busy machine does not leave a downloader behind.
    #[test]
    fn what_was_started_first_is_held_too() {
        let mut ours = shell();
        go(&mut ours);
        until("the shell never started its program", || {
            children_of(ours.id())
                .iter()
                .any(|child| name_of(*child) == "ping.exe")
        });
        let tree = JobTree::new(ours.id());
        assert!(
            has(&alive(&tree), "ping.exe"),
            "its program was left out of the job"
        );
        tree.end();
        ours.wait().unwrap();
        until("what the shell started outlived it", || {
            alive(&tree).is_empty()
        });
    }

    /// D221: a program that only has its number for a parent is left alone:
    /// one started before ours was, one that says it was started after now,
    /// which is a clock set back since, and one that says nothing.
    #[test]
    fn only_a_program_started_since_is_its_child() {
        assert!(is_its_child(Some(100), Some(100), 100));
        assert!(is_its_child(Some(100), Some(150), 200));
        assert!(!is_its_child(Some(100), Some(99), 200));
        assert!(!is_its_child(Some(100), Some(201), 200));
        assert!(!is_its_child(Some(100), None, 200));
        assert!(!is_its_child(None, Some(150), 200));
        assert!(!is_its_child(None, None, 200));
    }

    /// D221: a tree nobody holds any more is ended. When the app goes, its
    /// handles are closed for it, and this is what a closed handle does.
    #[test]
    fn a_tree_that_is_let_go_is_ended() {
        let mut ours = shell();
        let tree = JobTree::new(ours.id());
        go(&mut ours);
        until("the shell never started its program", || {
            has(&alive(&tree), "ping.exe")
        });
        drop(tree);
        until("it outlived the last hold on it", || {
            ours.try_wait().unwrap().is_some()
        });
    }

    #[test]
    fn windows_own_programs_are_named_by_their_whole_path() {
        let exe = in_system_folder("taskkill.exe").unwrap();
        assert!(exe.is_absolute() && exe.is_file(), "{}", exe.display());
    }

    /// The real binary, as D117 asked for it: yt-dlp is two processes of one
    /// name, the bootloader and the downloader it starts, and both are ended.
    /// It is pointed at a port on this machine that takes the call and never
    /// answers. `cargo test --lib -- --ignored --nocapture the_real_yt_dlp`.
    #[test]
    #[ignore = "runs the bundled yt-dlp, which CI does not fetch for its tests"]
    fn the_real_yt_dlp_is_two_processes_and_both_are_ended() {
        let quiet = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/video", quiet.local_addr().unwrap());
        let exe = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("binaries/yt-dlp-x86_64-pc-windows-msvc.exe");
        // And what it unpacks goes with it (D226).
        let under = std::env::temp_dir().join(format!("hp-real-{}", std::process::id()));
        let unpacked = crate::unpacked::Unpacked::new(&under).unwrap();
        let folder = unpacked.path().to_path_buf();
        let mut ytdlp = Command::new(exe)
            .envs(crate::unpacked::TEMP_NAMES.map(|name| (name, &folder)))
            .args(["--ignore-config", "--no-plugin-dirs", "--simulate", "--"])
            .arg(url)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let tree = JobTree::new(ytdlp.id());
        until("the downloader never joined the job", || {
            alive(&tree)
                .iter()
                .filter(|n| n.starts_with("yt-dlp"))
                .count()
                == 2
        });
        let names = alive(&tree);
        let pressed = Instant::now();
        tree.end();
        ytdlp.wait().unwrap();
        until("the downloader outlived the kill", || {
            alive(&tree).is_empty()
        });
        println!("{names:?} ended in {:?}", pressed.elapsed());
        let files = std::fs::read_dir(&folder).unwrap().count();
        assert!(files > 1, "it unpacked itself somewhere else");
        let pressed = Instant::now();
        drop(unpacked);
        assert!(!folder.exists(), "what it unpacked is still there");
        println!("what it unpacked went in {:?}", pressed.elapsed());
        let _ = std::fs::remove_dir(&under);
    }
}
