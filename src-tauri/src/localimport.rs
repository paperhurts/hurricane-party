//! Local folder import.
//!
//! Point at a folder of music you already own; it becomes a **library root**
//! (D28) and its files become `media` rows with `source_id NULL`. This is the
//! first real exercise of two decisions that were made early specifically to
//! avoid a retrofit:
//!
//!   - **D28** — `media` stores `(root_id, relpath)`, never an absolute path.
//!     An external drive that reappears as a different letter must not orphan
//!     the library, and that case is exactly "the storm drive".
//!   - **D34** — `media` carries its own `title`/`uploader`/`duration_s`.
//!     A local file has no `sources` row to borrow them from, so without this
//!     the library browser could not render a row for it at all.
//!
//! Tags are read with `lofty` rather than ffprobe (D50): no fourth sidecar, and
//! no process spawn per file when scanning thousands.

use crate::db::{self, Db, DbError};
use crate::drives::{self, Presence};
use lofty::config::ParseOptions;
use lofty::file::{AudioFile, FileType, TaggedFileExt};
use lofty::prelude::ItemKey;
use lofty::probe::Probe;
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter, Manager};

/// Extensions worth scanning.
///
/// Audio and video both, as of D64. This was audio-only through v0.3 because
/// local video raised questions the milestone had not answered yet — where it
/// plays, what a thumbnail is. The playback question is now settled: D13's
/// decorated video window exists, and the library already routes a
/// `kind = 'video'` row to it. Leaving the scanner audio-only made a downloaded
/// video visible while the identical file found by a folder scan was not.
const AUDIO_EXTS: &[&str] = &[
    "mp3", "m4a", "aac", "flac", "ogg", "oga", "opus", "wav", "wma", "aiff", "aif", "alac",
];

/// Containers the video window can actually play. Deliberately not "anything
/// ffmpeg knows" — a row that opens a window and then fails is worse than a
/// file the library never claimed.
const VIDEO_EXTS: &[&str] = &["mp4", "m4v", "mkv", "webm", "mov", "avi"];

#[derive(Debug, Clone, Serialize)]
pub struct ScanReport {
    pub root: String,
    pub root_id: i64,
    pub found: usize,
    pub added: usize,
    pub updated: usize,
    pub skipped: usize,
    /// Rows under this root whose files are no longer on disk, counted after
    /// the scan. The scan itself never drops them; the user is offered to
    /// (#78, `library::prune`).
    pub missing: usize,
    /// Every media id this scan touched, inserted or already known, in walk
    /// order, so a caller can put the folder's tracks somewhere: the playlist
    /// window's ADD appends them to the list showing. Known tracks count too,
    /// because "add this folder to the playlist" does not stop meaning that
    /// once the library has seen the folder.
    pub ids: Vec<i64>,
}

/// `"audio"`, `"video"`, or `None` for a file the library should not claim.
///
/// The returned string is written straight into `media.kind`, so the two lists
/// and the column cannot drift apart.
pub(crate) fn kind_of(p: &Path) -> Option<&'static str> {
    if is_macs_own(p) {
        return None;
    }
    let ext = p.extension()?.to_str()?.to_ascii_lowercase();
    let kind = if AUDIO_EXTS.contains(&ext.as_str()) {
        "audio"
    } else if VIDEO_EXTS.contains(&ext.as_str()) {
        "video"
    } else {
        // Everything else, including the .part files a killed download leaves
        // behind (D26 keeps those on purpose) and the cover art next to a
        // track.
        return None;
    };
    // Nor what yt-dlp is still making, whatever its last extension is (D216).
    (!is_ytdlp_work_file(p)).then_some(kind)
}

/// How every file that `is_macs_own` tells begins: AppleDouble's number.
pub(crate) const APPLE_DOUBLE: [u8; 4] = [0x00, 0x05, 0x16, 0x07];

/// Whether this is the file a Mac writes beside each one on a drive that
/// cannot hold what it keeps about them (D265): `._Song [abc123].mp4`, four
/// kilobytes, on a stick as it is sold (exFAT). It has the whole name of the
/// real one after the `._`, so it was a track to a scan, and the finished
/// download to a lookup by `[id]`.
///
/// Told by how it begins and not by its name alone: yt-dlp keeps the dots of
/// a title like `._. when the power goes`, and that is a real file. Only a
/// file of such a name is opened for it. One that cannot be read is no track.
pub(crate) fn is_macs_own(p: &Path) -> bool {
    let named = p
        .file_name()
        .is_some_and(|name| name.as_encoded_bytes().starts_with(b"._"));
    named && {
        let mut head = [0; 4];
        let read = std::fs::File::open(p).and_then(|mut f| f.read_exact(&mut head));
        read.is_err() || head == APPLE_DOUBLE
    }
}

/// Whether this is a file yt-dlp is still making (D216): one stream of a
/// download, `Song [abc123].f137.mp4`, or the scratch it merges and tags
/// through, `Song [abc123].temp.mp4`.
///
/// A video download fetches the picture and the sound apart and merges them.
/// Until the merge each is a file of its own, named as the finished file
/// will be with `f` and the stream's format id put before the extension, and
/// with the stream's own extension: the sound of a merge to `.mp4` was a
/// `.webm`. The merge, and after it the tags, are written through the
/// finished file's name with `temp` there, and an audio download's tags are
/// too. A Cancel leaves all of it where it is (D83), since that is what
/// `--continue` carries on from (D26), and then no job answers for it.
/// Claimed by its last extension, each came into the library as a track: a
/// picture with no sound, half a merge. Asked here, where a scan and the
/// folder watch both ask what the library claims, the answer does not depend
/// on a job, which a click on a root never looked for.
///
/// The shape is tight, because a file a person owns should not go unclaimed
/// for looking like one. The `[id]` that closes a download's name (D49,
/// `pipeline::video_id_of`) stands directly before the tag, and the tag is
/// `temp`, or `f` and a format id that begins with a digit, as every one of
/// YouTube's does (`137`, `251-10`, `140-drc`), and holds only letters,
/// digits, `-` and `_`. The `temp` and the `f` are in yt-dlp's own lower
/// case; a format id's letters are taken in either. So
/// `Film [BluRay].fr.mkv`, `Clip [v2].final.mp4` and `notes.f137.mp4` are
/// claimed as they always were.
///
/// What it costs is a whole file under such a name, left out until it is
/// renamed. A person's own, named exactly as yt-dlp names one:
/// `Film [BluRay].temp.mkv`, `Race [2021].f1.mp4`, and `Clip[v2].temp.mp4`
/// too, since `video_id_of` does not ask for the space the template writes
/// before the bracket. And what a person's own yt-dlp left, whose name for a
/// file is the app's: the streams of a run that could not merge them (no
/// ffmpeg) and the streams `-k` keeps, `Song [abc123].f137.mp4`,
/// `Song [abc123].f140.m4a`. Those are whole, a picture with no sound and a
/// sound alone, but the name cannot tell them from a download cut short, and
/// a scan passes them without a word: they are in none of its counts.
///
/// Left as it was, and still claimed by its extension: a stream whose format
/// id begins with a letter, as one from another site can (the same binary
/// lists `aud-English` for a plain HLS playlist), or holds anything but
/// letters, digits, `-` and `_` (`1.5`, `800@2x`); one whose id
/// `video_id_of` does not take for an id; and the app's own conversion
/// scratch, `Song [abc123].part.mp3`, which a stop takes with it (D206).
///
/// Seen on the bundled binary (2026.08.19, 2026-12-22) with the video
/// download's own arguments and `-k`, on a local manifest by
/// `--enable-file-urls`: it wrote `Song [Song].f137.mp4` and
/// `Song [Song].f251-10.webm`, had ffmpeg merge them into
/// `Song [Song].temp.mp4`, and wrote the tags through that name again. With
/// the audio download's arguments the tags went through
/// `Song [Song].temp.webm`. From a manifest whose streams are named `1.5`
/// and `800@2x` it wrote `Odd [Odd].f1.5.mp4` and `Odd [Odd].f800@2x.webm`.
/// With no arguments of the app's and no ffmpeg where it was told to look,
/// it warned that the formats would not be merged and ended, without an
/// error, with the two streams as what it had made. A dry run on one public
/// YouTube video listed 24 formats, and every id began with a digit. No
/// download from YouTube was made for this; the stream names seen there are
/// the hand test's.
fn is_ytdlp_work_file(p: &Path) -> bool {
    let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    // `<name>.<tag>.<ext>`, where `<name>` is the finished file's name
    // without its extension. A stream's `<ext>` is its own.
    let Some((rest, ext)) = name.rsplit_once('.') else {
        return false;
    };
    let Some((whole, tag)) = rest.rsplit_once('.') else {
        return false;
    };
    let stream = tag.strip_prefix('f').is_some_and(|format| {
        format.starts_with(|c: char| c.is_ascii_digit())
            && format
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    });
    // Whether the name without its tag is a download's is asked the one way
    // it is asked anywhere.
    (tag == "temp" || stream)
        && crate::pipeline::video_id_of(Path::new(&format!("{whole}.{ext}"))).is_some()
}

/// What a file says of itself, learned without opening a subprocess. `None`
/// for what it does not say, which is not the same as saying it is nothing.
#[derive(Debug, Default)]
struct Tags {
    title: Option<String>,
    artist: Option<String>,
    duration_s: Option<f64>,
    bitrate_kbps: Option<u32>,
}

/// The title there is to go by when a file says none.
fn title_from_name(path: &Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str());
    stem.unwrap_or("Unknown").to_string()
}

/// A file that remembers whether the disk failed to give up a byte of it.
/// The tag reader reports that and a file it can make nothing of the same
/// way, and only the first is about the drive.
struct Heard<'a, R> {
    file: R,
    failed: &'a Cell<bool>,
}

impl<R: Read> Read for Heard<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let got = self.file.read(buf);
        if let Err(e) = &got {
            // Interrupted is asked again by whoever is reading.
            if e.kind() != io::ErrorKind::Interrupted {
                self.failed.set(true);
            }
        }
        got
    }
}

impl<R: Seek> Seek for Heard<'_, R> {
    // A seek that fails is the tag reader following a broken file's own
    // numbers somewhere there is nothing, not the disk.
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.file.seek(to)
    }
}

/// Read what a file says of itself.
///
/// A missing tag is normal, not an error: plenty of real libraries are full of
/// untagged rips, and a `.webm` is never read for any. What stands in for one
/// is `upsert`'s to say.
///
/// A file that cannot be opened, or that the disk stops giving up part way,
/// is an error: it has said nothing about its tags, and a row that already
/// has them keeps them (D218).
fn read_tags(path: &Path) -> io::Result<Tags> {
    tags_of(File::open(path)?, path)
}

fn tags_of(file: impl Read + Seek, path: &Path) -> io::Result<Tags> {
    let failed = Cell::new(false);
    let mut file = Heard {
        file,
        failed: &failed,
    };
    // By its extension, as `Probe::open` has it.
    let kind = FileType::from_path(path);
    let mut read = |options| {
        file.rewind()?;
        let mut probe = Probe::new(BufReader::new(&mut file)).options(options);
        if let Some(kind) = kind {
            probe = probe.set_file_type(kind);
        }
        probe.read()
    };
    let mut tagged = read(ParseOptions::new());
    // A film with no sound is refused for having no length of one to read
    // (D270), and its title with it. Asked for the tags alone, it gives them.
    if tagged.is_err() && kind == Some(FileType::Mp4) {
        tagged = read(ParseOptions::new().read_properties(false));
    }
    if failed.get() {
        return Err(io::Error::other("the disk would not read it"));
    }
    let Ok(tagged) = tagged else {
        return Ok(Tags::default());
    };

    let props = tagged.properties();
    let duration_s = Some(props.duration().as_secs_f64()).filter(|d| *d > 0.0);
    let bitrate_kbps = props.audio_bitrate();

    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
    // A blank one says nothing.
    let said = |key| {
        let text = tag?.get_string(key)?;
        (!text.trim().is_empty()).then(|| text.to_string())
    };
    let title = said(ItemKey::TrackTitle);
    let artist = said(ItemKey::TrackArtist).or_else(|| said(ItemKey::AlbumArtist));

    Ok(Tags {
        title,
        artist,
        duration_s,
        bitrate_kbps,
    })
}

/// Whether a folder is where a system keeps what was thrown away: Windows'
/// at the top of every drive, macOS's and freedesktop's on a stick that has
/// been to one (`.Trash-1000`, by the person's user number). A drive goes
/// between systems, so every one of them is known on every one.
fn is_bin(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    name.eq_ignore_ascii_case("$RECYCLE.BIN")
        || name == ".Trash"
        || name == ".Trashes"
        || name
            .strip_prefix(".Trash-")
            .is_some_and(|uid| !uid.is_empty() && uid.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether a path below a root is a bin, or in one (D218). What a person
/// threw away is not in their library: a root at the top of a drive took it
/// all in, under the names the bin gives files (`$RABC123.mp3`).
pub fn in_bin(rel: &Path) -> bool {
    rel.components().any(|c| is_bin(c.as_os_str()))
}

/// Whether the way from `root` down to `rel` goes through a link: a symlink,
/// or on Windows a junction (D227), and see `is_link`.
///
/// What is behind one is not in the library. A scan goes into none, since
/// one can lead back to where it lies, and a file has one place: taken in
/// under a second name it is two tracks, and deleting the one deletes the
/// other. The root itself may be a link. It is the folder a person chose.
pub fn through_link(root: &Path, rel: &Path) -> bool {
    let mut at = root.to_path_buf();
    rel.components().any(|part| {
        at.push(part);
        std::fs::symlink_metadata(&at).is_ok_and(|m| is_link(m.file_type(), &at))
    })
}

/// Whether something in a folder is a link to another place, by its type and
/// its path. A disk mounted on a folder has the type of one on Windows, and
/// is none where the disk has no letter: what is on it is nowhere else. With
/// a letter that is where it is, and the folder is one more way to it (D228).
///
/// Only such a folder is followed to be asked, never a link: that can lead to
/// a server that has gone.
pub fn is_link(kind: std::fs::FileType, path: &Path) -> bool {
    let on_a_disk = |to: PathBuf| to.to_string_lossy().starts_with(r"\\?\Volume{");
    let mounted = || std::fs::read_link(path).is_ok_and(on_a_disk) && at_its_own_path(path);
    kind.is_symlink() && !mounted()
}

/// Whether a folder is where its path says, by way of no link of its own.
pub(crate) fn at_its_own_path(path: &Path) -> bool {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return false;
    };
    match (path.canonicalize(), dir.canonicalize()) {
        (Ok(real), Ok(dir)) => real == dir.join(name),
        _ => false,
    }
}

/// Every file under `dir` the library claims, in walk order: what a scan of a
/// root walks, and what the watcher walks when a folder inside one changes
/// (#111). A bin below it is not walked into, nor a link; `dir` itself is
/// taken as asked for, whatever it is, so the watcher asks `in_bin` and
/// `through_link` before it comes here.
pub fn media_files(dir: &Path) -> impl Iterator<Item = walkdir::DirEntry> {
    walkdir::WalkDir::new(dir)
        .follow_links(false) // a symlink loop would walk forever
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !is_bin(e.file_name()))
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file() && kind_of(e.path()).is_some())
}

/// Whether the library claims this path as a file at all.
pub fn claims(path: &Path) -> bool {
    kind_of(path).is_some() && path.is_file()
}

/// A file read and ready to become a row. A scan and the watcher both make
/// one, so a file dropped in and found by the watcher is the row a click on
/// its root would have made.
pub struct Found {
    relpath: String,
    kind: &'static str,
    /// `None` when the file would not be read, which says nothing about it.
    tags: Option<Tags>,
    container: Option<String>,
    filesize: Option<i64>,
    /// The other names the library has for this very file (`other_names`).
    pub known_as: Vec<String>,
}

impl Found {
    /// Read a file under `root`: `None` for a file the library does not
    /// claim, one that is not under `root`, or one that has gone since it was
    /// found.
    pub fn read(root: &Path, path: &Path, filesize: Option<i64>) -> Option<Found> {
        let kind = kind_of(path)?;
        let relpath = path.strip_prefix(root).ok()?.to_string_lossy().to_string();
        let tags = match read_tags(path) {
            Ok(tags) => Some(tags),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
            Err(e) => {
                eprintln!("couldn't read {}: {e}", path.display());
                None
            }
        };
        Some(Found {
            relpath,
            kind,
            tags,
            container: path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_string),
            filesize,
            known_as: Vec::new(),
        })
    }
}

/// What the library calls a root's files, each by its letters alone, to find
/// one that it has under other capitals.
pub type Names = HashMap<String, Vec<String>>;

/// A path by its letters alone: in small ones, and an accent as a letter of
/// its own after the one it is on. A Mac takes both ways of writing one for
/// the same name, and a stick there lists the other than it was given (D272).
pub fn letters(rel: &str) -> String {
    let apart = icu_normalizer::DecomposingNormalizerBorrowed::new_nfd();
    apart.normalize(rel).to_lowercase()
}

fn by_letters(relpaths: impl Iterator<Item = String>) -> Names {
    let mut names = Names::new();
    for rel in relpaths {
        names.entry(letters(&rel)).or_default().push(rel);
    }
    names
}

/// What the library calls the files under a root whose `letters` are `these`.
pub fn names_of(
    conn: &Connection,
    root_id: i64,
    these: &HashSet<String>,
) -> Result<Names, DbError> {
    if these.is_empty() {
        return Ok(Names::new());
    }
    let mut st = conn.prepare("SELECT relpath FROM media WHERE root_id = ?1")?;
    let rows = st.query_map([root_id], |r| r.get::<_, String>(0))?;
    let mut names = by_letters(rows.filter_map(|r| r.ok()));
    names.retain(|by, _| these.contains(by));
    Ok(names)
}

/// The other names the library has for the file that is at `rel` under `root`.
///
/// Invariant (D228): one file is one track. Windows, and a stick formatted
/// for it on any system, take `Song.mp3` and `song.mp3` for one file, and a
/// row is found by its path letter by letter. So a file or a folder renamed
/// by its capitals alone came in a second time, its old name still opening
/// it, and deleting either track's file took the other's. Two files that
/// differ in capitals, where a system has such, are two still: the disk is
/// asked, so not with the database held (D218).
pub fn other_names(root: &Path, rel: &str, names: &Names) -> Vec<String> {
    let Some(all) = names.get(&letters(rel)) else {
        return Vec::new();
    };
    let here = root.join(rel);
    let platform = crate::platform::platform();
    let others = all.iter().filter(|other| *other != rel);
    others
        .filter(|other| platform.same_file(&root.join(other), &here))
        .cloned()
        .collect()
}

/// Where the file's name is all that is new, what its row says stays: the
/// same bytes in other capitals keep the title, the artist and the length
/// they have, which for a download are its site's (D137, D228). A title that
/// was the file's name is the new name now. This is for the watch, which
/// reads no file again that has the size it had. A click on the folder does,
/// whatever a file is called.
pub fn only_renamed(conn: &Connection, root_id: i64, f: &mut Found) -> Result<(), DbError> {
    // Of the row that will be left, the oldest of them (`respell`): its size,
    // and whether its title is only what the file was called.
    let mut left: Option<(i64, Option<i64>, bool)> = None;
    for old in &f.known_as {
        let row = conn
            .query_row(
                "SELECT id, filesize, title FROM media WHERE root_id = ?1 AND relpath = ?2",
                rusqlite::params![root_id, old],
                |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?)),
            )
            .optional()?;
        if let Some((id, size, title)) = row {
            if left.is_none_or(|(oldest, ..)| id < oldest) {
                left = Some((id, size, title == title_from_name(Path::new(old))));
            }
        }
    }
    if left.is_some_and(|(_, size, by_name)| !by_name && size.is_some() && size == f.filesize) {
        f.tags = None;
    }
    Ok(())
}

/// Call a file by the name the disk has for it now, where the library has it
/// as `old` (D228). Two rows for it become the one that was here first, with
/// both rows' places in playlists. Says whether there was a row to rename.
fn respell(conn: &Connection, root_id: i64, old: &str, new: &str) -> Result<bool, DbError> {
    let row = |rel: &str| {
        conn.query_row(
            "SELECT id FROM media WHERE root_id = ?1 AND relpath = ?2",
            rusqlite::params![root_id, rel],
            |r| r.get::<_, i64>(0),
        )
        .optional()
    };
    let Some(mut id) = row(old)? else {
        return Ok(false);
    };
    if let Some(twin) = row(new)? {
        db::fold_media(conn, id.max(twin), id.min(twin))?;
        id = id.min(twin);
    }
    conn.execute(
        "UPDATE media SET relpath = ?2 WHERE id = ?1",
        rusqlite::params![id, new],
    )?;
    Ok(true)
}

/// The library's own name for a folder (D228), for whoever is about to make
/// it a root or send downloads to it.
///
/// Invariant: one folder is one root. A root is known by its path letter by
/// letter, and `d:\music`, `D:\Music`, a junction to it and a mapped drive's
/// letter are one folder. Chosen for downloads as one and added as another,
/// it was two roots, and every file in it two tracks. So a folder that is a
/// root keeps that root's name, and so does one that downloads go to, or are
/// still to go to, before the first has made it a root. Any other gets the
/// name the disk gives it. `out` says of a root that it is not there, and
/// one that is not is not asked.
///
/// It asks the disk, so it is called off the windows' thread and lets the
/// database go first (D218).
pub fn name_of_folder(
    db: &Db,
    given: &Path,
    out: impl Fn(&str) -> bool,
) -> Result<String, DbError> {
    let given = db::plain_path(&given.to_string_lossy());
    let known = {
        let conn = db.0.lock().unwrap();
        let of = |sql: &str| -> Result<Vec<String>, DbError> {
            let mut st = conn.prepare(sql)?;
            let rows = st.query_map([], |r| r.get::<_, String>(0))?;
            Ok(rows.filter_map(|r| r.ok()).collect())
        };
        let chosen = db::get_setting(&conn, crate::pipeline::DOWNLOAD_DIR_SETTING);
        let mut downloads: Vec<String> = chosen.into_iter().filter(|p| !p.is_empty()).collect();
        downloads.extend(of("SELECT DISTINCT download_root FROM jobs
                              WHERE status != 'done' AND download_root IS NOT NULL")?);
        [of("SELECT path FROM library_roots")?, downloads]
    };
    let platform = crate::platform::platform();
    for names in known {
        if names.contains(&given) {
            return Ok(given);
        }
        let same =
            |name: &String| !out(name) && platform.same_file(Path::new(name), Path::new(&given));
        if let Some(name) = names.into_iter().find(same) {
            return Ok(name);
        }
    }
    let real = Path::new(&given)
        .canonicalize()
        .map_err(|e| DbError::Io(format!("can't read {given}: {e}")))?;
    // Plain, not verbatim (`\\?\C:\...`): a root is one row per string (#78).
    Ok(db::plain_path(&real.to_string_lossy()))
}

/// How a scan and a look read a file: `Found::read`, or what a test puts in
/// its place to see to things while one is being read.
pub type Reads<'a> = dyn Fn(&Path, &Path, Option<i64>) -> Option<Found> + 'a;

/// How many files are read, or written, before the other is done. The
/// database is held for one batch of writes at a time (D218).
pub const BATCH: usize = 200;

/// What the library has at a path: a row, a removal the person asked for
/// (D213), or nothing. The removal is only looked for where there is no row,
/// so whatever writes a row brings a track back without knowing it is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Had {
    Row { id: i64, filesize: Option<i64> },
    Removed { filesize: i64 },
    Nothing,
}

/// What the library has at `(root_id, relpath)`.
pub fn had(conn: &Connection, root_id: i64, relpath: &str) -> Result<Had, DbError> {
    let row = conn
        .prepare_cached("SELECT id, filesize FROM media WHERE root_id = ?1 AND relpath = ?2")?
        .query_row(rusqlite::params![root_id, relpath], |r| {
            Ok(Had::Row {
                id: r.get(0)?,
                filesize: r.get(1)?,
            })
        })
        .optional()?;
    Ok(match row {
        Some(row) => row,
        None => match crate::library::removed_size(conn, root_id, relpath)? {
            Some(filesize) => Had::Removed { filesize },
            None => Had::Nothing,
        },
    })
}

/// The root at `path`, by the id it has now. Asked again at every write: a
/// root whose drive came back under another letter takes in the one added by
/// hand at that letter (`drives::follow`), and a scan of it goes on into the
/// root that is left. `None` when no root is there any more.
pub fn root_at(conn: &Connection, path: &Path) -> Result<Option<i64>, DbError> {
    Ok(conn
        .query_row(
            "SELECT id FROM library_roots WHERE path = ?1",
            [path.to_string_lossy()],
            |r| r.get(0),
        )
        .optional()?)
}

/// What became of a file that was read.
#[derive(Debug, PartialEq, Eq)]
pub enum Put {
    Added(i64),
    Updated(i64),
    /// The row was left as it is.
    Kept(i64),
    /// There is no row, and none was made.
    LeftOut,
}

/// Write what was read of a file, if the library still has for it what it
/// had `before` the reading (D218).
///
/// A file is read with the database let go, and a person or a download may
/// have got to it first. A track removed meanwhile stays out: the removal is
/// the later word (D213). A row written meanwhile keeps what it says, as a
/// download's title and artist, and the file is as good as found.
///
/// And a file that would not be read has nothing to say to a row that is
/// already there. With no row it goes in by its name, as it always has.
///
/// A file the library has under other capitals gets no row of its own: the
/// one it has takes the name the disk has now (D228), and that is a change to
/// it, whatever is left as it was. Where that one was removed while the file
/// was read, the file stays out with it.
pub fn put(conn: &Connection, root_id: i64, f: &Found, before: &Had) -> Result<Put, DbError> {
    let mut respelled = false;
    for old in &f.known_as {
        respelled |= respell(conn, root_id, old, &f.relpath)?;
    }
    let now = had(conn, root_id, &f.relpath)?;
    if !respelled && !f.known_as.is_empty() && now == Had::Nothing {
        return Ok(Put::LeftOut);
    }
    let changed = !respelled && now != *before;
    Ok(match now {
        Had::Row { id, .. } if respelled && f.tags.is_none() => Put::Updated(id),
        Had::Row { id, .. } if changed || f.tags.is_none() => Put::Kept(id),
        _ if changed => Put::LeftOut,
        _ => match upsert(conn, root_id, f)? {
            (id, true) => Put::Added(id),
            (id, false) => Put::Updated(id),
        },
    })
}

/// Write a file's row, upserted on `(root_id, relpath)` (D28). Returns its id
/// and whether it is new.
///
/// A file that says nothing of itself goes in by its name. It has nothing to
/// say to a row it already has either, when it is the file that row was made
/// from, which its size tells: the title, the artist and the length there are
/// its site's, and stay (D236). Another file by then, it is read as a new one.
fn upsert(conn: &Connection, root_id: i64, f: &Found) -> Result<(i64, bool), DbError> {
    let silent = Tags::default();
    let says = f.tags.as_ref().unwrap_or(&silent);
    let by_name = title_from_name(Path::new(&f.relpath));
    // Ask first, because the counts are reported to the user and an UPSERT
    // cannot tell them apart: SQLite reports one changed row whether the
    // conflict clause inserted or updated, so counting `execute`'s return
    // called every re-scan a fresh import. One indexed lookup per file is a
    // cheap price for a message that is true.
    let row = conn
        .query_row(
            "SELECT id, title, uploader, duration_s, filesize FROM media
              WHERE root_id = ?1 AND relpath = ?2",
            rusqlite::params![root_id, f.relpath],
            |r| {
                let was = Tags {
                    title: r.get(1)?,
                    artist: r.get(2)?,
                    duration_s: r.get(3)?,
                    bitrate_kbps: None,
                };
                Ok((r.get::<_, i64>(0)?, was, r.get::<_, Option<i64>>(4)?))
            },
        )
        .optional()?;
    let existing = row.as_ref().map(|(id, ..)| *id);
    let was = row
        .filter(|(_, _, size)| size.is_some() && *size == f.filesize)
        .map(|(_, was, _)| was)
        .unwrap_or_default();
    // A title that was only the file's name is the name it has now (D228).
    let was_title = was
        .title
        .filter(|t| t.to_lowercase() != by_name.to_lowercase());
    // A file that gives a title and no artist has none.
    let was_artist = was.artist.filter(|_| says.title.is_none());
    let title = says.title.clone().or(was_title).unwrap_or(by_name);
    let artist = says.artist.clone().or(was_artist);
    let duration_s = says.duration_s.or(was.duration_s);

    // D28: (root_id, relpath), never the absolute path.
    conn.execute(
        "INSERT INTO media (source_id, root_id, relpath, kind, title, uploader,
                            duration_s, container, bitrate_kbps, filesize, added_at)
         VALUES (NULL, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(root_id, relpath) DO UPDATE SET
            kind = excluded.kind, title = excluded.title,
            uploader = excluded.uploader, duration_s = excluded.duration_s,
            filesize = excluded.filesize",
        rusqlite::params![
            root_id,
            f.relpath,
            f.kind,
            title,
            artist,
            duration_s,
            f.container,
            says.bitrate_kbps,
            f.filesize,
            db::now(),
        ],
    )?;
    Ok(match existing {
        Some(id) => (id, false),
        // Read only on a real insert: after the UPDATE arm of the upsert,
        // last_insert_rowid still names whatever was inserted last, which is
        // why the known id comes from the lookup above.
        None => (conn.last_insert_rowid(), true),
    })
}

/// Register a folder as a library root and pull everything in it into `media`.
///
/// Re-scanning an already-known root is safe and expected — it's how you pick
/// up files added since. Rows are upserted on `(root_id, relpath)`.
pub fn scan_root(app: &AppHandle, root: &Path, label: &str) -> Result<ScanReport, DbError> {
    // A folder that is not there at all is most often a drive that is out
    // (D143), and the OS's words for it ("the system cannot find the path
    // specified") send a person looking for the wrong thing. Asked first and
    // as the root it was given as, so a root the library still shows as there
    // is shown as it is when this fails, and a server that has gone is waited
    // for once. The drive is not brought into the question: the person has
    // just pointed at it.
    let there = |path: &str| {
        if drives::check(app, path, None) {
            return Ok(());
        }
        Err(DbError::Io(format!(
            "{path} is not there. If it is on a drive, plug the drive in and it comes back."
        )))
    };
    let given = db::plain_path(&root.to_string_lossy());
    there(&given)?;
    let db = app.state::<Db>();
    let presence = app.state::<Presence>();
    let path = name_of_folder(&db, Path::new(&given), |root| presence.out(root))?;
    let root = PathBuf::from(&path);

    // The asset protocol scope is declared statically in tauri.conf.json and
    // only covers app data. A folder the user just picked is outside it, so the
    // webview could not load the file for playback without this.
    there(&path)?;

    drives::drop_wrong_mark(&db, &path)?;
    {
        let conn = db.0.lock().unwrap();
        db::ensure_root(&conn, label, &path)?;
    }

    let report = scan(&db, &root, &Found::read);
    // Said however it ended: a scan that stopped part way has kept what it
    // found up to there.
    let _ = app.emit("library-changed", ());
    report
}

/// Walk a root and bring the library up to date with it.
///
/// The database is held to read what the library has under the root, once, and
/// then for each batch of writes; never while the folder is walked or a file
/// is read (D218). It used to be held from the first file to the last, and a
/// big folder on a slow drive stopped every window for as long as it took.
///
/// What the library had is read before the walk and not batch by batch, so a
/// track removed at any time during the scan stays out. One removed before it
/// comes back, which is what a click on a root is for (D83, D95), and so does
/// one removed under another root this one is folded into on the way.
fn scan(db: &Db, root: &Path, read: &Reads) -> Result<ScanReport, DbError> {
    let gone = || DbError::Io(format!("{} is not in the library any more", root.display()));
    let (root_id, mut before) = {
        let conn = db.0.lock().unwrap();
        let root_id = root_at(&conn, root)?.ok_or_else(gone)?;
        (root_id, had_under(&conn, root_id)?)
    };
    let rows = before
        .iter()
        .filter(|(_, had)| matches!(had, Had::Row { .. }));
    let names = by_letters(rows.map(|(rel, _)| rel.clone()));
    let mut report = ScanReport {
        root: root.to_string_lossy().to_string(),
        root_id,
        found: 0,
        added: 0,
        updated: 0,
        skipped: 0,
        missing: 0,
        ids: Vec::new(),
    };

    let mut files = media_files(root).peekable();
    while files.peek().is_some() {
        let mut batch = Vec::with_capacity(BATCH);
        for entry in files.by_ref().take(BATCH) {
            report.found += 1;
            let filesize = entry.metadata().map(|m| m.len() as i64).ok();
            match read(root, entry.path(), filesize) {
                Some(mut found) => {
                    found.known_as = other_names(root, &found.relpath, &names);
                    batch.push(found);
                }
                None => report.skipped += 1,
            }
        }
        let mut conn = db.0.lock().unwrap();
        let tx = conn.transaction()?;
        let root_id = root_at(&tx, root)?.ok_or_else(gone)?;
        if root_id != report.root_id {
            // The watcher folded this root into one whose drive had come
            // back (D143). What was removed under that one was removed before
            // this click. What has gone from this one since is in `before` as
            // the row it was, and is left at that.
            for (relpath, removed) in removed_under(&tx, root_id)? {
                before.entry(relpath).or_insert(removed);
            }
            report.root_id = root_id;
        }
        for found in &batch {
            let had = before.get(&found.relpath).unwrap_or(&Had::Nothing);
            match put(&tx, report.root_id, found, had)? {
                Put::Added(id) => {
                    report.added += 1;
                    report.ids.push(id);
                }
                // A row left as it is was known already, like one read again.
                Put::Updated(id) | Put::Kept(id) => {
                    report.updated += 1;
                    report.ids.push(id);
                }
                Put::LeftOut => report.skipped += 1,
            }
        }
        tx.commit()?;
    }

    // Counted after the writes, so a file the walk just found is never in
    // the count and a row it did not find is. A root that is not there
    // reports nothing (D28): unplugged is not missing.
    report.missing = crate::library::missing(db, report.root_id)?.len();
    // A click on a root is where a person is sent for what the watch did not
    // hear (D137), so a removal under this root whose file has gone is
    // forgotten here as well as at a look (D213).
    crate::library::forget_gone(db, report.root_id)?;
    Ok(report)
}

/// The removals on record under a root (D213), by relpath.
fn removed_under(conn: &Connection, root_id: i64) -> Result<HashMap<String, Had>, DbError> {
    let mut st = conn.prepare("SELECT relpath, filesize FROM removed WHERE root_id = ?1")?;
    let removed = st.query_map([root_id], |r| {
        Ok((
            r.get(0)?,
            Had::Removed {
                filesize: r.get(1)?,
            },
        ))
    })?;
    Ok(removed.filter_map(|r| r.ok()).collect())
}

/// What the library has under a root, by relpath. A path that is not in it
/// has nothing.
fn had_under(conn: &Connection, root_id: i64) -> Result<HashMap<String, Had>, DbError> {
    // The rows last: a row outranks a removal at its path (`had`).
    let mut out = removed_under(conn, root_id)?;
    let mut st = conn.prepare("SELECT relpath, id, filesize FROM media WHERE root_id = ?1")?;
    let rows = st.query_map([root_id], |r| {
        Ok((
            r.get(0)?,
            Had::Row {
                id: r.get(1)?,
                filesize: r.get(2)?,
            },
        ))
    })?;
    out.extend(rows.filter_map(|r| r.ok()));
    Ok(out)
}

/// Extend the runtime asset scope to a library root so its files can play.
///
/// For `drives::check`, which has just found the root there: granting one
/// that is not would hold up every file the scope is asked about meanwhile,
/// and would not work. A root the scope already allows is left at that, since
/// this runs whenever a root answers.
pub fn allow_root(app: &AppHandle, root: &Path) {
    let scope = app.asset_protocol_scope();
    if scope.is_allowed(root) {
        return;
    }
    if let Err(e) = scope.allow_directory(root, true) {
        eprintln!("couldn't grant asset access to {}: {e}", root.display());
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Root {
    pub id: i64,
    pub label: String,
    pub path: String,
    pub count: i64,
    /// What its rows take on disk, in bytes (#162): the roots list's third
    /// column. Counted from the rows, so an unplugged drive keeps its figure.
    pub bytes: i64,
    /// False when the drive isn't plugged in. The storm-drive case (D28) is a
    /// missing root, not a broken library.
    pub present: bool,
}

/// Every root, for the library window. Whether each is there is what it last
/// answered (D218): this is asked on the thread that draws the windows.
pub fn list_roots(conn: &Connection, presence: &Presence) -> Result<Vec<Root>, DbError> {
    let mut st = conn.prepare(
        "SELECT r.id, r.label, r.path,
                (SELECT COUNT(*) FROM media m WHERE m.root_id = r.id) AS count,
                (SELECT COALESCE(SUM(filesize), 0) FROM media m
                  WHERE m.root_id = r.id AND filesize > 0) AS bytes
         FROM library_roots r ORDER BY r.id",
    )?;
    let rows = st.query_map([], |r| {
        let path: String = r.get("path")?;
        Ok(Root {
            id: r.get("id")?,
            label: r.get("label")?,
            present: presence.there(&path),
            path,
            count: r.get("count")?,
            bytes: r.get("bytes")?,
        })
    })?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_and_video_are_both_claimed_and_nothing_else_is() {
        // D64. The playback question that kept video out of here is settled --
        // the row routes to D13's video window -- so a folder scan now finds
        // the same file the download pipeline would have.
        assert_eq!(kind_of(Path::new("a/b/track.mp3")), Some("audio"));
        assert_eq!(kind_of(Path::new("a/b/track.FLAC")), Some("audio"));
        assert_eq!(kind_of(Path::new("a/b/clip.mp4")), Some("video"));
        assert_eq!(kind_of(Path::new("a/b/clip.MKV")), Some("video"));

        // Not claimed: cover art, and the .part files a killed download leaves
        // behind on purpose (D26). Claiming either would put a row in the
        // library that cannot be played.
        assert_eq!(kind_of(Path::new("a/b/cover.jpg")), None);
        assert_eq!(kind_of(Path::new("a/b/track.mp3.part")), None);
        assert_eq!(kind_of(Path::new("a/b/notes.txt")), None);
        assert_eq!(kind_of(Path::new("a/b/no-extension")), None);
    }

    /// D265: the file a Mac writes beside each one on a stick has the whole
    /// name of the real one. Nor is it a track on the machine the stick goes
    /// to next. A name that only begins with a dot, or has `._` inside, is one.
    #[test]
    fn what_a_mac_writes_beside_a_track_is_not_a_track() {
        assert_eq!(kind_of(Path::new("a/._Song [abc123].mp3")), None);
        assert_eq!(kind_of(Path::new("a/._clip.mp4")), None);
        assert_eq!(kind_of(Path::new("a/.5 mm.mp3")), Some("audio"));
        assert_eq!(kind_of(Path::new("a/Vol._2.mp3")), Some("audio"));
        assert_eq!(kind_of(Path::new("._a/track.mp3")), Some("audio"));

        let dir = std::env::temp_dir().join("hp-d265-scan");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("track.mp3"), b"x").unwrap();
        std::fs::write(dir.join("._track.mp3"), APPLE_DOUBLE).unwrap();
        // A title may begin so too, and then it is a track.
        std::fs::write(dir.join("._. (live).mp3"), b"ID3 and more").unwrap();
        let mut found: Vec<_> = media_files(&dir)
            .map(|e| e.file_name().to_owned())
            .collect();
        found.sort();
        assert_eq!(found, ["._. (live).mp3", "track.mp3"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D216: what yt-dlp is still making is not a track. The shapes are the
    /// bundled binary's own (see `is_ytdlp_work_file`), under made-up
    /// titles; the format ids are ones seen on YouTube, in the hand test or
    /// on a dry run, but for `137_x` and `140-DRC`, which are made up.
    #[test]
    fn what_yt_dlp_is_still_making_is_not_claimed() {
        for name in [
            // A video download's streams, the picture and the sound.
            "Song [abc123].f137.mp4",
            "Song [abc123].f251.webm",
            "Song [abc123].f251-10.webm",
            "Song [abc123].f140-drc.m4a",
            "Song [abc123].f395.mp4",
            // The merge and the tags, and an audio download's tags.
            "Song [abc123].temp.mp4",
            "Song [abc123].temp.webm",
            "Song [abc123].temp.m4a",
            // An id as YouTube writes one, and a title with brackets of its
            // own (`pipeline::video_id_of`'s cases).
            "Song - Live [dQw4w9WgXcQ].f399.mp4",
            "A [b] [x_Y-9].temp.mkv",
            // A title with dots of its own: the tag is the last piece before
            // the extension, wherever else a dot stands.
            "Mr. Song feat. Guest [abc123].f137.mp4",
            "Vol. 2 [abc123].temp.mp4",
            // `_` in a format id, which the rule lets through.
            "Song [abc123].f137_x.mp4",
            // A format id's letters are taken in either case: only `temp`
            // and the `f` are held to yt-dlp's lower case.
            "Song [abc123].f140-DRC.m4a",
            // The extension is compared as it always was.
            "Song [abc123].f137.MP4",
            // What the rule costs: a person's own file, named exactly as
            // yt-dlp names one, is left out until it is renamed. The space
            // the template writes before the bracket is not asked for.
            "Film [BluRay].temp.mkv",
            "Race [2021].f1.mp4",
            "Clip[v2].temp.mp4",
            // And the streams a person's own yt-dlp left, with no ffmpeg to
            // merge them or with `-k`: whole files, named like any stream.
            // The last two are what the bundled binary wrote from a local
            // manifest, where the id was the title.
            "Song [abc123].f140.m4a",
            "Song [Song].f137.mp4",
            "Song [Song].f251-10.webm",
        ] {
            assert!(is_ytdlp_work_file(Path::new(name)), "{name}");
            let below = Path::new("root").join("youtube").join(name);
            assert_eq!(kind_of(&below), None, "{name}");
        }
    }

    /// D216 fails open: a file a person owns is claimed exactly as before,
    /// however much its name looks like one of yt-dlp's.
    #[test]
    fn a_persons_file_that_looks_like_yt_dlps_is_claimed_as_before() {
        for (name, kind) in [
            // A language, a cut, a guest: a word after a bracket is not a
            // format id, which begins with a digit.
            ("Film [BluRay].fr.mkv", "video"),
            ("Film [1080p].french.mkv", "video"),
            ("Clip [v2].final.mp4", "video"),
            ("Song [Live].feat.mp3", "audio"),
            // No tag at all: a year, and a finished download.
            ("Race [2021].mp4", "video"),
            ("Song [abc123].mp3", "audio"),
            ("Song [abc123].mp4", "video"),
            // No id, and an id that does not stand directly before the tag.
            ("notes.f137.mp4", "video"),
            ("notes.temp.mp4", "video"),
            ("Song [abc123] f137.mp4", "video"),
            ("Song [abc123] live.f137.mp4", "video"),
            ("Song [abc123] (1).temp.mp4", "video"),
            ("Song (abc123).f137.mp4", "video"),
            // Not an id as a download's name carries one.
            ("Song [abc 123].f137.mp4", "video"),
            ("Song [].temp.mp4", "video"),
            // Not yt-dlp's spelling of the tag.
            ("Song [abc123].F137.mp4", "video"),
            ("Song [abc123].TEMP.mp4", "video"),
            ("Song [abc123].f.mp4", "video"),
            ("Song [abc123].f137 copy.mp4", "video"),
            ("Song [abc123].temp2.mp4", "video"),
            ("Song [abc123].tmp.mp4", "video"),
            // The tag alone is a name like any other.
            ("f137.mp4", "video"),
            ("temp.mp3", "audio"),
            // Left as it was: a format id that begins with a letter, or holds
            // anything but letters, digits, `-` and `_`, and the app's own
            // conversion scratch (D206).
            ("Song [abc123].faud-English.mp4", "video"),
            ("Song [abc123].f1.5.mp4", "video"),
            ("Song [abc123].f800@2x.webm", "video"),
            ("Song [abc123].part.mp3", "audio"),
        ] {
            assert!(!is_ytdlp_work_file(Path::new(name)), "{name}");
            let below = Path::new("root").join("youtube").join(name);
            assert_eq!(kind_of(&below), Some(kind), "{name}");
        }
    }

    /// D216 for a click on a root, which asks about no job: the walk a scan
    /// and the watch share, the watch's question about one path, and the
    /// read that makes a row all leave a download's halves and scratch
    /// alone, and take the whole files beside them. Nothing is deleted.
    #[test]
    fn a_walk_leaves_what_yt_dlp_is_still_making_where_it_is() {
        let root = std::env::temp_dir().join("hp-walk-halves-test");
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("youtube");
        std::fs::create_dir_all(&dir).unwrap();
        let making = [
            "Song [abc123].f137.mp4",
            "Song [abc123].f251.webm.part",
            "Clip [def456].f399.mp4",
            "Clip [def456].f251-10.webm",
            "Clip [def456].temp.mp4",
        ];
        let whole = ["Film [BluRay].fr.mkv", "Whole [ghi789].mp4"];
        for name in making.iter().chain(&whole) {
            std::fs::write(dir.join(name), b"x").unwrap();
        }

        let mut walked: Vec<String> = media_files(&root)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        walked.sort();
        assert_eq!(walked, whole);

        for name in making {
            let path = dir.join(name);
            assert!(!claims(&path), "{name}");
            assert!(Found::read(&root, &path, Some(1)).is_none(), "{name}");
            assert!(path.is_file(), "{name} is still on disk");
        }
        for name in whole {
            let path = dir.join(name);
            assert!(claims(&path), "{name}");
            assert!(Found::read(&root, &path, Some(1)).is_some(), "{name}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_two_extension_lists_do_not_overlap() {
        // m4a is audio and m4v is video, which is exactly the kind of pair that
        // ends up in both lists. An overlap would make kind_of depend on which
        // list is checked first.
        for e in AUDIO_EXTS {
            assert!(!VIDEO_EXTS.contains(e), "{e} is in both lists");
        }
    }

    /// An untagged file is ordinary, not an error — plenty of real libraries
    /// are full of them. The filename has to carry the title so the row is
    /// still usable in the browser.
    #[test]
    fn untagged_file_falls_back_to_its_filename() {
        let tmp = std::env::temp_dir().join("hp-tags-test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let f = tmp.join("Some Old Rip.mp3");
        std::fs::write(&f, b"not really an mp3").unwrap();

        let t = read_tags(&f).unwrap();
        let row = t.title.unwrap_or_else(|| title_from_name(&f));
        assert_eq!(row, "Some Old Rip");
        assert!(t.artist.is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A film with no sound has a title like any other (D270). It was refused
    /// with the length of a sound it does not have, and went by its name.
    #[test]
    fn a_film_with_no_sound_keeps_its_title() {
        let film = crate::mp4::tests::mp4(&[b"vide"], "Beach");
        let says = tags_of(io::Cursor::new(film.clone()), Path::new("clip-1.mp4")).unwrap();
        assert_eq!(says.title.as_deref(), Some("Beach"));
        assert!(says.duration_s.is_none() && says.bitrate_kbps.is_none());
        // A drive that goes at any point on the way is still told from a film
        // with no title, the second asking included (D218).
        let mut answers: Vec<_> = (0..200_000)
            .step_by(499)
            .map(|left| {
                let film = Stops {
                    file: io::Cursor::new(film.clone()),
                    left,
                };
                tags_of(film, Path::new("clip-1.mp4"))
                    .ok()
                    .map(|says| says.title)
            })
            .collect();
        answers.dedup();
        assert_eq!(answers, [None, Some(Some("Beach".to_string()))]);
    }

    /// A file on a drive that gives up `left` bytes in all and then none.
    struct Stops {
        file: io::Cursor<Vec<u8>>,
        left: usize,
    }
    impl Read for Stops {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.left == 0 {
                return Err(io::Error::other("the device is not ready"));
            }
            let most = buf.len().min(self.left);
            let got = self.file.read(&mut buf[..most])?;
            self.left -= got;
            Ok(got)
        }
    }
    impl Seek for Stops {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.file.seek(to)
        }
    }

    /// A file the disk stops giving up part way. The stand-in answers as a
    /// drive pulled mid-read does: some bytes, and then an error.
    struct Pulled(io::Cursor<Vec<u8>>);
    impl Read for Pulled {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.0.read(buf)? {
                0 if !buf.is_empty() => Err(io::Error::other("the device is not ready")),
                n => Ok(n),
            }
        }
    }
    impl Seek for Pulled {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.0.seek(to)
        }
    }

    /// D218: "could not be read" is not "has no tags". A file that would not
    /// open, or that the disk stopped giving up, is an error; one read to its
    /// end that says nothing is an answer, and goes by its name.
    #[test]
    fn a_file_that_would_not_be_read_is_told_from_one_without_tags() {
        let named = Path::new("Some Old Rip.mp3");
        let bytes = b"not really an mp3".to_vec();
        let pulled = tags_of(Pulled(io::Cursor::new(bytes.clone())), named);
        assert!(pulled.is_err(), "{pulled:?}");
        let whole = tags_of(io::Cursor::new(bytes), named).unwrap();
        assert!(whole.title.is_none() && whole.artist.is_none(), "{whole:?}");
        assert_eq!(title_from_name(named), "Some Old Rip");

        // A folder where the file was is a file that will not be read, on
        // either system: one refuses to open it and the other to read it.
        let dir = scratch("unreadable");
        std::fs::create_dir(dir.join("Beach.mp3")).unwrap();
        let found = Found::read(&dir, &dir.join("Beach.mp3"), Some(9)).unwrap();
        assert!(found.tags.is_none());
        // And one that has gone since it was found is not a row at all.
        assert!(Found::read(&dir, &dir.join("Left.mp3"), None).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hp-import-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A library with one root, at `dir`, holding these files.
    fn library(dir: &Path, files: &[&str]) -> Db {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(db::schema_for_tests()).unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        db::ensure_root(&conn, "Music", &dir.to_string_lossy()).unwrap();
        for f in files {
            let at = dir.join(f);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, b"x").unwrap();
        }
        Db(std::sync::Mutex::new(conn))
    }

    /// Every row, by its path: root, relpath, title, artist.
    fn rows(db: &Db) -> Vec<(i64, String, String, Option<String>)> {
        let conn = db.0.lock().unwrap();
        let mut st = conn
            .prepare("SELECT root_id, relpath, title, uploader FROM media ORDER BY relpath")
            .unwrap();
        let rows = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap();
        rows.map(|r| r.unwrap()).collect()
    }

    fn titles(db: &Db) -> Vec<String> {
        rows(db).into_iter().map(|r| r.2).collect()
    }

    /// Whether this disk takes two names that differ in capitals for one.
    fn folds_capitals(dir: &Path) -> bool {
        std::fs::write(dir.join("Aa.txt"), b"x").unwrap();
        dir.join("aA.txt").exists()
    }

    /// D228: a file, or a folder, renamed by its capitals alone is the track
    /// it was, in the lists it was in. It came in a second time, with the
    /// first still there, since the old name still opens it.
    #[test]
    fn a_rename_by_capitals_is_the_same_track() {
        let dir = scratch("capitals");
        let db = library(&dir, &["Song.mp3", "Album/One.mp3"]);
        if !folds_capitals(&dir) {
            // Two names are two files here, and both are tracks.
            std::fs::write(dir.join("song.mp3"), b"y").unwrap();
            assert_eq!(scan(&db, &dir, &Found::read).unwrap().added, 3);
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let first = scan(&db, &dir, &Found::read).unwrap();
        assert_eq!(first.added, 2);
        for (old, new) in [("Song.mp3", "song.mp3"), ("Album", "ALBUM")] {
            std::fs::rename(dir.join(old), dir.join(new)).unwrap();
        }
        let mut after = scan(&db, &dir, &Found::read).unwrap();
        assert_eq!((after.added, after.updated, after.missing), (0, 2, 0));
        after.ids.sort();
        assert_eq!(after.ids, [1, 2]);
        let one = Path::new("ALBUM").join("One.mp3");
        let paths: Vec<String> = rows(&db).into_iter().map(|r| r.1).collect();
        assert_eq!(paths, [one.to_string_lossy().as_ref(), "song.mp3"]);

        // A library that has it twice already: one track again, the one that
        // was here first, in both their lists and with the EQ of either.
        {
            let conn = db.0.lock().unwrap();
            conn.execute(
                "INSERT INTO media (root_id, relpath, kind, title, added_at)
                 VALUES (1, 'SONG.mp3', 'audio', 'twin', 0)",
                [],
            )
            .unwrap();
            let twin = conn.last_insert_rowid();
            let list = crate::playlist::create(&conn, "storm").unwrap();
            crate::playlist::add(&conn, list, twin).unwrap();
            crate::eq_presets::set_for_track(&conn, twin, -3.0, &[1.0; 10]).unwrap();
        }
        scan(&db, &dir, &Found::read).unwrap();
        assert_eq!(rows(&db).len(), 2);
        let conn = db.0.lock().unwrap();
        let (id, listed): (i64, i64) = conn
            .query_row(
                "SELECT m.id, i.media_id FROM media m, playlist_items i WHERE relpath = 'song.mp3'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(id, listed);
        assert!(id < 3, "the one that was here first");
        assert!(crate::eq_presets::for_track(&conn, id).unwrap().is_some());
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D228, D218: the track a file has under other capitals, taken out while
    /// the file is read, stays out, and is not back under the new name.
    #[test]
    fn a_track_removed_while_its_renamed_file_is_read_stays_out() {
        let dir = scratch("capitals-removed");
        let db = library(&dir, &["Song.mp3"]);
        scan(&db, &dir, &Found::read).unwrap();
        if folds_capitals(&dir) {
            std::fs::rename(dir.join("Song.mp3"), dir.join("song.mp3")).unwrap();
            let report = scan(&db, &dir, &|root, path, size| {
                crate::library::remove(&db, 1).unwrap();
                Found::read(root, path, size)
            })
            .unwrap();
            assert_eq!((report.added, report.skipped), (0, 1));
            assert!(rows(&db).is_empty());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D228: one folder is one root, by whichever of its names it is given.
    #[test]
    fn a_folder_has_the_name_the_library_knows_it_by() {
        let dir = scratch("folder-name");
        let names = ["Music", "New", "Chosen", "Queued"];
        let at = |name: &str| dir.join(name);
        let link = |name: &str| dir.join(format!("to {name}"));
        for name in names {
            std::fs::create_dir_all(at(name)).unwrap();
            crate::platform::link_folder(&at(name), &link(name));
        }
        let text = |p: &Path| p.to_string_lossy().into_owned();
        let real = |p: &Path| db::plain_path(&text(&p.canonicalize().unwrap()));
        let db = library(&at("Music"), &[]);
        {
            let conn = db.0.lock().unwrap();
            let setting = crate::pipeline::DOWNLOAD_DIR_SETTING;
            db::set_setting(&conn, setting, &text(&link("Chosen"))).unwrap();
            conn.execute(
                "INSERT INTO jobs (url, status, download_root, created_at, updated_at)
                 VALUES ('https://x', 'queued', ?1, 0, 0),
                        ('https://y', 'done', ?2, 0, 0)",
                [text(&link("Queued")), text(&link("New"))],
            )
            .unwrap();
        }
        let name = |p: &Path| {
            let out = |_: &str| {
                assert!(db.0.try_lock().is_ok(), "held while a disk is asked");
                false
            };
            name_of_folder(&db, p, out).unwrap()
        };
        // A root's name is the root's, whatever the disk calls it.
        assert_eq!(name(&at("Music")), text(&at("Music")));
        assert_eq!(name(&link("Music")), text(&at("Music")));
        // So is that of where downloads go, before the first has landed.
        assert_eq!(name(&at("Chosen")), text(&link("Chosen")));
        assert_eq!(name(&link("Chosen")), text(&link("Chosen")));
        assert_eq!(name(&at("Queued")), text(&link("Queued")));
        // Any other has the disk's name, as it always had.
        assert_eq!(name(&link("New")), real(&at("New")));
        assert!(name_of_folder(&db, &dir.join("none"), |_| false).is_err());
        // One that is out is not asked.
        let of = name_of_folder(&db, &at("Chosen"), |_| true).unwrap();
        assert_eq!(of, real(&at("Chosen")));
        // And has no need to be, by the very name it has.
        let of = name_of_folder(&db, &link("Chosen"), |_| true).unwrap();
        assert_eq!(of, text(&link("Chosen")));

        for name in names {
            let at = link(name);
            let _ = std::fs::remove_dir(&at).or_else(|_| std::fs::remove_file(&at));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D218, the fault: the database was held from the first file of a scan
    /// to the last, and every window waits for whoever holds it. It is free
    /// at every file, on both sides of a batch, and every file is a row.
    #[test]
    fn a_scan_lets_the_database_go_while_it_reads() {
        let dir = scratch("scan-lock");
        let names: Vec<String> = (0..BATCH + 3).map(|n| format!("{n:04}.mp3")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let db = library(&dir, &names);
        let read = Cell::new(0);
        let report = scan(&db, &dir, &|root, path, size| {
            assert!(db.0.try_lock().is_ok(), "held at file {}", read.get());
            read.set(read.get() + 1);
            Found::read(root, path, size)
        })
        .unwrap();
        assert_eq!(read.get(), names.len());
        assert_eq!((report.found, report.added), (names.len(), names.len()));
        assert_eq!(report.ids.len(), names.len());
        assert_eq!(rows(&db).len(), names.len());

        // Again, and they are known.
        let report = scan(&db, &dir, &Found::read).unwrap();
        assert_eq!((report.added, report.updated), (0, names.len()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D218: what a person or a download does while a scan reads is the later
    /// word. A track removed then stays out, whether or not the scan had got
    /// to it, and the scan does not bring it back as it brings back one that
    /// was removed before the click (D83, D95, D213). A download that lands
    /// then keeps the title and artist it was given.
    #[test]
    fn what_happens_during_a_scan_outranks_it() {
        let dir = scratch("scan-races");
        let db = library(
            &dir,
            &["before.mp3", "during.mp3", "landed.mp3", "plain.mp3"],
        );
        // `plain` is the only one that is no row yet.
        for name in ["before", "during"] {
            let conn = db.0.lock().unwrap();
            conn.execute(
                "INSERT INTO media (root_id, relpath, kind, title, filesize, added_at)
                 VALUES (1, ?1, 'audio', ?2, 1, 0)",
                [format!("{name}.mp3"), name.to_string()],
            )
            .unwrap();
        }
        let id_of = |title: &str| -> i64 {
            let conn = db.0.lock().unwrap();
            conn.query_row("SELECT id FROM media WHERE title = ?1", [title], |r| {
                r.get(0)
            })
            .unwrap()
        };
        crate::library::remove(&db, id_of("before")).unwrap();
        let during = id_of("during");

        let first = Cell::new(true);
        let report = scan(&db, &dir, &|root, path, size| {
            if first.replace(false) {
                crate::library::remove(&db, during).unwrap();
                let conn = db.0.lock().unwrap();
                conn.execute(
                    "INSERT INTO media (root_id, relpath, kind, title, uploader, filesize, added_at)
                     VALUES (1, 'landed.mp3', 'audio', 'Named by the pipeline', 'Its artist', 1, 0)",
                    [],
                )
                .unwrap();
            }
            Found::read(root, path, size)
        })
        .unwrap();
        assert_eq!(titles(&db), ["before", "Named by the pipeline", "plain"]);
        assert_eq!(rows(&db)[1].3.as_deref(), Some("Its artist"));
        // The landed track counts as known, and is there for ADD to put in a
        // list; the one taken out is neither.
        assert_eq!((report.added, report.updated, report.skipped), (2, 1, 1));
        assert_eq!(report.ids.len(), 3);
        // The removal is on record still: the watch leaves the file alone.
        let conn = db.0.lock().unwrap();
        assert_eq!(
            had(&conn, 1, "during.mp3").unwrap(),
            Had::Removed { filesize: 1 }
        );
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D218, D143: a stick back under a new letter, and its folder added by
    /// hand before the watcher looked. The scan is under way when the watcher
    /// folds the new root into the one that was lost. It goes on into the
    /// root that is left, which keeps the words its rows had.
    #[test]
    fn a_scan_goes_on_into_the_root_its_own_was_folded_into() {
        let dir = scratch("scan-folded");
        let db = library(&dir, &["Beach.mp3", "Swamp.mp3"]);
        {
            let conn = db.0.lock().unwrap();
            conn.execute_batch(
                "INSERT INTO library_roots (id, label, path) VALUES (7, 'hp', 'Q:/not/there');
                 INSERT INTO media (root_id, relpath, kind, title, uploader, filesize, added_at)
                 VALUES (7, 'Beach.mp3', 'audio', 'Beach', 'Its artist', 1, 0);",
            )
            .unwrap();
        }
        let report = scan(&db, &dir, &|root, path, size| {
            let mut conn = db.0.lock().unwrap();
            let lost = drives::known(&conn)
                .unwrap()
                .into_iter()
                .find(|k| k.id == 7);
            if let Some(lost) = lost.filter(|k| k.path.starts_with("Q:")) {
                drives::follow(&mut conn, &lost, &dir.to_string_lossy()).unwrap();
            }
            drop(conn);
            Found::read(root, path, size)
        })
        .unwrap();
        assert_eq!(report.root_id, 7);
        assert_eq!((report.added, report.updated), (1, 1));
        let artist = Some("Its artist".to_string());
        assert_eq!(
            rows(&db),
            [
                (7, "Beach.mp3".to_string(), "Beach".to_string(), artist),
                (7, "Swamp.mp3".to_string(), "Swamp".to_string(), None),
            ]
        );

        // A root that is nowhere any more ends the scan, with a reason.
        let gone = scan(&db, Path::new("Q:/not/there"), &Found::read).unwrap_err();
        assert!(gone.to_string().contains("not in the library"), "{gone}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D218, D213: the same, with a track the person had removed while the
    /// stick was under its old letter. Adding the folder by hand is what
    /// brings it back, and it does so whether the fold comes before the
    /// file's turn or after it. One removed under the new root while the scan
    /// runs stays out all the same.
    #[test]
    fn a_removal_under_the_root_that_is_left_is_from_before_the_click() {
        let dir = scratch("scan-folded-removal");
        let db = library(&dir, &["back.mp3", "during.mp3"]);
        let during = {
            let conn = db.0.lock().unwrap();
            conn.execute_batch(
                "INSERT INTO library_roots (id, label, path) VALUES (7, 'hp', 'Q:/not/there');
                 INSERT INTO removed (root_id, relpath, filesize) VALUES (7, 'back.mp3', 1);
                 INSERT INTO media (root_id, relpath, kind, title, filesize, added_at)
                 VALUES (1, 'during.mp3', 'audio', 'during', 1, 0);",
            )
            .unwrap();
            conn.last_insert_rowid()
        };
        let first = Cell::new(true);
        let report = scan(&db, &dir, &|root, path, size| {
            if first.replace(false) {
                crate::library::remove(&db, during).unwrap();
                let mut conn = db.0.lock().unwrap();
                let lost = drives::known(&conn).unwrap().pop().unwrap();
                drives::follow(&mut conn, &lost, &dir.to_string_lossy()).unwrap();
            }
            Found::read(root, path, size)
        })
        .unwrap();
        assert_eq!(report.root_id, 7);
        assert_eq!(titles(&db), ["back"]);
        assert_eq!((report.added, report.skipped), (1, 1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D213, D218: a track removed once and brought back has a row, and the
    /// old removal is on record under it. A rescan goes by the row: gone by
    /// the removal, the row looked like one written during the scan, and no
    /// click on the root ever read its tags again.
    #[test]
    fn a_track_that_was_brought_back_is_read_again_by_a_rescan() {
        let dir = scratch("scan-row-outranks");
        let db = library(&dir, &["Song.mp3"]);
        {
            let conn = db.0.lock().unwrap();
            conn.execute(
                "INSERT INTO removed (root_id, relpath, filesize) VALUES (1, 'Song.mp3', 1)",
                [],
            )
            .unwrap();
        }
        for tagged in ["Song", "Song, tagged"] {
            scan(&db, &dir, &|root, path, size| {
                let mut found = Found::read(root, path, size)?;
                found.tags.as_mut()?.title = Some(tagged.to_string());
                Some(found)
            })
            .unwrap();
            assert_eq!(titles(&db), [tagged]);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D236: a click on a root reads every file again, and one that says
    /// nothing of itself (a `.webm`, an untagged rip) wrote its name over the
    /// title its site had given it, and took the artist and the length along.
    /// It is the same file while it has the size it had; another file under
    /// that name is read as a new one.
    #[test]
    fn a_file_that_says_nothing_leaves_what_its_row_says() {
        let dir = scratch("silent-row");
        let db = library(&dir, &["Beach [abc].webm"]);
        let add = |size: i64| {
            let conn = db.0.lock().unwrap();
            conn.execute(
                "INSERT OR REPLACE INTO media (id, root_id, relpath, kind, title, uploader,
                                               duration_s, filesize, added_at)
                 VALUES (1, 1, 'Beach [abc].webm', 'video', 'Beach', 'Ian Stocker', 61.5, ?1, 0)",
                [size],
            )
            .unwrap();
        };
        type Said = (String, Option<String>, Option<f64>);
        let after = |says: fn(&mut Tags)| -> Said {
            let read: &Reads = &|root, path, size| {
                let mut found = Found::read(root, path, size)?;
                says(found.tags.as_mut()?);
                Some(found)
            };
            let report = scan(&db, &dir, read).unwrap();
            assert_eq!((report.added, report.updated), (0, 1));
            let conn = db.0.lock().unwrap();
            conn.query_row("SELECT title, uploader, duration_s FROM media", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap()
        };
        let ian = || Some("Ian Stocker".to_string());

        add(1);
        assert_eq!(after(|_| {}), ("Beach".into(), ian(), Some(61.5)));
        // What the file does say is taken, and a title speaks for the artist.
        let title = after(|t| t.title = Some("At Sea".into()));
        assert_eq!(title, ("At Sea".into(), None, Some(61.5)));
        add(1);
        let artist = after(|t| t.artist = Some("Somebody".into()));
        assert_eq!(
            artist,
            ("Beach".into(), Some("Somebody".into()), Some(61.5))
        );
        // Another size, another file.
        add(9);
        assert_eq!(after(|_| {}), ("Beach [abc]".into(), None, None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D218: a rescan of a file that will not open, held by another program
    /// or on a drive that is going, wrote its file name over the title a
    /// download or a tag had given it, and took the artist and the length
    /// with it. The row is left as it was, its size too, so the watch still
    /// sees a file that has changed. A file with no row goes in by its name.
    #[test]
    fn a_file_that_will_not_be_read_leaves_its_row_alone() {
        let dir = scratch("unread-row");
        let db = library(&dir, &["known.mp3", "new.mp3"]);
        {
            let conn = db.0.lock().unwrap();
            conn.execute(
                "INSERT INTO media (root_id, relpath, kind, title, uploader, duration_s, filesize, added_at)
                 VALUES (1, 'known.mp3', 'audio', 'At Port', 'Ian Stocker', 61.5, 8, 0)",
                [],
            )
            .unwrap();
        }
        let report = scan(&db, &dir, &|root, path, size| {
            Found::read(root, path, size).map(|found| Found {
                tags: None,
                ..found
            })
        })
        .unwrap();
        assert_eq!((report.added, report.updated), (1, 1));
        assert_eq!(report.ids.len(), 2);
        assert_eq!(titles(&db), ["At Port", "new"]);
        let kept: (String, f64, i64) =
            db.0.lock()
                .unwrap()
                .query_row(
                    "SELECT uploader, duration_s, filesize FROM media WHERE title = 'At Port'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
        assert_eq!(kept, ("Ian Stocker".to_string(), 61.5, 8));

        // Read this time, the file is what it says.
        scan(&db, &dir, &Found::read).unwrap();
        assert_eq!(titles(&db), ["known", "new"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D218: a root at the top of a drive has the drive's bin under it, by
    /// whichever name the system that filled it gave it. A folder that only
    /// looks like one is a person's own, and so is one they pointed at.
    #[test]
    fn what_was_thrown_away_is_not_walked_into() {
        let dir = scratch("bins");
        let kept = [
            "Album/Beach.mp3",
            "Recycle Bin/Swamp.mp3",
            ".Trash-talk/Port.mp3",
        ];
        let thrown = [
            "$RECYCLE.BIN/S-1-5-21/$R1ABCD.mp3",
            "$Recycle.Bin/S-1-5-22/$R2ABCD.mp3",
            ".Trash/1000/files/a.mp3",
            ".Trash-1000/files/b.mp3",
            ".Trashes/501/c.mp3",
            "Album/.Trash-1000/files/d.mp3",
        ];
        let db = library(&dir, &[&kept[..], &thrown[..]].concat());
        let report = scan(&db, &dir, &Found::read).unwrap();
        assert_eq!(report.found, kept.len());
        assert_eq!(titles(&db), ["Port", "Beach", "Swamp"]);

        for t in thrown {
            assert!(in_bin(Path::new(t)), "{t}");
        }
        for k in kept.iter().chain(&["", "Song.mp3", ".Trash-/x.mp3"]) {
            assert!(!in_bin(Path::new(k)), "{k}");
        }
        let asked_for = media_files(&dir.join(".Trash-1000")).count();
        assert_eq!(asked_for, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D218: the lists the windows draw say what each root last answered, and
    /// do not ask. The root here is a folder that is there and has not
    /// answered yet, as at launch, and then one that has gone and has not
    /// been asked since.
    #[test]
    fn the_roots_are_listed_by_what_they_last_answered() {
        let dir = scratch("listed");
        let db = library(&dir, &[]);
        let conn = db.0.lock().unwrap();
        let path = dir.to_string_lossy();
        let presence = Presence::default();
        let present = || {
            let (roots, asked) =
                drives::during::asks(|_| {}, || list_roots(&conn, &presence).unwrap());
            assert_eq!(asked, 0);
            roots[0].present
        };
        assert!(present());
        presence.note(&path, false);
        assert!(!present());
        std::fs::remove_dir_all(&dir).unwrap();
        presence.note(&path, true);
        assert!(present());
    }
}
