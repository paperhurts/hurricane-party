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
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
    PROCESS_TERMINATE,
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
    fn open(pid: u32) -> windows::core::Result<Process> {
        let rights = PROCESS_SET_QUOTA | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION;
        // SAFETY: opens a handle no child inherits; `drop` closes it.
        unsafe { OpenProcess(rights, false, pid) }.map(Process)
    }

    /// When it was started, in Windows' own ticks.
    fn started(&self) -> Option<u64> {
        let [mut made, mut left, mut kernel, mut user] = [FILETIME::default(); 4];
        // SAFETY: four times to fill, all of which outlive the call.
        unsafe { GetProcessTimes(self.0, &mut made, &mut left, &mut kernel, &mut user) }.ok()?;
        Some(u64::from(made.dwHighDateTime) << 32 | u64::from(made.dwLowDateTime))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: opened in `open`, and closed nowhere else.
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
            if theirs.started() >= ours.started() && children_of(pid).contains(&child) {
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
        JobObjectBasicAccountingInformation, QueryInformationJobObject,
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    };

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// How many processes are in the job now.
    fn alive(tree: &JobTree) -> u32 {
        let job = tree.job.as_ref().expect("not in a job");
        let mut said = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: the structure this class of information fills, with its
        // size.
        unsafe {
            QueryInformationJobObject(
                Some(job.0),
                JobObjectBasicAccountingInformation,
                (&raw mut said).cast(),
                size_of_val(&said) as u32,
                None,
            )
        }
        .unwrap();
        said.ActiveProcesses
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
        Command::new(in_system_folder("cmd.exe").unwrap())
            .args(["/d", "/q", "/c", "set /p x= & ping -n 60 127.0.0.1 > nul"])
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
        until("the shell never started its program", || alive(&tree) >= 2);

        tree.end();
        assert!(!ours.wait().unwrap().success());
        until("what the shell started outlived it", || alive(&tree) == 0);
        assert!(other.try_wait().unwrap().is_none(), "another tree went too");
        assert!(alive(&others) > 0, "another tree went too");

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
            !children_of(ours.id()).is_empty()
        });
        let tree = JobTree::new(ours.id());
        assert!(alive(&tree) >= 2, "its program was left out of the job");
        tree.end();
        ours.wait().unwrap();
        until("what the shell started outlived it", || alive(&tree) == 0);
    }

    /// D221: a tree nobody holds any more is ended. When the app goes, its
    /// handles are closed for it, and this is what a closed handle does.
    #[test]
    fn a_tree_that_is_let_go_is_ended() {
        let mut ours = shell();
        let tree = JobTree::new(ours.id());
        go(&mut ours);
        until("the shell never started its program", || alive(&tree) >= 2);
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

    /// The real binary, as D117 asked for it: yt-dlp's bootloader is in the
    /// job before it has started the process that downloads, and both are
    /// ended. It is pointed at a port on this machine that takes the call and
    /// never answers. `cargo test --lib -- --ignored the_real_yt_dlp`.
    #[test]
    #[ignore = "runs the bundled yt-dlp, which CI does not fetch for its tests"]
    fn the_real_yt_dlp_is_two_processes_and_both_are_ended() {
        let quiet = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/video", quiet.local_addr().unwrap());
        let exe = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("binaries/yt-dlp-x86_64-pc-windows-msvc.exe");
        let mut ytdlp = Command::new(exe)
            .args(["--ignore-config", "--no-plugin-dirs", "--simulate", "--"])
            .arg(url)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let tree = JobTree::new(ytdlp.id());
        until("the downloader never joined the job", || alive(&tree) >= 2);
        let pressed = Instant::now();
        tree.end();
        ytdlp.wait().unwrap();
        until("the downloader outlived the kill", || alive(&tree) == 0);
        println!("both ended in {:?}", pressed.elapsed());
    }
}
