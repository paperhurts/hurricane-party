//! The local IPC transport, behind the platform boundary.
//!
//! D9 makes the control API a named pipe rather than localhost HTTP so the
//! zero-network guarantee is true by construction. Which pipe API that is
//! belongs here, with the rest of the non-portable surface, and not as a
//! `#[cfg(windows)]` in `control.rs` (#20). Both channels of the protocol use
//! it: the control pipe's NDJSON and each viz subscriber's binary frames are
//! byte streams; framing is the caller's.
//!
//! On Windows this is `tokio`'s named-pipe server. Where there are Unix
//! domain sockets it is a socket at `hp_control::socket_path` for the name,
//! in `$XDG_RUNTIME_DIR` on Linux (#187) and `~/Library/Caches` on a Mac
//! (D274): the paths control-api.md has named since protocol 1 was frozen
//! (D151). A listener is made once and accepts each client in turn on both,
//! and lets in this user's programs alone (D217).

use tokio::io::{AsyncRead, AsyncWrite};

/// A connected byte stream. `Box<dyn ...>` so the callers name no OS type.
pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {
    /// End the connection now, for a client that has stopped reading (D219).
    /// What it was sent and has not read may be thrown away.
    ///
    /// Dropping the stream closes a socket at once, and that is all it takes.
    /// A named pipe that is dropped stays open to the client until it has
    /// read the last thing written, which is how an answer can be the last
    /// thing written. One that reads nothing would never learn it was over.
    fn cut_off(&self) {}
}
pub type Conn = Box<dyn Stream>;

/// How much the OS may hold on the outbound side before a write waits.
///
/// The viz channel sets this to a couple of frames: control-api.md says a
/// subscriber that cannot keep up gets frames dropped, never buffered, and a
/// 64 KB default would bank a thousand stale frames in the kernel before the
/// writer noticed. The control channel keeps the default (`0`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ListenOptions {
    pub out_buffer: u32,
}

/// The client's end, as a program written against control-api.md opens it.
#[cfg(test)]
pub use imp::connect;
pub use imp::{endpoint, knock, listen, Listener};

#[cfg(windows)]
mod imp {
    use super::{Conn, ListenOptions, Stream};
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };
    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::Foundation::{
        CloseHandle, LocalFree, ERROR_ACCESS_DENIED, ERROR_PIPE_BUSY, HANDLE, HLOCAL,
    };
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows::Win32::Security::{
        GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
        TOKEN_USER,
    };
    use windows::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;
    use windows::Win32::System::Pipes::GetNamedPipeServerProcessId;
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

    /// The client's end (`knock`) closes when it is dropped.
    impl Stream for NamedPipeClient {}

    impl Stream for NamedPipeServer {
        fn cut_off(&self) {
            let _ = self.disconnect();
        }
    }

    #[cfg(test)]
    pub async fn connect(at: &str) -> io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
        tokio::net::windows::named_pipe::ClientOptions::new().open(at)
    }

    /// The pipe, with an instance always waiting. An instance serves one
    /// client, so the next is created as each one connects, *before* it is
    /// handed over: a client never finds nothing listening.
    pub struct Listener {
        waiting: NamedPipeServer,
        name: String,
        opts: ListenOptions,
    }

    /// This user's SID, as text: the one the process runs as.
    fn me() -> io::Result<String> {
        let mut token = HANDLE::default();
        // SAFETY: the pseudo-handle for this process needs no closing, and the
        // token is written to the stack.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }?;
        // A `TOKEN_USER` with the SID it points at behind it, in `u64`s so it
        // is aligned. A SID is at most 68 bytes.
        let mut buf = [0u64; 16];
        let mut used = 0u32;
        // SAFETY: the buffer and its length in bytes are ours, and the token
        // is open for the call and closed after it.
        let got = unsafe {
            let got = GetTokenInformation(
                token,
                TokenUser,
                Some(buf.as_mut_ptr().cast()),
                size_of_val(&buf) as u32,
                &mut used,
            );
            let _ = CloseHandle(token);
            got
        };
        got?;
        let mut text = PWSTR::null();
        // SAFETY: the call above filled the buffer with a `TOKEN_USER`, which
        // lives until this function returns. The text is Windows' own
        // allocation, copied out and given back.
        unsafe {
            let user = &*buf.as_ptr().cast::<TOKEN_USER>();
            ConvertSidToStringSidW(user.User.Sid, &mut text)?;
            let sid = text.to_string();
            LocalFree(Some(HLOCAL(text.0.cast())));
            sid.map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
        }
    }

    /// Who may open a pipe, as Windows writes it down: `P`, nothing inherited,
    /// and one entry, everything (`FA`) for this user. Not SYSTEM, which
    /// nothing here needs. Without one a pipe gets Windows' default, which
    /// lets every account on the machine read it, so another person signed in
    /// could listen to what is played, and hold open the instance a client is
    /// about to be given.
    ///
    /// Windows keeps one set of rights to a name, the first instance's, and
    /// does not look at what a later one asks for. `FA` holds the right to
    /// make those, so that is this user's alone as well: nobody else can put a
    /// server of their own behind it.
    pub(super) fn only_me() -> io::Result<String> {
        Ok(format!("D:P(A;;FA;;;{})", me()?))
    }

    /// One instance of the pipe. The `first` one takes the name, and is
    /// refused when anything holds it already: without that a program that
    /// made the name before us is joined rather than noticed, and clients are
    /// shared out between it and us, or are all its own.
    pub(super) fn instance(
        name: &str,
        opts: ListenOptions,
        first: bool,
    ) -> io::Result<NamedPipeServer> {
        let mut o = ServerOptions::new();
        // No client from another machine: tokio's default, said here because
        // it is a promise of the protocol's (D9).
        o.first_pipe_instance(first).reject_remote_clients(true);
        if opts.out_buffer > 0 {
            o.out_buffer_size(opts.out_buffer);
        }
        let mut who = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the string is NUL-terminated and outlives the call. What
        // comes back is Windows' own allocation, given back below.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &HSTRING::from(only_me()?),
                SDDL_REVISION_1,
                &mut who,
                None,
            )
        }?;
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: who.0,
            bInheritHandle: false.into(),
        };
        // SAFETY: `attributes` is a whole SECURITY_ATTRIBUTES, and it and the
        // descriptor it points at are there for the call. Windows copies the
        // descriptor.
        let made = unsafe {
            let made = o.create_with_security_attributes_raw(name, (&raw mut attributes).cast());
            LocalFree(Some(HLOCAL(who.0)));
            made
        };
        made.map_err(|e| {
            let held = [ERROR_ACCESS_DENIED, ERROR_PIPE_BUSY]
                .iter()
                .any(|c| e.raw_os_error() == Some(c.0 as i32));
            if first && held {
                io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("another program holds {name}"),
                )
            } else {
                e
            }
        })
    }

    /// What a client opens: on Windows, the pipe's name itself.
    pub fn endpoint(name: &str) -> String {
        name.to_string()
    }

    /// Connect as a client, to ask the player there to come forward (D217).
    ///
    /// Its process is given this one's right to take the foreground first.
    /// This one was just started by the person, so Windows lets it come to
    /// the front, and lets it pass that on (`AllowSetForegroundWindow`); the
    /// player, which the person last touched a while ago, would only have its
    /// taskbar button flash (D56).
    ///
    /// The server learns who we are and may not act as us
    /// (`SECURITY_IDENTIFICATION`): the name could be held by anyone.
    pub async fn knock(name: &str) -> io::Result<Conn> {
        let client = ClientOptions::new()
            .security_qos_flags(SECURITY_IDENTIFICATION.0)
            .open(name)?;
        let mut pid = 0u32;
        // SAFETY: a query on a handle that is open for the call, answered on
        // the stack, and a call that takes only that answer.
        unsafe {
            if GetNamedPipeServerProcessId(HANDLE(client.as_raw_handle()), &mut pid).is_ok() {
                let _ = AllowSetForegroundWindow(pid);
            }
        }
        Ok(Box::new(client))
    }

    /// Create the first instance of `name`, ready for a client. Created
    /// *before* the caller replies with the name.
    pub fn listen(name: &str, opts: ListenOptions) -> io::Result<Listener> {
        Ok(Listener {
            waiting: instance(name, opts, true)?,
            name: name.to_string(),
            opts,
        })
    }

    impl Listener {
        /// Wait for a client, then hand the connected stream over. An
        /// instance a connect failed on is replaced, so the next call waits
        /// on a good one.
        pub async fn accept(&mut self) -> io::Result<Conn> {
            if let Err(e) = self.waiting.connect().await {
                self.waiting = instance(&self.name, self.opts, false)?;
                return Err(e);
            }
            let next = instance(&self.name, self.opts, false)?;
            Ok(Box::new(std::mem::replace(&mut self.waiting, next)))
        }
    }
}

#[cfg(unix)]
mod imp {
    use super::{Conn, ListenOptions, Stream};
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
    use std::path::PathBuf;
    use tokio::net::{UnixListener, UnixStream};

    impl Stream for UnixStream {}

    #[cfg(test)]
    pub async fn connect(at: &str) -> io::Result<UnixStream> {
        UnixStream::connect(at).await
    }

    /// The socket, bound at its path until it is dropped.
    pub struct Listener {
        socket: UnixListener,
        path: PathBuf,
        opts: ListenOptions,
    }

    fn me() -> u32 {
        // SAFETY: no arguments, cannot fail.
        unsafe { libc::geteuid() }
    }

    /// Where the sockets are: `$XDG_RUNTIME_DIR`, which the session makes
    /// for this user alone. Without one (a bare `su`, a cron job), a folder
    /// of this user's own in the temp folder, `hurricane-party-<uid>`: never
    /// the shared temp folder itself, where another user could connect in
    /// the moment before the socket's mode is set, or put a socket of their
    /// own at the path first.
    #[cfg(not(target_os = "macos"))]
    fn dir() -> PathBuf {
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|d| d.is_absolute())
            .unwrap_or_else(|| std::env::temp_dir().join(format!("hurricane-party-{}", me())))
    }

    /// On a Mac `~/Library/Caches`, which is this user's alone. Not the temp
    /// folder, whose own path is 49 bytes of the 103 a socket's may have
    /// there: the companion's would not fit.
    #[cfg(target_os = "macos")]
    fn dir() -> PathBuf {
        std::env::home_dir()
            .unwrap_or_default()
            .join("Library/Caches")
    }

    /// Make the folder if it is the fallback, and refuse one that is not
    /// this user's alone: owned by someone else, a symbolic link, or open to
    /// others.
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

    fn path_of(name: &str) -> PathBuf {
        hp_control::socket_path(name, &dir())
    }

    /// What a client opens: the socket's path.
    pub fn endpoint(name: &str) -> String {
        path_of(name).to_string_lossy().into_owned()
    }

    /// Connect as a client, to ask the player there to come forward (D217).
    pub async fn knock(name: &str) -> io::Result<Conn> {
        Ok(Box::new(
            tokio::net::UnixStream::connect(path_of(name)).await?,
        ))
    }

    /// Bind the socket for `name`, ready for clients, before the caller
    /// replies with it. A socket left at the path by a player that did not
    /// shut down (a power cut, a kill) is taken over; one that a running
    /// player answers on is not, and neither is anything there that is not a
    /// socket.
    pub fn listen(name: &str, opts: ListenOptions) -> io::Result<Listener> {
        let path = hp_control::socket_path(name, &private_dir()?);
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if !meta.file_type().is_socket() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} is there and is not a socket", path.display()),
                ));
            }
            if std::os::unix::net::UnixStream::connect(&path).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("another player is listening at {}", path.display()),
                ));
            }
            std::fs::remove_file(&path)?;
        }
        let socket = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        Ok(Listener { socket, path, opts })
    }

    impl Listener {
        /// Wait for a client, then hand the connected stream over. Only this
        /// user's own programs: the folder already keeps everyone else out,
        /// and this holds even if it did not.
        pub async fn accept(&mut self) -> io::Result<Conn> {
            let (stream, _) = self.socket.accept().await?;
            if stream.peer_cred()?.uid() != me() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "a client of another user was turned away",
                ));
            }
            if self.opts.out_buffer > 0 {
                // The kernel doubles it and keeps a floor of its own; a few
                // frames' worth is still what it holds, not 200 KB of them.
                socket2::SockRef::from(&stream)
                    .set_send_buffer_size(self.opts.out_buffer as usize)?;
            }
            Ok(Box::new(stream))
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer};
    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::Foundation::{LocalFree, HANDLE, HLOCAL};
    use windows::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW,
        ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
        SE_KERNEL_OBJECT,
    };
    use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};

    /// A name of this test's own, so a player running beside the tests is
    /// not touched.
    fn name(what: &str) -> String {
        format!(r"\\.\pipe\hp-test-{}-{what}", std::process::id())
    }

    fn run<F: std::future::Future>(f: F) -> F::Output {
        tauri::async_runtime::block_on(f)
    }

    /// A descriptor's own allocation, as text, and given back.
    fn text_of(sd: PSECURITY_DESCRIPTOR) -> String {
        let mut text = PWSTR::null();
        // SAFETY: the caller hands over a descriptor Windows allocated; both
        // it and the text are given back once the text is copied out.
        unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                None,
            )
            .unwrap();
            let said = text.to_string().unwrap();
            LocalFree(Some(HLOCAL(text.0.cast())));
            LocalFree(Some(HLOCAL(sd.0)));
            said
        }
    }

    /// Who may open it, asked of the pipe itself.
    fn who(pipe: &NamedPipeServer) -> String {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: a query on a handle the caller holds open.
        unsafe {
            GetSecurityInfo(
                HANDLE(pipe.as_raw_handle()),
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                None,
                None,
                Some(&mut sd),
            )
            .ok()
            .unwrap();
        }
        text_of(sd)
    }

    /// What was asked for, as Windows would say it back: it shortens an
    /// account it knows by rank (`LA`, the machine's first administrator).
    fn said_back(sddl: &str) -> String {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: a NUL-terminated string that outlives the call.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &HSTRING::from(sddl),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
            .unwrap();
        }
        text_of(sd)
    }

    #[test]
    fn a_client_of_this_user_reaches_the_pipe_and_each_is_accepted() {
        run(async {
            let n = name("echo");
            let mut l = listen(&n, ListenOptions { out_buffer: 4096 }).unwrap();
            for _ in 0..2 {
                // As an outside client opens it: to read and write.
                let mut c = ClientOptions::new().open(endpoint(&n)).unwrap();
                let mut s = l.accept().await.unwrap();
                s.write_all(b"hi\n").await.unwrap();
                let mut got = [0u8; 3];
                c.read_exact(&mut got).await.unwrap();
                assert_eq!(&got, b"hi\n");
            }
        });
    }

    /// Both ways round: a second player, and a program that made the name
    /// first the ordinary way, which would otherwise be joined.
    #[test]
    fn a_name_something_else_holds_is_refused_and_said() {
        run(async {
            let n = name("held");
            let first = listen(&n, ListenOptions::default()).unwrap();
            let e = listen(&n, ListenOptions::default()).err().unwrap();
            assert_eq!(e.kind(), std::io::ErrorKind::AddrInUse);
            assert!(e.to_string().contains(&n), "{e}");
            drop(first);
            assert!(listen(&n, ListenOptions::default()).is_ok(), "let go of");

            let n = name("squat");
            let squatter = tokio::net::windows::named_pipe::ServerOptions::new()
                .create(&n)
                .unwrap();
            let e = listen(&n, ListenOptions::default()).err().unwrap();
            assert_eq!(e.kind(), std::io::ErrorKind::AddrInUse);
            drop(squatter);
        });
    }

    /// Asked of the first instance, whose rights are the name's: one made
    /// later with Windows' default rights, by whatever program of this user's,
    /// has the same.
    #[test]
    fn a_pipe_lets_in_this_user_and_nobody_else() {
        run(async {
            let n = name("who");
            let first = imp::instance(&n, ListenOptions::default(), true).unwrap();
            let next = tokio::net::windows::named_pipe::ServerOptions::new()
                .create(&n)
                .unwrap();
            // One entry, and it is an account of this machine's or its
            // domain's (`5-21`) or of Entra's (`12-1`), never a group's.
            let asked = imp::only_me().unwrap();
            let sid = asked
                .strip_prefix("D:P(A;;FA;;;")
                .and_then(|s| s.strip_suffix(")"))
                .unwrap();
            assert!(
                sid.starts_with("S-1-5-21-") || sid.starts_with("S-1-12-1-"),
                "{sid}"
            );
            for pipe in [&first, &next] {
                assert_eq!(who(pipe), said_back(&asked));
            }
        });
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A name of this test's own, so a player running beside the tests is
    /// not touched.
    fn name(what: &str) -> String {
        format!(r"\\.\pipe\hp-test-{}-{what}", std::process::id())
    }

    fn run<F: std::future::Future>(f: F) -> F::Output {
        tauri::async_runtime::block_on(f)
    }

    #[test]
    fn a_client_reaches_the_socket_at_its_endpoint_and_each_is_accepted() {
        run(async {
            let n = name("echo");
            let mut l = listen(&n, ListenOptions { out_buffer: 4096 }).unwrap();
            for _ in 0..2 {
                let mut c = tokio::net::UnixStream::connect(endpoint(&n)).await.unwrap();
                let mut s = l.accept().await.unwrap();
                s.write_all(b"hi\n").await.unwrap();
                let mut got = [0u8; 3];
                c.read_exact(&mut got).await.unwrap();
                assert_eq!(&got, b"hi\n");
            }
            let path = endpoint(&n);
            drop(l);
            assert!(!std::path::Path::new(&path).exists());
        });
    }

    /// A player killed without shutting down leaves its socket; the next one
    /// takes it over.
    #[test]
    fn a_socket_left_by_a_player_that_died_is_taken_over() {
        run(async {
            let n = name("stale");
            let path = endpoint(&n);
            // std's listener does not remove its path when dropped.
            drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
            assert!(std::path::Path::new(&path).exists());
            let mut l = listen(&n, ListenOptions::default()).unwrap();
            let _c = tokio::net::UnixStream::connect(&path).await.unwrap();
            l.accept().await.unwrap();
        });
    }

    #[test]
    fn a_running_players_socket_is_left_alone() {
        run(async {
            let n = name("live");
            let _first = listen(&n, ListenOptions::default()).unwrap();
            let e = listen(&n, ListenOptions::default()).err().unwrap();
            assert_eq!(e.kind(), std::io::ErrorKind::AddrInUse);
            assert!(std::path::Path::new(&endpoint(&n)).exists());
        });
    }

    #[test]
    fn a_file_that_is_not_a_socket_is_never_removed() {
        run(async {
            let n = name("file");
            let path = endpoint(&n);
            std::fs::write(&path, b"mine").unwrap();
            assert!(listen(&n, ListenOptions::default()).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), b"mine");
            std::fs::remove_file(&path).unwrap();
        });
    }
}

/// What both transports must do for the control channel, held to on both.
#[cfg(test)]
mod last_words {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    /// A line that is too long is answered and the connection closed (D219),
    /// with the client perhaps still in the middle of sending it. The answer
    /// is only worth giving if it can still be read.
    #[test]
    fn what_is_said_before_a_close_reaches_a_client_that_was_still_writing() {
        let all = async {
            let name = format!(r"\\.\pipe\hp-test-{}-last-words", std::process::id());
            let mut l = listen(&name, ListenOptions::default()).unwrap();
            let mut client = connect(&endpoint(&name)).await.unwrap();
            let mut server = l.accept().await.unwrap();
            let client = tauri::async_runtime::spawn(async move {
                // Whether this is refused is the transport's affair: a named
                // pipe takes it all at once and sends it behind our back.
                let _ = client.write_all(&vec![b'x'; 1024 * 1024]).await;
                let mut said = String::new();
                let _ = BufReader::new(client).read_line(&mut said).await;
                said
            });
            let mut some = [0u8; 1024];
            server.read_exact(&mut some).await.unwrap();
            server.write_all(b"too long\n").await.unwrap();
            drop(server);
            assert_eq!(client.await.unwrap(), "too long\n");
        };
        tauri::async_runtime::block_on(async {
            let wait = std::time::Duration::from_secs(20);
            tokio::time::timeout(wait, all)
                .await
                .expect("still waiting")
        });
    }
}
