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
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::prelude::ItemKey;
use lofty::probe::Probe;
use serde::Serialize;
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
fn kind_of(p: &Path) -> Option<&'static str> {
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

/// What we could learn about a file without opening a subprocess.
struct Tags {
    title: String,
    artist: Option<String>,
    duration_s: Option<f64>,
    bitrate_kbps: Option<u32>,
}

/// Read tags, falling back to the filename for the title.
///
/// A missing tag is normal, not an error: plenty of real libraries are full of
/// untagged rips. Falling back to the stem means the row is still usable, which
/// matters more than being pure about metadata.
fn read_tags(path: &Path) -> Tags {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown")
        .to_string();

    let Ok(tagged) = Probe::open(path).and_then(|p| p.read()) else {
        return Tags {
            title: stem,
            artist: None,
            duration_s: None,
            bitrate_kbps: None,
        };
    };

    let props = tagged.properties();
    let duration_s = Some(props.duration().as_secs_f64()).filter(|d| *d > 0.0);
    let bitrate_kbps = props.audio_bitrate();

    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
    let (title, artist) = match tag {
        Some(t) => (
            t.get_string(ItemKey::TrackTitle)
                .map(str::to_string)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(stem),
            t.get_string(ItemKey::TrackArtist)
                .map(str::to_string)
                .filter(|s| !s.trim().is_empty())
                .or_else(|| t.get_string(ItemKey::AlbumArtist).map(str::to_string)),
        ),
        None => (stem, None),
    };

    Tags {
        title,
        artist,
        duration_s,
        bitrate_kbps,
    }
}

/// Every file under `dir` the library claims, in walk order: what a scan of a
/// root walks, and what the watcher walks when a folder inside one changes
/// (#111).
pub fn media_files(dir: &Path) -> impl Iterator<Item = walkdir::DirEntry> {
    walkdir::WalkDir::new(dir)
        .follow_links(false) // a symlink loop would walk forever
        .into_iter()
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
    tags: Tags,
    container: Option<String>,
    filesize: Option<i64>,
}

impl Found {
    /// Read a file under `root`: `None` for a file the library does not
    /// claim, or one that is not under `root`.
    pub fn read(root: &Path, path: &Path, filesize: Option<i64>) -> Option<Found> {
        let kind = kind_of(path)?;
        let relpath = path.strip_prefix(root).ok()?.to_string_lossy().to_string();
        Some(Found {
            relpath,
            kind,
            tags: read_tags(path),
            container: path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_string),
            filesize,
        })
    }
}

/// Write a file's row, upserted on `(root_id, relpath)` (D28). Returns its id
/// and whether it is new.
pub fn upsert(
    conn: &rusqlite::Connection,
    root_id: i64,
    f: &Found,
) -> Result<(i64, bool), DbError> {
    // Ask first, because the counts are reported to the user and an UPSERT
    // cannot tell them apart: SQLite reports one changed row whether the
    // conflict clause inserted or updated, so counting `execute`'s return
    // called every re-scan a fresh import. One indexed lookup per file is a
    // cheap price for a message that is true.
    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM media WHERE root_id = ?1 AND relpath = ?2",
            rusqlite::params![root_id, f.relpath],
            |r| r.get(0),
        )
        .ok();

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
            f.tags.title,
            f.tags.artist,
            f.tags.duration_s,
            f.container,
            f.tags.bitrate_kbps,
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
    let root = root.canonicalize().map_err(|e| {
        // A folder that is not there at all is most often a drive that is
        // out (D143), and the OS's words for it ("the system cannot find the
        // path specified") send a person looking for the wrong thing.
        DbError::Io(if root.exists() {
            format!("can't read {}: {e}", root.display())
        } else {
            format!(
                "{} is not there. If it is on a drive, plug the drive in and it comes back.",
                root.display()
            )
        })
    })?;
    // Plain, not verbatim (`\\?\C:\...`): the download pipeline registers the
    // same folder plain, and a root is one row per string (#78).
    let root = PathBuf::from(db::plain_path(&root.to_string_lossy()));

    let root_id = {
        let state = app.state::<Db>();
        let conn = state.0.lock().unwrap();
        db::ensure_root(&conn, label, &root.to_string_lossy())?
    };

    // The asset protocol scope is declared statically in tauri.conf.json and
    // only covers app data. A folder the user just picked is outside it, so the
    // webview could not load the file for playback without this.
    allow_root(app, &root);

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

    let state = app.state::<Db>();
    let mut conn = state.0.lock().unwrap();
    let tx = conn.transaction()?;

    for entry in media_files(&root) {
        report.found += 1;
        let filesize = entry.metadata().map(|m| m.len() as i64).ok();
        let Some(found) = Found::read(&root, entry.path(), filesize) else {
            report.skipped += 1;
            continue;
        };
        let (id, added) = upsert(&tx, root_id, &found)?;
        if added {
            report.added += 1;
        } else {
            report.updated += 1;
        }
        report.ids.push(id);
    }

    // Counted after the upserts, so a file the walk just found is never in
    // the count and a row it did not find is. A root that is not there
    // reports nothing (D28): unplugged is not missing.
    report.missing = crate::library::missing(&tx, root_id)?.len();
    // A click on a root is where a person is sent for what the watch did not
    // hear (D137), so a removal under this root whose file has gone is
    // forgotten here as well as at a look (D213).
    crate::library::forget_gone(&tx, root_id)?;

    tx.commit()?;
    drop(conn);
    let _ = app.emit("library-changed", ());
    Ok(report)
}

/// Extend the runtime asset scope to a library root so its files can play.
pub fn allow_root(app: &AppHandle, root: &Path) {
    let scope = app.asset_protocol_scope();
    if let Err(e) = scope.allow_directory(root, true) {
        eprintln!("couldn't grant asset access to {}: {e}", root.display());
    }
}

/// On launch, re-grant every known root. Scope is runtime state and does not
/// survive a restart the way the `library_roots` rows do.
pub fn allow_known_roots(app: &AppHandle) {
    let paths: Vec<String> = {
        let state = app.state::<Db>();
        let Ok(conn) = state.0.lock() else { return };
        let Ok(mut st) = conn.prepare("SELECT path FROM library_roots") else {
            return;
        };
        let Ok(rows) = st.query_map([], |r| r.get::<_, String>(0)) else {
            return;
        };
        rows.filter_map(|r| r.ok()).collect()
    };
    for p in paths {
        allow_root(app, Path::new(&p));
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

pub fn list_roots(conn: &rusqlite::Connection) -> Result<Vec<Root>, DbError> {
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
            present: PathBuf::from(&path).is_dir(),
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

        let t = read_tags(&f);
        assert_eq!(t.title, "Some Old Rip");
        assert!(t.artist.is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
