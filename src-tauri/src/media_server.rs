//! The loopback media server, where the webview cannot play from the asset
//! protocol (D185).
//!
//! WebKitGTK plays `<audio>` and `<video>` through GStreamer, and GStreamer
//! fetches only over http(s), `file:` and `blob:`: a custom scheme like
//! `asset://` is refused with MEDIA_ERR_SRC_NOT_SUPPORTED before a pipeline
//! is built, while an `<img>` from the same scheme loads (measured on #187).
//! So on Linux the player's media comes from here instead, and on a Mac,
//! where tauri's scheme answers with at most 1 MB at a time and a long video
//! fails on it (`spike-macos.md`): a small HTTP/1.1 server on 127.0.0.1, on a
//! port the OS picks, answering only requests that carry the secret made at
//! launch, and serving only files the asset protocol's own scope allows. GET
//! and HEAD, with byte ranges, so a track seeks and a long video streams
//! rather than loading whole.
//!
//! It is not the network: nothing is fetched, and nothing listens beyond the
//! loopback address. It is the one local socket beside the control pipe, and
//! carries nothing but the bytes of files the app could already show.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

/// The longest request head that is read, in bytes, its blank line included
/// (D219). Linux's longest path is 4096 bytes, three times that when every
/// one is percent-encoded, which leaves the headers 4 KB.
const MAX_HEAD: usize = 16 * 1024;

/// How long a connection has to send that head, and to take a refusal. The
/// player's is a few hundred bytes, on this machine.
const HEAD_WAIT: Duration = Duration::from_secs(10);

/// How many connections may be waiting to show the secret at once. The
/// player opens one for each thing it plays or seeks to, and shows it at once.
const STRANGERS: usize = 32;

/// `http://127.0.0.1:<port>/<secret>`, once the server is up. A file's URL is
/// this, a slash, and its absolute path, percent-encoded as one segment.
static BASE: OnceLock<String> = OnceLock::new();

/// The base URL media is played from, or None where the asset protocol does
/// the job (Windows) or the server could not start.
pub fn base() -> Option<String> {
    BASE.get().cloned()
}

/// 128 bits from the OS's random source. Not std's `RandomState`: two made
/// on one thread are correlated, which a hash key may be and a secret may not.
fn secret() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the OS has no random source");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Start the server, once, where the platform needs it.
pub fn start(app: &AppHandle) {
    let listener = match TcpListener::bind(("127.0.0.1", 0)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("media: no loopback server, nothing will play: {e}");
            return;
        }
    };
    let Ok(addr) = listener.local_addr() else {
        return;
    };
    let token = secret();
    let _ = BASE.set(format!("http://127.0.0.1:{}/{token}", addr.port()));
    let app = app.clone();
    let strangers = Strangers::default();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else {
                // Out of files, say. It is asked again at once, and would
                // refuse as fast as it is asked.
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            let waiting = strangers.wait(stream);
            let app = app.clone();
            let token = token.clone();
            // Not `thread::spawn`, which panics when the OS has no thread to
            // give, and would take the server with it. This drops the one
            // connection.
            let _ = std::thread::Builder::new().spawn(move || {
                if let Ok(Some((stream, req))) = admit(waiting, &token, HEAD_WAIT) {
                    // The asset protocol's scope, the same rule an `<img>`
                    // from the library gets: app data, and the library roots
                    // `localimport` allows (D29).
                    let scope = app.asset_protocol_scope();
                    let _ = serve(&stream, &req, |p| scope.is_allowed(p));
                }
            });
        }
    });
}

/// The connections that have not shown the secret, longest waiting first.
/// Any program on the machine can open one, so there is a most there may be.
#[derive(Default, Clone)]
struct Strangers(Arc<Mutex<VecDeque<Arc<TcpStream>>>>);

/// One of them. Its place goes when this does.
struct Stranger {
    stream: Arc<TcpStream>,
    among: Strangers,
}

impl Strangers {
    /// Take one more. With no room it is the longest waiting that is cut off
    /// and not this one: the player asks at once, so whoever has waited
    /// longest is not the player, and could not keep it out.
    fn wait(&self, stream: TcpStream) -> Stranger {
        let stream = Arc::new(stream);
        let mut all = self.0.lock().unwrap();
        while all.len() >= STRANGERS {
            if let Some(first) = all.pop_front() {
                // Its thread is reading it, and hears the end.
                let _ = first.shutdown(Shutdown::Both);
            }
        }
        all.push_back(stream.clone());
        Stranger {
            stream,
            among: self.clone(),
        }
    }
}

impl Drop for Stranger {
    fn drop(&mut self) {
        let mut all = self.among.0.lock().unwrap();
        all.retain(|s| !Arc::ptr_eq(s, &self.stream));
    }
}

/// What a connection asked for, once it has shown the secret. One that did
/// not is answered here and is None. All of it is held to limits, since
/// until the secret is read this could be anyone.
fn admit(
    who: Stranger,
    token: &str,
    wait: Duration,
) -> std::io::Result<Option<(Arc<TcpStream>, Request)>> {
    let stream = who.stream.clone();
    stream.set_write_timeout(Some(wait))?;
    let Some(lines) = read_head(&stream, wait)? else {
        status(&stream, "431 Request Header Fields Too Large")?;
        return Ok(None);
    };
    let Some(req) = parse(&lines, token) else {
        status(&stream, "404 Not Found")?;
        return Ok(None);
    };
    // The player, from here on. It stops reading for as long as a video is
    // paused, with most of the film still to send, and a write timeout would
    // end the film there.
    stream.set_write_timeout(None)?;
    stream.set_read_timeout(None)?;
    Ok(Some((stream, req)))
}

/// A request's line and headers, or None when they are longer than there is
/// any use for. All of it has `wait` to arrive in, however it is dealt out.
fn read_head(stream: &TcpStream, wait: Duration) -> std::io::Result<Option<Vec<String>>> {
    let by = Until {
        stream,
        end: Instant::now() + wait,
    };
    let mut reader = BufReader::new(by.take(MAX_HEAD as u64 + 1));
    let mut lines = Vec::new();
    let mut read = 0;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        read += n;
        if read > MAX_HEAD {
            return Ok(None);
        }
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        lines.push(line.trim_end().to_string());
        if lines.len() > 64 {
            break;
        }
    }
    Ok(Some(lines))
}

/// A connection read up to a moment and not past it. A socket's own timeout
/// starts again at every byte, so by itself it lets one that sends a byte now
/// and then stay for ever.
struct Until<'a> {
    stream: &'a TcpStream,
    end: Instant,
}

impl Read for Until<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.end.saturating_duration_since(Instant::now());
        // A timeout of zero is one the socket refuses to set.
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(buf)
    }
}

/// One request: what was asked for, from which byte to which.
#[derive(Debug, PartialEq)]
pub struct Request {
    pub head: bool,
    pub path: PathBuf,
    pub range: Option<String>,
}

/// Read a request's line and headers. None for anything that is not a GET
/// or HEAD of `/<token>/<path>` with an absolute path: the secret is what
/// keeps another program on this machine from reading through the player.
pub fn parse(lines: &[String], token: &str) -> Option<Request> {
    let mut first = lines.first()?.split_whitespace();
    let head = match first.next()? {
        "GET" => false,
        "HEAD" => true,
        _ => return None,
    };
    let target = first.next()?;
    let rest = target
        .strip_prefix('/')?
        .strip_prefix(token)?
        .strip_prefix('/')?;
    let rest = rest.split(['?', '#']).next()?;
    let decoded = percent_encoding::percent_decode_str(rest)
        .decode_utf8()
        .ok()?;
    let path = PathBuf::from(decoded.as_ref());
    if !path.is_absolute() || path.components().any(|c| c.as_os_str() == "..") {
        return None;
    }
    let range = lines.iter().skip(1).find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("range")
            .then(|| v.trim().to_string())
    });
    Some(Request { head, path, range })
}

/// A `Range: bytes=…` header against a file of `len` bytes: the first and
/// last byte to send, inclusive. None for no range or one that cannot be
/// served, which is answered with the whole file or 416.
pub fn byte_range(range: &str, len: u64) -> Option<(u64, u64)> {
    let spec = range.strip_prefix("bytes=")?;
    // One range only; a player asks for one at a time.
    let (a, b) = spec.split(',').next()?.trim().split_once('-')?;
    if len == 0 {
        return None;
    }
    let (start, end) = match (a.trim(), b.trim()) {
        ("", n) => {
            let n: u64 = n.parse().ok()?;
            (len.saturating_sub(n), len - 1)
        }
        (s, "") => (s.parse().ok()?, len - 1),
        (s, e) => (s.parse().ok()?, e.parse::<u64>().ok()?.min(len - 1)),
    };
    (start <= end && start < len).then_some((start, end))
}

/// What a browser should be told a file is, by its extension.
pub fn content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("mp3") => "audio/mpeg",
        Some("m4a") | Some("aac") => "audio/mp4",
        Some("opus") | Some("ogg") | Some("oga") => "audio/ogg",
        Some("flac") => "audio/flac",
        Some("wav") => "audio/wav",
        Some("mp4") | Some("m4v") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mkv") => "video/x-matroska",
        _ => "application/octet-stream",
    }
}

fn serve(
    mut out: &TcpStream,
    req: &Request,
    allowed: impl Fn(&Path) -> bool,
) -> std::io::Result<()> {
    if !allowed(&req.path) {
        return status(out, "403 Forbidden");
    }
    let Ok(mut file) = std::fs::File::open(&req.path) else {
        return status(out, "404 Not Found");
    };
    let len = file.metadata()?.len();
    let ranged = req.range.as_deref().map(|r| byte_range(r, len));
    let (code, start, end) = match ranged {
        Some(Some((s, e))) => ("206 Partial Content", s, e),
        Some(None) => {
            write!(
                out,
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{len}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )?;
            return Ok(());
        }
        None => ("200 OK", 0, len.saturating_sub(1)),
    };
    let count = if len == 0 { 0 } else { end - start + 1 };
    write!(
        out,
        "HTTP/1.1 {code}\r\nContent-Type: {}\r\nContent-Length: {count}\r\nAccept-Ranges: bytes\r\n",
        content_type(&req.path)
    )?;
    if code.starts_with("206") {
        write!(out, "Content-Range: bytes {start}-{end}/{len}\r\n")?;
    }
    // Main plays with crossorigin="anonymous" so the EQ's audio graph can
    // read the samples (D75); the page's origin is tauri://localhost.
    write!(
        out,
        "Access-Control-Allow-Origin: *\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
    )?;
    if req.head || count == 0 {
        return Ok(());
    }
    file.seek(SeekFrom::Start(start))?;
    std::io::copy(&mut file.take(count), &mut out)?;
    Ok(())
}

fn status(mut out: &TcpStream, code: &str) -> std::io::Result<()> {
    write!(
        out,
        "HTTP/1.1 {code}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )
}

/// The command the player asks once: where to play media from, or None for
/// the asset protocol.
#[tauri::command]
pub fn media_base() -> Option<String> {
    base()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(line: &str, extra: &[&str]) -> Vec<String> {
        std::iter::once(line)
            .chain(extra.iter().copied())
            .map(String::from)
            .collect()
    }

    /// A path as the page sends it: absolute, percent-encoded as one segment.
    fn enc(p: &Path) -> String {
        percent_encoding::utf8_percent_encode(
            p.to_str().unwrap(),
            percent_encoding::NON_ALPHANUMERIC,
        )
        .to_string()
    }

    #[test]
    fn only_the_secret_and_an_absolute_path_get_a_file() {
        let t = "abc123";
        // Absolute on whatever runs the test: a drive letter on Windows.
        let file = std::env::temp_dir().join("a b[1].mp3");
        let ok = parse(
            &req(
                &format!("GET /abc123/{} HTTP/1.1", enc(&file)),
                &["Range: bytes=0-"],
            ),
            t,
        )
        .unwrap();
        assert_eq!(ok.path, file);
        assert!(!ok.head);
        assert_eq!(ok.range.as_deref(), Some("bytes=0-"));
        let head = format!("HEAD /abc123/{} HTTP/1.1", enc(&file));
        assert!(parse(&req(&head, &[]), t).unwrap().head);
        // No secret, the wrong one, a relative path, a climb, another verb.
        let at = |line: String| parse(&req(&line, &[]), t);
        assert_eq!(at(format!("GET /{} HTTP/1.1", enc(&file))), None);
        assert_eq!(at(format!("GET /nope/{} HTTP/1.1", enc(&file))), None);
        assert_eq!(at("GET /abc123/x.mp3 HTTP/1.1".into()), None);
        let climb = std::env::temp_dir().join("a").join("..").join("passwd");
        assert_eq!(at(format!("GET /abc123/{} HTTP/1.1", enc(&climb))), None);
        assert_eq!(at(format!("POST /abc123/{} HTTP/1.1", enc(&file))), None);
        assert_eq!(parse(&[], t), None);
    }

    /// A client's end of a connection to `l`. What it reads is always there
    /// already; the wait is for a server that never let it go.
    fn client_of(l: &TcpListener) -> TcpStream {
        let client = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        client
    }

    /// A connection to a listener of the test's own: the client's end, and
    /// the server's as it was accepted.
    fn connected() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        (client_of(&l), l.accept().unwrap().0)
    }

    /// Long enough that nothing here ever waits for it.
    const AGES: Duration = Duration::from_secs(600);

    /// A good request for `file` whose head is exactly `len` bytes.
    fn head_of(len: usize, file: &Path) -> String {
        let mut s = format!("GET /abc123/{} HTTP/1.1\r\nX-Pad: ", enc(file));
        s.push_str(&"p".repeat(len - s.len() - 4));
        s.push_str("\r\n\r\n");
        assert_eq!(s.len(), len);
        s
    }

    fn all_of(mut c: TcpStream) -> String {
        let mut s = String::new();
        let _ = c.read_to_string(&mut s);
        s
    }

    #[test]
    fn a_head_is_read_up_to_its_limit_and_no_further() {
        let file = std::env::temp_dir().join("a.mp3");
        let (mut c, s) = connected();
        c.write_all(head_of(MAX_HEAD, &file).as_bytes()).unwrap();
        let (_, req) = admit(Strangers::default().wait(s), "abc123", AGES)
            .unwrap()
            .unwrap();
        assert_eq!(req.path, file);

        // One byte more, and the secret in it is never looked at.
        let (mut c, s) = connected();
        c.write_all(head_of(MAX_HEAD + 1, &file).as_bytes())
            .unwrap();
        assert!(admit(Strangers::default().wait(s), "abc123", AGES)
            .unwrap()
            .is_none());
        assert!(all_of(c).starts_with("HTTP/1.1 431 "));
    }

    /// A line with no end is still a head, and is not waited on to the last.
    #[test]
    fn a_head_that_is_one_endless_line_is_given_up_at_the_limit() {
        let (mut c, s) = connected();
        c.write_all(&vec![b'x'; MAX_HEAD + 1]).unwrap();
        // Nothing more is coming, so a head read past its limit is one that
        // is waited for, and that is an error and not None.
        let who = Strangers::default().wait(s);
        assert!(admit(who, "abc123", Duration::from_secs(5))
            .unwrap()
            .is_none());
        assert!(all_of(c).starts_with("HTTP/1.1 431 "));
    }

    /// The longest path Linux has, every byte of it encoded.
    #[test]
    fn the_longest_path_there_is_fits_in_a_head() {
        let target = "%C3".repeat(4096);
        let head = format!("GET /{}/{target} HTTP/1.1\r\n", "0".repeat(32));
        assert!(head.len() + 2048 < MAX_HEAD, "{}", head.len());
    }

    /// D219: a paused video is a connection nobody reads for minutes, with
    /// most of the film still to send. Neither timeout outlives the secret.
    #[test]
    fn a_connection_that_has_shown_the_secret_is_waited_for_as_long_as_it_likes() {
        let file = std::env::temp_dir().join("a.mp4");
        let (mut c, s) = connected();
        c.write_all(head_of(1024, &file).as_bytes()).unwrap();
        let strangers = Strangers::default();
        let (stream, _) = admit(strangers.wait(s), "abc123", AGES).unwrap().unwrap();
        assert_eq!(stream.write_timeout().unwrap(), None);
        assert_eq!(stream.read_timeout().unwrap(), None);
        assert!(strangers.0.lock().unwrap().is_empty(), "nor is it counted");
    }

    #[test]
    fn a_wrong_secret_is_answered_while_the_limits_still_hold() {
        let file = std::env::temp_dir().join("a.mp4");
        let (mut c, s) = connected();
        c.write_all(head_of(1024, &file).as_bytes()).unwrap();
        let who = Strangers::default().wait(s);
        // The same handle and not a clone, which on Windows has timeouts of
        // its own.
        let kept = who.stream.clone();
        assert!(admit(who, "another", AGES).unwrap().is_none());
        assert!(kept.write_timeout().unwrap().is_some());
        drop(kept);
        assert!(all_of(c).starts_with("HTTP/1.1 404 "));
    }

    /// The end is a moment and not a pause between bytes: once it has come,
    /// what is already waiting to be read does not put it off.
    #[test]
    fn a_head_has_one_deadline_however_it_is_dealt_out() {
        let (mut c, s) = connected();
        c.write_all(b"GET /abc123/").unwrap();
        let mut late = Until {
            stream: &s,
            end: Instant::now(),
        };
        let e = late.read(&mut [0; 4]).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);

        let mut early = Until {
            stream: &s,
            end: Instant::now() + AGES,
        };
        assert_eq!(early.read(&mut [0; 4]).unwrap(), 4);
        // And the socket itself is told to wait no longer than that.
        assert!(s.read_timeout().unwrap().unwrap() <= AGES);
    }

    #[test]
    fn a_connection_that_says_nothing_is_not_waited_for() {
        let (c, s) = connected();
        let gone = admit(
            Strangers::default().wait(s),
            "abc123",
            Duration::from_millis(20),
        );
        assert!(gone.is_err());
        assert_eq!(all_of(c), "");
    }

    /// D219: with no room it is the longest waiting that goes, so programs
    /// that connect and say nothing cannot keep the player out.
    #[test]
    fn strangers_make_room_for_whoever_comes_next() {
        let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let strangers = Strangers::default();
        // Not in the assertion, which would hold the lock as it failed.
        let waiting_now = || strangers.0.lock().unwrap().len();
        let mut clients = Vec::new();
        let mut waiting = Vec::new();
        for _ in 0..STRANGERS {
            clients.push(client_of(&l));
            waiting.push(strangers.wait(l.accept().unwrap().0));
        }
        // All of them are let be while there is room.
        clients[0].set_nonblocking(true).unwrap();
        let e = clients[0].read(&mut [0; 1]).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock);
        clients[0].set_nonblocking(false).unwrap();

        let file = std::env::temp_dir().join("a.mp3");
        let mut player = client_of(&l);
        player.write_all(head_of(1024, &file).as_bytes()).unwrap();
        let player = strangers.wait(l.accept().unwrap().0);
        assert_eq!(waiting_now(), STRANGERS);
        assert_eq!(clients[0].read(&mut [0; 1]).unwrap(), 0, "cut off");
        clients[1].set_nonblocking(true).unwrap();
        assert!(clients[1].read(&mut [0; 1]).is_err(), "and only that one");
        assert!(admit(player, "abc123", AGES).unwrap().is_some());

        // The one that was cut off is not taken out twice, and the rest go
        // when their connections do.
        assert_eq!(waiting_now(), STRANGERS - 1);
        waiting.clear();
        assert_eq!(waiting_now(), 0);
    }

    /// The whole of one request, over a real socket: the bytes asked for,
    /// and nothing the scope does not allow.
    #[test]
    fn a_file_in_scope_is_served_and_no_other() {
        let file = std::env::temp_dir().join(format!("hp-media-{}.mp3", std::process::id()));
        std::fs::write(&file, b"0123456789").unwrap();
        let ask = |allowed: bool| {
            let (mut c, s) = connected();
            write!(
                c,
                "GET /abc123/{} HTTP/1.1\r\nRange: bytes=2-5\r\n\r\n",
                enc(&file)
            )
            .unwrap();
            let (s, req) = admit(Strangers::default().wait(s), "abc123", AGES)
                .unwrap()
                .unwrap();
            serve(&s, &req, |p| allowed && p == file).unwrap();
            drop(s);
            all_of(c)
        };
        let got = ask(true);
        assert!(got.starts_with("HTTP/1.1 206 "), "{got}");
        assert!(got.contains("Content-Range: bytes 2-5/10\r\n"), "{got}");
        assert!(got.ends_with("\r\n\r\n2345"), "{got}");
        assert!(ask(false).starts_with("HTTP/1.1 403 "));
        std::fs::remove_file(&file).ok();
    }

    #[test]
    fn byte_ranges_are_read_as_a_player_asks() {
        assert_eq!(byte_range("bytes=0-", 1000), Some((0, 999)));
        assert_eq!(byte_range("bytes=100-199", 1000), Some((100, 199)));
        assert_eq!(byte_range("bytes=900-5000", 1000), Some((900, 999)));
        assert_eq!(byte_range("bytes=-100", 1000), Some((900, 999)));
        assert_eq!(byte_range("bytes=1000-", 1000), None);
        assert_eq!(byte_range("bytes=5-1", 1000), None);
        assert_eq!(byte_range("items=0-1", 1000), None);
        assert_eq!(byte_range("bytes=0-", 0), None);
    }

    #[test]
    fn a_file_is_typed_by_its_extension() {
        assert_eq!(content_type(Path::new("/a/b.MP3")), "audio/mpeg");
        assert_eq!(content_type(Path::new("/a/b.webm")), "video/webm");
        assert_eq!(content_type(Path::new("/a/b.mp4")), "video/mp4");
        assert_eq!(content_type(Path::new("/a/b")), "application/octet-stream");
    }

    #[test]
    fn every_launch_has_its_own_secret() {
        let (a, b) = (secret(), secret());
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }
}
