//! Roots on a drive that comes and goes (D28, D143).
//!
//! A flash drive is a root like any other while it is plugged in. While it is
//! not, its rows stay (D28), and the library window leaves them out of what
//! it lists and plays. What this module adds is the drive coming back under
//! another letter. Windows gives a stick the letter it had last time when
//! that letter is free and the next one along when it is not, so `E:\hp`
//! comes back as `F:\hp` because a phone was plugged in first. D28 said that
//! must not orphan the library, and until now it did.
//!
//! So a root that is there remembers the drive it is on, by the volume's
//! serial number, and where on the drive it is. A root that is not there is
//! looked for on every drive that is: one drive carrying that serial, with
//! the folder at the same place on it, is where the root has gone, and the
//! root's path is moved there. Its rows are `(root, relpath)` (D28), so they
//! follow with no more than that one write.
//!
//! The asking is split from the writing so the watcher can ask Windows with
//! the database lock let go: `known` reads, the platform answers, `mark` and
//! `follow` write.
//!
//! **Asking whether a root is there can take a long time** (D218). A folder
//! on a server that has gone answers in twenty to forty seconds, every time
//! it is asked, and a drive asleep in the time it takes to wake. So `here`,
//! the one place that asks, is called with the database let go and never on
//! the thread that serves the windows, and what a root last answered is kept
//! (`Presence`) for whoever cannot wait: the lists the windows draw, the
//! pipe, and a download looking for a folder to start in.

use crate::db::{self, Db, DbError};
use crate::localimport;
use crate::pipeline;
use crate::platform::Volume;
use rusqlite::{Connection, OptionalExtension, Row};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

/// How long a round of asking waits for the roots to answer before it goes
/// on without the ones that have not: the launch before it shows a window,
/// and the watcher before it gets on with the roots that did. A drive that
/// is awake answers in well under a millisecond.
pub const ANSWER: Duration = Duration::from_secs(1);

/// Whether a root is there now, asked of the disk. **It may wait**, for
/// longer than a person would: never with the database held, and never on the
/// thread that serves the windows (D218).
///
/// The one place that asks, so what counts as there is decided once. The
/// drive the root remembers (`library_roots.volume`) comes with the question
/// because a folder can outlive the drive that was mounted on it (#275); it
/// is not looked at yet.
pub fn here(path: &str, _volume: Option<&str>) -> bool {
    #[cfg(test)]
    during::asked();
    Path::new(path).is_dir()
}

/// What a test does while a root is being asked about: look whether the
/// database is free, or change something, as the rest of the app may while a
/// drive takes its time. For the thread that asks, and gone after.
#[cfg(test)]
pub mod during {
    use std::cell::RefCell;

    type Doing = Box<dyn FnMut(usize)>;
    thread_local!(static DOING: RefCell<Option<(usize, Doing)>> = const { RefCell::new(None) });

    /// Run `work`, with `doing` called at each asking in it, by its number
    /// from 1. Returns what `work` did and how often a root was asked.
    pub fn asks<T>(doing: impl FnMut(usize) + 'static, work: impl FnOnce() -> T) -> (T, usize) {
        DOING.with(|d| *d.borrow_mut() = Some((0, Box::new(doing))));
        let out = work();
        let asked = DOING.with(|d| d.borrow_mut().take()).map_or(0, |d| d.0);
        (out, asked)
    }

    pub(super) fn asked() {
        DOING.with(|d| {
            if let Some((n, doing)) = d.borrow_mut().as_mut() {
                *n += 1;
                doing(*n);
            }
        });
    }
}

/// What each root last answered, by its path. The answer is as old as the
/// last time somebody asked, which the watcher does every ten seconds.
#[derive(Default)]
pub struct Presence(Mutex<HashMap<String, bool>>);

impl Presence {
    /// Whether the root at `path` was there when it was last asked. One that
    /// has never been asked counts as there, as it does in the library window
    /// (`src/lib/drives.ts`): it was only just made, or its folder just picked.
    pub fn there(&self, path: &str) -> bool {
        self.last(path).unwrap_or(true)
    }

    /// What the root at `path` last answered, if it has been asked.
    pub fn last(&self, path: &str) -> Option<bool> {
        self.0.lock().unwrap().get(path).copied()
    }

    /// Keep an answer. Whether it is a different one from the last.
    pub fn note(&self, path: &str, there: bool) -> bool {
        let mut last = self.0.lock().unwrap();
        last.insert(path.to_string(), there).unwrap_or(true) != there
    }
}

/// The roots whoever holds this is still waiting to hear from, so that a
/// server that has gone is asked by one thread, and not by one more every
/// time round.
#[derive(Default)]
pub struct Asking(Mutex<HashMap<String, JoinHandle<()>>>);

impl Asking {
    /// Ask every root at once, each on a thread of its own, and return what
    /// was answered within `wait`. One root that does not answer costs the
    /// others nothing, and its own thread goes on waiting: whatever `ask`
    /// does with the answer is done when it comes. A root still being asked
    /// from an earlier round is not asked again.
    fn all<T: Send + 'static>(
        &self,
        roots: Vec<Known>,
        wait: Duration,
        ask: impl Fn(&Known) -> T + Send + Sync + 'static,
    ) -> Vec<(Known, T)> {
        let ask = Arc::new(ask);
        let (tx, rx) = channel();
        {
            let mut asking = self.0.lock().unwrap();
            asking.retain(|_, waiting| !waiting.is_finished());
            for k in roots {
                if asking.contains_key(&k.path) {
                    continue;
                }
                let (path, ask, tx) = (k.path.clone(), ask.clone(), tx.clone());
                let spawned = std::thread::Builder::new()
                    .name("hp-ask-root".into())
                    .spawn(move || {
                        let answer = ask(&k);
                        // Nobody may be waiting any more, and that is fine.
                        let _ = tx.send((k, answer));
                    });
                match spawned {
                    Ok(waiting) => {
                        asking.insert(path, waiting);
                    }
                    Err(e) => eprintln!("couldn't ask whether {path} is there: {e}"),
                }
            }
        }
        // The threads hold the only senders left, so this also ends when the
        // last of them has answered.
        drop(tx);
        let until = Instant::now() + wait;
        let mut answered = Vec::new();
        while let Ok(a) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            answered.push(a);
        }
        answered
    }
}

/// Ask whether a root is there, and act on the answer: let its files play,
/// keep the answer, and have the library drawn again when it is news. Whether
/// it is there. It may wait, as `here` may.
pub fn check(app: &AppHandle, path: &str, volume: Option<&str>) -> bool {
    let (there, news) = settle(
        &app.state::<Presence>(),
        path,
        || here(path, volume),
        || localimport::allow_root(app, Path::new(path)),
    );
    if news {
        let _ = app.emit("library-changed", ());
    }
    there
}

/// The order `check` works in. A root is let into the asset scope before
/// anybody is told that it is there, so a track the library offers is one
/// that will open (D218). One that is not there is not let in: the scope
/// resolves a path as it is granted, and holds up every file that is playing
/// while it does, and on Windows a path granted while it cannot be resolved
/// does not match the files that turn up under it later.
fn settle(
    memory: &Presence,
    path: &str,
    ask: impl FnOnce() -> bool,
    grant: impl FnOnce(),
) -> (bool, bool) {
    let there = ask();
    if there {
        grant();
    }
    (there, memory.note(path, there))
}

/// Ask all of these at once, waiting at most `ANSWER`: the ones that
/// answered, whether they are there, and what `also` made of each. `also`
/// runs on the root's own thread, for the rest of what its disk has to say.
pub fn check_all<T: Send + 'static>(
    app: &AppHandle,
    asking: &Asking,
    roots: Vec<Known>,
    also: impl Fn(&Known, bool) -> T + Send + Sync + 'static,
) -> Vec<(Known, bool, T)> {
    let asker = app.clone();
    asking
        .all(roots, ANSWER, move |k| {
            let there = check(&asker, &k.path, k.volume.as_deref());
            (there, also(k, there))
        })
        .into_iter()
        .map(|(k, (there, more))| (k, there, more))
        .collect()
}

/// Every folder the app plays from or writes to: the library roots, and the
/// folder downloads go to, which is no root until the first one lands in it
/// (D136) and has to be let in before that.
pub fn places(app: &AppHandle) -> Vec<Known> {
    let chosen = pipeline::chosen_root(app);
    let db = app.state::<Db>();
    let conn = db.0.lock().unwrap();
    let roots = known(&conn).unwrap_or_else(|e| {
        eprintln!("couldn't list the library roots: {e}");
        Vec::new()
    });
    with_downloads(roots, chosen.map(|d| d.to_string_lossy().to_string()))
}

fn with_downloads(mut roots: Vec<Known>, chosen: Option<String>) -> Vec<Known> {
    if let Some(dir) = chosen {
        if !roots.iter().any(|k| k.path == dir) {
            roots.push(Known::folder(&dir));
        }
    }
    roots
}

/// At launch, before a window is up: let every root that is there play. What
/// the asset scope allows is the run's own and does not survive a restart, as
/// the `library_roots` rows do.
///
/// A root counts as out until it has answered, so nothing is offered from it
/// before its files can be opened. One that is slow, a drive asleep or a
/// server that has gone, does not hold up the windows: it goes on being
/// asked, and the library is drawn again when it answers.
pub fn at_launch(app: &AppHandle) {
    let places = places(app);
    for k in &places {
        app.state::<Presence>().note(&k.path, false);
    }
    check_all(app, &Asking::default(), places, |_, _| ());
}

/// A root as this module needs it.
#[derive(Debug, Clone)]
pub struct Known {
    pub id: i64,
    pub label: String,
    pub path: String,
    pub volume: Option<String>,
    pub volume_rel: Option<String>,
}

impl Known {
    /// A folder that is no root of the library, by the id no row has.
    fn folder(path: &str) -> Known {
        Known {
            id: 0,
            label: String::new(),
            path: path.to_string(),
            volume: None,
            volume_rel: None,
        }
    }

    pub fn is_root(&self) -> bool {
        self.id != 0
    }
}

fn row(r: &Row) -> rusqlite::Result<Known> {
    Ok(Known {
        id: r.get(0)?,
        label: r.get(1)?,
        path: r.get(2)?,
        volume: r.get(3)?,
        volume_rel: r.get(4)?,
    })
}

/// Every root, and what it remembers of its drive. Whether it is there is
/// asked afterwards, with the database let go (`here`).
pub fn known(conn: &Connection) -> Result<Vec<Known>, DbError> {
    let mut st =
        conn.prepare("SELECT id, label, path, volume, volume_rel FROM library_roots ORDER BY id")?;
    let rows = st.query_map([], row)?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

/// Write down the drive a root that is there is on. Only a change is written,
/// so a root asked about every ten seconds costs a comparison.
///
/// A root whose path is not under the mount Windows gave is left unmarked
/// rather than marked wrongly: it cannot be found again, but it is no worse
/// off than before this existed.
pub fn mark(conn: &Connection, root: &Known, volume: &Volume) -> Result<bool, DbError> {
    let Ok(rel) = Path::new(&root.path).strip_prefix(&volume.mount) else {
        return Ok(false);
    };
    let rel = rel.to_string_lossy().to_string();
    if root.volume.as_deref() == Some(volume.id.as_str())
        && root.volume_rel.as_deref() == Some(rel.as_str())
    {
        return Ok(false);
    }
    conn.execute(
        "UPDATE library_roots SET volume = ?1, volume_rel = ?2 WHERE id = ?3",
        rusqlite::params![volume.id, rel, root.id],
    )?;
    Ok(true)
}

/// The folder at `path`, as the root it is when it is one.
pub fn at(conn: &Connection, path: &str) -> Result<Known, DbError> {
    let root = conn
        .query_row(
            "SELECT id, label, path, volume, volume_rel FROM library_roots WHERE path = ?1",
            [path],
            row,
        )
        .optional()?;
    Ok(root.unwrap_or_else(|| Known::folder(path)))
}

/// The root a track is under.
pub fn root_of(conn: &Connection, media_id: i64) -> Result<Option<Known>, DbError> {
    Ok(conn
        .query_row(
            "SELECT r.id, r.label, r.path, r.volume, r.volume_rel
             FROM media m JOIN library_roots r ON r.id = m.root_id WHERE m.id = ?1",
            [media_id],
            row,
        )
        .optional()?)
}

/// The name of the root a track is under, when that root was not there the
/// last time it was asked: a track that will not play because its drive is
/// out. `None` for a track whose root is there, or no such track.
pub fn out_for(
    conn: &Connection,
    presence: &Presence,
    media_id: i64,
) -> Result<Option<String>, DbError> {
    Ok(root_of(conn, media_id)?
        .filter(|r| !presence.there(&r.path))
        .map(|r| r.label))
}

/// A root that moved to where its drive is now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Moved {
    pub id: i64,
    pub label: String,
    pub from: String,
    pub to: String,
}

/// Where a root that is not there has gone, given the mounts its drive is at
/// now (`platform::mounts_of`). `None` when it is nowhere, when it is where
/// it always was, or when two drives carry its serial with the folder on
/// both, which is a cloned stick and not a guess worth making.
pub fn whereabouts(root: &Known, mounts: &[PathBuf]) -> Option<String> {
    let rel = root.volume_rel.as_deref()?;
    // A root at the top of its drive has an empty `rel`, and joining "" adds
    // a separator: `/mnt/stick/` on Linux, which is not the `/mnt/stick` a
    // scan of that folder stores, so the next scan made it a second root.
    let mut found = mounts
        .iter()
        .map(|m| {
            if rel.is_empty() {
                m.clone()
            } else {
                m.join(rel)
            }
        })
        .filter(|p| p.is_dir())
        .map(|p| db::plain_path(&p.to_string_lossy()));
    let first = found.next()?;
    (found.next().is_none() && first != root.path).then_some(first)
}

/// Move a root to `to`. A root already at `to` is the same folder, added again
/// by hand while this one was lost, so it is folded into this one: the older
/// root keeps its rows, which carry what downloads and checks wrote on them,
/// and gains whatever the newer one found that it did not have.
pub fn follow(conn: &mut Connection, root: &Known, to: &str) -> Result<Moved, DbError> {
    let tx = conn.transaction()?;
    let twin: Option<i64> = tx
        .query_row(
            "SELECT id FROM library_roots WHERE path = ?1 AND id != ?2",
            rusqlite::params![to, root.id],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(twin) = twin {
        db::fold_root(&tx, twin, root.id)?;
    }
    tx.execute(
        "UPDATE library_roots SET path = ?1, last_seen_at = ?2 WHERE id = ?3",
        rusqlite::params![to, db::now(), root.id],
    )?;
    tx.commit()?;
    eprintln!("library: {} moved from {} to {to}", root.label, root.path);
    Ok(Moved {
        id: root.id,
        label: root.label.clone(),
        from: root.path.clone(),
        to: to.to_string(),
    })
}

/// What every root in a test's library answers now, as a round of the
/// watcher's leaves it.
#[cfg(test)]
pub fn asked(conn: &Connection) -> Presence {
    let presence = Presence::default();
    for k in known(conn).unwrap() {
        presence.note(&k.path, here(&k.path, k.volume.as_deref()));
    }
    presence
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(db::schema_for_tests()).unwrap();
        conn
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hp-drives-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn root(conn: &Connection, id: i64, path: &str) {
        conn.execute(
            "INSERT INTO library_roots (id, label, path) VALUES (?1, 'hp', ?2)",
            rusqlite::params![id, path],
        )
        .unwrap();
    }

    fn track(conn: &Connection, root_id: i64, rel: &str) -> i64 {
        conn.execute(
            "INSERT INTO media (root_id, relpath, kind, title, added_at)
             VALUES (?1, ?2, 'audio', ?2, 0)",
            rusqlite::params![root_id, rel],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    fn one(conn: &Connection, id: i64) -> Known {
        known(conn)
            .unwrap()
            .into_iter()
            .find(|k| k.id == id)
            .unwrap()
    }

    /// The whole road: the stick is marked while it is `E:`, unplugged, and
    /// back as `F:`, and its rows and its playlist come with it.
    #[test]
    fn a_drive_back_under_another_letter_takes_its_root_with_it() {
        let base = scratch("letters");
        let (e, f) = (base.join("E"), base.join("F"));
        std::fs::create_dir_all(e.join("hp")).unwrap();
        let mut conn = library();
        let was = e.join("hp").to_string_lossy().to_string();
        root(&conn, 1, &was);
        let song = track(&conn, 1, "At Port.mp3");
        let pid = crate::playlist::create(&conn, "Road Tripping").unwrap();
        crate::playlist::add(&conn, pid, song).unwrap();

        let stick = Volume {
            id: "1A2B3C4D".into(),
            mount: e.clone(),
        };
        assert!(mark(&conn, &one(&conn, 1), &stick).unwrap());
        // Asked again with nothing changed, nothing is written.
        assert!(!mark(&conn, &one(&conn, 1), &stick).unwrap());
        assert_eq!(one(&conn, 1).volume_rel.as_deref(), Some("hp"));

        // Unplugged: E is gone, and the stick is nowhere.
        std::fs::remove_dir_all(&e).unwrap();
        let lost = one(&conn, 1);
        assert!(!here(&lost.path, None));
        assert_eq!(whereabouts(&lost, &[]), None);

        // Back as F.
        std::fs::create_dir_all(f.join("hp")).unwrap();
        let to = whereabouts(&lost, std::slice::from_ref(&f)).unwrap();
        let moved = follow(&mut conn, &lost, &to).unwrap();
        assert_eq!(moved.from, was);
        assert!(moved.to.ends_with("hp"), "{}", moved.to);

        let now = one(&conn, 1);
        assert!(here(&now.path, None));
        let rows = crate::playlist::items(&conn, pid).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            PathBuf::from(&rows[0].path),
            f.join("hp").join("At Port.mp3")
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_root_that_is_there_is_not_moved_and_a_drive_without_the_folder_is_not_it() {
        let base = scratch("stays");
        std::fs::create_dir_all(base.join("E").join("hp")).unwrap();
        std::fs::create_dir_all(base.join("F")).unwrap();
        let conn = library();
        root(&conn, 1, &base.join("E").join("hp").to_string_lossy());
        conn.execute(
            "UPDATE library_roots SET volume = 'X', volume_rel = 'hp'",
            [],
        )
        .unwrap();
        assert_eq!(whereabouts(&one(&conn, 1), &[base.join("E")]), None);

        // Lost, and the drive with its serial has no `hp` on it.
        conn.execute(
            "UPDATE library_roots SET path = ?1",
            [base.join("G").join("hp").to_string_lossy()],
        )
        .unwrap();
        assert_eq!(whereabouts(&one(&conn, 1), &[base.join("F")]), None);
        // A root never marked is never looked for.
        conn.execute("UPDATE library_roots SET volume_rel = NULL", [])
            .unwrap();
        assert_eq!(whereabouts(&one(&conn, 1), &[base.join("E")]), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Two drives with one serial are a cloned stick. Picking one would be a
    /// coin toss about which copy the library plays from.
    #[test]
    fn two_drives_that_could_be_it_are_neither() {
        let base = scratch("clones");
        std::fs::create_dir_all(base.join("F").join("hp")).unwrap();
        std::fs::create_dir_all(base.join("G").join("hp")).unwrap();
        let conn = library();
        root(&conn, 1, &base.join("E").join("hp").to_string_lossy());
        conn.execute(
            "UPDATE library_roots SET volume = 'X', volume_rel = 'hp'",
            [],
        )
        .unwrap();
        assert_eq!(
            whereabouts(&one(&conn, 1), &[base.join("F"), base.join("G")]),
            None
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The person plugged the stick in as F and added `F:\hp` by hand before
    /// the watcher looked. The first root keeps its rows and its playlists,
    /// and takes the one track only the second scan found.
    #[test]
    fn a_folder_added_again_by_hand_folds_into_the_root_that_was_lost() {
        let base = scratch("again");
        std::fs::create_dir_all(base.join("F").join("hp")).unwrap();
        let mut conn = library();
        root(&conn, 1, &base.join("E").join("hp").to_string_lossy());
        conn.execute(
            "UPDATE library_roots SET volume = 'X', volume_rel = 'hp'",
            [],
        )
        .unwrap();
        let first = track(&conn, 1, "Beach.mp3");
        let pid = crate::playlist::create(&conn, "p").unwrap();
        crate::playlist::add(&conn, pid, first).unwrap();

        let again = base.join("F").join("hp").to_string_lossy().to_string();
        root(&conn, 2, &again);
        let dup = track(&conn, 2, "Beach.mp3");
        let only_new = track(&conn, 2, "Swamp.mp3");
        crate::playlist::add(&conn, pid, dup).unwrap();

        let lost = one(&conn, 1);
        let to = whereabouts(&lost, &[base.join("F")]).unwrap();
        follow(&mut conn, &lost, &to).unwrap();

        let roots = known(&conn).unwrap();
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0].id, 1);
        assert_eq!(roots[0].path, again);
        let ids: Vec<i64> = crate::playlist::list_media(&conn)
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&first) && ids.contains(&only_new));
        // The list's second entry named the duplicate; it names the survivor.
        let members: Vec<i64> = crate::playlist::items(&conn, pid)
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(members, [first, first]);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A root that is the whole stick (`/run/media/me/STICK`, or `E:\`) is
    /// followed to the new mount as a scan of it would store it, so a rescan
    /// finds the same root rather than making a second one beside it.
    #[test]
    fn a_root_at_the_top_of_its_drive_follows_as_a_scan_would_store_it() {
        let base = scratch("top");
        std::fs::create_dir_all(base.join("F")).unwrap();
        let conn = library();
        root(&conn, 1, &base.join("E").to_string_lossy());
        conn.execute("UPDATE library_roots SET volume = 'X', volume_rel = ''", [])
            .unwrap();
        let to = whereabouts(&one(&conn, 1), &[base.join("F")]).unwrap();
        assert_eq!(to, db::plain_path(&base.join("F").to_string_lossy()));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// D218: a server that has gone takes half a minute to say so. The roots
    /// that are there are heard from meanwhile, the round goes on without the
    /// one that is not, it is not asked a second time while the first is
    /// still waiting, and its answer counts whenever it comes. The slow root
    /// here is held until the test lets it go.
    #[test]
    fn a_root_that_does_not_answer_holds_up_no_other() {
        let presence = Arc::new(Presence::default());
        let asking = Asking::default();
        let (release, held) = channel::<()>();
        let held = Mutex::new(held);
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let ask = {
            let (presence, asked) = (presence.clone(), asked.clone());
            Arc::new(move |k: &Known| {
                asked.lock().unwrap().push(k.path.clone());
                if k.path == "server" {
                    let _ = held.lock().unwrap().recv();
                }
                presence.note(&k.path, true)
            })
        };
        let round = |who: &[&str], wait: Duration| -> Vec<String> {
            let ask = ask.clone();
            let roots = who.iter().map(|p| Known::folder(p)).collect();
            let answered = asking.all(roots, wait, move |k| ask(k));
            answered.into_iter().map(|(k, _)| k.path).collect()
        };
        let times = |p: &str| asked.lock().unwrap().iter().filter(|a| *a == p).count();
        for p in ["server", "disk"] {
            presence.note(p, false);
        }

        // Long enough that a busy machine still hears the one that answers.
        let answered = round(&["server", "disk"], Duration::from_secs(2));
        assert_eq!(answered, ["disk"]);
        assert!(presence.there("disk") && !presence.there("server"));

        // The next round, with the first question still out: it is waited on
        // by the thread it was, and by no other.
        let waits = || asking.0.lock().unwrap()["server"].thread().id();
        let first = waits();
        assert!(round(&["server"], Duration::ZERO).is_empty());
        assert_eq!(waits(), first);
        assert_eq!(times("server"), 1);

        // It answers after all, with nobody waiting.
        release.send(()).unwrap();
        let waiting = asking.0.lock().unwrap().remove("server").unwrap();
        waiting.join().unwrap();
        assert!(presence.there("server"));

        // And is asked again from then on.
        drop(release);
        assert_eq!(round(&["server"], Duration::from_secs(5)), ["server"]);
        assert_eq!(times("server"), 2);
    }

    /// D218: a track is offered only once it will open, so a root is let in
    /// before it is written down as there, a root that is not there is not
    /// let in at all, and one that comes back is let in then. That last is
    /// the drive that was out at launch: it was granted once, unresolved, and
    /// its tracks did not play until the app was started again.
    #[test]
    fn a_root_is_let_in_before_it_counts_as_there_and_when_it_comes_back() {
        let presence = Presence::default();
        presence.note("E:/hp", false);

        let grants = std::cell::Cell::new(0);
        let grant = || {
            assert!(!presence.there("E:/hp"), "told before it could play");
            grants.set(grants.get() + 1);
        };
        assert_eq!(settle(&presence, "E:/hp", || false, grant), (false, false));
        assert_eq!(grants.get(), 0);
        assert!(!presence.there("E:/hp"));

        // The drive is back: let in, and the library has something to draw.
        assert_eq!(settle(&presence, "E:/hp", || true, grant), (true, true));
        assert_eq!(grants.get(), 1);
        assert!(presence.there("E:/hp"));
        // Asked again with nothing changed, nobody is told.
        let (there, news) = settle(&presence, "E:/hp", || true, || {});
        assert!(there && !news);
        assert_eq!(settle(&presence, "E:/hp", || false, || {}), (false, true));
    }

    /// A folder just made a root has not been asked yet, and it is not out.
    #[test]
    fn a_track_is_out_only_on_what_its_root_last_said() {
        let conn = library();
        root(&conn, 1, "E:/hp");
        let song = track(&conn, 1, "At Port.mp3");
        let presence = Presence::default();
        assert_eq!(out_for(&conn, &presence, song).unwrap(), None);
        presence.note("E:/hp", false);
        assert_eq!(
            out_for(&conn, &presence, song).unwrap().as_deref(),
            Some("hp")
        );
        assert_eq!(out_for(&conn, &presence, 99).unwrap(), None);
    }

    /// D218, D136: the folder downloads go to is let in with the roots, before
    /// a download has made it one. It was let in when it was picked and not
    /// again, so after a restart what landed in it did not play until the
    /// next. One that is a root already is asked once, as the root it is.
    #[test]
    fn the_folder_downloads_go_to_is_asked_with_the_roots() {
        let conn = library();
        root(&conn, 1, "E:/hp");
        let asked = |chosen: Option<&str>| -> Vec<(String, bool)> {
            with_downloads(known(&conn).unwrap(), chosen.map(str::to_string))
                .into_iter()
                .map(|k| (k.path.clone(), k.is_root()))
                .collect()
        };
        let hp = || ("E:/hp".to_string(), true);
        assert_eq!(asked(None), [hp()]);
        assert_eq!(asked(Some("E:/hp")), [hp()]);
        let new = ("F:/new".to_string(), false);
        assert_eq!(asked(Some("F:/new")), [hp(), new]);
    }
}
