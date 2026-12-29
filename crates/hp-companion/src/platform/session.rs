//! What he shares with the player on Linux and a Mac: its sockets, that there
//! is only ever one of him (D157), and its asking him to leave (D161). All of
//! it is in a folder that is this person's alone (D195), so nobody else's
//! program can answer for the player or send him off.

use hp_control::viz::is_pipe_name;
use hp_control::{socket_path, COMPANION_LEAVE_EVENT};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::path::{Path, PathBuf};

/// The file he holds locked while he is here.
const ONLY_ONE: &str = "hurricane-party-companion.lock";

fn me() -> u32 {
    // SAFETY: no arguments, cannot fail.
    unsafe { libc::geteuid() }
}

/// Where the player keeps its sockets, by the player's own rule
/// (`src-tauri/src/platform/pipe.rs`): on a Mac `~/Library/Caches`, whatever
/// the program was started from.
#[cfg(target_os = "macos")]
fn dir() -> PathBuf {
    std::env::home_dir()
        .unwrap_or_default()
        .join("Library/Caches")
}

/// Where the player keeps its sockets, by the player's own rule
/// (`src-tauri/src/platform/pipe.rs`, D195): `$XDG_RUNTIME_DIR`, or without
/// one a folder of this person's own in the temp folder.
#[cfg(not(target_os = "macos"))]
fn dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|d| d.is_absolute())
        .unwrap_or_else(|| std::env::temp_dir().join(format!("hurricane-party-{}", me())))
}

/// That folder, made if it is the fallback and he is here before the player,
/// and refused if it is not this person's alone.
fn private_dir() -> io::Result<PathBuf> {
    let d = dir();
    if !d.exists() {
        std::fs::DirBuilder::new().mode(0o700).create(&d)?;
    }
    let meta = std::fs::symlink_metadata(&d)?;
    if !meta.is_dir() || meta.uid() != me() || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not this user's alone", d.display()),
        ));
    }
    Ok(d)
}

/// The socket for one of the player's pipe names; a name that is a path
/// already, as `subscribe_viz` answers here, is itself.
pub fn endpoint(name: &str) -> String {
    if Path::new(name).is_absolute() {
        return name.to_string();
    }
    socket_path(name, &dir()).to_string_lossy().into_owned()
}

/// Whether `subscribe_viz` answered with a stream of the player's (D217): a
/// viz socket, in the player's folder, by a name the player makes.
pub fn is_stream(answer: &str) -> bool {
    stream_in(answer, &dir())
}

fn stream_in(answer: &str, dir: &Path) -> bool {
    let Some(name) = Path::new(answer)
        .file_name()
        .and_then(|f| f.to_str())
        .and_then(|f| f.strip_suffix(".sock"))
    else {
        return false;
    };
    let pipe = format!(r"\\.\pipe\{name}");
    // The whole path as it would be made, and not only the folder, so there
    // is one way to write it down and it is the player's.
    is_pipe_name(&pipe) && socket_path(&pipe, dir).as_os_str() == answer
}

/// Open one of the player's sockets. A socket is read and written alike, so
/// `write` has nothing to ask for here. One that another person's program
/// answers on is not the player's (D217).
pub fn open_pipe(name: &str, _write: bool) -> io::Result<File> {
    let stream = UnixStream::connect(endpoint(name))?;
    let file = File::from(OwnedFd::from(stream));
    match peer(&file) {
        Some((_, uid)) if uid == me() => Ok(file),
        _ => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "another person's program answered",
        )),
    }
}

/// The player's process id, from its end of the socket.
pub fn pipe_server(pipe: &File) -> Option<u32> {
    let (pid, _) = peer(pipe)?;
    u32::try_from(pid).ok().filter(|pid| *pid != 0)
}

/// Who is at the other end, as the kernel wrote it down: process and person.
#[cfg(target_os = "linux")]
fn peer(socket: &File) -> Option<(libc::pid_t, libc::uid_t)> {
    // SAFETY: three numbers, for which nothing is a value.
    let who: libc::ucred = unsafe { said_of(socket, libc::SOL_SOCKET, libc::SO_PEERCRED)? };
    Some((who.pid, who.uid))
}

/// Who is at the other end, as the kernel wrote it down: process and person.
/// The process is nobody's once it has gone.
#[cfg(target_os = "macos")]
fn peer(socket: &File) -> Option<(libc::pid_t, libc::uid_t)> {
    // SAFETY: numbers, for which nothing is a value.
    let who: libc::xucred = unsafe { said_of(socket, libc::SOL_LOCAL, libc::LOCAL_PEERCRED)? };
    let pid: Option<libc::pid_t> = unsafe { said_of(socket, libc::SOL_LOCAL, libc::LOCAL_PEERPID) };
    (who.cr_version == libc::XUCRED_VERSION).then_some((pid.unwrap_or(0), who.cr_uid))
}

/// What the kernel says of a socket.
///
/// # Safety
/// All zeros has to be a value of `T`, and `T` what `what` is answered with.
unsafe fn said_of<T>(socket: &File, level: libc::c_int, what: libc::c_int) -> Option<T> {
    let mut said: T = std::mem::zeroed();
    let mut len = size_of::<T>() as libc::socklen_t;
    // The caller holds the socket open, and the answer is of the length given.
    let got = libc::getsockopt(
        socket.as_raw_fd(),
        level,
        what,
        (&raw mut said).cast(),
        &mut len,
    );
    (got == 0).then_some(said)
}

/// Whether this is the only Cap'n: a file locked for the life of the process.
/// The kernel lets it go however he ends, so one left behind means nothing. A
/// second one started by the switch or by hand finds it held, and leaves.
pub fn only_one() -> bool {
    match private_dir() {
        Ok(d) => only_one_in(&d.join(ONLY_ONE)).is_none_or(|held| {
            // Never closed: the lock is his until he exits.
            held.map(std::mem::forget).is_some()
        }),
        Err(_) => true, // cannot tell: better one extra than none
    }
}

/// The lock at `path`: held now, or `Some(None)` when another holds it, or
/// `None` when it cannot be told.
fn only_one_in(path: &Path) -> Option<Option<File>> {
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .ok()?;
    match f.try_lock() {
        Ok(()) => Some(Some(f)),
        Err(std::fs::TryLockError::WouldBlock) => Some(None),
        Err(std::fs::TryLockError::Error(_)) => None,
    }
}

/// The player's request to leave (D161): a socket he listens on while he is
/// here, which the player writes to. The one left by an earlier Cap'n is
/// replaced, and what it had been sent goes with it, so an old request never
/// sends this one home. Nothing answers on it once he has gone, however he
/// went, which is how the player knows there is no one to ask.
pub struct Leave {
    socket: Option<UnixDatagram>,
    asked: std::cell::Cell<bool>,
}

impl Leave {
    pub fn new() -> Leave {
        Leave::at(private_dir().map(|d| socket_path(COMPANION_LEAVE_EVENT, &d)))
    }

    fn at(path: io::Result<PathBuf>) -> Leave {
        let listen = |path: PathBuf| {
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
            let socket = UnixDatagram::bind(&path)?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            socket.set_nonblocking(true)?;
            Ok(socket)
        };
        Leave {
            socket: path
                .and_then(listen)
                .inspect_err(|e| eprintln!("hp-companion: the player's box cannot reach him ({e})"))
                .ok(),
            asked: false.into(),
        }
    }

    /// Whether the player has asked him to go.
    pub fn asked(&self) -> bool {
        if let Some(s) = &self.socket {
            if s.recv(&mut [0; 16]).is_ok() {
                self.asked.set(true);
            }
        }
        self.asked.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    /// A folder of this test's own, so nothing here reaches a real Cap'n or a
    /// player that is running.
    fn folder(what: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hp-companion-{}-{what}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir(&d).unwrap();
        d
    }

    /// What the player's box does (src-tauri's ask_companion_to_leave).
    fn ask(path: &Path) -> io::Result<usize> {
        UnixDatagram::unbound()?.send_to(b"leave", path)
    }

    #[test]
    fn he_hears_the_player_ask_and_a_new_cap_n_starts_clear() {
        let d = folder("leave");
        let path = d.join("leave.sock");
        assert!(ask(&path).is_err(), "nobody is here");
        let leave = Leave::at(Ok(path.clone()));
        assert!(!leave.asked(), "nobody has asked yet");
        ask(&path).unwrap();
        assert!(leave.asked(), "the box was unticked");
        assert!(leave.asked(), "and it stays asked: he is on his way out");
        ask(&path).unwrap();
        drop(leave);
        assert!(ask(&path).is_err(), "gone: his socket is there, he is not");
        let next = Leave::at(Ok(path.clone()));
        assert!(!next.asked(), "an old request does not send this one home");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn there_is_only_ever_one_of_him() {
        let d = folder("one");
        let path = d.join(ONLY_ONE);
        let first = only_one_in(&path).unwrap();
        assert!(first.is_some());
        assert!(only_one_in(&path).unwrap().is_none(), "already here");
        drop(first);
        assert!(only_one_in(&path).unwrap().is_some(), "he has gone");
        assert!(
            only_one_in(&d.join("no/such/folder")).is_none(),
            "cannot tell"
        );
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_socket_is_opened_and_says_whose_it_is() {
        let d = folder("pipe");
        let path = d.join("player.sock");
        let player = UnixListener::bind(&path).unwrap();
        let mut him = open_pipe(path.to_str().unwrap(), true).unwrap();
        assert_eq!(pipe_server(&him), Some(std::process::id()));
        let (mut theirs, _) = player.accept().unwrap();
        him.write_all(b"hello\n").unwrap();
        let mut heard = [0; 6];
        theirs.read_exact(&mut heard).unwrap();
        assert_eq!(&heard, b"hello\n");
        drop(theirs);
        assert_eq!(him.read(&mut heard).unwrap(), 0, "the player went");
        std::fs::remove_dir_all(d).unwrap();
    }

    /// D217, with the names as they are here.
    #[test]
    fn only_a_viz_socket_in_the_players_folder_is_a_stream() {
        let dir = Path::new("/run/user/1000");
        let good = "/run/user/1000/hurricane-party-viz-7f3a.sock";
        assert!(stream_in(good, dir));
        for name in [
            "/tmp/hurricane-party-viz-7f3a.sock",
            "/run/user/1000/hurricane-party.sock",
            "/run/user/1000/hurricane-party-viz-7f3a",
            "/run/user/1000/hurricane-party-viz-XYZW.sock",
            "/run/user/1000/bus/../hurricane-party-viz-7f3a.sock",
            "/run/user/1000//hurricane-party-viz-7f3a.sock",
            "hurricane-party-viz-7f3a.sock",
            r"\\.\pipe\hurricane-party-viz-7f3a",
            "",
        ] {
            assert!(!stream_in(name, dir), "{name}");
        }
    }

    #[test]
    fn the_control_socket_is_the_players() {
        let at = endpoint(hp_control::PIPE_NAME);
        assert!(at.ends_with("/hurricane-party.sock"), "{at}");
        assert_eq!(endpoint("/run/x.sock"), "/run/x.sock");
    }
}
