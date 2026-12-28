//! v0.1 import pipeline: URL -> audio stream -> MP3 on disk.
//!
//! Two phases, per architecture.md: probe first (no download), then fetch.
//! The probe is not just politeness — it yields the video id, which lets the
//! fetch write to a deterministic path. That means finding the downloaded file
//! afterwards is a directory scan rather than scraping yt-dlp's stdout for it.
//!
//! Sidecars, all bundled (D46/D47/D133):
//!   yt-dlp — the official standalone exe
//!   deno   — JS runtime for yt-dlp's EJS challenges, passed via --js-runtimes
//!   ffmpeg — MP3 extraction (D3): yt-dlp's own build, or a person's own

use crate::unpacked::{self, Unpacked};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_shell::process::CommandEvent;
use tauri_plugin_shell::ShellExt;

#[derive(Debug, thiserror::Error)]
pub enum PipelineError {
    #[error("{0}")]
    Sidecar(String),
    #[error("{}", ytdlp_message(*.code, .tail, .cookies))]
    YtDlp {
        code: i32,
        tail: String,
        /// What the cookies in use were when this failed, which changes what a
        /// sign-in refusal means (D113, D118).
        cookies: Jar,
    },
    #[error("ffmpeg failed ({code}). Last output: {tail}")]
    Ffmpeg { code: i32, tail: String },
    #[error("couldn't understand yt-dlp's metadata: {0}")]
    Metadata(String),
    #[error("downloaded, but no file landed at {0}")]
    MissingOutput(String),
    #[error("{0}")]
    BadUrl(String),
    /// The link is a channel, an album or a playlist, and a job is one video
    /// (D222).
    #[error("This link is a whole list{}, not one video, so nothing was downloaded. Paste the link of the one you want from it. A YouTube playlist can be picked from: paste its own link, the one with list= in it.", .0.as_deref().map(|t| format!(", \"{t}\"")).unwrap_or_default())]
    WholeList(Option<String>),
    #[error("{0}")]
    Io(String),
    /// The job was paused or cancelled, and its run found that out between
    /// two of its children (D206). Not a failure, and never written to the
    /// row as one: a row that has been stopped takes no ending from its run.
    /// Or its video is one another run is fetching (D222), and the row waits.
    #[error("the download was stopped")]
    Stopped,
}

/// What a yt-dlp failure says to a person (D112). A failure we recognise leads
/// with what to do about it and keeps yt-dlp's own words after, because the
/// tail is what makes a bug report answerable.
/// The cookies in use at the moment yt-dlp was refused (D118).
///
/// A sign-in refusal is three different problems, and only the jar says which.
/// The owner had a signed-in Firefox profile and a jar with no sign-in in it,
/// and the app said "read them again" without saying that the jar was the
/// problem or which profile would fix it.
#[derive(Debug, Clone, PartialEq)]
pub enum Jar {
    /// No cookies are set.
    None,
    /// The jar in use carries a YouTube sign-in, so the refusal is about the
    /// account or an expired session, not about which cookies were read.
    SignedIn,
    /// The jar in use has no sign-in. `with_session` is every store on this
    /// machine whose database does hold one — looked up only for a sign-in
    /// refusal, since it copies each browser's cookie database to read names.
    SignedOut { with_session: Vec<String> },
}

/// The failures that want a signed-in session, as `explain` recognises them.
fn wants_sign_in(tail: &str) -> bool {
    tail.contains("Sign in to confirm your age")
        || (tail.contains("confirm you") && tail.contains("not a bot"))
        || tail.contains("members-only")
        || tail.contains("available to this channel's members")
}

/// The state of the cookies in use, for a failure's message (D118).
fn jar_state(app: &AppHandle, tail: &str) -> Jar {
    let Some(jar) = cookies_file(app) else {
        return Jar::None;
    };
    if jar_has_youtube_session(&jar) {
        return Jar::SignedIn;
    }
    let with_session = if wants_sign_in(tail) {
        stores_with_session()
    } else {
        Vec::new()
    };
    Jar::SignedOut { with_session }
}

fn ytdlp_message(code: i32, tail: &str, cookies: &Jar) -> String {
    match explain(tail, cookies) {
        Some(why) => format!(
            "{why}

yt-dlp ({code}) said: {tail}"
        ),
        None => format!("yt-dlp failed ({code}). Last output: {tail}"),
    }
}

impl PipelineError {
    /// Whether this failed for want of a connection rather than because of
    /// the video (D141): nothing to try differently, only to try again.
    pub fn is_offline(&self) -> bool {
        matches!(self, PipelineError::YtDlp { tail, .. } if is_offline(tail))
    }
}

/// Whether yt-dlp's last words are a connection that is not there (D141).
///
/// Read off the real binary (2026-09-15): a name that does not resolve reads
/// `Failed to resolve '…' ([Errno 11001] getaddrinfo failed)` and a connection
/// nothing answers reads `[WinError 10061] No connection could be made`, and
/// yt-dlp raises its `TransportError` for both, where a refusal from YouTube is
/// an HTTP error or an extractor's message instead. The rest are the same
/// failure on a network that is down in another way.
///
/// While it downloads yt-dlp says the same failures without that name, and a
/// router that is up with no internet behind it is a wait that runs out:
/// `Read timed out` of a connection that was there, `(connect timeout=` of
/// one that is never made. Read off the real binary too, against a server on
/// this machine that stops answering after the first look (D222).
pub fn is_offline(tail: &str) -> bool {
    const SIGNS: &[&str] = &[
        "TransportError",
        "Read timed out",
        "(connect timeout=",
        "getaddrinfo failed",
        "Failed to resolve",
        "NameResolutionError",
        "Temporary failure in name resolution",
        "Failed to establish a new connection",
        "WinError 10051",
        "WinError 10060",
        "WinError 10061",
        "WinError 10065",
        "Network is unreachable",
        "No route to host",
    ];
    SIGNS.iter().any(|s| tail.contains(s))
}

// Fully qualified: the `Result<T>` alias below shadows std's in this module.
impl serde::Serialize for PipelineError {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

type Result<T> = std::result::Result<T, PipelineError>;

/// What the probe found. Shown to the user before anything is downloaded.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Probed {
    /// What its file is named by, and found by from then on.
    pub id: String,
    /// Whether that is an id of the app's own making (`made_id`), and not the
    /// one yt-dlp would write.
    #[serde(skip)]
    pub id_is_made: bool,
    /// The song when the video is one (#156, D134), else the video's title.
    pub title: String,
    /// Who it is by: the song's artists when the video is the song, else the
    /// uploader, which on YouTube is the channel.
    pub uploader: Option<String>,
    /// The song's album, when the video is the song and YouTube names one.
    pub album: Option<String>,
    pub duration_s: Option<f64>,
    pub extractor: String,
    /// The folder yt-dlp makes of its reader's name (`%(extractor)s`, D49).
    #[serde(skip)]
    pub folder: String,
    /// Best-effort estimate; yt-dlp often can't know before downloading.
    pub filesize_approx: Option<u64>,
}

/// A finished track, ready to play.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub uploader: Option<String>,
    pub duration_s: Option<f64>,
    /// Absolute path to the MP3. The frontend turns this into an asset: URL.
    pub path: String,
    pub filesize: u64,
    /// "audio" | "video" — decides whether playback needs the video window (D13).
    pub kind: String,
    /// The library folder it landed in (#154), which its row is relative to.
    pub root: String,
    /// Whether this job made the file, in this run or in one that was cut
    /// short, and did not find it finished. What a check said of a file at
    /// that path before is then about another one (D228).
    #[serde(skip)]
    pub made_here: bool,
}

/// Progress for the UI. `stage` distinguishes the two sidecars, which matters
/// because they fail differently and D26 will need to know which one died.
#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub url: String,
    pub stage: &'static str, // "probe" | "download" | "extract" | "done"
    pub bytes_done: u64,
    pub bytes_total: Option<u64>,
    pub speed_bps: Option<f64>,
    pub eta_s: Option<u64>,
    pub note: Option<String>,
}

/// Briefly borrow the connection. The guard is bound before use so it isn't a
/// temporary in scrutinee position, and it is always dropped before any await.
fn with_db<T>(app: &AppHandle, f: impl FnOnce(&rusqlite::Connection) -> T) -> Option<T> {
    let state = app.state::<crate::db::Db>();
    let guard = state.0.lock().ok()?;
    Some(f(&guard))
}

/// Emit to the UI and, when this belongs to a queued job, persist to the row.
/// The DB write is what survives a kill; the event is just what makes the
/// window move.
fn emit(app: &AppHandle, job_id: Option<i64>, p: Progress) {
    if let Some(id) = job_id {
        // A write the row refuses is said, not dropped (D206): every job's
        // last report was refused from the day the queue shipped, and
        // nothing showed it.
        if let Some(Err(e)) = with_db(app, |conn| crate::jobs::set_progress(conn, id, &p)) {
            eprintln!("job {id}: its {} progress was not written: {e}", p.stage);
        }
    }
    let _ = app.emit("job-progress", p);
}

/// Where downloads land. Configurable is the rule (CLAUDE.md) — v0.1 has no
/// settings store yet (that's D32, v0.2), so this is the default, not a constant
/// baked into call sites. It sits under APPDATA to stay inside the asset
/// protocol scope declared in tauri.conf.json.
pub fn default_root(app: &AppHandle) -> Result<PathBuf> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| PipelineError::Io(format!("no app data dir: {e}")))?
        .join("library");
    std::fs::create_dir_all(&dir)
        .map_err(|e| PipelineError::Io(format!("couldn't create {}: {e}", dir.display())))?;
    Ok(dir)
}

/// Where a person has chosen downloads go, when they have (#154, D136).
/// Unset is the app's own folder.
pub const DOWNLOAD_DIR_SETTING: &str = "library.download_dir";

/// That folder as chosen, whether or not it is there right now: a drive that
/// is unplugged is still the folder a person picked, and downloads wait for
/// it rather than landing somewhere else.
pub fn chosen_root(app: &AppHandle) -> Option<PathBuf> {
    let state = app.state::<crate::Db>();
    let raw = {
        let conn = state.0.lock().unwrap();
        crate::db::get_setting(&conn, DOWNLOAD_DIR_SETTING)
    }?;
    let p = PathBuf::from(raw.trim());
    p.is_absolute().then_some(p)
}

/// The folder a download queued now goes to: the chosen one, else the app's
/// own. The chosen one is not made if it is missing; the app's own always is.
pub fn library_root(app: &AppHandle) -> Result<PathBuf> {
    match chosen_root(app) {
        Some(p) => Ok(p),
        None => default_root(app),
    }
}

/// Keep the last few lines of stderr so a failure can say what actually broke
/// rather than just surfacing an exit code.
struct Tail(Vec<String>);
impl Tail {
    fn new() -> Self {
        Tail(Vec::new())
    }
    fn push(&mut self, line: String) {
        if line.trim().is_empty() {
            return;
        }
        self.0.push(line);
        if self.0.len() > 12 {
            self.0.remove(0);
        }
    }
    fn text(&self) -> String {
        let t = self.0.join(" / ");
        if t.is_empty() {
            "(no output)".into()
        } else {
            t
        }
    }
}

/// Where a person keeps an ffmpeg of their own, when they have pointed the app
/// at one (D133). Unset, the default, is the one that ships.
pub const FFMPEG_SETTING: &str = "ffmpeg.path";

/// That ffmpeg, if it is set and still there.
///
/// A path that has gone (an unplugged drive, an uninstalled copy) is the
/// bundled one rather than an error, like a cookies file that has gone: a
/// download the week before a storm keeps working, and the library says the
/// person's copy is missing (D133).
pub fn own_ffmpeg(app: &AppHandle) -> Option<PathBuf> {
    let state = app.state::<crate::Db>();
    let raw = {
        let conn = state.0.lock().unwrap();
        crate::db::get_setting(&conn, FFMPEG_SETTING)
    }?;
    let p = PathBuf::from(raw.trim());
    (p.is_absolute() && p.is_file()).then_some(p)
}

/// The ffmpeg a job runs: the person's own when there is one, else the one
/// that ships.
fn ffmpeg_for(app: &AppHandle) -> Option<PathBuf> {
    own_ffmpeg(app).or_else(bundled_ffmpeg)
}

/// "Artist - Song [Official Video]" as the artist and the song (D134), split
/// at the first dash with a space either side, the song without the trailing
/// tags a video title adds. None when there is no such dash, or nothing on
/// one side of it.
fn split_song(title: &str) -> Option<(String, String)> {
    let at = [" - ", " \u{2013} ", " \u{2014} "]
        .iter()
        .filter_map(|sep| title.find(sep).map(|i| (i, sep.len())))
        .min()?;
    let artist = title[..at.0].trim();
    let song = strip_video_tags(title[at.0 + at.1..].trim());
    (!artist.is_empty() && !song.is_empty()).then(|| (artist.to_string(), song))
}

/// The bracketed tags a music video's title ends with that are not part of
/// the song's name. A short list on purpose: "(feat. …)", "(Live)" and
/// "(Remastered)" say which recording it is, and stay.
fn strip_video_tags(song: &str) -> String {
    const TAGS: [&str; 16] = [
        "official video",
        "official music video",
        "official audio",
        "official lyric video",
        "official visualizer",
        "lyric video",
        "lyrics",
        "audio",
        "video",
        "music video",
        "visualizer",
        "video oficial",
        "audio oficial",
        "hd",
        "hq",
        "4k",
    ];
    let mut s = song.trim().to_string();
    loop {
        let close = match s.chars().last() {
            Some(')') => '(',
            Some(']') => '[',
            _ => break,
        };
        let Some(open) = s.rfind(close) else { break };
        let inner = s[open + 1..s.len() - 1].trim().to_lowercase();
        if !TAGS.contains(&inner.as_str()) {
            break;
        }
        s = s[..open].trim_end().to_string();
    }
    s
}

/// Whether a file is named as an ffmpeg is, before it is run to ask (D133):
/// `ffmpeg.exe`, or a name that begins with it, like the sidecar's own
/// `ffmpeg-x86_64-pc-windows-msvc.exe`; on Linux `ffmpeg`, with no extension.
pub fn named_like_ffmpeg(name: &str) -> std::result::Result<(), String> {
    named_like_ffmpeg_on(name, std::env::consts::EXE_SUFFIX)
}

/// `named_like_ffmpeg` for a platform's executable suffix, `.exe` or none.
fn named_like_ffmpeg_on(name: &str, suffix: &str) -> std::result::Result<(), String> {
    let n = name.to_ascii_lowercase();
    let ends_right = if suffix.is_empty() {
        !n.contains('.')
    } else {
        n.ends_with(suffix)
    };
    if n.starts_with("ffmpeg") && ends_right {
        Ok(())
    } else {
        Err(format!(
            "{name} is not ffmpeg: pick a file called ffmpeg{suffix}"
        ))
    }
}

/// Whether an ffmpeg can do this app's work, from what it says about itself:
/// `-version` and `-encoders`. The version line when it can; the reason when
/// it cannot, in words for the person who picked it (D133). The one encoder
/// the pipeline names is LAME, for the MP3 (D3); everything else it and
/// yt-dlp use is ffmpeg's own and in every build.
pub fn check_ffmpeg(version: &str, encoders: &str) -> std::result::Result<String, String> {
    let line = version.lines().next().unwrap_or("").trim();
    if !line.starts_with("ffmpeg version") {
        return Err("that program did not answer as ffmpeg does".into());
    }
    if !encoders
        .lines()
        .any(|l| l.split_whitespace().nth(1) == Some("libmp3lame"))
    {
        return Err(format!(
            "{line} has no MP3 encoder (libmp3lame), which every download needs"
        ));
    }
    Ok(line.to_string())
}

/// Path to the bundled ffmpeg, which Tauri places beside the main executable.
///
/// yt-dlp needs ffmpeg itself for `--embed-metadata` and `--convert-thumbnails`.
/// Without this it searches PATH — which happens to work on a dev box with
/// ffmpeg installed, and silently doesn't on a clean machine. That is exactly
/// the failure this app cannot have the week before a storm.
fn bundled_ffmpeg() -> Option<PathBuf> {
    bundled("ffmpeg")
}

/// Path to the bundled deno, for the same reason (D46): yt-dlp looks for its
/// JS runtime on PATH. On Windows it also found the copy beside it; on Linux
/// it does not, and says "JS runtimes: none", the quiet loss of formats D46
/// is about (found running the pinned build, D184).
fn bundled_deno() -> Option<PathBuf> {
    bundled("deno")
}

/// A sidecar Tauri placed beside the main executable, by its bare name.
fn bundled(name: &str) -> Option<PathBuf> {
    let p = std::env::current_exe()
        .ok()?
        .parent()?
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    p.exists().then_some(p)
}

/// The browsers yt-dlp can read a cookie store from on Windows (D113).
///
/// An allowlist because the value reaches argv: nothing a person picks goes
/// near yt-dlp's flag surface, which is the same rule `validate_url` keeps
/// about `--exec`. Safari is left out (D266).
pub const BROWSERS: [&str; 7] = [
    "firefox", "brave", "chrome", "chromium", "edge", "opera", "vivaldi",
];

/// One cookie store a person can read from: a browser, and which of its
/// profiles (D115).
///
/// `--cookies-from-browser chrome` means `chrome:Default`, which is the trap
/// this type exists to remove: a second Chrome profile is where a YouTube
/// sign-in often lives, and reading the first one returns a jar full of real
/// cookies with no session in it.
#[derive(Debug, Clone, Serialize)]
pub struct CookieSource {
    /// The browser, always one of `BROWSERS`.
    pub browser: String,
    /// The profile directory (Chromium) or profile name (Firefox), when the
    /// browser has more than the one.
    pub profile: Option<String>,
    /// What the picker shows: the browser, and the profile's own name when it
    /// has one worth reading.
    pub label: String,
    /// What goes to `--cookies-from-browser`, built here so nothing a person
    /// types ever reaches argv.
    pub spec: String,
}

/// Where one machine's browsers keep their profiles, and where a cookie
/// database is copied to be looked at. Handed to what reads them and not
/// looked up there, so a test reads a tree of its own and never the profiles
/// of whoever runs it (D219).
struct Browsers {
    /// `%LOCALAPPDATA%`, which every Chromium browser keeps its own under.
    local: Option<PathBuf>,
    firefox: Vec<PathBuf>,
    tmp: PathBuf,
}

impl Browsers {
    fn of_this_machine() -> Self {
        Self {
            local: std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
            firefox: firefox_roots(),
            tmp: std::env::temp_dir(),
        }
    }
}

/// Every profile of every browser installed, in the order `BROWSERS` lists
/// them (D115). Directory listings and one small JSON file: no cookie
/// database is opened, and no cookie is read.
pub fn cookie_sources() -> Vec<CookieSource> {
    sources_of(&Browsers::of_this_machine())
}

fn sources_of(on: &Browsers) -> Vec<CookieSource> {
    let mut out = Vec::new();
    for browser in BROWSERS {
        match browser {
            "firefox" => out.extend(firefox_profiles(on)),
            _ => out.extend(chromium_profiles(on, browser)),
        }
    }
    out
}

fn source(browser: &str, profile: Option<String>, name: Option<String>) -> CookieSource {
    let label = match (&profile, &name) {
        (Some(_), Some(n)) => format!("{browser} — {n}"),
        (Some(p), None) => format!("{browser} — {p}"),
        _ => browser.to_string(),
    };
    let spec = match &profile {
        Some(p) => format!("{browser}:{p}"),
        None => browser.to_string(),
    };
    CookieSource {
        browser: browser.to_string(),
        profile,
        label,
        spec,
    }
}

/// Chromium keeps one folder per profile under `User Data`, and the display
/// names in `Local State`. A profile with no `Cookies` file has never stored
/// one, so it is not a source.
fn chromium_profiles(on: &Browsers, browser: &str) -> Vec<CookieSource> {
    let Some(root) = chromium_root(on, browser) else {
        return Vec::new();
    };
    let names: std::collections::HashMap<String, String> =
        std::fs::read_to_string(root.join("Local State"))
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| {
                v.get("profile")?.get("info_cache")?.as_object().map(|o| {
                    o.iter()
                        .filter_map(|(dir, info)| {
                            Some((dir.clone(), info.get("name")?.as_str()?.to_string()))
                        })
                        .collect()
                })
            })
            .unwrap_or_default();

    let mut found: Vec<CookieSource> = Vec::new();
    let Ok(entries) = std::fs::read_dir(&root) else {
        return found;
    };
    for e in entries.filter_map(|e| e.ok()) {
        if !e.path().is_dir() {
            continue;
        }
        let dir = e.file_name().to_string_lossy().into_owned();
        // Chromium moved the file under `Network/` and still reads the old
        // place on older profiles.
        let has_cookies = e.path().join("Cookies").is_file()
            || e.path().join("Network").join("Cookies").is_file();
        if !has_cookies {
            continue;
        }
        found.push(source(browser, Some(dir.clone()), names.get(&dir).cloned()));
    }
    found.sort_by(|a, b| a.spec.cmp(&b.spec));
    found
}

fn chromium_root(on: &Browsers, browser: &str) -> Option<PathBuf> {
    let local = on.local.as_ref()?;
    let rel = match browser {
        "chrome" => r"Google\Chrome\User Data",
        "chromium" => r"Chromium\User Data",
        "brave" => r"BraveSoftware\Brave-Browser\User Data",
        "edge" => r"Microsoft\Edge\User Data",
        "vivaldi" => r"Vivaldi\User Data",
        "opera" => r"Opera Software\Opera Stable",
        _ => return None,
    };
    let p = local.join(rel);
    p.is_dir().then_some(p)
}

/// Firefox lists its profiles in `profiles.ini`, by name and path. yt-dlp
/// takes either; the name is what a person recognises.
fn firefox_profiles(on: &Browsers) -> Vec<CookieSource> {
    on.firefox
        .iter()
        .filter_map(|root| {
            let ini = std::fs::read_to_string(root.join("profiles.ini")).ok()?;
            Some(profiles_in(&ini, root))
        })
        .flatten()
        .filter(|(_, dir)| dir.join("cookies.sqlite").is_file())
        .map(|(name, dir)| {
            source(
                "firefox",
                Some(dir.to_string_lossy().into_owned()),
                Some(name),
            )
        })
        .collect()
}

/// Where Firefox keeps its profiles: `%APPDATA%\Mozilla\Firefox` on Windows;
/// on Linux (#187) wherever the install put them, which on Ubuntu is the
/// snap's folder, then Flatpak's, the classic `~/.mozilla`, and newer
/// Firefox's XDG folder; and the one it has on a Mac (D266). Read from the
/// environment, so no platform needs a `cfg`: Windows and the others lack each
/// other's variable, and a folder that is not there has no profiles.
fn firefox_roots() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(appdata) = std::env::var_os("APPDATA") {
        out.push(PathBuf::from(appdata).join("Mozilla").join("Firefox"));
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for rel in [
            ".mozilla/firefox",
            "snap/firefox/common/.mozilla/firefox",
            ".var/app/org.mozilla.firefox/.mozilla/firefox",
            ".config/mozilla/firefox",
            "Library/Application Support/Firefox",
        ] {
            out.push(rel.split('/').fold(home.clone(), |p, part| p.join(part)));
        }
    }
    out
}

/// Each profile `profiles.ini` names, and its folder: `Path=` is relative to
/// the ini's own folder unless `IsRelative=0`, and always written with `/`.
fn profiles_in(ini: &str, root: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let (mut name, mut path, mut relative) = (None::<String>, None::<String>, true);
    let mut flush = |name: &mut Option<String>, path: &mut Option<String>, relative: &mut bool| {
        if let (Some(n), Some(p)) = (name.take(), path.take()) {
            let dir = if *relative {
                p.split('/')
                    .fold(root.to_path_buf(), |d, part| d.join(part))
            } else {
                PathBuf::from(p)
            };
            out.push((n, dir));
        }
        *relative = true;
    };
    for line in ini.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            flush(&mut name, &mut path, &mut relative);
        } else if let Some(v) = line.strip_prefix("Name=") {
            name = Some(v.to_string());
        } else if let Some(v) = line.strip_prefix("Path=") {
            path = Some(v.to_string());
        } else if let Some(v) = line.strip_prefix("IsRelative=") {
            relative = v != "0";
        }
    }
    flush(&mut name, &mut path, &mut relative);
    out
}

/// The cookie database behind one source, and the query that lists the names
/// in it for youtube.com. Firefox and Chromium keep different schemas.
fn store_db(on: &Browsers, s: &CookieSource) -> Option<(PathBuf, &'static str)> {
    if s.browser == "firefox" {
        let dir = PathBuf::from(s.profile.as_deref()?);
        let db = dir.join("cookies.sqlite");
        return db.is_file().then_some((
            db,
            "SELECT name FROM moz_cookies WHERE host LIKE '%youtube.com'",
        ));
    }
    let root = chromium_root(on, &s.browser)?;
    let prof = root.join(s.profile.as_deref()?);
    // Chromium moved the file under `Network/` and older profiles still have
    // it beside the rest.
    for p in [prof.join("Network").join("Cookies"), prof.join("Cookies")] {
        if p.is_file() {
            return Some((
                p,
                "SELECT name FROM cookies WHERE host_key LIKE '%youtube.com'",
            ));
        }
    }
    None
}

/// Which stores on this machine hold a YouTube sign-in (D115).
///
/// Called at exactly one moment: an export came back with no session in it,
/// which is when "where is the sign-in, then?" is the only useful thing left
/// to say. It copies each cookie database to a temporary file (the browser
/// keeps the original locked), reads cookie **names** for youtube.com, and
/// deletes the copy. No cookie value is read, nothing is kept, and a store
/// that will not copy is skipped rather than guessed at.
pub fn stores_with_session() -> Vec<String> {
    signed_in_on(&Browsers::of_this_machine())
}

fn signed_in_on(on: &Browsers) -> Vec<String> {
    const SESSION: [&str; 3] = ["SID", "__Secure-1PSID", "LOGIN_INFO"];
    let mut out = Vec::new();
    for (i, s) in sources_of(on).into_iter().enumerate() {
        let Some((db, query)) = store_db(on, &s) else {
            continue;
        };
        let copy = on
            .tmp
            .join(format!("{COOKIE_PEEK}{}-{i}.db", std::process::id()));
        if std::fs::copy(&db, &copy).is_err() {
            // A copy that stopped part way is part of a cookie database, and
            // goes the same way as a whole one.
            let _ = std::fs::remove_file(&copy);
            continue;
        }
        let found = rusqlite::Connection::open(&copy)
            .and_then(|conn| {
                let mut st = conn.prepare(query)?;
                let mut rows = st.query([])?;
                let mut hit = false;
                while let Some(r) = rows.next()? {
                    let name: String = r.get(0)?;
                    if SESSION.contains(&name.as_str()) {
                        hit = true;
                        break;
                    }
                }
                Ok(hit)
            })
            .unwrap_or(false);
        let _ = std::fs::remove_file(&copy);
        if found {
            out.push(s.label);
        }
    }
    out
}

/// What an export produced: where the jar landed, and how many cookies are in
/// it — the count is what tells a person it worked, and it is all this app
/// ever says about the contents.
#[derive(Debug, Clone, Serialize)]
pub struct CookieExport {
    pub path: String,
    pub count: usize,
    /// Whether a YouTube sign-in is among them (D113). A jar full of a
    /// browser's ordinary cookies still fails every age gate, and finding
    /// that out at the export beats finding it out per download.
    pub youtube: bool,
    /// When it has none: the stores on this machine that do (D115). The
    /// owner read three browsers in turn and the app never said "that one" —
    /// which it can, since it already knows what the stores are.
    pub elsewhere: Vec<String>,
    /// This read had no sign-in and the jar already in use did, so the jar in
    /// use stayed (D115). `path` is that jar either way.
    pub kept: bool,
    /// The store *is* signed in — its database holds the session cookies by
    /// name — and yet none came through, so they were encrypted where yt-dlp
    /// cannot open them (Chromium's App-Bound Encryption). The owner was
    /// signed in to YouTube in every browser and was told, three times, to
    /// sign in: an encrypted sign-in and an absent one read identically from
    /// the jar, and only the database can tell them apart.
    pub encrypted: bool,
}

/// The file a cookie read writes, beside the jar it may replace (D115).
const COOKIE_READ: &str = "cookies.reading.txt";

/// Remove what a cookie read left when the app went in the middle of it
/// (D221), at launch: a browser's cookies, kept for nothing.
pub fn forget_cookie_read(data: &Path) {
    let _ = std::fs::remove_file(data.join(COOKIE_READ));
}

/// What the app's own copies of a browser's cookie database are called, in
/// the temp folder (`stores_with_session`).
const COOKIE_PEEK: &str = "hp-cookie-peek-";

/// And those (D226): the app may go while it looks at one.
fn forget_cookie_peeks(tmp: &Path, age: std::time::Duration) {
    for e in std::fs::read_dir(tmp).into_iter().flatten().flatten() {
        let ours = e.file_name().to_string_lossy().starts_with(COOKIE_PEEK);
        if ours && unpacked::older_than(&e.path(), age) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Read a browser's cookie store with yt-dlp and write the jar into the app's
/// own data folder (D113).
///
/// yt-dlp dumps the jar it loaded whenever `--cookies` names a file, so this
/// is one run of the tool that already ships. It needs a URL to accept the
/// job, and the URL it gets is `https://cookies.invalid/`: `.invalid` is
/// reserved by RFC 2606 and can never resolve, so the run cannot reach anyone
/// — the extraction fails, the jar is written anyway, and the exit code is
/// ignored on purpose. What counts as success is a file with cookies in it.
pub async fn export_cookies(app: &AppHandle, spec: &str) -> Result<CookieExport> {
    // A spec, not a browser: `chrome:Profile 1` (D115). Checked against what
    // `cookie_sources` found rather than parsed permissively — the value
    // reaches argv, so it may only ever be one this machine offered.
    let known = cookie_sources();
    let Some(source) = known.into_iter().find(|s| s.spec == spec) else {
        return Err(PipelineError::BadUrl(format!(
            "{spec} is not a cookie store this machine offers"
        )));
    };
    let browser = source.browser.as_str();
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| PipelineError::Io(format!("no app data dir: {e}")))?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| PipelineError::Io(format!("couldn't create {}: {e}", dir.display())))?;
    // The live jar, and a scratch file the export writes first (D115). The
    // owner read a signed-in Firefox profile, then a signed-out Chrome one,
    // and the second read overwrote the first: every age gate failed again
    // with a working session one click behind it. So a read lands beside the
    // jar and replaces it only when that loses nothing.
    let live = dir.join("cookies.txt");
    let out = dir.join(COOKIE_READ);
    let _ = std::fs::remove_file(&out);

    let args = cookie_read_args(&source.spec, &out);
    // No Pause for this one, but a quit ends it (D221): what it is writing
    // is a browser's cookies.
    let (mut rx, _held) = start_ytdlp(app, None, args)?;

    let mut tail = Tail::new();
    while let Some(ev) = rx.recv().await {
        match ev {
            CommandEvent::Stdout(b) | CommandEvent::Stderr(b) => {
                tail.push(String::from_utf8_lossy(&b).trim().to_string())
            }
            _ => {}
        }
    }

    // Ended by a quit, it leaves half a jar, which must not replace a whole
    // one.
    if goes_on(app, None).is_err() {
        let _ = std::fs::remove_file(&out);
        return Err(PipelineError::Stopped);
    }
    let count = count_cookies(&out);
    if count == 0 {
        // Nothing usable: leave no half-written jar behind for yt-dlp to send.
        let _ = std::fs::remove_file(&out);
        return Err(PipelineError::Io(explain_export(browser, &tail.text())));
    }
    let youtube = jar_has_youtube_session(&out);
    let kept = settle_read(&out, &live)
        .map_err(|e| PipelineError::Io(format!("couldn't keep the cookies it read: {e}")))?;
    // Only when there is bad news to explain: see `stores_with_session`.
    let with_session = if youtube {
        Vec::new()
    } else {
        stores_with_session()
    };
    Ok(CookieExport {
        path: live.to_string_lossy().into_owned(),
        count,
        youtube,
        kept,
        encrypted: with_session.contains(&source.label),
        elsewhere: with_session
            .into_iter()
            .filter(|l| *l != source.label)
            .collect(),
    })
}

/// The cookie read's arguments, split out so their shape can be tested
/// without an app. `IGNORE_CONFIG` and `NO_PLUGIN_DIRS` lead them, as they
/// lead every other call: this is the call that opens a browser's cookies.
fn cookie_read_args(spec: &str, out: &Path) -> Vec<String> {
    vec![
        IGNORE_CONFIG.into(),
        NO_PLUGIN_DIRS.into(),
        "--cookies-from-browser".into(),
        spec.into(),
        "--cookies".into(),
        out.to_string_lossy().into_owned(),
        "--simulate".into(),
        "--skip-download".into(),
        "--no-warnings".into(),
        "--".into(),
        "https://cookies.invalid/".into(),
    ]
}

/// Put a fresh read where yt-dlp will use it, unless that loses a sign-in
/// (D115). Returns whether the jar already in use was kept instead.
///
/// The one case that keeps the old jar: it has a YouTube session and the read
/// does not. A store with no session is still worth hearing about — the notice
/// says so — but it is not a reason to throw away one that works.
fn settle_read(read: &Path, live: &Path) -> std::io::Result<bool> {
    let keep = !jar_has_youtube_session(read) && live.is_file() && jar_has_youtube_session(live);
    if keep {
        let _ = std::fs::remove_file(read);
    } else {
        std::fs::rename(read, live)?;
    }
    Ok(keep)
}

/// Cookies in a Netscape jar: every line that is not blank and not a comment.
/// Reading the file this way is deliberate — the count is the only thing this
/// process ever learns about it.
fn count_cookies(path: &Path) -> usize {
    let Ok(text) = std::fs::read_to_string(path) else {
        return 0;
    };
    text.lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .count()
}

/// Whether a jar carries a YouTube sign-in (D113).
///
/// By cookie **name**, never by value: the names below are the first-party
/// session cookies YouTube treats as signed in, and the only thing this
/// process wants to know is whether one of them is there. `__Secure-3PSID`
/// deliberately does not count — it is the cross-site variant, and a jar that
/// has it without the first-party set still gets the age gate, which is
/// exactly what happened on the owner's machine.
fn jar_has_youtube_session(path: &Path) -> bool {
    const SESSION: [&str; 3] = ["SID", "__Secure-1PSID", "LOGIN_INFO"];
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    text.lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            (f.len() >= 7 && f[0].contains("youtube.com")).then(|| f[5])
        })
        .any(|name| SESSION.contains(&name))
}

/// Why a browser would not give up its cookies, in words a person can act on
/// (D113). Both of these were seen on the owner's machine before any of this
/// was written.
fn explain_export(browser: &str, tail: &str) -> String {
    if tail.contains("Could not copy") && tail.contains("cookie database") {
        format!(
            "{browser} is running, so its cookie database is locked. Close it completely — check the tray — and try again."
        )
    } else if tail.contains("DPAPI") || tail.contains("App-Bound") {
        format!(
            "{browser} encrypts its cookies in a way yt-dlp cannot read (Chromium's App-Bound Encryption). Firefox works, or export a cookies.txt yourself and pick it with Cookies."
        )
    } else if tail.contains("could not find") {
        format!("No {browser} profile with cookies was found on this machine.")
    } else {
        format!("{browser} gave up no cookies. yt-dlp said: {tail}")
    }
}

/// Where a person keeps the `cookies.txt` they exported from their own
/// browser, when they have pointed the app at one (D112). Unset, which is the
/// default, means yt-dlp runs with no authentication at all.
pub const COOKIES_SETTING: &str = "ytdlp.cookies";

/// The store a read jar came from, for saying which one was kept (D115).
pub const COOKIES_FROM_SETTING: &str = "ytdlp.cookies.from";

/// That file, if it is set and still there.
///
/// A path that has gone — an unplugged drive, a file they deleted — is no
/// authentication rather than an error: the next age-gated video says what it
/// needs, and everything else keeps working. The file is never read here,
/// never copied, and never logged; only its path is stored, and only yt-dlp
/// opens it.
pub fn cookies_file(app: &AppHandle) -> Option<PathBuf> {
    let state = app.state::<crate::Db>();
    let raw = {
        let conn = state.0.lock().unwrap();
        crate::db::get_setting(&conn, COOKIES_SETTING)
    }?;
    let p = PathBuf::from(raw.trim());
    // Absolute, so nothing resolves against the working directory, and a
    // value that begins with `-` can never reach argv looking like a flag.
    (p.is_absolute() && p.is_file()).then_some(p)
}

/// yt-dlp takes its options from what the app passes it and from nowhere
/// else (D206): this is the first argument of every call, the cookie read
/// included. Options only: the plugin folders are `NO_PLUGIN_DIRS`' to shut.
///
/// Without it yt-dlp also reads a `yt-dlp.conf` in the folder the app was
/// started from, one beside its own exe, and the person's own under their
/// profile. So what a person keeps there for their own yt-dlp was applied to
/// every download here: `--embed-thumbnail`, say, which `download_media`
/// leaves out because it fails an audio job after its download. And a file
/// planted beside the app could carry the `--exec` that `validate_url` and
/// the `--` terminator keep out of argv.
///
/// Run against the bundled binary (2026.08.19, 2026-12-21) with a config
/// holding `--verbose` in each of the three places and the probe's own
/// arguments: each is loaded (`Home config`, `Portable config`, `User
/// config` in the debug output) without this, and none with it.
const IGNORE_CONFIG: &str = "--ignore-config";

/// yt-dlp loads no plugins (D206): the second argument of every call,
/// beside `IGNORE_CONFIG`, which does not cover this.
///
/// yt-dlp imports every package it finds in its plugin folders and runs it:
/// a `yt-dlp-plugins` folder beside its own exe, and the person's own under
/// their profile. So a folder planted beside the app was the door
/// `IGNORE_CONFIG` shuts, one over, and as Python rather than one option;
/// and an extractor a person installed for their own yt-dlp was applied to
/// every download here.
///
/// Run against the bundled binary (2026.08.19, 2026-12-21) with
/// `--ignore-config` first: a module under `%APPDATA%\yt-dlp\plugins`, and
/// one under `yt-dlp-plugins` beside a copy of the exe, each ran its code on
/// the probe's arguments and on the cookie read's (with no browser named,
/// so none was opened), and neither ran with this. A probe of a YouTube
/// video came back with the same formats with it and without: the bundled
/// deno and yt-dlp's own solver are not plugins.
const NO_PLUGIN_DIRS: &str = "--no-plugin-dirs";

/// Args every yt-dlp invocation needs, plus the person's cookies when they
/// have set some (D112).
fn ytdlp_base(app: &AppHandle) -> Vec<String> {
    ytdlp_args_for(app, false)
}

/// The same, for the one call that wants a list expanded rather than reduced
/// to its first video (#137).
fn ytdlp_args_for(app: &AppHandle, playlists: bool) -> Vec<String> {
    ytdlp_args(
        cookies_file(app).as_deref(),
        playlists,
        bundled_deno().as_deref(),
    )
}

/// The same list without the lookup, so its shape can be tested without an app.
///
/// `--js-runtimes deno` is D46. Without a JS runtime, yt-dlp warns that
/// "YouTube extraction without a JS runtime has been deprecated" and silently
/// returns fewer formats — a degradation that looks like success. With the
/// bundled deno's path it is `deno:<path>`, yt-dlp's `RUNTIME[:PATH]`, which
/// splits at the first colon, so a drive letter's survives.
///
/// `--no-playlist` is on every call but the list probe: a job downloads the one
/// video it was queued for, so its file keeps the `[id]` a resume depends on
/// (D49), and a pasted `watch?v=…&list=…` never turns into forty downloads
/// nobody asked for.
///
/// `IGNORE_CONFIG` and `NO_PLUGIN_DIRS` come first, on every call.
fn ytdlp_args(cookies: Option<&Path>, playlists: bool, deno: Option<&Path>) -> Vec<String> {
    let runtime = match deno {
        Some(p) => format!("deno:{}", p.to_string_lossy()),
        None => "deno".into(),
    };
    let mut args: Vec<String> = vec![
        IGNORE_CONFIG.into(),
        NO_PLUGIN_DIRS.into(),
        "--js-runtimes".into(),
        runtime,
        "--no-warnings".into(),
    ];
    if !playlists {
        args.push("--no-playlist".into());
    }
    if let Some(c) = cookies {
        args.push("--cookies".into());
        args.push(c.to_string_lossy().into_owned());
    }
    args
}

/// The yt-dlp failures a person can do something about, in a line rather than
/// the wall of text yt-dlp writes (D112). Everything else keeps yt-dlp's own
/// words: a message nobody has read yet beats a wrong guess at what it means.
pub(crate) fn explain(tail: &str, cookies: &Jar) -> Option<String> {
    // Three different problems wearing one error, and the jar says which
    // (D113, D118). Telling someone to do what they have already done is the
    // worst answer available, so each case says what is actually wrong.
    let cookies_hint = match cookies {
        Jar::None => "Point the app at a cookies.txt exported from a browser you are signed in with, with Cookies file… in Settings, then retry.".to_string(),
        Jar::SignedIn => "The cookies this app is using do carry a YouTube sign-in, so YouTube refused that account: the session may have expired (read the browser again with From a browser), or the account may need to confirm its age on YouTube itself.".to_string(),
        Jar::SignedOut { with_session } => {
            // Firefox first: it is the store Windows never refuses to open.
            let readable: Vec<&String> = with_session.iter().filter(|s| s.starts_with("firefox")).collect();
            if let Some(first) = readable.first() {
                format!("The cookies this app is using have no YouTube sign-in, but {first} has one right now. Read it with From a browser, then retry.")
            } else if !with_session.is_empty() {
                format!(
                    "The cookies this app is using have no YouTube sign-in. {} {} one, but a Chromium browser keeps it encrypted where this app cannot open it: sign in to YouTube in Firefox, read firefox with From a browser, then retry.",
                    with_session.join(", "),
                    if with_session.len() == 1 { "has" } else { "have" },
                )
            } else {
                "The cookies this app is using have no YouTube sign-in. Sign in to YouTube in Firefox, read firefox with From a browser, then retry.".to_string()
            }
        }
    };
    if is_offline(tail) {
        return Some("There is no connection to the internet right now.".to_string());
    }
    let (why, needs_cookies) = if tail.contains("Sign in to confirm your age") {
        (
            "YouTube wants a signed-in session for this one: it is age-restricted.",
            true,
        )
    } else if tail.contains("confirm you") && tail.contains("not a bot") {
        (
            "YouTube asked this download to prove it is not a bot.",
            true,
        )
    } else if tail.contains("members-only") || tail.contains("available to this channel's members")
    {
        (
            "That video is members-only, so it needs an account that has it.",
            true,
        )
    } else if tail.contains("The playlist does not exist") {
        // What YouTube tells anyone not signed in as its owner about a
        // private list, whether or not it exists (#187, found by hand).
        (
            "YouTube will not show that list. A private list looks like this to anyone not signed in as its owner.",
            true,
        )
    } else if tail.contains("Private video") {
        ("That video is private, so nothing can fetch it.", false)
    } else if tail.contains("Video unavailable") {
        ("YouTube says that video is unavailable.", false)
    } else {
        return None;
    };
    Some(if needs_cookies {
        format!("{why} {cookies_hint}")
    } else {
        why.to_string()
    })
}

/// Reject anything that isn't a plain http(s) URL, before it reaches argv.
///
/// This is not paranoia about the user attacking themselves. yt-dlp's flag
/// surface includes `--exec` (run an arbitrary command per download),
/// `--config-location` (load a config file that may itself contain `--exec`)
/// and `--batch-file`. "Paste this link to get the song" is an entirely
/// ordinary thing for someone to be told, and a media downloader is precisely
/// the app where people paste a string without reading it. A value beginning
/// with `-` would be parsed as options, not as a URL.
///
/// Belt and braces: this check, plus a `--` terminator at every call site so
/// yt-dlp stops option parsing before the URL regardless.
pub(crate) fn validate_url(raw: &str) -> Result<String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(PipelineError::BadUrl("no URL given".into()));
    }
    let parsed =
        url::Url::parse(s).map_err(|_| PipelineError::BadUrl(format!("{s:?} isn't a URL")))?;
    match parsed.scheme() {
        "http" | "https" => Ok(parsed.to_string()),
        other => Err(PipelineError::BadUrl(format!(
            "only http and https are supported, not {other:?}"
        ))),
    }
}

/// Whether a job's run may start its next child (D206): not once its row
/// has been paused or cancelled. Asked at the head of every stage, so a stop
/// that landed while the job had no child to kill, after its claim, or
/// between two stages, starts nothing more. A probe made for no job (a
/// pasted link) has no row and nothing to ask. Nothing goes on once the app
/// is closing (D221).
fn goes_on(app: &AppHandle, job_id: Option<i64>) -> Result<()> {
    if app
        .state::<crate::jobs::RunnerHandle>()
        .in_flight
        .is_leaving()
    {
        return Err(PipelineError::Stopped);
    }
    let Some(id) = job_id else {
        return Ok(());
    };
    match with_db(app, |conn| crate::jobs::holds(conn, id)) {
        Some(true) => Ok(()),
        _ => Err(PipelineError::Stopped),
    }
}

/// Hand a job's current child to the runner's registry, so Pause and Cancel
/// can stop it (D117). Each stage replaces the last: probe, download, extract.
///
/// The row is read again once the child is registered (D206,
/// `jobs::register`): a stop that came between the stage's first look and
/// here found no child of this stage to kill, so the stage ends the child
/// itself and stops.
///
/// The hold on a child of no job is handed back, for the stage to keep until
/// it is done: on Windows, letting go of it ends the child (D221).
///
/// `starting` is what `jobs::starting` gave before the child was started. It
/// goes when this returns, and by then a quit can find the child, or it has
/// been ended.
fn track_child(
    app: &AppHandle,
    job_id: Option<i64>,
    child: crate::jobs::Child,
    starting: crate::jobs::Starting,
) -> Result<Option<crate::jobs::Reading>> {
    use crate::jobs::{kill, register, Reading, Running};
    let Some(id) = job_id else {
        let held = Reading::of(app, child, starting);
        return held.map(Some).ok_or(PipelineError::Stopped);
    };
    let running = app.state::<Running>();
    let tracked = register(&running.0, id, child, || goes_on(app, job_id).is_ok());
    let tracked = tracked.map_err(|child| {
        if let Some(child) = child {
            kill(child);
        }
        PipelineError::Stopped
    });
    drop(starting);
    tracked.map(|()| None)
}

/// Where the yt-dlps unpack themselves, one folder each (D226).
fn unpacks_under(app: &AppHandle) -> Option<PathBuf> {
    Some(app.path().app_cache_dir().ok()?.join("yt-dlp"))
}

/// Remove what a crash left there and in the temp folder, at launch, on a
/// thread of its own.
pub fn sweep_unpacked(app: &AppHandle) {
    let under = unpacks_under(app);
    std::thread::spawn(move || {
        if let Some(under) = under {
            unpacked::sweep(&under, unpacked::SETTLED);
        }
        forget_cookie_peeks(&std::env::temp_dir(), unpacked::SETTLED);
    });
}

/// Start the bundled yt-dlp, held for as long as it runs (`track_child`),
/// with a temp folder of its own that goes when it does (D226). Where one
/// cannot be made it has the system's, as it always had.
fn start_ytdlp(
    app: &AppHandle,
    job_id: Option<i64>,
    args: Vec<String>,
) -> Result<(
    tauri::async_runtime::Receiver<CommandEvent>,
    Option<crate::jobs::Reading>,
)> {
    let starting = crate::jobs::starting(app).ok_or(PipelineError::Stopped)?;
    let unpacked = unpacks_under(app).and_then(|under| {
        Unpacked::new(&under)
            .inspect_err(|e| eprintln!("yt-dlp unpacks into the system's temp folder: {e}"))
            .ok()
    });
    let shell = app.shell();
    let mut command = match crate::platform::platform().ytdlp() {
        Some(program) => shell.command(program),
        None => shell
            .sidecar("yt-dlp")
            .map_err(|e| PipelineError::Sidecar(format!("yt-dlp sidecar missing: {e}")))?,
    }
    .args(args);
    if let Some(unpacked) = &unpacked {
        command = command.envs(unpacked::TEMP_NAMES.map(|name| (name, unpacked.path())));
    }
    let (rx, child) = command
        .spawn()
        .map_err(|e| PipelineError::Sidecar(format!("couldn't start yt-dlp: {e}")))?;
    let child = crate::jobs::Child::new(child, unpacked);
    Ok((rx, track_child(app, job_id, child, starting)?))
}

/// Phase 1 — probe. No download. Cheap enough to run on paste.
pub async fn probe(app: &AppHandle, url: &str, job_id: Option<i64>) -> Result<Probed> {
    let url = &validate_url(url)?;
    goes_on(app, job_id)?;
    emit(
        app,
        job_id,
        Progress {
            url: url.into(),
            stage: "probe",
            bytes_done: 0,
            bytes_total: None,
            speed_bps: None,
            eta_s: None,
            note: Some("asking yt-dlp what this is".into()),
        },
    );

    let mut args = ytdlp_base(app);
    // Two entries are enough to know a list by (D222), and a channel can have
    // thousands. `--` ends option parsing: everything after it is a
    // positional argument.
    args.extend([
        "-J".to_string(),
        "--flat-playlist".into(),
        "--playlist-items".into(),
        "1:2".into(),
        "--".into(),
        url.to_string(),
    ]);

    // Pause and Cancel stop this child (D117).
    let (mut rx, _held) = start_ytdlp(app, job_id, args)?;

    let mut json = String::new();
    let mut tail = Tail::new();
    let mut code = 0;

    while let Some(ev) = rx.recv().await {
        match ev {
            CommandEvent::Stdout(b) => json.push_str(&String::from_utf8_lossy(&b)),
            CommandEvent::Stderr(b) => tail.push(String::from_utf8_lossy(&b).trim().to_string()),
            CommandEvent::Terminated(p) => code = p.code.unwrap_or(-1),
            _ => {}
        }
    }
    if code != 0 {
        return Err(PipelineError::YtDlp {
            code,
            tail: tail.text(),
            cookies: jar_state(app, &tail.text()),
        });
    }
    crate::jobs::reached(app, job_id);

    let v: serde_json::Value =
        serde_json::from_str(json.trim()).map_err(|e| PipelineError::Metadata(e.to_string()))?;

    Ok(told_apart(url, probed_from(one_video(&v)?)?))
}

/// A download under the id its file is named by and found by (D49).
///
/// Invariant (D227): two links have one id only when they are one video. A
/// file that carries the id is the finished download, so with one id between
/// two of them the second was called done on the strength of the first one's
/// file, and never fetched. A site's own id keeps that. Of a link to a file,
/// on no site it knows, yt-dlp makes an id from the last part of the address,
/// and `show-1/01.mp3` and `show-2/01.mp3` are both `01`; a page could give
/// its file any video's id. So that one's is told by its link as well, and so
/// is that of a page with a bare player on it (`NO_SITE`).
///
/// So is an id with a character no file name holds. yt-dlp writes another in
/// its place, and a download that was whole was looked for under a name it
/// did not have, and failed, however often it was tried.
fn told_apart(url: &str, probed: Probed) -> Probed {
    let no_site = NO_SITE
        .iter()
        .any(|key| probed.extractor.eq_ignore_ascii_case(key));
    let no_name = |c: char| c.is_control() || r#"\/:*?"<>|"#.contains(c);
    if !no_site && !probed.id.contains(no_name) {
        return probed;
    }
    // It goes into the name as it stands here, so it is kept to what every
    // file system takes, yt-dlp reads as nothing but itself, and
    // `video_id_of` knows for an id.
    let word: String = probed
        .id
        .chars()
        .take(40)
        .map(|c| match c {
            '-' | '_' => c,
            c if c.is_ascii_alphanumeric() => c,
            _ => '_',
        })
        .collect();
    Probed {
        id: format!("{word}-{}", link_digits(url)),
        id_is_made: true,
        ..probed
    }
}

/// yt-dlp's readers that belong to no site, and take an id from the end of an
/// address, by their keys. A link to a file; and a page whose player is a
/// bare tag, a quoted one, WordPress's own, or Camtasia's, where
/// `lesson-1/video.html` and `lesson-2/video.html` are both `video-1`. The
/// last is what the app itself calls an answer that names no reader.
const NO_SITE: [&str; 7] = [
    "Generic",
    "QuotedHTML",
    "HTML5MediaEmbed",
    "WordpressPlaylistEmbed",
    "WordpressMiniAudioPlayerEmbed",
    "CamtasiaEmbed",
    "unknown",
];

/// Whether a folder of downloads is one that `NO_SITE`'s go to: named by the
/// reader (`%(extractor)s`, D49), up to the `:` that yt-dlp writes as a wide
/// one. By the whole of that, since `Unknown Album` is a person's.
pub(crate) fn is_no_sites_folder(name: &str) -> bool {
    let reader = name.split([':', '\u{ff1a}']).next().unwrap_or(name);
    ["generic", "html5", "wordpress", "CamtasiaEmbed"]
        .iter()
        .any(|folder| reader.eq_ignore_ascii_case(folder))
}

/// A reader's name as yt-dlp writes it for a folder's: what no file name holds
/// becomes a wide one of its kind, so `wordpress:playlist` is one folder.
fn folder_of(reader: &str) -> String {
    let wide = |c: char| match c {
        '/' => '\u{29f8}',
        '\\' => '\u{29f9}',
        '"' | '*' | ':' | '<' | '>' | '?' | '|' => char::from_u32(c as u32 + 0xfee0).unwrap_or(c),
        _ => c,
    };
    reader.chars().map(wide).collect()
}

/// What tells two links apart in an id the app makes: ten digits of the
/// SHA-256 of a link as `validate_url` gives it.
pub(crate) fn link_digits(url: &str) -> String {
    let link = Sha256::digest(url.as_bytes());
    link.iter().take(5).map(|b| format!("{b:02x}")).collect()
}

/// Where yt-dlp is to write a download: grouped by extractor, flat within it
/// (D49), under the id it will be looked for by.
fn out_template(root: &Path, probed: &Probed) -> PathBuf {
    let id = if probed.id_is_made {
        &probed.id
    } else {
        "%(id)s"
    };
    root.join(format!("%(extractor)s/%(title)s [{id}].%(ext)s"))
}

/// The one video a probe's answer is about, or the refusal of a link that is
/// a list of them (D222).
///
/// Told by the answer, never by how the link is spelled: a channel, an album
/// or a set has no `list=` in it, `--no-playlist` does not reduce it, and
/// yt-dlp downloaded all of it under one row, of which the first was recorded.
/// A list of one is that one, when the answer names it: a file is found by
/// its video's id (D49), and a feed's entry has none.
fn one_video(v: &serde_json::Value) -> Result<&serde_json::Value> {
    let Some(entries) = v.get("entries").and_then(|e| e.as_array()) else {
        return Ok(v);
    };
    match entries.as_slice() {
        // A channel with one tab is a list with one list in it.
        [only]
            if only.get("entries").is_none() && only.get("id").is_some_and(|i| i.is_string()) =>
        {
            Ok(only)
        }
        _ => Err(PipelineError::WholeList(
            v.get("title").and_then(|t| t.as_str()).map(str::to_string),
        )),
    }
}

/// What a download is called and who it is by (#156, D134), from one video's
/// metadata. Split out so the rule is tested without running yt-dlp.
///
/// YouTube knows a song's name, artists and album for many videos, and
/// yt-dlp hands them over as `track`, `artists` and `album`. That is the name
/// and the artist a library wants: the uploader is the channel, and a label's
/// or a fan's upload of a song is not by the label or the fan. But YouTube
/// lists the music *in* a video too, so a vlog with a licensed song under it
/// carries that song's metadata as well. The song is taken only when the
/// video's own title names the track or one of its artists.
///
/// A video with no music metadata that YouTube files under Music, and whose
/// title reads "Artist - Song", is split there: a label's or an artist's own
/// upload of a song carries no metadata at all, and its channel is not its
/// artist (the owner's call, D134). Any other video keeps its title and its
/// channel, as every download did before: a vlog is never split.
fn probed_from(node: &serde_json::Value) -> Result<Probed> {
    let text = |k: &str| {
        node.get(k)
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let id = text("id").ok_or_else(|| PipelineError::Metadata("no id in yt-dlp output".into()))?;
    let video_title = text("title").unwrap_or_else(|| id.clone());
    let artists: Vec<String> = match node.get("artists").and_then(|a| a.as_array()) {
        Some(list) => list
            .iter()
            .filter_map(|x| x.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        None => text("artist").into_iter().collect(),
    };
    let track = text("track");
    let named = |what: &str| video_title.to_lowercase().contains(&what.to_lowercase());
    let is_the_song = track.as_deref().is_some_and(named) || artists.iter().any(|a| named(a));
    let channel = text("uploader").or_else(|| text("channel"));
    let music = node
        .get("categories")
        .and_then(|c| c.as_array())
        .is_some_and(|c| c.iter().any(|x| x.as_str() == Some("Music")));
    let (title, uploader, album) = match track {
        Some(track) if is_the_song => (
            track,
            if artists.is_empty() {
                channel
            } else {
                Some(artists.join(", "))
            },
            text("album"),
        ),
        _ => match split_song(&video_title).filter(|_| music) {
            Some((artist, song)) => (song, Some(artist), None),
            None => (video_title, channel, None),
        },
    };

    Ok(Probed {
        title,
        uploader,
        album,
        duration_s: node.get("duration").and_then(|x| x.as_f64()),
        // The one entry of a list of one names its site in `ie_key` alone.
        extractor: node
            .get("extractor_key")
            .or_else(|| node.get("extractor"))
            .or_else(|| node.get("ie_key"))
            .and_then(|x| x.as_str())
            .unwrap_or("unknown")
            .to_string(),
        folder: folder_of(
            &text("extractor")
                .or_else(|| text("ie_key"))
                .unwrap_or_default(),
        ),
        filesize_approx: node
            .get("filesize_approx")
            .and_then(|x| x.as_u64())
            .or_else(|| node.get("filesize").and_then(|x| x.as_u64())),
        id,
        id_is_made: false,
    })
}

/// A list a person pasted, read without downloading anything (#137).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistProbe {
    /// The `list=` id, which is also how a second import recognises it.
    pub id: String,
    pub title: String,
    pub uploader: Option<String>,
    pub items: Vec<PlaylistItem>,
}

/// One entry of a flat playlist. `duration_s` is missing more often than not —
/// `--flat-playlist` is one request for the whole list and yt-dlp does not
/// visit each video to fill it in, which is the entire point of using it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistItem {
    pub id: String,
    pub title: String,
    pub url: String,
    pub duration_s: Option<f64>,
    /// A row whose file name carries this id is in the library, per kind, so
    /// the picker can say so for the kind being queued rather than queueing a
    /// second copy (D139). The MP3 of a video is not the video (D80).
    pub have_audio: bool,
    pub have_video: bool,
    /// Why YouTube told us nothing about it, when it did not (D119):
    /// `"deleted"` or `"private"` when the list says so, `"no details"` when
    /// the entry is a bare id. A bare id is usually a deleted or private video
    /// and sometimes an age-restricted one, so the picker says it cannot tell
    /// rather than guessing, and does not queue it unless asked.
    pub missing: Option<String>,
}

/// The `list=` id in a URL, if there is one.
///
/// Parsed rather than pattern-matched on the whole URL because the id is what
/// everything else here keys on: whether the list is real, what the playlist
/// gets named, and which entries to ask for.
pub fn list_id_of(url: &str) -> Option<String> {
    let (_, query) = url.split_once('?')?;
    query
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == "list")
        .map(|(_, v)| v.to_string())
        .filter(|v| !v.is_empty())
}

/// The id of the YouTube video a link names, when it names one (#163): a
/// `watch?v=`, a `youtu.be/`, a `shorts/`, `live/` or `embed/` link. `None` for
/// any other site, which yt-dlp may still fetch but which prep cannot tell
/// apart from another line naming the same thing.
pub fn youtube_video_id(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url.trim()).ok()?;
    let host = parsed
        .host_str()?
        .trim_start_matches("www.")
        .trim_start_matches("m.");
    let id = if host == "youtu.be" {
        parsed.path_segments()?.next().map(str::to_string)
    } else if host == "youtube.com" || host == "music.youtube.com" {
        let mut segs = parsed.path_segments()?;
        match segs.next() {
            Some("watch") => parsed
                .query_pairs()
                .find(|(k, _)| k == "v")
                .map(|(_, v)| v.into_owned()),
            // `embed/videoseries?list=` is a list with a player round it.
            Some("shorts") | Some("live") | Some("embed") => segs
                .next()
                .filter(|id| *id != "videoseries")
                .map(str::to_string),
            _ => None,
        }
    } else {
        None
    }?;
    let ok = (6..=20).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    ok.then_some(id)
}

/// Whether a URL names one video rather than only a list (#137).
///
/// This matters because `--no-playlist` means "when the URL is a video *and* a
/// list, take the video". Handed a bare `playlist?list=…` there is no video to
/// take, and yt-dlp downloads the whole list — one queued job that quietly
/// becomes forty downloads. So a URL with a list and no video is refused as a
/// job and read as a list instead.
///
/// The video can be in the path and not in a `v=`: the short link YouTube
/// shares for a video inside a list or a mix is `youtu.be/<id>?list=…`. Only
/// there: a `shorts/`, `live/` or `embed/` link with a list on it is the whole
/// list to yt-dlp, whatever `--no-playlist` says.
pub fn names_a_video(url: &str) -> bool {
    let Some((_, query)) = url.split_once('?') else {
        return true;
    };
    let short = url::Url::parse(url).is_ok_and(|u| u.host_str() == Some("youtu.be"));
    if short && youtube_video_id(url).is_some() {
        return true;
    }
    query
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .any(|(k, v)| k == "v" && !v.is_empty())
}

/// Whether a list is one YouTube generates on the fly rather than one somebody
/// made (#137).
///
/// `RD…` is radio: My Mix, a song radio, an artist radio. They are endless,
/// personalised, and different the next time you ask — there is nothing to
/// snapshot, so importing one is offering a person something this app cannot
/// keep its side of.
pub fn is_generated_list(list_id: &str) -> bool {
    list_id.starts_with("RD")
}

/// Read a list with one yt-dlp call and no downloads (#137, architecture.md
/// phase 1).
///
/// `--flat-playlist` is what makes this one request instead of one per video:
/// yt-dlp returns the entries without visiting them. `--no-playlist` is
/// dropped here and nowhere else — the per-item jobs keep it, so a job always
/// downloads exactly the one video it was queued for (D49's `[id]` in the file
/// name depends on that).
pub async fn probe_playlist(app: &AppHandle, url: &str) -> Result<PlaylistProbe> {
    let url = validate_url(url)?;
    let list_id = list_id_of(&url).unwrap_or_default();
    if is_generated_list(&list_id) {
        return Err(PipelineError::BadUrl(format!(
            "{list_id} is a mix YouTube makes up as it goes, not a list someone saved. There is nothing to snapshot; the video itself will import."
        )));
    }

    let mut args = ytdlp_args_for(app, true);
    args.extend([
        "-J".to_string(),
        "--flat-playlist".into(),
        "--".into(),
        url.clone(),
    ]);
    // Kept for as long as it runs (D221).
    let (mut rx, _held) = start_ytdlp(app, None, args)?;

    let mut json = String::new();
    let mut tail = Tail::new();
    let mut code = 0;
    while let Some(ev) = rx.recv().await {
        match ev {
            CommandEvent::Stdout(b) => json.push_str(&String::from_utf8_lossy(&b)),
            CommandEvent::Stderr(b) => tail.push(String::from_utf8_lossy(&b).trim().to_string()),
            CommandEvent::Terminated(p) => code = p.code.unwrap_or(-1),
            _ => {}
        }
    }
    if code != 0 {
        return Err(PipelineError::YtDlp {
            code,
            tail: tail.text(),
            cookies: jar_state(app, &tail.text()),
        });
    }
    crate::jobs::reached(app, None);
    let v: serde_json::Value =
        serde_json::from_str(json.trim()).map_err(|e| PipelineError::Metadata(e.to_string()))?;
    let have = |id: &str| with_db(app, |conn| crate::library::held(conn, id)).unwrap_or_default();
    Ok(playlist_from(&v, &list_id, have))
}

/// The mapping, split out so the shape of yt-dlp's answer can be tested
/// without running it.
fn playlist_from(
    v: &serde_json::Value,
    list_id: &str,
    have: impl Fn(&str) -> crate::library::Held,
) -> PlaylistProbe {
    let str_of = |node: &serde_json::Value, k: &str| {
        node.get(k)
            .and_then(|x| x.as_str())
            .map(str::to_string)
            .filter(|s| !s.is_empty())
    };
    let entries = v.get("entries").and_then(|e| e.as_array());
    // A list may hold one video twice. It is one download, and the picker
    // keys its rows by id, so a repeat threw while drawing and left the
    // library saying "Reading the list…" for good (found by hand on #187).
    // The first place it appears is the one kept.
    let mut seen = std::collections::HashSet::new();
    let items = entries
        .map(|a| {
            a.iter()
                .filter_map(|e| {
                    let id = str_of(e, "id").filter(|id| seen.insert(id.clone()))?;
                    let title = str_of(e, "title");
                    // YouTube marks the entries it will not show; a bare id
                    // is the same thing unexplained (D119).
                    let missing = match title.as_deref() {
                        Some("[Deleted video]") => Some("deleted"),
                        Some("[Private video]") => Some("private"),
                        None => Some("no details"),
                        Some(_) => None,
                    }
                    .map(str::to_string);
                    let held = have(&id);
                    Some(PlaylistItem {
                        title: match (&title, &missing) {
                            (Some(t), None) => t.clone(),
                            _ => "Unknown video".to_string(),
                        },
                        missing,
                        // Built from the id rather than taken from `url`: an
                        // entry's own URL can carry the list back with it, and
                        // a job must name one video and nothing else.
                        url: format!("https://www.youtube.com/watch?v={id}"),
                        duration_s: e.get("duration").and_then(|x| x.as_f64()),
                        have_audio: held.audio,
                        have_video: held.video,
                        id,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    PlaylistProbe {
        id: str_of(v, "id").unwrap_or_else(|| list_id.to_string()),
        title: str_of(v, "title")
            .or_else(|| str_of(v, "playlist_title"))
            .unwrap_or_else(|| "Playlist".to_string()),
        uploader: str_of(v, "uploader").or_else(|| str_of(v, "channel")),
        items,
    }
}

/// The five fields of one progress line, in template order: bytes downloaded,
/// total bytes, speed in bytes/s, ETA in seconds, status. A tuple rather than a
/// struct because every call site destructures it on the spot.
type ProgressLine = (u64, Option<u64>, Option<f64>, Option<u64>, String);

/// How many fragments of a download are in before yt-dlp's estimate of its
/// total is used: by then, of fragments of one size, it is at most about a
/// tenth too high.
const SETTLED_FRAGMENTS: f64 = 10.0;

/// One `--progress-template` line. Pipe-delimited and parsed positionally —
/// never scrape the human-readable bar (D4), which changes between releases.
///
/// The sixth field, after the status, is yt-dlp's estimate of the total,
/// used only where the exact total is not known (#269): a download in
/// fragments, which a long YouTube video often is, has only the estimate,
/// and without it the bar pulsed for the whole run. Never less than what is
/// already done, since an estimate can be passed near the end.
///
/// The seventh is how many fragments are in. yt-dlp counts the fragment under
/// way twice, so the estimate swings up to (n + 2) / (n + 1) of the real size
/// after n of them: 2.05 times it was measured during the second. Until
/// `SETTLED_FRAGMENTS` are in the total stays unknown, or a download that
/// fits would be marked over budget at its start (D138).
fn parse_progress(line: &str) -> Option<ProgressLine> {
    let rest = line.strip_prefix("HPPROG|")?;
    let f: Vec<&str> = rest.split('|').collect();
    if f.len() < 5 {
        return None;
    }
    // yt-dlp emits "NA" for anything it doesn't know yet.
    let num = |s: &str| s.trim().parse::<f64>().ok();
    let done = num(f[0]).unwrap_or(0.0) as u64;
    let early = f
        .get(6)
        .and_then(|s| num(s))
        .is_some_and(|n| n < SETTLED_FRAGMENTS);
    let estimate = f
        .get(5)
        .filter(|_| !early)
        .and_then(|s| num(s))
        .map(|v| (v as u64).max(done));
    Some((
        done,
        num(f[1]).map(|v| v as u64).or(estimate),
        num(f[2]),
        num(f[3]).map(|v| v as u64),
        f[4].trim().to_string(),
    ))
}

/// What yt-dlp is asked for (`-f`) for a video: the best picture and the best
/// sound, or the best file that has both.
///
/// Where this computer has no picture for some codecs (D263), the best that is
/// in none of them comes first. What was asked for before stays at the end,
/// for a site that has nothing else: its sound plays, and the file is good on
/// another computer. A format that does not say its codec is kept, by the `?`.
fn video_formats(cannot_show: &[&str]) -> String {
    const BEST: &str = "bv*+ba/b";
    if cannot_show.is_empty() {
        return BEST.into();
    }
    let names = cannot_show.join("|").replace('.', r"\.");
    let shown = format!("[vcodec!~=?'(?i)^({names})']");
    format!("bv*{shown}+ba/b{shown}/{BEST}")
}

/// Phase 2 — fetch the best audio stream to a deterministic path.
async fn download_media(
    app: &AppHandle,
    url: &str,
    probed: &Probed,
    job_id: Option<i64>,
    want_video: bool,
    with_cover: bool,
    root: &Path,
) -> Result<(PathBuf, Option<PathBuf>)> {
    stays_in(root, &probed.folder).await?;
    // The probe has ended and its child with it: a Pause or a Cancel since
    // then had nothing to kill (D206).
    goes_on(app, job_id)?;

    // Grouped by extractor, flat within it (D49).
    //
    // architecture.md's template also nested by `%(uploader)s`, which was
    // dropped: on YouTube the uploader is the *channel*, not the artist, so it
    // produced roughly one folder per file for no navigational gain. It is
    // still captured on `media.uploader`, so nothing is lost — and the app's
    // own browser is a DB query (O6), not a directory listing.
    let outtmpl = out_template(root, probed);

    let mut args = ytdlp_base(app);
    // Point yt-dlp at our ffmpeg rather than letting it search PATH: the
    // person's own when they have picked one, the bundled one otherwise.
    if let Some(ff) = ffmpeg_for(app) {
        args.extend([
            "--ffmpeg-location".to_string(),
            ff.to_string_lossy().into_owned(),
        ]);
    }
    args.extend([
        "-f".to_string(),
        if want_video {
            // D3: one download. The MP3, if ever wanted, is derived from this
            // file locally rather than fetched a second time.
            video_formats(crate::platform::platform().cannot_show())
        } else {
            // Audio-only request: architecture.md sanctions skipping video
            // entirely rather than pulling a stream we'd immediately discard.
            "bestaudio/best".to_string()
        },
        // Without these the MP3 has no tags at all and every media library on
        // the machine shows a blank Title/Artist. architecture.md asked for
        // them; the first cut dropped them.
        "--embed-metadata".into(),
        "--continue".into(), // D26: resume, don't restart
        // A link answered as a list of one is that one (`one_video`), and
        // stays it if the list has grown since.
        "--playlist-items".into(),
        "1".into(),
        "--newline".into(), // without this every progress line concatenates
        "--progress-template".into(),
        "download:HPPROG|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|\
         %(progress.speed)s|%(progress.eta)s|%(progress.status)s|\
         %(progress.total_bytes_estimate)s|%(progress.fragment_index)s"
            .into(),
        "--merge-output-format".into(),
        "mp4".into(),
        "-o".into(),
        outtmpl.to_string_lossy().to_string(),
    ]);
    // NOT --embed-thumbnail: the intermediate is webm/opus, and yt-dlp
    // hard-errors ("Supported filetypes for thumbnail embedding are: mp3,
    // mkv/mka, ogg/opus/flac, m4a/mp4/m4v/mov") which fails the whole job
    // after a successful download. Write the art out and attach it at the
    // ffmpeg step, where the container is MP3 and supports it. Not asked for
    // where a person's own picture of the video is (`older_picture`, D229).
    if with_cover {
        args.extend(["--write-thumbnail", "--convert-thumbnails", "jpg"].map(String::from));
    }
    args.extend(["--".to_string(), url.to_string()]);

    // Pause and Cancel stop this child (D117).
    let (mut rx, _held) = start_ytdlp(app, job_id, args)?;

    let mut tail = Tail::new();
    let mut code = 0;
    // yt-dlp emits progress many times per second. The UI can absorb that, but
    // persisting each one is a SQLite write per tick for every concurrent job.
    // Throttle to ~4Hz; the final state is always written on completion below.
    let mut last_persist = std::time::Instant::now() - std::time::Duration::from_secs(1);
    let no_single_before = want_video && single_file(root, &probed.id).is_none();
    // The file this download wrote, once it can be told which one that is
    // (D204). Looked for as the transfer ends, not only when yt-dlp exits:
    // the tags and the cover are still to come then, and a Pause or a kill
    // in that second must find the row already saying whose the file is.
    let mut wrote: Option<PathBuf> = None;
    let note_output = |wrote: &mut Option<PathBuf>| {
        if wrote.is_none() {
            *wrote = sole_output(root, &probed.id, want_video);
            if let (Some(id), Some(path)) = (job_id, wrote.as_deref()) {
                with_db(app, |conn| crate::jobs::set_output(conn, id, path).ok());
            }
        }
    };

    while let Some(ev) = rx.recv().await {
        match ev {
            CommandEvent::Stdout(b) => {
                let chunk = String::from_utf8_lossy(&b);
                for line in chunk.lines() {
                    if let Some((done, total, speed, eta, status)) = parse_progress(line) {
                        if status == "finished" {
                            note_output(&mut wrote);
                        }
                        let persist =
                            last_persist.elapsed() >= std::time::Duration::from_millis(250);
                        if persist {
                            last_persist = std::time::Instant::now();
                        }
                        emit(
                            app,
                            if persist { job_id } else { None },
                            Progress {
                                url: url.into(),
                                stage: "download",
                                bytes_done: done,
                                bytes_total: total,
                                speed_bps: speed,
                                eta_s: eta,
                                note: None,
                            },
                        );
                    }
                }
            }
            CommandEvent::Stderr(b) => tail.push(String::from_utf8_lossy(&b).trim().to_string()),
            CommandEvent::Terminated(p) => code = p.code.unwrap_or(-1),
            _ => {}
        }
    }
    if code != 0 {
        return Err(PipelineError::YtDlp {
            code,
            tail: tail.text(),
            cookies: jar_state(app, &tail.text()),
        });
    }

    // A video is whole only once its streams are merged, which is after the
    // last transfer ends, so look again now that yt-dlp is done.
    note_output(&mut wrote);

    // Deterministic path is why the probe ran first: scan for <id>.* rather
    // than parsing the filename back out of yt-dlp's chatter. The file that
    // is known to be this download's is the one handed back; where it could
    // not be told apart from another, the lookup's answer is, as before, and
    // the job then clears nothing away.
    let out = match &wrote {
        Some(path) => path.clone(),
        None => downloaded_output(root, &probed.id, want_video).ok_or_else(|| {
            PipelineError::MissingOutput(format!("{} [{}]", root.display(), probed.id))
        })?,
    };
    // A video that came as one file is this download's own when there was no
    // such file before it (D222).
    let single = || single_file(root, &probed.id);
    if wrote.is_none() && no_single_before && single().as_ref() == Some(&out) {
        wrote = Some(out.clone());
        if let Some(id) = job_id {
            with_db(app, |conn| crate::jobs::set_output(conn, id, &out).ok());
        }
    }
    Ok((out, wrote))
}

/// A video a site sent as one file, in whatever container it has there: a
/// `.webm`, mostly (D222). Nothing is merged then, so `--merge-output-format`
/// does not apply. Only what the library takes for a video, and only when it
/// is the one such file with the id, where the template puts it.
///
/// Never taken for a finished video before a download, when a `.webm` can be
/// the audio path's intermediate (`find_video_by_id`). Once yt-dlp has ended
/// well it has written this file, or said that it is there already.
fn single_file(root: &Path, id: &str) -> Option<PathBuf> {
    sole_by_id(root, id, |p| {
        crate::localimport::kind_of(p) == Some("video")
    })
}

/// Invariant (D228): nothing is downloaded through a link that leads out of
/// the root. A person can make a site's folder one, to a bigger disk, and
/// yt-dlp writes through it. But no lookup here passes a link, and the player
/// is given only what lies in a library folder (D29), so what landed there
/// was fetched whole, and then neither found nor played.
///
/// Asked off the async threads: a link can lead to a server that has gone.
async fn stays_in(root: &Path, folder: &str) -> Result<()> {
    let (root, site) = (root.to_path_buf(), root.join(folder));
    let asked = site.clone();
    let out = tauri::async_runtime::spawn_blocking(move || leads_out(&root, &asked));
    if !out.await.map_err(|e| PipelineError::Io(e.to_string()))? {
        return Ok(());
    }
    Err(PipelineError::Io(format!(
        "The folder {} is a link to a place outside the download folder, and the player can't open what lands there. Pick the folder it leads to as the download folder, and add this link again.",
        site.display()
    )))
}

/// Whether a site's folder is a link, and to a place that is not in the root
/// or can't be told.
fn leads_out(root: &Path, site: &Path) -> bool {
    let is_link = std::fs::symlink_metadata(site).is_ok_and(|m| m.file_type().is_symlink());
    is_link && !is_within(root, site)
}

/// The file a download just wrote, when it can be told which one that is
/// (D204): the only file under the root that carries the id and is the kind
/// this download writes, lying one folder below the root, where the template
/// puts it (D49).
///
/// The job found no such file before it started, so one alone is the one
/// yt-dlp has just written. Two are not: a person's own copy that landed
/// while the download ran, or another job's for the same video, carries the
/// same name, and there is no telling them apart by it. The answer is then
/// none, and the job clears nothing away, which leaves a file behind where
/// the other guess deletes one.
fn sole_output(root: &Path, id: &str, want_video: bool) -> Option<PathBuf> {
    let keep: fn(&Path) -> bool = if want_video {
        is_video_container
    } else {
        |_| true
    };
    sole_by_id(root, id, keep)
}

/// The one file of a kind under `root` that carries `[id]`, one folder below
/// it, or none when there are two.
fn sole_by_id(root: &Path, id: &str, keep: fn(&Path) -> bool) -> Option<PathBuf> {
    let mut all = all_by_id_where(root, id, keep);
    if all.len() != 1 {
        return None;
    }
    let only = all.pop()?;
    (only.parent().and_then(Path::parent) == Some(root)).then_some(only)
}

/// Every file under `root` that carries `[id]` and that `keep` counts, by
/// the lookup's own rules: a media file, never a transcode's scratch, never
/// a `.part`, six folders deep at most, and nothing by way of a link.
fn all_by_id_where(root: &Path, id: &str, keep: fn(&Path) -> bool) -> Vec<PathBuf> {
    fn walk(
        dir: &Path,
        marker: &str,
        keep: fn(&Path) -> bool,
        depth: usize,
        out: &mut Vec<PathBuf>,
    ) {
        if depth > 6 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.filter_map(|e| e.ok()) {
            let p = e.path();
            if is_link(&e) {
                continue;
            }
            if p.is_dir() {
                walk(&p, marker, keep, depth + 1, out);
            } else if keep(&p) && carries(&p, marker) {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, &format!("[{id}]"), keep, 0, &mut out);
    out
}

/// The file a download just produced, by the kind it was asked for. The
/// video path must find its MP4 even when an earlier audio import left an
/// MP3 with the same id beside it (#22): the general lookup prefers the MP3,
/// and reporting that path made the video's row collide with the audio's,
/// leaving the MP4 on disk with no row in the library. A video that is in
/// none of the containers a merge makes is the one file it came as.
fn downloaded_output(root: &Path, id: &str, want_video: bool) -> Option<PathBuf> {
    if want_video {
        find_video_by_id(root, id).or_else(|| single_file(root, id))
    } else {
        find_by_id(root, id)
    }
}

/// The `[id]` yt-dlp wrote into a downloaded file's name (`Song [abc123].mp4`),
/// or `None` for a file the app did not download.
pub fn video_id_of(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    let inner = stem.strip_suffix(']')?;
    let id = &inner[inner.rfind('[')? + 1..];
    let ok = !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    ok.then(|| id.to_string())
}

/// Locate a downloaded file by the `[id]` yt-dlp writes into its name.
///
/// Recursive, because the template nests by extractor and uploader. Skips
/// `.part` files — a partial is not a result, it is the thing `--continue`
/// will finish.
/// Any media file carrying `[id]`, the finished MP3 first. What the audio
/// path resumes from: an MP3 means done, anything else is a source to extract
/// from, which includes a video a previous import finished (D3, D80).
fn find_by_id(root: &Path, id: &str) -> Option<PathBuf> {
    find_by_id_where(root, id, |_| true)
}

/// A finished *video* carrying `[id]`: a video container, never the MP3 an
/// audio-only import left behind (#22). The identity of a finished import is
/// (source id, kind), not the id alone (D80). `.webm` is left out on purpose:
/// the audio path's intermediate is a webm, and a dead job leaves one behind
/// (D26), so a webm here would be taken for a finished video and served as
/// one, silent picture and all. The video path merges to mp4 (D3), so the
/// cost is one more ask of yt-dlp for a video that is a single `.webm`: it
/// says the file is there already, and `single_file` takes it.
fn find_video_by_id(root: &Path, id: &str) -> Option<PathBuf> {
    find_by_id_where(root, id, is_video_container)
}

/// An MP3, in whatever capitals its name ends. One that a person put in the
/// folder may end in `.MP3`, and taken for a source to convert it was
/// written over by a copy of itself (D227).
pub(crate) fn is_mp3(p: &Path) -> bool {
    p.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mp3"))
}

/// The containers the video path produces, and only those.
pub(crate) fn is_video_container(p: &Path) -> bool {
    matches!(
        p.extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("mp4" | "mkv" | "mov" | "m4v")
    )
}

/// Whether an entry of a folder is a link, and so no place to look for a
/// download: a junction is one too, and a disk mounted on a folder that has a
/// letter as well (D228). What is behind one lies elsewhere, and is found
/// there if that is under the root. A copy of a video seen through one was
/// handed on and then refused for lying outside the root, so a download that
/// was whole failed, at every Retry. No download is sent through one that
/// leads out (`stays_in`).
fn is_link(e: &std::fs::DirEntry) -> bool {
    e.file_type()
        .is_ok_and(|t| crate::localimport::is_link(t, &e.path()))
}

/// The first file under `root` that carries `[id]` and that `keep` counts, by
/// the rules `all_by_id_where` goes by.
fn find_by_id_where(root: &Path, id: &str, keep: fn(&Path) -> bool) -> Option<PathBuf> {
    let marker = format!("[{id}]");
    fn walk(dir: &Path, marker: &str, keep: fn(&Path) -> bool, depth: usize) -> Option<PathBuf> {
        if depth > 6 {
            return None; // the template is 3 deep
        }
        let entries = std::fs::read_dir(dir).ok()?;
        let mut dirs = Vec::new();
        let mut best: Option<PathBuf> = None;
        for e in entries.filter_map(|e| e.ok()) {
            let p = e.path();
            if is_link(&e) {
                continue;
            }
            if p.is_dir() {
                dirs.push(p);
                continue;
            }
            if keep(&p) && carries(&p, marker) {
                // Prefer the finished MP3 if both it and its source are here.
                if is_mp3(&p) {
                    return Some(p);
                }
                best.get_or_insert(p);
            }
        }
        if best.is_some() {
            return best;
        }
        dirs.into_iter()
            .find_map(|d| walk(&d, marker, keep, depth + 1))
    }
    let found = walk(root, &marker, keep, 0)?;
    // The walk starts at the library root, but assert containment anyway: this
    // path is about to be handed to ffmpeg and then to the asset protocol.
    is_within(root, &found).then_some(found)
}

/// The file a job's own download wrote, when `found` is that file or the
/// result made from it, and `None` when what was found is somebody else's
/// (D204).
///
/// `mine` is what the job's row records (`jobs::own_output`), or what this
/// run's download knew for its own (`sole_output`). `found` is what the
/// lookup by `[id]` turned up, and
/// that lookup takes any media file under the root carrying the id. With a
/// chosen download folder (D136) such a file can be a person's own: a video
/// or a song fetched by hand with yt-dlp is named the same way. So the job
/// is asked which file is its own, and what was found counts only when it is
/// that file, or lies beside it under the same name, as the MP3 made from it
/// does. And only one folder below the root, which is the one place the
/// template writes (D49): a file lying anywhere else was never the app's.
fn own_source(mine: Option<&Path>, found: &Path, root: &Path) -> Option<PathBuf> {
    let mine = mine?;
    let beside = mine.parent() == found.parent() && mine.file_stem() == found.file_stem();
    let placed = mine.parent().and_then(Path::parent) == Some(root);
    (beside && placed).then(|| mine.to_path_buf())
}

/// When a job was added, which tells the cover its download wrote from a
/// picture that was there before it (D229). With no row to ask, no picture
/// counts as the job's.
fn added(app: &AppHandle, job_id: Option<i64>) -> i64 {
    job_id
        .and_then(|id| with_db(app, |conn| crate::jobs::added_at(conn, id)))
        .flatten()
        .unwrap_or(i64::MAX)
}

/// Whether a file was last written since a job was `added`. Two seconds are
/// allowed for a stick, whose file system keeps no finer time than that. One
/// that cannot be asked was not.
fn written_since(p: &Path, added: i64) -> bool {
    let Ok(at) = std::fs::symlink_metadata(p).and_then(|m| m.modified()) else {
        return false;
    };
    at.duration_since(std::time::UNIX_EPOCH)
        .is_ok_and(|at| at.as_secs() as i64 + 2 >= added)
}

/// A picture of this video that was in its site's folder before the job was
/// added, and so is a person's own (D229).
///
/// The download is then not asked for a cover, and the MP3 gets this one.
/// yt-dlp writes a cover under the download's own name, and first deletes
/// what has that name; a picture it converts goes too, and the `.jpg` it
/// makes is written over whatever is there. An output name for the cover alone (`-o thumbnail:`) is no way
/// round it: yt-dlp still writes under the download's name, and only then
/// moves the cover. Run against the bundled binary (2026.12.12, 2026-12-24)
/// with a `.jpg` and a `.webp` of that name in the folder: both were gone
/// either way, and both were left as they were without the two options.
///
/// Told by when it was written and not by its being there: yt-dlp writes the
/// cover before the video, so a job that was paused finds its own. An empty
/// one is nobody's: it is what a cancel leaves in the moment a cover starts
/// to be written, and yt-dlp is to write it again.
fn older_picture(site: &Path, id: &str, added: i64) -> Option<PathBuf> {
    let marker = format!("[{id}]");
    let entries = std::fs::read_dir(site).ok()?;
    entries.filter_map(|e| e.ok()).map(|e| e.path()).find(|p| {
        let text = |s: Option<&std::ffi::OsStr>| s.and_then(|s| s.to_str()).map(str::to_string);
        text(p.extension()).is_some_and(|x| COVERS.contains(&x.to_ascii_lowercase().as_str()))
            && text(p.file_stem()).is_some_and(|stem| stem.ends_with(&marker))
            && !crate::localimport::is_macs_own(p)
            && holds_something(p)
            && !written_since(p, added)
    })
}

/// Whether there is a file of this name with anything in it.
fn holds_something(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0)
}

/// What a file beside the download must have been written since, to be taken
/// for the job's cover (`tidy_own`). A run that asked yt-dlp for the cover
/// had just seen that nothing older was there, and allows a day more: a
/// server's clock can be behind this one's, and the cover then looked older
/// than its job, and stayed beside every download. A day, and not no matter
/// when: an old picture a person moves in while the download runs is theirs.
fn covers_since(asked: bool, added: i64) -> i64 {
    if asked {
        added - 24 * 60 * 60
    } else {
        added
    }
}

/// The cover yt-dlp wrote beside the audio. A `.jpeg` keeps that ending: it is
/// a JPEG already, so `--convert-thumbnails jpg` leaves it as it is.
fn fetched_cover(src: &Path) -> Option<PathBuf> {
    let named = ["jpg", "jpeg"].map(|ext| src.with_extension(ext));
    named.into_iter().find(|p| holds_something(p))
}

/// Clear away what a job's own download left beside its finished file,
/// keeping `keep`: the source it fetched, the cover yt-dlp wrote next to it,
/// and the transcode's scratch. `source` is [`own_source`]'s answer. A job
/// with none fetched nothing, and deletes nothing (D204). A picture that was
/// there before the job is not its cover, and stays (D229): one is taken for
/// the job's when it was written `since`, which is [`covers_since`]'s answer.
///
/// That is the whole list (`INTERMEDIATES`, `COVERS`). An `.info.json`
/// under the source's name was on it until D206 and stays now: the app's
/// yt-dlp no longer reads the config that could make it write one.
///
/// It used to sweep every file beside the result that shared its name and
/// had one of thirteen extensions, whoever had put it there. A person's own
/// download of the same video, in a folder they had chosen, went with it.
///
/// Deliberately NOT inside `extract_mp3`: the resume path can arrive at a
/// finished MP3 without extracting anything, and the video path never extracts
/// at all. Cleanup that only runs on one branch leaves a 64 MB `.webm` next to
/// every interrupted job, and a stray cover next to every video.
///
/// The source goes when it is one of the audio path's intermediates, and
/// when it is a whole video the audio path was sent because the site has no
/// audio by itself (`MUXED`, D222): it was in no list and on no meter, and an
/// audio-only import took the room of a video. A finished video next to an
/// MP3 is another matter: it is the other kind's result, and the audio path
/// derives its MP3 *from* it (D3), so stripping every `.mp4` here deleted the
/// user's video the moment they asked for the audio as well (#22, D80). That
/// one is never `source`: this job did not fetch it, or fetched it as a video
/// before it was made audio only, and then its row has forgotten it
/// (`jobs::switch_idle`). A FLAC stays, as it always has.
fn tidy_own(keep: &Path, source: Option<&Path>, since: i64) {
    let Some(source) = source else {
        return;
    };
    let ext = |p: &Path| {
        p.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default()
    };
    let kind = ext(source);
    let scratch = INTERMEDIATES.contains(&kind.as_str())
        || (ext(keep) == "mp3" && MUXED.contains(&kind.as_str()));
    if scratch && source != keep {
        let _ = std::fs::remove_file(source);
    }
    let _ = std::fs::remove_file(source.with_extension(SCRATCH));
    for ext in COVERS {
        let cover = source.with_extension(ext);
        if written_since(&cover, since) {
            let _ = std::fs::remove_file(cover);
        }
    }
}

/// What the audio path's own download can be, and so may be cleared away
/// once the MP3 is made from it.
const INTERMEDIATES: [&str; 7] = ["webm", "m4a", "opus", "ogg", "oga", "aac", "wav"];

/// What else it can be: the picture and the sound in one file, from a site
/// that has no audio by itself, or a container only older sites still send.
const MUXED: [&str; 10] = [
    "mp4", "mkv", "mov", "m4v", "avi", "flv", "ts", "3gp", "mka", "wma",
];

/// `extract_mp3`'s scratch, beside the source under the same name.
const SCRATCH: &str = "part.mp3";

/// What a download leaves beside its file under the same name: the cover
/// yt-dlp writes for `--write-thumbnail --convert-thumbnails jpg`, before
/// and after the conversion.
///
/// Not an `.info.json` (D206). yt-dlp writes one only when it is asked to.
/// The app never asks, and the person's own yt-dlp config that could ask is
/// no longer read (`IGNORE_CONFIG`). So one lying beside a download is not
/// this job's: it is a person's own, or what a download made before D206
/// under such a config left, and either way it stays.
///
/// Run against the bundled binary (2026.08.19, 2026-12-22) with the audio
/// download's own arguments, on a local file by `--enable-file-urls`, and a
/// config holding `--write-info-json`: one is written without
/// `IGNORE_CONFIG`, none with it, and none where there is no config at all.
const COVERS: [&str; 4] = ["jpg", "jpeg", "png", "webp"];

/// Audio/video containers only. Excludes the `.jpg` thumbnail, `.info.json`,
/// subtitle sidecars, and `.part` files.
fn is_media_ext(p: &Path) -> bool {
    matches!(
        p.extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some(
            "mp3"
                | "m4a"
                | "webm"
                | "opus"
                | "ogg"
                | "oga"
                | "mp4"
                | "mkv"
                | "flac"
                | "wav"
                | "aac"
                | "mov"
                | "m4v"
                | "avi"
                | "flv"
                | "ts"
                | "3gp"
                | "mka"
                | "wma"
        )
    )
}

/// Whether a file is a download with this `[id]`. The thumbnail yt-dlp writes
/// shares the stem exactly, so it goes by the extension too, or the
/// "downloaded file" turns out to be a JPEG.
fn carries(p: &Path, marker: &str) -> bool {
    let stem = p.file_stem().and_then(|s| s.to_str());
    is_media_ext(p)
        && !is_scratch(p)
        && stem.is_some_and(|stem| stem.ends_with(marker))
        && !crate::localimport::is_macs_own(p)
}

/// `foo.part.mp3` is a transcode in flight, not a finished track.
fn is_scratch(p: &Path) -> bool {
    p.file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|stem| stem.ends_with(".part"))
}

/// A finished file's path as its folder lists it, which is how a scan and the
/// watch have it: its row is found by that, letter by letter (D272).
fn listed(root: &Path, file: &Path) -> String {
    let listed = match file.strip_prefix(root) {
        Ok(rel) => root.join(crate::platform::platform().as_listed(root, rel)),
        Err(_) => file.to_path_buf(),
    };
    listed.to_string_lossy().into_owned()
}

/// Is `path` inside `root`? Guards the one place an untrusted-ish path reaches
/// a sidecar argument and, later, the webview's asset scope.
fn is_within(root: &Path, path: &Path) -> bool {
    match (root.canonicalize(), path.canonicalize()) {
        (Ok(r), Ok(p)) => p.starts_with(r),
        _ => false,
    }
}

/// Phase 3 — derive the MP3 locally (D3).
async fn extract_mp3(
    app: &AppHandle,
    url: &str,
    src: &Path,
    probed: &Probed,
    job_id: Option<i64>,
    older: Option<&Path>,
) -> Result<PathBuf> {
    // Nothing to convert: `dress_mp3` has seen to a song of this job's own.
    if is_mp3(src) {
        return Ok(src.to_path_buf());
    }
    let dest = src.with_extension("mp3");
    // The download has ended, or was found whole, and no child is running:
    // a Pause or a Cancel since then had nothing to kill (D206).
    goes_on(app, job_id)?;

    // Write to a scratch name and rename only on success. A killed ffmpeg
    // otherwise leaves a truncated file with the finished name, and the resume
    // path — which prefers an existing .mp3 — would accept it as done. That is
    // the "resume silently degrades" failure this milestone exists to prevent,
    // and it is invisible: the file plays, it just stops early.
    // `.part.mp3` keeps the media extension so a stray is still recognisable,
    // while `is_scratch` keeps find_by_id from ever returning one.
    let scratch = src.with_extension(SCRATCH);

    emit(
        app,
        job_id,
        Progress {
            url: url.into(),
            stage: "extract",
            bytes_done: 0,
            bytes_total: None,
            speed_bps: None,
            eta_s: None,
            note: Some("converting to MP3".into()),
        },
    );

    // yt-dlp wrote the cover next to the audio (--write-thumbnail). MP3 is the
    // first container in this pipeline that can actually hold it. Where it was
    // not asked for one, the person's own picture is the cover (D229).
    let beside = fetched_cover(src);
    let cover = beside.as_deref().or(older);
    let args = |cover| conversion_args(src, cover, &scratch, probed);
    match convert(app, job_id, args(cover), &scratch, &dest).await {
        // A picture ffmpeg will not read, one a cancel cut short or a file
        // that is no picture, is no reason to go without the song. Every
        // Retry met the same picture. A Pause ends ffmpeg with a code too.
        Err(PipelineError::Ffmpeg { .. }) if cover.is_some() => {
            goes_on(app, job_id)?;
            convert(app, job_id, args(None), &scratch, &dest).await?;
        }
        ended => ended?,
    }
    Ok(dest)
}

/// What ffmpeg is asked for: the sound of `src` as an MP3 at `scratch`, with
/// its tags, and `cover` as its picture when there is one.
fn conversion_args(
    src: &Path,
    cover: Option<&Path>,
    scratch: &Path,
    probed: &Probed,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-y".into(),
        "-i".into(),
        src.to_string_lossy().into_owned(),
    ];
    if let Some(cover) = cover {
        args.extend(with_picture(cover));
    } else {
        args.extend(["-map".into(), "0:a".into()]);
    }
    args.extend([
        "-map_metadata".into(),
        "0".into(),
        "-c:a".into(),
        "libmp3lame".into(),
        "-q:a".into(),
        "2".into(),
        // Set these explicitly rather than relying on the carried tags: the
        // probe already knows the real title and uploader, and an empty
        // Title column in Explorer is exactly what this change is fixing.
        "-metadata".into(),
        format!("title={}", probed.title),
        "-metadata".into(),
        format!("artist={}", probed.uploader.clone().unwrap_or_default()),
        // yt-dlp tagged the source with the album of any song it found in the
        // video, and `-map_metadata 0` carries it. Only a video that is the
        // song keeps one (D134); an empty value removes it from the others.
        "-metadata".into(),
        format!("album={}", probed.album.clone().unwrap_or_default()),
        scratch.to_string_lossy().into_owned(),
    ]);
    args
}

/// The sound of the first file, and `cover` as its picture: a JPEG as it is,
/// and a person's `.png` or `.webp` made into one, since not every player
/// shows those. id3v2.3 because some players still ignore 2.4. No
/// `-frames:v 1`, for an animated picture or any: the bundled ffmpeg ends the
/// sound with that one frame, 0.04 s into the song.
fn with_picture(cover: &Path) -> Vec<String> {
    let jpeg = cover
        .extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("jpg") || x.eq_ignore_ascii_case("jpeg"));
    vec![
        "-i".into(),
        cover.to_string_lossy().into_owned(),
        "-map".into(),
        "0:a".into(),
        "-map".into(),
        "1:v".into(),
        "-c:v".into(),
        if jpeg { "copy" } else { "mjpeg" }.into(),
        "-id3v2_version".into(),
        "3".into(),
        "-metadata:s:v".into(),
        "title=Album cover".into(),
        "-metadata:s:v".into(),
        "comment=Cover (front)".into(),
    ]
}

/// Give a song its site sent as an MP3 the cover and the tags that one made
/// into an MP3 here gets (D235). `song` is this job's own download, never a
/// file it only found (D204).
///
/// Its sound is copied and not encoded again. It is whole and playable before
/// this, so nothing here fails the job but a Pause or a Cancel: whatever else
/// goes wrong, the song stays as it came. Run twice it does no harm, which a
/// job that was cut short as it ran will do.
async fn dress_mp3(
    app: &AppHandle,
    url: &str,
    song: &Path,
    probed: &Probed,
    job_id: Option<i64>,
    older: Option<&Path>,
) -> Result<()> {
    goes_on(app, job_id)?;
    emit(
        app,
        job_id,
        Progress {
            url: url.into(),
            stage: "extract",
            bytes_done: 0,
            bytes_total: None,
            speed_bps: None,
            eta_s: None,
            note: Some("adding its cover and tags".into()),
        },
    );
    let scratch = song.with_extension(SCRATCH);
    let beside = fetched_cover(song);
    let mut cover = beside.as_deref().or(older);
    let mut tries = 3;
    loop {
        let args = dressing_args(song, cover, &scratch, probed);
        let e = match convert(app, job_id, args, &scratch, song).await {
            Err(PipelineError::Stopped) => return Err(PipelineError::Stopped),
            Err(e) => e,
            Ok(()) => return Ok(()),
        };
        // Still there when it could not take the song's name.
        let _ = std::fs::remove_file(&scratch);
        // A Pause ends ffmpeg with a code too.
        goes_on(app, job_id)?;
        eprintln!("pipeline: a song sent as an MP3 did not take its cover or tags: {e}");
        if matches!(e, PipelineError::Ffmpeg { .. }) {
            // Without the picture, which may be what ffmpeg will not read, as
            // for a conversion. With none, it is the song.
            if cover.take().is_none() {
                return Ok(());
            }
        } else {
            // Something has the new file open, a virus scanner most often: the
            // same again in a moment, since the cover goes when this is over.
            tries -= 1;
            if tries == 0 {
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        }
    }
}

/// What ffmpeg is asked for to dress an MP3 (`dress_mp3`): its own sound at
/// `scratch`, with `cover` as its picture, or the picture it has when there
/// is none. A tag the probe has nothing for is left as the file has it: a
/// link straight to a file names no artist, and the file often does.
///
/// `-xerror`, or ffmpeg takes a read that failed for the end of the song and
/// ends with 0, and what it had by then would take the whole song's place.
fn dressing_args(
    song: &Path,
    cover: Option<&Path>,
    scratch: &Path,
    probed: &Probed,
) -> Vec<String> {
    let song = song.to_string_lossy();
    let lead = ["-hide_banner", "-loglevel", "error", "-xerror", "-y"];
    let mut args: Vec<String> = lead.map(String::from).to_vec();
    args.extend(["-i", &*song].map(String::from));
    match cover {
        Some(cover) => args.extend(with_picture(cover)),
        None => args.extend(
            [
                "-map",
                "0:a",
                "-map",
                "0:v?",
                "-c:v",
                "copy",
                "-id3v2_version",
                "3",
            ]
            .map(String::from),
        ),
    }
    args.extend(["-map_metadata", "0", "-c:a", "copy"].map(String::from));
    let tags = [
        ("title", Some(&probed.title)),
        ("artist", probed.uploader.as_ref()),
        ("album", probed.album.as_ref()),
    ];
    for (name, value) in tags {
        if let Some(value) = value {
            args.extend(["-metadata".to_string(), format!("{name}={value}")]);
        }
    }
    args.push(scratch.to_string_lossy().into_owned());
    args
}

/// Run one conversion to its end. The MP3 is at `dest` when it went well, and
/// nothing of it is left when it did not.
async fn convert(
    app: &AppHandle,
    job_id: Option<i64>,
    args: Vec<String>,
    scratch: &Path,
    dest: &Path,
) -> Result<()> {
    // The same ffmpeg yt-dlp was handed (D133).
    let program = match own_ffmpeg(app) {
        Some(own) => app.shell().command(own),
        None => app
            .shell()
            .sidecar("ffmpeg")
            .map_err(|e| PipelineError::Sidecar(format!("ffmpeg sidecar missing: {e}")))?,
    };
    let starting = crate::jobs::starting(app).ok_or(PipelineError::Stopped)?;
    let (mut rx, child) = program
        .args(args)
        .spawn()
        .map_err(|e| PipelineError::Sidecar(format!("couldn't start ffmpeg: {e}")))?;
    // Pause and Cancel stop this child (D117). A stop that came as ffmpeg
    // was starting ends it too (D206), here or in the stop's own hands, and
    // the run does not leave on the spot: it waits below until ffmpeg has
    // gone, as it does for one stopped later, so that the scratch is no
    // longer open in ffmpeg when it is removed.
    let child = crate::jobs::Child::new(child, None);
    let (stopped, _held) = match track_child(app, job_id, child, starting) {
        Ok(held) => (None, held),
        Err(stop) => (Some(stop), None),
    };

    let mut tail = Tail::new();
    let mut code = 0;
    while let Some(ev) = rx.recv().await {
        match ev {
            CommandEvent::Stderr(b) | CommandEvent::Stdout(b) => {
                tail.push(String::from_utf8_lossy(&b).trim().to_string())
            }
            CommandEvent::Terminated(p) => code = p.code.unwrap_or(-1),
            _ => {}
        }
    }
    settle_conversion(scratch, dest, stopped, code, tail.text())
}

/// What becomes of a conversion's scratch once ffmpeg has gone: the finished
/// name when it ended well, and nothing at all otherwise.
///
/// `stopped` is a run that was paused or cancelled as ffmpeg started and
/// ended the child itself (`track_child`, D206). Its scratch goes the way a
/// failed conversion's does, and however ffmpeg ended: a stop that a short
/// conversion outran is still a stop, and makes no MP3. Left behind, a
/// cancelled job's `Song [id].part.mp3` has no row to keep the folder watch
/// off it (D137), and the library takes a file for a track by its last
/// extension.
fn settle_conversion(
    scratch: &Path,
    dest: &Path,
    stopped: Option<PipelineError>,
    code: i32,
    tail: String,
) -> Result<()> {
    if let Some(stop) = stopped {
        let _ = std::fs::remove_file(scratch);
        return Err(stop);
    }
    if code != 0 {
        let _ = std::fs::remove_file(scratch);
        return Err(PipelineError::Ffmpeg { code, tail });
    }
    // Atomic on the same volume: after this the name either doesn't exist or
    // refers to a complete file. Never both.
    std::fs::rename(scratch, dest)
        .map_err(|e| PipelineError::Io(format!("couldn't finalise {}: {e}", dest.display())))
}

/// The whole job: probe, fetch, extract, hand back something playable.
///
/// **Resume, not restart (D26).** After a kill, the recovery that's correct
/// depends on where it died — and rather than trust the recorded stage, this
/// derives it from what's actually on disk, which cannot drift out of sync
/// with reality the way a status column can:
///
/// | on disk | recovery |
/// |---|---|
/// | the finished `.mp3` | nothing to fetch; one its site sent gets its cover and tags (D235) |
/// | the source audio, whole | skip the download, re-extract |
/// | a `.part` | `--continue` picks up mid-file |
/// | nothing | fetch from the start |
///
/// The recorded `stage` still drives the UI; it just isn't the source of truth.
pub async fn import_job(
    app: &AppHandle,
    url: &str,
    job_id: i64,
    want_video: bool,
    root: &Path,
) -> Result<Track> {
    let job_id = Some(job_id);
    let url = &validate_url(url)?;
    let probed = probe(app, url, job_id).await?;

    // Give the queue row a human name as soon as we have one, so a resumed job
    // isn't an anonymous URL in the UI. If another run is fetching the same
    // video into the same folder, the row is back in the queue and this run
    // is over (D222).
    if let Some(id) = job_id {
        let goes_on = with_db(app, |conn| {
            crate::jobs::set_identity(conn, id, &probed.title, &probed.id)
        });
        if matches!(goes_on, Some(Ok(false))) {
            return Err(PipelineError::Stopped);
        }
    }

    // The folder the job was queued for (#154), not whatever is chosen now: a
    // half-finished download resumes where its `.part` file is.
    let root = root.to_path_buf();

    // The file an earlier run of this job fetched for itself, when one did
    // and was then cut short (D204). What a job finds on disk is its to clear
    // away only when it is that file: the source a kill left whole is, a file
    // a person put in the folder is not.
    let mine = job_id
        .and_then(|id| with_db(app, |conn| crate::jobs::own_output(conn, id)))
        .flatten();

    // A picture of it that was there before the job is a person's own (D229):
    // no cover is fetched over it, and it is not cleared away.
    let added = added(app, job_id);
    let older = older_picture(&root.join(&probed.folder), &probed.id, added);
    let with_cover = older.is_none();

    // Resume derives its recovery from what is on disk, not from the recorded
    // stage: a status column is written by a process that then died, possibly
    // between the write and its effect. The filesystem cannot disagree with
    // itself that way.
    if want_video {
        // A video is finished when it's downloaded — there is no transcode
        // step, so `already_mp3` reasoning doesn't apply. Only a video
        // container counts as finished: after an audio-only import the id's
        // file is an MP3, and taking it as the video "done" is #22. The MP3's
        // source was tidied away, so this really does download again (D80).
        let (file, source, made_here, asked) = match find_video_by_id(&root, &probed.id) {
            // Finished by an earlier run of this job, or there before it.
            Some(found) => {
                let source = own_source(mine.as_deref(), &found, &root);
                let made_here = source.is_some();
                (found, source, made_here, false)
            }
            None => {
                let (fetched, wrote) =
                    download_media(app, url, &probed, job_id, true, with_cover, &root).await?;
                let source = own_source(wrote.as_deref(), &fetched, &root);
                (fetched, source, true, with_cover)
            }
        };
        // Same cleanup the audio path gets. This branch returns early, so
        // without an explicit call the cover art yt-dlp wrote is left behind —
        // the identical shape of bug as the extract-path-only cleanup.
        tidy_own(&file, source.as_deref(), covers_since(asked, added));

        let filesize = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
        emit(
            app,
            job_id,
            Progress {
                url: url.into(),
                stage: "done",
                bytes_done: filesize,
                bytes_total: Some(filesize),
                speed_bps: None,
                eta_s: None,
                note: Some(probed.title.clone()),
            },
        );
        return Ok(Track {
            id: probed.id,
            title: probed.title,
            uploader: probed.uploader,
            duration_s: probed.duration_s,
            path: listed(&root, &file),
            filesize,
            kind: "video".into(),
            root: root.to_string_lossy().into_owned(),
            made_here,
        });
    }

    let existing = find_by_id(&root, &probed.id);
    let already_mp3 = existing.as_deref().is_some_and(is_mp3);

    let (mp3, source, made_here, asked) = match existing {
        // The finished MP3 survived; the kill happened after conversion. Or
        // it was there before this job, which then has nothing to clear.
        Some(found) if already_mp3 => {
            let source = own_source(mine.as_deref(), &found, &root);
            let made_here = source.is_some();
            // The site sent this one, and the job may have been cut short
            // before its cover and tags were in it (D235).
            if source.as_deref() == Some(found.as_path()) {
                dress_mp3(app, url, &found, &probed, job_id, older.as_deref()).await?;
            }
            (found, source, made_here, false)
        }
        // A complete source stream survived — the download is done, only the
        // extract needs redoing. Or it is a file this job never fetched: a
        // video an earlier import finished (D80), or a person's own in a
        // chosen folder, and then it is read and it stays.
        Some(found) => {
            let source = own_source(mine.as_deref(), &found, &root);
            let mp3 = extract_mp3(app, url, &found, &probed, job_id, older.as_deref()).await?;
            (mp3, source, true, false)
        }
        // Either a `.part` (which `--continue` picks up mid-file) or nothing.
        None => {
            let (fetched, wrote) =
                download_media(app, url, &probed, job_id, false, with_cover, &root).await?;
            let source = own_source(wrote.as_deref(), &fetched, &root);
            if is_mp3(&fetched) && source.is_some() {
                dress_mp3(app, url, &fetched, &probed, job_id, older.as_deref()).await?;
            }
            let mp3 = extract_mp3(app, url, &fetched, &probed, job_id, older.as_deref()).await?;
            (mp3, source, true, with_cover)
        }
    };

    // A file the library has as a track is no scratch, though this job
    // fetched it (D222): a video job for the same link can have found it
    // finished while this one was paused, and landed it.
    let source = source.filter(|s| {
        with_db(app, |conn| crate::library::holds_file(conn, s, &probed.id)) == Some(false)
    });
    // Runs on every path to a finished MP3, including the resume path that
    // found one already converted and skipped extraction entirely.
    tidy_own(&mp3, source.as_deref(), covers_since(asked, added));

    let filesize = std::fs::metadata(&mp3).map(|m| m.len()).unwrap_or(0);

    emit(
        app,
        job_id,
        Progress {
            url: url.into(),
            stage: "done",
            bytes_done: filesize,
            bytes_total: Some(filesize),
            speed_bps: None,
            eta_s: None,
            note: Some(probed.title.clone()),
        },
    );

    Ok(Track {
        id: probed.id,
        title: probed.title,
        uploader: probed.uploader,
        duration_s: probed.duration_s,
        path: listed(&root, &mp3),
        filesize,
        kind: "audio".into(),
        root: root.to_string_lossy().into_owned(),
        made_here,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_ordinary_urls() {
        for u in [
            "https://www.youtube.com/watch?v=jNQXAC9IVRw",
            "http://example.com/a.mp3",
            "  https://bandcamp.com/track/x  ",
        ] {
            assert!(validate_url(u).is_ok(), "should accept {u:?}");
        }
    }

    /// The actual attack: a flag-shaped string pasted in place of a URL.
    /// yt-dlp's --exec runs an arbitrary command per download.
    #[test]
    fn rejects_argv_flag_smuggling() {
        for evil in [
            "--exec=calc.exe",
            r"--config-location=C:\evil.conf",
            "--batch-file=urls.txt",
            "-o/tmp/pwn",
            "--version",
        ] {
            assert!(validate_url(evil).is_err(), "should reject {evil:?}");
        }
    }

    #[test]
    fn rejects_non_http_schemes() {
        for u in [
            "file:///etc/passwd",
            "ftp://x/y",
            "javascript:alert(1)",
            "data:text/html,x",
        ] {
            assert!(validate_url(u).is_err(), "should reject {u:?}");
        }
    }

    #[test]
    fn rejects_empty() {
        assert!(validate_url("").is_err());
        assert!(validate_url("   ").is_err());
    }

    /// The path handed to ffmpeg and later to the webview's asset scope must
    /// be inside the library root. This is where the old `safe_stem` guard
    /// moved to: nothing builds a path out of an extractor-supplied id any
    /// more, so the check belongs on the resolved path instead.
    #[test]
    fn containment_check_rejects_escapes() {
        let tmp = std::env::temp_dir().join("hp-contain-test");
        let inner = tmp.join("lib");
        std::fs::create_dir_all(&inner).unwrap();
        let good = inner.join("a.mp3");
        std::fs::write(&good, b"x").unwrap();
        let outside = tmp.join("b.mp3");
        std::fs::write(&outside, b"x").unwrap();

        assert!(is_within(&inner, &good));
        assert!(!is_within(&inner, &outside));
        assert!(!is_within(&inner, &inner.join("../b.mp3")));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A transcode killed mid-write leaves `foo.part.mp3`. If the resume path
    /// ever accepted that as finished, the track would play and stop early —
    /// a silent truncation, which is the worst shape this bug can take.
    #[test]
    fn a_partial_transcode_is_never_mistaken_for_a_result() {
        let tmp = std::env::temp_dir().join("hp-scratch-test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("Song [abc123].part.mp3"), b"truncated").unwrap();

        assert!(is_scratch(Path::new("Song [abc123].part.mp3")));
        assert!(!is_scratch(Path::new("Song [abc123].mp3")));
        assert!(
            find_by_id(&tmp, "abc123").is_none(),
            "a .part.mp3 must not be returned as the finished track"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// D206: a conversion stopped as ffmpeg starts takes its scratch with
    /// it, as one that failed does, and makes no MP3 even when ffmpeg got
    /// to the end before the kill reached it. The scratch matters after a
    /// Cancel: the library claims a file by its last extension, and a
    /// cancelled job has no row to keep the folder watch off it (D137).
    #[test]
    fn a_stopped_conversion_leaves_no_scratch_and_makes_no_mp3() {
        let tmp = std::env::temp_dir().join("hp-settle-conversion-test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let scratch = tmp.join("Song [abc123].part.mp3");
        let dest = tmp.join("Song [abc123].mp3");
        let begin = || std::fs::write(&scratch, b"a few frames").unwrap();

        begin();
        assert!(
            crate::localimport::claims(&scratch),
            "which is what the library would make of one left behind"
        );

        // Stopped, and ffmpeg killed.
        let ended = settle_conversion(
            &scratch,
            &dest,
            Some(PipelineError::Stopped),
            1,
            String::new(),
        );
        assert!(matches!(ended, Err(PipelineError::Stopped)));
        assert!(!scratch.exists(), "the scratch of a stopped conversion");
        assert!(!dest.exists());

        // Stopped, and ffmpeg ended well before the kill reached it.
        begin();
        let ended = settle_conversion(
            &scratch,
            &dest,
            Some(PipelineError::Stopped),
            0,
            String::new(),
        );
        assert!(matches!(ended, Err(PipelineError::Stopped)));
        assert!(!scratch.exists());
        assert!(!dest.exists(), "a stop makes no MP3");

        // Failed, or killed by a stop that came later: as it always was.
        begin();
        let ended = settle_conversion(&scratch, &dest, None, 1, "no such codec".into());
        assert!(matches!(
            ended,
            Err(PipelineError::Ffmpeg { code: 1, ref tail }) if tail == "no such codec"
        ));
        assert!(!scratch.exists());
        assert!(!dest.exists());

        // Ended well: the scratch becomes the MP3.
        begin();
        settle_conversion(&scratch, &dest, None, 0, String::new()).unwrap();
        assert!(!scratch.exists());
        assert_eq!(std::fs::read(&dest).unwrap(), b"a few frames");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Cleanup has to run on every path to a finished file, not just the one
    /// that did the extracting: the resume path can arrive at a converted file
    /// without extracting, and the video path never extracts at all.
    #[test]
    fn tidy_removes_intermediates_but_never_the_mp3() {
        let tmp = std::env::temp_dir().join("hp-tidy-test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let mp3 = tmp.join("Song [abc123].mp3");
        for f in [
            "Song [abc123].mp3",
            "Song [abc123].webm",
            "Song [abc123].jpg",
            "Song [abc123].part.mp3",
            "Keep me [zzz].mp3",
        ] {
            std::fs::write(tmp.join(f), b"x").unwrap();
        }

        // The job's own download was the webm, and it knows it.
        tidy_own(&mp3, Some(&tmp.join("Song [abc123].webm")), 0);

        assert!(mp3.exists(), "the finished mp3 must survive");
        assert!(
            tmp.join("Keep me [zzz].mp3").exists(),
            "other tracks untouched"
        );
        for gone in [
            "Song [abc123].webm",
            "Song [abc123].jpg",
            "Song [abc123].part.mp3",
        ] {
            assert!(
                !tmp.join(gone).exists(),
                "{gone} should have been cleaned up"
            );
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A chosen download folder (D136) as D204 finds it: a person's own copy
    /// of a video at its top, fetched by hand with yt-dlp, which names a
    /// file the way the app does, and the folder the app's own downloads go
    /// in, one below (D49). Returns the root, that folder, and the names of
    /// the person's files.
    fn a_chosen_folder(name: &str) -> (PathBuf, PathBuf, [&'static str; 3]) {
        let root = std::env::temp_dir().join(format!("hp-d204-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        let ours = root.join("youtube");
        std::fs::create_dir_all(&ours).unwrap();
        let theirs = [
            "Some Talk [abc123DEFgh].webm",
            "Some Talk [abc123DEFgh].jpg",
            "Some Talk [abc123DEFgh].info.json",
        ];
        for f in theirs {
            std::fs::write(root.join(f), b"a person's own").unwrap();
        }
        (root, ours, theirs)
    }

    /// What the audio path does with what the lookup found: makes the MP3
    /// beside it (`extract_mp3`), then clears up as `import_job` does, with
    /// `mine` being the file the job's row says its own download wrote.
    fn make_audio_from(found: &Path, mine: Option<&Path>, root: &Path) -> PathBuf {
        let mp3 = found.with_extension("mp3");
        std::fs::write(&mp3, b"made from it").unwrap();
        tidy_own(&mp3, own_source(mine, found, root).as_deref(), 0);
        mp3
    }

    /// D204: the audio path took a person's own copy of the video as its
    /// source, made the MP3 beside it, and deleted the copy and its cover as
    /// its own scratch. A job that has fetched nothing deletes nothing.
    #[test]
    fn a_job_that_fetched_nothing_deletes_nothing() {
        let (root, _, theirs) = a_chosen_folder("nothing");
        let found = find_by_id(&root, "abc123DEFgh").unwrap();
        assert_eq!(found, root.join("Some Talk [abc123DEFgh].webm"));

        let mp3 = make_audio_from(&found, None, &root);

        assert!(mp3.exists());
        for f in theirs {
            assert!(root.join(f).exists(), "{f} was never this job's to delete");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The same folder, and a job that has got as far as fetching a whole
    /// source of its own before it was cut short. The lookup takes a file at
    /// the top of the root before it looks any deeper, so what it finds is
    /// still the person's copy. Having a download of its own does not make
    /// that one the job's: it is not the file the job wrote.
    #[test]
    fn a_persons_copy_is_not_the_jobs_however_far_the_job_had_got() {
        let (root, ours, theirs) = a_chosen_folder("far");
        let wrote = ours.join("Some Talk [abc123DEFgh].webm");
        std::fs::write(&wrote, b"the job's own download").unwrap();

        let found = find_by_id(&root, "abc123DEFgh").unwrap();
        assert_eq!(found, root.join("Some Talk [abc123DEFgh].webm"));
        make_audio_from(&found, Some(&wrote), &root);

        for f in theirs {
            assert!(root.join(f).exists(), "{f} was never this job's to delete");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The resume D26 is for: the job fetched its source, was killed, and
    /// comes back. It finds its own file, by the name its row kept, and
    /// clears it away as it always did, with the cover yt-dlp left beside
    /// it, at whichever point it was killed. Another media file of the same
    /// name in that folder stays: the job wrote one, and deletes one. So
    /// does an `.info.json` of that name: the app's yt-dlp is never asked
    /// for one and reads no config that could ask (D206), so it is not this
    /// download's to clear.
    #[test]
    fn a_job_clears_away_the_file_its_own_download_wrote_and_no_other() {
        let (root, ours, _) = a_chosen_folder("resume");
        let wrote = ours.join("Song [zzz999].webm");
        let cover = ours.join("Song [zzz999].jpg");
        let info = ours.join("Song [zzz999].info.json");
        let other = ours.join("Song [zzz999].opus");

        // Killed between the download and the conversion: the source is found.
        for f in [&wrote, &cover, &info, &other] {
            std::fs::write(f, b"x").unwrap();
        }
        let mp3 = make_audio_from(&wrote, Some(&wrote), &root);
        assert!(mp3.exists());
        assert!(!wrote.exists(), "its source goes");
        assert!(!cover.exists(), "and its cover with it");
        assert!(other.exists(), "the .opus was not the file it wrote");
        assert!(info.exists(), "nor was the .info.json its download's");

        // Killed after the conversion, before clearing up: the MP3 is found,
        // and the source is still known by the name beside it.
        std::fs::write(&wrote, b"x").unwrap();
        std::fs::write(&cover, b"x").unwrap();
        tidy_own(&mp3, own_source(Some(&wrote), &mp3, &root).as_deref(), 0);
        assert!(mp3.exists());
        assert!(!wrote.exists() && !cover.exists());
        assert!(other.exists());
        assert!(info.exists(), "at whichever point it was killed");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// D229: a picture of the video that was beside the download before the
    /// job was added is a person's own. No cover is asked for then, since
    /// yt-dlp would write it over that one, and clearing up leaves it; a
    /// cover the job's own download wrote goes, as it always did.
    #[test]
    fn a_picture_from_before_the_job_is_neither_written_over_nor_cleared_away() {
        let (root, ours, _) = a_chosen_folder("picture");
        let added = crate::db::now();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        let put = |name: &str, at: Option<std::time::SystemTime>| {
            let p = ours.join(name);
            std::fs::write(&p, b"x").unwrap();
            if let Some(at) = at {
                let file = std::fs::File::options().write(true).open(&p).unwrap();
                file.set_modified(at).unwrap();
            }
            p
        };
        let theirs = |id: &str| older_picture(&ours, id, added).is_some();

        // Nothing there, and no folder yet: the cover is asked for.
        assert!(!theirs("zzz999"));
        assert!(older_picture(&root.join("vimeo"), "zzz999", added).is_none());
        // The job's own cover, from before a pause: asked for again.
        let wrote = put("Song [zzz999].webm", None);
        let cover = put("Song [zzz999].jpg", None);
        assert!(!theirs("zzz999"));
        // A person's own of the same video, in each kind yt-dlp writes over,
        // and whatever its title: not asked for. One of another video is
        // nothing to do with it, nor is a file that is no picture.
        put("Other [yyy888].webp", Some(old));
        put("Song [zzz999].txt", Some(old));
        assert!(!theirs("zzz999"));
        for kind in ["webp", "png", "jpeg", "JPG"] {
            let own = put(&format!("Mine [zzz999].{kind}"), Some(old));
            assert!(theirs("zzz999"), "a .{kind} would be written over");
            std::fs::remove_file(own).unwrap();
        }
        // An empty one is what a cancel left, and yt-dlp is to replace it.
        let empty = put("Song [zzz999].png", None);
        let file = std::fs::File::create(&empty).unwrap();
        file.set_modified(old).unwrap();
        drop(file);
        assert!(!theirs("zzz999"));
        std::fs::remove_file(empty).unwrap();

        // Clearing up: the job's cover goes, the person's picture stays,
        // for a song and for a video, and with no row to ask both stay.
        let mp3 = put("Song [zzz999].mp3", None);
        let own = put("Song [zzz999].webp", Some(old));
        tidy_own(&mp3, Some(&wrote), i64::MAX);
        assert!(cover.exists() && own.exists());
        tidy_own(&mp3, Some(&wrote), added);
        assert!(!cover.exists(), "the job wrote this one");
        assert!(own.exists(), "a person's own picture was deleted");
        let mp4 = put("Clip [vvv111].mp4", None);
        let own = put("Clip [vvv111].jpg", Some(old));
        tidy_own(&mp4, Some(&mp4), added);
        assert!(own.exists(), "a person's own picture was deleted");
        // A run that asked for the cover knows it for its own by a clock that
        // is an hour behind, and not a picture from another week.
        tidy_own(&mp4, Some(&mp4), covers_since(false, added));
        assert!(own.exists());
        tidy_own(&mp4, Some(&mp4), covers_since(true, added));
        assert!(!own.exists(), "the cover stayed beside the download");
        let week = std::time::Duration::from_secs(7 * 24 * 60 * 60);
        let own = put("Clip [vvv111].jpg", Some(old - week));
        tidy_own(&mp4, Some(&mp4), covers_since(true, added));
        assert!(own.exists(), "a picture moved in meanwhile was deleted");

        // The cover is found under either name yt-dlp leaves a JPEG with,
        // and an empty one is none.
        assert_eq!(fetched_cover(&wrote), None);
        let jpeg = put("Song [zzz999].jpeg", None);
        assert_eq!(fetched_cover(&wrote), Some(jpeg.clone()));
        let jpg = put("Song [zzz999].jpg", None);
        assert_eq!(fetched_cover(&wrote), Some(jpg.clone()));
        std::fs::write(&jpg, b"").unwrap();
        assert_eq!(fetched_cover(&wrote), Some(jpeg));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The cover goes into the MP3 as a JPEG: one is copied as it is, and a
    /// person's picture of another kind is made into one (D229).
    #[test]
    fn the_cover_of_an_mp3_is_a_jpeg_whatever_the_picture_was() {
        let probed = serde_json::json!({ "id": "zzz999", "title": "Song", "extractor": "youtube" });
        let probed: Probed = serde_json::from_value(probed).unwrap();
        let asked = |cover: Option<&str>| {
            let args = conversion_args(
                Path::new("Song [zzz999].webm"),
                cover.map(Path::new),
                Path::new("Song [zzz999].part.mp3"),
                &probed,
            );
            assert_eq!(args.last().unwrap(), "Song [zzz999].part.mp3");
            assert!(!args.iter().any(|a| a.starts_with("-frames")));
            let codec = args.iter().position(|a| a == "-c:v")?;
            Some(args[codec + 1].clone())
        };
        assert_eq!(asked(Some("Song [zzz999].jpg")).as_deref(), Some("copy"));
        assert_eq!(asked(Some("Mine [zzz999].JPEG")).as_deref(), Some("copy"));
        assert_eq!(asked(Some("Mine [zzz999].webp")).as_deref(), Some("mjpeg"));
        assert_eq!(asked(Some("Mine [zzz999].png")).as_deref(), Some("mjpeg"));
        assert_eq!(asked(None), None);
    }

    /// D235: a song sent as an MP3 gets its cover with its sound copied, not
    /// encoded a second time. With no cover to give it, the picture in the
    /// file stays. And a tag the site had nothing for is not written, since
    /// an empty one takes the file's own away.
    #[test]
    fn a_song_sent_as_an_mp3_keeps_its_sound_and_the_tags_nobody_knows_better() {
        let asked = |cover: Option<&str>, probed: serde_json::Value| {
            let probed: Probed = serde_json::from_value(probed).unwrap();
            dressing_args(
                Path::new("Song [zzz999].mp3"),
                cover.map(Path::new),
                Path::new("Song [zzz999].part.mp3"),
                &probed,
            )
            .join(" ")
        };
        let known = serde_json::json!({ "id": "zzz999", "title": "Song", "uploader": "Band",
                                        "album": "First", "extractor": "Bandcamp" });
        let link = serde_json::json!({ "id": "zzz999", "title": "Song", "extractor": "generic" });

        let covered = asked(Some("Song [zzz999].jpg"), known);
        for said in [
            "-i Song [zzz999].mp3 -i Song [zzz999].jpg -map 0:a -map 1:v -c:v copy",
            "-c:a copy",
            "-metadata title=Song -metadata artist=Band -metadata album=First",
        ] {
            assert!(covered.contains(said), "{covered}");
        }
        // A read that fails is an error, and not the end of the song.
        assert!(covered.contains(" -xerror "));
        assert!(covered.ends_with(" Song [zzz999].part.mp3"));
        assert!(!covered.contains("libmp3lame"));

        let bare = asked(None, link);
        assert!(bare.contains("-map 0:a -map 0:v? -c:v copy"), "{bare}");
        assert!(bare.contains("title=Song"));
        assert!(
            !bare.contains("artist=") && !bare.contains("album="),
            "{bare}"
        );
    }

    /// The row records the file a download wrote only when it can be told
    /// which one that is: the one file carrying the id, one folder below the
    /// root. A second copy, wherever under the root it landed while the
    /// download ran, makes two that no name tells apart. Then there is no
    /// answer, nothing is recorded, and nothing is cleared away.
    #[test]
    fn a_download_knows_its_file_only_when_there_is_one() {
        let root = std::env::temp_dir().join("hp-d204-sole");
        let _ = std::fs::remove_dir_all(&root);
        let ours = root.join("youtube");
        let talks = root.join("Talks");
        std::fs::create_dir_all(&ours).unwrap();
        std::fs::create_dir_all(&talks).unwrap();
        let put = |p: &Path| std::fs::write(p, b"x").unwrap();
        let wrote = ours.join("Song [zzz999].webm");

        // What a download leaves as it ends: the file, its cover, and no
        // more. A `.part` and a picture are not files of the kind it writes.
        put(&wrote);
        put(&ours.join("Song [zzz999].jpg"));
        put(&ours.join("Other [zzz999].webm.part"));
        assert_eq!(sole_output(&root, "zzz999", false), Some(wrote.clone()));

        // A second copy in another folder one below the root.
        let theirs = talks.join("Song [zzz999].webm");
        put(&theirs);
        assert_eq!(sole_output(&root, "zzz999", false), None);
        std::fs::remove_file(&theirs).unwrap();

        // Or at the top of the root, in another container.
        let theirs = root.join("Song [zzz999].opus");
        put(&theirs);
        assert_eq!(sole_output(&root, "zzz999", false), None);
        std::fs::remove_file(&theirs).unwrap();
        assert_eq!(sole_output(&root, "zzz999", false), Some(wrote.clone()));

        // Alone, but not where the template writes.
        std::fs::remove_file(&wrote).unwrap();
        put(&root.join("Song [zzz999].webm"));
        assert_eq!(sole_output(&root, "zzz999", false), None);

        // A video download writes a video container. The MP3 an audio import
        // left, and a `.webm`, are not that, and do not make it two (#22).
        let video = ours.join("Clip [vvv111].mp4");
        put(&video);
        put(&ours.join("Clip [vvv111].mp3"));
        put(&ours.join("Clip [vvv111].webm"));
        assert_eq!(sole_output(&root, "vvv111", true), Some(video));
        assert_eq!(sole_output(&root, "vvv111", false), None);
        assert_eq!(sole_output(&root, "nope", true), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A FLAC that a job fetched was never among what the audio path cleared
    /// away, and still is not: the MP3 is made, and the lossless file stays.
    #[test]
    fn a_flac_source_stays_as_it_always_has() {
        let (root, ours, _) = a_chosen_folder("flac");
        let wrote = ours.join("Song [zzz999].flac");
        let cover = ours.join("Song [zzz999].jpg");
        std::fs::write(&wrote, b"x").unwrap();
        std::fs::write(&cover, b"x").unwrap();

        let mp3 = make_audio_from(&wrote, Some(&wrote), &root);

        assert!(mp3.exists());
        assert!(wrote.exists(), "a FLAC is not one of the intermediates");
        assert!(!cover.exists(), "its cover is");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A job's own file is the one it recorded, found again or lying beside
    /// what was found under the same name, and only one folder below the
    /// root, where the template writes (D49).
    #[test]
    fn a_file_is_the_jobs_own_only_where_and_as_the_job_wrote_it() {
        let root = Path::new("D:/Music");
        let wrote = root.join("youtube").join("Song [zzz999].webm");
        let own = |mine: Option<&Path>, found: &Path| own_source(mine, found, root);

        assert_eq!(own(Some(&wrote), &wrote), Some(wrote.clone()));
        assert_eq!(
            own(Some(&wrote), &wrote.with_extension("mp3")),
            Some(wrote.clone()),
            "the MP3 made from it lies beside it"
        );
        assert_eq!(own(None, &wrote), None, "a job that recorded nothing");
        assert_eq!(
            own(Some(&wrote), &root.join("Song [zzz999].webm")),
            None,
            "the same name in another folder"
        );
        assert_eq!(
            own(
                Some(&wrote),
                &root.join("youtube").join("Other [zzz999].webm")
            ),
            None,
            "another name in the same folder"
        );
        // Not where the app writes: at the top of the root, and two below.
        let top = root.join("Song [zzz999].webm");
        let deep = root.join("youtube").join("live").join("Song [zzz999].webm");
        assert_eq!(own(Some(&top), &top), None);
        assert_eq!(own(Some(&deep), &deep), None);
    }

    /// The video path keeps an .mp4 rather than an .mp3, and calls the same
    /// cleanup with the video as both the result and the file it fetched:
    /// the cover goes and the video stays. A `.webm` beside it under the same
    /// name is not something this download wrote, and stays too (D204).
    #[test]
    fn tidy_keeps_a_video_result_and_strips_its_cover() {
        let tmp = std::env::temp_dir().join("hp-tidy-video-test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let mp4 = tmp.join("Clip [abc123].mp4");
        for f in [
            "Clip [abc123].mp4",
            "Clip [abc123].jpg",
            "Clip [abc123].webm",
        ] {
            std::fs::write(tmp.join(f), b"x").unwrap();
        }

        tidy_own(&mp4, Some(&mp4), 0);

        assert!(
            mp4.exists(),
            "the video result must survive its own cleanup"
        );
        assert!(!tmp.join("Clip [abc123].jpg").exists());
        assert!(
            tmp.join("Clip [abc123].webm").exists(),
            "not what this download wrote"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Files are located by the `[id]` yt-dlp writes into the name, so the
    /// human-readable part can be anything without breaking resume.
    #[test]
    fn finds_a_file_by_its_id_marker_at_depth() {
        let tmp = std::env::temp_dir().join("hp-find-test");
        let _ = std::fs::remove_dir_all(&tmp);
        let nested = tmp.join("youtube").join("Some Artist");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("A Song [abc123].mp3"), b"x").unwrap();
        // A partial is not a result.
        std::fs::write(nested.join("Other [zzz999].webm.part"), b"x").unwrap();

        let hit = find_by_id(&tmp, "abc123").unwrap();
        assert_eq!(hit.file_name().unwrap(), "A Song [abc123].mp3");
        assert!(
            find_by_id(&tmp, "zzz999").is_none(),
            "a .part is not a result"
        );
        assert!(find_by_id(&tmp, "nope").is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// #22: after an audio-only import the id's only file is the MP3, and the
    /// video branch used to take it as the finished video. A finished video is
    /// a video container, and a webm is not one (it is the audio path's
    /// intermediate, left behind by a dead job).
    #[test]
    fn a_video_lookup_ignores_the_mp3_and_the_audio_intermediate() {
        let tmp = std::env::temp_dir().join("hp-find-video-test");
        let _ = std::fs::remove_dir_all(&tmp);
        let dir = tmp.join("youtube");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Song [abc123].mp3"), b"x").unwrap();
        std::fs::write(dir.join("Song [abc123].webm"), b"x").unwrap();
        assert!(
            find_video_by_id(&tmp, "abc123").is_none(),
            "an mp3 and a webm are not a finished video"
        );
        assert_eq!(
            find_by_id(&tmp, "abc123").unwrap().file_name().unwrap(),
            "Song [abc123].mp3",
            "the audio lookup still prefers the finished mp3"
        );

        std::fs::write(dir.join("Song [abc123].mp4"), b"x").unwrap();
        assert_eq!(
            find_video_by_id(&tmp, "abc123")
                .unwrap()
                .file_name()
                .unwrap(),
            "Song [abc123].mp4"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// D3 says the MP3 derives from the video; D80 says the video is then a
    /// finished import of its own kind. Cleanup after the extract must leave
    /// it, while still stripping the audio path's own intermediate. And a
    /// video that is the audio path's own intermediate goes as one (D222):
    /// what a site that has no audio by itself sends for an audio download.
    #[test]
    fn tidy_after_an_audio_import_keeps_a_finished_video() {
        let tmp = std::env::temp_dir().join("hp-tidy-keep-video-test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let mp3 = tmp.join("Clip [abc123].mp3");
        let fill = || {
            for f in [
                "Clip [abc123].mp3",
                "Clip [abc123].mp4",
                "Clip [abc123].mkv",
                "Clip [abc123].m4a",
                "Clip [abc123].jpg",
            ] {
                std::fs::write(tmp.join(f), b"x").unwrap();
            }
        };

        // The job's own download was the m4a.
        fill();
        tidy_own(&mp3, Some(&tmp.join("Clip [abc123].m4a")), 0);
        assert!(mp3.exists());
        assert!(
            tmp.join("Clip [abc123].mp4").exists(),
            "the video is a result, not scratch"
        );
        assert!(tmp.join("Clip [abc123].mkv").exists());
        assert!(
            !tmp.join("Clip [abc123].m4a").exists(),
            "the audio intermediate goes"
        );
        assert!(!tmp.join("Clip [abc123].jpg").exists());

        // The job's own download was the video itself, for its sound.
        fill();
        tidy_own(&mp3, Some(&tmp.join("Clip [abc123].mp4")), 0);
        assert!(mp3.exists());
        assert!(
            !tmp.join("Clip [abc123].mp4").exists(),
            "an audio download left the whole video behind"
        );
        for f in ["Clip [abc123].mkv", "Clip [abc123].m4a"] {
            assert!(tmp.join(f).exists(), "{f} was not what it fetched");
        }
        assert!(!tmp.join("Clip [abc123].jpg").exists());

        // It fetched nothing: the video was there, and all of it stays.
        fill();
        tidy_own(&mp3, None, 0);
        assert!(tmp.join("Clip [abc123].mp4").exists());
        // And a video download keeps its video, whatever else it is told.
        tidy_own(
            &tmp.join("Clip [abc123].mkv"),
            Some(&tmp.join("Clip [abc123].mp4")),
            0,
        );
        assert!(tmp.join("Clip [abc123].mp4").exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// D222: a video a site sends as one file is finished in the container
    /// it came in, when the library takes that for a video. The bundled
    /// binary (2026.08.19), with the download's own arguments and a server
    /// on this machine, leaves a `.webm` as it is and ends well, and on the
    /// next run says it has it and ends well again; the lookup used to miss
    /// it both times, so the row failed however often it was retried.
    #[test]
    fn a_video_sent_as_one_file_is_finished_as_it_came() {
        let root = std::env::temp_dir().join("hp-222-single-file");
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("generic");
        std::fs::create_dir_all(dir.join("kept")).unwrap();
        let webm = dir.join("Clip [abc123].webm");
        std::fs::write(&webm, b"x").unwrap();
        // The MP3 of an earlier audio import, and another video.
        std::fs::write(dir.join("Clip [abc123].mp3"), b"x").unwrap();
        std::fs::write(dir.join("Other [zzz999].webm"), b"x").unwrap();
        assert_eq!(
            find_video_by_id(&root, "abc123"),
            None,
            "before a download it may be an audio job's source"
        );
        assert_eq!(downloaded_output(&root, "abc123", true), Some(webm));
        // Not one the library would not show.
        let flv = dir.join("Tape [def456].flv");
        std::fs::write(&flv, b"x").unwrap();
        assert_eq!(downloaded_output(&root, "def456", true), None);
        // For its sound alone, that one will do.
        assert_eq!(downloaded_output(&root, "def456", false), Some(flv));
        // Two of them cannot be told apart.
        std::fs::write(dir.join("kept").join("Clip [abc123].webm"), b"x").unwrap();
        assert_eq!(downloaded_output(&root, "abc123", true), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// D265: on a stick a Mac writes `._Clip [abc123].mp4` beside the video,
    /// four kilobytes with the same `[id]`, and it can be listed first. In
    /// both orders it is made in, no lookup takes it for the download, nor for
    /// a second one that leaves the first untold.
    #[test]
    fn what_a_mac_writes_beside_a_download_is_not_the_download() {
        use crate::localimport::APPLE_DOUBLE;
        let root = std::env::temp_dir().join("hp-d265-lookup");
        let dir = root.join("youtube");
        for twin_first in [true, false] {
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&dir).unwrap();
            let put = |name: &str| {
                let real = dir.join(name);
                let twin = dir.join(format!("._{name}"));
                if twin_first {
                    std::fs::write(&twin, APPLE_DOUBLE).unwrap();
                }
                std::fs::write(&real, b"a video or a song").unwrap();
                std::fs::write(&twin, APPLE_DOUBLE).unwrap();
                real
            };
            let (video, song) = (put("Clip [abc123].mp4"), put("Tune [def456].mp3"));
            // yt-dlp keeps the dots a title begins with.
            let dots = put("._. when the power goes [jkl012].mp4");
            assert_eq!(find_video_by_id(&root, "abc123"), Some(video.clone()));
            assert_eq!(sole_output(&root, "abc123", true), Some(video.clone()));
            assert_eq!(downloaded_output(&root, "abc123", true), Some(video));
            assert_eq!(find_by_id(&root, "def456"), Some(song.clone()));
            assert_eq!(sole_output(&root, "def456", false), Some(song));
            assert_eq!(sole_output(&root, "jkl012", true), Some(dots));
        }
        // Alone, it is no download at all, and no cover of a person's own.
        std::fs::write(dir.join("._Solo [ghi789].mp4"), APPLE_DOUBLE).unwrap();
        std::fs::write(dir.join("._Solo [ghi789].jpg"), APPLE_DOUBLE).unwrap();
        assert_eq!(find_by_id(&root, "ghi789"), None);
        let later = crate::db::now() + 60;
        assert_eq!(older_picture(&dir, "ghi789", later), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// D263: with every codec shown, what is asked for is what always was.
    /// Without some, the best in the others comes first, and what was asked
    /// for before is still the last thing tried.
    #[test]
    fn a_video_is_asked_for_in_a_codec_this_computer_shows() {
        assert_eq!(video_formats(&[]), "bv*+ba/b");
        assert_eq!(
            video_formats(&["av01", "h.265"]),
            r"bv*[vcodec!~=?'(?i)^(av01|h\.265)']+ba/b[vcodec!~=?'(?i)^(av01|h\.265)']/bv*+ba/b"
        );
    }

    /// Found by hand test: the video downloaded, then the job reported the
    /// MP3's path, because the general lookup prefers it. The row collided
    /// with the audio row and the MP4 never reached the library.
    #[test]
    fn a_video_download_reports_its_mp4_even_beside_an_older_mp3() {
        let tmp = std::env::temp_dir().join("hp-downloaded-output-test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("Song [abc123].mp3"), b"x").unwrap();
        std::fs::write(tmp.join("Song [abc123].mp4"), b"x").unwrap();
        assert_eq!(
            downloaded_output(&tmp, "abc123", true)
                .unwrap()
                .file_name()
                .unwrap(),
            "Song [abc123].mp4"
        );
        assert_eq!(
            downloaded_output(&tmp, "abc123", false)
                .unwrap()
                .file_name()
                .unwrap(),
            "Song [abc123].mp3"
        );
        assert!(downloaded_output(&tmp, "nope", true).is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// The audio path resumes from whatever source is there, and a finished
    /// video from an earlier import is a source (D3): no second download.
    #[test]
    fn the_audio_lookup_offers_a_finished_video_as_the_source() {
        let tmp = std::env::temp_dir().join("hp-find-source-test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("Clip [abc123].mp4"), b"x").unwrap();
        assert_eq!(
            find_by_id(&tmp, "abc123").unwrap().file_name().unwrap(),
            "Clip [abc123].mp4"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Every yt-dlp invocation must terminate option parsing before the URL.
    #[test]
    fn terminator_is_added_per_call_site_not_in_base() {
        assert!(!ytdlp_args(None, false, None).contains(&"--".to_string()));
    }

    /// D206: yt-dlp takes its options from the app and loads no plugins.
    /// Every call's arguments begin with the two flags that say so, the
    /// config files first and the plugin folders second, which the first
    /// does not cover: a probe, a list probe and a download, with cookies
    /// and without, and the cookie read, which builds its own.
    #[test]
    fn every_yt_dlp_call_ignores_a_config_and_the_plugins_of_the_persons_own() {
        let leads = ["--ignore-config", "--no-plugin-dirs"];
        for playlists in [false, true] {
            for cookies in [None, Some(Path::new(r"C:\keys\cookies.txt"))] {
                assert_eq!(ytdlp_args(cookies, playlists, None)[..2], leads);
            }
        }
        let read = cookie_read_args("firefox", Path::new(r"C:\data\cookies.reading.txt"));
        assert_eq!(read[..2], leads);
        // The rest of the read is what it was: the store it was asked for,
        // and the address that reaches nobody, last, after the terminator.
        assert_eq!(read[2..4], ["--cookies-from-browser", "firefox"]);
        assert_eq!(read[read.len() - 2..], ["--", "https://cookies.invalid/"]);
    }

    /// The progress template is pipe-delimited and parsed positionally — never
    /// scrape the human-readable bar (D4).
    #[test]
    fn parses_a_progress_line() {
        let (done, total, speed, eta, status) =
            parse_progress("HPPROG|1024|223779|52318.4|3|downloading").unwrap();
        assert_eq!(done, 1024);
        assert_eq!(total, Some(223779));
        assert!(speed.unwrap() > 52318.0);
        assert_eq!(eta, Some(3));
        assert_eq!(status, "downloading");
    }

    #[test]
    fn a_list_is_found_by_its_query_parameter() {
        assert_eq!(
            list_id_of("https://www.youtube.com/watch?v=Hj_G0SYZMjE&list=PLWtysTk&index=3")
                .as_deref(),
            Some("PLWtysTk")
        );
        assert_eq!(
            list_id_of("https://www.youtube.com/playlist?list=OLAK5uy_k").as_deref(),
            Some("OLAK5uy_k")
        );
        assert_eq!(
            list_id_of("https://www.youtube.com/watch?v=Hj_G0SYZMjE"),
            None
        );
        assert_eq!(list_id_of("https://www.youtube.com/watch?v=x&list="), None);
        assert_eq!(list_id_of("https://example.com/no-query"), None);
    }

    #[test]
    fn a_bare_list_url_names_no_video() {
        assert!(names_a_video("https://www.youtube.com/watch?v=x&list=PL1"));
        assert!(!names_a_video("https://www.youtube.com/playlist?list=PL1"));
        // No query at all is a plain URL, which is a job like any other.
        assert!(names_a_video("https://example.com/song.mp3"));
        assert!(!names_a_video("https://www.youtube.com/watch?v=&list=PL1"));
        // The short link to a video in a mix has it in the path, and was
        // refused as a list, so nothing at all was queued.
        for url in [
            "https://youtu.be/dQw4w9WgXcQ?list=RDdQw4w9WgXcQ",
            "https://youtu.be/dQw4w9WgXcQ?si=abc&list=PL1",
            "https://youtu.be/dQw4w9WgXcQ?si=abc",
        ] {
            assert!(names_a_video(url), "{url}");
        }
        for url in [
            "https://youtu.be/?list=PL1",
            "https://www.youtube.com/shorts/aBcDeFgHiJk?list=PL1",
            "https://www.youtube.com/embed/aBcDeFgHiJk?list=PL1",
            "https://www.youtube.com/embed/videoseries?list=PL1",
        ] {
            assert!(!names_a_video(url), "{url}");
        }
    }

    /// D227: a file is taken for a finished download by its id, so two
    /// links have one id only when they are one video. The ids and titles
    /// are what the bundled binary (2026.08.19) gives for a link to a file.
    #[test]
    fn two_links_to_files_of_one_name_are_two_downloads() {
        let probed = |url: &str, id: &str, extractor: &str| {
            let v = serde_json::json!({"id": id, "title": id, "extractor_key": extractor, "extractor": extractor.to_lowercase()});
            told_apart(url, probed_from(&v).unwrap())
        };
        let root = std::env::temp_dir().join("hp-227-one-name");
        let _ = std::fs::remove_dir_all(&root);
        let one = probed("https://host.example/show-1/01.mp3", "01", "Generic");
        let two = probed("https://host.example/show-2/01.mp3", "01", "Generic");
        assert_ne!(one.id, two.id);
        assert!(one.id.starts_with("01-"), "{}", one.id);
        // The same link finds its own again, or a kill would start it over.
        let again = probed("https://host.example/show-1/01.mp3", "01", "Generic");
        assert_eq!(one.id, again.id);

        // The name yt-dlp is told to write is the one that is looked for.
        let template = out_template(&root, &one).to_string_lossy().into_owned();
        assert!(!template.contains("%(id)s"), "{template}");
        let written = PathBuf::from(
            template
                .replace("%(extractor)s", "generic")
                .replace("%(title)s", "01")
                .replace("%(ext)s", "mp3"),
        );
        std::fs::create_dir_all(written.parent().unwrap()).unwrap();
        std::fs::write(&written, b"x").unwrap();
        assert_eq!(find_by_id(&root, &one.id), Some(written));
        assert_eq!(find_by_id(&root, &two.id), None, "taken for the other");

        // Two pages with a bare player, whose ids say no more than that.
        for (key, id) in [
            ("HTML5MediaEmbed", "video-1"),
            ("QuotedHTML", "video"),
            ("WordpressPlaylistEmbed", "video"),
            ("CamtasiaEmbed", "video"),
        ] {
            let page = |n: i32| format!("https://host.example/lesson-{n}/video.html");
            let (one, two) = (probed(&page(1), id, key), probed(&page(2), id, key));
            assert_ne!(one.id, two.id, "{key}");
        }

        // Nor can a page name its file after a video.
        let video = "dQw4w9WgXcQ";
        for key in ["Generic", "WordpressMiniAudioPlayerEmbed"] {
            let link = format!("https://evil.example/{video}.mp3");
            let posing = probed(&link, video, key);
            let named = format!("x [{}].mp3", posing.id);
            std::fs::write(root.join("generic").join(named), b"x").unwrap();
            assert_eq!(find_by_id(&root, video), None, "{key}");
        }

        // Whatever is in the address, the name is one a file can have, and
        // nothing in it is a field to yt-dlp or a step to another folder.
        let odd = probed(
            "https://host.example/x",
            &format!("a%(title)s/..\\b:*?\u{e9} {}", "z".repeat(300)),
            "Generic",
        );
        assert!(odd.id.len() < 60, "{}", odd.id);
        let named = PathBuf::from(format!("x [{}].mp3", odd.id));
        assert_eq!(video_id_of(&named), Some(odd.id));

        // A site's id is its own, and its files keep the names they have.
        let tube = probed("https://youtu.be/dQw4w9WgXcQ", video, "Youtube");
        assert_eq!(tube.id, video);
        assert!(out_template(&root, &tube)
            .to_string_lossy()
            .ends_with("[%(id)s].%(ext)s"));
        // The same of a list of one, whose entry says less of itself.
        let entry =
            serde_json::json!({"_type": "url", "ie_key": "Youtube", "id": video, "title": "x"});
        let entry = told_apart("https://a.example/list", probed_from(&entry).unwrap());
        assert_eq!((entry.id.as_str(), entry.id_is_made), (video, false));

        // But not one that no name holds: yt-dlp writes `a:b` as another, and
        // the file was never found.
        let site = |id: &str| probed(&format!("https://site.example/{id}"), id, "Site");
        for id in ["a:b", "what?", "a/b", "a|b"] {
            let made = site(id);
            assert!(made.id_is_made, "{id}");
            let template = out_template(&root, &made);
            assert!(template.to_string_lossy().contains(&made.id), "{id}");
            assert!(!made.id.contains([':', '?', '/', '|']), "{}", made.id);
        }
        assert_ne!(site("a:b").id, site("a|b").id);
        assert_eq!(site("a b.c").id, "a b.c");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// D227: the folders that downloads of no site's go to, and a person's own
    /// that only begin like one.
    #[test]
    fn a_folder_of_no_sites_is_told() {
        for (folder, no_sites) in [
            ("generic", true),
            ("html5", true),
            // As yt-dlp writes `wordpress:playlist` for a folder's name.
            ("wordpress\u{ff1a}playlist", true),
            ("generic\u{ff1a}quoted-html", true),
            ("CamtasiaEmbed", true),
            ("youtube", false),
            ("Show 1", false),
            ("Unknown Album", false),
            ("unknown", false),
            ("Generic Songs", false),
        ] {
            assert_eq!(is_no_sites_folder(folder), no_sites, "{folder}");
        }
    }

    /// D228: a copy of the video behind a link in the folder, a junction to
    /// another drive or a folder of the root's own seen twice, is not where a
    /// download is looked for. It was found there, refused for lying outside,
    /// and a download that was whole failed; or it was a second file, and
    /// nothing was cleared away.
    #[test]
    fn a_link_in_the_folder_is_no_place_to_find_a_download() {
        let dir = std::env::temp_dir().join("hp-228-link");
        let _ = std::fs::remove_dir_all(&dir);
        let (root, away) = (dir.join("root"), dir.join("away"));
        for folder in [&root.join("youtube"), &away] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(away.join("Theirs [abc123].mp4"), b"x").unwrap();
        // First by name, so a walk comes to it before the real folder.
        crate::platform::link_folder(&away, &root.join("a"));
        assert!(root.join("a").join("Theirs [abc123].mp4").is_file());
        assert_eq!(find_video_by_id(&root, "abc123"), None);
        assert_eq!(find_by_id(&root, "abc123"), None);

        let ours = root.join("youtube").join("Ours [abc123].mp4");
        std::fs::write(&ours, b"x").unwrap();
        crate::platform::link_folder(&root.join("youtube"), &root.join("b"));
        assert_eq!(find_video_by_id(&root, "abc123"), Some(ours.clone()));
        assert_eq!(sole_output(&root, "abc123", true), Some(ours));
        for at in [root.join("a"), root.join("b")] {
            let _ = std::fs::remove_dir(&at).or_else(|_| std::fs::remove_file(&at));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D228: a site's folder that is itself a link. One that leads out of the
    /// root is told before anything is fetched, since what lands there is
    /// neither found nor played. One that leads to a folder of the root is no
    /// harm: the file is found where it lies.
    #[test]
    fn nothing_is_downloaded_through_a_link_that_leads_out() {
        let dir = std::env::temp_dir().join("hp-228-linked-site");
        let _ = std::fs::remove_dir_all(&dir);
        let (root, big) = (dir.join("root"), dir.join("big"));
        let inside = root.join("Mine");
        for folder in [&root.join("generic"), &big, &inside] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let (out, home) = (root.join("youtube"), root.join("vimeo"));
        crate::platform::link_folder(&big, &out);
        crate::platform::link_folder(&inside, &home);
        // The root may be reached by a link itself.
        let other_name = dir.join("music");
        crate::platform::link_folder(&root, &other_name);
        let asked = |root: &Path, folder: &str| {
            let asked = tauri::async_runtime::block_on(stays_in(root, folder));
            asked.err().map(|e| e.to_string())
        };

        for root in [&root, &other_name] {
            let why = asked(root, "youtube").expect("it leads out");
            assert!(why.contains(&*root.join("youtube").to_string_lossy()));
            assert!(why.contains("is a link"), "{why}");
            for folder in ["vimeo", "generic", "not-there", ""] {
                assert_eq!(asked(root, folder), None, "{folder}");
            }
        }
        std::fs::write(home.join("Song [abc123].webm"), b"x").unwrap();
        let own = Some(inside.join("Song [abc123].webm"));
        assert_eq!(sole_output(&root, "abc123", false), own);

        // One that leads nowhere just now can't be told to stay.
        std::fs::rename(&big, dir.join("away")).unwrap();
        assert!(asked(&root, "youtube").is_some());

        for link in [&out, &home, &other_name] {
            let _ = std::fs::remove_dir(link).or_else(|_| std::fs::remove_file(link));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D228: a site's folder is the one yt-dlp makes of its reader's name, as
    /// the bundled one (2026.08.19) does.
    #[test]
    fn a_sites_folder_is_named_as_yt_dlp_names_it() {
        for (answer, folder) in [
            (
                serde_json::json!({"extractor": "youtube", "extractor_key": "Youtube"}),
                "youtube",
            ),
            (
                serde_json::json!({"extractor": "wordpress:playlist"}),
                "wordpress\u{ff1a}playlist",
            ),
            (serde_json::json!({"ie_key": "Youtube"}), "Youtube"),
            (serde_json::json!({"extractor": "a/b"}), "a\u{29f8}b"),
            (serde_json::json!({}), ""),
        ] {
            let mut answer = answer;
            answer["id"] = "x".into();
            assert_eq!(probed_from(&answer).unwrap().folder, folder);
        }
    }

    /// D227: an MP3 is one however its name ends.
    #[test]
    fn an_mp3_in_capitals_is_not_a_source_to_convert() {
        for (name, mp3) in [
            ("Song [abc123].mp3", true),
            ("Song [abc123].MP3", true),
            ("Song [abc123].Mp3", true),
            ("Song [abc123].mp4", false),
            ("mp3", false),
        ] {
            assert_eq!(is_mp3(Path::new(name)), mp3, "{name}");
        }
        let root = std::env::temp_dir().join("hp-227-capitals");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // First by the name, and still the finished file.
        std::fs::write(root.join("A Song [abc123].m4a"), b"x").unwrap();
        let theirs = root.join("Song [abc123].MP3");
        std::fs::write(&theirs, b"x").unwrap();
        assert_eq!(find_by_id(&root, "abc123"), Some(theirs));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// D222: a link is one job only when yt-dlp's answer is one video. The
    /// shapes are the bundled binary's (2026.08.19), asked with the probe's
    /// own arguments of a feed and of pages served on this machine: a page's
    /// videos carry their ids, a feed's entries carry none. A channel's tabs
    /// are as one was answered when the fault was found.
    #[test]
    fn a_link_that_is_a_list_is_not_one_job() {
        let list = |entries: serde_json::Value| serde_json::json!({"_type": "playlist", "id": "two", "title": "A page", "entries": entries});
        let video = |id: &str| serde_json::json!({"id": id, "url": "http://127.0.0.1/b.mp4", "title": "A page (2)"});
        let item = serde_json::json!({"_type": "url_transparent", "url": "http://127.0.0.1/first.mp4", "title": "First"});

        let alone = serde_json::json!({"_type": "video", "id": "one-1", "title": "A page (1)"});
        assert_eq!(one_video(&alone).unwrap()["id"], "one-1");
        let one = list(serde_json::json!([video("two-2")]));
        assert_eq!(one_video(&one).unwrap()["id"], "two-2");

        for list in [
            list(serde_json::json!([video("two-1"), video("two-2")])),
            list(serde_json::json!([])),
            // A feed, of two and of one.
            list(serde_json::json!([item, item])),
            list(serde_json::json!([item])),
            // A bare channel: its tabs, each a list.
            list(serde_json::json!([list(serde_json::json!([video("a")]))])),
        ] {
            let said = one_video(&list).unwrap_err();
            assert!(!said.is_offline());
            let said = said.to_string();
            assert!(
                said.contains("a whole list, \"A page\", not one video"),
                "{said}"
            );
        }
        let nameless = PipelineError::WholeList(None).to_string();
        assert!(nameless.starts_with("This link is a whole list, not one video"));
    }

    #[test]
    fn a_mix_is_not_a_list_anyone_saved() {
        // The case the owner hit first: watch?v=...&list=RDMM.
        assert!(is_generated_list("RDMM"));
        assert!(is_generated_list("RDCLAK5uy_k"));
        assert!(!is_generated_list("PLWtysTkuEQDPa2kda8p6BYFQLCUz_cElx"));
        assert!(!is_generated_list("OLAK5uy_k"));
        assert!(!is_generated_list("UUabcdef"));
    }

    #[test]
    fn a_video_that_is_the_song_is_named_by_it_and_a_video_with_a_song_in_it_is_not() {
        let probe = |json: &str| probed_from(&serde_json::from_str(json).unwrap()).unwrap();

        // A label's upload of a song: the song and its singer, not the label.
        let song = probe(
            r#"{"id": "a1", "title": "Some Singer - The Song [Official Video]",
                "uploader": "A Record Label", "track": "The Song",
                "artists": ["Some Singer", "A Guest"], "album": "The Album"}"#,
        );
        assert_eq!(song.title, "The Song");
        assert_eq!(song.uploader.as_deref(), Some("Some Singer, A Guest"));
        assert_eq!(song.album.as_deref(), Some("The Album"));

        // Named by its artist even when the track is spelled differently.
        let accent = probe(
            r#"{"id": "a2", "title": "Some Singer - Canción (Live)", "uploader": "Label",
                "track": "Cancion", "artists": ["Some Singer"]}"#,
        );
        assert_eq!(accent.title, "Cancion");
        assert_eq!(accent.uploader.as_deref(), Some("Some Singer"));

        // A vlog with a licensed song under it keeps its own title and channel.
        let vlog = probe(
            r#"{"id": "b1", "title": "Storm prep, day 3", "uploader": "Weather Channel Fan",
                "track": "Clair de Lune", "artists": ["Claude Debussy"], "album": "Suite"}"#,
        );
        assert_eq!(vlog.title, "Storm prep, day 3");
        assert_eq!(vlog.uploader.as_deref(), Some("Weather Channel Fan"));
        assert_eq!(vlog.album, None);

        // No music metadata: the title and the channel, falling back to the
        // channel field and to the id, as before.
        let plain = probe(r#"{"id": "c1", "title": "Plain video", "channel": "Somebody"}"#);
        assert_eq!(plain.title, "Plain video");
        assert_eq!(plain.uploader.as_deref(), Some("Somebody"));
        assert_eq!(probe(r#"{"id": "c2"}"#).title, "c2");

        // An older yt-dlp answer with `artist` as a string still counts.
        let old = probe(
            r#"{"id": "d1", "title": "The Song", "uploader": "Singer - Topic",
                          "track": "The Song", "artist": "Singer"}"#,
        );
        assert_eq!(old.uploader.as_deref(), Some("Singer"));

        assert!(probed_from(&serde_json::json!({"title": "no id"})).is_err());
    }

    #[test]
    fn a_music_upload_with_no_metadata_is_split_at_its_dash_and_nothing_else_is() {
        let probe = |json: &str| probed_from(&serde_json::from_str(json).unwrap()).unwrap();

        // A label's upload, filed under Music: the singer and the song.
        let label = probe(
            r#"{"id": "e1", "title": "Some Singer - The Song Pt. 2 (feat. A Guest)",
                "uploader": "A Label", "categories": ["Music"]}"#,
        );
        assert_eq!(label.uploader.as_deref(), Some("Some Singer"));
        assert_eq!(label.title, "The Song Pt. 2 (feat. A Guest)");
        assert_eq!(label.album, None);

        // An artist's own channel: the video's tags come off the song.
        let own = probe(
            r#"{"id": "e2", "title": "Some Singer - The Song [Official Video]",
                "uploader": "Some Singer", "categories": ["Music"]}"#,
        );
        assert_eq!(own.title, "The Song");

        // A vlog or a news clip is never split, dash or no dash.
        let vlog = probe(
            r#"{"id": "e3", "title": "Preparing for the storm - Day 1 Vlog",
                "uploader": "Somebody", "categories": ["People & Blogs"]}"#,
        );
        assert_eq!(vlog.title, "Preparing for the storm - Day 1 Vlog");
        assert_eq!(vlog.uploader.as_deref(), Some("Somebody"));

        // Music with no dash keeps its title and channel.
        let nodash = probe(
            r#"{"id": "e4", "title": "The Song", "uploader": "Someone", "categories": ["Music"]}"#,
        );
        assert_eq!(nodash.title, "The Song");
        assert_eq!(nodash.uploader.as_deref(), Some("Someone"));

        // Music metadata, when YouTube has it, still wins over the split.
        let meta = probe(
            r#"{"id": "e5", "title": "Some Singer - The Song", "uploader": "Label",
                "categories": ["Music"], "track": "The Song", "artists": ["Some Singer", "Guest"]}"#,
        );
        assert_eq!(meta.uploader.as_deref(), Some("Some Singer, Guest"));
    }

    #[test]
    fn splitting_a_title_keeps_what_names_the_recording() {
        let split = |t: &str| split_song(t);
        assert_eq!(
            split("A - B - Live at C"),
            Some(("A".into(), "B - Live at C".into()))
        );
        assert_eq!(
            split("A \u{2013} B (Official Music Video) [HD]"),
            Some(("A".into(), "B".into()))
        );
        assert_eq!(
            split("A - B (Live) (Official Audio)"),
            Some(("A".into(), "B (Live)".into()))
        );
        assert_eq!(
            split("A - B (Remastered)"),
            Some(("A".into(), "B (Remastered)".into()))
        );
        assert_eq!(split("A-B"), None);
        assert_eq!(split(" - B"), None);
        assert_eq!(split("A - [Official Video]"), None);
    }

    #[test]
    fn a_flat_playlist_becomes_items_this_app_can_queue() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{
              "_type": "playlist",
              "id": "PL123",
              "title": "Storm Prep",
              "uploader": "paperhurts",
              "entries": [
                {"id": "aaaaaaaaaaa", "title": "One", "duration": 213.0,
                 "url": "https://www.youtube.com/watch?v=aaaaaaaaaaa&list=PL123"},
                {"id": "bbbbbbbbbbb", "duration": null},
                {"id": "ccccccccccc", "title": "[Deleted video]"},
                {"id": "ddddddddddd", "title": "[Private video]"},
                {"title": "no id at all"}
              ]
            }"#,
        )
        .unwrap();
        let probe = playlist_from(&v, "PL123", |id| crate::library::Held {
            audio: id == "aaaaaaaaaaa",
            video: false,
        });
        assert_eq!(probe.title, "Storm Prep");
        assert_eq!(probe.uploader.as_deref(), Some("paperhurts"));
        // An entry with no id is not something that can be queued.
        assert_eq!(probe.items.len(), 4);
        assert_eq!(probe.items[2].missing.as_deref(), Some("deleted"));
        assert_eq!(probe.items[3].missing.as_deref(), Some("private"));
        assert_eq!(probe.items[3].title, "Unknown video");
        // The URL is rebuilt from the id: an entry's own URL carries the list
        // back with it, and a job must name one video and nothing else.
        assert_eq!(
            probe.items[0].url,
            "https://www.youtube.com/watch?v=aaaaaaaaaaa"
        );
        assert_eq!(probe.items[0].duration_s, Some(213.0));
        assert!(
            probe.items[0].have_audio,
            "the library already has this one"
        );
        assert!(!probe.items[0].have_video, "as audio, not as video (D139)");
        // A bare id is an entry YouTube gave no details for (D119): it is
        // named for what it is, and says why, rather than showing the id.
        assert_eq!(probe.items[1].title, "Unknown video");
        assert_eq!(probe.items[1].missing.as_deref(), Some("no details"));
        assert_eq!(probe.items[0].missing, None);
        assert_eq!(probe.items[1].duration_s, None);
        assert!(!probe.items[1].have_audio && !probe.items[1].have_video);
    }

    #[test]
    fn a_video_a_list_holds_twice_is_offered_once_where_it_first_appears() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"entries": [
                {"id": "aaaaaaaaaaa", "title": "One"},
                {"id": "bbbbbbbbbbb", "title": "Two"},
                {"id": "aaaaaaaaaaa", "title": "One again"},
                {"id": "ccccccccccc", "title": "Three"}
            ]}"#,
        )
        .unwrap();
        let probe = playlist_from(&v, "PL123", |_| crate::library::Held::default());
        let ids: Vec<&str> = probe.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["aaaaaaaaaaa", "bbbbbbbbbbb", "ccccccccccc"]);
        assert_eq!(probe.items[0].title, "One");
    }

    /// A machine of the test's own (D219): a tree of made-up browser profiles
    /// under one temp folder. Firefox and the second Chrome profile hold a
    /// sign-in; the others hold cookies and no sign-in, or a file that is no
    /// database, or no cookies at all.
    fn made_up_browsers(what: &str) -> (PathBuf, Browsers) {
        let dir = std::env::temp_dir().join(format!("hp-browsers-{what}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let local = dir.join("local");
        let firefox = dir.join("firefox");
        let tmp = dir.join("tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        let store = |path: PathBuf, table: &str, host: &str, cookies: &[(&str, &str)]| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(&format!("CREATE TABLE {table} ({host} TEXT, name TEXT)"))
                .unwrap();
            for (from, name) in cookies {
                conn.execute(
                    &format!("INSERT INTO {table} VALUES (?1, ?2)"),
                    [from, name],
                )
                .unwrap();
            }
        };

        let chrome = local.join(r"Google\Chrome\User Data");
        store(
            chrome.join("Default").join("Network").join("Cookies"),
            "cookies",
            "host_key",
            &[(".youtube.com", "PREF"), (".example.com", "SID")],
        );
        // The older place, beside the rest of the profile.
        store(
            chrome.join("Profile 1").join("Cookies"),
            "cookies",
            "host_key",
            &[(".youtube.com", "__Secure-1PSID")],
        );
        std::fs::create_dir_all(chrome.join("Profile 2")).unwrap();
        std::fs::write(
            chrome.join("Local State"),
            r#"{"profile":{"info_cache":{"Default":{"name":"First"},"Profile 1":{"name":"Second"}}}}"#,
        )
        .unwrap();
        let edge = local.join(r"Microsoft\Edge\User Data").join("Default");
        std::fs::create_dir_all(&edge).unwrap();
        std::fs::write(edge.join("Cookies"), b"not a database").unwrap();

        store(
            firefox
                .join("Profiles")
                .join("ab12.main")
                .join("cookies.sqlite"),
            "moz_cookies",
            "host",
            &[(".youtube.com", "LOGIN_INFO")],
        );
        std::fs::create_dir_all(firefox.join("Profiles").join("cd34.bare")).unwrap();
        std::fs::write(
            firefox.join("profiles.ini"),
            "[Profile0]\nName=main\nIsRelative=1\nPath=Profiles/ab12.main\n\n[Profile1]\nName=bare\nIsRelative=1\nPath=Profiles/cd34.bare\n",
        )
        .unwrap();
        let on = Browsers {
            local: Some(local),
            // The second is a place this install never used.
            firefox: vec![firefox, dir.join("nowhere")],
            tmp,
        };
        (dir, on)
    }

    #[test]
    fn looking_for_a_sign_in_elsewhere_names_the_stores_that_hold_one() {
        let (dir, on) = made_up_browsers("signed-in");
        // Every answer is the label of a store the picker offers: never a
        // path, never a cookie (D115).
        assert_eq!(signed_in_on(&on), ["firefox — main", "chrome — Second"]);
        // And it leaves nothing behind in the temporary directory.
        assert_eq!(std::fs::read_dir(&on.tmp).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// D221, D226: a browser's cookies are not kept because the app went while
    /// it was reading them. A jar, and what is not the app's, are left alone.
    #[test]
    fn what_a_cookie_read_left_goes_at_the_next_launch() {
        let dir = std::env::temp_dir().join(format!("hp-cookies-left-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str| {
            let at = dir.join(name);
            std::fs::write(&at, b"x").unwrap();
            at
        };
        let (jar, read) = (file("cookies.txt"), file("cookies.reading.txt"));
        let (peek, other) = (file("hp-cookie-peek-1-0.db"), file("cookie-peek.db"));

        forget_cookie_read(&dir);
        assert!(jar.exists() && !read.exists());

        forget_cookie_peeks(&dir, unpacked::SETTLED);
        assert!(peek.exists(), "it may be in use by a player there is");
        forget_cookie_peeks(&dir, std::time::Duration::ZERO);
        assert!(jar.exists() && other.exists() && !peek.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_read_without_a_sign_in_never_replaces_one_with() {
        let dir = std::env::temp_dir().join(format!("hp-settle-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let live = dir.join("cookies.txt");
        let read = dir.join("cookies.reading.txt");
        let jar = |name: &str| {
            format!(
                ".youtube.com	TRUE	/	TRUE	0	{name}	x
"
            )
        };

        // What happened to the owner: Firefox signed in, then a Chrome profile
        // signed out. The second read must not cost them the first.
        std::fs::write(&live, jar("SID")).unwrap();
        std::fs::write(&read, jar("VISITOR_INFO1_LIVE")).unwrap();
        assert!(settle_read(&read, &live).unwrap(), "kept the signed-in jar");
        assert!(jar_has_youtube_session(&live));
        assert!(
            !read.exists(),
            "the signed-out read is not left lying about"
        );

        // A signed-in read always replaces, even a jar that was also signed in:
        // newer is better when both work.
        std::fs::write(&read, jar("__Secure-1PSID")).unwrap();
        assert!(!settle_read(&read, &live).unwrap());
        assert!(std::fs::read_to_string(&live)
            .unwrap()
            .contains("__Secure-1PSID"));

        // Nothing signed in to lose: a signed-out read replaces a signed-out jar,
        // and fills an empty place.
        std::fs::write(&live, jar("PREF")).unwrap();
        std::fs::write(&read, jar("YSC")).unwrap();
        assert!(!settle_read(&read, &live).unwrap());
        assert!(std::fs::read_to_string(&live).unwrap().contains("YSC"));
        std::fs::remove_file(&live).unwrap();
        std::fs::write(&read, jar("YSC")).unwrap();
        assert!(!settle_read(&read, &live).unwrap());
        assert!(live.exists());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_cookie_source_builds_its_own_spec_and_label() {
        let plain = source("firefox", None, None);
        assert_eq!(plain.spec, "firefox");
        assert_eq!(plain.label, "firefox");
        // A Chromium profile directory with a display name shows the name and
        // sends the directory, which is what yt-dlp takes.
        let named = source("chrome", Some("Profile 1".into()), Some("Kiddo".into()));
        assert_eq!(named.spec, "chrome:Profile 1");
        assert_eq!(named.label, "chrome — Kiddo");
        // No display name: the directory is the label too.
        let bare = source("chrome", Some("Profile 2".into()), None);
        assert_eq!(bare.label, "chrome — Profile 2");
        assert_eq!(bare.spec, "chrome:Profile 2");
    }

    #[test]
    fn every_source_offered_names_a_browser_on_the_list() {
        let (dir, on) = made_up_browsers("offered");
        let offered = sources_of(&on);
        // A profile with no cookie store is not one of them.
        let labels: Vec<&str> = offered.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "firefox — main",
                "chrome — First",
                "chrome — Second",
                "edge — Default"
            ]
        );
        // Whatever is installed, nothing invented reaches argv: a spec is
        // always "<browser>" or "<browser>:<profile>" with the browser on the
        // allowlist (D115).
        for s in &offered {
            assert!(BROWSERS.contains(&s.browser.as_str()), "{}", s.browser);
            let head = s.spec.split(':').next().unwrap();
            assert_eq!(head, s.browser);
        }
        assert_eq!(offered[2].spec, "chrome:Profile 1");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn only_browsers_on_the_list_reach_argv() {
        // The value lands in argv, so it is an allowlist, not a sanitiser.
        assert!(BROWSERS.contains(&"firefox"));
        assert!(!BROWSERS.contains(&"--exec"));
        assert!(!BROWSERS.contains(&"safari"));
    }

    #[test]
    fn a_jar_is_counted_by_its_cookie_lines() {
        let dir = std::env::temp_dir().join(format!("hp-jar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("cookies.txt");
        std::fs::write(
            &p,
            "# Netscape HTTP Cookie File
# This file is generated by yt-dlp

.youtube.com	TRUE	/	TRUE	0	PREF	x
.youtube.com	TRUE	/	TRUE	0	SID	y
",
        )
        .unwrap();
        assert_eq!(count_cookies(&p), 2);
        assert_eq!(count_cookies(&dir.join("nothing.txt")), 0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_browser_that_refuses_says_which_wall_it_is() {
        let locked = explain_export(
            "brave",
            "ERROR: Could not copy Chrome cookie database. See ...",
        );
        assert!(locked.contains("running"), "{locked}");
        let dpapi = explain_export("chrome", "ERROR: Failed to decrypt with DPAPI. See ...");
        assert!(dpapi.contains("App-Bound"), "{dpapi}");
        // Anything else keeps yt-dlp's words rather than guessing.
        let odd = explain_export("opera", "ERROR: something nobody has seen");
        assert!(odd.contains("something nobody has seen"), "{odd}");
    }

    #[test]
    fn only_a_file_named_as_ffmpeg_is_run_to_ask() {
        let win = |n| named_like_ffmpeg_on(n, ".exe");
        assert!(win("ffmpeg.exe").is_ok());
        assert!(win("FFmpeg.EXE").is_ok());
        assert!(win("ffmpeg-x86_64-pc-windows-msvc.exe").is_ok());
        let why = win("notepad.exe").unwrap_err();
        assert!(why.contains("notepad.exe"), "{why}");
        assert!(win("ffmpeg.txt").is_err());
        assert!(win("my-ffmpeg.exe").is_err());
        // Linux (#187): no extension, and one is a sign of the wrong file.
        let linux = |n| named_like_ffmpeg_on(n, "");
        assert!(linux("ffmpeg").is_ok());
        assert!(linux("ffmpeg-x86_64-unknown-linux-gnu").is_ok());
        assert!(linux("ffmpeg.txt").is_err());
        assert!(linux("ffmpeg.exe").is_err());
        assert!(linux("my-ffmpeg").is_err());
        assert!(linux("notepad").unwrap_err().contains("called ffmpeg"));
    }

    #[test]
    fn an_ffmpeg_of_your_own_must_be_ffmpeg_and_encode_mp3() {
        let version = "ffmpeg version N-126504-g1b8a2b690b-20260911 Copyright (c) 2000-2026 the FFmpeg developers\nbuilt with gcc 16.2.0";
        let encoders = "Encoders:\n V..... = Video\n ------\n A....D libmp3lame           libmp3lame MP3 (MPEG audio layer 3) (codec mp3)\n A....D libopus              libopus Opus (codec opus)";
        assert_eq!(
            check_ffmpeg(version, encoders).unwrap(),
            "ffmpeg version N-126504-g1b8a2b690b-20260911 Copyright (c) 2000-2026 the FFmpeg developers"
        );
        // A build without LAME would download and then fail every conversion.
        let no_lame = "Encoders:\n A....D libopus              libopus Opus (codec opus)\n A....D mp2 MP2 (MPEG audio layer 2)";
        let why = check_ffmpeg(version, no_lame).unwrap_err();
        assert!(why.contains("libmp3lame"), "{why}");
        // A description that mentions it is not the encoder.
        let mention = " A....D aac  AAC, not libmp3lame";
        assert!(check_ffmpeg(version, mention).is_err());
        // Something else entirely.
        assert!(check_ffmpeg("Usage: notepad", encoders).is_err());
        assert!(check_ffmpeg("", "").is_err());
    }

    #[test]
    fn the_bundled_deno_is_named_to_yt_dlp_by_its_path() {
        let at = |args: &[String]| {
            let i = args.iter().position(|a| a == "--js-runtimes").unwrap();
            args[i + 1].clone()
        };
        assert_eq!(at(&ytdlp_args(None, false, None)), "deno");
        let p = Path::new(r"C:\Program Files\hurricane-party\deno.exe");
        assert_eq!(
            at(&ytdlp_args(None, false, Some(p))),
            r"deno:C:\Program Files\hurricane-party\deno.exe"
        );
    }

    #[test]
    fn cookies_become_one_flag_and_its_path() {
        let none = ytdlp_args(None, false, None);
        assert!(!none.contains(&"--cookies".to_string()));
        let with = ytdlp_args(Some(Path::new(r"C:\keys\cookies.txt")), false, None);
        let at = with
            .iter()
            .position(|a| a == "--cookies")
            .expect("the flag");
        // Its own argv entry, so a path with spaces stays one argument.
        assert_eq!(with[at + 1], r"C:\keys\cookies.txt");
        assert_eq!(with.len(), none.len() + 2);
    }

    #[test]
    fn firefox_profiles_are_read_from_their_ini_on_either_platform() {
        let ini = "[Install4F96D1932A9F858E]\nDefault=9r8szp9h.default\n\n[Profile1]\nName=work\nIsRelative=0\nPath=/srv/ff/work\n\n[Profile0]\nName=default\nIsRelative=1\nPath=Profiles/9r8szp9h.default\nDefault=1\n\n[General]\nVersion=2\n";
        let root = Path::new("/home/me/snap/firefox/common/.mozilla/firefox");
        let got = profiles_in(ini, root);
        assert_eq!(
            got,
            vec![
                ("work".to_string(), PathBuf::from("/srv/ff/work")),
                (
                    "default".to_string(),
                    root.join("Profiles").join("9r8szp9h.default")
                ),
            ]
        );
    }

    #[test]
    fn a_private_list_says_so_and_points_at_a_sign_in() {
        let tail = "ERROR: [youtube:tab] PLQgrSvGgdsG2l-570g5QjrEzdGHvwBxmJ: YouTube said: The playlist does not exist.";
        let said = explain(tail, &Jar::None).unwrap();
        assert!(
            said.starts_with("YouTube will not show that list."),
            "{said}"
        );
        assert!(said.contains("cookies.txt"), "{said}");
        let signed_out = explain(
            tail,
            &Jar::SignedOut {
                with_session: vec!["firefox".into()],
            },
        )
        .unwrap();
        assert!(
            signed_out.contains("firefox has one right now"),
            "{signed_out}"
        );
    }

    #[test]
    fn a_failure_a_person_can_act_on_says_what_to_do_first() {
        let tail = "ERROR: [youtube] aAkI4EKKHMw: Sign in to confirm your age. Use --cookies-from-browser or --cookies";
        let said = ytdlp_message(1, tail, &Jar::None);
        assert!(
            said.starts_with("YouTube wants a signed-in session"),
            "{said}"
        );
        assert!(
            said.contains("Cookies"),
            "the way out is in the message: {said}"
        );
        // yt-dlp's own words survive: a bug report needs them.
        assert!(said.contains(tail), "{said}");
    }

    #[test]
    fn a_sign_in_refusal_says_what_is_wrong_with_the_cookies_in_use() {
        let tail = "ERROR: [youtube] abc: Sign in to confirm your age.";
        // Nothing set: ask for a jar.
        let none = ytdlp_message(1, tail, &Jar::None);
        assert!(none.contains("Point the app at a cookies.txt"), "{none}");
        // A signed-out jar, and Firefox has a sign-in: name it (D118). This is
        // the owner's case, and "read them again" alone did not say which.
        let firefox = ytdlp_message(
            1,
            tail,
            &Jar::SignedOut {
                with_session: vec![
                    "edge — Profile 1".into(),
                    "firefox — default-release".into(),
                ],
            },
        );
        assert!(
            firefox.contains("but firefox — default-release has one right now"),
            "{firefox}"
        );
        assert!(
            !firefox.contains("Point the app at a cookies.txt"),
            "{firefox}"
        );
        // Only Chromium profiles have one: say they are encrypted.
        let chromium = ytdlp_message(
            1,
            tail,
            &Jar::SignedOut {
                with_session: vec!["edge — Profile 1".into()],
            },
        );
        assert!(chromium.contains("encrypted"), "{chromium}");
        // No store has one.
        let nowhere = ytdlp_message(
            1,
            tail,
            &Jar::SignedOut {
                with_session: vec![],
            },
        );
        assert!(
            nowhere.contains("Sign in to YouTube in Firefox"),
            "{nowhere}"
        );
        // Signed in and still refused: the account, not the cookies.
        let signed = ytdlp_message(1, tail, &Jar::SignedIn);
        assert!(signed.contains("do carry a YouTube sign-in"), "{signed}");
        // Every one still carries yt-dlp's own words.
        for m in [&none, &firefox, &chromium, &nowhere, &signed] {
            assert!(m.contains(tail), "{m}");
        }
    }

    #[test]
    fn only_a_sign_in_refusal_looks_for_a_sign_in_elsewhere() {
        assert!(wants_sign_in("Sign in to confirm your age"));
        assert!(wants_sign_in("Sign in to confirm you're not a bot"));
        assert!(!wants_sign_in("ERROR: [youtube] x: Video unavailable"));
        assert!(!wants_sign_in("unable to rename file: [WinError 32]"));
    }

    #[test]
    fn a_jar_is_signed_in_only_with_a_first_party_session() {
        let dir = std::env::temp_dir().join(format!("hp-sess-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("cookies.txt");
        let row = |domain: &str, name: &str| {
            format!(
                "{domain}	TRUE	/	TRUE	0	{name}	x
"
            )
        };
        // What the owner's export actually held: third-party only, which
        // YouTube still treats as signed out.
        std::fs::write(
            &p,
            format!(
                "# Netscape HTTP Cookie File
{}{}{}",
                row(".youtube.com", "__Secure-3PSID"),
                row(".youtube.com", "VISITOR_INFO1_LIVE"),
                row(".google.com", "SID"),
            ),
        )
        .unwrap();
        assert!(!jar_has_youtube_session(&p), "3P alone is not a sign-in");
        std::fs::write(&p, row(".youtube.com", "__Secure-1PSID")).unwrap();
        assert!(jar_has_youtube_session(&p));
        std::fs::write(
            &p,
            "# only a comment
",
        )
        .unwrap();
        assert!(!jar_has_youtube_session(&p));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_failure_we_do_not_know_keeps_yt_dlps_words() {
        let said = ytdlp_message(2, "ERROR: unable to rename file: [WinError 32]", &Jar::None);
        assert!(said.starts_with("yt-dlp failed (2)"), "{said}");
        assert!(said.contains("WinError 32"), "{said}");
    }

    /// yt-dlp emits "NA" for anything it doesn't know yet — most importantly
    /// total_bytes, which is absent until the transfer is under way. That must
    /// read as "unknown", not as zero, or the UI draws a false 0%.
    #[test]
    fn unknown_fields_stay_unknown() {
        let (done, total, speed, eta, _) =
            parse_progress("HPPROG|4096|NA|NA|NA|downloading").unwrap();
        assert_eq!(done, 4096);
        assert_eq!(total, None, "unknown total must not become 0");
        assert_eq!(speed, None);
        assert_eq!(eta, None);
        // With the estimate unknown too, still unknown.
        let (_, total, ..) = parse_progress("HPPROG|4096|NA|NA|NA|downloading|NA").unwrap();
        assert_eq!(total, None);
    }

    /// #269: a download in fragments knows only an estimate of its total,
    /// and without it the bar pulsed for the whole run. The exact total wins
    /// where there is one, and an estimate already passed is the bytes done.
    #[test]
    fn the_estimate_stands_in_for_an_unknown_total() {
        let at = |line: &str| parse_progress(line).unwrap().1;
        assert_eq!(
            at("HPPROG|246933796|NA|1.5e6|NA|downloading|1210000000.5"),
            Some(1_210_000_000)
        );
        assert_eq!(
            at("HPPROG|1024|223779|52318.4|3|downloading|300000"),
            Some(223_779)
        );
        assert_eq!(at("HPPROG|5000|NA|NA|NA|downloading|4000"), Some(5000));
    }

    /// The first fragments' estimates, as the pinned yt-dlp gave them for a
    /// stream of 46 fragments and 4,736,472 bytes, run up to twice the size.
    #[test]
    fn the_first_fragments_estimate_is_not_believed() {
        let at = |line: &str| parse_progress(line).unwrap().1;
        assert_eq!(at("HPPROG|200000|NA|1e6|9|downloading|9709768|1"), None);
        assert_eq!(at("HPPROG|1000000|NA|1e6|9|downloading|5400000|9"), None);
        assert_eq!(
            at("HPPROG|1100000|NA|1e6|9|downloading|4900000|10"),
            Some(4_900_000)
        );
        // The exact total is believed from the first byte, and an estimate
        // for something that is not in fragments is all there is.
        assert_eq!(
            at("HPPROG|1024|223779|1e6|3|downloading|300000|1"),
            Some(223_779)
        );
        assert_eq!(
            at("HPPROG|1024|NA|1e6|3|downloading|300000|NA"),
            Some(300_000)
        );
    }

    /// #162: the id a download's name carries, and nothing for a file the
    /// app did not download.
    #[test]
    fn a_downloaded_name_gives_up_its_video_id() {
        assert_eq!(
            video_id_of(Path::new(r"C:\lib\youtube\Song - Live [dQw4w9WgXcQ].mp4")).as_deref(),
            Some("dQw4w9WgXcQ")
        );
        assert_eq!(
            video_id_of(Path::new("A [b] [x_Y-9].mkv")).as_deref(),
            Some("x_Y-9")
        );
        assert_eq!(video_id_of(Path::new("Holiday.mp4")), None);
        assert_eq!(video_id_of(Path::new("Notes [a b].mp4")), None);
        assert_eq!(video_id_of(Path::new("Song [abc].f137.mp4")), None);
    }

    /// D141: the wording of a connection that is not there, as the real
    /// binary gave it with a name that would not resolve and a port nothing
    /// answered, and a refusal from YouTube that is not one.
    #[test]
    fn a_missing_connection_is_told_apart_from_a_refusal() {
        let dns = "ERROR: [generic] playlist?list=PLx: Unable to download webpage: HTTPSConnection(host='www.youtube.invalid', port=443): Failed to resolve 'www.youtube.invalid' ([Errno 11001] getaddrinfo failed) (caused by TransportError(\"HTTPSConnection(host='www.youtube.invalid', port=443): Failed to resolve 'www.youtube.invalid' ([Errno 11001] getaddrinfo failed)\"))";
        let refused = "ERROR: [youtube:tab] PLx: Unable to download API page: ('Unable to connect to proxy', NewConnectionError(\"HTTPSConnection(host='127.0.0.1', port=9): Failed to establish a new connection: [WinError 10061] No connection could be made because the target machine actively refused it\"))";
        let forbidden =
            "ERROR: [youtube] abc: Unable to download webpage: HTTP Error 403: Forbidden";
        // What a download that was under way says of a server that went
        // silent, of one that stopped half way, and of one that no longer
        // takes a connection.
        let silent = "ERROR: / [download] Got error: HTTPConnectionPool(host='127.0.0.1', port=56389): Read timed out. (read timeout=2.0). Giving up after 2 retries";
        let stopped = "ERROR: / [download] Got error: HTTPConnectionPool(host='127.0.0.1', port=55280): Read timed out.. Giving up after 2 retries";
        let never = "ERROR: / [download] Got error: (<HTTPConnection(host='127.0.0.1', port=56395) at 0x1c2b01fab00>, 'Connection to 127.0.0.1 timed out. (connect timeout=2.0)'). Giving up after 2 retries";
        // The first two as a Mac says them (2026-12-27).
        let mac_dns = "ERROR: [generic] x: Unable to download webpage: HTTPConnection(host='no-such-host.invalid', port=80): Failed to resolve 'no-such-host.invalid' ([Errno 8] nodename nor servname provided, or not known) (caused by TransportError(\"HTTPConnection(host='no-such-host.invalid', port=80): Failed to resolve 'no-such-host.invalid' ([Errno 8] nodename nor servname provided, or not known)\"))";
        let mac_refused = "ERROR: [generic] x: Unable to download webpage: HTTPConnection(host='127.0.0.1', port=9): Failed to establish a new connection: [Errno 61] Connection refused (caused by TransportError(\"HTTPConnection(host='127.0.0.1', port=9): Failed to establish a new connection: [Errno 61] Connection refused\"))";
        for gone in [dns, refused, silent, stopped, never, mac_dns, mac_refused] {
            assert!(is_offline(gone), "{gone}");
        }
        assert!(!is_offline(forbidden));
        assert!(!is_offline("ERROR: [youtube] abc: Video unavailable"));
        assert_eq!(
            explain(dns, &Jar::None).as_deref(),
            Some("There is no connection to the internet right now.")
        );
    }

    /// #163: the video a link names, from every shape YouTube hands out.
    #[test]
    fn a_youtube_link_gives_up_the_video_it_names() {
        for (url, id) in [
            (
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
                Some("dQw4w9WgXcQ"),
            ),
            ("https://youtu.be/dQw4w9WgXcQ?si=abc", Some("dQw4w9WgXcQ")),
            (
                "https://m.youtube.com/watch?v=dQw4w9WgXcQ&list=PLx",
                Some("dQw4w9WgXcQ"),
            ),
            (
                "https://music.youtube.com/watch?v=dQw4w9WgXcQ",
                Some("dQw4w9WgXcQ"),
            ),
            (
                "https://www.youtube.com/shorts/aBcDeFgHiJk",
                Some("aBcDeFgHiJk"),
            ),
            ("https://www.youtube.com/playlist?list=PLx", None),
            ("https://www.youtube.com/embed/videoseries?list=PLx", None),
            ("https://vimeo.com/12345678", None),
            ("not a link", None),
        ] {
            assert_eq!(youtube_video_id(url).as_deref(), id, "{url}");
        }
    }

    #[test]
    fn ignores_non_progress_output() {
        assert!(parse_progress("[download] Destination: t.webm").is_none());
        assert!(parse_progress("").is_none());
        assert!(parse_progress("HPPROG|too|few").is_none());
    }
}
