//! Download again… (#164, D220): a damaged track's file goes, and a new one
//! comes down for the same row.
//!
//! The row is what a person has made of the track: its place in their
//! playlists, its own EQ (D178), what it was played. So the row stays, with
//! no file, and the download carries its id (`jobs.replaces`). It has to,
//! because nothing else ties the two together: a finished download finds its
//! row by where its file is (`jobs::record_media`), and the new file is only
//! where the old one was when neither the site nor the person has renamed it
//! since.
//!
//! Between the two the row is a track whose file has gone, which the app has
//! had ways to live with since #78. Three things are said for it here and
//! nowhere else: it is not counted among the files that have gone while its
//! download is on its way (`library::missing`), its mark stays on it until
//! something lands, so the row goes on offering the way out, and Main and the
//! video window are told to let go of it.

use crate::db::{self, Db, DbError};
use crate::pipeline;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;
use tauri::{AppHandle, Emitter, Manager};

/// What the video window hears when the file it may be showing was deleted to
/// be downloaded again. Main has `player:removed` for it: Main lets go of a
/// track without a word, and the video window says why (D69).
pub const REFETCH_EVENT: &str = "hp://refetch";

/// The mark's reason once the old file has gone. It outlasts a Cancel and a
/// download that fails for good, and stays true through both.
const DELETED: &str = "its file was deleted to download it again.";

fn refuse<T>(why: impl Into<String>) -> Result<T, DbError> {
    Err(DbError::Io(why.into()))
}

/// The track Download again… was pressed on.
struct Track {
    title: String,
    kind: String,
    root_id: i64,
    root: String,
    relpath: String,
}

fn track_of(conn: &Connection, id: i64) -> Result<Option<Track>, DbError> {
    Ok(conn
        .query_row(
            "SELECT m.title, m.kind, m.root_id, r.path, m.relpath FROM media m
             JOIN library_roots r ON r.id = m.root_id WHERE m.id = ?1",
            [id],
            |r| {
                Ok(Track {
                    title: r.get(0)?,
                    kind: r.get(1)?,
                    root_id: r.get(2)?,
                    root: r.get(3)?,
                    relpath: r.get(4)?,
                })
            },
        )
        .optional()?)
}

/// The link a file came from and the video it is, by the `[id]` in its name:
/// the newest job that knew that video. The id is matched to the letter. It
/// is what a file is about to be deleted for, and two ids can differ in
/// nothing but case.
fn link_of(conn: &Connection, relpath: &str) -> Result<Option<(String, String)>, DbError> {
    Ok(conn
        .query_row(
            "SELECT url, video_id FROM jobs
              WHERE video_id IS NOT NULL AND instr(?1, '[' || video_id || ']') > 0
              ORDER BY id DESC LIMIT 1",
            [relpath],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

/// Another track's file that a download of this video would find and stop at
/// (`pipeline::import_job`), and so never fetch one: the finished file of the
/// same kind, under the same root.
fn twin_of(
    conn: &Connection,
    id: i64,
    track: &Track,
    video_id: &str,
) -> Result<Option<String>, DbError> {
    let mut st = conn.prepare("SELECT relpath FROM media WHERE root_id = ?1 AND id != ?2")?;
    let rows = st.query_map(params![track.root_id, id], |r| r.get::<_, String>(0))?;
    for rel in rows.filter_map(|r| r.ok()) {
        let p = Path::new(&track.root).join(rel);
        let finished = if track.kind == "video" {
            pipeline::is_video_container(&p)
        } else {
            p.extension().is_some_and(|e| e == "mp3")
        };
        if finished && pipeline::video_id_of(&p).as_deref() == Some(video_id) && p.is_file() {
            return Ok(Some(p.to_string_lossy().into_owned()));
        }
    }
    Ok(None)
}

/// Queue a new file for a track and delete the old one, or do neither.
///
/// `agreed` is the path the dialog named and the person said yes to (D83);
/// no other file is deleted, so a row whose file has gone is asked for with
/// none, and one that turns out to be there after all is left alone.
///
/// The job is written first and committed last, with the delete between
/// them. A link that cannot be queued leaves the file, and a file that cannot
/// be deleted leaves the queue. If the app dies in between, the job was never
/// written and the row is a track whose file has gone, still marked, still
/// offering this. The other order would leave the job and the damaged file
/// together, and the job would find that file by its `[id]` and call it the
/// finished download.
fn queue(
    conn: &mut Connection,
    id: i64,
    agreed: Option<&str>,
    delete: impl FnOnce(&Connection, &str) -> Result<(), DbError>,
) -> Result<(), DbError> {
    let Some(track) = track_of(conn, id)? else {
        return refuse("That track is not in the library any more.");
    };
    // Out is not gone (D28, D143): there is nothing to delete there now, and
    // nowhere to put a new one.
    if !Path::new(&track.root).is_dir() {
        return refuse(format!(
            "{} is not there. If it is on a drive, plug the drive in and try again.",
            track.root
        ));
    }
    let Some((url, video_id)) = link_of(conn, &track.relpath)? else {
        return refuse(format!(
            "“{}” didn't come from a download, so there is no link to fetch it from.",
            track.title
        ));
    };
    let url = pipeline::validate_url(&url).map_err(|e| DbError::Io(e.to_string()))?;
    let want_video = track.kind == "video";

    // One download of it at a time, this row's own or one for the same file.
    let on_its_way: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM jobs
           WHERE status IN ('queued', 'running', 'paused')
             AND (replaces = ?1 OR ((video_id = ?2 OR url = ?3)
                                    AND want_video = ?4 AND download_root = ?5)))",
        params![id, video_id, url, want_video as i64, track.root],
        |r| r.get(0),
    )?;
    if on_its_way {
        return refuse(format!(
            "“{}” is in Downloads already. Let that one finish, or cancel it, first.",
            track.title
        ));
    }
    if let Some(twin) = twin_of(conn, id, &track, &video_id)? {
        return refuse(format!(
            "The library has this video a second time, at {twin}, and a download would stop at that file. Take that track out of the library first, and this one can have its file. Nothing was deleted."
        ));
    }

    let file = Path::new(&track.root)
        .join(&track.relpath)
        .to_string_lossy()
        .into_owned();
    let there = Path::new(&file)
        .try_exists()
        .map_err(|e| DbError::Io(format!("{file} could not be looked at: {e}")))?;
    if there && agreed != Some(file.as_str()) {
        return refuse(format!(
            "There is a file at {file}, and it was not the one you were asked about, so nothing was deleted. Try again."
        ));
    }

    let tx = conn.transaction()?;
    // A failed try for this row gives way to this one, so Downloads has one
    // line for the track.
    tx.execute(
        "DELETE FROM jobs WHERE replaces = ?1 AND status = 'failed'",
        [id],
    )?;
    // For the folder the row is in, not the one chosen for new downloads
    // (D136): this is that track's file. Its name and id are known, so the
    // line in Downloads reads as the track from the start, and the folder
    // watch leaves the new file to the pipeline from its first byte (D137).
    tx.execute(
        "INSERT INTO jobs (url, want_video, want_audio, status, stage, title, video_id,
                           created_at, updated_at, download_root, replaces)
         VALUES (?1, ?2, ?3, 'queued', 'probe', ?4, ?5, ?6, ?6, ?7, ?8)",
        params![
            url,
            want_video as i64,
            !want_video as i64,
            track.title,
            video_id,
            db::now(),
            track.root,
            id
        ],
    )?;
    if there {
        tx.execute(
            "UPDATE media SET integrity = 'unreadable', integrity_note = ?2 WHERE id = ?1",
            params![id, DELETED],
        )?;
        delete(&tx, &file)?;
    }
    tx.commit()?;
    Ok(())
}

/// Download again… as one command. What the windows are told follows the
/// commit, so nothing stops playing for a delete that did not happen. The
/// app's own reading does not stand in the delete's way: both ways a player
/// reads a file (D185) open it for a moment at a time, and share it.
pub fn download_again(app: &AppHandle, id: i64, agreed: Option<&str>) -> Result<(), DbError> {
    {
        let db = app.state::<Db>();
        let mut conn = db.0.lock().unwrap();
        queue(&mut conn, id, agreed, crate::library::delete_file)?;
    }
    let _ = app.emit_to("main", "player:removed", id);
    let _ = app.emit_to("video", REFETCH_EVENT, id);
    app.state::<crate::jobs::RunnerHandle>().notify.notify_one();
    let _ = app.emit("jobs-changed", ());
    let _ = app.emit("library-changed", ());
    Ok(())
}

/// Land a finished download on the row it was queued for, if it was queued
/// for one: `None` is a download like any other, and `jobs::record_media`
/// goes on to find or make its row.
///
/// Asked of the database and not of the job the runner holds. The track may
/// have been removed while its download ran, and its id given to another.
///
/// Everything the row says of the file is the new file's, wherever it is now
/// and whatever it is called. What was hashed, and the mark, were the old
/// one's; `integrity::at_import` reads the new one next and says what it
/// makes of it.
pub fn land(
    conn: &Connection,
    job_id: i64,
    root_id: i64,
    relpath: &str,
    file: &pipeline::Track,
) -> Result<Option<i64>, DbError> {
    let queued_for: Option<(i64, i64)> = conn
        .query_row(
            "SELECT replaces, created_at FROM jobs WHERE id = ?1 AND replaces IS NOT NULL",
            [job_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((id, asked_at)) = queued_for else {
        return Ok(None);
    };
    // Its callers hold the lock and no transaction.
    let tx = conn.unchecked_transaction()?;
    let other: Option<(i64, i64, String)> = tx
        .query_row(
            "SELECT id, added_at, title FROM media
              WHERE root_id = ?1 AND relpath = ?2 AND id != ?3",
            params![root_id, relpath, id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    if let Some((other, added_at, title)) = other {
        // A track that was here before this was asked for is another track,
        // with its own lists and its own EQ, and it keeps its row. This one
        // is left as it is, and the job says what is in the way.
        if added_at <= asked_at {
            return refuse(format!(
                "the library has that file already, as “{title}”. Take that track out of the library, then Retry, and this one gets the file"
            ));
        }
        // One that came since is this download's own file, taken for a new
        // track by a rescan while it was on its way.
        db::fold_media(&tx, other, id)?;
    }
    tx.execute(
        "UPDATE media SET root_id = ?2, relpath = ?3, kind = ?4, title = ?5, uploader = ?6,
                          duration_s = ?7, container = ?8, filesize = ?9, bitrate_kbps = NULL,
                          sha256 = NULL, verified_at = NULL,
                          integrity = NULL, integrity_note = NULL
          WHERE id = ?1",
        params![
            id,
            root_id,
            relpath,
            file.kind,
            file.title,
            file.uploader,
            file.duration_s,
            Path::new(&file.path).extension().and_then(|e| e.to_str()),
            file.filesize as i64,
        ],
    )?;
    tx.commit()?;
    Ok(Some(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{eq_presets, library, playlist};
    use std::path::PathBuf;

    const LINK: &str = "https://www.youtube.com/watch?v=abc123";

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hp-220-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("youtube")).unwrap();
        dir
    }

    /// Two songs in one list, each with a file. `song` is the damaged one:
    /// row 1, downloaded from `LINK`, marked by a check, with its own EQ.
    fn library(dir: &Path) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(db::schema_for_tests()).unwrap();
        conn.execute(
            "INSERT INTO library_roots (id, label, path) VALUES (1, 'lib', ?1)",
            [dir.to_string_lossy()],
        )
        .unwrap();
        let list = playlist::create(&conn, "storm").unwrap();
        for name in ["Song [abc123].mp3", "Other [zzz].mp3"] {
            add(&conn, dir, name, 10);
            playlist::add(&conn, list, conn.last_insert_rowid()).unwrap();
        }
        conn.execute(
            "INSERT INTO jobs (url, status, video_id, created_at, updated_at)
             VALUES (?1, 'done', 'abc123', 10, 10)",
            [LINK],
        )
        .unwrap();
        conn.execute(
            "UPDATE media SET integrity = 'changed', integrity_note = 'was', sha256 = 'old',
                              verified_at = 20 WHERE id = 1",
            [],
        )
        .unwrap();
        eq_presets::set_for_track(&conn, 1, -3.0, &[1.0; 10]).unwrap();
        conn
    }

    /// A file under `youtube` and its row, by the name it has there.
    fn add(conn: &Connection, dir: &Path, name: &str, added_at: i64) -> i64 {
        let rel = Path::new("youtube").join(name);
        std::fs::write(dir.join(&rel), b"damaged").unwrap();
        let kind = if name.ends_with(".mp4") {
            "video"
        } else {
            "audio"
        };
        conn.execute(
            "INSERT INTO media (root_id, relpath, kind, title, filesize, added_at)
             VALUES (1, ?1, ?2, ?3, 7, ?4)",
            params![rel.to_string_lossy(), kind, name, added_at],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    fn path_of(conn: &Connection, id: i64) -> String {
        let t = track_of(conn, id).unwrap().unwrap();
        Path::new(&t.root)
            .join(t.relpath)
            .to_string_lossy()
            .into_owned()
    }

    /// The button, pressed and agreed to.
    fn press(conn: &mut Connection, id: i64) -> Result<(), DbError> {
        let file = path_of(conn, id);
        queue(conn, id, Some(&file), library::delete_file)
    }

    /// The jobs that are for a row: id, status, which row.
    fn queued(conn: &Connection) -> Vec<(i64, String, i64)> {
        conn.prepare("SELECT id, status, replaces FROM jobs WHERE replaces IS NOT NULL ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    fn set_status(conn: &Connection, job: i64, status: &str) {
        conn.execute(
            "UPDATE jobs SET status = ?2 WHERE id = ?1",
            params![job, status],
        )
        .unwrap();
    }

    /// A finished download, as `import_job` hands it over.
    fn file(root: &Path, rel: &str, kind: &str) -> pipeline::Track {
        pipeline::Track {
            id: "abc123".into(),
            title: "The Song, Remastered".into(),
            uploader: Some("A Band".into()),
            duration_s: Some(200.0),
            path: root.join(rel).to_string_lossy().into_owned(),
            filesize: 9_000,
            kind: kind.into(),
            root: root.to_string_lossy().into_owned(),
        }
    }

    fn members(conn: &Connection, list: i64) -> Vec<i64> {
        playlist::items(conn, list)
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect()
    }

    type Row = (i64, String, String, String, Option<i64>, Option<String>);

    /// Root, relpath, kind, title, size and mark.
    fn row(conn: &Connection, id: i64) -> Row {
        conn.query_row(
            "SELECT root_id, relpath, kind, title, filesize, integrity FROM media WHERE id = ?1",
            [id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .unwrap()
    }

    /// D220, all of it but the network: the file goes, the row keeps its
    /// place and its EQ and is marked as having no file, and the download is
    /// in the queue for it, for the folder it was in. The file is being read
    /// by this app while it is deleted, as one that is playing may be.
    #[test]
    fn the_file_goes_and_the_row_stays_with_a_download_queued_for_it() {
        let dir = scratch("queue");
        let mut conn = library(&dir);
        let playing = std::fs::File::open(path_of(&conn, 1)).unwrap();
        assert!(!crate::integrity::failures(&conn).unwrap()[0].gone);

        press(&mut conn, 1).unwrap();
        drop(playing);

        assert!(!Path::new(&path_of(&conn, 1)).exists());
        assert!(Path::new(&path_of(&conn, 2)).exists());
        assert_eq!(members(&conn, 1), [1, 2]);
        assert!(eq_presets::for_track(&conn, 1).unwrap().is_some());
        let job: (String, String, i64, String, String, i64) = conn
            .query_row(
                "SELECT url, status, want_video, download_root, video_id, replaces
                 FROM jobs ORDER BY id DESC LIMIT 1",
                [],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(
            job,
            (
                LINK.into(),
                "queued".into(),
                0,
                dir.to_string_lossy().into_owned(),
                "abc123".into(),
                1
            )
        );
        // Still marked, so the row goes on offering the way out, and the
        // mark says what is so.
        let marks = crate::integrity::failures(&conn).unwrap();
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0].id, 1);
        assert_eq!(marks[0].note.as_deref(), Some(DELETED));
        assert_eq!(marks[0].url.as_deref(), Some(LINK));
        assert!(marks[0].gone);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D220: a file that cannot be deleted leaves everything as it was, the
    /// queue and the mark included.
    #[test]
    fn a_file_that_cannot_be_deleted_queues_nothing_and_changes_nothing() {
        let dir = scratch("held");
        let mut conn = library(&dir);
        let before = row(&conn, 1);
        let at = path_of(&conn, 1);
        let said = queue(&mut conn, 1, Some(&at), |_, path| {
            refuse(format!("couldn't delete {path}: another program has it"))
        })
        .unwrap_err()
        .to_string();
        assert!(said.contains("another program has it"), "{said}");
        assert!(queued(&conn).is_empty());
        assert_eq!(row(&conn, 1), before);
        assert!(Path::new(&at).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D220: whatever keeps the link out of the queue is found before the
    /// file is touched.
    #[test]
    fn a_download_that_cannot_be_queued_leaves_the_file() {
        let dir = scratch("no-queue");
        let mut conn = library(&dir);
        let refused = |conn: &mut Connection, id: i64| -> String {
            let at = path_of(conn, id);
            let said = queue(conn, id, Some(&at), |_, _| panic!("the file was touched"))
                .unwrap_err()
                .to_string();
            assert!(queued(conn).is_empty());
            said
        };
        // No job knew this one's video.
        assert!(refused(&mut conn, 2).contains("no link"));
        // A link that is not one.
        conn.execute("UPDATE jobs SET url = 'file:///etc/hosts'", [])
            .unwrap();
        assert!(refused(&mut conn, 1).contains("http"));
        // Two ids may differ only in case, and only one of them is this file.
        // The row does not offer it either.
        conn.execute("UPDATE jobs SET url = ?1, video_id = 'ABC123'", [LINK])
            .unwrap();
        assert!(refused(&mut conn, 1).contains("no link"));
        assert_eq!(crate::integrity::failures(&conn).unwrap()[0].url, None);
        // The queue cannot be written.
        conn.execute("UPDATE jobs SET video_id = 'abc123'", [])
            .unwrap();
        conn.execute_batch(
            "CREATE TRIGGER full BEFORE INSERT ON jobs
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .unwrap();
        assert!(refused(&mut conn, 1).contains("disk full"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D83: only the file the dialog named is deleted. One nobody was asked
    /// about is there, or another than the one they were asked about: it is
    /// left, and nothing is queued.
    #[test]
    fn only_the_file_that_was_agreed_to_is_deleted() {
        let dir = scratch("agreed");
        let mut conn = library(&dir);
        let other = path_of(&conn, 2);
        for agreed in [None, Some(other.as_str())] {
            assert!(queue(&mut conn, 1, agreed, library::delete_file).is_err());
            assert!(queued(&conn).is_empty());
            assert!(Path::new(&path_of(&conn, 1)).exists());
            assert!(Path::new(&other).exists());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D28: a drive that is out has not lost its files, and the row does not
    /// say that it has.
    #[test]
    fn a_track_on_a_drive_that_is_out_is_left_alone() {
        let dir = scratch("out");
        let mut conn = library(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!crate::integrity::failures(&conn).unwrap()[0].gone);
        let said = queue(&mut conn, 1, None, library::delete_file)
            .unwrap_err()
            .to_string();
        assert!(said.contains("plug the drive in"), "{said}");
        assert!(queued(&conn).is_empty());
    }

    /// One download of a file at a time: this row's own, waiting, running or
    /// paused, or a plain one for the same video, kind and folder. A failed
    /// one is not on its way; asked again, it gives its line up to the new
    /// one. With no file left nothing is deleted, and nobody need agree to
    /// anything, which is the way out after a cancel, a failure or a crash.
    #[test]
    fn it_is_asked_for_once_and_again_after_it_stopped() {
        let dir = scratch("again");
        let mut conn = library(&dir);
        press(&mut conn, 1).unwrap();
        let first = queued(&conn)[0].0;
        for status in ["queued", "running", "paused"] {
            set_status(&conn, first, status);
            let said = queue(&mut conn, 1, None, library::delete_file)
                .unwrap_err()
                .to_string();
            assert!(said.contains("in Downloads already"), "{status}: {said}");
            assert_eq!(queued(&conn).len(), 1);
        }

        set_status(&conn, first, "failed");
        queue(&mut conn, 1, None, library::delete_file).unwrap();
        let now = queued(&conn);
        assert_eq!(now.len(), 1, "{now:?}");
        assert_eq!((now[0].1.as_str(), now[0].2), ("queued", 1));

        // Cancelled: its line goes, and the link is still known.
        conn.execute("DELETE FROM jobs WHERE replaces = 1", [])
            .unwrap();
        queue(&mut conn, 1, None, library::delete_file).unwrap();
        assert_eq!(queued(&conn).len(), 1);

        // A plain download of the same video into the same folder.
        conn.execute("DELETE FROM jobs WHERE replaces = 1", [])
            .unwrap();
        for (root, want_video, refused) in [
            (dir.to_string_lossy().into_owned(), 0, true),
            (dir.to_string_lossy().into_owned(), 1, false),
            ("D:/Elsewhere".to_string(), 0, false),
        ] {
            conn.execute(
                "INSERT INTO jobs (id, url, status, want_video, created_at, updated_at, download_root)
                 VALUES (90, ?1, 'queued', ?2, 0, 0, ?3)",
                params![LINK, want_video, root],
            )
            .unwrap();
            let asked = queue(&mut conn, 1, None, library::delete_file);
            assert_eq!(asked.is_err(), refused, "{root} {want_video}");
            conn.execute("DELETE FROM jobs WHERE replaces = 1 OR id = 90", [])
                .unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D220: where the library has the same video twice, the pipeline would
    /// find the other copy by its `[id]` and fetch nothing, so nothing is
    /// deleted for it. A copy of the other kind is not in the way, and
    /// neither is one whose file has gone.
    #[test]
    fn a_second_copy_of_the_video_is_said_before_the_file_goes() {
        let dir = scratch("twin");
        let mut conn = library(&dir);
        let film = add(&conn, &dir, "Song [abc123].mp4", 10);
        let copy = add(&conn, &dir, "Song, live [abc123].mp3", 10);
        let said = press(&mut conn, 1).unwrap_err().to_string();
        assert!(said.contains(&path_of(&conn, copy)), "{said}");
        assert!(Path::new(&path_of(&conn, 1)).exists());
        assert!(queued(&conn).is_empty());

        // The film has no other film beside it.
        press(&mut conn, film).unwrap();
        let want_video: i64 = conn
            .query_row(
                "SELECT want_video FROM jobs WHERE replaces = ?1",
                [film],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(want_video, 1);

        std::fs::remove_file(path_of(&conn, copy)).unwrap();
        press(&mut conn, 1).unwrap();
        assert_eq!(queued(&conn).len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D220: the download lands on the row it was asked for from, under
    /// another name, as another kind, in another root, and the row keeps its
    /// lists, its EQ and when it came in. What was hashed and marked was the
    /// old file.
    #[test]
    fn a_download_lands_on_its_row_whatever_the_file_is_called() {
        let elsewhere = scratch("land-elsewhere");
        for (name, rel, kind) in [
            ("same", "youtube/Song [abc123].mp3", "audio"),
            (
                "renamed",
                "youtube/The Song, Remastered [abc123].mp3",
                "audio",
            ),
            ("new-id", "vimeo/The Song [999].mp3", "audio"),
            ("video", "youtube/The Song [abc123].mp4", "video"),
        ] {
            let dir = scratch(&format!("land-{name}"));
            let mut conn = library(&dir);
            conn.execute(
                "INSERT INTO library_roots (id, label, path) VALUES (2, 'other', ?1)",
                [elsewhere.to_string_lossy()],
            )
            .unwrap();
            press(&mut conn, 1).unwrap();
            let job = queued(&conn)[0].0;

            let (root_id, root) = if name == "video" {
                (2, &elsewhere)
            } else {
                (1, &dir)
            };
            let landed =
                crate::jobs::record_media(&conn, None, job, &file(root, rel, kind)).unwrap();
            assert_eq!(landed, 1, "{name}");
            assert_eq!(
                row(&conn, 1),
                (
                    root_id,
                    rel.to_string(),
                    kind.to_string(),
                    "The Song, Remastered".to_string(),
                    Some(9_000),
                    None
                ),
                "{name}"
            );
            assert_eq!(members(&conn, 1), [1, 2], "{name}");
            assert!(
                eq_presets::for_track(&conn, 1).unwrap().is_some(),
                "{name}: its own EQ"
            );
            let kept: (i64, Option<String>, Option<i64>) = conn
                .query_row(
                    "SELECT added_at, sha256, verified_at FROM media WHERE id = 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            assert_eq!(kept, (10, None, None), "{name}");
            let rows: i64 = conn
                .query_row("SELECT COUNT(*) FROM media", [], |r| r.get(0))
                .unwrap();
            assert_eq!(rows, 2, "{name}: no second row");
            let _ = std::fs::remove_dir_all(&dir);
        }
        let _ = std::fs::remove_dir_all(&elsewhere);
    }

    /// D220: where the new file is another track's, that track keeps its row
    /// and everything on it, and the job says what is in the way. Once it is
    /// out of the library, the same job lands.
    #[test]
    fn a_download_never_takes_another_tracks_row() {
        let dir = scratch("other-row");
        let mut conn = library(&dir);
        let rel = "youtube/Other [zzz].mp3";
        conn.execute("UPDATE media SET relpath = ?1 WHERE id = 2", [rel])
            .unwrap();
        press(&mut conn, 1).unwrap();
        let job = queued(&conn)[0].0;
        let (one, two) = (row(&conn, 1), row(&conn, 2));

        let said = land(&conn, job, 1, rel, &file(&dir, rel, "audio"))
            .unwrap_err()
            .to_string();
        assert!(said.contains("Other [zzz].mp3"), "{said}");
        assert_eq!((row(&conn, 1), row(&conn, 2)), (one, two));
        assert_eq!(members(&conn, 1), [1, 2]);

        library::remove(&mut conn, 2).unwrap();
        let landed = land(&conn, job, 1, rel, &file(&dir, rel, "audio")).unwrap();
        assert_eq!(landed, Some(1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D220: a rescan pressed while the download was on its way finds the
    /// new file first and makes a track of it. That is this download's own
    /// file, so there is one track and not two, in both their lists.
    #[test]
    fn a_row_a_rescan_made_of_the_new_file_is_folded_into_the_one_it_is_for() {
        let dir = scratch("rescan");
        let mut conn = library(&dir);
        press(&mut conn, 1).unwrap();
        let (job, name) = (queued(&conn)[0].0, "The Song [abc123].mp3");
        let scanned = add(&conn, &dir, name, db::now() + 1);
        let list = playlist::create(&conn, "found").unwrap();
        playlist::add(&conn, list, scanned).unwrap();

        let rel = Path::new("youtube")
            .join(name)
            .to_string_lossy()
            .into_owned();
        let landed = land(&conn, job, 1, &rel, &file(&dir, &rel, "audio")).unwrap();
        assert_eq!(landed, Some(1));
        assert_eq!(row(&conn, 1).1, rel);
        assert_eq!(members(&conn, 1), [1, 2]);
        assert_eq!(members(&conn, list), [1]);
        assert!(track_of(&conn, scanned).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D220: a track removed while its download runs is not brought back in
    /// another's row, though SQLite gives the next track its id. The
    /// download is then one like any other, and so is every plain one.
    #[test]
    fn a_download_whose_track_was_removed_lands_as_any_other() {
        let dir = scratch("removed");
        let mut conn = library(&dir);
        library::remove(&mut conn, 2).unwrap();
        press(&mut conn, 1).unwrap();
        let job = queued(&conn)[0].0;
        library::remove(&mut conn, 1).unwrap();
        let stranger = add(&conn, &dir, "Stranger [qqq].mp3", 30);
        assert_eq!(stranger, 1, "the id is handed out again");
        let before = row(&conn, stranger);

        let rel = "youtube/Song [abc123].mp3";
        let track = file(&dir, rel, "audio");
        let landed = crate::jobs::record_media(&conn, None, job, &track).unwrap();
        assert_ne!(landed, stranger);
        assert_eq!(row(&conn, stranger), before);
        assert_eq!(row(&conn, landed).1, rel);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D220: while its download is on its way, waiting, running or paused, a
    /// track is not among those whose files have gone, so a rescan and the
    /// watch count nothing and a prune takes nothing. Once it has failed, or
    /// was cancelled, it is one of them like any other.
    #[test]
    fn a_track_whose_file_is_on_its_way_is_not_counted_as_gone() {
        let dir = scratch("counted");
        let mut conn = library(&dir);
        press(&mut conn, 1).unwrap();
        let job = queued(&conn)[0].0;
        for status in ["queued", "running", "paused"] {
            set_status(&conn, job, status);
            assert!(library::missing(&conn, 1).unwrap().is_empty(), "{status}");
            assert_eq!(library::prune(&mut conn, 1).unwrap(), 0, "{status}");
        }
        set_status(&conn, job, "failed");
        assert_eq!(library::missing(&conn, 1).unwrap(), [1]);
        conn.execute("DELETE FROM jobs WHERE id = ?1", [job])
            .unwrap();
        assert_eq!(library::missing(&conn, 1).unwrap(), [1]);
        assert_eq!(library::prune(&mut conn, 1).unwrap(), 1);
        assert_eq!(members(&conn, 1), [2]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
