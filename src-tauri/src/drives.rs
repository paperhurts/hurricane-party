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
//! serial number, or its UUID on Linux and a Mac, and where on the drive it
//! is. A root that is not there is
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
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

/// How long a round of asking waits for the roots to answer before it goes
/// on without the ones that have not: the launch before it shows a window,
/// and the watcher before it gets on with the roots that did. A drive that
/// is awake answers in well under a millisecond.
pub const ANSWER: Duration = Duration::from_secs(1);

/// How long an answer that came after its round had gone on is good for. The
/// watcher and the queue come round every ten seconds, so the next round
/// finds it; one that has lain longer, with nothing asked meanwhile, says
/// nothing about now.
const LATE: Duration = Duration::from_secs(30);

/// Whether a root is there now, asked of the disk. **It may wait**, for
/// longer than a person would: never with the database held, and never on the
/// thread that serves the windows (D218).
///
/// The one place that asks, so what counts as there is decided once: its
/// folder, on the drive it was marked with (`platform::root_here`). Where a
/// drive letter goes with its drive (Windows) the folder is enough. On Linux
/// a mount point is a folder that can outlive its drive, empty or as a dead
/// mount, and #275 found a root held "there" by one: its tracks all missing,
/// and its drive, mounted again somewhere else, never followed.
pub fn here(path: &str, volume: Option<&str>) -> bool {
    #[cfg(test)]
    if let Some(there) = during::asked(path, volume) {
        return there;
    }
    crate::platform::platform().root_here(Path::new(path), volume)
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

    type Judge = Box<dyn Fn(&str, Option<&str>) -> bool>;
    thread_local!(static JUDGE: RefCell<Option<Judge>> = const { RefCell::new(None) });

    /// Run `work` with every root on the drive `id`, wherever its folder is:
    /// what a system that can tell the two apart says of a mount point (#275).
    pub fn on_drive<T>(id: &'static str, work: impl FnOnce() -> T) -> T {
        let judge = move |_: &str, volume: Option<&str>| volume.is_none_or(|v| v == id);
        JUDGE.with(|j| *j.borrow_mut() = Some(Box::new(judge)));
        let out = work();
        JUDGE.with(|j| j.borrow_mut().take());
        out
    }

    pub(super) fn asked(path: &str, volume: Option<&str>) -> Option<bool> {
        DOING.with(|d| {
            if let Some((n, doing)) = d.borrow_mut().as_mut() {
                *n += 1;
                doing(*n);
            }
        });
        JUDGE.with(|j| j.borrow().as_ref().map(|judge| judge(path, volume)))
    }
}

/// What each root last answered, by its path. The watcher asks every ten
/// seconds, so an answer is about that old at most, and older only while a
/// root takes long to answer or a look keeps the watcher (`watch::run`).
#[derive(Default)]
pub struct Presence {
    last: Mutex<HashMap<String, Answer>>,
    /// How many questions have been put, whoever put them.
    questions: AtomicU64,
}

struct Answer {
    /// `None` for a root that is still to answer for the first time.
    there: Option<bool>,
    /// The number of the question, in the order they were put.
    question: u64,
}

impl Presence {
    /// Whether what is on the root at `path` can be offered: it was there
    /// when it was last asked. One that has never been asked counts as there,
    /// as it does in the library window (`src/lib/drives.ts`): it was only
    /// just made, or its folder just picked.
    pub fn there(&self, path: &str) -> bool {
        let last = self.last.lock().unwrap();
        last.get(path).is_none_or(|a| a.there == Some(true))
    }

    /// Whether the root at `path` has said that it is not there, for whoever
    /// is about to tell a person so. A drive still waking after the launch is
    /// not offered from, and it is not missing either.
    pub fn out(&self, path: &str) -> bool {
        let last = self.last.lock().unwrap();
        last.get(path).is_some_and(|a| a.there == Some(false))
    }

    /// The root at `path` is about to be asked for the first time, and
    /// nothing on it is offered before it has answered.
    pub fn expect(&self, path: &str) {
        let (there, question) = (None, self.question());
        let mut last = self.last.lock().unwrap();
        last.insert(path.to_string(), Answer { there, question });
    }

    /// The number of a question that is being put now.
    fn question(&self) -> u64 {
        self.questions.fetch_add(1, Ordering::Relaxed)
    }

    /// Keep the answer to a question. What the root says now, and whether
    /// that is news.
    ///
    /// Several ask, each for itself, and the answers do not come in the order
    /// of the questions: one put while a server was gone is answered half a
    /// minute later, after one put since the server came back. The answer to
    /// the later question stands.
    fn answer(&self, path: &str, question: u64, there: bool) -> (bool, bool) {
        let mut last = self.last.lock().unwrap();
        // One never asked counted as there.
        let mut said = Some(true);
        if let Some(a) = last.get(path) {
            said = a.there;
            if let (Some(now), true) = (said, a.question > question) {
                return (now, false);
            }
        }
        let answer = Answer {
            there: Some(there),
            question,
        };
        last.insert(path.to_string(), answer);
        (there, said != Some(there))
    }

    /// An answer to a question put just now, for a test to have one.
    #[cfg(test)]
    pub fn note(&self, path: &str, there: bool) -> bool {
        self.answer(path, self.question(), there).1
    }
}

/// The questions whoever holds this has put, and what has been answered. A
/// root that has not answered is still being asked, so a server that has gone
/// is asked by one thread, and not by one more every time round.
pub struct Asking<T>(Mutex<Questions<T>>);

struct Questions<T> {
    /// Who is waiting to hear from which root, by its path.
    waiting: HashMap<String, JoinHandle<()>>,
    said: Sender<Said<T>>,
    heard: Receiver<Said<T>>,
}

/// What asking the root at `path` gave, and when.
struct Said<T> {
    path: String,
    answer: T,
    at: Instant,
}

impl<T> Default for Asking<T> {
    fn default() -> Self {
        let (said, heard) = channel();
        Asking(Mutex::new(Questions {
            waiting: HashMap::new(),
            said,
            heard,
        }))
    }
}

impl<T: Send + 'static> Asking<T> {
    /// Ask every root at once, each on a thread of its own, and return what
    /// was answered within `wait`. One root that does not answer costs the
    /// others nothing, and its own thread goes on waiting: whatever `ask`
    /// does with the answer is done when it comes. A root still being asked
    /// from an earlier round is not asked again.
    ///
    /// An answer that comes after its round has gone on is the next round's,
    /// unless the root has a newer one by then. Without that, a folder that
    /// always takes longer than `wait` has always been asked and never heard.
    fn all(
        &self,
        roots: Vec<Known>,
        wait: Duration,
        ask: impl Fn(&Known) -> T + Send + Sync + 'static,
    ) -> Vec<(Known, T)> {
        let ask = Arc::new(ask);
        let mut asking = self.0.lock().unwrap();
        let Questions {
            waiting,
            said,
            heard,
        } = &mut *asking;

        let mut answers = HashMap::new();
        for late in heard.try_iter() {
            waiting.remove(&late.path);
            if late.at.elapsed() < LATE {
                answers.insert(late.path, late.answer);
            }
        }
        // One that ended without an answer is no longer asking.
        waiting.retain(|_, thread| !thread.is_finished());

        let mut put = HashSet::new();
        for k in &roots {
            if waiting.contains_key(&k.path) {
                continue;
            }
            let (k, ask, said) = (k.clone(), ask.clone(), said.clone());
            let path = k.path.clone();
            let spawned = std::thread::Builder::new()
                .name("hp-ask-root".into())
                .spawn(move || {
                    let answer = ask(&k);
                    // Whoever asked may have gone, and that is fine.
                    let _ = said.send(Said {
                        path: k.path,
                        answer,
                        at: Instant::now(),
                    });
                });
            match spawned {
                Ok(thread) => {
                    put.insert(path.clone());
                    waiting.insert(path, thread);
                }
                Err(e) => eprintln!("couldn't ask whether {path} is there: {e}"),
            }
        }

        let until = Instant::now() + wait;
        while !put.is_empty() {
            let left = until.saturating_duration_since(Instant::now());
            let Ok(a) = heard.recv_timeout(left) else {
                break;
            };
            put.remove(&a.path);
            waiting.remove(&a.path);
            answers.insert(a.path, a.answer);
        }
        roots
            .into_iter()
            .filter_map(|k| answers.remove(&k.path).map(|a| (k, a)))
            .collect()
    }
}

/// Ask whether a root is there, and act on the answer: let its files play,
/// keep the answer, and have the library drawn again when it is news. Whether
/// it is there, by the latest anybody has heard. It may wait, as `here` may.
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
    let question = memory.question();
    let there = ask();
    if there {
        grant();
    }
    memory.answer(path, question, there)
}

/// Ask all of these at once, waiting at most `ANSWER`: the ones that
/// answered, whether they are there, and what `also` made of each. `also`
/// runs on the root's own thread, for the rest of what its disk has to say.
pub fn check_all<T: Send + 'static>(
    app: &AppHandle,
    asking: &Asking<T>,
    roots: Vec<Known>,
    also: impl Fn(&Known, bool) -> T + Send + Sync + 'static,
) -> Vec<(Known, bool, T)> {
    let asker = app.clone();
    let answered = asking.all(roots, ANSWER, move |k| {
        let there = check(&asker, &k.path, k.volume.as_deref());
        also(k, there)
    });
    // What each says now, not what it said then: an answer can be the last
    // round's, and somebody else may have heard from the root since.
    let presence = app.state::<Presence>();
    answered
        .into_iter()
        .map(|(k, more)| {
            let there = presence.there(&k.path);
            (k, there, more)
        })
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
/// Nothing is offered from a root until it has answered, which is when its
/// files can be opened. One that is slow, a drive asleep or a server that has
/// gone, holds up the windows for `ANSWER` and no longer: it goes on being
/// asked, and the library is drawn again when it answers.
pub fn at_launch(app: &AppHandle) {
    let places = places(app);
    for k in &places {
        app.state::<Presence>().expect(&k.path);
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
/// A root whose path is not under the mount the system gave is left unmarked
/// rather than marked wrongly: it cannot be found again, but it is no worse
/// off than before this existed.
///
/// A root that is marked keeps its mark where the drive at its place is
/// another root's, by the same folder on it (`to_move`). Windows says of any
/// folder at the path that the root is there (D203), so this is asked of a
/// root whose drive is out and whose letter another drive has. Marked with
/// that one, the two would be one root to `follow` a moment later (D272).
pub fn mark(conn: &Connection, root: &Known, volume: &Volume) -> Result<bool, DbError> {
    let Some(rel) = place_on(volume, &root.path) else {
        return Ok(false);
    };
    if root.volume.as_deref() == Some(volume.id.as_str())
        && root.volume_rel.as_deref() == Some(rel.as_str())
    {
        return Ok(false);
    }
    let marked = conn.execute(
        "UPDATE library_roots SET volume = ?1, volume_rel = ?2
         WHERE id = ?3 AND (coalesce(volume, '') = '' OR NOT EXISTS (
             SELECT 1 FROM library_roots o
             WHERE o.id != ?3 AND o.volume = ?1 AND o.volume_rel = ?2))",
        rusqlite::params![volume.id, rel, root.id],
    )?;
    Ok(marked > 0)
}

/// Where a folder is on its drive.
fn place_on(volume: &Volume, path: &str) -> Option<String> {
    let rel = Path::new(path).strip_prefix(&volume.mount).ok()?;
    Some(rel.to_string_lossy().to_string())
}

/// What a round of the watcher heard: each root, whether it is there, and the
/// drive it is on.
pub type Heard = (Known, bool, Option<Volume>);

/// The roots to move and where to, of those a round has heard from: each that
/// is not there, and each that has another root's drive at its place, by the
/// same folder on it. The second is for Windows, where a root is there when
/// its folder is (D203): of two sticks that traded letters, both roots are,
/// each on the other's stick.
///
/// Only to a folder that is `here` on the root's own drive. On Linux another
/// drive can be mounted over it, and a root moved under that one would be out
/// again at the next round and moved back, for as long as it stays.
pub fn to_move(
    answers: &[Heard],
    mounts_of: impl Fn(&str) -> Vec<PathBuf>,
    here: impl Fn(&str, &str) -> bool,
) -> Vec<(&Known, String)> {
    let anothers = |k: &Known, drive: &Volume| {
        let place = place_on(drive, &k.path);
        k.volume.as_ref() != Some(&drive.id)
            && place.is_some()
            && answers.iter().any(|(o, _, _)| {
                o.id != k.id && o.volume.as_ref() == Some(&drive.id) && o.volume_rel == place
            })
    };
    answers
        .iter()
        .filter(|(k, there, drive)| !there || drive.as_ref().is_some_and(|d| anothers(k, d)))
        .filter_map(|(k, _, _)| {
            let id = k.volume.as_deref()?;
            let to = whereabouts(k, &mounts_of(id))?;
            here(&to, id).then_some((k, to))
        })
        .collect()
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
///
/// Invariant (D272): **a root that follows its drive is never folded into
/// another drive's.** One at `to` that is marked with another drive is that
/// drive's, which was at `to` before this one was: two sticks of one name
/// trade places by the order they are plugged in, as two drives trade
/// letters. It keeps its rows and its mark, and takes the place this one
/// leaves, since no two roots may have one path. It is found by its mark when
/// its drive is next in, wherever that is.
pub fn follow(conn: &mut Connection, root: &Known, to: &str) -> Result<Moved, DbError> {
    let tx = conn.transaction()?;
    // Its place now, which is another's by the time several have moved.
    let left: String = tx.query_row(
        "SELECT path FROM library_roots WHERE id = ?1",
        [root.id],
        |r| r.get(0),
    )?;
    let twin: Option<(i64, Option<String>)> = tx
        .query_row(
            "SELECT id, volume FROM library_roots WHERE path = ?1 AND id != ?2",
            rusqlite::params![to, root.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let mut set_aside = None;
    if let Some((twin, drive)) = twin {
        let drive = drive.filter(|d| !d.is_empty());
        if drive.is_some() && drive != root.volume {
            // A path no folder has, for as long as both are on their way.
            tx.execute(
                "UPDATE library_roots SET path = 'moving:' || id WHERE id = ?1",
                [twin],
            )?;
            set_aside = Some(twin);
        } else {
            db::fold_root(&tx, twin, root.id)?;
        }
    }
    tx.execute(
        "UPDATE library_roots SET path = ?1, last_seen_at = ?2 WHERE id = ?3",
        rusqlite::params![to, db::now(), root.id],
    )?;
    if let Some(twin) = set_aside {
        tx.execute(
            "UPDATE library_roots SET path = ?1 WHERE id = ?2",
            rusqlite::params![left, twin],
        )?;
    }
    tx.commit()?;
    eprintln!("library: {} moved from {} to {to}", root.label, root.path);
    Ok(Moved {
        id: root.id,
        label: root.label.clone(),
        from: root.path.clone(),
        to: to.to_string(),
    })
}

/// A root met again is a folder being scanned or downloaded into, so it is
/// there. If the drive it was marked with says it is not, the mark is wrong:
/// it is forgotten, and the watcher marks the drive it is on now (#275).
/// Otherwise a stick formatted afresh, a new id at the old mount point, would
/// be judged not there for good. A mark that still fits is kept: a stick
/// pulled out before the watcher came round again would have none to be found
/// by at its next letter (D143).
///
/// The disk is asked with the database let go (D218), and only the mark it
/// was asked about is forgotten, not one the watcher wrote meanwhile.
pub fn drop_wrong_mark(db: &Db, path: &str) -> Result<(), DbError> {
    let mark: Option<String> = {
        let conn = db.0.lock().unwrap();
        conn.query_row(
            "SELECT volume FROM library_roots WHERE path = ?1",
            [path],
            |r| r.get(0),
        )
        .optional()?
        .flatten()
    };
    let Some(mark) = mark.filter(|m| !here(path, Some(m))) else {
        return Ok(());
    };
    db.0.lock().unwrap().execute(
        "UPDATE library_roots SET volume = NULL, volume_rel = NULL
         WHERE path = ?1 AND volume = ?2",
        [path, &mark],
    )?;
    Ok(())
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

    /// #275: a folder its drive has left is there and the drive is not, so
    /// the track is away and not gone (D143), as the library's own list of
    /// roots has it.
    #[test]
    fn a_track_whose_drive_left_its_folder_behind_is_away() {
        let dir = scratch("left-behind");
        let conn = library();
        root(&conn, 1, &dir.to_string_lossy());
        conn.execute("UPDATE library_roots SET volume = 'USB-1'", [])
            .unwrap();
        let id = track(&conn, 1, "a.mp3");
        let away = |drive| {
            let presence = during::on_drive(drive, || asked(&conn));
            out_for(&conn, &presence, id).unwrap()
        };
        assert_eq!(away("USB-2").as_deref(), Some("hp"));
        assert_eq!(away("USB-1"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #275, D143: a root scanned or downloaded into while it is on the drive
    /// it was marked with keeps the mark, so a stick pulled out in the middle
    /// of a rescan is still found at its next letter. On another drive the
    /// mark goes, and it is asked with the database free (D218), so a mark
    /// the watcher writes meanwhile stays.
    #[test]
    fn a_root_met_again_keeps_only_a_mark_that_fits() {
        let conn = library();
        root(&conn, 1, "/mnt/stick");
        let db = Arc::new(Db(Mutex::new(conn)));
        let mark = |to: &str| {
            let set = "UPDATE library_roots SET volume = ?1, volume_rel = 'hp'";
            db.0.lock().unwrap().execute(set, [to]).unwrap();
        };
        let marks = || -> (Option<String>, Option<String>) {
            let get = "SELECT volume, volume_rel FROM library_roots";
            let conn = db.0.lock().unwrap();
            conn.query_row(get, [], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
        };
        let met = || during::on_drive("USB-1", || drop_wrong_mark(&db, "/mnt/stick").unwrap());

        mark("USB-1");
        met();
        assert_eq!(marks(), (Some("USB-1".into()), Some("hp".into())));
        mark("OLD-0001");
        met();
        assert_eq!(marks(), (None, None));

        mark("OLD-0001");
        let watcher = db.clone();
        let meanwhile = move |_| {
            let conn = watcher.0.try_lock().expect("asked with the database held");
            conn.execute("UPDATE library_roots SET volume = 'USB-1'", [])
                .unwrap();
        };
        during::asks(meanwhile, met);
        assert_eq!(marks(), (Some("USB-1".into()), Some("hp".into())));
    }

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

    /// Sticks of one name take each other's place by the order they are
    /// plugged in (D272). Each root goes with its own stick, and none is
    /// folded into another: the same file name on two is two tracks.
    #[test]
    fn drives_that_trade_places_keep_their_own_tracks() {
        let base = scratch("trade");
        let at = |place: &str| base.join(place).join("hp").to_string_lossy().to_string();
        for place in ["HP", "HP 1", "HP 2"] {
            std::fs::create_dir_all(at(place)).unwrap();
        }
        let library = || {
            let conn = library();
            for (id, place) in [(1, "HP"), (2, "HP 1"), (3, "HP 2")] {
                root(&conn, id, &at(place));
                conn.execute(
                    "UPDATE library_roots SET volume = 'stick ' || id, volume_rel = 'hp'
                     WHERE id = ?1",
                    [id],
                )
                .unwrap();
                track(&conn, id, "Beach.mp3");
            }
            conn
        };
        for (what, moves, want) in [
            (
                "two trade",
                vec![(1, "HP 1"), (2, "HP")],
                ["HP 1", "HP", "HP 2"],
            ),
            (
                "three go round",
                vec![(1, "HP 1"), (2, "HP 2"), (3, "HP")],
                ["HP 1", "HP 2", "HP"],
            ),
            (
                "the second is in alone, where the first was",
                vec![(2, "HP")],
                ["HP 1", "HP", "HP 2"],
            ),
        ] {
            let mut conn = library();
            // As a round has them: asked once, then moved one by one.
            let roots = known(&conn).unwrap();
            for (id, to) in moves {
                let k = roots.iter().find(|k| k.id == id).unwrap();
                let to_path = whereabouts(k, &[base.join(to)]).unwrap();
                follow(&mut conn, k, &to_path).unwrap();
            }
            let now = known(&conn).unwrap();
            let paths: Vec<_> = now.iter().map(|k| k.path.clone()).collect();
            assert_eq!(paths, want.map(at), "{what}");
            for k in &now {
                assert_eq!(k.volume, Some(format!("stick {}", k.id)), "{what}");
                let tracks: i64 = conn
                    .query_row(
                        "SELECT count(*) FROM media WHERE root_id = ?1",
                        [k.id],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(tracks, 1, "{what}, root {}", k.id);
            }
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The same as a whole round of the watcher's does it, on a system that
    /// takes any folder at the path for the root, which is Windows (D203). By
    /// its rule a root is there on another's stick, and is asked for its mark
    /// just before the other is moved to its place.
    #[test]
    fn drives_that_trade_letters_keep_their_own_tracks() {
        let base = scratch("trade-letters");
        for (what, plugged) in [
            ("both in, traded", vec![(1, "F"), (2, "E")]),
            ("the first in alone, by the second's letter", vec![(1, "F")]),
            ("the second in alone, by the first's letter", vec![(2, "E")]),
        ] {
            let _ = std::fs::remove_dir_all(&base);
            let mut conn = library();
            for (id, letter) in [(1, "E"), (2, "F")] {
                let path = base.join(letter).join("hp");
                root(&conn, id, &path.to_string_lossy());
                let stick = Volume {
                    id: format!("stick {id}"),
                    mount: base.join(letter),
                };
                assert!(mark(&conn, &one(&conn, id), &stick).unwrap());
                track(&conn, id, "Beach.mp3");
            }
            for (_, letter) in &plugged {
                std::fs::create_dir_all(base.join(letter).join("hp")).unwrap();
            }
            // Twice, since what one round does is what the next one meets.
            for _ in 0..2 {
                let on = |path: &str| {
                    let at = |(_, l): &&(i64, &str)| Path::new(path).starts_with(base.join(l));
                    plugged.iter().find(at).map(|(id, letter)| Volume {
                        id: format!("stick {id}"),
                        mount: base.join(letter),
                    })
                };
                let answers: Vec<Heard> = known(&conn)
                    .unwrap()
                    .into_iter()
                    .map(|k| {
                        let (there, drive) = (Path::new(&k.path).is_dir(), on(&k.path));
                        (k, there, drive)
                    })
                    .collect();
                let mounts = |id: &str| {
                    let is = |(s, _): &&(i64, &str)| format!("stick {s}") == id;
                    let at = plugged.iter().filter(is);
                    at.map(|(_, letter)| base.join(letter)).collect()
                };
                let moves = to_move(&answers, mounts, |to, _| Path::new(to).is_dir());
                for (k, _, drive) in &answers {
                    if let Some(drive) = drive {
                        mark(&conn, k, drive).unwrap();
                    }
                }
                for (k, to) in moves {
                    follow(&mut conn, k, &to).unwrap();
                }
                for (id, at) in [(1, "F"), (2, "E")] {
                    let k = one(&conn, id);
                    let at = base.join(at).join("hp");
                    assert_eq!(k.path, at.to_string_lossy(), "{what}, root {id}");
                    assert_eq!(k.volume, Some(format!("stick {id}")), "{what}");
                }
            }
            let tracks: Vec<i64> = conn
                .prepare("SELECT root_id FROM media ORDER BY root_id")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            assert_eq!(tracks, [1, 2], "{what}");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A stick mounted over a folder that is itself a root, on the system's
    /// own disk, which on Linux is a drive like any other (D194). The stick's
    /// root goes there, and the folder's is out until the stick is. Neither
    /// is moved again while nothing changes: each took the other's place at
    /// every round.
    #[test]
    fn a_stick_over_a_folder_that_is_a_root_comes_to_rest() {
        let disk = scratch("mounted-over");
        let usb = disk.join("home/usb");
        std::fs::create_dir_all(&usb).unwrap();
        let mut conn = library();
        for (id, at, drive, rel) in [
            (1, disk.join("media/HP"), "stick", ""),
            (2, usb.clone(), "disk", "home/usb"),
        ] {
            root(&conn, id, &at.to_string_lossy());
            conn.execute(
                "UPDATE library_roots SET volume = ?1, volume_rel = ?2 WHERE id = ?3",
                rusqlite::params![drive, rel, id],
            )
            .unwrap();
        }
        let mut round = |stick_in: bool| {
            // Whose folder it is that one sees at a path.
            let drive = |path: &str| match stick_in && Path::new(path) == usb {
                true => "stick",
                false => "disk",
            };
            let here = |path: &str, id: &str| Path::new(path).is_dir() && drive(path) == id;
            let mounts = |id: &str| match id {
                "stick" if stick_in => vec![usb.clone()],
                "stick" => Vec::new(),
                _ => vec![disk.clone()],
            };
            let answers: Vec<Heard> = known(&conn)
                .unwrap()
                .into_iter()
                .map(|k| {
                    let there = here(&k.path, k.volume.as_deref().unwrap());
                    (k, there, None)
                })
                .collect();
            let moves = to_move(&answers, mounts, here);
            for (k, to) in &moves {
                follow(&mut conn, k, to).unwrap();
            }
            moves.iter().map(|(k, _)| k.id).collect::<Vec<_>>()
        };
        assert_eq!(
            [(); 4].map(|_| round(true)),
            [vec![1], vec![], vec![], vec![]]
        );
        assert_eq!([(); 3].map(|_| round(false)), [vec![2], vec![], vec![]]);
        assert_eq!(one(&conn, 2).path, usb.to_string_lossy());
        let _ = std::fs::remove_dir_all(&disk);
    }

    /// A stick formatted afresh, or a disk replaced under the same letter, is
    /// nobody else's: the root there is marked with it, as it always was.
    #[test]
    fn a_new_drive_at_the_same_letter_is_marked() {
        let conn = library();
        root(&conn, 1, "/D/hp");
        root(&conn, 2, "/E/hp");
        let drive = |id: &str, mount: &str| Volume {
            id: id.into(),
            mount: PathBuf::from(mount),
        };
        assert!(mark(&conn, &one(&conn, 1), &drive("old", "/D")).unwrap());
        assert!(mark(&conn, &one(&conn, 2), &drive("other", "/E")).unwrap());
        assert!(mark(&conn, &one(&conn, 1), &drive("new", "/D")).unwrap());
        assert_eq!(one(&conn, 1).volume.as_deref(), Some("new"));
        // The other root's, by the same folder on it.
        assert!(!mark(&conn, &one(&conn, 1), &drive("other", "/D")).unwrap());
        assert_eq!(one(&conn, 1).volume.as_deref(), Some("new"));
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
        let waits = || asking.0.lock().unwrap().waiting["server"].thread().id();
        let first = waits();
        assert!(round(&["server"], Duration::ZERO).is_empty());
        assert_eq!(waits(), first);
        assert_eq!(times("server"), 1);

        // It answers after all, with nobody waiting.
        release.send(()).unwrap();
        let waiting = asking.0.lock().unwrap().waiting.remove("server");
        waiting.unwrap().join().unwrap();
        assert!(presence.there("server"));

        // And is asked again from then on.
        drop(release);
        assert_eq!(round(&["server"], Duration::from_secs(5)), ["server"]);
        assert_eq!(times("server"), 2);
    }

    /// D218: a folder that takes longer to answer than a round waits, every
    /// time, has answered. Asked anew each round and heard in none, it never
    /// got its downloads and was never watched, and nothing said why. Its
    /// answer is the next round's, once, and not when it has lain about.
    #[test]
    fn an_answer_that_came_late_is_the_next_rounds() {
        let asking = Asking::default();
        let (release, held) = channel::<()>();
        let held = Arc::new(Mutex::new(held));
        let round = || {
            let held = held.clone();
            let slow = move |_: &Known| {
                let _ = held.lock().unwrap().recv();
            };
            asking
                .all(vec![Known::folder("slow")], Duration::ZERO, slow)
                .len()
        };
        assert_eq!(round(), 0);
        release.send(()).unwrap();
        let waiting = asking.0.lock().unwrap().waiting.remove("slow");
        waiting.unwrap().join().unwrap();

        assert_eq!(round(), 1);
        assert_eq!(round(), 0);
        let lain = Said {
            path: "slow".to_string(),
            answer: (),
            at: Instant::now() - LATE,
        };
        asking.0.lock().unwrap().said.send(lain).unwrap();
        assert_eq!(round(), 0);
    }

    /// D218: a server came back, and a question put since says so. The one
    /// put while it was gone is answered after that, and is out of date: it
    /// hid the root again until the next round. Whoever put it is told what
    /// the root says now.
    #[test]
    fn a_late_answer_does_not_take_back_a_newer_one() {
        let presence = Presence::default();
        presence.note("server", false);
        let put_while_gone = || {
            let since = settle(&presence, "server", || true, || {});
            assert_eq!(since, (true, true));
            false
        };
        let late = settle(&presence, "server", put_while_gone, || {});
        assert_eq!(late, (true, false));
        assert!(presence.there("server") && !presence.out("server"));
        // And the next question is answered as any is.
        assert_eq!(settle(&presence, "server", || false, || {}), (false, true));
    }

    /// D218: a drive that is only waking at launch is not offered from, and
    /// is not called missing, which is what the library's footer and a queued
    /// download would have said of it. Whichever it turns out to be, the
    /// windows are told, since each of the two said something else until then.
    #[test]
    fn a_root_that_has_not_answered_is_neither_there_nor_out() {
        let presence = Presence::default();
        for there in [true, false] {
            presence.expect("E:/hp");
            assert!(!presence.there("E:/hp") && !presence.out("E:/hp"));
            assert!(presence.note("E:/hp", there));
            assert_eq!(presence.there("E:/hp"), there);
            assert_eq!(presence.out("E:/hp"), !there);
        }
        // One nobody has asked about was only just made or picked.
        assert!(presence.there("F:/new") && !presence.out("F:/new"));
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
