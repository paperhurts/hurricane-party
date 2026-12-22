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

use crate::db::DbError;
use crate::playlist;
use rusqlite::{Connection, OptionalExtension, Transaction};
use serde::Serialize;
use std::path::Path;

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
    relpath: String,
    filesize: Option<i64>,
}

fn lookup(conn: &Connection, id: i64) -> Result<Option<Row>, DbError> {
    Ok(conn
        .query_row(
            "SELECT m.title, m.root_id, r.path, m.relpath, m.filesize FROM media m
             JOIN library_roots r ON r.id = m.root_id WHERE m.id = ?1",
            [id],
            |r| {
                Ok(Row {
                    title: r.get(0)?,
                    root_id: r.get(1)?,
                    root: r.get(2)?,
                    relpath: r.get(3)?,
                    filesize: r.get(4)?,
                })
            },
        )
        .optional()?)
}

fn remove_in(tx: &Transaction, id: i64) -> Result<Removed, DbError> {
    let Some(row) = lookup(tx, id)? else {
        return Err(DbError::Io(format!("track {id} is not in the library")));
    };
    // The absolute path, rebuilt the way `playlist::MediaRow` does.
    let path = Path::new(&row.root)
        .join(&row.relpath)
        .to_string_lossy()
        .to_string();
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
    remember(tx, &row)?;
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
fn remember(tx: &Connection, row: &Row) -> Result<(), DbError> {
    let at = Path::new(&row.root).join(&row.relpath);
    let size = match std::fs::metadata(&at) {
        Ok(m) if m.is_file() => Some(m.len() as i64),
        // Something else is at the path: no file to keep out.
        Ok(_) => None,
        // Gone from a root that is there: nothing to keep out, and the same
        // file put back is a file that appears (D137). The root is asked by
        // its folder, as `missing` and `forget_gone` ask it, and the three
        // change together: the empty folder a drive leaves where it was
        // mounted by hand (#275) lands here, as a root whose file has gone,
        // and not in the arm below (D213, What it costs).
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && Path::new(&row.root).is_dir() => None,
        // Its drive is out (D28, D143), or it cannot be read: away, not gone.
        Err(_) => row.filesize,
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
pub fn remove(conn: &mut Connection, id: i64) -> Result<Removed, DbError> {
    let tx = conn.transaction()?;
    let removed = remove_in(&tx, id)?;
    tx.commit()?;
    Ok(removed)
}

/// Remove a checked selection, all or nothing (D84). The files stay.
pub fn remove_many(conn: &mut Connection, ids: &[i64]) -> Result<Vec<Removed>, DbError> {
    let tx = conn.transaction()?;
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        out.push(remove_in(&tx, *id)?);
    }
    tx.commit()?;
    Ok(out)
}

/// Ids of the rows under `root_id` whose files are not on disk.
///
/// A missing *root* is not a missing file (D28: the drive is unplugged, the
/// library is fine), so a root that is not a directory reports nothing rather
/// than everything. `remember` and `forget_gone` ask a root the same way
/// (D213), so a change to how it is asked here is a change to them.
pub fn missing(conn: &Connection, root_id: i64) -> Result<Vec<i64>, DbError> {
    let root: Option<String> = conn
        .query_row(
            "SELECT path FROM library_roots WHERE id = ?1",
            [root_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(root) = root.filter(|p| Path::new(p).is_dir()) else {
        return Ok(Vec::new());
    };
    let mut st = conn.prepare("SELECT id, relpath FROM media WHERE root_id = ?1 ORDER BY id")?;
    let rows = st.query_map([root_id], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    })?;
    Ok(rows
        .filter_map(|r| r.ok())
        .filter(|(_, rel)| !Path::new(&root).join(rel).is_file())
        .map(|(id, _)| id)
        .collect())
}

/// Forget the removals under `root_id` whose files have gone (D213), so the
/// same file put back later is a file that appears (D137). Returns how many.
///
/// A removal is forgotten only on the operating system's word that its file
/// is not there, under a root that still is; the root is asked after the
/// files, so a drive pulled part way through forgets nothing (D28).
///
/// It is asked about now, not about what happened: a file that left and is
/// back by the time this runs keeps its record, whatever else has gone.
pub fn forget_gone(conn: &Connection, root_id: i64) -> Result<usize, DbError> {
    let root: Option<String> = conn
        .query_row(
            "SELECT path FROM library_roots WHERE id = ?1",
            [root_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(root) = root else {
        return Ok(0);
    };
    let gone: Vec<String> = {
        let mut st = conn.prepare("SELECT relpath FROM removed WHERE root_id = ?1")?;
        let rows = st.query_map([root_id], |r| r.get::<_, String>(0))?;
        rows.filter_map(|r| r.ok())
            // `Ok(false)` alone: a file that cannot be asked about is not gone.
            .filter(|rel| matches!(Path::new(&root).join(rel).try_exists(), Ok(false)))
            .collect()
    };
    if gone.is_empty() || !Path::new(&root).is_dir() {
        return Ok(0);
    }
    for rel in &gone {
        conn.execute(
            "DELETE FROM removed WHERE root_id = ?1 AND relpath = ?2",
            rusqlite::params![root_id, rel],
        )?;
    }
    Ok(gone.len())
}

/// Drop every row under `root_id` whose file is gone. Returns how many.
///
/// Re-checks the disk here rather than trusting a count from an earlier scan:
/// the user may have plugged the drive back in between the offer and the
/// click, and the answer has to be about now.
pub fn prune(conn: &mut Connection, root_id: i64) -> Result<usize, DbError> {
    let ids = missing(conn, root_id)?;
    let tx = conn.transaction()?;
    for id in &ids {
        remove_in(&tx, *id)?;
    }
    tx.commit()?;
    Ok(ids.len())
}

/// Delete a file from disk. Only inside a library root, only a file.
///
/// The path arrives from the webview, so the check is not a formality: a
/// track title is untrusted text, and the webview already gets no shell.
/// Both sides are canonicalized first, because `Path::starts_with` compares
/// components as written and `root\..\elsewhere\x` begins with `root`;
/// canonicalizing resolves the `..` and any junction on the way, so what is
/// compared is where the file really is. A root that is not mounted cannot
/// be canonicalized and simply does not vouch for anything.
pub fn delete_file(conn: &Connection, path: &str) -> Result<(), DbError> {
    let roots: Vec<String> = {
        let mut st = conn.prepare("SELECT path FROM library_roots")?;
        let rows = st.query_map([], |r| r.get::<_, String>(0))?;
        rows.filter_map(|r| r.ok()).collect()
    };
    let real = std::fs::canonicalize(path)
        .map_err(|e| DbError::Io(format!("{path} is not there: {e}")))?;
    let inside = roots
        .iter()
        .filter_map(|r| std::fs::canonicalize(r).ok())
        .any(|r| real.starts_with(&r));
    if !inside {
        return Err(DbError::Io(format!(
            "{path} is not inside a library folder, so this app will not delete it"
        )));
    }
    if !real.is_file() {
        return Err(DbError::Io(format!("{path} is not a file")));
    }
    std::fs::remove_file(&real).map_err(|e| DbError::Io(format!("couldn't delete {path}: {e}")))?;
    // The one destructive action, on the record beside the removals.
    eprintln!("library: deleted file {path}");
    Ok(())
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
    let esc = video_id
        .replace('\\', "\\\\")
        .replace('_', "\\_")
        .replace('%', "\\%");
    let mut out = Held::default();
    let Ok(mut st) =
        conn.prepare(r"SELECT DISTINCT kind FROM media WHERE relpath LIKE ?1 ESCAPE '\'")
    else {
        return out;
    };
    let Ok(kinds) = st.query_map([format!("%[{esc}]%")], |r| r.get::<_, String>(0)) else {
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

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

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

        assert_eq!(missing(&conn, 1).unwrap().len(), 1);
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

        let ids = missing(&conn, 1).unwrap();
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
        let (conn, _) = fixture("/definitely/not/mounted", 3);
        assert!(missing(&conn, 1).unwrap().is_empty());
    }

    #[test]
    fn delete_file_stays_inside_the_library_roots() {
        let inside = scratch("delete-inside");
        let outside = scratch("delete-outside");
        std::fs::write(inside.join("keep.mp3"), b"x").unwrap();
        std::fs::write(outside.join("mine.mp3"), b"x").unwrap();
        let (conn, _) = fixture(&inside.to_string_lossy(), 0);

        let elsewhere = outside.join("mine.mp3");
        assert!(delete_file(&conn, &elsewhere.to_string_lossy()).is_err());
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
        assert!(delete_file(&conn, &dressed.to_string_lossy()).is_err());
        assert!(
            elsewhere.is_file(),
            "a traversal out of the root must survive"
        );

        // A folder is not a file, even inside the root.
        assert!(delete_file(&conn, &inside.to_string_lossy()).is_err());
        assert!(inside.is_dir());

        let ours = inside.join("keep.mp3");
        delete_file(&conn, &ours.to_string_lossy()).unwrap();
        assert!(!ours.exists());
        // Gone is gone: a second delete says so instead of pretending.
        assert!(delete_file(&conn, &ours.to_string_lossy()).is_err());

        let _ = std::fs::remove_dir_all(&inside);
        let _ = std::fs::remove_dir_all(&outside);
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
        assert_eq!(forget_gone(&conn, 1).unwrap(), 0);
        assert_eq!(removals(&conn).len(), 2);

        std::fs::remove_file(dir.join("0.mp3")).unwrap();
        assert_eq!(forget_gone(&conn, 1).unwrap(), 1);
        assert_eq!(removals(&conn), [(1, "1.mp3".to_string(), 2)]);
        // A root the library does not have forgets nothing.
        assert_eq!(forget_gone(&conn, 99).unwrap(), 0);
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
        assert_eq!(forget_gone(&conn, 1).unwrap(), 0);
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

        assert_eq!(forget_gone(&conn, 1).unwrap(), 0);
        assert_eq!(removals(&conn), [(1, unaskable.to_string(), 6)]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
