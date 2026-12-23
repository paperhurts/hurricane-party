//! Taking things out of the library (#78).
//!
//! Three verbs, kept apart on purpose:
//!
//!   - **`remove`**: the row goes, the file stays. Its playlist memberships go
//!     with it (the schema cascades) and each playlist closes the gap, so
//!     positions stay dense the way `playlist::remove_item` keeps them. Adding the
//!     folder or the URL again brings the row back, which is why there is no
//!     undo.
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
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct Removed {
    pub id: i64,
    pub title: String,
    /// Where the file still is. The row no longer exists to say so, and the
    /// caller's next question is whether to delete it.
    pub path: String,
}

/// Title and absolute path of one row, rebuilt from `(root, relpath)` the way
/// `playlist::MediaRow` does (D28: the absolute path is never stored).
fn lookup(conn: &Connection, id: i64) -> Result<Option<(String, String)>, DbError> {
    Ok(conn
        .query_row(
            "SELECT m.title, r.path, m.relpath FROM media m
             JOIN library_roots r ON r.id = m.root_id WHERE m.id = ?1",
            [id],
            |r| {
                let title: String = r.get(0)?;
                let root: String = r.get(1)?;
                let rel: String = r.get(2)?;
                Ok((
                    title,
                    Path::new(&root).join(rel).to_string_lossy().to_string(),
                ))
            },
        )
        .optional()?)
}

fn remove_in(tx: &Transaction, id: i64) -> Result<Removed, DbError> {
    let Some((title, path)) = lookup(tx, id)? else {
        return Err(DbError::Io(format!("track {id} is not in the library")));
    };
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
    // Every row that leaves is on the record. A library is the user's, and
    // "where did that row go?" deserves an answer from the log, not a guess.
    eprintln!("library: removed {id} ({title}) at {path}");
    Ok(Removed { id, title, path })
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
/// than everything.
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
    let plain = |p: &Path| p.to_string_lossy().replace('\\', "/").to_lowercase();
    let file = plain(file);
    rows().map_or(true, |rows| rows.iter().any(|p| plain(p) == file))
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
}
