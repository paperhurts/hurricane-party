//! Download again… (#164, D220): a damaged track's file goes, and a new one
//! comes down for the same row.
//!
//! The row is what a person has made of the track: its place in their
//! playlists, its own EQ (D178), when it came in. So the row stays, with no
//! file, and the download carries its id (`jobs.replaces`). It has to,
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
use crate::{drives, library, pipeline};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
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
#[derive(PartialEq)]
struct Track {
    title: String,
    kind: String,
    root: String,
    /// The drive the root remembers, which goes with asking for it (#275).
    volume: Option<String>,
    relpath: String,
}

fn track_of(conn: &Connection, id: i64) -> Result<Option<Track>, DbError> {
    Ok(conn
        .query_row(
            "SELECT m.title, m.kind, r.path, r.volume, m.relpath FROM media m
             JOIN library_roots r ON r.id = m.root_id WHERE m.id = ?1",
            [id],
            |r| {
                Ok(Track {
                    title: r.get(0)?,
                    kind: r.get(1)?,
                    root: r.get(2)?,
                    volume: r.get(3)?,
                    relpath: r.get(4)?,
                })
            },
        )
        .optional()?)
}

/// The link a file came from and the video it is: the newest job whose `[id]`
/// closes the file's name. That is where a download's name carries it (D49)
/// and where the pipeline looks for it (`pipeline::find_by_id`), and brackets
/// anywhere else are the title's own: `Song [live] [abc123].mp3` is no video
/// called `live`. It is matched to the letter, since two ids can differ in
/// nothing but case. A file is about to be deleted on the strength of it, and
/// the row offers it by the same answer (`integrity::failures`).
///
/// Since D227 an id is one video's. Before it, two links to files of one name
/// had one id between them, and those files and jobs are still here. When two
/// links claim an id there is no telling which the file came from, so there
/// is none: another show's episode is not what a person agreed to. A YouTube
/// link that is this very video does tell it, but for a file in a folder of
/// no site's, which came from some other page. For the rest the links are
/// compared (`one_address`), and not the id, which looks the same whoever
/// made it.
pub fn link_of(conn: &Connection, file: &Path) -> Result<Option<(String, String)>, DbError> {
    let mut links = claims(conn, file)?;
    let on_no_site = file
        .parent()
        .and_then(|dir| dir.file_name())
        .is_some_and(|dir| pipeline::is_no_sites_folder(&dir.to_string_lossy()));
    let own = links
        .iter()
        .position(|(url, id)| pipeline::youtube_video_id(url).as_ref() == Some(id));
    let urls = || links.iter().map(|(url, _)| url.as_str());
    match own.filter(|_| !on_no_site) {
        Some(own) => links.swap(0, own),
        None if !one_address(urls(), on_no_site) => return Ok(None),
        None => {}
    }
    Ok(links.into_iter().next())
}

/// Whether these links can be no two files: they are one link, however it was
/// typed, or one page with and without a query. Two queries can be two
/// episodes, and so can one beside none where the link is to a file, or ends
/// as one does: `lesson.html` may be a page with a bare player, and its query
/// what picks the video. Two spellings of one page that differ in more
/// are taken for two as well, and a wrong no costs a button where a wrong yes
/// deletes one file for another.
fn one_address<'a>(links: impl Iterator<Item = &'a str>, to_files: bool) -> bool {
    let mut pages = HashSet::new();
    let mut queries = HashSet::new();
    for link in links {
        let link = pipeline::validate_url(link).unwrap_or_else(|_| link.to_string());
        let link = link.split_once("://").map_or(link.as_str(), |(_, at)| at);
        let link = ["www.", "m."]
            .iter()
            .find_map(|host| link.strip_prefix(host))
            .unwrap_or(link);
        let end = link.find(['?', '#']).unwrap_or(link.len());
        let (page, query) = link.split_at(end);
        pages.insert(page.trim_end_matches('/').to_string());
        queries.insert(query.to_string());
    }
    let to_a_file = |page: &String| {
        let last = page.rsplit('/').next().unwrap_or("");
        last.contains('.')
    };
    if pages.len() > 1 {
        return false;
    }
    let bare = queries.contains("") && !to_files && !pages.iter().any(to_a_file);
    queries.len() <= if bare { 2 } else { 1 }
}

/// Whether a file came from a download at all, for whoever has to say why it
/// has no link: none claims it, or two do.
pub fn from_a_download(conn: &Connection, file: &Path) -> Result<bool, DbError> {
    Ok(!claims(conn, file)?.is_empty())
}

/// Every job whose `[id]` closes the file's name, by its link and that id, the
/// newest first.
fn claims(conn: &Connection, file: &Path) -> Result<Vec<(String, String)>, DbError> {
    let Some(stem) = file.file_stem().and_then(|s| s.to_str()) else {
        return Ok(Vec::new());
    };
    let mut st = conn.prepare(
        "SELECT url, video_id FROM jobs
          WHERE video_id IS NOT NULL
            AND substr(?1, -(length(video_id) + 2)) = '[' || video_id || ']'
          ORDER BY id DESC",
    )?;
    let links = st
        .query_map([stem], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(links)
}

/// Where other tracks' files are that a download of this video would find and
/// stop at (`pipeline::import_job`), and so never fetch one: a finished file
/// of the same kind, anywhere under the folder it would search. That folder
/// may hold another root, so every row is asked for its path and not for its
/// root. A second row for `file` itself, which such a pair of roots can make,
/// is not another file.
///
/// The download is known by the id its link gets today. A file from before
/// D227 can carry an older one, so a copy is told by the link's digits too.
fn copies_of(
    conn: &Connection,
    id: i64,
    track: &Track,
    file: &Path,
    (url, video_id): (&str, &str),
) -> Result<Vec<PathBuf>, DbError> {
    let ends = format!("[{video_id}]");
    let ends_today = format!("-{}]", pipeline::link_digits(url));
    let mut st = conn.prepare(
        "SELECT r.path, m.relpath FROM media m
         JOIN library_roots r ON r.id = m.root_id WHERE m.id != ?1",
    )?;
    let rows = st.query_map([id], |r| {
        Ok(Path::new(&r.get::<_, String>(0)?).join(r.get::<_, String>(1)?))
    })?;
    let copy = |p: &PathBuf| {
        let finished = if track.kind == "video" {
            pipeline::is_video_container(p)
        } else {
            pipeline::is_mp3(p)
        };
        let stem = p.file_stem().and_then(|s| s.to_str());
        let same = stem.is_some_and(|s| s.ends_with(&ends) || s.ends_with(&ends_today));
        finished && same && p.starts_with(&track.root) && p != file
    };
    Ok(rows.filter_map(|r| r.ok()).filter(copy).collect())
}

/// What the library says of a track that is to have a new file: all that is
/// read before the disk is asked anything.
#[derive(PartialEq)]
struct Wanted {
    track: Track,
    path: PathBuf,
    url: String,
    video_id: String,
    copies: Vec<PathBuf>,
}

fn wanted(conn: &Connection, id: i64) -> Result<Wanted, DbError> {
    let Some(track) = track_of(conn, id)? else {
        return refuse("That track is not in the library any more.");
    };
    let path = Path::new(&track.root).join(&track.relpath);
    let Some((url, video_id)) = link_of(conn, &path)? else {
        let why = if from_a_download(conn, &path)? {
            "has a name that two downloads share, so there is no telling which link to fetch it from"
        } else {
            "didn't come from a download, so there is no link to fetch it from"
        };
        return refuse(format!("“{}” {why}.", track.title));
    };
    let url = pipeline::validate_url(&url).map_err(|e| DbError::Io(e.to_string()))?;

    // One download of it at a time, this row's own or one for the same file.
    let on_its_way: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM jobs
           WHERE status IN ('queued', 'running', 'paused')
             AND (replaces = ?1 OR ((video_id = ?2 OR url = ?3)
                                    AND want_video = ?4 AND download_root = ?5)))",
        params![id, video_id, url, track.kind == "video", track.root],
        |r| r.get(0),
    )?;
    if on_its_way {
        return refuse(format!(
            "“{}” is in Downloads already. Let that one finish, or cancel it, first.",
            track.title
        ));
    }
    let copies = copies_of(conn, id, &track, &path, (&url, &video_id))?;
    Ok(Wanted {
        track,
        path,
        url,
        video_id,
        copies,
    })
}

/// Queue a new file for a track and delete the old one, or do neither.
///
/// `agreed` is the path the dialog named and the person said yes to (D83);
/// no other file is deleted, so a row whose file has gone is asked for with
/// none, and one that turns out to be there after all is left alone.
///
/// The disk is asked with the database let go (D218), and the library is then
/// read again: if it says anything else of this track by then, nothing is
/// done. **The delete is the exception**, one file on a drive that has just
/// answered. The job is written first and committed last, with the delete
/// between them, so the database is held through it. A link that cannot be
/// queued leaves the file, and a file that cannot be deleted leaves the
/// queue. What can still come between them is the app dying, or a database
/// that will not take the commit because its drive is full or failing, and
/// then the error says so. The job was never written, and the row is a track
/// whose file has gone, still marked, still offering this. The other order
/// would leave the job and the damaged file together, and the job would find
/// that file by its `[id]` and call it the finished download.
fn queue(
    db: &Db,
    id: i64,
    agreed: Option<&str>,
    delete: impl FnOnce(&str) -> Result<(), DbError>,
) -> Result<(), DbError> {
    let asked = wanted(&db.0.lock().unwrap(), id)?;
    let track = &asked.track;
    // Out is not gone (D28, D143): there is nothing to delete there now, and
    // nowhere to put a new one.
    if !drives::here(&track.root, track.volume.as_deref()) {
        return refuse(format!(
            "{} is not there. If it is on a drive, plug the drive in and try again.",
            track.root
        ));
    }
    if let Some(copy) = asked.copies.iter().find(|p| p.is_file()) {
        return refuse(format!(
            "The library has this video a second time, at {}, and a download would stop at that file. Take that track out of the library first, and this one can have its file. Nothing was deleted.",
            copy.display()
        ));
    }
    let file = asked.path.to_string_lossy().into_owned();
    let there = asked
        .path
        .try_exists()
        .map_err(|e| DbError::Io(format!("{file} could not be looked at: {e}")))?;
    if there && agreed != Some(file.as_str()) {
        return refuse(format!(
            "There is a file at {file}, and it was not the one you were asked about, so nothing was deleted. Try again."
        ));
    }

    let mut conn = db.0.lock().unwrap();
    if wanted(&conn, id)? != asked {
        return refuse(format!(
            "“{}” changed in the library while its file was looked at, so nothing was deleted. Try again.",
            track.title
        ));
    }
    let want_video = track.kind == "video";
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
            asked.url,
            want_video,
            !want_video,
            track.title,
            asked.video_id,
            db::now(),
            track.root,
            id
        ],
    )?;
    if there {
        // Its size goes with the file: the budget counts what is on the disk
        // (D138), and the watch reads a file put back by hand as a new one,
        // where one at the size the row had would be passed over (D137).
        tx.execute(
            "UPDATE media SET integrity = 'unreadable', integrity_note = ?2, filesize = NULL
              WHERE id = ?1",
            params![id, DELETED],
        )?;
        delete(&file)?;
    }
    tx.commit().map_err(|e| {
        if there {
            DbError::Io(format!(
                "{file} was deleted, but its download could not be queued: {e}. Press Download again to try once more."
            ))
        } else {
            e.into()
        }
    })
}

/// Download again… as one command. The windows are told once it is over, so
/// nothing stops playing for a delete that did not happen, and they are told
/// of one that did even if the download was not queued. The app's own reading
/// does not stand in the delete's way: both ways a player reads a file (D185)
/// open it for a moment at a time, and share it.
pub fn download_again(app: &AppHandle, id: i64, agreed: Option<&str>) -> Result<(), DbError> {
    let mut deleted = false;
    let db = app.state::<Db>();
    let roots = library::root_paths(&db.0.lock().unwrap())?;
    let queued = queue(&db, id, agreed, |path| {
        library::delete_in(roots, path)?;
        deleted = true;
        Ok(())
    });
    if deleted || queued.is_ok() {
        let _ = app.emit_to("main", "player:removed", id);
        let _ = app.emit_to("video", REFETCH_EVENT, id);
        let _ = app.emit("library-changed", ());
    }
    queued?;
    app.state::<crate::jobs::RunnerHandle>().notify.notify_one();
    let _ = app.emit("jobs-changed", ());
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
    let other: Option<(i64, String, bool)> = tx
        .query_row(
            "SELECT id, title,
                    added_at > ?4 AND eq_preset_id IS NULL
                      AND NOT EXISTS (SELECT 1 FROM playlist_items i WHERE i.media_id = m.id)
               FROM media m WHERE root_id = ?1 AND relpath = ?2 AND id != ?3",
            params![root_id, relpath, id, asked_at],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    if let Some((other, title, bare)) = other {
        // Another track keeps its row: one that was here before this was
        // asked for, or one a person has made something of since, put in a
        // list or given its own EQ. The same video may have come by another
        // link while this waited. This row is left as it is, and the job says
        // what is in the way.
        if !bare {
            return refuse(format!(
                "the library has that file already, as another track, “{title}”. Take that one out of the library, then Retry, and this one gets the file"
            ));
        }
        // One that came since, in no list and with no EQ, is this download's
        // own file, taken for a new track by a rescan while it was on its
        // way. There is nothing on it to lose.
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
    use crate::{eq_presets, playlist};
    use std::sync::{Arc, Mutex};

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

    // These let the database go to ask the disk, so they take it whole; a
    // test holds its connection and lends it.
    fn queue(
        conn: &mut Connection,
        id: i64,
        agreed: Option<&str>,
        delete: impl FnOnce(&str) -> Result<(), DbError>,
    ) -> Result<(), DbError> {
        db::lend(conn, |db| super::queue(db, id, agreed, delete))
    }
    fn failures(conn: &mut Connection) -> Vec<crate::integrity::Failed> {
        let presence = drives::Presence::default();
        db::lend(conn, |db| {
            crate::integrity::failures(db, &presence).unwrap()
        })
    }
    fn missing(conn: &mut Connection, root_id: i64) -> Vec<i64> {
        let gone = db::lend(conn, |db| library::missing(db, root_id).unwrap());
        gone.into_iter().map(|(id, _)| id).collect()
    }
    fn prune(conn: &mut Connection, root_id: i64) -> usize {
        db::lend(conn, |db| library::prune(db, root_id).unwrap())
    }
    fn remove(conn: &mut Connection, id: i64) {
        db::lend(conn, |db| library::remove(db, id).unwrap());
    }

    /// The button, with the path its dialog named, if it asked.
    fn ask(conn: &mut Connection, id: i64, agreed: Option<&str>) -> Result<(), DbError> {
        let roots = library::root_paths(conn).unwrap();
        queue(conn, id, agreed, |path| library::delete_in(roots, path))
    }

    /// The button, pressed and agreed to.
    fn press(conn: &mut Connection, id: i64) -> Result<(), DbError> {
        let file = path_of(conn, id);
        ask(conn, id, Some(&file))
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
            made_here: true,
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
        assert!(!failures(&mut conn)[0].gone);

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
        let marks = failures(&mut conn);
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0].id, 1);
        assert_eq!(marks[0].note.as_deref(), Some(DELETED));
        assert_eq!(marks[0].url.as_deref(), Some(LINK));
        assert!(marks[0].gone);
        // The budget no longer counts it (D138): what is left is the other's.
        assert_eq!(crate::storage::library_bytes(&conn).unwrap(), 7);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D220: the one end that is neither, short of the app dying. The file
    /// has gone and the database will not take the job, so the error says
    /// both, and the row offers it again with nothing to ask. A foreign key
    /// that is looked at only at the commit stands in for a full drive.
    #[test]
    fn a_commit_that_fails_after_the_delete_says_that_the_file_has_gone() {
        let dir = scratch("commit");
        let mut conn = library(&dir);
        conn.execute_batch(
            "CREATE TABLE late (m INTEGER REFERENCES media(id) DEFERRABLE INITIALLY DEFERRED);
             CREATE TRIGGER full AFTER INSERT ON jobs BEGIN INSERT INTO late VALUES (999); END;",
        )
        .unwrap();
        let at = path_of(&conn, 1);
        let said = press(&mut conn, 1).unwrap_err().to_string();
        assert!(said.contains(&at) && said.contains("was deleted"), "{said}");
        assert!(!Path::new(&at).exists());
        assert!(queued(&conn).is_empty());
        let mark = &failures(&mut conn)[0];
        assert!(mark.gone && mark.url.is_some());

        // With no file to delete, nothing is said to have been.
        let said = ask(&mut conn, 1, None).unwrap_err().to_string();
        assert!(!said.contains("was deleted"), "{said}");
        conn.execute_batch("DROP TRIGGER full").unwrap();
        ask(&mut conn, 1, None).unwrap();
        assert_eq!(queued(&conn).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D220: the link is the one the `[id]` at the end of the name was
    /// downloaded from. A title may hold brackets of its own, and another
    /// site's id may be the word in them.
    #[test]
    fn the_link_is_of_the_id_that_closes_the_name() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(db::schema_for_tests()).unwrap();
        for id in ["abc123", "a b.c", "live", "123"] {
            conn.execute(
                "INSERT INTO jobs (url, status, video_id, created_at, updated_at)
                 VALUES ('https://example.org/' || ?1, 'done', ?1, 0, 0)",
                [id],
            )
            .unwrap();
        }
        for (name, id) in [
            ("Song [abc123].mp3", Some("abc123")),
            ("Song [live] [abc123].mp3", Some("abc123")),
            // An id with a dot and a space in it closes the name all the same.
            ("Song [a b.c].mp3", Some("a b.c")),
            // Brackets that do not close it are the title's.
            ("Song [live] at the park.mp3", None),
            ("Song [live] [unknown].mp3", None),
            ("Song [abc123.mp3", None),
            ("abc123].mp3", None),
        ] {
            let file = Path::new("D:/Music").join("youtube [live]").join(name);
            let link = link_of(&conn, &file).unwrap().map(|(_, id)| id);
            assert_eq!(link.as_deref(), id, "{name}");
        }
    }

    /// D227: before it, two links to files of one name had one id. Which of
    /// them such a file came from cannot be told, and the newest was taken:
    /// the damaged episode was deleted and another show's put in its place.
    #[test]
    fn an_id_two_links_claim_is_no_link() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(db::schema_for_tests()).unwrap();
        let video = "dQw4w9WgXcQ";
        let tube = format!("https://www.youtube.com/watch?v={video}");
        for (url, id) in [
            ("https://host.example/show-1/01.mp3", "01"),
            ("https://host.example/show-2/01.mp3", "01"),
            ("https://host.example/once.mp3", "once"),
            ("https://host.example/once.mp3", "once"),
            (tube.as_str(), video),
            ("https://evil.example/dQw4w9WgXcQ.mp3", video),
            ("https://sound.example/a?from=list", "77"),
            ("https://sound.example/a", "77"),
            ("http://www.vimeo.example/88?share=copy", "88"),
            ("https://vimeo.example/88", "88"),
            ("https://host.example/lesson-1/video.html", "video-1"),
            ("https://host.example/lesson-2/video.html", "video-1"),
            // Ids of the address the page plays, which is in no link.
            ("https://news.example/story-1/", "master"),
            ("https://news.example/story-2/", "master"),
            ("https://host.example/ep-1/download", "download"),
            ("https://host.example/ep-2/download", "download"),
            ("https://host.example/get.php?ep=1", "get"),
            ("https://host.example/get.php?ep=2", "get"),
            ("https://host.example/play?ep=1", "clip"),
            ("https://host.example/play?ep=2", "clip"),
            ("https://host.example/play", "clip"),
            ("https://host.example/late.php", "late"),
            ("https://host.example/late.php?ep=2", "late"),
            ("https://host.example/cast", "cast"),
            ("https://host.example/cast?ep=2", "cast"),
            // One page of a site's, or two of a course's: no telling.
            ("http://www.film.example/v/22005890.html", "22005890"),
            ("https://film.example/v/22005890.html?ref=a", "22005890"),
            ("https://short.example/99", "99"),
            ("https://film.example/v/99", "99"),
            // One link, as it was typed and as the app writes it.
            ("https://Host.Example:443/My Song.mp3", "My Song"),
            ("https://host.example/My%20Song.mp3", "My Song"),
        ] {
            conn.execute(
                "INSERT INTO jobs (url, status, video_id, created_at, updated_at)
                 VALUES (?1, 'done', ?2, 0, 0)",
                [url, id],
            )
            .unwrap();
        }
        let link = |rel: &str| {
            let of = link_of(&conn, &Path::new("D:/Music").join(rel)).unwrap();
            of.map(|(url, _)| url)
        };
        let some = |s: &str| Some(s.to_string());
        assert_eq!(link("generic/01 [01].mp3"), None);
        // On no site, the newest episode's link and one episode's.
        assert_eq!(link("generic/cast [cast].mp3"), None);
        assert_eq!(
            link("generic/once [once].mp3"),
            some("https://host.example/once.mp3"),
            "one link, queued twice"
        );
        // The video's own link, though a page's file took its id later on;
        // and of that file, nothing to say.
        assert_eq!(link(&format!("youtube/Song [{video}].mp3")), Some(tube));
        for folder in ["generic", "html5", "wordpress"] {
            assert_eq!(link(&format!("{folder}/x [{video}].mp3")), None);
        }
        // A site's id is one video's, however its link was written.
        assert_eq!(link("sound/A [77].mp3"), some("https://sound.example/a"));
        assert_eq!(link("v/A [88].mp4"), some("https://vimeo.example/88"));
        assert_eq!(link("Film/A [22005890].mp4"), None);
        // A person's folder is not one of no site's for its first word.
        for folder in ["Unknown Album", "Generic Songs", "unknown"] {
            let own = format!("https://www.youtube.com/watch?v={video}");
            let at = format!("{folder}/Song [{video}].mp3");
            assert_eq!(link(&at), Some(own), "{folder}");
        }

        // Pages with a bare player make ids the same way, and a file that was
        // moved out of its folder is no easier to tell.
        assert_eq!(link("html5/Course (1) [video-1].mp4"), None);
        for moved in [
            "Show 1/01 [01].mp3",
            "Course/Course (1) [video-1].mp4",
            "Course/Story 1 [master].mp4",
            "Course/ep 1 [download].mp3",
            "Course/get [get].mp3",
            "Course/play [clip].mp4",
            "Course/late [late].mp3",
            // Which could be one video, and there is no knowing.
            "film/A [99].mp4",
        ] {
            assert_eq!(link(moved), None, "{moved}");
            let file = Path::new("D:/Music").join(moved);
            assert!(from_a_download(&conn, &file).unwrap(), "{moved}");
        }
        assert!(!from_a_download(&conn, Path::new("D:/Music/a [b].mp3")).unwrap());
        assert_eq!(
            link("generic/My Song [My Song].mp3"),
            some("https://host.example/My%20Song.mp3")
        );
    }

    /// D227, D220: a direct link's file from before the ids told links apart,
    /// and the same link fetched again since. The download would find the
    /// newer file and stop, so it is said before the old one goes.
    #[test]
    fn a_copy_under_the_id_a_link_gets_today_is_in_the_way() {
        let dir = scratch("newer-id");
        let mut conn = library(&dir);
        let link = "https://host.example/show-1/01.mp3";
        let digits = pipeline::link_digits(link);
        let old = add(&conn, &dir, "01 [01].mp3", 10);
        let new = add(&conn, &dir, &format!("01 [01-{digits}].mp3"), 20);
        for id in ["01".to_string(), format!("01-{digits}")] {
            conn.execute(
                "INSERT INTO jobs (url, status, video_id, created_at, updated_at)
                 VALUES (?1, 'done', ?2, 0, 0)",
                [link, &id],
            )
            .unwrap();
        }
        let said = press(&mut conn, old).unwrap_err().to_string();
        assert!(said.contains(&path_of(&conn, new)), "{said}");
        assert!(Path::new(&path_of(&conn, old)).exists());

        // Two links claim a name: the refusal says so, and not that the
        // track was never downloaded.
        conn.execute(
            "INSERT INTO jobs (url, status, video_id, created_at, updated_at)
             VALUES ('https://host.example/show-2/01.mp3', 'done', '01', 0, 0)",
            [],
        )
        .unwrap();
        let said = press(&mut conn, old).unwrap_err().to_string();
        assert!(said.contains("two downloads share"), "{said}");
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
        let said = queue(&mut conn, 1, Some(&at), |path| {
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
            let said = queue(conn, id, Some(&at), |_| panic!("the file was touched"))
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
        assert_eq!(failures(&mut conn)[0].url, None);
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

    /// D218: the disk is asked with the database free, for a drive may take
    /// its time to answer. The library may have moved by then, so it is read
    /// again before the file goes, and what was asked is not done to a track
    /// that is now another file, is out of the library, or is in Downloads.
    #[test]
    fn what_changed_while_the_disk_was_asked_leaves_the_file() {
        for (meanwhile, says) in [
            (
                "UPDATE media SET relpath = 'elsewhere [abc123].mp3' WHERE id = 1",
                "Try again",
            ),
            ("DELETE FROM media WHERE id = 1", "not in the library"),
            (
                "UPDATE jobs SET status = 'queued', replaces = 1",
                "in Downloads already",
            ),
        ] {
            let dir = scratch("meanwhile");
            let conn = library(&dir);
            let at = path_of(&conn, 1);
            let db = Arc::new(Db(Mutex::new(conn)));
            let other = db.clone();
            let change = move |_| {
                let conn = other.0.try_lock().expect("asked with the database held");
                conn.execute_batch(meanwhile).unwrap();
            };
            let press = || super::queue(&db, 1, Some(&at), |_| panic!("the file was touched"));
            let (said, asked) = drives::during::asks(change, press);
            let said = said.unwrap_err().to_string();
            assert!(said.contains(says), "{meanwhile}: {said}");
            assert_eq!(asked, 1);
            assert!(Path::new(&at).exists());
            let _ = std::fs::remove_dir_all(&dir);
        }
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
            assert!(ask(&mut conn, 1, agreed).is_err());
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
        assert!(!failures(&mut conn)[0].gone);
        let said = ask(&mut conn, 1, None).unwrap_err().to_string();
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
            let said = ask(&mut conn, 1, None).unwrap_err().to_string();
            assert!(said.contains("in Downloads already"), "{status}: {said}");
            assert_eq!(queued(&conn).len(), 1);
        }

        set_status(&conn, first, "failed");
        ask(&mut conn, 1, None).unwrap();
        let now = queued(&conn);
        assert_eq!(now.len(), 1, "{now:?}");
        assert_eq!((now[0].1.as_str(), now[0].2), ("queued", 1));

        // Cancelled: its line goes, and the link is still known.
        conn.execute("DELETE FROM jobs WHERE replaces = 1", [])
            .unwrap();
        ask(&mut conn, 1, None).unwrap();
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
            let asked = ask(&mut conn, 1, None);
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

    /// D220: the download searches the folder and all that is in it, so a
    /// copy in a root inside this one is in its way too. A second row that
    /// root has for the damaged file itself is not a copy, and neither is
    /// one in a folder beside it.
    #[test]
    fn a_copy_in_a_folder_inside_this_one_is_in_the_way_too() {
        let dir = scratch("nested");
        let mut conn = library(&dir);
        let beside = scratch("nested-beside");
        for (id, root) in [(2, dir.join("youtube")), (3, beside.clone())] {
            conn.execute(
                "INSERT INTO library_roots (id, label, path) VALUES (?1, 'more', ?2)",
                params![id, root.to_string_lossy()],
            )
            .unwrap();
        }
        let row_in = |root: i64, rel: &str| {
            conn.execute(
                "INSERT INTO media (root_id, relpath, kind, title, added_at)
                 VALUES (?1, ?2, 'audio', 'copy', 10)",
                params![root, rel],
            )
            .unwrap();
        };
        row_in(2, "Song [abc123].mp3");
        row_in(3, "Song [abc123].mp3");
        std::fs::write(beside.join("Song [abc123].mp3"), b"theirs").unwrap();
        std::fs::write(dir.join("youtube").join("Live [abc123].mp3"), b"theirs").unwrap();
        row_in(2, "Live [abc123].mp3");
        let said = press(&mut conn, 1).unwrap_err().to_string();
        assert!(said.contains("Live [abc123].mp3"), "{said}");
        assert!(Path::new(&path_of(&conn, 1)).exists());

        conn.execute("DELETE FROM media WHERE relpath = 'Live [abc123].mp3'", [])
            .unwrap();
        press(&mut conn, 1).unwrap();
        assert_eq!(queued(&conn).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&beside);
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

        remove(&mut conn, 2);
        let landed = land(&conn, job, 1, rel, &file(&dir, rel, "audio")).unwrap();
        assert_eq!(landed, Some(1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D220: a rescan pressed while the download was on its way finds the
    /// new file first and makes a track of it. That is this download's own
    /// file, so there is one track and not two. Not so once a person has
    /// made something of that row, in a list or with an EQ of its own, or if
    /// it was here all along: it is another track then, and it keeps all it
    /// has, as this one does, whichever way the file came.
    #[test]
    fn a_row_a_rescan_made_of_the_new_file_is_taken_in_only_while_it_is_bare() {
        let name = "The Song [abc123].mp3";
        let rel = Path::new("youtube")
            .join(name)
            .to_string_lossy()
            .into_owned();
        for made in ["nothing", "a list", "an eq", "long ago"] {
            let dir = scratch("rescan");
            let mut conn = library(&dir);
            press(&mut conn, 1).unwrap();
            let job = queued(&conn)[0].0;
            let since = if made == "long ago" {
                10
            } else {
                db::now() + 1
            };
            let scanned = add(&conn, &dir, name, since);
            let list = playlist::create(&conn, "found").unwrap();
            match made {
                "a list" => playlist::add(&conn, list, scanned).unwrap(),
                "an eq" => {
                    eq_presets::set_for_track(&conn, scanned, 2.0, &[0.0; 10]).unwrap();
                }
                _ => {}
            }
            let (one, other) = (row(&conn, 1), row(&conn, scanned));

            let landed = land(&conn, job, 1, &rel, &file(&dir, &rel, "audio"));
            assert_eq!(members(&conn, 1), [1, 2], "{made}");
            assert!(eq_presets::for_track(&conn, 1).unwrap().is_some());
            if made == "nothing" {
                assert_eq!(landed.unwrap(), Some(1));
                assert_eq!(row(&conn, 1).1, rel);
                assert!(track_of(&conn, scanned).unwrap().is_none());
            } else {
                let said = landed.unwrap_err().to_string();
                assert!(said.contains(name), "{made}: {said}");
                assert_eq!(row(&conn, 1), one, "{made}");
                assert_eq!(row(&conn, scanned), other, "{made}");
                assert_eq!(
                    members(&conn, list),
                    if made == "a list" {
                        vec![scanned]
                    } else {
                        vec![]
                    }
                );
                assert_eq!(
                    eq_presets::for_track(&conn, scanned).unwrap().is_some(),
                    made == "an eq"
                );
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// D220: Downloads lists two hundred, and past them the one that is for
    /// a track already here, in its own place in the order: the track's row
    /// goes by it, and a person told that it is in Downloads finds it there.
    #[test]
    fn its_download_is_listed_however_long_the_queue() {
        let dir = scratch("listed");
        let mut conn = library(&dir);
        press(&mut conn, 1).unwrap();
        let job = queued(&conn)[0].0;
        let later = db::now() + 1;
        for i in 0..250 {
            conn.execute(
                "INSERT INTO jobs (url, status, created_at, updated_at)
                 VALUES ('https://youtu.be/x', 'queued', ?1, ?1)",
                [later + i],
            )
            .unwrap();
        }
        let listed: Vec<i64> = crate::jobs::list(&conn)
            .unwrap()
            .iter()
            .map(|j| j.id)
            .collect();
        assert_eq!(listed.len(), 201);
        assert_eq!(listed.last(), Some(&job));
        assert_eq!(listed[0], conn.last_insert_rowid(), "the newest is first");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D220: a track removed while its download runs is not brought back in
    /// another's row, though SQLite gives the next track its id. The
    /// download is then one like any other, and so is every plain one.
    #[test]
    fn a_download_whose_track_was_removed_lands_as_any_other() {
        let dir = scratch("removed");
        let mut conn = library(&dir);
        remove(&mut conn, 2);
        press(&mut conn, 1).unwrap();
        let job = queued(&conn)[0].0;
        remove(&mut conn, 1);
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
            assert!(missing(&mut conn, 1).is_empty(), "{status}");
            assert_eq!(prune(&mut conn, 1), 0, "{status}");
        }
        set_status(&conn, job, "failed");
        assert_eq!(missing(&mut conn, 1), [1]);
        conn.execute("DELETE FROM jobs WHERE id = ?1", [job])
            .unwrap();
        assert_eq!(missing(&mut conn, 1), [1]);
        assert_eq!(prune(&mut conn, 1), 1);
        assert_eq!(members(&conn, 1), [2]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
