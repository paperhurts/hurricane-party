//! Watching the library roots (#111, D137).
//!
//! A file that appears in a root while the app runs comes into the library
//! without anyone asking, and a file that leaves is counted and offered for
//! removal the way a click on the root counts it (D95, D83), never dropped.
//!
//! One thread holds every watch and does the looking. A platform watch
//! (`platform::watch_tree`) says only *where* something changed; this decides
//! what that means, once the root has gone quiet.
//!
//! - **Settle.** A copy of a hundred files is a burst of events, and a file
//!   half copied is not a track. A root's changes wait until it has been
//!   quiet for `SETTLE`, and a file another program still has open waits
//!   past that, looked at again each second until it is closed.
//! - **A download is the pipeline's.** yt-dlp writes its fragments, its
//!   source, its merge and the MP3's scratch file into the download folder,
//!   every one named with the video's `[id]`. A file carrying the id of a job
//!   that is not done is left alone: the pipeline records the finished file
//!   itself (`jobs::record_media`) before it marks the job done. What yt-dlp
//!   is still making, one stream of a download or the scratch it merges and
//!   tags through, is not a track with a job or without one: the library
//!   does not claim it (`localimport`, D216), so a Cancel that leaves one
//!   behind leaves no track.
//! - **A row the library already has, at that size, is left as it is.** Only
//!   what is new or has changed size is read and written, through the same
//!   `Found` and `upsert` a scan uses. So a download keeps the title and
//!   artist the pipeline gave it, and a file retagged in place waits for a
//!   click on its root, as it did before.
//! - **A file a person removed and kept stays out** (D213). A removal that
//!   keeps the file records where it is and its size (`library::remove`), and
//!   a file with no row and a removal on record at its size is left as a
//!   row's is. A row outranks the record, so a click on the root, Add folder
//!   and the URL again bring the track back as they did. Another size at
//!   that path is another file and comes in. The record is dropped once the
//!   file is gone from a root that is there, at a look that heard something
//!   leave and at a click on the root (`library::forget_gone`), so the same
//!   file put back later is a file that appears. Both ask about now: a file
//!   that left with nobody listening and is back at its size before either
//!   still has its record, and stays out as any removed file does.
//! - **Present roots only** (D28). A root that is not there is an unplugged
//!   drive: its watch ends, its rows stay, and it is watched again when it is
//!   back. When Windows asks for the drive, the watch lets go of it, and the
//!   root is not watched again until it has been seen gone, so the watch
//!   never takes hold of a drive halfway through its eject. The roots are
//!   asked all at once and a round waits a second for them (D218), so a
//!   server that has gone does not keep the others from being seen to.
//! - **Nothing in a bin** (D218). A root at the top of a drive has the
//!   drive's recycle bin under it, and what lands there was thrown away.
//! - **Not at launch.** A root is watched from when the app starts. What
//!   changed while the app was closed is a click on the root away, which is
//!   what D95 chose over rescanning every root at launch.

use crate::db::{Db, DbError};
use crate::drives;
use crate::localimport::{self, Found, Had, Put, Reads};
use crate::platform::{self, TreeEvent, TreeWatch, Volume};
use rusqlite::Connection;
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

/// How long a root has to be quiet before its changes are looked at.
const SETTLE: Duration = Duration::from_secs(2);
/// How often the thread wakes with nothing to hear: a quiet root settles, and
/// a file that was still open is tried again.
const TICK: Duration = Duration::from_secs(1);
/// How often the roots are listed again, to watch one that was added or came
/// back and to let go of one that went away. The same ten seconds a download
/// waits for its folder (D136).
const RECONCILE: Duration = Duration::from_secs(10);
/// A root whose drive Windows asked for is watched again once it has gone
/// and come back, or after this long if it never went: something else
/// refused the eject.
const RELEASE_HOLD: Duration = Duration::from_secs(60);
/// How long after a watch ends the roots are looked at again: long enough
/// for an eject to have finished, so the drive is seen gone (D143).
const GONE: Duration = Duration::from_secs(2);

enum Msg {
    Event {
        root: i64,
        generation: u64,
        event: TreeEvent,
    },
    Reconcile,
}

/// The way in, for whatever has just made a root.
pub struct Watcher(Sender<Msg>);

/// Look at the roots again now, rather than within ten seconds: a folder was
/// added, or a download landed in a folder that may be new.
pub fn nudge(app: &AppHandle) {
    if let Some(w) = app.try_state::<Watcher>() {
        let _ = w.0.send(Msg::Reconcile);
    }
}

/// Start watching. After the database is managed.
pub fn spawn(app: AppHandle) {
    let (tx, rx) = channel();
    app.manage(Watcher(tx.clone()));
    let spawned = std::thread::Builder::new()
        .name("hp-watch".into())
        .spawn(move || run(app, tx, rx));
    if let Err(e) = spawned {
        eprintln!("the library roots are not watched: {e}");
    }
}

/// The rows under a root whose files have gone, for the library window.
#[derive(Clone, Serialize)]
struct Gone {
    root_id: i64,
    root: String,
    missing: usize,
}

/// What a root has seen since it was last looked at.
struct Pending {
    /// Relative to the root. The empty path stands for the whole root.
    paths: BTreeSet<PathBuf>,
    /// The last change heard.
    since: Instant,
}

fn note(pending: &mut HashMap<i64, Pending>, root: i64, rel: PathBuf, now: Instant) {
    let p = pending.entry(root).or_insert_with(|| Pending {
        paths: BTreeSet::new(),
        since: now,
    });
    p.paths.insert(rel);
    p.since = now;
}

/// The roots that have been quiet long enough to look at.
fn due(pending: &HashMap<i64, Pending>, now: Instant) -> Vec<i64> {
    pending
        .iter()
        .filter(|(_, p)| now.saturating_duration_since(p.since) >= SETTLE)
        .map(|(id, _)| *id)
        .collect()
}

struct Active {
    generation: u64,
    path: PathBuf,
    label: String,
    /// The files the last notice counted as gone, so another comes when one
    /// more has gone, not every time the root is looked at. Kept with the
    /// watch: what came back while nothing was watching was not heard, and
    /// its leaving again is news.
    told: BTreeSet<PathBuf>,
    _watch: TreeWatch,
}

/// Every watch, and what the thread remembers about the roots between looks.
#[derive(Default)]
struct Roots {
    active: HashMap<i64, Active>,
    /// Roots whose drive Windows asked for, and when.
    released: HashMap<i64, Instant>,
    /// Roots whose watch would not start, so the reason is printed once.
    refused: BTreeSet<i64>,
    /// Which watch an event came from, so one already let go of is ignored.
    generation: u64,
    /// What the roots have been asked, and the drives they said they are on.
    asking: drives::Asking<Option<Volume>>,
}

impl Roots {
    /// Let go of each watch that is not where its root is now. A root that
    /// follows its drive is moved and there again within one round, so it is
    /// never seen to be out: a stick renamed on a Mac, which no watch hears
    /// (D272). Its old watch hears nothing, or whatever drive is there next.
    fn keep(&mut self, roots: &[drives::Known]) {
        let is_at = |id: i64, path: &Path| {
            let at = |r: &drives::Known| r.id == id && Path::new(&r.path) == path;
            roots.iter().any(at)
        };
        self.active.retain(|id, a| is_at(*id, &a.path));
    }

    fn reconcile(&mut self, app: &AppHandle, tx: &Sender<Msg>) {
        let answered = ask_the_roots(app, &self.asking);
        // Listed after the asking, which may have moved a root or folded one
        // into another.
        let roots = {
            let db = app.state::<Db>();
            let conn = db.0.lock().unwrap();
            drives::known(&conn)
        };
        let Ok(roots) = roots else { return };
        self.keep(&roots);

        for r in roots {
            // One that has not answered is left as it is, watched or not:
            // starting a watch on it would wait where the asking did not.
            let Some(&there) = answered.get(&r.path) else {
                continue;
            };
            if !there {
                // Unplugged, or an eject that finished. The rows stay (D28).
                self.active.remove(&r.id);
                self.released.remove(&r.id);
                continue;
            }
            if self.active.contains_key(&r.id) {
                continue;
            }
            if self
                .released
                .get(&r.id)
                .is_some_and(|t| t.elapsed() < RELEASE_HOLD)
            {
                continue;
            }
            self.released.remove(&r.id);

            self.generation += 1;
            let (id, generation, tx) = (r.id, self.generation, tx.clone());
            let path = PathBuf::from(&r.path);
            let on_event = Box::new(move |event| {
                let _ = tx.send(Msg::Event {
                    root: id,
                    generation,
                    event,
                });
            });
            match platform::platform().watch_tree(&path, on_event) {
                Ok(watch) => {
                    self.refused.remove(&id);
                    self.active.insert(
                        id,
                        Active {
                            generation,
                            path,
                            label: r.label,
                            told: BTreeSet::new(),
                            _watch: watch,
                        },
                    );
                }
                Err(e) => {
                    if self.refused.insert(id) {
                        eprintln!("not watching {}: {e}", r.path);
                    }
                }
            }
        }
    }
}

/// Ask every root whether it is there, and see to what the answers mean: one
/// that came back plays and is shown again, one that went is hidden
/// (`drives::check`, D143), the drive of every one that is there is
/// remembered, and one whose drive is somewhere else is moved there (D28,
/// D143). Windows is asked with the database let go of, since a drive
/// can be slow to answer and the library window reads the database while it
/// waits.
///
/// Returns what was answered, by the root's path. One that has not answered
/// in a second is not in it. Its answer is acted on when it comes, and is in
/// the round after that.
fn ask_the_roots(
    app: &AppHandle,
    asking: &drives::Asking<Option<Volume>>,
) -> HashMap<String, bool> {
    let p = platform::platform();
    let answers = drives::check_all(app, asking, drives::places(app), |k, there| {
        (there && k.is_root())
            .then(|| platform::platform().volume_of(Path::new(&k.path)))
            .flatten()
    });
    let marks: Vec<(&drives::Known, &Volume)> = answers
        .iter()
        .filter_map(|(k, _, volume)| volume.as_ref().map(|v| (k, v)))
        .collect();
    let moves = drives::to_move(
        &answers,
        |id| p.mounts_of(id),
        |to, id| drives::here(to, Some(id)),
    );
    let moved: Vec<drives::Moved> = if marks.is_empty() && moves.is_empty() {
        Vec::new()
    } else {
        let db = app.state::<Db>();
        let mut conn = db.0.lock().unwrap();
        for (k, v) in &marks {
            if let Err(e) = drives::mark(&conn, k, v) {
                eprintln!("couldn't note the drive {} is on: {e}", k.path);
            }
        }
        moves
            .iter()
            .filter_map(|(k, to)| match drives::follow(&mut conn, k, to) {
                Ok(m) => Some(m),
                Err(e) => {
                    eprintln!("couldn't move {} to {to}: {e}", k.path);
                    None
                }
            })
            .collect()
    };
    let mut answered: HashMap<String, bool> = answers
        .into_iter()
        .map(|(k, there, _)| (k.path, there))
        .collect();
    if !moved.is_empty() {
        for m in &moved {
            // Playback reads through the asset scope, which knows paths, not
            // roots: the new letter has to be let in before a row can play.
            answered.insert(m.to.clone(), drives::check(app, &m.to, None));
        }
        let _ = app.emit("library-changed", ());
        let _ = app.emit("library-moved", &moved);
    }
    answered
}

fn run(app: AppHandle, tx: Sender<Msg>, rx: Receiver<Msg>) {
    let mut roots = Roots::default();
    let mut pending: HashMap<i64, Pending> = HashMap::new();
    let mut reconciled: Option<Instant> = None;
    // A watch that ended or let go of its drive is a drive that is probably
    // leaving, so the roots are looked at again shortly rather than at the
    // next ten seconds, and the library stops listing what is on it.
    let mut soon: Option<Instant> = None;

    loop {
        match rx.recv_timeout(TICK) {
            Ok(Msg::Event {
                root,
                generation,
                event,
            }) => {
                let current = roots
                    .active
                    .get(&root)
                    .is_some_and(|a| a.generation == generation);
                if current {
                    match event {
                        TreeEvent::Changed(rel) => note(&mut pending, root, rel, Instant::now()),
                        TreeEvent::Overflow => {
                            note(&mut pending, root, PathBuf::new(), Instant::now())
                        }
                        TreeEvent::Released => {
                            roots.active.remove(&root);
                            roots.released.insert(root, Instant::now());
                            soon = Some(Instant::now() + GONE);
                        }
                        TreeEvent::Ended => {
                            roots.active.remove(&root);
                            soon = Some(Instant::now() + GONE);
                        }
                    }
                }
            }
            Ok(Msg::Reconcile) => reconciled = None,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }

        if soon.is_some_and(|t| Instant::now() >= t) {
            soon = None;
            reconciled = None;
        }
        if reconciled.is_none_or(|t| t.elapsed() >= RECONCILE) {
            reconciled = Some(Instant::now());
            roots.reconcile(&app, &tx);
        }

        for id in due(&pending, Instant::now()) {
            let Some(p) = pending.remove(&id) else {
                continue;
            };
            // A root let go of since: what it saw goes with it, and a click
            // on the root is there when it is back.
            let Some(a) = roots.active.get_mut(&id) else {
                continue;
            };
            let seen = look(&app.state::<Db>(), id, &a.path, &p.paths, &|f| {
                platform::platform().in_use(f)
            });
            match seen {
                Ok(seen) => {
                    let news = more_gone(&mut a.told, &seen);
                    if !seen.held.is_empty() {
                        // Kept at their old quiet time, so they are tried
                        // again on the next tick rather than after another
                        // settle.
                        pending
                            .entry(id)
                            .or_insert(Pending {
                                paths: BTreeSet::new(),
                                since: p.since,
                            })
                            .paths
                            .extend(seen.held);
                    }
                    if seen.added + seen.updated > 0 {
                        let _ = app.emit("library-changed", ());
                    }
                    if news {
                        let _ = app.emit(
                            "library-watched",
                            Gone {
                                root_id: id,
                                root: a.label.clone(),
                                missing: seen.missing.map_or(0, |m| m.len()),
                            },
                        );
                    }
                }
                Err(e) => {
                    eprintln!("couldn't look at {}: {e}", a.path.display());
                    // What it took in before it stopped is in the library.
                    let _ = app.emit("library-changed", ());
                }
            }
        }
    }
}

/// What looking at a root's changes did.
#[derive(Debug, Default, PartialEq)]
struct Seen {
    added: usize,
    updated: usize,
    /// Every file the library has a row for under the root and the disk does
    /// not, relative to the root, asked when something may have left. `None`
    /// when every changed path is still there, so a long copy does not check
    /// every row in the library once a second.
    missing: Option<BTreeSet<PathBuf>>,
    /// Files another program still has open, relative to the root.
    held: Vec<PathBuf>,
    /// Every media file the look came to, relative to the root.
    there: Vec<PathBuf>,
}

/// Whether a look found a file gone that nobody has been told of, and what
/// has been told once it is.
///
/// Told by which files, not by how many (D218). A count went stale without
/// the watch hearing: three gone and dropped from the library were still
/// three told, and the next three to leave were not said. A file that is
/// back is forgotten here, so its leaving again is news again.
fn more_gone(told: &mut BTreeSet<PathBuf>, seen: &Seen) -> bool {
    for back in &seen.there {
        told.remove(back);
    }
    let Some(missing) = &seen.missing else {
        return false;
    };
    let news = !missing.is_subset(told);
    told.clone_from(missing);
    news
}

/// Look at what changed under a root, and bring the library up to date with
/// it.
fn look(
    db: &Db,
    root_id: i64,
    root: &Path,
    paths: &BTreeSet<PathBuf>,
    in_use: &dyn Fn(&Path) -> bool,
) -> Result<Seen, DbError> {
    let mut seen = Seen::default();
    let whole = paths.iter().any(|p| p.as_os_str().is_empty());
    // Too much changed to list, so anything may have left.
    let mut gone = whole;
    let starts: Vec<PathBuf> = if whole {
        vec![root.to_path_buf()]
    } else {
        // What happens in a bin is nothing coming in, and nothing leaving:
        // the file that went into it was heard leaving where it was (D218).
        // Nor is a link anything coming in: a scan goes into none, and what
        // one leads to is in the library where it lies, or is not a part of
        // it (D227). One that has gone is heard as anything that has.
        let mine = paths
            .iter()
            .filter(|p| !localimport::in_bin(p) && !localimport::through_link(root, p));
        mine.map(|p| root.join(p)).collect()
    };
    let mut files = BTreeSet::new();
    for start in starts {
        if start.is_dir() {
            files.extend(localimport::media_files(&start).map(|e| e.into_path()));
        } else if localimport::claims(&start) {
            files.insert(start);
        } else if !start.exists() {
            gone = true;
        }
    }

    let files: Vec<(PathBuf, PathBuf)> = files
        .into_iter()
        .filter_map(|f| Some((f.strip_prefix(root).ok()?.to_path_buf(), f)))
        .collect();
    seen.there = files.iter().map(|(rel, _)| rel.clone()).collect();
    for batch in files.chunks(localimport::BATCH) {
        take_in(db, root_id, root, batch, in_use, &Found::read, &mut seen)?;
    }

    if gone {
        let missing = crate::library::missing(db, root_id)?;
        seen.missing = Some(missing.into_iter().map(|(_, rel)| rel.into()).collect());
        // Something left, or may have: a removal whose file is gone from
        // this root is forgotten, so that file put back later is a file
        // that appears (D213).
        crate::library::forget_gone(db, root_id)?;
    }
    Ok(seen)
}

/// Bring one batch of a look's files into the library, each by its path under
/// the root and its path on disk.
fn take_in(
    db: &Db,
    root_id: i64,
    root: &Path,
    files: &[(PathBuf, PathBuf)],
    in_use: &dyn Fn(&Path) -> bool,
    read: &Reads,
    seen: &mut Seen,
) -> Result<(), DbError> {
    // What the library has already, and which downloads are under way, in
    // one hold of the lock: `record_media` runs before a job is marked done,
    // so a download's file is either still its job's or already a row. A
    // cancelled download has no job: a media file it left is read here as
    // one a person put in the folder would be (D204, D206), unless it is a
    // file a person removed and kept (D213). A stream or a scratch it left
    // is not among `files` at all: the library does not claim one (D216).
    let (had, unfinished, names) = {
        let conn = db.0.lock().unwrap();
        let had: Vec<Had> = files
            .iter()
            .map(|(rel, _)| localimport::had(&conn, root_id, &rel.to_string_lossy()))
            .collect::<Result<_, _>>()?;
        // One with no row under this name may have one under another (D228).
        let new = files.iter().zip(&had);
        let new = new
            .filter(|(_, had)| !matches!(had, Had::Row { .. }))
            .map(|((rel, _), _)| localimport::letters(&rel.to_string_lossy()))
            .collect();
        let names = localimport::names_of(&conn, root_id, &new)?;
        (had, unfinished_ids(&conn)?, names)
    };

    // Tags are read with the lock let go: a folder of new files is a read of
    // every one, and playback must not wait on it.
    let mut found = Vec::new();
    for ((rel, f), had) in files.iter().zip(had) {
        let name = f
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default();
        if carries_id(&name, &unfinished) {
            continue;
        }
        let size = std::fs::metadata(f).ok().map(|m| m.len() as i64);
        match had {
            Had::Row { filesize, .. } if size.is_some() && filesize == size => continue,
            // A file with no row and a removal on record at its size is
            // neither read nor held, whichever path brought the look here:
            // its own, its folder's or the whole root's (D213). Nor is one
            // whose size cannot be read, as when it has left since the look
            // began: read now it would be a row again, for a file that is
            // gone. The look that hears it leave forgets the removal.
            Had::Removed { filesize } if size.is_none_or(|size| size == filesize) => continue,
            _ => {}
        }
        // A file the library has already, asked about by the name it had
        // before: the look at the name it has now sees to it.
        let known_as = localimport::other_names(root, &rel.to_string_lossy(), &names);
        if !known_as.is_empty() && !crate::platform::platform().as_spelled(root, rel) {
            continue;
        }
        if in_use(f) {
            seen.held.push(rel.clone());
            continue;
        }
        if let Some(mut f) = read(root, f, size) {
            f.known_as = known_as;
            found.push((f, had));
        }
    }
    if found.is_empty() {
        return Ok(());
    }

    let mut conn = db.0.lock().unwrap();
    let tx = conn.transaction()?;
    for (f, had) in &mut found {
        localimport::only_renamed(&tx, root_id, f)?;
        match localimport::put(&tx, root_id, f, had)? {
            Put::Added(_) => seen.added += 1,
            Put::Updated(_) => seen.updated += 1,
            Put::Kept(_) | Put::LeftOut => {}
        }
    }
    tx.commit()?;
    Ok(())
}

/// The video ids of every download that is not done.
fn unfinished_ids(conn: &Connection) -> Result<Vec<String>, DbError> {
    let mut st =
        conn.prepare("SELECT video_id FROM jobs WHERE status != 'done' AND video_id IS NOT NULL")?;
    let rows = st.query_map([], |r| r.get::<_, String>(0))?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

/// Whether a file name carries the `[id]` yt-dlp puts in everything it writes
/// for one of these downloads (the output template in `pipeline.rs`).
fn carries_id(name: &str, ids: &[String]) -> bool {
    ids.iter().any(|id| name.contains(&format!("[{id}]")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hp-watch-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A library with one root, at `dir`.
    fn library(dir: &Path) -> Db {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::schema_for_tests()).unwrap();
        conn.execute(
            "INSERT INTO library_roots (id, label, path) VALUES (1, 'Music', ?1)",
            [dir.to_string_lossy()],
        )
        .unwrap();
        Db(Mutex::new(conn))
    }

    fn paths(ps: &[&str]) -> BTreeSet<PathBuf> {
        ps.iter().map(PathBuf::from).collect()
    }

    fn titles(db: &Db) -> Vec<String> {
        let conn = db.0.lock().unwrap();
        let mut st = conn
            .prepare("SELECT title FROM media ORDER BY title")
            .unwrap();
        let rows = st.query_map([], |r| r.get::<_, String>(0)).unwrap();
        rows.map(|r| r.unwrap()).collect()
    }

    /// A stick renamed is a root that moved without its watch having ended.
    #[test]
    fn a_watch_goes_when_its_root_is_somewhere_else() {
        let watch = |path: &str| Active {
            generation: 1,
            path: PathBuf::from(path),
            label: String::new(),
            told: BTreeSet::new(),
            _watch: TreeWatch::new(Box::new(())),
        };
        let mut roots = Roots::default();
        roots.active.insert(1, watch("/Volumes/HP/hp"));
        roots.active.insert(2, watch("/Volumes/HP 1/hp"));
        roots.active.insert(3, watch("/Users/me/Music"));
        roots.active.insert(4, watch("/Users/me/Gone"));
        let now = |id: i64, path: &str| drives::Known {
            id,
            label: String::new(),
            path: path.to_string(),
            volume: None,
            volume_rel: None,
        };
        roots.keep(&[
            now(1, "/Volumes/Music/hp"),
            now(2, "/Volumes/HP/hp"),
            now(3, "/Users/me/Music"),
        ]);
        assert_eq!(roots.active.keys().collect::<Vec<_>>(), [&3]);
    }

    fn free(_: &Path) -> bool {
        false
    }

    #[test]
    fn a_root_is_looked_at_once_it_has_been_quiet() {
        let t0 = Instant::now();
        let mut pending = HashMap::new();
        note(&mut pending, 1, PathBuf::from("a.mp3"), t0);
        assert!(due(&pending, t0 + Duration::from_millis(1500)).is_empty());
        // Another file in the same copy puts it off again.
        note(
            &mut pending,
            1,
            PathBuf::from("b.mp3"),
            t0 + Duration::from_millis(1500),
        );
        assert!(due(&pending, t0 + Duration::from_millis(3000)).is_empty());
        assert_eq!(due(&pending, t0 + Duration::from_millis(3600)), [1]);
        assert_eq!(pending[&1].paths.len(), 2);
    }

    /// The Outcome of #111: drop files in, and they are in the library. A
    /// folder dropped in whole is walked.
    #[test]
    fn files_dropped_into_a_root_come_in() {
        let dir = scratch("drop");
        let db = library(&dir);
        std::fs::write(dir.join("Loose Track.mp3"), b"x").unwrap();
        std::fs::create_dir(dir.join("Album")).unwrap();
        std::fs::write(dir.join("Album").join("One.mp3"), b"x").unwrap();
        std::fs::write(dir.join("Album").join("cover.jpg"), b"x").unwrap();

        let seen = look(&db, 1, &dir, &paths(&["Loose Track.mp3", "Album"]), &free).unwrap();
        assert_eq!((seen.added, seen.updated), (2, 0));
        assert_eq!(seen.missing, None);
        assert_eq!(titles(&db), ["Loose Track", "One"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D227: a link that turns up in a root brings nothing in, as a scan of
    /// it would not: the files behind it are in the library where they lie,
    /// or are no part of it. The watch walked into one, since a walk follows
    /// the path it starts from, and every song was there twice.
    #[test]
    fn a_link_in_a_root_brings_nothing_in() {
        let dir = scratch("link");
        let root = dir.join("Music");
        for (folder, song) in [("Music/Songs", "ours.mp3"), ("Elsewhere", "theirs.mp3")] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
            std::fs::write(dir.join(folder).join(song), b"x").unwrap();
        }
        let db = library(&root);
        look(&db, 1, &root, &paths(&["Songs"]), &free).unwrap();
        assert_eq!(titles(&db), ["ours"]);

        let links = [("Songs", "Fav"), ("../Elsewhere", "Out")];
        for (to, at) in links {
            crate::platform::link_folder(&root.join(to).canonicalize().unwrap(), &root.join(at));
        }
        for heard in [
            "Fav",
            "Out",
            "Fav/ours.mp3",
            "Out/theirs.mp3",
            // The whole root, as when too much changed to list.
            "",
        ] {
            let seen = look(&db, 1, &root, &paths(&[heard]), &free).unwrap();
            assert_eq!((seen.added, seen.updated), (0, 0), "{heard}");
            assert_eq!(titles(&db), ["ours"], "{heard}");
        }
        for (_, at) in links {
            let at = root.join(at);
            let _ = std::fs::remove_dir(&at).or_else(|_| std::fs::remove_file(&at));
        }
        // Gone again, it is heard as anything that goes is.
        let seen = look(&db, 1, &root, &paths(&["Fav"]), &free).unwrap();
        assert_eq!(seen.missing, Some(BTreeSet::new()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D228: a file renamed by its capitals is heard by both its names, and
    /// on Windows both open it. It is the track it was, by the name it has
    /// now, whichever is heard last.
    #[test]
    fn a_rename_by_capitals_is_heard_as_the_same_track() {
        let dir = scratch("capitals");
        let db = library(&dir);
        std::fs::write(dir.join("Song.mp3"), b"x").unwrap();
        look(&db, 1, &dir, &paths(&["Song.mp3"]), &free).unwrap();
        if dir.join("SONG.mp3").exists() {
            let name = || -> Vec<(i64, String)> {
                let conn = db.0.lock().unwrap();
                let mut st = conn.prepare("SELECT id, relpath FROM media").unwrap();
                let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
                rows.map(|r| r.unwrap()).collect()
            };
            for (old, new) in [("Song.mp3", "song.mp3"), ("song.mp3", "Song.mp3")] {
                std::fs::rename(dir.join(old), dir.join(new)).unwrap();
                for heard in [&[old, new][..], &[old], &[new], &[""]] {
                    let seen = look(&db, 1, &dir, &paths(heard), &free).unwrap();
                    assert_eq!(seen.added, 0, "{heard:?}");
                    assert_eq!(name(), [(1, new.to_string())], "{heard:?}");
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D272: an accent is written as one letter with the one it is on, or as
    /// a letter after it, and a Mac takes both for one name. A row by the
    /// other one than the folder lists, as a download once wrote it on a
    /// stick, is the same track and gets the name that is listed.
    #[test]
    fn a_name_with_an_accent_is_one_track_however_it_is_written() {
        let dir = scratch("accent");
        let db = library(&dir);
        let (one, apart) = ("Caf\u{e9}.mp3", "Cafe\u{301}.mp3");
        std::fs::write(dir.join(one), b"x").unwrap();
        let names = || -> Vec<(i64, String)> {
            let conn = db.0.lock().unwrap();
            let mut st = conn.prepare("SELECT id, relpath FROM media").unwrap();
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
            rows.map(|r| r.unwrap()).collect()
        };
        if dir.join(apart).exists() {
            let mut files = std::fs::read_dir(&dir).unwrap();
            let listed = files.next().unwrap().unwrap().file_name();
            let other = if listed == *one { apart } else { one };
            {
                let conn = db.0.lock().unwrap();
                conn.execute(
                    "INSERT INTO media (id, root_id, relpath, kind, title, filesize, added_at)
                     VALUES (1, 1, ?1, 'audio', 'x', 1, 0)",
                    [other],
                )
                .unwrap();
            }
            for heard in ["", listed.to_str().unwrap()] {
                let seen = look(&db, 1, &dir, &paths(&[heard]), &free).unwrap();
                assert_eq!(seen.added, 0, "{heard:?}");
                assert_eq!(names(), [(1, listed.to_str().unwrap().to_string())]);
            }
        } else {
            // Two names, and so two files.
            std::fs::write(dir.join(apart), b"x").unwrap();
            look(&db, 1, &dir, &paths(&[one, apart]), &free).unwrap();
            assert_eq!(names().len(), 2);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D228, D137: a download renamed by its capitals, or in a folder that
    /// was, keeps the title, the artist and the length its site gave it. The
    /// watch read the file for them, and most files say something else.
    #[test]
    fn a_rename_by_capitals_leaves_what_the_row_says() {
        let dir = scratch("capitals-said");
        std::fs::create_dir(dir.join("youtube")).unwrap();
        std::fs::write(dir.join("youtube").join("A [abc].webm"), b"x").unwrap();
        let db = library(&dir);
        let old = Path::new("youtube").join("A [abc].webm");
        let said = || -> (String, String, Option<String>, Option<f64>) {
            let conn = db.0.lock().unwrap();
            conn.query_row(
                "SELECT relpath, title, uploader, duration_s FROM media WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap()
        };
        {
            let conn = db.0.lock().unwrap();
            conn.execute(
                "INSERT INTO media (id, root_id, relpath, kind, title, uploader, duration_s,
                                    filesize, added_at)
                 VALUES (1, 1, ?1, 'video', 'Song', 'The Artist', 200.0, 1, 0)",
                [old.to_string_lossy()],
            )
            .unwrap();
        }
        if dir.join("YOUTUBE").exists() {
            std::fs::rename(dir.join("youtube"), dir.join("YouTube")).unwrap();
            let seen = look(&db, 1, &dir, &paths(&["youtube", "YouTube"]), &free).unwrap();
            // Told of as a change, or the windows would keep the old path.
            assert_eq!((seen.added, seen.updated), (0, 1));
            let new = Path::new("YouTube").join("A [abc].webm");
            let as_it_was = ("Song".into(), Some("The Artist".into()), Some(200.0));
            let (rel, title, artist, length) = said();
            assert_eq!(rel, new.to_string_lossy());
            assert_eq!((title, artist, length), as_it_was);

            // Another file by then, it is read as any that has changed.
            std::fs::write(dir.join(&new), b"xx").unwrap();
            std::fs::rename(dir.join("YouTube"), dir.join("youtube")).unwrap();
            let seen = look(&db, 1, &dir, &paths(&["youtube"]), &free).unwrap();
            assert_eq!((seen.added, seen.updated), (0, 1));
            assert_eq!(said().1, "A [abc]");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D228: a title that was only the file's name follows it. And of two rows
    /// for one file, the one that is left is asked, not the one that goes.
    #[test]
    fn a_rename_by_capitals_is_read_where_the_row_says_nothing_of_its_own() {
        let dir = scratch("capitals-named");
        std::fs::write(dir.join("abba.mp3"), b"x").unwrap();
        std::fs::create_dir(dir.join("album")).unwrap();
        std::fs::write(dir.join("album").join("x.mp3"), b"xx").unwrap();
        let db = library(&dir);
        if dir.join("ABBA.mp3").exists() {
            {
                let conn = db.0.lock().unwrap();
                for (id, rel, title, size) in [
                    (1, PathBuf::from("abba.mp3"), "abba", 1),
                    (2, Path::new("album").join("x.mp3"), "Old title", 1),
                    (3, Path::new("Album").join("x.mp3"), "New title", 2),
                ] {
                    conn.execute(
                        "INSERT INTO media (id, root_id, relpath, kind, title, filesize, added_at)
                         VALUES (?1, 1, ?2, 'audio', ?3, ?4, 0)",
                        rusqlite::params![id, rel.to_string_lossy(), title, size],
                    )
                    .unwrap();
                }
            }
            std::fs::rename(dir.join("abba.mp3"), dir.join("ABBA.mp3")).unwrap();
            std::fs::rename(dir.join("album"), dir.join("ALBUM")).unwrap();
            let told = paths(&["abba.mp3", "ABBA.mp3", "album", "ALBUM"]);
            look(&db, 1, &dir, &told, &free).unwrap();
            let conn = db.0.lock().unwrap();
            let mut all = conn
                .prepare("SELECT id, title, filesize FROM media ORDER BY id")
                .unwrap();
            let rows: Vec<(i64, String, i64)> = all
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            assert_eq!(rows, [(1, "ABBA".into(), 1), (2, "x".into(), 2)]);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D228: a folder of more files than one batch, renamed by its capitals.
    /// Its old name still opens every file, and a later batch asked by that
    /// one gave them all the old name back.
    #[test]
    fn a_long_folder_renamed_by_its_capitals_has_its_new_name() {
        let dir = scratch("capitals-long");
        std::fs::create_dir(dir.join("album")).unwrap();
        for n in 0..localimport::BATCH + 50 {
            std::fs::write(dir.join("album").join(format!("{n:03}.mp3")), b"x").unwrap();
        }
        let db = library(&dir);
        look(&db, 1, &dir, &paths(&["album"]), &free).unwrap();
        if dir.join("ALBUM").exists() {
            std::fs::rename(dir.join("album"), dir.join("ALBUM")).unwrap();
            look(&db, 1, &dir, &paths(&["album", "ALBUM"]), &free).unwrap();
            let conn = db.0.lock().unwrap();
            let (all, new): (usize, usize) = conn
                .query_row(
                    "SELECT count(*), total(relpath GLOB 'ALBUM*') FROM media",
                    [],
                    |r| Ok((r.get(0)?, r.get::<_, f64>(1)? as usize)),
                )
                .unwrap();
            assert_eq!(
                (all, new),
                (localimport::BATCH + 50, localimport::BATCH + 50)
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A row the library already has at that size is not read again: that is
    /// what keeps a download's title, and what keeps a long copy cheap.
    #[test]
    fn a_file_the_library_has_at_that_size_is_left_alone() {
        let dir = scratch("known");
        let db = library(&dir);
        std::fs::write(dir.join("song.mp3"), b"x").unwrap();
        {
            let conn = db.0.lock().unwrap();
            conn.execute(
                "INSERT INTO media (root_id, relpath, kind, title, filesize, added_at)
                 VALUES (1, 'song.mp3', 'audio', 'Named by the pipeline', 1, 0)",
                [],
            )
            .unwrap();
        }
        let seen = look(&db, 1, &dir, &paths(&["song.mp3"]), &free).unwrap();
        assert_eq!((seen.added, seen.updated), (0, 0));
        assert_eq!(titles(&db), ["Named by the pipeline"]);

        // Written again at another size, it is read again.
        std::fs::write(dir.join("song.mp3"), b"xx").unwrap();
        let seen = look(&db, 1, &dir, &paths(&["song.mp3"]), &free).unwrap();
        assert_eq!((seen.added, seen.updated), (0, 1));
        assert_eq!(titles(&db), ["song"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_still_being_copied_waits() {
        let dir = scratch("copying");
        let db = library(&dir);
        std::fs::write(dir.join("big.mp4"), b"x").unwrap();
        let seen = look(&db, 1, &dir, &paths(&["big.mp4"]), &|_| true).unwrap();
        assert_eq!(seen.added, 0);
        assert_eq!(seen.held, [PathBuf::from("big.mp4")]);
        assert!(titles(&db).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The source a download fetched, whole, and the MP3's scratch file are
    /// media files by their names; they carry the job's id and are left to
    /// the pipeline. The same id, done, is an ordinary file. A stream of a
    /// video download is not here: it used to be left for its job's id like
    /// these, and is now no track with a job or without one (D216, below).
    #[test]
    fn a_download_under_way_is_left_to_the_pipeline() {
        let dir = scratch("download");
        let db = library(&dir);
        std::fs::create_dir(dir.join("youtube")).unwrap();
        for f in [
            "Song [abc123].webm",
            "Song [abc123].part.mp3",
            "Other [zzz].mp3",
        ] {
            std::fs::write(dir.join("youtube").join(f), b"x").unwrap();
        }
        {
            let conn = db.0.lock().unwrap();
            conn.execute(
                "INSERT INTO jobs (url, status, video_id, created_at, updated_at)
                 VALUES ('https://youtu.be/abc123', 'running', 'abc123', 0, 0)",
                [],
            )
            .unwrap();
        }
        let seen = look(&db, 1, &dir, &paths(&["youtube"]), &free).unwrap();
        assert_eq!(seen.added, 1);
        assert_eq!(titles(&db), ["Other [zzz]"]);

        assert!(carries_id("Song [abc123].webm", &["abc123".into()]));
        assert!(!carries_id("Song abc123.webm", &["abc123".into()]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D206, D204: a download stopped with a whole file on disk. Paused, its
    /// row keeps the file out of the library until a Resume lands it.
    /// Cancelled, the row is gone and nothing answers for the file, so it
    /// comes in as any file in the folder does: Cancel deletes nothing.
    #[test]
    fn a_paused_downloads_file_waits_and_a_cancelled_ones_comes_in() {
        let dir = scratch("stopped");
        let db = library(&dir);
        std::fs::create_dir(dir.join("youtube")).unwrap();
        std::fs::write(dir.join("youtube").join("Song [abc123].mp3"), b"x").unwrap();
        {
            let conn = db.0.lock().unwrap();
            conn.execute(
                "INSERT INTO jobs (id, url, status, video_id, created_at, updated_at)
                 VALUES (1, 'https://youtu.be/abc123', 'paused', 'abc123', 0, 0)",
                [],
            )
            .unwrap();
        }
        let seen = look(&db, 1, &dir, &paths(&["youtube"]), &free).unwrap();
        assert_eq!(seen.added, 0, "a paused download's file");
        assert!(titles(&db).is_empty());

        // What Cancel does to the row (`jobs::cancel_row`).
        {
            let conn = db.0.lock().unwrap();
            conn.execute("DELETE FROM jobs WHERE id = 1 AND status != 'done'", [])
                .unwrap();
        }
        let seen = look(&db, 1, &dir, &paths(&["youtube"]), &free).unwrap();
        assert_eq!(seen.added, 1, "a cancelled download's file");
        assert_eq!(titles(&db), ["Song [abc123]"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D216, the fault as the hand test of 2026-12-22 met it: video downloads
    /// cancelled part way, and no job with a row. One had its picture whole
    /// and its sound part way; one was merging, both streams whole and the
    /// merge part written; one had finished, and Cancel came in its last
    /// moment (D206). The streams and the merge's scratch are not tracks by
    /// any way a look comes to them: a file's own path, the folder (how
    /// Windows reports a change one folder down, D213), the whole root after
    /// an overflow. Not read, and not held either while another program has
    /// them open. The whole file comes in as it did, and nothing is deleted.
    #[test]
    fn what_a_cancelled_download_was_still_making_is_not_a_track() {
        let dir = scratch("cancelled-halves");
        let db = library(&dir);
        let folder = PathBuf::from("youtube");
        std::fs::create_dir(dir.join(&folder)).unwrap();
        let making = [
            "Song [abc123].f137.mp4",
            "Song [abc123].f251.webm.part",
            "Clip [def456].f399.mp4",
            "Clip [def456].f251-10.webm",
            "Clip [def456].temp.mp4",
        ];
        let whole = "Whole [ghi789].mp4";
        for f in making.iter().chain([&whole]) {
            std::fs::write(dir.join(&folder).join(f), b"x").unwrap();
        }

        let closed: &dyn Fn(&Path) -> bool = &free;
        let open: &dyn Fn(&Path) -> bool = &|_| true;
        for f in making {
            for (way, in_use) in [("closed", closed), ("open", open)] {
                let own = BTreeSet::from([folder.join(f)]);
                let seen = look(&db, 1, &dir, &own, in_use).unwrap();
                assert_eq!(seen, Seen::default(), "{f}, by its own path, {way}");
            }
        }
        assert!(titles(&db).is_empty());

        // The folder, with everything in it still open: only the whole file
        // is waited for.
        let seen = look(&db, 1, &dir, &paths(&["youtube"]), open).unwrap();
        assert_eq!((seen.added, seen.updated), (0, 0));
        assert_eq!(seen.held, [folder.join(whole)]);

        for (way, changed, added) in [("the folder", "youtube", 1), ("an overflow", "", 0)] {
            let seen = look(&db, 1, &dir, &paths(&[changed]), closed).unwrap();
            assert_eq!((seen.added, seen.updated), (added, 0), "{way}");
            assert!(seen.held.is_empty(), "{way}: {:?}", seen.held);
            assert_eq!(titles(&db), ["Whole [ghi789]"], "{way}");
        }
        for f in making {
            assert!(dir.join(&folder).join(f).is_file(), "{f} is still on disk");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #78, D83: a file that leaves is counted, never dropped.
    #[test]
    fn a_file_that_leaves_is_counted_and_its_row_stays() {
        let dir = scratch("leaves");
        let db = library(&dir);
        std::fs::write(dir.join("gone.mp3"), b"x").unwrap();
        look(&db, 1, &dir, &paths(&["gone.mp3"]), &free).unwrap();
        std::fs::remove_file(dir.join("gone.mp3")).unwrap();

        let seen = look(&db, 1, &dir, &paths(&["gone.mp3"]), &free).unwrap();
        assert_eq!(seen.missing, Some(paths(&["gone.mp3"])));
        assert_eq!(titles(&db), ["gone"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Too many changes to list: the whole root is looked at, and anything
    /// may have left.
    #[test]
    fn an_overflow_looks_at_the_whole_root() {
        let dir = scratch("overflow");
        let db = library(&dir);
        std::fs::create_dir_all(dir.join("a").join("b")).unwrap();
        std::fs::write(dir.join("a").join("b").join("deep.flac"), b"x").unwrap();
        let seen = look(&db, 1, &dir, &paths(&[""]), &free).unwrap();
        assert_eq!(seen.added, 1);
        assert_eq!(seen.missing, Some(BTreeSet::new()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The partial download left beside the tracks in `four_removed`.
    fn leftover() -> PathBuf {
        Path::new("youtube").join("Leftover [zz].webm.part")
    }

    /// Every removal on record: relpath and size.
    fn removals(db: &Db) -> Vec<(String, i64)> {
        let conn = db.0.lock().unwrap();
        let mut st = conn
            .prepare("SELECT relpath, filesize FROM removed ORDER BY relpath")
            .unwrap();
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        rows.map(|r| r.unwrap()).collect()
    }

    /// The hand test of 2026-12-22 up to the fault (D213): four downloads one
    /// folder below their root (D49), each its own size, with a partial
    /// download beside them; all four in the library, then removed as a
    /// checked selection with their files kept (D83, D84). Returns the root,
    /// the library and the four files, relative to the root.
    fn four_removed(name: &str) -> (PathBuf, Db, Vec<PathBuf>) {
        let dir = scratch(name);
        let db = library(&dir);
        std::fs::create_dir(dir.join("youtube")).unwrap();
        let rels: Vec<PathBuf> = (0..4)
            .map(|i| Path::new("youtube").join(format!("Song {i} [id{i}].mp3")))
            .collect();
        for (i, rel) in rels.iter().enumerate() {
            std::fs::write(dir.join(rel), vec![b'x'; 10 + i]).unwrap();
        }
        std::fs::write(dir.join(leftover()), b"p").unwrap();
        let seen = look(&db, 1, &dir, &paths(&["youtube"]), &free).unwrap();
        assert_eq!((seen.added, seen.updated), (4, 0));
        {
            let ids: Vec<i64> = {
                let conn = db.0.lock().unwrap();
                let mut st = conn.prepare("SELECT id FROM media ORDER BY id").unwrap();
                let rows = st.query_map([], |r| r.get(0)).unwrap();
                rows.map(|r| r.unwrap()).collect()
            };
            assert_eq!(crate::library::remove_many(&db, &ids).unwrap().len(), 4);
        }
        assert!(titles(&db).is_empty());
        // Remembered where the watch will look for them, at the size on disk.
        let want: Vec<(String, i64)> = rels
            .iter()
            .enumerate()
            .map(|(i, rel)| (rel.to_string_lossy().to_string(), 10 + i as i64))
            .collect();
        assert_eq!(removals(&db), want);
        (dir, db, rels)
    }

    /// D213, the fault as it was seen: the partial download beside four
    /// removed tracks is deleted, and the four stay out. By each way a look
    /// comes to a removed file: the deleted file's own path, the folder
    /// (which Windows reports once it is next listed, and which brought all
    /// four back), a removed file's own path while another program has it
    /// open, and the whole root after an overflow. Not read, and not held
    /// either: a held file is looked at again every second.
    #[test]
    fn a_removed_tracks_file_stays_out_whatever_changes_beside_it() {
        let (dir, db, rels) = four_removed("removed-stays-out");
        std::fs::remove_file(dir.join(leftover())).unwrap();

        let closed: &dyn Fn(&Path) -> bool = &free;
        let open: &dyn Fn(&Path) -> bool = &|_| true;
        for (way, changed, in_use) in [
            ("the deleted file's own path", leftover(), closed),
            ("the folder", PathBuf::from("youtube"), closed),
            ("a removed file's own path, open", rels[0].clone(), open),
            ("an overflow", PathBuf::new(), closed),
        ] {
            let seen = look(&db, 1, &dir, &BTreeSet::from([changed]), in_use).unwrap();
            assert_eq!((seen.added, seen.updated), (0, 0), "{way}");
            assert!(seen.held.is_empty(), "{way}: {:?}", seen.held);
            assert!(titles(&db).is_empty(), "{way}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D213 keeps out the one file, not its folder: what lands beside a
    /// removed track comes in as it always did (D137), alone.
    #[test]
    fn a_file_that_lands_beside_a_removed_one_still_comes_in() {
        let (dir, db, _) = four_removed("removed-new-beside");
        std::fs::write(dir.join("youtube").join("New Arrival.mp3"), b"n").unwrap();
        let seen = look(&db, 1, &dir, &paths(&["youtube"]), &free).unwrap();
        assert_eq!((seen.added, seen.updated), (1, 0));
        assert_eq!(titles(&db), ["New Arrival"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D213: a removed file is told by its path and its size, as a row's is.
    /// Another size at that path is another file, and comes in.
    #[test]
    fn a_removed_file_at_another_size_is_another_file() {
        let (dir, db, rels) = four_removed("removed-other-size");
        std::fs::write(dir.join(&rels[1]), vec![b'x'; 99]).unwrap();
        let seen = look(&db, 1, &dir, &paths(&["youtube"]), &free).unwrap();
        assert_eq!((seen.added, seen.updated), (1, 0));
        assert_eq!(titles(&db), ["Song 1 [id1]"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D213: the look that hears a removed file leave forgets the removal,
    /// so the same file put back later is a file that appears (D137). There
    /// is no row to count as missing: it was removed.
    #[test]
    fn a_removed_file_that_left_and_came_back_is_a_file_that_appeared() {
        let (dir, db, rels) = four_removed("removed-left-and-back");
        let rel = rels[2].clone();
        let name = rel.to_string_lossy().to_string();
        std::fs::remove_file(dir.join(&rel)).unwrap();

        let seen = look(&db, 1, &dir, &BTreeSet::from([rel.clone()]), &free).unwrap();
        assert_eq!(seen.missing, Some(BTreeSet::new()));
        let left = removals(&db);
        assert_eq!(left.len(), 3, "the three still on disk stay on record");
        assert!(left.iter().all(|(r, _)| *r != name), "{left:?}");

        // The same bytes, back where they were.
        std::fs::write(dir.join(&rel), vec![b'x'; 12]).unwrap();
        let seen = look(&db, 1, &dir, &BTreeSet::from([rel]), &free).unwrap();
        assert_eq!((seen.added, seen.updated), (1, 0));
        assert_eq!(titles(&db), ["Song 2 [id2]"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D213: the record is not read where there is a row. A removed track's
    /// row is back by some other hand (a click on its root, the URL again)
    /// and is stale: it says 11 bytes where the file, and the removal still
    /// on record under it, say 10. The row decides, so the file is read
    /// again as any row's changed file is.
    #[test]
    fn a_row_outranks_a_removal() {
        let (dir, db, rels) = four_removed("removed-row-outranks");
        let rel = rels[0].clone();
        {
            let conn = db.0.lock().unwrap();
            conn.execute(
                "INSERT INTO media (root_id, relpath, kind, title, filesize, added_at)
                 VALUES (1, ?1, 'audio', 'Back by another hand', 11, 0)",
                [rel.to_string_lossy()],
            )
            .unwrap();
        }
        let seen = look(&db, 1, &dir, &BTreeSet::from([rel]), &free).unwrap();
        assert_eq!((seen.added, seen.updated), (0, 1));
        assert_eq!(titles(&db), ["Song 0 [id0]"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D213: a removed file that leaves while a look is under way is not a
    /// row again. The look had walked its folder and found it; by the time
    /// its turn comes its size cannot be read, so it matches no record's
    /// size, and read from its name alone it would be a row for a file that
    /// is gone. The new file beside it is looked at first, and that is when
    /// the removed one is deleted here. The look that then hears it leave
    /// forgets the removal.
    #[test]
    fn a_removed_file_that_leaves_during_a_look_is_not_a_row() {
        let (dir, db, rels) = four_removed("removed-leaves-mid-look");
        std::fs::write(dir.join("youtube").join("A New One.mp3"), b"n").unwrap();
        let leaving = dir.join(&rels[0]);
        let seen = look(&db, 1, &dir, &paths(&["youtube"]), &|_| {
            let _ = std::fs::remove_file(&leaving);
            false
        })
        .unwrap();
        assert!(!leaving.exists());
        assert_eq!((seen.added, seen.updated), (1, 0));
        assert_eq!(titles(&db), ["A New One"]);
        // Nothing was heard leaving, so nothing is forgotten yet.
        assert_eq!(seen.missing, None);
        assert_eq!(removals(&db).len(), 4);

        let seen = look(&db, 1, &dir, &BTreeSet::from([rels[0].clone()]), &free).unwrap();
        assert_eq!((seen.added, seen.updated), (0, 0));
        assert_eq!(removals(&db).len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D213's cost for a leaving nobody heard (the app closed, the drive
    /// out): forgetting asks whether the file is there now, not whether it
    /// ever left. Two removed files leave with no look. One is back at its
    /// size before anything is heard leaving the root: it still has its
    /// record, and stays out through what is heard leaving afterwards, by
    /// its folder and by an overflow. The other is still away when something
    /// is heard leaving: its removal is forgotten, and put back it is a file
    /// that appears.
    #[test]
    fn a_removed_file_back_before_anything_is_heard_leaving_stays_out() {
        let (dir, db, rels) = four_removed("removed-left-unheard");
        let (back, away) = (rels[2].clone(), rels[3].clone());
        std::fs::remove_file(dir.join(&back)).unwrap();
        std::fs::remove_file(dir.join(&away)).unwrap();

        // The same bytes, back where they were, and heard arriving.
        std::fs::write(dir.join(&back), vec![b'x'; 12]).unwrap();
        let seen = look(&db, 1, &dir, &BTreeSet::from([back.clone()]), &free).unwrap();
        assert_eq!((seen.added, seen.updated, seen.missing), (0, 0, None));
        assert_eq!(removals(&db).len(), 4);

        // Something else is heard leaving the root.
        std::fs::remove_file(dir.join(leftover())).unwrap();
        let seen = look(&db, 1, &dir, &BTreeSet::from([leftover()]), &free).unwrap();
        assert_eq!((seen.added, seen.updated), (0, 0));
        let on_record: Vec<String> = removals(&db).into_iter().map(|(rel, _)| rel).collect();
        assert_eq!(on_record.len(), 3, "{on_record:?}");
        assert!(on_record.contains(&back.to_string_lossy().to_string()));
        assert!(!on_record.contains(&away.to_string_lossy().to_string()));

        for (way, changed) in [
            ("the folder", PathBuf::from("youtube")),
            ("an overflow", PathBuf::new()),
        ] {
            let seen = look(&db, 1, &dir, &BTreeSet::from([changed]), &free).unwrap();
            assert_eq!((seen.added, seen.updated), (0, 0), "{way}");
            assert_eq!(removals(&db).len(), 3, "{way}");
        }
        assert!(titles(&db).is_empty());

        std::fs::write(dir.join(&away), vec![b'x'; 13]).unwrap();
        let seen = look(&db, 1, &dir, &BTreeSet::from([away]), &free).unwrap();
        assert_eq!((seen.added, seen.updated), (1, 0));
        assert_eq!(titles(&db), ["Song 3 [id3]"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D218, as D137 had it: nothing waits for the database while a look
    /// asks whether a file is still open and reads it.
    #[test]
    fn a_look_lets_the_database_go_while_it_reads() {
        let dir = scratch("look-lock");
        let db = library(&dir);
        std::fs::write(dir.join("One.mp3"), b"x").unwrap();
        let mut seen = Seen::default();
        let one = [(PathBuf::from("One.mp3"), dir.join("One.mp3"))];
        let free = || assert!(db.0.try_lock().is_ok());
        let in_use = |_: &Path| {
            free();
            false
        };
        let read = |root: &Path, path: &Path, size| {
            free();
            Found::read(root, path, size)
        };
        take_in(&db, 1, &dir, &one, &in_use, &read, &mut seen).unwrap();
        assert_eq!(seen.added, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D218: a look reads with the database let go, so a download can land,
    /// and a person can remove a track, between the reading and the writing.
    /// The download's row keeps the words the pipeline gave it, and the
    /// removed track stays out: its file had changed size, so the look was
    /// reading it again.
    #[test]
    fn what_happens_during_a_look_outranks_it() {
        let dir = scratch("look-races");
        let db = library(&dir);
        std::fs::write(dir.join("landed.mp3"), b"x").unwrap();
        std::fs::write(dir.join("removed.mp3"), b"longer than its row says").unwrap();
        let id = {
            let conn = db.0.lock().unwrap();
            conn.execute(
                "INSERT INTO media (root_id, relpath, kind, title, filesize, added_at)
                 VALUES (1, 'removed.mp3', 'audio', 'Removed', 1, 0)",
                [],
            )
            .unwrap();
            conn.last_insert_rowid()
        };
        // Asked of each file just before it is read.
        let meanwhile = |f: &Path| {
            if f.ends_with("landed.mp3") {
                let conn = db.0.lock().unwrap();
                conn.execute(
                    "INSERT INTO media (root_id, relpath, kind, title, filesize, added_at)
                     VALUES (1, 'landed.mp3', 'audio', 'Named by the pipeline', 1, 0)",
                    [],
                )
                .unwrap();
            } else {
                crate::library::remove(&db, id).unwrap();
            }
            false
        };
        let seen = look(&db, 1, &dir, &paths(&[""]), &meanwhile).unwrap();
        assert_eq!((seen.added, seen.updated), (0, 0));
        assert_eq!(titles(&db), ["Named by the pipeline"]);
        assert_eq!(removals(&db).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D218: a file thrown away from a root that is a whole drive goes into
    /// the bin at the top of it, and Windows tells of both. It has left; it
    /// has not come in under the bin's name for it. The bin being emptied is
    /// not something leaving the library.
    #[test]
    fn a_file_thrown_away_leaves_and_does_not_come_in_from_the_bin() {
        let dir = scratch("bin");
        let db = library(&dir);
        std::fs::write(dir.join("Beach.mp3"), b"x").unwrap();
        look(&db, 1, &dir, &paths(&["Beach.mp3"]), &free).unwrap();
        let bin = dir.join("$RECYCLE.BIN").join("S-1-5-21");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::rename(dir.join("Beach.mp3"), bin.join("$R1.mp3")).unwrap();

        let binned = Path::new("$RECYCLE.BIN").join("S-1-5-21").join("$R1.mp3");
        let changed = BTreeSet::from([PathBuf::from("Beach.mp3"), binned.clone()]);
        let seen = look(&db, 1, &dir, &changed, &free).unwrap();
        assert_eq!((seen.added, seen.updated), (0, 0));
        assert_eq!(seen.missing, Some(paths(&["Beach.mp3"])));

        // The bin alone, filled or emptied: nothing to see to.
        for changed in ["$RECYCLE.BIN", "$RECYCLE.BIN/S-1-5-21"] {
            let seen = look(&db, 1, &dir, &paths(&[changed]), &free).unwrap();
            assert_eq!(seen, Seen::default(), "{changed}");
        }
        std::fs::remove_file(dir.join(&binned)).unwrap();
        let seen = look(&db, 1, &dir, &BTreeSet::from([binned]), &free).unwrap();
        assert_eq!(seen, Seen::default());
        assert_eq!(titles(&db), ["Beach"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D218, D137: another notice comes when one more file has gone. Told by
    /// a count, two gone and then dropped from the library were still two
    /// told, and the next to leave was not said, nor was a file that came
    /// back and left again.
    #[test]
    fn a_file_that_goes_after_a_prune_is_said() {
        let dir = scratch("told");
        let db = library(&dir);
        for n in ["a.mp3", "b.mp3", "c.mp3"] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        look(&db, 1, &dir, &paths(&[""]), &free).unwrap();
        let mut told = BTreeSet::new();
        let mut heard = |name: &str| {
            let seen = look(&db, 1, &dir, &paths(&[name]), &free).unwrap();
            more_gone(&mut told, &seen)
        };

        std::fs::remove_file(dir.join("a.mp3")).unwrap();
        std::fs::remove_file(dir.join("b.mp3")).unwrap();
        assert!(heard("a.mp3"));
        // Looked at again with nothing more gone, nothing more is said.
        assert!(!heard("b.mp3"));

        assert_eq!(crate::library::prune(&db, 1).unwrap(), 2);
        std::fs::remove_file(dir.join("c.mp3")).unwrap();
        assert!(heard("c.mp3"), "one more has gone since");

        // Back where it was, and away again.
        std::fs::write(dir.join("c.mp3"), b"x").unwrap();
        assert!(!heard("c.mp3"));
        std::fs::remove_file(dir.join("c.mp3")).unwrap();
        assert!(heard("c.mp3"), "it left again");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
