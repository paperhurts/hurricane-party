//! Taking things out of the library (#78).
//!
//! Three verbs, kept apart on purpose:
//!
//!   - **`remove`**: the row goes, the file stays. Its playlist memberships go
//!     with it (the schema cascades) and each playlist closes the gap, so
//!     positions stay dense the way `playlist::remove_item` keeps them. Adding the
//!     folder or the URL again brings the row back, which is why there is no
//!     undo. The removal is remembered while the file stays where it is
//!     (`removed`), so the watch leaves the file out (D213).
//!   - **`delete_file`**: the file goes. A separate call, made after the row is
//!     gone, from the one place that has already said the path out loud. It is
//!     the one destructive action in the app, so it refuses anything outside a
//!     library root rather than trusting its caller.
//!   - **`prune`**: every row under one root whose file is no longer there. A
//!     rescan counts them; this is the "yes, drop them" that follows.
//!
//! Each of them has something to ask the disk, and a disk can take its time.
//! So each reads its rows, lets the database go, asks, and takes it again to
//! write, looking each row up once more as it does: what the asking was about
//! may have changed while it waited (D218).

use crate::db::{Db, DbError};
use crate::drives;
use crate::playlist;
use rusqlite::{Connection, OptionalExtension, Transaction};
use serde::Serialize;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct Removed {
    pub id: i64,
    pub title: String,
    /// Where the file still is. The row no longer exists to say so, and the
    /// caller's next question is whether to delete it.
    pub path: String,
}

/// What a removal needs of the row it takes: its title, where its file is as
/// `(root, relpath)` (D28: the absolute path is never stored), and the size
/// the row had.
struct Row {
    title: String,
    root_id: i64,
    root: String,
    /// The drive its root remembers, for asking whether the root is there.
    volume: Option<String>,
    relpath: String,
    filesize: Option<i64>,
}

impl Row {
    /// The absolute path, rebuilt the way `playlist::MediaRow` does.
    fn path(&self) -> PathBuf {
        Path::new(&self.root).join(&self.relpath)
    }
}

fn lookup(conn: &Connection, id: i64) -> Result<Option<Row>, DbError> {
    Ok(conn
        .query_row(
            "SELECT m.title, m.root_id, r.path, r.volume, m.relpath, m.filesize FROM media m
             JOIN library_roots r ON r.id = m.root_id WHERE m.id = ?1",
            [id],
            |r| {
                Ok(Row {
                    title: r.get(0)?,
                    root_id: r.get(1)?,
                    root: r.get(2)?,
                    volume: r.get(3)?,
                    relpath: r.get(4)?,
                    filesize: r.get(5)?,
                })
            },
        )
        .optional()?)
}

/// What the disk says of a track's file.
enum OnDisk {
    /// A file, of this many bytes.
    File(i64),
    /// Not there, under a root that is, or something else is at the path.
    Gone,
    /// Its drive is out (D28, D143), or it cannot be read: away, not gone.
    Away,
}

/// Ask the disk about each row's file, by its path. It may wait on a drive,
/// so the database is let go of first (D218).
///
/// A root is asked before its files, so a server that has gone is waited for
/// once and not once for each of them. It is asked again after a file that is
/// not there, so a drive pulled part way through has files that are away.
fn on_disk(rows: &[Row]) -> HashMap<PathBuf, OnDisk> {
    let mut there: HashMap<&str, bool> = HashMap::new();
    let mut files = HashMap::new();
    for row in rows {
        let ask = || drives::here(&row.root, row.volume.as_deref());
        let at = row.path();
        let found = if !*there.entry(&row.root).or_insert_with(ask) {
            OnDisk::Away
        } else {
            match std::fs::metadata(&at) {
                Ok(m) if m.is_file() => OnDisk::File(m.len() as i64),
                Ok(_) => OnDisk::Gone,
                Err(e) => {
                    let still = ask();
                    there.insert(&row.root, still);
                    if e.kind() == std::io::ErrorKind::NotFound && still {
                        OnDisk::Gone
                    } else {
                        OnDisk::Away
                    }
                }
            }
        };
        files.insert(at, found);
    }
    files
}

/// What became of the file of a track that would not open (D259).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "is", rename_all = "lowercase")]
pub enum TrackFile {
    /// Its drive is out: the name of the root.
    Away { drive: String },
    /// Not there, under a root that is. The one answer that offers to remove
    /// the row.
    Gone,
    /// There, and it can be read, so it is this computer that cannot play it.
    There,
    /// There, and it cannot be read, or has nothing in it.
    Unread,
}

/// The root a track is under, and where its file is under that.
pub fn file_under(conn: &Connection, id: i64) -> Result<Option<(drives::Known, String)>, DbError> {
    let Some(root) = drives::root_of(conn, id)? else {
        return Ok(None);
    };
    let relpath = conn
        .query_row("SELECT relpath FROM media WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(relpath.map(|r| (root, r)))
}

/// Ask the disk what became of a track's file. `there` asks whether its root
/// is, before the file and again after one that is not there (`on_disk`). It
/// may wait, so the database is let go of first (D218).
pub fn track_file(root: &drives::Known, relpath: &str, there: impl Fn() -> bool) -> TrackFile {
    let away = || TrackFile::Away {
        drive: root.label.clone(),
    };
    if !there() {
        return away();
    }
    let at = Path::new(&root.path).join(relpath);
    // Its beginning is read and not only opened: a file kept online with the
    // internet down, or on a bad patch of a disk, opens like any other.
    let read = std::fs::File::open(&at).and_then(|f| {
        if !f.metadata()?.is_file() {
            return Ok(None);
        }
        let mut start = Vec::new();
        f.take(4096).read_to_end(&mut start).map(Some)
    });
    let answer = match read {
        Ok(Some(0)) => TrackFile::Unread,
        Ok(Some(_)) => return TrackFile::There,
        Ok(None) => TrackFile::Gone,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => TrackFile::Gone,
        // Windows will not open a folder at all, so one in the file's place
        // is told apart by asking again.
        Err(_) if at.is_dir() => TrackFile::Gone,
        Err(_) => TrackFile::Unread,
    };
    if there() {
        answer
    } else {
        away()
    }
}

/// Take a row out. `files` is what the disk said of its file, asked before
/// the transaction: a row whose file was not asked about, because its root
/// has moved since (D143), counts as away.
fn remove_in(
    tx: &Transaction,
    id: i64,
    files: &HashMap<PathBuf, OnDisk>,
) -> Result<Removed, DbError> {
    let Some(row) = lookup(tx, id)? else {
        return Err(DbError::Io(format!("track {id} is not in the library")));
    };
    let at = row.path();
    let path = at.to_string_lossy().to_string();
    // Which lists lose a member, asked before the cascade takes the evidence.
    let lists: Vec<i64> = {
        let mut st =
            tx.prepare("SELECT DISTINCT playlist_id FROM playlist_items WHERE media_id = ?1")?;
        let rows = st.query_map([id], |r| r.get::<_, i64>(0))?;
        rows.filter_map(|r| r.ok()).collect()
    };
    // Its own EQ, if it kept one (#121), goes with it.
    crate::eq_presets::clear_for_track(tx, id)?;
    tx.execute("DELETE FROM media WHERE id = ?1", [id])?;
    for pid in lists {
        playlist::compact(tx, pid)?;
    }
    // In the transaction that takes the row, so a checked selection is
    // remembered all or nothing with it (D84).
    remember(tx, &row, files.get(&at).unwrap_or(&OnDisk::Away))?;
    let title = row.title;
    // Every row that leaves is on the record. A library is the user's, and
    // "where did that row go?" deserves an answer from the log, not a guess.
    eprintln!("library: removed {id} ({title}) at {path}");
    Ok(Removed { id, title, path })
}

/// What a removal leaves for the watch (D213). Every removal leaves the record
/// at its path true for now: the file's size if the file is there, the row's
/// if its drive is out, and no record if the file has gone.
///
/// The size is the file's on disk, never the row's while the file can be
/// read: a row's size can be stale, and the watch would then take the file
/// for one that had changed.
fn remember(tx: &Connection, row: &Row, file: &OnDisk) -> Result<(), DbError> {
    let size = match file {
        OnDisk::File(size) => Some(*size),
        // Nothing to keep out, and the same file put back is a file that
        // appears (D137). Whether the root is there is `drives::here`'s to
        // say, for this as for `missing` and `forget_gone`: the empty folder
        // a drive leaves where it was mounted by hand (#275) is, today, a
        // root whose file has gone, and not one that is away (D213, What it
        // costs).
        OnDisk::Gone => None,
        OnDisk::Away => row.filesize,
    };
    match size {
        Some(size) => tx.execute(
            "INSERT INTO removed (root_id, relpath, filesize) VALUES (?1, ?2, ?3)
             ON CONFLICT(root_id, relpath) DO UPDATE SET filesize = excluded.filesize",
            rusqlite::params![row.root_id, row.relpath, size],
        )?,
        None => tx.execute(
            "DELETE FROM removed WHERE root_id = ?1 AND relpath = ?2",
            rusqlite::params![row.root_id, row.relpath],
        )?,
    };
    Ok(())
}

/// The size on record for a removed track's kept file at `(root_id, relpath)`
/// (D213), if there is one. For a file with no `media` row only: a row
/// outranks the record, so nothing asks this where a row exists.
pub fn removed_size(
    conn: &Connection,
    root_id: i64,
    relpath: &str,
) -> Result<Option<i64>, DbError> {
    Ok(conn
        .query_row(
            "SELECT filesize FROM removed WHERE root_id = ?1 AND relpath = ?2",
            rusqlite::params![root_id, relpath],
            |r| r.get(0),
        )
        .optional()?)
}

/// Remove one row. The file stays.
pub fn remove(db: &Db, id: i64) -> Result<Removed, DbError> {
    // One id in, one row out, or an error.
    Ok(remove_many(db, &[id])?.remove(0))
}

/// Remove a checked selection, all or nothing (D84). The files stay.
pub fn remove_many(db: &Db, ids: &[i64]) -> Result<Vec<Removed>, DbError> {
    let rows: Vec<Row> = {
        let conn = db.0.lock().unwrap();
        let rows = ids.iter().map(|id| lookup(&conn, *id));
        rows.filter_map(Result::transpose)
            .collect::<Result<_, _>>()?
    };
    let files = on_disk(&rows);

    let mut conn = db.0.lock().unwrap();
    let tx = conn.transaction()?;
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        out.push(remove_in(&tx, *id, &files)?);
    }
    tx.commit()?;
    Ok(out)
}

/// A root's folder, and the drive it remembers.
fn root_at(conn: &Connection, root_id: i64) -> Result<Option<(String, Option<String>)>, DbError> {
    Ok(conn
        .query_row(
            "SELECT path, volume FROM library_roots WHERE id = ?1",
            [root_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

/// A track whose new file is on its way (D220): Download again… took the old
/// one, and this row is what the new one lands on. Paused is still on its
/// way. Failed is not, and then the row is like any other.
pub(crate) const COMING: &str = "EXISTS (SELECT 1 FROM jobs j WHERE j.replaces = m.id
                               AND j.status IN ('queued', 'running', 'paused'))";

/// The rows under `root_id` whose files are not on disk, as id and relpath.
/// One whose file is on its way (`COMING`) is not among them.
///
/// A missing *root* is not a missing file (D28: the drive is unplugged, the
/// library is fine), so a root that is not there reports nothing rather than
/// everything. It is asked before its files and again after them, so a drive
/// pulled while they were asked about reports nothing either.
pub fn missing(db: &Db, root_id: i64) -> Result<Vec<(i64, String)>, DbError> {
    let (root, volume, rows) = {
        let conn = db.0.lock().unwrap();
        let Some((root, volume)) = root_at(&conn, root_id)? else {
            return Ok(Vec::new());
        };
        let mut st = conn.prepare(&format!(
            "SELECT id, relpath FROM media m WHERE root_id = ?1 AND NOT {COMING} ORDER BY id"
        ))?;
        let rows = st.query_map([root_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        let rows: Vec<(i64, String)> = rows.filter_map(|r| r.ok()).collect();
        (root, volume, rows)
    };
    let there = || drives::here(&root, volume.as_deref());
    if !there() {
        return Ok(Vec::new());
    }
    let gone: Vec<(i64, String)> = rows
        .into_iter()
        .filter(|(_, rel)| !Path::new(&root).join(rel).is_file())
        .collect();
    if !gone.is_empty() && !there() {
        return Ok(Vec::new());
    }
    Ok(gone)
}

/// Forget the removals under `root_id` whose files have gone (D213), so the
/// same file put back later is a file that appears (D137). Returns how many.
///
/// A removal is forgotten only on the operating system's word that its file
/// is not there, under a root that still is; the root is asked after the
/// files, so a drive pulled part way through forgets nothing (D28).
///
/// It is asked about now, not about what happened: a file that left and is
/// back by the time this runs keeps its record, whatever else has gone. A
/// removal made while the disk was being asked, of another file at that
/// path, is not the one that was asked about, and stays.
pub fn forget_gone(db: &Db, root_id: i64) -> Result<usize, DbError> {
    let (root, volume, kept) = {
        let conn = db.0.lock().unwrap();
        let Some((root, volume)) = root_at(&conn, root_id)? else {
            return Ok(0);
        };
        let mut st = conn.prepare("SELECT relpath, filesize FROM removed WHERE root_id = ?1")?;
        let rows = st.query_map([root_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        let kept: Vec<(String, i64)> = rows.filter_map(|r| r.ok()).collect();
        (root, volume, kept)
    };
    let gone: Vec<(String, i64)> = kept
        .into_iter()
        // `Ok(false)` alone: a file that cannot be asked about is not gone.
        .filter(|(rel, _)| matches!(Path::new(&root).join(rel).try_exists(), Ok(false)))
        .collect();
    if gone.is_empty() || !drives::here(&root, volume.as_deref()) {
        return Ok(0);
    }
    let mut conn = db.0.lock().unwrap();
    let tx = conn.transaction()?;
    let mut forgotten = 0;
    for (rel, size) in &gone {
        forgotten += tx.execute(
            "DELETE FROM removed WHERE root_id = ?1 AND relpath = ?2 AND filesize = ?3",
            rusqlite::params![root_id, rel, size],
        )?;
    }
    tx.commit()?;
    Ok(forgotten)
}

/// Drop every row under `root_id` whose file is gone. Returns how many.
///
/// Re-checks the disk here rather than trusting a count from an earlier scan:
/// the user may have plugged the drive back in between the offer and the
/// click, and the answer has to be about now. A row that is another file's by
/// the time it is taken out, or whose file is back or on its way, is left.
pub fn prune(db: &Db, root_id: i64) -> Result<usize, DbError> {
    let gone = missing(db, root_id)?;
    let same = |conn: &Connection, id: i64, rel: &str| -> Result<Option<Row>, DbError> {
        Ok(lookup(conn, id)?.filter(|row| row.root_id == root_id && row.relpath == rel))
    };
    let rows: Vec<Row> = {
        let conn = db.0.lock().unwrap();
        let rows = gone.iter().map(|(id, rel)| same(&conn, *id, rel));
        rows.filter_map(Result::transpose)
            .collect::<Result<_, _>>()?
    };
    let files = on_disk(&rows);

    let mut conn = db.0.lock().unwrap();
    let tx = conn.transaction()?;
    let mut dropped = 0;
    for (id, rel) in &gone {
        let Some(row) = same(&tx, *id, rel)? else {
            continue;
        };
        if matches!(files.get(&row.path()), Some(OnDisk::File(_))) {
            continue;
        }
        let coming = format!("SELECT {COMING} FROM media m WHERE id = ?1");
        if tx.query_row(&coming, [id], |r| r.get(0))? {
            continue;
        }
        remove_in(&tx, *id, &files)?;
        dropped += 1;
    }
    tx.commit()?;
    Ok(dropped)
}

/// Delete a file from disk. Only inside a library root, only a file, and only
/// by its own name.
///
/// The path arrives from the webview, so the check is not a formality: a
/// track title is untrusted text, and the webview already gets no shell.
/// Both sides are canonicalized first, because `Path::starts_with` compares
/// components as written and `root\..\elsewhere\x` begins with `root`;
/// canonicalizing resolves the `..` and any junction on the way, so what is
/// compared is where the file really is. A root that is not mounted cannot
/// be canonicalized and simply does not vouch for anything.
///
/// Invariant (D227): what is deleted is the file the person was asked about.
/// A path that goes through a link below its root names another file, whose
/// own name was in no dialog, and is refused.
///
/// The root it is written under vouches, the innermost where one lies in
/// another. Every row's path begins with its root's as it is stored, and no
/// other drive is asked (D218), but for a track there whose file has this
/// one's name.
///
/// Invariant (D228): no track loses its file to another's delete. The track
/// this file was removed with is out of the library by now, so any row that
/// still leads to it is a second one: a folder that lies inside another and
/// is a root as well, one root by two names, a file renamed by its capitals.
/// It is named, and nothing is deleted. `out` says of a root that it is not
/// there, and one that is not is not asked.
pub fn delete_file(db: &Db, path: &str, out: impl Fn(&str) -> bool) -> Result<(), DbError> {
    let file = Path::new(path);
    let (roots, alike) = {
        let conn = db.0.lock().unwrap();
        (root_paths(&conn)?, named_alike(&conn, file)?)
    };
    let platform = crate::platform::platform();
    let mut others = alike.into_iter().filter(|t| !out(&t.root));
    if let Some(other) = others.find(|t| platform.same_file(&t.path, file)) {
        // Once out, a track behind a link gives no name to delete by (D227).
        let then = if crate::localimport::through_link(Path::new(&other.root), &other.rel) {
            "That one is by way of a link. Take that track out of the library too, and the file can be deleted where it is."
        } else {
            "Take that track out of the library too, and the file can go."
        };
        return Err(DbError::Io(format!(
            "{path} is still in the library as “{}”, at {}, so nothing was deleted. {then}",
            other.title,
            other.path.display()
        )));
    }
    delete_in(roots, path)
}

/// A track whose file has another's name.
struct Alike {
    title: String,
    root: String,
    rel: PathBuf,
    path: PathBuf,
}

/// Every track whose file is called what this one is, whatever its capitals
/// and wherever it lies: the ones that can be this file by another path.
fn named_alike(conn: &Connection, file: &Path) -> Result<Vec<Alike>, DbError> {
    let name = |p: &Path| {
        Some(crate::localimport::letters(
            &p.file_name()?.to_string_lossy(),
        ))
    };
    let wanted = name(file);
    let mut st = conn.prepare(
        "SELECT m.title, r.path, m.relpath FROM media m
         JOIN library_roots r ON r.id = m.root_id",
    )?;
    let rows = st.query_map([], |r| {
        let (title, root, rel) = (r.get(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?);
        let path = Path::new(&root).join(&rel);
        let rel = PathBuf::from(rel);
        Ok(Alike {
            title,
            root,
            rel,
            path,
        })
    })?;
    let rows = rows.filter_map(|r| r.ok());
    Ok(rows.filter(|t| name(&t.path) == wanted).collect())
}

/// Every root's folder: what vouches for a file that is to be deleted.
pub fn root_paths(conn: &Connection) -> Result<Vec<String>, DbError> {
    let mut st = conn.prepare("SELECT path FROM library_roots")?;
    let rows = st.query_map([], |r| r.get::<_, String>(0))?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

/// `delete_file`, for a caller that has the roots already: Download again…
/// deletes with the database held (D220).
pub fn delete_in(roots: Vec<String>, path: &str) -> Result<(), DbError> {
    let outside = || {
        DbError::Io(format!(
            "{path} is not inside a library folder, so this app will not delete it"
        ))
    };
    let Some((root, rel)) = under(&roots, Path::new(path)) else {
        return Err(outside());
    };
    let real = std::fs::canonicalize(path)
        .map_err(|e| DbError::Io(format!("{path} is not there: {e}")))?;
    if crate::localimport::through_link(root, rel) {
        return Err(DbError::Io(format!(
            "{path} is a link to {}, or lies behind one, so nothing was deleted. The file itself can be deleted where it is.",
            crate::db::plain_path(&real.to_string_lossy())
        )));
    }
    if !std::fs::canonicalize(root).is_ok_and(|root| real.starts_with(root)) {
        return Err(outside());
    }
    if !real.is_file() {
        return Err(DbError::Io(format!("{path} is not a file")));
    }
    std::fs::remove_file(&real).map_err(|e| DbError::Io(format!("couldn't delete {path}: {e}")))?;
    // The one destructive action, on the record beside the removals.
    eprintln!("library: deleted file {path}");
    Ok(())
}

/// The root a path is written under, the innermost when one is inside
/// another, and the rest of the path.
fn under<'a>(roots: &'a [String], path: &'a Path) -> Option<(&'a Path, &'a Path)> {
    roots
        .iter()
        .map(Path::new)
        .filter_map(|root| Some((root, path.strip_prefix(root).ok()?)))
        .min_by_key(|(_, rel)| rel.components().count())
}

/// Which kinds of a video the library already holds (#137, D139).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Held {
    pub audio: bool,
    pub video: bool,
}

/// Which kinds of the file a video id produced the library already holds.
///
/// The id is *in the file name* because D49 made it load-bearing for resume:
/// `%(title)s [%(id)s].%(ext)s`. That makes the name the cheapest fingerprint
/// there is — `media.source_id` would be the better answer and nothing
/// populates it yet, so this is what a second import of the same list can
/// honestly check. Per kind, because a finished import is its id *and* its
/// kind (D80): the MP3 of a video is not the video (D139). Underscores and
/// percents are escaped: a YouTube id may contain `_`, which LIKE would
/// otherwise treat as "any character".
pub fn held(conn: &Connection, video_id: &str) -> Held {
    let mut out = Held::default();
    let Ok(mut st) =
        conn.prepare(r"SELECT DISTINCT kind FROM media WHERE relpath LIKE ?1 ESCAPE '\'")
    else {
        return out;
    };
    let Ok(kinds) = st.query_map([carrying(video_id)], |r| r.get::<_, String>(0)) else {
        return out;
    };
    for kind in kinds.filter_map(|k| k.ok()) {
        match kind.as_str() {
            "audio" => out.audio = true,
            "video" => out.video = true,
            _ => {}
        }
    }
    out
}

/// The LIKE pattern of a file name that carries this id.
fn carrying(video_id: &str) -> String {
    let esc = video_id
        .replace('\\', "\\\\")
        .replace('_', "\\_")
        .replace('%', "\\%");
    format!("%[{esc}]%")
}

/// Whether this very file, which carries the id, is a track in the library,
/// under whichever of its roots (D222). Asked before a download's source is
/// cleared away, so a root spelled in other capitals counts as the same
/// folder, and an answer that cannot be had is a yes.
pub fn holds_file(conn: &Connection, file: &Path, video_id: &str) -> bool {
    let rows = || -> rusqlite::Result<Vec<PathBuf>> {
        conn.prepare(
            r"SELECT r.path, m.relpath FROM media m JOIN library_roots r ON r.id = m.root_id
              WHERE m.relpath LIKE ?1 ESCAPE '\'",
        )?
        .query_map([carrying(video_id)], |r| {
            Ok(Path::new(&r.get::<_, String>(0)?).join(r.get::<_, String>(1)?))
        })?
        .collect()
    };
    let plain = |p: &Path| crate::localimport::letters(&p.to_string_lossy().replace('\\', "/"));
    let file = plain(file);
    rows().map_or(true, |rows| rows.iter().any(|p| plain(p) == file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::lend;
    use rusqlite::params;

    // These let the database go to ask the disk, so they take it whole; a
    // test holds its connection and lends it.
    fn remove(conn: &mut Connection, id: i64) -> Result<Removed, DbError> {
        lend(conn, |db| super::remove(db, id))
    }
    fn remove_many(conn: &mut Connection, ids: &[i64]) -> Result<Vec<Removed>, DbError> {
        lend(conn, |db| super::remove_many(db, ids))
    }
    fn missing(conn: &mut Connection, root_id: i64) -> Result<Vec<(i64, String)>, DbError> {
        lend(conn, |db| super::missing(db, root_id))
    }
    fn forget_gone(conn: &mut Connection, root_id: i64) -> Result<usize, DbError> {
        lend(conn, |db| super::forget_gone(db, root_id))
    }
    fn prune(conn: &mut Connection, root_id: i64) -> Result<usize, DbError> {
        lend(conn, |db| super::prune(db, root_id))
    }
    fn delete_file(conn: &mut Connection, path: &str) -> Result<(), DbError> {
        lend(conn, |db| super::delete_file(db, path, |_| false))
    }

    /// A library with one root at `root` and `n` tracks, all in one playlist.
    fn fixture(root: &str, n: i64) -> (Connection, i64) {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::schema_for_tests()).unwrap();
        conn.execute(
            "INSERT INTO library_roots (id, label, path) VALUES (1, 'test', ?1)",
            [root],
        )
        .unwrap();
        let pid = playlist::create(&conn, "test").unwrap();
        for i in 0..n {
            conn.execute(
                "INSERT INTO media (root_id, relpath, kind, title, added_at)
                 VALUES (1, ?1, 'audio', ?2, 0)",
                params![format!("{i}.mp3"), format!("track {i}")],
            )
            .unwrap();
            playlist::add(&conn, pid, conn.last_insert_rowid()).unwrap();
        }
        (conn, pid)
    }

    #[test]
    fn a_file_that_will_not_open_is_gone_only_when_it_is_not_there() {
        let dir = std::env::temp_dir().join("hp-track-file");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("2.mp3")).unwrap();
        std::fs::write(dir.join("0.mp3"), b"not music").unwrap();
        std::fs::write(dir.join("3.mp3"), b"").unwrap();
        let (conn, _) = fixture(&dir.to_string_lossy(), 4);
        let ask = |id: i64, there: &dyn Fn() -> bool| {
            let (root, rel) = file_under(&conn, id).unwrap().unwrap();
            track_file(&root, &rel, there)
        };
        let away = TrackFile::Away {
            drive: "test".into(),
        };
        assert_eq!(ask(1, &|| true), TrackFile::There);
        assert_eq!(ask(2, &|| true), TrackFile::Gone);
        assert_eq!(ask(3, &|| true), TrackFile::Gone, "a folder in its place");
        assert_eq!(ask(4, &|| true), TrackFile::Unread, "nothing in it");
        assert_eq!(ask(1, &|| false), away);
        // A drive pulled while its file was asked about: away, not gone.
        let asked = std::cell::Cell::new(0);
        let pulled = || {
            asked.set(asked.get() + 1);
            asked.get() == 1
        };
        assert_eq!(ask(2, &pulled), away);
        assert!(file_under(&conn, 99).unwrap().is_none());
        // And what the pages read of it.
        let said = |f: &TrackFile| serde_json::to_string(f).unwrap();
        assert_eq!(said(&away), r#"{"is":"away","drive":"test"}"#);
        assert_eq!(said(&TrackFile::There), r#"{"is":"there"}"#);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// #275: the folder a drive leaves behind on Linux is a folder, with none
    /// of the root's files in it. Judged by the folder alone, a prune offer
    /// still up when the drive went took every row of the root.
    #[test]
    fn a_root_whose_drive_left_its_folder_behind_has_nothing_missing() {
        let dir = std::env::temp_dir().join("hp-missing-left-behind");
        std::fs::create_dir_all(&dir).unwrap();
        let (mut conn, _) = fixture(&dir.to_string_lossy(), 3);
        conn.execute("UPDATE library_roots SET volume = 'USB-1'", [])
            .unwrap();
        crate::db::lend(&mut conn, |db| {
            let gone = |drive| drives::during::on_drive(drive, || super::missing(db, 1).unwrap());
            assert!(gone("USB-2").is_empty());
            assert_eq!(gone("USB-1").len(), 3);
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_video_already_on_disk_is_recognised_by_the_id_in_its_name() {
        let (conn, _) = fixture("C:/lib", 0);
        conn.execute(
            "INSERT INTO media (root_id, relpath, kind, title, added_at)
             VALUES (1, ?1, 'audio', 'have it', 0)",
            ["youtube/A Song [dQw4w9WgXcQ].mp3"],
        )
        .unwrap();
        assert_eq!(
            held(&conn, "dQw4w9WgXcQ"),
            Held {
                audio: true,
                video: false
            }
        );
        assert_eq!(held(&conn, "aaaaaaaaaaa"), Held::default());
        // D139: the video of the same id is the other kind, held separately.
        conn.execute(
            "INSERT INTO media (root_id, relpath, kind, title, added_at)
             VALUES (1, ?1, 'video', 'have it', 0)",
            ["youtube/A Song [dQw4w9WgXcQ].mp4"],
        )
        .unwrap();
        assert_eq!(
            held(&conn, "dQw4w9WgXcQ"),
            Held {
                audio: true,
                video: true
            }
        );
        // D222: and it is that file, not another with the same id, that a
        // finished download may not clear away.
        let there = |p: &str| holds_file(&conn, Path::new(p), "dQw4w9WgXcQ");
        assert!(there("C:/lib/youtube/A Song [dQw4w9WgXcQ].mp4"));
        assert!(there("c:/Lib/youtube/A Song [dQw4w9WgXcQ].mp4"));
        assert!(!there("C:/lib/youtube/A Song [dQw4w9WgXcQ].webm"));
        assert!(!there("D:/lib/youtube/A Song [dQw4w9WgXcQ].mp4"));
        // `_` is a LIKE wildcard and a legal character in a YouTube id, so an
        // id that differs only there must not count as a match.
        conn.execute(
            "INSERT INTO media (root_id, relpath, kind, title, added_at)
             VALUES (1, ?1, 'audio', 'underscore', 0)",
            ["youtube/Another [ab_defghijk].mp3"],
        )
        .unwrap();
        assert!(held(&conn, "ab_defghijk").audio);
        assert_eq!(held(&conn, "abXdefghijk"), Held::default());
    }

    /// What the library holds, sorted: the browser orders by added_at, and
    /// every fixture row shares one.
    fn titles(conn: &Connection) -> Vec<String> {
        let mut v: Vec<String> = playlist::list_media(conn)
            .unwrap()
            .into_iter()
            .map(|m| m.title)
            .collect();
        v.sort();
        v
    }

    fn list_titles(conn: &Connection, pid: i64) -> Vec<String> {
        playlist::items(conn, pid)
            .unwrap()
            .into_iter()
            .map(|m| m.title)
            .collect()
    }

    fn positions(conn: &Connection, pid: i64) -> Vec<i64> {
        let mut st = conn
            .prepare("SELECT position FROM playlist_items WHERE playlist_id = ?1 ORDER BY position")
            .unwrap();
        st.query_map([pid], |r| r.get(0))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect()
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("hp-library-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn remove_takes_the_row_and_its_memberships_and_closes_the_gap() {
        let (mut conn, pid) = fixture("/tmp", 3);
        let id: i64 = conn
            .query_row("SELECT id FROM media WHERE title = 'track 1'", [], |r| {
                r.get(0)
            })
            .unwrap();

        let gone = remove(&mut conn, id).unwrap();
        assert_eq!(gone.title, "track 1");
        assert!(gone.path.ends_with("1.mp3"), "{}", gone.path);

        // The other rows are untouched (D80: one row, one identity).
        assert_eq!(titles(&conn), ["track 0", "track 2"]);
        // The playlist lost the member and stayed dense, as
        // playlist::remove_item would have left it.
        assert_eq!(list_titles(&conn, pid), ["track 0", "track 2"]);
        assert_eq!(positions(&conn, pid), [0, 1]);
    }

    /// A prune is scoped to the root that was rescanned. Another root's rows
    /// are not looked at, whether or not their files exist: the storm drive
    /// being unplugged while the download folder is rescanned must not cost
    /// the drive's rows.
    #[test]
    fn prune_never_reaches_another_root() {
        let dir = scratch("prune-scope");
        std::fs::write(dir.join("0.mp3"), b"x").unwrap();
        let (mut conn, _) = fixture(&dir.to_string_lossy(), 2); // 0.mp3 present, 1.mp3 not
        conn.execute(
            "INSERT INTO library_roots (id, label, path) VALUES (2, 'drive', '/definitely/not/mounted')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO media (root_id, relpath, kind, title, added_at)
             VALUES (2, 'gone.mp3', 'audio', 'on the drive', 0)",
            [],
        )
        .unwrap();

        assert_eq!(missing(&mut conn, 1).unwrap().len(), 1);
        assert_eq!(prune(&mut conn, 1).unwrap(), 1);
        assert_eq!(titles(&conn), ["on the drive", "track 0"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A checked selection goes together (D84): one transaction, so an id
    /// that is not there leaves the others in place too.
    #[test]
    fn remove_many_is_all_or_nothing() {
        let (mut conn, pid) = fixture("/tmp", 4);
        let ids: Vec<i64> = conn
            .prepare("SELECT id FROM media WHERE title IN ('track 1', 'track 3') ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();

        let gone = remove_many(&mut conn, &ids).unwrap();
        assert_eq!(gone.len(), 2);
        assert_eq!(titles(&conn), ["track 0", "track 2"]);
        assert_eq!(positions(&conn, pid), [0, 1]);

        let mut with_stranger = ids.clone();
        with_stranger.push(99);
        assert!(remove_many(&mut conn, &with_stranger).is_err());
        assert_eq!(
            titles(&conn),
            ["track 0", "track 2"],
            "nothing went with the stranger"
        );
    }

    #[test]
    fn remove_of_an_unknown_id_is_an_error_not_a_silent_success() {
        let (mut conn, _) = fixture("/tmp", 1);
        assert!(remove(&mut conn, 99).is_err());
        assert_eq!(titles(&conn).len(), 1);
    }

    #[test]
    fn prune_drops_only_the_rows_whose_files_are_gone() {
        let dir = scratch("prune");
        std::fs::write(dir.join("0.mp3"), b"x").unwrap();
        std::fs::write(dir.join("2.mp3"), b"x").unwrap();
        let (mut conn, pid) = fixture(&dir.to_string_lossy(), 3);

        let ids = missing(&mut conn, 1).unwrap();
        assert_eq!(ids.len(), 1);
        assert_eq!(prune(&mut conn, 1).unwrap(), 1);
        assert_eq!(titles(&conn), ["track 0", "track 2"]);
        assert_eq!(positions(&conn, pid), [0, 1]);
        // Nothing left to prune; the answer is about now, not the last scan.
        assert_eq!(prune(&mut conn, 1).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unplugged_root_is_not_a_library_full_of_missing_files() {
        // D28: the storm drive comes and goes. Offering to drop every row the
        // moment it is unplugged would be the opposite of what multi-root is
        // for.
        let (mut conn, _) = fixture("/definitely/not/mounted", 3);
        assert!(missing(&mut conn, 1).unwrap().is_empty());
    }

    #[test]
    fn delete_file_stays_inside_the_library_roots() {
        let inside = scratch("delete-inside");
        let outside = scratch("delete-outside");
        std::fs::write(inside.join("keep.mp3"), b"x").unwrap();
        std::fs::write(outside.join("mine.mp3"), b"x").unwrap();
        let (mut conn, _) = fixture(&inside.to_string_lossy(), 0);

        let elsewhere = outside.join("mine.mp3");
        assert!(delete_file(&mut conn, &elsewhere.to_string_lossy()).is_err());
        assert!(
            elsewhere.is_file(),
            "a path outside every root must survive"
        );

        // Spelled as if inside the root: `<root>\..\<outside>\mine.mp3` begins
        // with the root component-wise, and a check on the string as written
        // would let it through. Where the file really is decides.
        let dressed = inside
            .join("..")
            .join(outside.file_name().unwrap())
            .join("mine.mp3");
        assert!(delete_file(&mut conn, &dressed.to_string_lossy()).is_err());
        assert!(
            elsewhere.is_file(),
            "a traversal out of the root must survive"
        );

        // A folder is not a file, even inside the root.
        assert!(delete_file(&mut conn, &inside.to_string_lossy()).is_err());
        assert!(inside.is_dir());

        let ours = inside.join("keep.mp3");
        delete_file(&mut conn, &ours.to_string_lossy()).unwrap();
        assert!(!ours.exists());
        // Gone is gone: a second delete says so instead of pretending.
        assert!(delete_file(&mut conn, &ours.to_string_lossy()).is_err());

        let _ = std::fs::remove_dir_all(&inside);
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// D228: one file can be two tracks, and deleting the one's took the
    /// other's. A root inside another root is the plain way to it: both have a
    /// row for what is in the inner one. So is a root by another name.
    #[test]
    fn a_file_another_track_plays_is_not_deleted() {
        let dir = scratch("delete-shared");
        let (music, again) = (dir.join("Music"), dir.join("Again"));
        let party = music.join("Party");
        std::fs::create_dir_all(&party).unwrap();
        crate::platform::link_folder(&music, &again);
        let song = party.join("Song.mp3");
        for file in [&song, &music.join("Song.mp3")] {
            std::fs::write(file, b"x").unwrap();
        }
        let (mut conn, _) = fixture(&music.to_string_lossy(), 0);
        let in_music = Path::new("Party").join("Song.mp3");
        for (id, root) in [(2, &party), (3, &again)] {
            conn.execute(
                "INSERT INTO library_roots (id, label, path) VALUES (?1, 'more', ?2)",
                params![id, root.to_string_lossy()],
            )
            .unwrap();
        }
        let add = |conn: &Connection, root: i64, rel: &Path, title: &str| {
            conn.execute(
                "INSERT INTO media (root_id, relpath, kind, title, added_at)
                 VALUES (?1, ?2, 'audio', ?3, 0)",
                params![root, rel.to_string_lossy(), title],
            )
            .unwrap();
            conn.last_insert_rowid()
        };
        // A file of the same name elsewhere is another file, and in no way.
        add(&conn, 1, Path::new("Song.mp3"), "beside it");
        let asked = song.to_string_lossy().into_owned();
        for (root, rel, title) in [
            (1, in_music.as_path(), "by the outer root"),
            (2, Path::new("Song.mp3"), "come back"),
            (3, in_music.as_path(), "by another name"),
        ] {
            let other = add(&conn, root, rel, title);
            let said = delete_file(&mut conn, &asked).unwrap_err().to_string();
            assert!(said.contains(title), "{said}");
            assert!(song.is_file(), "{title}");
            remove(&mut conn, other).unwrap();
        }
        // In other capitals, where the disk takes them for one name.
        if party.join("SONG.mp3").is_file() {
            let other = add(&conn, 2, Path::new("SONG.mp3"), "in capitals");
            let said = delete_file(&mut conn, &asked).unwrap_err().to_string();
            assert!(said.contains("in capitals"), "{said}");
            remove(&mut conn, other).unwrap();
        }
        assert!(song.is_file());

        // By way of a link, taking it out does not let this file go here: the
        // name that is left is refused (D227), so nothing says that it does.
        let fav = music.join("Fav");
        crate::platform::link_folder(&party, &fav);
        let other = add(&conn, 1, &Path::new("Fav").join("Song.mp3"), "a favourite");
        let said = delete_file(&mut conn, &asked).unwrap_err().to_string();
        assert!(said.contains("a favourite"), "{said}");
        assert!(said.contains("deleted where it is"), "{said}");
        remove(&mut conn, other).unwrap();
        let _ = std::fs::remove_dir(&fav).or_else(|_| std::fs::remove_file(&fav));

        // A root that is out is not asked: it could take its time (D218).
        add(&conn, 3, &in_music, "on a drive that is out");
        let out = again.to_string_lossy().into_owned();
        lend(&mut conn, |db| {
            super::delete_file(db, &asked, |root| root == out).unwrap()
        });
        assert!(!song.exists());
        assert!(music.join("Song.mp3").is_file());
        let _ = std::fs::remove_dir(&again).or_else(|_| std::fs::remove_file(&again));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D227: a delete takes the file it was asked about, by that file's own
    /// name. Behind a link in the library lies a file whose name was in no
    /// dialog, and it was that one that went.
    #[test]
    fn a_delete_does_not_go_through_a_link() {
        let dir = scratch("delete-link");
        let root = dir.join("Music");
        for folder in ["Music/Songs", "Elsewhere"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let song = root.join("Songs").join("song.mp3");
        let theirs = dir.join("Elsewhere").join("song.mp3");
        for file in [&song, &theirs] {
            std::fs::write(file, b"x").unwrap();
        }
        let links = [
            (root.join("Songs"), root.join("Fav")),
            (dir.join("Elsewhere"), root.join("Out")),
            (root.clone(), dir.join("Chosen")),
        ];
        for (to, at) in &links {
            crate::platform::link_folder(to, at);
        }
        let (mut conn, _) = fixture(&root.to_string_lossy(), 0);

        for way in ["Fav", "Out"] {
            let asked = root.join(way).join("song.mp3");
            assert!(asked.is_file(), "the link does not work");
            let said = delete_file(&mut conn, &asked.to_string_lossy())
                .unwrap_err()
                .to_string();
            assert!(said.contains("is a link to"), "{said}");
            assert!(song.is_file() && theirs.is_file(), "{way}");
        }

        // A root may be a link itself: it is the folder a person chose.
        let (mut chosen, _) = fixture(&dir.join("Chosen").to_string_lossy(), 0);
        let asked = dir.join("Chosen").join("Songs").join("song.mp3");
        // Written under no root of this library, wherever it leads.
        assert!(delete_file(&mut conn, &asked.to_string_lossy()).is_err());
        assert!(song.is_file());
        delete_file(&mut chosen, &asked.to_string_lossy()).unwrap();
        assert!(!song.exists());

        for (_, at) in &links {
            let _ = std::fs::remove_dir(at).or_else(|_| std::fs::remove_file(at));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D218: a delete asks the root its path is written under and no other,
    /// one of which may be a server that has gone. A root whose name only
    /// begins the same is one of the others, and of two that hold the path it
    /// is the inner one.
    #[test]
    fn a_delete_asks_its_own_root_only() {
        let roots = ["/server", "/stick/hp", "/stick/hp2", "/stick/hp/in"].map(String::from);
        let its = |path| under(&roots, Path::new(path)).map(|(root, _)| root.to_str().unwrap());
        assert_eq!(its("/stick/hp2/a.mp3"), Some("/stick/hp2"));
        assert_eq!(its("/stick/hp/a.mp3"), Some("/stick/hp"));
        assert_eq!(its("/stick/hp/in/a.mp3"), Some("/stick/hp/in"));
        assert_eq!(its("/elsewhere/a.mp3"), None);
    }

    fn id_of(conn: &Connection, title: &str) -> i64 {
        conn.query_row("SELECT id FROM media WHERE title = ?1", [title], |r| {
            r.get(0)
        })
        .unwrap()
    }

    /// Every removal on record: root, relpath, size.
    fn removals(conn: &Connection) -> Vec<(i64, String, i64)> {
        conn.prepare("SELECT root_id, relpath, filesize FROM removed ORDER BY root_id, relpath")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    /// D213: the record carries the size the file has on disk when it is
    /// removed, which is what the watch will find there, and not the size
    /// its row had; and a second removal at that path rewrites it.
    #[test]
    fn a_removed_track_is_remembered_at_the_size_its_file_has_now() {
        let dir = scratch("remembered");
        std::fs::write(dir.join("0.mp3"), b"12345").unwrap();
        let (mut conn, _) = fixture(&dir.to_string_lossy(), 1);
        // A row gone stale: the file was written again since it was read.
        conn.execute("UPDATE media SET filesize = 3", []).unwrap();

        let id = id_of(&conn, "track 0");
        remove(&mut conn, id).unwrap();
        assert_eq!(removals(&conn), [(1, "0.mp3".to_string(), 5)]);

        // Back as a row, as a click on its root brings it; written again at
        // another size; removed again.
        conn.execute(
            "INSERT INTO media (root_id, relpath, kind, title, filesize, added_at)
             VALUES (1, '0.mp3', 'audio', 'track 0', 5, 0)",
            [],
        )
        .unwrap();
        std::fs::write(dir.join("0.mp3"), b"12345678").unwrap();
        let id = id_of(&conn, "track 0");
        remove(&mut conn, id).unwrap();
        assert_eq!(removals(&conn), [(1, "0.mp3".to_string(), 8)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D213: a row whose file had already gone when it was removed is not
    /// remembered, by the *moved or deleted?* button or by a prune, and an
    /// older removal on record at its path goes with it. Remembered, a file
    /// moved away, its row dropped, and moved back would be kept out.
    #[test]
    fn a_row_whose_file_has_gone_is_not_remembered() {
        let dir = scratch("gone-not-remembered");
        let (mut conn, _) = fixture(&dir.to_string_lossy(), 3); // no file for any
        conn.execute("UPDATE media SET filesize = 4", []).unwrap();
        conn.execute(
            "INSERT INTO removed (root_id, relpath, filesize) VALUES (1, '0.mp3', 4)",
            [],
        )
        .unwrap();

        let id = id_of(&conn, "track 1");
        remove(&mut conn, id).unwrap();
        assert_eq!(prune(&mut conn, 1).unwrap(), 2);
        assert!(titles(&conn).is_empty());
        assert!(removals(&conn).is_empty(), "{:?}", removals(&conn));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D213, D28: a drive that is out is away, not gone. A track removed
    /// while its root is not there is remembered at the size its row had,
    /// which is all there is to go by; a row that never had a size leaves no
    /// record, and an older one at its path goes.
    #[test]
    fn a_track_removed_while_its_drive_is_out_is_remembered_at_its_rows_size() {
        let (mut conn, _) = fixture("/definitely/not/mounted", 2);
        conn.execute("UPDATE media SET filesize = 7 WHERE title = 'track 0'", [])
            .unwrap();
        conn.execute(
            "INSERT INTO removed (root_id, relpath, filesize) VALUES (1, '1.mp3', 9)",
            [],
        )
        .unwrap();

        let ids = [id_of(&conn, "track 0"), id_of(&conn, "track 1")];
        remove_many(&mut conn, &ids).unwrap();
        assert_eq!(removals(&conn), [(1, "0.mp3".to_string(), 7)]);
    }

    /// D213, D84: the record is written in the removal's transaction, so a
    /// selection that fails remembers nothing, as it removes nothing.
    /// (`remove_many_is_all_or_nothing` has rows with no file and no size,
    /// which leave no record however it ends.)
    #[test]
    fn a_selection_that_fails_remembers_nothing() {
        let dir = scratch("selection-fails");
        std::fs::write(dir.join("0.mp3"), b"x").unwrap();
        std::fs::write(dir.join("1.mp3"), b"xx").unwrap();
        let (mut conn, _) = fixture(&dir.to_string_lossy(), 2);
        let ids = [id_of(&conn, "track 0"), id_of(&conn, "track 1"), 99];

        assert!(remove_many(&mut conn, &ids).is_err());
        assert_eq!(titles(&conn), ["track 0", "track 1"]);
        assert!(removals(&conn).is_empty(), "{:?}", removals(&conn));

        // The same two without the stranger are remembered, so the nothing
        // above is the rollback's.
        remove_many(&mut conn, &ids[..2]).unwrap();
        assert_eq!(
            removals(&conn),
            [(1, "0.mp3".to_string(), 1), (1, "1.mp3".to_string(), 2)]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D213: a removal is forgotten when its file has gone, and only then.
    #[test]
    fn only_a_removal_whose_file_has_gone_is_forgotten() {
        let dir = scratch("forget");
        std::fs::write(dir.join("0.mp3"), b"x").unwrap();
        std::fs::write(dir.join("1.mp3"), b"xx").unwrap();
        let (mut conn, _) = fixture(&dir.to_string_lossy(), 2);
        let ids = [id_of(&conn, "track 0"), id_of(&conn, "track 1")];
        remove_many(&mut conn, &ids).unwrap();

        // Both files are where they were: nothing to forget.
        assert_eq!(forget_gone(&mut conn, 1).unwrap(), 0);
        assert_eq!(removals(&conn).len(), 2);

        std::fs::remove_file(dir.join("0.mp3")).unwrap();
        assert_eq!(forget_gone(&mut conn, 1).unwrap(), 1);
        assert_eq!(removals(&conn), [(1, "1.mp3".to_string(), 2)]);
        // A root the library does not have forgets nothing.
        assert_eq!(forget_gone(&mut conn, 99).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D213, D28: a file on a drive that is out reads as not there, exactly
    /// as a deleted one does, so the root is asked too. Unplugged is not
    /// gone, and the removal is still on record when the drive is back.
    #[test]
    fn a_root_that_is_not_there_forgets_no_removal() {
        let dir = scratch("forget-root-out");
        std::fs::write(dir.join("0.mp3"), b"x").unwrap();
        let (mut conn, _) = fixture(&dir.to_string_lossy(), 1);
        let id = id_of(&conn, "track 0");
        remove(&mut conn, id).unwrap();

        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(forget_gone(&mut conn, 1).unwrap(), 0);
        assert_eq!(removals(&conn), [(1, "0.mp3".to_string(), 1)]);
    }

    /// D213: gone is the operating system's word that a file is not there,
    /// and nothing less. A file it cannot be asked about, as under a drive
    /// left mounted and dead where every read is an error (#275), is away,
    /// though its root's folder is there: a track removed then is remembered
    /// at the size its row had, and the removal is not forgotten. A name no
    /// file can have stands in for the read that fails.
    #[test]
    fn a_file_that_cannot_be_asked_about_is_away_not_gone() {
        let dir = scratch("cannot-be-asked");
        let (mut conn, _) = fixture(&dir.to_string_lossy(), 1);
        let unaskable = "no\0such name.mp3";
        conn.execute("UPDATE media SET relpath = ?1, filesize = 6", [unaskable])
            .unwrap();
        // Neither there nor not there: the asking itself fails.
        assert!(dir.is_dir());
        assert!(dir.join(unaskable).try_exists().is_err());

        let id = id_of(&conn, "track 0");
        remove(&mut conn, id).unwrap();
        assert_eq!(removals(&conn), [(1, unaskable.to_string(), 6)]);

        assert_eq!(forget_gone(&mut conn, 1).unwrap(), 0);
        assert_eq!(removals(&conn), [(1, unaskable.to_string(), 6)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Something for a test to share between its own hands and what it does
    /// while a root is asked about.
    fn shared(conn: Connection) -> std::rc::Rc<Db> {
        std::rc::Rc::new(Db(std::sync::Mutex::new(conn)))
    }

    /// D218: a root can take half a minute to say whether it is there, and
    /// every window waits for whoever holds the database. Nothing here holds
    /// it while a root is asked.
    #[test]
    fn the_database_is_let_go_while_a_root_is_asked_about() {
        let dir = scratch("lock-free");
        for i in 0..2 {
            std::fs::write(dir.join(format!("{i}.mp3")), b"x").unwrap();
        }
        let (conn, _) = fixture(&dir.to_string_lossy(), 5); // 2, 3 and 4 have no file
        conn.execute(
            "INSERT INTO removed (root_id, relpath, filesize) VALUES (1, 'left.mp3', 4)",
            [],
        )
        .unwrap();
        let ids: Vec<i64> = (0..5)
            .map(|i| id_of(&conn, &format!("track {i}")))
            .collect();
        let db = shared(conn);
        let free = || {
            let db = db.clone();
            move |n| assert!(db.0.try_lock().is_ok(), "held at asking {n}")
        };

        let (gone, asked) = drives::during::asks(free(), || super::missing(&db, 1));
        assert_eq!((gone.unwrap().len(), asked), (3, 2));
        let (forgotten, asked) = drives::during::asks(free(), || super::forget_gone(&db, 1));
        assert_eq!((forgotten.unwrap(), asked), (1, 1));
        let (taken, asked) =
            drives::during::asks(free(), || super::remove_many(&db, &[ids[0], ids[2]]));
        assert_eq!(taken.unwrap().len(), 2);
        assert!(asked > 0);
        let (dropped, asked) = drives::during::asks(free(), || super::prune(&db, 1));
        assert_eq!(dropped.unwrap(), 2);
        assert!(asked > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D218: what was asked about may not be what is there when the answer
    /// is used. While a prune asks, one file comes back and another row's id
    /// goes to a different track, as SQLite gives a removed row's id to the
    /// next one. Neither is pruned; the third, still gone, is.
    #[test]
    fn a_prune_takes_only_what_is_still_gone_when_it_is_taken() {
        let dir = scratch("prune-while-asked");
        let (conn, _) = fixture(&dir.to_string_lossy(), 3);
        let reused = id_of(&conn, "track 1");
        let db = shared(conn);
        let (db2, back) = (db.clone(), dir.join("0.mp3"));
        // The third asking is after the missing are listed and looked up.
        let meanwhile = move |n| {
            if n != 3 {
                return;
            }
            std::fs::write(&back, b"x").unwrap();
            let conn = db2.0.lock().unwrap();
            conn.execute("DELETE FROM media WHERE id = ?1", [reused])
                .unwrap();
            conn.execute(
                "INSERT INTO media (id, root_id, relpath, kind, title, added_at)
                 VALUES (?1, 1, 'another.mp3', 'audio', 'another', 0)",
                [reused],
            )
            .unwrap();
        };
        let (dropped, _) = drives::during::asks(meanwhile, || super::prune(&db, 1));
        assert_eq!(dropped.unwrap(), 1);
        assert_eq!(titles(&db.0.lock().unwrap()), ["another", "track 0"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D218, D28: a drive pulled while its files are asked about has none
    /// missing, however many it had already failed to give up.
    #[test]
    fn a_drive_pulled_while_its_files_are_asked_about_has_none_missing() {
        let dir = scratch("pulled-while-missing");
        let (conn, _) = fixture(&dir.to_string_lossy(), 3);
        let db = shared(conn);
        let pulled = dir.clone();
        let pull = move |n| {
            if n == 2 {
                std::fs::remove_dir_all(&pulled).unwrap();
            }
        };
        let (gone, asked) = drives::during::asks(pull, || super::missing(&db, 1));
        assert_eq!(asked, 2);
        assert!(gone.unwrap().is_empty());
    }

    /// D213, D218: and a checked selection removed as its drive goes is
    /// remembered. The first file answered, so it is by the size it has; the
    /// second is away and not gone, so it is by the size its row had.
    #[test]
    fn a_drive_pulled_part_way_through_a_removal_leaves_files_that_are_away() {
        let dir = scratch("pulled-while-removing");
        std::fs::write(dir.join("0.mp3"), b"12345").unwrap();
        let (conn, _) = fixture(&dir.to_string_lossy(), 2);
        conn.execute("UPDATE media SET filesize = 9", []).unwrap();
        let ids = [id_of(&conn, "track 0"), id_of(&conn, "track 1")];
        let db = shared(conn);
        let pulled = dir.clone();
        let pull = move |n| {
            if n == 2 {
                std::fs::remove_dir_all(&pulled).unwrap();
            }
        };
        let (taken, _) = drives::during::asks(pull, || super::remove_many(&db, &ids));
        assert_eq!(taken.unwrap().len(), 2);
        assert_eq!(
            removals(&db.0.lock().unwrap()),
            [(1, "0.mp3".to_string(), 5), (1, "1.mp3".to_string(), 9)]
        );
    }

    /// D213, D218: the removal that is forgotten is the one that was asked
    /// about. Another file at that path, removed and kept while the disk
    /// was being asked, leaves a record of its own, and that one stays.
    #[test]
    fn a_removal_made_while_the_disk_is_asked_is_not_forgotten() {
        let dir = scratch("forget-while-asked");
        let (conn, _) = fixture(&dir.to_string_lossy(), 0);
        for (rel, size) in [("0.mp3", 4), ("1.mp3", 4)] {
            conn.execute(
                "INSERT INTO removed (root_id, relpath, filesize) VALUES (1, ?1, ?2)",
                params![rel, size],
            )
            .unwrap();
        }
        let db = shared(conn);
        let db2 = db.clone();
        let meanwhile = move |_| {
            let conn = db2.0.lock().unwrap();
            conn.execute(
                "UPDATE removed SET filesize = 7 WHERE relpath = '1.mp3'",
                [],
            )
            .unwrap();
        };
        let (forgotten, _) = drives::during::asks(meanwhile, || super::forget_gone(&db, 1));
        assert_eq!(forgotten.unwrap(), 1);
        assert_eq!(
            removals(&db.0.lock().unwrap()),
            [(1, "1.mp3".to_string(), 7)]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
