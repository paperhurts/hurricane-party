//! The durable job queue and its runner.
//!
//! The milestone this serves: kill the app mid-download, relaunch, and it
//! **resumes the bytes** (D26). That requires three things to survive the kill,
//! and all three are easy to break by accident:
//!
//!   1. the job row            — SQLite WAL (D10)
//!   2. the `.part` file       — never cleaned up on startup
//!   3. the output template    — deterministic, so `--continue` finds the part
//!
//! Miss any one and "resume" silently degrades to "restart", which still looks
//! like it works.

use crate::db::{self, Db, DbError};
use crate::drives::{self, Asking, Presence};
use crate::pipeline::{self, Progress};
use crate::unpacked::Unpacked;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_shell::process::CommandChild;
use tokio::sync::Notify;

#[derive(Debug, Clone, Serialize)]
pub struct Job {
    pub id: i64,
    pub url: String,
    pub status: String,
    pub stage: String,
    pub title: Option<String>,
    pub video_id: Option<String>,
    pub progress: f64,
    pub bytes_done: i64,
    pub bytes_total: Option<i64>,
    pub error: Option<String>,
    pub attempts: i64,
    pub want_video: bool,
    /// The list this job was queued as part of (#137). Set once, at enqueue;
    /// the finished track is added to it, so closing the app mid-queue does
    /// not lose which playlist forty downloads were for.
    pub playlist_id: Option<i64>,
    /// That list's name, for the Downloads header that controls it (D117).
    pub playlist_name: Option<String>,
    pub created_at: i64,
    /// The folder it was queued for (#154, D136); None is the app's own.
    pub download_root: Option<String>,
    /// The track it is for, when that track is already in the library
    /// (Download again…, D220). For the library window, whose row says so;
    /// a landing asks the database again (`again::land`).
    pub replaces: Option<i64>,
}

fn row_to_job(r: &rusqlite::Row) -> rusqlite::Result<Job> {
    Ok(Job {
        id: r.get("id")?,
        url: r.get("url")?,
        status: r.get("status")?,
        stage: r.get("stage")?,
        title: r.get("title")?,
        video_id: r.get("video_id")?,
        progress: r.get("progress")?,
        bytes_done: r.get("bytes_done")?,
        bytes_total: r.get("bytes_total")?,
        error: r.get("error")?,
        attempts: r.get("attempts")?,
        want_video: r.get::<_, i64>("want_video")? != 0,
        playlist_id: r.get("playlist_id")?,
        // Only `list` joins the name in; a claimed job does not need it.
        playlist_name: r.get("playlist_name").unwrap_or(None),
        created_at: r.get("created_at")?,
        download_root: r.get("download_root").unwrap_or(None),
        replaces: r.get("replaces").unwrap_or(None),
    })
}

/// What a claim waits for: the kills stops still owe, and the runs that have
/// not returned. Nothing is claimed while a child a stop took has not been
/// ended, and no job is claimed while a run of it has not returned (D206,
/// D210); one lock holds both, so a claim reads them as they stood at one
/// moment. Its lock is the innermost: taken under the registry's in `stop`
/// and under the queue's in `claim`, and nothing is locked under it.
#[derive(Default)]
pub struct Holds {
    held: Mutex<Held>,
    /// Woken when the last kill a stop owed has returned, and when a program
    /// being started is in the registry.
    settled: Condvar,
}

#[derive(Default)]
struct Held {
    /// The jobs whose run has not returned yet (#162, D206).
    runs: HashSet<i64>,
    /// The children stops have taken whose kill has not returned yet (D210).
    /// Raised by the stop, on the thread that makes it, never by the task
    /// that kills, so a claim or an exit that follows the press at once
    /// already sees it.
    ending: usize,
    /// The programs being started that are not in the registry yet (D221).
    /// An exit waits for these too: nobody else could end one it left.
    starting: usize,
    /// The app is closing (D221). Nothing is claimed any more, no run starts
    /// its next child, and a run whose child was ended by the quit writes
    /// nothing about it. Never cleared: no exit is ever called off.
    leaving: bool,
}

impl Holds {
    fn run_starts(&self, id: i64) {
        self.held.lock().unwrap().runs.insert(id);
    }

    fn run_returns(&self, id: i64) {
        self.held.lock().unwrap().runs.remove(&id);
    }

    /// A stop has taken a child and owes its end.
    fn child_taken(&self) {
        self.held.lock().unwrap().ending += 1;
    }

    /// The kill of a child a stop took has returned.
    fn child_ended(&self) {
        let mut held = self.held.lock().unwrap();
        held.ending = held.ending.saturating_sub(1);
        if held.ending == 0 {
            self.settled.notify_all();
        }
    }

    /// `None` while a kill is owed or the app is closing; otherwise the jobs
    /// a claim passes over.
    fn busy(&self) -> Option<HashSet<i64>> {
        let held = self.held.lock().unwrap();
        (held.ending == 0 && !held.leaving).then(|| held.runs.clone())
    }

    /// The app is closing, and has this many children to end (D221). Said
    /// together, so that whoever sees the one sees the other.
    fn leave(&self, owing: usize) {
        let mut held = self.held.lock().unwrap();
        held.leaving = true;
        held.ending += owing;
    }

    /// Ask to start a program; `None` once the app is closing. What comes
    /// back is kept until the program is in the registry, or ended.
    fn start(self: &Arc<Self>) -> Option<Starting> {
        let mut held = self.held.lock().unwrap();
        if held.leaving {
            return None;
        }
        held.starting += 1;
        Some(Starting(self.clone()))
    }

    /// Whether the app is closing (D221).
    pub(crate) fn is_leaving(&self) -> bool {
        self.held.lock().unwrap().leaving
    }

    /// Whether a run of this job has not returned, or a kill is owed: what
    /// Audio only waits out on a download it has just paused (`make_audio`).
    fn is_busy(&self, id: i64) -> bool {
        let held = self.held.lock().unwrap();
        held.ending > 0 || held.runs.contains(&id)
    }

    /// Wait until no kill is owed and no program is being started, for
    /// `limit` at most, and say whether that is so.
    fn wait_for_stops(&self, limit: std::time::Duration) -> bool {
        let owing = |h: &mut Held| h.ending > 0 || h.starting > 0;
        let held = self.held.lock().unwrap();
        let (mut held, _) = self.settled.wait_timeout_while(held, limit, owing).unwrap();
        !owing(&mut held)
    }
}

/// A program is being started (D221).
#[must_use = "an exit no longer waits for the program once this is dropped"]
pub(crate) struct Starting(Arc<Holds>);

impl Drop for Starting {
    fn drop(&mut self) {
        self.0.held.lock().unwrap().starting -= 1;
        self.0.settled.notify_all();
    }
}

/// Ask to start yt-dlp or ffmpeg, right before it is started: `None` once
/// the app is closing (D221).
pub(crate) fn starting(app: &AppHandle) -> Option<Starting> {
    app.state::<RunnerHandle>().in_flight.start()
}

/// What the queue has seen of the network since the app opened (D222): who
/// has just had an answer from a site, how often nobody has since, and the
/// downloads whose own site gave none although another's just had. That is
/// how a site that is gone is told from a connection that is, with no host
/// asked that was not going to be asked anyway (D141).
///
/// Kept in memory. A relaunch forgets it, and forgetting only makes a
/// download wait longer. Its lock is an inner one, as `Holds`' is.
#[derive(Default)]
pub struct Network(Mutex<Seen>);

#[derive(Default)]
struct Seen {
    /// Who has had an answer lately, and when: a download, or `None` for a
    /// link that was only read.
    answers: HashMap<Option<i64>, i64>,
    /// The failures for want of a connection since the last answer, and the
    /// download that had the last of them.
    silent: i64,
    last: Option<i64>,
    /// The downloads whose last failure had no answer beside it yet, and
    /// when that was. One may still come.
    unmatched: HashMap<i64, i64>,
    /// How often in a row each download got no answer beside another one
    /// getting one (`BESIDE`).
    passed_over: HashMap<i64, u32>,
    /// When there was last a connection, as far as the queue has seen.
    there: i64,
}

/// What a download that got no answer has run into. The number is how many
/// failures there have been since anything answered, this one included.
#[derive(Debug, PartialEq)]
enum NoAnswer {
    /// The connection, as far as anyone can tell: another download got none
    /// just before it.
    Offline(i64),
    /// The connection or its own site: it is the only one to have got none.
    Alone(i64),
    /// Its own site, for the last time.
    Gone,
}

/// How many times in a row a download gets no answer, each beside another
/// one getting one, before it is failed.
const GONE_AFTER: u32 = 3;

/// How near to a failure, in seconds, another download's answer says that
/// the connection was there: so long before it or after. After is the usual
/// one. The slot a failure frees asks for the next download at once, where
/// the other slot can be minutes into a film.
const BESIDE: i64 = 20;

fn beside(then: i64, now: i64) -> bool {
    (0..=BESIDE).contains(&(now - then))
}

impl Network {
    /// A download has had an answer from its site, or a link that was only
    /// read has (`None`). It counts against the others that have just had
    /// none. Against the download that got it, never: its own answer ends
    /// what was counted.
    fn answered(&self, by: Option<i64>, now: i64) {
        let mut seen = self.0.lock().unwrap();
        seen.there = now;
        seen.answers.retain(|_, then| beside(*then, now));
        seen.answers.insert(by, now);
        seen.silent = 0;
        seen.last = None;
        for (id, then) in std::mem::take(&mut seen.unmatched) {
            if beside(then, now) {
                *seen.passed_over.entry(id).or_default() += 1;
            }
        }
        if let Some(id) = by {
            seen.passed_over.remove(&id);
        }
    }

    /// The connection is known to have gone: one download lost it with its
    /// bytes coming in. Whatever else failed about then failed for that.
    fn dropped(&self) {
        let mut seen = self.0.lock().unwrap();
        seen.answers.clear();
        seen.unmatched.clear();
        seen.passed_over.clear();
    }

    /// A run has ended that had a connection, whatever else became of it.
    fn was_there(&self, now: i64) {
        self.0.lock().unwrap().there = now;
    }

    /// A new download has the id a cancelled one had.
    fn forget(&self, id: i64) {
        let mut seen = self.0.lock().unwrap();
        seen.unmatched.remove(&id);
        seen.passed_over.remove(&id);
    }

    /// A download has had no answer, and what that makes of it. With another
    /// one's answer beside it, it counts against the download; one that comes
    /// just after counts it then (`answered`).
    ///
    /// When two different downloads in a row have had none, and no answer is
    /// that near, it is the connection, and nothing that was counted while it
    /// was going is held against anybody. With one that near both are counted
    /// all the same: two dead links can lie side by side.
    fn no_answer(&self, id: i64, now: i64) -> NoAnswer {
        let mut seen = self.0.lock().unwrap();
        seen.silent += 1;
        let another_too = seen.last.replace(id).is_some_and(|last| last != id);
        let others_answered = seen
            .answers
            .iter()
            .any(|(who, then)| *who != Some(id) && beside(*then, now));
        if others_answered {
            *seen.passed_over.entry(id).or_default() += 1;
        } else {
            if another_too {
                seen.unmatched.clear();
                seen.passed_over.clear();
            }
            seen.unmatched.insert(id, now);
        }
        if seen.passed_over.get(&id).is_some_and(|n| *n >= GONE_AFTER) {
            seen.unmatched.remove(&id);
            seen.passed_over.remove(&id);
            return NoAnswer::Gone;
        }
        if another_too {
            NoAnswer::Offline(seen.silent)
        } else {
            NoAnswer::Alone(seen.silent)
        }
    }
}

/// Wakes the runner when work arrives or a slot frees, so the loop isn't a
/// busy poll.
pub struct RunnerHandle {
    pub notify: Arc<Notify>,
    pub active: Arc<AtomicUsize>,
    pub network: Network,
    /// The runs that have not returned yet (#162, D206) and the kills stops
    /// still owe (D210). A paused job's row says `paused` the moment Pause
    /// is pressed, but its run is still unwinding and the child the stop
    /// took is still being ended. Two things wait for both. The runner
    /// (`claim`): no job is claimed beside a run of it that has not
    /// returned, and none at all while a child a stop took is still being
    /// ended. And Audio only on a running download (`make_audio`), which is
    /// not switched until its run is back and no kill is owed. Nothing else
    /// does: a job that is not running is made audio only where it stands
    /// (D138), paused a moment ago or not, and the child a run ends for
    /// itself when it finds itself stopped is not counted
    /// (`pipeline::track_child`).
    pub in_flight: Arc<Holds>,
}

impl Default for RunnerHandle {
    fn default() -> Self {
        Self {
            notify: Arc::new(Notify::new()),
            active: Arc::new(AtomicUsize::new(0)),
            network: Network::default(),
            in_flight: Arc::new(Holds::default()),
        }
    }
}

pub fn enqueue(app: &AppHandle, url: &str, want_video: bool) -> Result<Queued, DbError> {
    // The folder it is for is decided now (#154, D136): a person who picks
    // another folder later sends the downloads they queue after that there,
    // and this one still lands, or resumes, where it was going.
    let root = pipeline::library_root(app)
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    enqueue_in(app, url, want_video, root)
}

/// Queue a download for a given folder: the one a finished video is in, when
/// its audio is made from it (#162), so the audio path finds the video there
/// and extracts rather than fetching again (D80).
pub fn enqueue_in(
    app: &AppHandle,
    url: &str,
    want_video: bool,
    root: Option<String>,
) -> Result<Queued, DbError> {
    enqueue_with(
        app,
        NewJob {
            url,
            want_video,
            playlist_id: None,
            root,
            batch_id: None,
            estimate_bytes: None,
        },
    )
}

/// A download to queue, with everything a caller may know about it.
pub struct NewJob<'a> {
    pub url: &'a str,
    pub want_video: bool,
    pub playlist_id: Option<i64>,
    /// The folder it is for (D136).
    pub root: Option<String>,
    /// The prep run that queued it, and what prep estimated it would take
    /// (#163, D140).
    pub batch_id: Option<i64>,
    pub estimate_bytes: Option<i64>,
}

/// The row a press came to, and whether it was there before it (D222).
#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
pub struct Queued {
    pub id: i64,
    pub already: bool,
}

pub fn enqueue_with(app: &AppHandle, job: NewJob) -> Result<Queued, DbError> {
    let queued = {
        let db = app.state::<Db>();
        let conn = db.0.lock().unwrap();
        queue(&conn, &job)?
    };
    tell_queued(app);
    Ok(queued)
}

/// Something was queued: wake the runner and redraw, once for a whole press.
pub fn tell_queued(app: &AppHandle) {
    app.state::<RunnerHandle>().notify.notify_one();
    let _ = app.emit("jobs-changed", ());
}

/// Queue the entries a person kept of a list, into a playlist of its own
/// (#137), all of it or nothing (D222): a kill half way left a playlist that
/// looked whole and was not. Returns the playlist and the jobs, in order.
pub fn queue_list(
    conn: &mut Connection,
    name: &str,
    urls: &[String],
    want_video: bool,
    root: Option<&str>,
) -> Result<(i64, Vec<i64>), DbError> {
    let tx = conn.transaction()?;
    let playlist_id = crate::playlist::create(&tx, name)?;
    let mut ids = Vec::with_capacity(urls.len());
    for url in urls {
        let job = NewJob {
            url: url.trim(),
            want_video,
            playlist_id: Some(playlist_id),
            root: root.map(str::to_string),
            batch_id: None,
            estimate_bytes: None,
        };
        ids.push(queue(&tx, &job)?.id);
    }
    tx.commit()?;
    Ok((playlist_id, ids))
}

/// Queue a download, or find it there (D222). A link pasted twice is the
/// row it already has, as long as that has not finished: the same link, for
/// the same kind and folder. Asking again is asking for it now, so a row
/// that was paused, had failed or was waiting for a connection is set going,
/// as its own Resume or Retry would.
///
/// Only a link by itself. One queued for a list has that list to be filed
/// in, and one of a prep run is counted in that run, so each has a row of
/// its own; two rows for one video take turns (`set_identity`).
pub fn queue(conn: &Connection, job: &NewJob) -> Result<Queued, DbError> {
    if job.playlist_id.is_none() && job.batch_id.is_none() {
        let there: Option<i64> = conn
            .query_row(
                "SELECT id FROM jobs
                 WHERE status IN ('running', 'queued', 'paused', 'failed')
                   AND url = ?1 AND want_video = ?2 AND download_root IS ?3
                 ORDER BY CASE status WHEN 'running' THEN 0 WHEN 'queued' THEN 1
                                      WHEN 'paused' THEN 2 ELSE 3 END,
                          created_at LIMIT 1",
                params![job.url, job.want_video as i64, job.root],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = there {
            resume_in(conn, id)?;
            retry_in(conn, id)?;
            return Ok(Queued { id, already: true });
        }
    }
    let t = db::now();
    conn.execute(
        "INSERT INTO jobs (url, want_video, want_audio, status, stage, playlist_id,
                           created_at, updated_at, download_root, batch_id, estimate_bytes)
         VALUES (?1, ?2, ?3, 'queued', 'probe', ?5, ?4, ?4, ?6, ?7, ?8)",
        params![
            job.url,
            job.want_video as i64,
            !job.want_video as i64,
            t,
            job.playlist_id,
            job.root,
            job.batch_id,
            job.estimate_bytes
        ],
    )?;
    Ok(Queued {
        id: conn.last_insert_rowid(),
        already: false,
    })
}

pub fn list(conn: &Connection) -> Result<Vec<Job>, DbError> {
    // The first two hundred, and past them any that is for a track already in
    // the library (D220): that track's row says what its download is doing,
    // and Download again… sends a person here for one that is on its way.
    let mut st = conn.prepare(
        "SELECT * FROM (
         SELECT j.*, p.name AS playlist_name,
         -- A paused job keeps a running job's place (D117): pressing Pause
         -- must not move the row out from under the pointer, or the Resume
         -- that replaces the button is somewhere else by the time anyone
         -- reaches for it.
         ROW_NUMBER() OVER (
         ORDER BY CASE j.status WHEN 'running' THEN 0 WHEN 'paused' THEN 0
                                WHEN 'queued' THEN 1 WHEN 'failed' THEN 2 ELSE 3 END,
                  j.created_at DESC) AS place
         FROM jobs j
         LEFT JOIN playlists p ON p.id = j.playlist_id
         WHERE (j.status != 'done' OR j.updated_at > ?1)
           AND NOT (j.status = 'done' AND j.dismissed))
         WHERE place <= 200 OR replaces IS NOT NULL
         ORDER BY place",
    )?;
    // Finished jobs stay visible for a few minutes so a completed download
    // doesn't vanish the instant it lands.
    let cutoff = db::now() - 300;
    let rows = st.query_map([cutoff], row_to_job)?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

/// What the runner found in the queue.
enum Claim {
    Job(Box<Job>),
    /// Queued downloads, all for a folder that is not there right now.
    Waiting,
    Empty,
}

/// Which queued job to start, oldest first, among those whose folder is there
/// (#154, D136), and which are waiting on a folder that is not. A job with no
/// folder recorded was queued for the app's own.
fn first_ready(
    queued: &[(i64, Option<String>)],
    default_root: &Path,
    present: impl Fn(&Path) -> bool,
) -> (Option<i64>, Vec<(i64, PathBuf)>) {
    let mut waiting = Vec::new();
    for (id, root) in queued {
        let dir = root
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| default_root.to_path_buf());
        if present(&dir) {
            return (Some(*id), waiting);
        }
        waiting.push((*id, dir));
    }
    (None, waiting)
}

/// The folder of every queued download that may be tried now, each once: what
/// the runner asks the disk about before it claims one (D218).
fn folders_queued(conn: &Connection, default_root: &Path) -> Result<Vec<drives::Known>, DbError> {
    let mut st = conn.prepare(
        "SELECT DISTINCT IFNULL(download_root, ?1) FROM jobs
         WHERE status = 'queued' AND IFNULL(not_before, 0) <= ?2",
    )?;
    let rows = st.query_map(params![default_root.to_string_lossy(), db::now()], |r| {
        r.get::<_, String>(0)
    })?;
    rows.filter_map(|r| r.ok())
        .map(|dir| drives::at(conn, &dir))
        .collect()
}

/// A queued download, as a claim looks at it.
struct InLine {
    id: i64,
    root: Option<String>,
    not_before: Option<i64>,
    /// When something last happened to it: for one that waits for a
    /// connection, when it was last tried.
    touched: i64,
    video_id: Option<String>,
}

/// The words on a download that waits for another row's download of the same
/// video.
const SAME_VIDEO: &str =
    "Waiting for another download of the same video. It carries on when that one is done.";

/// The words on a download that is waiting for its folder.
fn waiting_for(dir: &Path) -> String {
    format!(
        "Waiting for the download folder: {} is not there. It carries on when the folder is back. To have it somewhere else, cancel it, pick another folder in Settings and add the link again.",
        dir.display()
    )
}

/// Claim one queued job whose folder is there, flipping it to `running` so
/// two runner iterations can't take the same row, and mark the ones ahead of
/// it that are waiting on a folder that is not.
///
/// One run a job at a time (D206): a job whose last run has not returned
/// (`busy`) is not claimed, however its row reads. A Resume pressed while a
/// paused run is still unwinding leaves the row `queued` until that run is
/// back, and so does a new download given a cancelled one's id. This is the
/// only place that writes `running`, so a row that says it is the one run's.
///
/// While the queue rests for want of a connection (D222), one download a
/// minute is claimed to test it, and no other until that one has been
/// answered (`reached`) or a minute has gone by. And one run a video
/// and folder at a time: a job whose video another run is fetching into the
/// same folder is passed over until that run is done (`set_identity`).
///
/// `present` is what each folder said, asked before the lock was taken
/// (D218, `said`). One that has not said is passed over until it has: it is
/// neither waited for here nor called missing. And a folder that has been
/// asked and is there has been let into the asset scope (`drives::check`), so
/// what lands in it plays.
fn claim_next(
    conn: &Connection,
    default_root: &Path,
    busy: &HashSet<i64>,
    present: &dyn Fn(&Path) -> Option<bool>,
) -> Result<Claim, DbError> {
    let all: Vec<InLine> = {
        let mut st = conn.prepare(
            "SELECT id, download_root, not_before, updated_at, video_id FROM jobs
             WHERE status = 'queued' ORDER BY created_at",
        )?;
        let rows = st.query_map([], |r| {
            Ok(InLine {
                id: r.get(0)?,
                root: r.get(1)?,
                not_before: r.get(2)?,
                touched: r.get(3)?,
                video_id: r.get(4)?,
            })
        })?;
        rows.filter_map(|r| r.ok())
            .filter(|q| !busy.contains(&q.id))
            .collect()
    };
    if all.is_empty() {
        return Ok(Claim::Empty);
    }
    // A download waiting out a lost connection is not tried before its time
    // (D141). The runner looks again every ten seconds while any wait.
    let now = db::now();
    let fetching: HashSet<(String, Option<String>)> = {
        let mut st = conn.prepare(
            "SELECT video_id, download_root FROM jobs
             WHERE status = 'running' AND video_id IS NOT NULL",
        )?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.filter_map(|r| r.ok()).collect()
    };
    let (behind, mut due): (Vec<InLine>, Vec<InLine>) = all
        .into_iter()
        .filter(|q| q.not_before.is_none_or(|t| t <= now))
        .partition(|q| {
            q.video_id
                .as_ref()
                .is_some_and(|v| fetching.contains(&(v.clone(), q.root.clone())))
        });
    for q in &behind {
        conn.execute(
            "UPDATE jobs SET error = ?2
             WHERE id = ?1 AND status = 'queued' AND not_before IS NULL AND error IS NOT ?2",
            params![q.id, SAME_VIDEO],
        )?;
    }
    due.retain(|q| present(q.root.as_deref().map_or(default_root, Path::new)).is_some());
    if due.is_empty() {
        return Ok(Claim::Waiting);
    }
    let queued: Vec<(i64, Option<String>)> = due.iter().map(|q| (q.id, q.root.clone())).collect();
    let (ready, waiting) = first_ready(&queued, default_root, |p| present(p) == Some(true));
    for (id, dir) in &waiting {
        // A folder that is not there is what it waits for now, whatever it
        // waited for before.
        conn.execute(
            "UPDATE jobs SET error = ?2, not_before = NULL
             WHERE id = ?1 AND status = 'queued' AND IFNULL(error, '') != ?2",
            params![id, waiting_for(dir)],
        )?;
    }
    let Some(mut id) = ready else {
        return Ok(Claim::Waiting);
    };
    // They take turns to test the connection: the one tried longest ago is
    // next (D222). The oldest every time would be one link testing for all
    // the others, and when its own site is what has gone they would never be
    // tried again; and so, for hours, would the one tried least often, when
    // it was added to a queue that had waited out a night.
    let mut tests: Vec<_> = due.iter().filter(|q| q.not_before.is_some()).collect();
    let testing = tests.iter().any(|q| q.id == id);
    if testing {
        tests.sort_by_key(|q| q.touched);
        let tests: Vec<_> = tests.iter().map(|q| (q.id, q.root.clone())).collect();
        id = first_ready(&tests, default_root, |p| present(p) == Some(true))
            .0
            .unwrap_or(id);
    }
    let t = db::now();
    let claimed: Option<i64> = conn
        .query_row(
            "UPDATE jobs SET status = 'running', updated_at = ?1, attempts = attempts + 1, error = NULL,
                             not_before = NULL
             WHERE id = ?2 AND status = 'queued'
             RETURNING id",
            params![t, id],
            |r| r.get(0),
        )
        .ok();
    if testing && claimed.is_some() {
        conn.execute(
            "UPDATE jobs SET not_before = ?1 WHERE status = 'queued' AND not_before <= ?2",
            params![now + OFFLINE_RETRY_SECS, now],
        )?;
    }
    match claimed {
        None => Ok(Claim::Empty),
        Some(id) => Ok(Claim::Job(Box::new(conn.query_row(
            "SELECT * FROM jobs WHERE id = ?1",
            [id],
            row_to_job,
        )?))),
    }
}

/// The runner's claim: nothing while a stop still owes a kill, and otherwise
/// `claim_next` past the jobs whose run has not returned (D206, D210).
///
/// Read with the queue's lock held, so a job queued or resumed after a stop
/// is seen only by a claim that also sees what that stop still owes; that is
/// what the window thread's wait for `taskkill` gave by accident, kept on
/// purpose. Only the runner's loop adds a run, between one claim and the
/// next, so no job starts a run behind a claim's back; and a claim that
/// finds a kill owed, or a run not back, is brought round again by that
/// kill's notify, or that run's.
fn claim(
    conn: &Connection,
    default_root: &Path,
    holds: &Holds,
    present: &dyn Fn(&Path) -> Option<bool>,
) -> Result<Claim, DbError> {
    match holds.busy() {
        Some(busy) => claim_next(conn, default_root, &busy, present),
        None => Ok(Claim::Empty),
    }
}

/// Write down which video a job is, as soon as its probe has said, and say
/// whether its run may go on to fetch it (D222).
///
/// It may not while another run is fetching the same video into the same
/// folder. The two would write one `.part` between them, since a file is
/// named after its video (D49); and that is so for the audio and the video
/// of it too, which share their cover, and whose streams each would take for
/// its own. So the later one goes back in the queue and is claimed when the
/// other's run is done (`claim_next`). It finds the file there then, and
/// files it in its own list, which is why it waits and is not dropped: a
/// video in two lists lands in both.
///
/// Asked and written under one hold of the lock, so of two that learn it at
/// once exactly one goes on.
pub fn set_identity(
    conn: &Connection,
    id: i64,
    title: &str,
    video_id: &str,
) -> Result<bool, DbError> {
    conn.execute(
        "UPDATE jobs SET title = ?2, video_id = ?3, updated_at = ?4 WHERE id = ?1",
        params![id, title, video_id, db::now()],
    )?;
    let sent_back = conn.execute(
        "UPDATE jobs SET status = 'queued', error = ?2, updated_at = ?3
         WHERE id = ?1 AND status = 'running'
           AND EXISTS (SELECT 1 FROM jobs o
                       WHERE o.status = 'running' AND o.id != jobs.id
                         AND o.video_id = jobs.video_id
                         AND o.download_root IS jobs.download_root)",
        params![id, SAME_VIDEO, db::now()],
    )?;
    Ok(sent_back == 0)
}

/// Write down the file a job's own download wrote (D26's "resolved output
/// path", D204), as soon as it is known which one that is. This one file,
/// and what yt-dlp left beside it under its name, are what the job may clear
/// away, in this run or in the one that comes back after a kill. `updated_at` is left alone: this is a note
/// on the row, not something that happened to the job.
pub fn set_output(conn: &Connection, id: i64, path: &Path) -> Result<(), DbError> {
    conn.execute(
        "UPDATE jobs SET outtmpl = ?2 WHERE id = ?1",
        params![id, path.to_string_lossy()],
    )?;
    Ok(())
}

/// The file a job's own download wrote, when one has finished, in this run
/// or in one a kill, a pause or a failure cut short (D204). `None` for a job
/// that has fetched nothing yet: whatever carries its `[id]` on disk was put
/// there by something else.
pub fn own_output(conn: &Connection, id: i64) -> Option<PathBuf> {
    conn.query_row("SELECT outtmpl FROM jobs WHERE id = ?1", [id], |r| {
        r.get::<_, Option<String>>(0)
    })
    .ok()
    .flatten()
    .filter(|p| !p.is_empty())
    .map(PathBuf::from)
}

/// When a job was added, in seconds (D229). A Retry, a Resume and a launch
/// after a crash go on with the same row, so they leave it as it was.
pub fn added_at(conn: &Connection, id: i64) -> Option<i64> {
    conn.query_row("SELECT created_at FROM jobs WHERE id = ?1", [id], |r| {
        r.get(0)
    })
    .ok()
}

pub fn set_progress(conn: &Connection, id: i64, p: &Progress) -> Result<(), DbError> {
    let pct = match p.bytes_total {
        Some(t) if t > 0 => p.bytes_done as f64 / t as f64,
        _ => 0.0,
    };
    // Every stage the pipeline reports is one the row can hold (D206). Its
    // last report says "done" and carries the finished file's size, and
    // "done" is not a stage of the row: the CHECK refused the whole write, so
    // the size never landed. A finished job's stage is `verify`, the one
    // `finish` gives it.
    let stage = match p.stage {
        "done" => "verify",
        other => other,
    };
    conn.execute(
        "UPDATE jobs SET stage = ?2, bytes_done = ?3, bytes_total = ?4,
                         progress = ?5, updated_at = ?6 WHERE id = ?1",
        params![
            id,
            stage,
            p.bytes_done as i64,
            p.bytes_total.map(|v| v as i64),
            pct,
            db::now()
        ],
    )?;
    Ok(())
}

/// Whether a job's run may go on (D117, D206): its row is there and still
/// says `running`. A Pause, a Cancel, or a Pause and then a Resume each leave
/// it reading something else, or gone, and that is the whole of a stop: the
/// run asks here before each child it starts and after it has registered
/// one, and before it writes how it ended. Only a claim writes `running`, and
/// a job is not claimed while a run of it is in flight (`claim_next`), so
/// the answer is about this run and no other. A row that cannot be read is
/// not a reason to carry on.
pub(crate) fn holds(conn: &Connection, id: i64) -> bool {
    conn.query_row("SELECT status FROM jobs WHERE id = ?1", [id], |r| {
        r.get::<_, String>(0)
    })
    .is_ok_and(|status| status == "running")
}

/// A run writes how it ended only over the row it holds (D206): `done`,
/// `failed` and the offline wait all ask for `running` in the statement that
/// writes them, so a job a person paused, cancelled or resumed while its run
/// was coming back keeps what they made it.
fn finish(conn: &Connection, id: i64) -> Result<(), DbError> {
    conn.execute(
        "UPDATE jobs SET status = 'done', stage = 'verify', progress = 1.0,
                         error = NULL, updated_at = ?2
         WHERE id = ?1 AND status = 'running'",
        params![id, db::now()],
    )?;
    Ok(())
}

/// How long the queue rests when a download finds no connection, before one
/// of its downloads tries again (D141, D222).
pub const OFFLINE_RETRY_SECS: i64 = 60;

/// How long an idle computer is kept awake for a queue that only waits for a
/// connection, from when there last was one (D264).
const AWAKE_OFFLINE_SECS: i64 = 30 * 60;

/// Whether to keep an idle computer awake for the queue while nothing in it
/// runs (D264). A router that starts again at night is back in minutes, and a
/// computer that had gone to sleep by then would try nothing more until
/// somebody woke it. A storm's cut lasts hours, and through one of those a
/// laptop would run its battery down for nothing. A download that waits for
/// its folder keeps nothing awake: only a person brings a drive back. One
/// whose folder is only slow to answer has no words on it yet, and does.
fn worth_staying_awake(conn: &Connection, network: &Network, now: i64) -> bool {
    let there = network.0.lock().unwrap().there;
    (0..AWAKE_OFFLINE_SECS).contains(&(now - there))
        && conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM jobs
                                WHERE status = 'queued'
                                  AND (not_before IS NOT NULL OR error IS NULL))",
                [],
                |r| r.get(0),
            )
            .unwrap_or(false)
}

/// The words on a download that is waiting for the connection to come back.
pub const OFFLINE_WAIT: &str =
    "No connection. It tries again every minute until there is one, and carries on from where it stopped.";

/// The same when only a few wait, on one that has been tried again. So few
/// cannot say whether it is the connection, so neither do the words.
const OFFLINE_FEW: &str =
    "No connection, or no answer from its site. It tries again every few minutes, and carries on from where it stopped.";

/// The longest one of those waits, in minutes: each wait is a minute longer
/// than the last until then. And how many downloads are not a few: that many
/// taking turns, one a minute, wait as long.
const LONGEST_WAIT: i64 = 5;

/// The words on a download that gets no answer while another's bytes come in.
const SITE_SILENT: &str =
    "Nothing comes from its site, and other downloads get through. It tries again in a few minutes.";

/// Put a download that failed for want of a connection back in the queue,
/// not to be tried for a minute (D141). A storm takes the connection for
/// hours; a download that failed for good would need a person to notice and
/// press Retry for each one, after the power is back.
///
/// The whole queue rests with it (D222): there is one connection, and a
/// queue of two hundred that each had to find it gone started yt-dlp without
/// a pause for as long as the storm lasted. A second one that was running
/// when the connection went moves the same rest on and does not add one. A
/// download that is waiting for its folder goes on saying so, and so does one
/// whose own site is silent: it is not sent on with the others (`lift`), or
/// two dead links would be tried one behind the other after every rest and
/// cause the next.
///
/// When only a few wait, each is tried less and less often, `silent` being
/// how many failures there have been without an answer: they may be links
/// that will never have one, and they alone cannot tell. None is failed for
/// it, however long that goes on, since a week without a connection looks
/// the same.
fn hold_offline(conn: &Connection, id: i64, silent: i64) -> Result<(), DbError> {
    let until = db::now() + OFFLINE_RETRY_SECS;
    if !hold(conn, id, OFFLINE_WAIT, 1)? {
        return Ok(());
    }
    conn.execute(
        "UPDATE jobs SET error = IIF(error IN (?4, ?5), error, ?1), not_before = ?2
         WHERE status = 'queued' AND IFNULL(not_before, 0) < ?2
           AND (not_before IS NOT NULL OR error IS NULL OR error = ?3)",
        params![OFFLINE_WAIT, until, SAME_VIDEO, OFFLINE_FEW, SITE_SILENT],
    )?;
    if silent > 1 {
        conn.execute(
            "UPDATE jobs SET error = ?2, not_before = updated_at + ?3
             WHERE id = ?1 AND ?4 > (SELECT COUNT(*) FROM jobs
                                     WHERE status = 'queued' AND not_before IS NOT NULL)",
            params![
                id,
                OFFLINE_FEW,
                silent.min(LONGEST_WAIT) * OFFLINE_RETRY_SECS,
                LONGEST_WAIT
            ],
        )?;
    }
    Ok(())
}

/// Put a running download back in the queue, with the reason and for so many
/// minutes. Says whether it was still running.
fn hold(conn: &Connection, id: i64, why: &str, minutes: i64) -> Result<bool, DbError> {
    let now = db::now();
    let held = conn.execute(
        "UPDATE jobs SET status = 'queued', error = ?2, not_before = ?3, updated_at = ?4
         WHERE id = ?1 AND status = 'running'",
        params![id, why, now + minutes * OFFLINE_RETRY_SECS, now],
    )?;
    Ok(held > 0)
}

/// How lately another download must have had bytes, in seconds, for them to
/// say that the connection is there. A download writes down what it has four
/// times a second while they come (`pipeline::download_media`).
const BYTES_LATELY: i64 = 10;

/// Whether another download is getting its bytes, or has just ended well.
fn another_gets_bytes(conn: &Connection, id: i64) -> Result<bool, DbError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM jobs WHERE id != ?1 AND updated_at >= ?2
           AND (status = 'done' OR (status = 'running' AND stage = 'download' AND bytes_done > 0)))",
        params![id, db::now() - BYTES_LATELY],
        |r| r.get(0),
    )?)
}

/// End the rest (D222): every download that waits for a connection may be
/// tried now. One whose own site is silent still waits out its own time, or
/// each answer another site gives would try it again at once. Returns how
/// many that was.
fn lift(conn: &Connection) -> Result<usize, DbError> {
    Ok(conn.execute(
        "UPDATE jobs SET error = NULL, not_before = NULL
         WHERE status = 'queued' AND not_before IS NOT NULL AND error IS NOT ?1",
        [SITE_SILENT],
    )?)
}

/// yt-dlp has had an answer from a site, for a job or for a link that is only
/// being read, so the connection is there: what waited for one goes on at
/// once (D222).
pub(crate) fn reached(app: &AppHandle, job_id: Option<i64>) {
    app.state::<RunnerHandle>()
        .network
        .answered(job_id, db::now());
    let lifted = {
        let db = app.state::<Db>();
        let conn = db.0.lock().unwrap();
        lift(&conn).unwrap_or(0)
    };
    if lifted > 0 {
        app.state::<RunnerHandle>().notify.notify_one();
        let _ = app.emit("jobs-changed", ());
    }
}

/// Says whether the row took it: one that was stopped does not.
fn fail(conn: &Connection, id: i64, msg: &str) -> Result<bool, DbError> {
    let failed = conn.execute(
        "UPDATE jobs SET status = 'failed', error = ?2, updated_at = ?3
         WHERE id = ?1 AND status = 'running'",
        params![id, msg, db::now()],
    )?;
    Ok(failed > 0)
}

/// What a run that did not finish writes. A killed child fails its stage; if
/// a person paused or cancelled the job, that is what happened, not an error
/// (D117), and neither write here lands on a row that no longer says
/// `running` (D206). If the app is closing and ended the child itself, the
/// row does still say so, and is left saying it (D221).
fn came_to_nothing(
    conn: &Connection,
    runner: &RunnerHandle,
    id: i64,
    e: &pipeline::PipelineError,
) -> Result<(), DbError> {
    if runner.in_flight.is_leaving() {
        Ok(())
    } else if e.is_offline() {
        no_answer(conn, &runner.network, id, e)
    } else {
        // Refused is answered: whatever is wrong with this link, it is not
        // the connection, so a queue that rests for one goes on. A yt-dlp
        // that a stop ended has said nothing, and its row takes no failure.
        if fail(conn, id, &e.to_string())? && matches!(e, pipeline::PipelineError::YtDlp { .. }) {
            runner.network.was_there(db::now());
            lift(conn)?;
        }
        Ok(())
    }
}

/// A download got no answer. It waits for the connection (D141), and the
/// queue with it, unless its own site is what has gone (D222): while
/// another's bytes come in it waits by itself, and when others have been
/// answered often enough and it has not, it is failed, in yt-dlp's words, for
/// a person to look at.
fn no_answer(
    conn: &Connection,
    network: &Network,
    id: i64,
    e: &pipeline::PipelineError,
) -> Result<(), DbError> {
    // A run starts its row's bytes at nothing when it probes, so any there
    // are now came in this run, and the site was there to send them.
    let (first, had_bytes): (bool, bool) = conn
        .query_row(
            "SELECT attempts <= 1, stage = 'download' AND bytes_done > 0 FROM jobs WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap_or((true, false));
    if had_bytes {
        network.was_there(db::now());
        network.dropped();
        return hold_offline(conn, id, 1);
    }
    if first {
        network.forget(id);
    }
    match network.no_answer(id, db::now()) {
        NoAnswer::Alone(silent) if another_gets_bytes(conn, id)? => {
            hold(conn, id, SITE_SILENT, silent.min(LONGEST_WAIT))?;
            Ok(())
        }
        NoAnswer::Alone(silent) | NoAnswer::Offline(silent) => hold_offline(conn, id, silent),
        NoAnswer::Gone => {
            let said = match e {
                pipeline::PipelineError::YtDlp { code, tail, .. } => {
                    format!("yt-dlp ({code}) said: {tail}")
                }
                other => other.to_string(),
            };
            fail(
                conn,
                id,
                &format!(
                    "Its site gave no answer {GONE_AFTER} times in a row, while other links got one, so the link is wrong, or the site is down or gone.\n\n{said}"
                ),
            )?;
            Ok(())
        }
    }
}

pub fn retry(app: &AppHandle, id: i64) -> Result<(), DbError> {
    {
        let db = app.state::<Db>();
        let conn = db.0.lock().unwrap();
        retry_in(&conn, id)?;
    }
    app.state::<RunnerHandle>().notify.notify_one();
    let _ = app.emit("jobs-changed", ());
    Ok(())
}

/// Retry is for a download that failed, or one waiting out a lost connection
/// (D141), and for nothing else (D206): it used to requeue whatever the row
/// was, so a second Retry that arrived once the job was running put a
/// running job back in the queue. Stage is preserved deliberately: a retry
/// resumes where it died.
fn retry_in(conn: &Connection, id: i64) -> Result<usize, DbError> {
    Ok(conn.execute(
        "UPDATE jobs SET status = 'queued', error = NULL, not_before = NULL, updated_at = ?2
         WHERE id = ?1
           AND (status = 'failed' OR (status = 'queued' AND not_before IS NOT NULL))",
        params![id, db::now()],
    )?)
}

/// The child process each running job is waiting on (D117).
///
/// A job runs one child at a time — yt-dlp to probe, yt-dlp to download,
/// ffmpeg to extract — and each stage puts its child here as it starts, so
/// Pause and Cancel have something to stop. Before this existed, "Pause" only
/// wrote a status: the download carried on underneath it and then marked
/// itself done.
#[derive(Default)]
pub struct Running(pub std::sync::Mutex<std::collections::HashMap<i64, Child>>);

/// A program the app started, and everything that program starts (D117,
/// D221): yt-dlp or ffmpeg. Made the moment it has started, and kept until
/// it has gone: on Windows, letting go of one ends whatever is left of it.
#[must_use = "on Windows the program is ended when this is dropped"]
pub struct Child {
    tree: Box<dyn crate::platform::ProcessTree>,
    child: CommandChild,
    /// Its temp folder, for a yt-dlp (D226). Last, so that it is removed when
    /// the program has been let go of.
    _unpacked: Option<Unpacked>,
}

impl Child {
    pub fn new(child: CommandChild, unpacked: Option<Unpacked>) -> Child {
        Child {
            tree: crate::platform::platform().hold_tree(child.pid()),
            child,
            _unpacked: unpacked,
        }
    }
}

/// A program that is no job's: the read of a pasted link, of a playlist or
/// of a browser's cookies, or the test of a person's own ffmpeg (D221). It is
/// in the registry with the jobs' children, so that a quit ends it with them,
/// under a number no job has. Kept for as long as it is wanted: dropping this
/// takes it out again, and on Windows ends what is left of it.
#[must_use = "on Windows the program is ended when this is dropped"]
pub(crate) struct Reading {
    app: AppHandle,
    key: i64,
}

impl Reading {
    /// `None` when the app is closing, and the program has been ended.
    pub(crate) fn of(app: &AppHandle, child: Child, starting: Starting) -> Option<Reading> {
        /// Below nothing: a job's number is its row's, and those start at 1.
        static NEXT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(-1);
        let key = NEXT.fetch_sub(1, Ordering::Relaxed);
        let holds = &app.state::<RunnerHandle>().in_flight;
        let running = app.state::<Running>();
        let held = register(&running.0, key, child, || !holds.is_leaving());
        let held = match held {
            Ok(()) => Some(Reading {
                app: app.clone(),
                key,
            }),
            Err(child) => {
                // With none, the quit has it, to end.
                if let Some(child) = child {
                    kill(child);
                }
                None
            }
        };
        drop(starting);
        held
    }

    fn take(&self) -> Option<Child> {
        let running = self.app.state::<Running>();
        let child = running.0.lock().unwrap().remove(&self.key);
        child
    }

    /// End it now, and everything it started.
    pub(crate) fn end(self) {
        if let Some(child) = self.take() {
            kill(child);
        }
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        // Let go of once the registry is free again.
        drop(self.take());
    }
}

/// Put a job's child where Pause and Cancel find it, then ask whether the
/// run may still go on (D206), in that order and never the other.
///
/// A stop writes the row and then takes whatever child is registered
/// (`stop`). With the child registered before the row is read, a stop that
/// came first is seen here, and one that comes after finds the child: there
/// is no moment between two stages in which a stop does neither. `Err` is a
/// run that has been stopped, with the child to kill, or with none when the
/// stop had already taken it. The registry is not held while the row is read.
pub(crate) fn register<C>(
    running: &Mutex<std::collections::HashMap<i64, C>>,
    id: i64,
    child: C,
    goes_on: impl FnOnce() -> bool,
) -> Result<(), Option<C>> {
    let last = running.lock().unwrap().insert(id, child);
    drop(last);
    if goes_on() {
        return Ok(());
    }
    Err(running.lock().unwrap().remove(&id))
}

/// Take a run's last child out of the registry once the run is over.
///
/// Here and in `register` a child that has ended is let go of only when the
/// registry is free again. Its temp folder goes with it (D226), and that can
/// take two seconds where something still has a file of it open; a Pause waits
/// for the registry on the thread the windows are on.
fn let_go<C>(running: &Mutex<std::collections::HashMap<i64, C>>, id: i64) {
    let last = running.lock().unwrap().remove(&id);
    drop(last);
}

/// Stop jobs, in the only order that holds (D206): their rows are written,
/// and then the children registered for them are taken, to be ended.
///
/// The other half of `register`. A run that read its row before `write`
/// changed it had registered its child before that, so the child is found
/// here; a run that reads it after sees the stop. Taken the other way round,
/// child first, a run between two stages registers its next child and reads
/// a row nobody has written yet, in the time the kill of the last one takes,
/// and then nothing is left that can stop it. `write` says which jobs it
/// stopped; the queue's lock and the registry's are never held together.
///
/// Each child is counted as owed (`taken`) in the same hold of the registry
/// in which it is taken, so a run that finds its child gone (`register`'s
/// `Err(None)`) is never back before the count says that child is still to
/// be ended (D210).
fn stop<C>(
    db: &Mutex<Connection>,
    running: &Mutex<std::collections::HashMap<i64, C>>,
    write: impl FnOnce(&Connection) -> Result<Vec<i64>, DbError>,
    mut taken: impl FnMut(),
) -> Result<(Vec<i64>, Vec<C>), DbError> {
    let ids = {
        let conn = db.lock().unwrap();
        write(&conn)?
    };
    let mut registry = running.lock().unwrap();
    let children = ids
        .iter()
        .filter_map(|id| registry.remove(id))
        .inspect(|_| taken())
        .collect();
    Ok((ids, children))
}

/// End a child and everything it started (D117). The whole tree, not the
/// one process: see `WindowPlatform::hold_tree` for the orphan that `kill`
/// alone leaves behind. Killing a child that has already exited is an error
/// nobody needs to see. Its temp folder goes before this returns (D226), so a
/// quit, which waits for this, leaves none: only one that will not go for two
/// seconds is left, for the next launch.
pub(crate) fn kill(child: Child) {
    child.tree.end();
    let _ = child.child.kill();
}

/// End the children a stop took, each on a thread of its own, side by side
/// (D210). Every child a stop took is ended exactly once, by the one task
/// that owns it, exactly as `kill` ends it (the tree, then the child, D117),
/// and is counted as ended (`ended`) when that kill has returned, however it
/// returned.
fn end_each<C: Send + 'static>(
    children: Vec<C>,
    kill: impl Fn(C) + Clone + Send + 'static,
    ended: impl Fn() + Clone + Send + 'static,
) {
    for child in children {
        let (kill, ended) = (kill.clone(), ended.clone());
        tauri::async_runtime::spawn_blocking(move || {
            // Dropped when the kill returns, and when it panics.
            let _ended = Ended(ended);
            kill(child);
        });
    }
}

/// Says a kill is over when it goes out of scope.
struct Ended<F: Fn()>(F);

impl<F: Fn()> Drop for Ended<F> {
    fn drop(&mut self) {
        (self.0)()
    }
}

/// The whole of a stop, with the app's parts handed in (`stop_jobs`), so
/// that its order is under test (D210). A stop never waits for a kill: the
/// rows are written and the children taken and counted (`stop`), `changed`
/// is told, and only then is each child handed to the task that ends it
/// (`end_each`), which counts it as ended and after that calls `wake`.
/// Returns how many jobs `write` stopped.
fn stop_and_end<C: Send + 'static>(
    db: &Mutex<Connection>,
    running: &Mutex<std::collections::HashMap<i64, C>>,
    holds: &Arc<Holds>,
    write: impl FnOnce(&Connection) -> Result<Vec<i64>, DbError>,
    changed: impl FnOnce(),
    kill: impl Fn(C) + Clone + Send + 'static,
    wake: impl Fn() + Clone + Send + 'static,
) -> Result<usize, DbError> {
    let (ids, children) = stop(db, running, write, || holds.child_taken())?;
    // Before any kill is started: the rows read paused, or go, at once.
    changed();
    // The task that kills touches the count and the wake and nothing else:
    // no event, no row, no registry, so it is safe to run while the main
    // thread waits for it on the way out (`before_exit`). The count comes
    // down before the wake, so the claim the wake brings finds nothing owed.
    let holds = holds.clone();
    end_each(children, kill, move || {
        holds.child_ended();
        wake();
    });
    Ok(ids.len())
}

/// Stop the jobs `write` names: `stop_and_end` with the app's own queue,
/// registry and count, `jobs-changed` for the windows, `kill` for each
/// child, and the runner's wake. Returns how many jobs that was.
fn stop_jobs(
    app: &AppHandle,
    write: impl FnOnce(&Connection) -> Result<Vec<i64>, DbError>,
) -> Result<usize, DbError> {
    let runner = app.state::<RunnerHandle>();
    let notify = runner.notify.clone();
    stop_and_end(
        &app.state::<Db>().0,
        &app.state::<Running>().0,
        &runner.in_flight,
        write,
        || {
            let _ = app.emit("jobs-changed", ());
        },
        kill,
        move || notify.notify_one(),
    )
}

/// Take every child still registered, for a quit (D221). In one hold of the
/// registry the app is said to be leaving, each child is counted as owed and
/// all are taken. A run about to start its next child registers it and then
/// asks whether it may go on (`register`): either it registered before this
/// and is found here, or it did after, and sees that the app is leaving.
fn take_all<C>(running: &Mutex<std::collections::HashMap<i64, C>>, holds: &Holds) -> Vec<C> {
    let mut registry = running.lock().unwrap();
    holds.leave(registry.len());
    registry.drain().map(|(_, child)| child).collect()
}

/// The whole of a quit, with the app's parts handed in (`before_exit`): every
/// child is taken and ended, and then what is owed is waited for, and what
/// was being started, for `limit` at most. Says whether it all came to an end.
fn end_all<C: Send + 'static>(
    running: &Mutex<std::collections::HashMap<i64, C>>,
    holds: &Arc<Holds>,
    kill: impl Fn(C) + Clone + Send + 'static,
    limit: std::time::Duration,
) -> bool {
    let owed = holds.clone();
    end_each(take_all(running, holds), kill, move || owed.child_ended());
    holds.wait_for_stops(limit)
}

/// The longest an exit waits for the kills it owes, its own and those of a
/// stop before it (D210, D221).
const EXIT_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// On the way out, from the run loop's `Exit` event (D210, D221). Every
/// download still running is ended, all of its processes, and every read, and
/// no other is started; then the process does not end while a kill is owed or
/// a program that was being started is on its way to one, for five seconds at
/// most, and with nothing owed it does not wait at all.
///
/// No row is written. A download the app closed on still says `running`,
/// which is what the next launch puts back in the queue, to carry on from the
/// bytes it has (D26). Left running it would still be writing them.
pub fn before_exit(app: &AppHandle) {
    let (Some(runner), Some(running)) =
        (app.try_state::<RunnerHandle>(), app.try_state::<Running>())
    else {
        return;
    };
    if !end_all(&running.0, &runner.in_flight, kill, EXIT_WAIT) {
        eprintln!("quit with a download's processes still being ended");
    }
}

/// Pause: park the row and stop the child (D117), the row first (D206). The
/// `.part` file stays exactly where it is, which is the whole point —
/// `resume` hands the job back to the runner and `--continue` picks up the
/// bytes (D26).
pub fn pause(app: &AppHandle, id: i64) -> Result<(), DbError> {
    stop_jobs(app, |conn| pause_row(conn, id))?;
    Ok(())
}

/// Park one job's row, and name the job only if that stopped it: one that
/// was neither waiting nor running has no child of its own left to end. What
/// it was waiting for goes off the row (D222): a paused download tries
/// nothing again by itself.
fn pause_row(conn: &Connection, id: i64) -> Result<Vec<i64>, DbError> {
    let parked = conn.execute(
        "UPDATE jobs SET status = 'paused', error = NULL, not_before = NULL, updated_at = ?2
         WHERE id = ?1 AND status IN ('queued', 'running')",
        params![id, db::now()],
    )?;
    Ok(if parked > 0 { vec![id] } else { Vec::new() })
}

/// Resume a paused job where it stopped: its stage is kept, as a retry's is.
pub fn resume(app: &AppHandle, id: i64) -> Result<(), DbError> {
    {
        let db = app.state::<Db>();
        let conn = db.0.lock().unwrap();
        resume_in(&conn, id)?;
    }
    app.state::<RunnerHandle>().notify.notify_one();
    let _ = app.emit("jobs-changed", ());
    Ok(())
}

fn resume_in(conn: &Connection, id: i64) -> Result<usize, DbError> {
    Ok(conn.execute(
        "UPDATE jobs SET status = 'queued', error = NULL, not_before = NULL, updated_at = ?2
         WHERE id = ?1 AND status = 'paused'",
        params![id, db::now()],
    )?)
}

/// Clear finished downloads from the Downloads list, before the five minutes
/// they would otherwise stay. Only a finished one: anything else still has
/// something to do, and its own Cancel or Dismiss. The row is kept, hidden.
pub fn dismiss(app: &AppHandle, ids: &[i64]) -> Result<usize, DbError> {
    let n = {
        let db = app.state::<Db>();
        let conn = db.0.lock().unwrap();
        dismiss_in(&conn, ids)?
    };
    if n > 0 {
        let _ = app.emit("jobs-changed", ());
    }
    Ok(n)
}

fn dismiss_in(conn: &Connection, ids: &[i64]) -> Result<usize, DbError> {
    let mut n = 0;
    for id in ids {
        n += conn.execute(
            "UPDATE jobs SET dismissed = 1 WHERE id = ?1 AND status = 'done' AND dismissed = 0",
            [id],
        )?;
    }
    Ok(n)
}

/// Cancel: drop the row and stop the child (D117), the row first (D206: it
/// used to be the child). A finished job is not cancellable — it already
/// happened. Any `.part` stays on disk; the file name carries the video id,
/// so importing the same video again resumes those bytes rather than
/// orphaning them for good.
pub fn cancel(app: &AppHandle, id: i64) -> Result<(), DbError> {
    stop_jobs(app, |conn| cancel_row(conn, id))?;
    Ok(())
}

/// Drop one job's row, and name the job only if there was one to drop.
fn cancel_row(conn: &Connection, id: i64) -> Result<Vec<i64>, DbError> {
    let dropped = conn.execute("DELETE FROM jobs WHERE id = ?1 AND status != 'done'", [id])?;
    Ok(if dropped > 0 { vec![id] } else { Vec::new() })
}

/// What asking for a download to be audio only did (#162, D138).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AudioOnly {
    pub id: i64,
    /// `switched`, `already_audio`, `finished` (it landed first, as a video),
    /// or `gone` (cancelled, or never there).
    pub outcome: &'static str,
    /// What its video download had already written, named so the space can
    /// be got back by hand. Nothing here deletes them: a `.part` is kept on
    /// purpose (D26), and deleting stays a person's (D83).
    pub leftovers: Vec<Leftover>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Leftover {
    pub path: String,
    pub bytes: u64,
}

/// What `switch_idle` did, and for a job it switched, its video id and the
/// folder it was queued for, to look for what its video download left.
type Idle = (&'static str, Option<(String, Option<String>)>);

/// Change a job that is not running into an audio download. `None` when it
/// is running, which only its run can let go of.
fn switch_idle(conn: &Connection, id: i64) -> Result<Option<Idle>, DbError> {
    let row: Option<(String, bool, Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT status, want_video, video_id, download_root FROM jobs WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0, r.get(2)?, r.get(3)?)),
        )
        .ok();
    let Some((status, want_video, video_id, root)) = row else {
        return Ok(Some(("gone", None)));
    };
    if !want_video {
        return Ok(Some(("already_audio", None)));
    }
    match status.as_str() {
        "done" => return Ok(Some(("finished", None))),
        "running" => return Ok(None),
        _ => {}
    }
    // Stage is kept, as a retry keeps it: the audio path works out what is
    // already on disk for itself (`import_job`), and a finished video there
    // is a source to extract from rather than something to fetch again (D80).
    // The file its video download wrote is forgotten: it is a finished video,
    // which the audio job reads and leaves, and not a source it fetched for
    // the sound, which it clears away (D204, D222).
    let changed = conn.execute(
        "UPDATE jobs SET want_video = 0, want_audio = 1, outtmpl = NULL, updated_at = ?2
         WHERE id = ?1 AND want_video = 1 AND status IN ('queued', 'paused', 'failed')",
        params![id, db::now()],
    )?;
    if changed == 0 {
        // Claimed between the read and the write: it is running now.
        return Ok(None);
    }
    Ok(Some(("switched", video_id.map(|v| (v, root)))))
}

/// What a video download of `video_id` left under `root`: its `.part` files,
/// and the separate video and audio streams yt-dlp writes before it merges
/// them (`Song [id].f137.mp4`). Never the finished video, which the audio
/// download extracts from.
fn leftovers(root: &Path, video_id: &str) -> Vec<Leftover> {
    let marker = format!("[{video_id}]");
    walkdir::WalkDir::new(root)
        .max_depth(4)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file() && !crate::localimport::is_macs_own(e.path()))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let (_, after) = name.split_once(&marker)?;
            let fragment = after
                .strip_prefix(".f")
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
            (fragment || after.ends_with(".part")).then(|| Leftover {
                path: e.path().to_string_lossy().into_owned(),
                bytes: e.metadata().map(|m| m.len()).unwrap_or(0),
            })
        })
        .collect()
}

fn in_flight(app: &AppHandle, id: i64) -> bool {
    app.state::<RunnerHandle>().in_flight.is_busy(id)
}

/// Make a video download an audio one (#162, D138): the way out a storage
/// warning offers. A running download is paused the way Pause pauses it, its
/// run is let finish unwinding and the kill its stop owes return (D210), and
/// then it is switched and resumed, so two runs never write the same `.part`
/// (D117). One that finished first stays a video, and says so.
///
/// One that is not running is switched where it stands, and that asks
/// nothing of the count: paused a moment ago, its run may still be coming
/// back and its tree still being ended. That run took its kind when it was
/// claimed and does not read it again, and the job is not claimed until both
/// are over (`claim`); what is listed as left behind is measured while that
/// tree may still be writing it.
pub async fn make_audio(app: &AppHandle, id: i64) -> Result<AudioOnly, DbError> {
    let first = {
        let db = app.state::<Db>();
        let conn = db.0.lock().unwrap();
        switch_idle(&conn, id)?
    };
    let (outcome, found, resumed) = match first {
        Some((outcome, found)) => (outcome, found, false),
        None => {
            pause(app, id)?;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while in_flight(app, id) && std::time::Instant::now() < deadline {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            if in_flight(app, id) {
                return Err(DbError::Io(
                    "the download is paused, but did not stop in time to switch; press Audio only again"
                        .into(),
                ));
            }
            let second = {
                let db = app.state::<Db>();
                let conn = db.0.lock().unwrap();
                switch_idle(&conn, id)?
            };
            match second {
                Some((outcome, found)) => (outcome, found, outcome == "switched"),
                None => return Err(DbError::Io("the download would not stop".into())),
            }
        }
    };
    let leftovers = match found {
        Some((video_id, root)) => {
            let root = root
                .map(PathBuf::from)
                .or_else(|| pipeline::default_root(app).ok());
            root.map(|r| leftovers(&r, &video_id)).unwrap_or_default()
        }
        None => Vec::new(),
    };
    if resumed {
        resume(app, id)?;
    } else if outcome == "switched" {
        app.state::<RunnerHandle>().notify.notify_one();
        let _ = app.emit("jobs-changed", ());
    }
    Ok(AudioOnly {
        id,
        outcome,
        leftovers,
    })
}

/// What a list-wide action applies to (D117).
#[derive(Clone, Copy)]
pub enum ListAction {
    Pause,
    Resume,
    Cancel,
}

/// The statuses an action can change: everything that has not finished and
/// that it has something to do to.
fn changed_by(action: ListAction) -> &'static str {
    match action {
        ListAction::Pause => "('queued', 'running')",
        ListAction::Resume => "('paused')",
        ListAction::Cancel => "('queued', 'running', 'paused', 'failed')",
    }
}

/// The ids a list-wide action touches: everything of that import that has not
/// finished and that the action can change.
fn list_ids(conn: &Connection, playlist_id: i64, action: ListAction) -> Result<Vec<i64>, DbError> {
    let statuses = changed_by(action);
    let mut st = conn.prepare(&format!(
        "SELECT id FROM jobs WHERE playlist_id = ?1 AND status IN {statuses} ORDER BY id"
    ))?;
    let rows = st.query_map([playlist_id], |r| r.get::<_, i64>(0))?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

/// The downloads a many-at-once stop is for: a playlist import's (D117) or a
/// prep run's (D140).
#[derive(Clone, Copy)]
pub enum Many {
    List(i64),
    Batch(i64),
}

/// Park, or for Cancel drop, every job of a list or a prep run that the
/// action can change, in one statement, and say which they were (D206).
///
/// All of them before any child is stopped. Stopping a running job frees its
/// slot, and the runner fills a free slot with the oldest job still `queued`,
/// which was the next one of the very list being paused: stopped one at a
/// time, every queued job was started in order to be stopped. Written at
/// once, there is none left for the runner to take.
fn stop_rows(conn: &Connection, of: Many, action: ListAction) -> Result<Vec<i64>, DbError> {
    let (column, key) = match of {
        Many::List(id) => ("playlist_id", id),
        Many::Batch(id) => ("batch_id", id),
    };
    let these = format!("{column} = ?1 AND status IN {}", changed_by(action));
    let returning = |sql: String, values: &[&dyn rusqlite::ToSql]| {
        let mut st = conn.prepare(&sql)?;
        let rows = st.query_map(values, |r| r.get::<_, i64>(0))?;
        rows.collect::<Result<Vec<i64>, _>>()
    };
    let mut ids = match action {
        ListAction::Pause => returning(
            format!(
                "UPDATE jobs SET status = 'paused', error = NULL, not_before = NULL,
                                 updated_at = ?2 WHERE {these} RETURNING id"
            ),
            params![key, db::now()],
        )?,
        ListAction::Cancel => returning(
            format!("DELETE FROM jobs WHERE {these} RETURNING id"),
            params![key],
        )?,
        // A resume stops nothing.
        ListAction::Resume => Vec::new(),
    };
    ids.sort_unstable();
    Ok(ids)
}

/// Pause or cancel every unfinished download of a list or a prep run: the
/// rows first, all at once, and then the children of the ones that were
/// running (D206). Returns how many jobs it changed.
pub fn stop_many(app: &AppHandle, of: Many, action: ListAction) -> Result<usize, DbError> {
    stop_jobs(app, |conn| stop_rows(conn, of, action))
}

/// Pause, resume or cancel every unfinished job of one playlist import in one
/// press (D117). A 40-video list is 40 rows, and a Pause button that flickers
/// past while each one runs is not a way to stop an import. Returns how many
/// jobs it changed.
pub fn apply_to_list(
    app: &AppHandle,
    playlist_id: i64,
    action: ListAction,
) -> Result<usize, DbError> {
    if !matches!(action, ListAction::Resume) {
        return stop_many(app, Many::List(playlist_id), action);
    }
    let ids = {
        let db = app.state::<Db>();
        let conn = db.0.lock().unwrap();
        list_ids(&conn, playlist_id, action)?
    };
    for id in &ids {
        resume(app, *id)?;
    }
    Ok(ids.len())
}

/// Land a finished download: its track in the library, the track in the list
/// the job was queued for, and the job done. All three, or none (D206).
///
/// None when the job was stopped in its last moment, after its last child
/// had gone, when there was nothing to kill: a paused or cancelled job is
/// not recorded by its run, not filed in its list, and not marked done. Its
/// file stays where it is, as a `.part` does. A paused job's row keeps the
/// folder watch off that file (`watch::unfinished_ids`), and a Resume finds
/// it finished (D26). A cancelled job has no row, so the watch takes the
/// file into the library at its next look, as it would one a person put
/// there (D137), in no list: Cancel deletes nothing (D83, D204). The caller
/// holds the lock from the question to the last write, so no stop lands
/// between them. Returns the track's id when it landed.
fn land(
    conn: &Connection,
    job: &Job,
    default_root: Option<&Path>,
    track: &pipeline::Track,
) -> Option<i64> {
    if !holds(conn, job.id) {
        return None;
    }
    match record_media(conn, default_root, job.id, track) {
        Err(e) => {
            let _ = fail(conn, job.id, &format!("downloaded, but not recorded: {e}"));
            None
        }
        Ok(media_id) => {
            // The list this job was queued for (#137). A track that lands
            // twice is added once: `playlist::add` is the same call the
            // library's own button makes.
            if let Some(pid) = job.playlist_id {
                if let Err(e) = crate::playlist::add(conn, pid, media_id) {
                    eprintln!("job {}: downloaded, but not filed: {e}", job.id);
                }
            }
            let _ = finish(conn, job.id);
            Some(media_id)
        }
    }
}

/// Record a finished download in the library: on the track it was asked for
/// from, when it was asked for from one (D220), and else on the row its path
/// has or a new one.
///
/// A row that is there keeps its fingerprint and its mark when the job only
/// found the file, so that the check at the landing can still say that its
/// bytes have changed. Of a file the job made, both were another one's (D228).
pub(crate) fn record_media(
    conn: &Connection,
    default_root: Option<&Path>,
    job_id: i64,
    track: &pipeline::Track,
) -> Result<i64, DbError> {
    // The folder it landed in (#154): the app's own is "Default", a chosen one
    // is named after itself.
    let root = std::path::PathBuf::from(&track.root);
    let is_default = default_root.is_some_and(|d| d == root);
    let label = if is_default {
        "Default".to_string()
    } else {
        root.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Downloads".to_string())
    };
    let root_id = db::ensure_root(conn, &label, &root.to_string_lossy())?;

    // D28: store the path relative to its root so a drive returning under a
    // different letter doesn't orphan every row.
    let relpath = std::path::Path::new(&track.path)
        .strip_prefix(&root)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| track.path.clone());

    if let Some(id) = crate::again::land(conn, job_id, root_id, &relpath, track)? {
        return Ok(id);
    }

    conn.execute(
        "INSERT INTO media (root_id, relpath, kind, title, uploader, duration_s,
                            container, filesize, added_at)
         VALUES (?1, ?2, ?8, ?3, ?4, ?5, ?9, ?6, ?7)
         ON CONFLICT(root_id, relpath) DO UPDATE SET
            title = excluded.title, uploader = excluded.uploader,
            duration_s = excluded.duration_s, filesize = excluded.filesize,
            sha256 = iif(?10, NULL, sha256),
            verified_at = iif(?10, NULL, verified_at),
            integrity = iif(?10, NULL, integrity),
            integrity_note = iif(?10, NULL, integrity_note)",
        params![
            root_id,
            relpath,
            track.title,
            track.uploader,
            track.duration_s,
            track.filesize as i64,
            db::now(),
            track.kind,
            std::path::Path::new(&track.path)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("mp3"),
            track.made_here,
        ],
    )?;
    // Read back rather than trusting `last_insert_rowid`: the statement above
    // is an upsert, and on the update path that id belongs to another row.
    let id = conn.query_row(
        "SELECT id FROM media WHERE root_id = ?1 AND relpath = ?2",
        params![root_id, relpath],
        |r| r.get::<_, i64>(0),
    )?;
    Ok(id)
}

/// Run one job to completion. Errors are recorded, never propagated — a failed
/// job must not take the runner down with it.
async fn run_one(app: AppHandle, job: Job) {
    let _ = app.emit("jobs-changed", ());

    let root = match job.download_root.as_deref() {
        Some(r) => std::path::PathBuf::from(r),
        None => match pipeline::default_root(&app) {
            Ok(r) => r,
            Err(e) => {
                let db = app.state::<Db>();
                let conn = db.0.lock().unwrap();
                let _ = fail(&conn, job.id, &e.to_string());
                let _ = app.emit("jobs-changed", ());
                return;
            }
        },
    };
    let result = pipeline::import_job(&app, &job.url, job.id, job.want_video, &root).await;

    let db = app.state::<Db>();
    match result {
        Ok(track) => {
            app.state::<RunnerHandle>().network.was_there(db::now());
            let default_root = pipeline::default_root(&app).ok();
            if let Err(e) = drives::drop_wrong_mark(&db, &track.root) {
                eprintln!("job {}: couldn't check its folder's drive: {e}", job.id);
            }
            let landed = {
                let conn = db.0.lock().unwrap();
                land(&conn, &job, default_root.as_deref(), &track)
            };
            if let Some(media_id) = landed {
                // A row that was waiting for this file has said it had none
                // (D220). It has one now, and a film is minutes to
                // fingerprint.
                if job.replaces.is_some() {
                    let _ = app.emit("library-changed", ());
                }
                // Fingerprinted as it lands, and checked against the
                // length the site said (#164, D142). Off the async
                // runtime: a film is gigabytes to read.
                let (app2, path, seconds) = (app.clone(), track.path.clone(), track.duration_s);
                let _ = tauri::async_runtime::spawn_blocking(move || {
                    crate::integrity::at_import(
                        &app2,
                        media_id,
                        std::path::Path::new(&path),
                        seconds,
                    );
                })
                .await;
            }
            let _ = app.emit("library-changed", ());
            // Its folder may have just become a root (D136): watch it (#111).
            crate::watch::nudge(&app);
        }
        Err(e) => {
            let conn = db.0.lock().unwrap();
            let _ = came_to_nothing(&conn, &app.state::<RunnerHandle>(), job.id, &e);
        }
    }
    let_go(&app.state::<Running>().0, job.id);
    let _ = app.emit("jobs-changed", ());
}

/// Ask the folders the queue is for whether they are there, with the database
/// let go and off the async threads: a folder on a server that has gone can
/// take longer to answer than the runner waits (D218). By path, and only the
/// ones that answered.
async fn ask_the_folders(
    app: &AppHandle,
    asking: &Arc<Asking<()>>,
    default_root: &Path,
) -> HashMap<String, bool> {
    let folders = {
        let db = app.state::<Db>();
        let conn = db.0.lock().unwrap();
        folders_queued(&conn, default_root).unwrap_or_default()
    };
    if folders.is_empty() {
        return HashMap::new();
    }
    let (app, asking) = (app.clone(), asking.clone());
    tauri::async_runtime::spawn_blocking(move || {
        drives::check_all(&app, &asking, folders, |_, _| ())
            .into_iter()
            .map(|(k, there, ())| (k.path, there))
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// What a folder says to a download that wants to start in it: what it
/// answered in the round just asked, or that it is out, when that is the last
/// that was heard of it. One that was there and is slow to say so again may
/// be going, and has not said; nor has one still to answer for the first time
/// since the launch.
fn said(round: &HashMap<String, bool>, presence: &Presence, dir: &Path) -> Option<bool> {
    let dir = dir.to_string_lossy();
    let answered = round.get(&*dir).copied();
    answered.or_else(|| presence.out(&dir).then_some(false))
}

/// A run that has started, for the runner's count of them. Dropped when the
/// run is over, by a panic too, or its slot would be taken and the computer
/// kept awake (D264) until the app is closed.
struct Slot {
    id: i64,
    active: Arc<AtomicUsize>,
    in_flight: Arc<Holds>,
    notify: Arc<Notify>,
    awake: Option<Arc<dyn Send + Sync>>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.in_flight.run_returns(self.id);
        self.active.fetch_sub(1, Ordering::SeqCst);
        self.awake = None; // before the loop looks who has one
        self.notify.notify_one(); // a slot freed
    }
}

/// The runner loop. One task, spawning up to `concurrency` jobs at a time.
pub fn spawn_runner(app: AppHandle) {
    let handle = app.state::<RunnerHandle>();
    let notify = handle.notify.clone();
    let active = handle.active.clone();
    let in_flight = handle.in_flight.clone();
    let asking = Arc::new(Asking::default());

    tauri::async_runtime::spawn(async move {
        // What keeps an idle computer awake (D264). Each run has a hold of
        // it and the loop has one, which it lets go of only when no run has
        // and none is about to start: in the moment between two, a Mac long
        // left alone would go to sleep.
        let mut awake: Option<Arc<dyn Send + Sync>> = None;
        loop {
            let limit = {
                let db = app.state::<Db>();
                let conn = db.0.lock().unwrap();
                db::concurrency(&conn)
            };

            if active.load(Ordering::SeqCst) >= limit {
                notify.notified().await;
                continue;
            }

            let default_root = pipeline::default_root(&app).ok();
            let there = match &default_root {
                Some(d) => ask_the_folders(&app, &asking, d).await,
                None => HashMap::new(),
            };
            let claimed = {
                let db = app.state::<Db>();
                let conn = db.0.lock().unwrap();
                match &default_root {
                    Some(d) => {
                        let presence = app.state::<Presence>();
                        let present = |dir: &Path| said(&there, &presence, dir);
                        claim(&conn, d, &in_flight, &present).unwrap_or(Claim::Empty)
                    }
                    None => Claim::Empty,
                }
            };

            let runs = awake.as_ref().is_some_and(|a| Arc::strong_count(a) > 1);
            if awake.is_some() && !runs && !matches!(claimed, Claim::Job(_)) {
                let db = app.state::<Db>();
                let conn = db.0.lock().unwrap();
                let network = &app.state::<RunnerHandle>().network;
                if !worth_staying_awake(&conn, network, db::now()) {
                    awake = None;
                }
            }

            match claimed {
                Claim::Waiting => {
                    let _ = app.emit("jobs-changed", ());
                    // A drive coming back is not an event anything sends, so
                    // look again every so often, and at once when a person
                    // picks another folder or queues something.
                    tokio::select! {
                        _ = notify.notified() => {}
                        _ = tokio::time::sleep(std::time::Duration::from_secs(10)) => {}
                    }
                }
                Claim::Job(job) => {
                    let job = *job;
                    active.fetch_add(1, Ordering::SeqCst);
                    in_flight.run_starts(job.id);
                    if awake.is_none() {
                        awake = crate::platform::platform()
                            .keep_awake("Downloading")
                            .map(Arc::from);
                    }
                    let slot = Slot {
                        id: job.id,
                        active: active.clone(),
                        in_flight: in_flight.clone(),
                        notify: notify.clone(),
                        awake: awake.clone(),
                    };
                    let app2 = app.clone();
                    tauri::async_runtime::spawn(async move {
                        let _slot = slot;
                        run_one(app2, job).await;
                    });
                }
                Claim::Empty => {
                    // Nothing queued. Wake on enqueue, or poll slowly as a
                    // backstop so a missed notification can't wedge the queue.
                    tokio::select! {
                        _ = notify.notified() => {}
                        _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {}
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    fn job(conn: &Connection, id: i64, status: &str, want_video: bool, video_id: Option<&str>) {
        conn.execute(
            "INSERT INTO jobs (id, url, want_video, want_audio, status, stage, video_id, created_at, updated_at)
             VALUES (?1, 'https://youtu.be/x', ?2, ?3, ?4, 'download', ?5, 0, 0)",
            params![id, want_video as i64, !want_video as i64, status, video_id],
        )
        .unwrap();
    }

    /// A claim with every folder asked, as the runner asks them just before.
    fn claim_next(
        conn: &Connection,
        default_root: &Path,
        busy: &HashSet<i64>,
    ) -> Result<Claim, DbError> {
        super::claim_next(conn, default_root, busy, &|p| Some(p.is_dir()))
    }

    fn claim(conn: &Connection, default_root: &Path, holds: &Holds) -> Result<Claim, DbError> {
        super::claim(conn, default_root, holds, &|p| Some(p.is_dir()))
    }

    /// No run in flight, which is what a claim sees in every test but the
    /// one about a run that has not returned.
    fn idle() -> HashSet<i64> {
        HashSet::new()
    }

    /// D141: a download that lost its connection waits out its minute in the
    /// queue, is not claimed before then, and is claimed after.
    #[test]
    fn a_download_without_a_connection_waits_its_minute_and_then_goes() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::schema_for_tests()).unwrap();
        let here = std::env::temp_dir();
        conn.execute(
            "INSERT INTO jobs (id, url, status, stage, created_at, updated_at, download_root)
             VALUES (1, 'https://youtu.be/x', 'running', 'download', 0, 0, ?1)",
            [here.to_string_lossy()],
        )
        .unwrap();
        hold_offline(&conn, 1, 1).unwrap();
        let (status, error): (String, String) = conn
            .query_row("SELECT status, error FROM jobs WHERE id = 1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((status.as_str(), error.as_str()), ("queued", OFFLINE_WAIT));
        assert!(matches!(
            claim_next(&conn, &here, &idle()).unwrap(),
            Claim::Waiting
        ));

        conn.execute(
            "UPDATE jobs SET not_before = ?1 WHERE id = 1",
            [db::now() - 1],
        )
        .unwrap();
        match claim_next(&conn, &here, &idle()).unwrap() {
            Claim::Job(j) => assert_eq!((j.id, j.error), (1, None)),
            _ => panic!("the wait was over, and it was not claimed"),
        }
    }

    /// A queue of `waiting` downloads in `here`, numbered from 1, behind two
    /// that are running, 1001 and 1002: what a storm finds.
    fn storm(waiting: i64, here: &Path) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::schema_for_tests()).unwrap();
        let rows = (1..=waiting)
            .map(|id| (id, "queued"))
            .chain([(1001, "running"), (1002, "running")]);
        for (id, status) in rows {
            conn.execute(
                "INSERT INTO jobs (id, url, status, stage, created_at, updated_at, download_root)
                 VALUES (?1, 'https://youtu.be/' || ?1, ?2, 'probe', ?1, ?1, ?3)",
                params![id, status, here.to_string_lossy()],
            )
            .unwrap();
        }
        conn
    }

    /// So many seconds go by: everything the queue and its record of the
    /// network hold a time for is that much longer ago.
    fn pass(conn: &Connection, network: &Network, secs: i64) {
        conn.execute(
            "UPDATE jobs SET not_before = not_before - ?1, updated_at = updated_at - ?1",
            [secs],
        )
        .unwrap();
        let mut seen = network.0.lock().unwrap();
        for then in seen.answers.values_mut() {
            *then -= secs;
        }
        for then in seen.unmatched.values_mut() {
            *then -= secs;
        }
        seen.there -= secs;
    }

    /// The queue's minute goes by.
    fn a_minute_later(conn: &Connection, network: &Network) {
        pass(conn, network, OFFLINE_RETRY_SECS + 1);
    }

    /// How long a row that waits was told to, in minutes.
    fn minutes_held(conn: &Connection, id: i64) -> i64 {
        conn.query_row(
            "SELECT (not_before - updated_at) / 60 FROM jobs WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .unwrap()
    }

    /// A queue of `waiting` downloads and none running.
    fn queue_of(waiting: i64, here: &Path) -> Connection {
        let conn = storm(waiting, here);
        conn.execute("DELETE FROM jobs WHERE id > 1000", [])
            .unwrap();
        conn
    }

    /// A run that panics gives its slot back all the same, wakes the runner,
    /// and lets go of what kept the computer awake.
    #[tokio::test]
    async fn a_run_that_panics_gives_its_slot_back() {
        let runner = RunnerHandle::default();
        let awake: Arc<dyn Send + Sync> = Arc::new(());
        runner.active.fetch_add(1, Ordering::SeqCst);
        runner.in_flight.run_starts(7);
        let slot = Slot {
            id: 7,
            active: runner.active.clone(),
            in_flight: runner.in_flight.clone(),
            notify: runner.notify.clone(),
            awake: Some(awake.clone()),
        };
        let run = tokio::spawn(async move {
            let _slot = slot;
            panic!("on purpose, for a test");
        });
        assert!(run.await.is_err());
        assert_eq!(runner.active.load(Ordering::SeqCst), 0);
        assert_eq!(runner.in_flight.busy(), Some(HashSet::new()));
        assert_eq!(Arc::strong_count(&awake), 1);
        let told = std::time::Duration::from_secs(5);
        tokio::time::timeout(told, runner.notify.notified())
            .await
            .expect("the runner was not told");
    }

    /// D264: a queue that waits for a connection keeps the computer awake for
    /// half an hour from when there last was one, and no failed try makes
    /// that longer. One that waits for its folder keeps nothing awake, and
    /// nor does one that never had a connection, or an empty one.
    #[test]
    fn a_short_loss_of_the_connection_does_not_let_the_computer_sleep() {
        let here = std::env::temp_dir();
        let conn = queue_of(20, &here);
        let runner = RunnerHandle::default();
        let awake = || worth_staying_awake(&conn, &runner.network, db::now());
        let none = |_| false;
        assert!(turn(&conn, &runner, &here, none).is_some());
        assert!(!awake(), "there was none since the app opened");
        runner.network.answered(None, db::now());
        for minute in 0..29 {
            assert!(awake(), "after {minute} minutes");
            pass(&conn, &runner.network, 60);
            turn(&conn, &runner, &here, none);
        }
        pass(&conn, &runner.network, 61);
        assert!(!awake(), "half an hour is over");
        runner.network.was_there(db::now());
        assert!(awake(), "it was back, and went again");
        conn.execute("UPDATE jobs SET not_before = NULL, error = NULL", [])
            .unwrap();
        assert!(awake(), "their folder has not said yet");
        conn.execute("UPDATE jobs SET error = ?1", [waiting_for(&here)])
            .unwrap();
        assert!(!awake(), "their folder is not there");
        conn.execute("UPDATE jobs SET error = NULL", []).unwrap();
        runner.network.was_there(db::now() + 86_400);
        assert!(!awake(), "the clock was set back a day");
        runner.network.was_there(db::now());
        conn.execute("DELETE FROM jobs", []).unwrap();
        assert!(!awake(), "nothing waits");
    }

    /// Every job the runner would start now, one after another.
    fn claimed_now(conn: &Connection, here: &Path) -> Vec<i64> {
        let mut ids = Vec::new();
        while let Claim::Job(j) = claim_next(conn, here, &idle()).unwrap() {
            ids.push(j.id);
        }
        ids
    }

    /// How many rows say they wait for a connection.
    fn waiting_offline(conn: &Connection) -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM jobs
             WHERE status = 'queued' AND not_before IS NOT NULL AND error = ?1",
            [OFFLINE_WAIT],
            |r| r.get(0),
        )
        .unwrap()
    }

    /// D222: when the connection goes, the queue rests, all of it, and one
    /// download a minute tests it, however long the queue is and however
    /// many may run at once. Two that lose it together make one rest. Each
    /// minute's test is another download, so one bad link does not test for
    /// everybody.
    #[test]
    fn when_the_connection_goes_the_queue_rests_and_one_a_minute_tests_it() {
        let here = std::env::temp_dir();
        let conn = storm(200, &here);
        let net = Network::default();
        hold_offline(&conn, 1001, 1).unwrap();
        assert_eq!(waiting_offline(&conn), 201, "the queue did not rest");
        hold_offline(&conn, 1002, 2).unwrap();
        assert_eq!(waiting_offline(&conn), 202);
        assert!(claimed_now(&conn, &here).is_empty(), "it did not rest");

        let mut tried = Vec::new();
        for n in 0..5 {
            a_minute_later(&conn, &net);
            // Every slot the runner has asks, and one gets a job.
            let started = claimed_now(&conn, &here);
            assert_eq!(started.len(), 1, "one test a minute");
            hold_offline(&conn, started[0], 3 + n).unwrap();
            assert!(claimed_now(&conn, &here).is_empty());
            tried.extend(started);
        }
        assert_eq!(tried, [1, 2, 3, 4, 5], "the same link tested again");
        assert_eq!(waiting_offline(&conn), 202);
    }

    /// D222: one answer is the connection back, and the rest of the queue
    /// goes on at once, oldest first, with nothing left on it about a
    /// connection.
    #[test]
    fn one_answer_sends_the_whole_queue_on() {
        let here = std::env::temp_dir();
        let conn = storm(5, &here);
        let runner = RunnerHandle::default();
        hold_offline(&conn, 1001, 1).unwrap();
        a_minute_later(&conn, &runner.network);
        assert_eq!(claimed_now(&conn, &here), [1]);
        assert_eq!(lift(&conn).unwrap(), 5);
        assert_eq!(waiting_offline(&conn), 0);
        assert_eq!(claimed_now(&conn, &here), [2, 3, 4, 5, 1001]);

        // A test that is refused was answered too: the link failed, and the
        // queue goes on.
        let conn = storm(3, &here);
        hold_offline(&conn, 1001, 1).unwrap();
        a_minute_later(&conn, &runner.network);
        assert_eq!(claimed_now(&conn, &here), [1]);
        let gone = said("ERROR: [youtube] abc: Video unavailable");
        came_to_nothing(&conn, &runner, 1, &gone).unwrap();
        assert_eq!(status(&conn, 1).as_deref(), Some("failed"));
        assert_eq!(claimed_now(&conn, &here), [2, 3, 1001]);

        // One that a person stopped was not: its yt-dlp was ended, and had
        // nothing to say. The others go on resting.
        let conn = storm(3, &here);
        hold_offline(&conn, 1001, 1).unwrap();
        a_minute_later(&conn, &runner.network);
        assert_eq!(claimed_now(&conn, &here), [1]);
        pause_row(&conn, 1).unwrap();
        came_to_nothing(&conn, &runner, 1, &said("(no output)")).unwrap();
        assert_eq!(status(&conn, 1).as_deref(), Some("paused"));
        assert!(
            claimed_now(&conn, &here).is_empty(),
            "a Pause was an answer"
        );
        assert_eq!(waiting_offline(&conn), 3);
    }

    /// D222: the downloads take turns to test the connection by when each was
    /// last tried, not by how often it ever was. A link whose site is gone,
    /// pasted beside downloads that had waited out a night, was the least
    /// tried for as long as that night had been.
    #[test]
    fn a_new_link_does_not_test_for_those_that_waited_all_night() {
        let here = std::env::temp_dir();
        let conn = queue_of(6, &here);
        let runner = RunnerHandle::default();
        conn.execute("UPDATE jobs SET attempts = 100 WHERE id < 6", [])
            .unwrap();
        let none = |_| false;
        assert_eq!(turn(&conn, &runner, &here, none), Some(1));
        // Tried at once, as a link that was just pasted is.
        retry_in(&conn, 6).unwrap();
        assert_eq!(turn(&conn, &runner, &here, none), Some(6));
        for id in [2, 3, 4, 5, 1, 6, 2] {
            a_minute_later(&conn, &runner.network);
            assert_eq!(turn(&conn, &runner, &here, none), Some(id));
        }
    }

    /// D222: a paused download tries nothing again by itself, and does not
    /// say that it does, whatever it was waiting for when it was paused.
    #[test]
    fn a_paused_download_does_not_say_it_tries_again() {
        let here = std::env::temp_dir();
        let conn = storm(3, &here);
        conn.execute(
            "INSERT INTO playlists (id, name, created_at, position) VALUES (7, 'list', 0, 0)",
            [],
        )
        .unwrap();
        conn.execute("UPDATE jobs SET playlist_id = 7 WHERE id IN (2, 3)", [])
            .unwrap();
        hold_offline(&conn, 1001, 1).unwrap();
        pause_row(&conn, 1).unwrap();
        stop_rows(&conn, Many::List(7), ListAction::Pause).unwrap();
        for id in [1, 2, 3] {
            assert_eq!(status(&conn, id).as_deref(), Some("paused"));
            assert_eq!(words(&conn, id), "", "job {id}");
        }
        let held: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE status = 'paused' AND not_before IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(held, 0);
    }

    /// D222: a person's own Retry, and a link they queue, are tried at once
    /// while the queue rests, and the others go on resting.
    #[test]
    fn a_persons_own_try_does_not_wait_for_the_rest() {
        let here = std::env::temp_dir();
        let conn = storm(5, &here);
        hold_offline(&conn, 1001, 1).unwrap();
        assert!(claimed_now(&conn, &here).is_empty());
        assert_eq!(retry_in(&conn, 4).unwrap(), 1);
        assert_eq!(claimed_now(&conn, &here), [4]);
        conn.execute(
            "INSERT INTO jobs (id, url, status, stage, created_at, updated_at, download_root)
             VALUES (6, 'https://youtu.be/6', 'queued', 'probe', 6, 6, ?1)",
            [here.to_string_lossy()],
        )
        .unwrap();
        assert_eq!(claimed_now(&conn, &here), [6]);
        assert_eq!(waiting_offline(&conn), 5);
    }

    /// D136, D222: a download whose folder is not there says that, and goes
    /// on saying it, while the queue rests for want of a connection. It does
    /// not test the connection either.
    #[test]
    fn a_rest_leaves_a_download_that_waits_for_its_folder_alone() {
        let here = std::env::temp_dir();
        let conn = storm(3, &here);
        let net = Network::default();
        let gone = here.join("hp-222-no-such-drive");
        conn.execute(
            "UPDATE jobs SET download_root = ?1 WHERE id = 1",
            [gone.to_string_lossy()],
        )
        .unwrap();
        hold_offline(&conn, 1001, 1).unwrap();
        a_minute_later(&conn, &net);
        assert_eq!(claimed_now(&conn, &here), [2]);
        assert!(words(&conn, 1).starts_with("Waiting for the download folder"));
        // Half a minute goes by before yt-dlp gives up.
        conn.execute("UPDATE jobs SET not_before = not_before - 30", [])
            .unwrap();
        hold_offline(&conn, 2, 2).unwrap();
        assert!(words(&conn, 1).starts_with("Waiting for the download folder"));
        assert_eq!(words(&conn, 3), OFFLINE_WAIT);
        a_minute_later(&conn, &net);
        assert_eq!(claimed_now(&conn, &here), [3]);
    }

    /// What a row says is the matter with it.
    fn words(conn: &Connection, id: i64) -> String {
        conn.query_row(
            "SELECT IFNULL(error, '') FROM jobs WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .unwrap()
    }

    fn said(tail: &str) -> pipeline::PipelineError {
        pipeline::PipelineError::YtDlp {
            code: 1,
            tail: tail.into(),
            cookies: pipeline::Jar::None,
        }
    }

    /// What yt-dlp says of a name that does not resolve, whether the name is
    /// gone or the connection is.
    fn unresolved() -> pipeline::PipelineError {
        said("ERROR: [generic] Unable to download webpage: Failed to resolve 'gone.example' ([Errno 11001] getaddrinfo failed) (caused by TransportError(...))")
    }

    /// The runner's turn: start the job that is due, and let `answers` say
    /// whether its site is there. Returns the job that ran.
    fn turn(
        conn: &Connection,
        runner: &RunnerHandle,
        here: &Path,
        answers: impl Fn(i64) -> bool,
    ) -> Option<i64> {
        let Claim::Job(j) = claim_next(conn, here, &idle()).unwrap() else {
            return None;
        };
        if answers(j.id) {
            runner.network.answered(Some(j.id), db::now());
            lift(conn).unwrap();
            finish(conn, j.id).unwrap();
        } else {
            came_to_nothing(conn, runner, j.id, &unresolved()).unwrap();
        }
        Some(j.id)
    }

    /// D222: a link whose site is gone, among links that are not, is failed,
    /// in yt-dlp's words, once others have been answered and it has not,
    /// three times in a row; and the others do not wait for it.
    #[test]
    fn a_link_whose_site_is_gone_is_failed_when_the_others_get_through() {
        let here = std::env::temp_dir();
        let conn = queue_of(7, &here);
        let runner = RunnerHandle::default();
        let up = |id: i64| id != 1;
        // The oldest is the dead one. Nothing has answered yet, so it may
        // well be the connection: the queue rests.
        assert_eq!(turn(&conn, &runner, &here, up), Some(1));
        assert_eq!(words(&conn, 1), OFFLINE_WAIT);
        assert_eq!(turn(&conn, &runner, &here, up), None);
        a_minute_later(&conn, &runner.network);
        // The test is another link, and it is answered.
        assert_eq!(turn(&conn, &runner, &here, up), Some(2));
        // Tried again beside it: it waits by itself, and the next answer
        // does not hurry it.
        assert_eq!(turn(&conn, &runner, &here, up), Some(1));
        assert_eq!(words(&conn, 1), SITE_SILENT);
        assert_eq!(turn(&conn, &runner, &here, up), Some(3));
        assert_eq!(turn(&conn, &runner, &here, up), Some(4));
        // Its minute goes by, and another starts just before it is over;
        // twice.
        for other in [5, 6] {
            assert_eq!(status(&conn, 1).as_deref(), Some("queued"));
            pass(&conn, &runner.network, 55);
            assert_eq!(turn(&conn, &runner, &here, up), Some(other));
            pass(&conn, &runner.network, 6);
            assert_eq!(turn(&conn, &runner, &here, up), Some(1));
        }
        assert_eq!(status(&conn, 1).as_deref(), Some("failed"));
        assert!(
            words(&conn, 1).contains("Failed to resolve 'gone.example'"),
            "not in yt-dlp's words: {}",
            words(&conn, 1)
        );
        assert!(!words(&conn, 1).contains("no connection to the internet"));
        assert_eq!(turn(&conn, &runner, &here, up), Some(7));

        // A person's Retry starts it over.
        assert_eq!(retry_in(&conn, 1).unwrap(), 1);
        assert_eq!(turn(&conn, &runner, &here, up), Some(1));
        assert_eq!(status(&conn, 1).as_deref(), Some("queued"));
    }

    /// D222: one that gets no answer while another's bytes come in waits by
    /// itself, and holds nobody up. With no bytes coming in it may be the
    /// connection, and the queue rests; and so it does when a second one gets
    /// none right after it, bytes or no bytes.
    #[test]
    fn a_download_waits_by_itself_only_while_anothers_bytes_come_in() {
        let here = std::env::temp_dir();
        let beside = |stage: &str, bytes: i64, ago: i64| {
            let conn = storm(3, &here);
            conn.execute("DELETE FROM jobs WHERE id = 1002", [])
                .unwrap();
            conn.execute(
                "UPDATE jobs SET stage = ?1, bytes_done = ?2, updated_at = ?3 WHERE id = 1001",
                params![stage, bytes, db::now() - ago],
            )
            .unwrap();
            let runner = RunnerHandle::default();
            assert_eq!(turn(&conn, &runner, &here, |_| false), Some(1));
            (conn, runner)
        };
        for (stage, bytes, ago) in [
            ("probe", 0, 0),
            ("download", 0, 0),
            ("extract", 0, 0),
            ("download", 4096, 30),
        ] {
            let (conn, _) = beside(stage, bytes, ago);
            assert_eq!(words(&conn, 1), OFFLINE_WAIT, "{stage} {bytes} {ago}");
            assert!(claimed_now(&conn, &here).is_empty());
        }

        let (conn, runner) = beside("download", 4096, 0);
        assert_eq!(words(&conn, 1), SITE_SILENT);
        assert_eq!(waiting_offline(&conn), 0);
        // The next one does not either, and that is two.
        pass(&conn, &runner.network, 30);
        assert_eq!(turn(&conn, &runner, &here, |_| false), Some(2));
        assert_eq!(words(&conn, 2), OFFLINE_FEW);
        assert_eq!(words(&conn, 3), OFFLINE_WAIT);
        assert!(claimed_now(&conn, &here).is_empty());
        // The answer that ends the rest is not the first one's.
        lift(&conn).unwrap();
        assert_eq!(claimed_now(&conn, &here), [2, 3]);
        assert_eq!(words(&conn, 1), SITE_SILENT);

        // By itself all along, beside a film: tried less and less often.
        let (conn, runner) = beside("download", 4096, 0);
        conn.execute("DELETE FROM jobs WHERE id IN (2, 3)", [])
            .unwrap();
        let mut waits = vec![minutes_held(&conn, 1)];
        for _ in 0..5 {
            pass(&conn, &runner.network, LONGEST_WAIT * 60 + 1);
            conn.execute(
                "UPDATE jobs SET updated_at = ?1 WHERE id = 1001",
                [db::now()],
            )
            .unwrap();
            assert_eq!(turn(&conn, &runner, &here, |_| false), Some(1));
            waits.push(minutes_held(&conn, 1));
        }
        assert_eq!(waits, [1, 2, 3, 4, 5, 5]);
        assert_eq!(words(&conn, 1), SITE_SILENT);
    }

    /// The run's probe is answered and its download gets nothing at all: the
    /// connection went between the two, or the files are on another host.
    fn answered_and_no_bytes(conn: &Connection, runner: &RunnerHandle, id: i64) {
        runner.network.answered(Some(id), db::now());
        lift(conn).unwrap();
        came_to_nothing(conn, runner, id, &unresolved()).unwrap();
    }

    /// D222: the answer a download's own probe had is not another download
    /// getting through. Taken for one, it failed a good download for good
    /// when the connection came and went, one alone in the queue included,
    /// and a whole queue whose pages answered when its files did not.
    #[test]
    fn a_downloads_own_answer_is_not_held_against_it() {
        let here = std::env::temp_dir();
        let conn = queue_of(1, &here);
        let runner = RunnerHandle::default();
        for n in 0..10 {
            assert_eq!(claimed_now(&conn, &here), [1], "try {n}");
            answered_and_no_bytes(&conn, &runner, 1);
            assert_eq!(status(&conn, 1).as_deref(), Some("queued"), "try {n}");
            assert_eq!(
                (words(&conn, 1).as_str(), minutes_held(&conn, 1)),
                (OFFLINE_WAIT, 1)
            );
            // Pressed again at once, twice, and the connection is still gone.
            for _ in 0..2 {
                retry_in(&conn, 1).unwrap();
                turn(&conn, &runner, &here, |_| false).expect("a Retry");
                assert_eq!(status(&conn, 1).as_deref(), Some("queued"), "try {n}");
            }
            pass(&conn, &runner.network, LONGEST_WAIT * 60 + 1);
        }

        let conn = queue_of(40, &here);
        let runner = RunnerHandle::default();
        for _ in 0..200 {
            let mut started = 0;
            while let Claim::Job(j) = claim_next(&conn, &here, &idle()).unwrap() {
                answered_and_no_bytes(&conn, &runner, j.id);
                started += 1;
            }
            assert_eq!(started, 1, "the queue did not rest");
            a_minute_later(&conn, &runner.network);
        }
        assert_eq!(waiting_offline(&conn), 40, "a download was failed");
    }

    /// D222: three times in a row is since the download's own site last
    /// answered.
    #[test]
    fn its_own_answer_starts_the_count_again() {
        let net = Network::default();
        let mut now = 0;
        let mut miss = |own: bool| {
            now += 100;
            net.answered(Some(1), now);
            if own {
                net.answered(Some(7), now);
            }
            net.no_answer(7, now + 1)
        };
        for own in [false, false, true, false, true, false] {
            assert_eq!(miss(own), NoAnswer::Alone(1));
        }
        assert_eq!(miss(false), NoAnswer::Gone);
    }

    /// D222: a few dead links left at the end of a run cannot tell that they
    /// are, and wait like the connection had gone; each longer than the last
    /// time, so that they do not start yt-dlp once a minute for ever.
    #[test]
    fn a_few_that_never_get_an_answer_are_tried_less_and_less_often() {
        let here = std::env::temp_dir();
        for (left, most) in [(1, 15), (2, 28), (4, 54), (5, 60)] {
            let conn = queue_of(left, &here);
            let runner = RunnerHandle::default();
            let mut tries = 0;
            for _ in 0..60 {
                while turn(&conn, &runner, &here, |_| false).is_some() {
                    tries += 1;
                }
                a_minute_later(&conn, &runner.network);
            }
            assert!(
                (most * 4 / 5..=most).contains(&tries),
                "{left} left: tried {tries} times in an hour"
            );
            let says = if left < LONGEST_WAIT {
                OFFLINE_FEW
            } else {
                OFFLINE_WAIT
            };
            for id in 1..=left {
                assert_eq!(status(&conn, id).as_deref(), Some("queued"));
                assert_eq!(words(&conn, id), says, "{left} left, job {id}");
            }
        }
    }

    /// The queue as the runner works it, second by second: two at once, and
    /// a connection that is there when `up` says so. A probe takes three
    /// seconds, the first byte four more and the rest `secs` or so, no two
    /// the same or the two slots would run in step. They carry on from where
    /// they stopped; bytes that stop coming are waited for `patience`
    /// seconds, as yt-dlp tries again by itself. Returns how long it took
    /// until nothing was left, or `until`.
    fn by_the_clock(
        conn: &Connection,
        here: &Path,
        dead: &[i64],
        (secs, patience, until): (i64, i64, i64),
        up: impl Fn(i64) -> bool,
    ) -> i64 {
        struct Run {
            id: i64,
            age: i64,
            left: i64,
            stalled: i64,
        }
        let runner = RunnerHandle::default();
        let mut runs: Vec<Run> = Vec::new();
        let mut left: HashMap<i64, i64> = HashMap::new();
        for t in 0..until {
            let busy: HashSet<i64> = runs.iter().map(|r| r.id).collect();
            while runs.len() < 2 {
                match claim_next(conn, here, &busy).unwrap() {
                    Claim::Job(j) => {
                        conn.execute(
                            "UPDATE jobs SET stage = 'probe', bytes_done = 0 WHERE id = ?1",
                            [j.id],
                        )
                        .unwrap();
                        runs.push(Run {
                            id: j.id,
                            age: 0,
                            left: left
                                .get(&j.id)
                                .copied()
                                .unwrap_or(secs / 2 + j.id * 7919 % (secs + 1)),
                            stalled: 0,
                        });
                    }
                    Claim::Empty if runs.is_empty() => return t,
                    _ => break,
                }
            }
            pass(conn, &runner.network, 1);
            runs.retain_mut(|r| {
                r.age += 1;
                let there = up(t) && !dead.contains(&r.id);
                match r.age {
                    3 | 7 if !there => {
                        came_to_nothing(conn, &runner, r.id, &unresolved()).unwrap();
                        return false;
                    }
                    3 => {
                        runner.network.answered(Some(r.id), db::now());
                        lift(conn).unwrap();
                    }
                    ..7 => {}
                    _ if there => {
                        r.stalled = 0;
                        r.left -= 1;
                        conn.execute(
                            "UPDATE jobs SET stage = 'download', bytes_done = 4096, updated_at = ?2
                             WHERE id = ?1",
                            params![r.id, db::now()],
                        )
                        .unwrap();
                        if r.left <= 0 {
                            finish(conn, r.id).unwrap();
                            return false;
                        }
                    }
                    _ => {
                        r.stalled += 1;
                        if r.stalled > patience {
                            left.insert(r.id, r.left);
                            came_to_nothing(conn, &runner, r.id, &unresolved()).unwrap();
                            return false;
                        }
                    }
                }
                true
            });
        }
        until
    }

    /// D222: dead links among forty, side by side and at the head of the
    /// queue where they are tried first, or one in the middle of a run of
    /// films, where another download's answer is minutes away. Each is
    /// failed, none of the others is, and the rest take hardly longer for
    /// them.
    #[test]
    fn a_queue_with_dead_links_gets_through_the_rest() {
        let here = std::env::temp_dir();
        let run = |secs: i64, dead: &[i64]| {
            let conn = queue_of(40, &here);
            let took = by_the_clock(&conn, &here, dead, (secs, 20, 12_000), |_| true);
            for id in 1..=40 {
                let ends = if dead.contains(&id) { "failed" } else { "done" };
                assert_eq!(status(&conn, id).as_deref(), Some(ends), "job {id}");
            }
            took
        };
        for (secs, dead) in [(90, &[1, 2, 3, 20][..]), (300, &[20])] {
            let (without, with) = (run(secs, &[]), run(secs, dead));
            assert!(with < without + 300, "{with} seconds, {without} without");
        }
    }

    /// D141, D222: a connection that is there for twenty seconds in every
    /// sixty-seven fails nothing, whether what is running loses it at once or
    /// waits a while. When a download's own answer counted against it, two
    /// hours of this failed the whole queue.
    #[test]
    fn a_connection_that_comes_and_goes_fails_no_good_link() {
        let here = std::env::temp_dir();
        for (jobs, patience) in [(1, 0), (1, 20), (20, 0), (20, 20)] {
            let conn = queue_of(jobs, &here);
            by_the_clock(&conn, &here, &[], (120, patience, 7_200), |t| t % 67 < 20);
            let failed: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM jobs WHERE status = 'failed'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(failed, 0, "{jobs} downloads, patience {patience}");
        }
    }

    /// D222: the connection going, seen by a download that had bytes coming
    /// in, is not held against one that was starting up beside it.
    #[test]
    fn a_connection_seen_to_drop_counts_against_nobody() {
        let net = Network::default();
        for n in 0..10 {
            net.answered(Some(1), n * 1000);
            assert_eq!(net.no_answer(7, n * 1000 + 5), NoAnswer::Alone(1));
            net.dropped();
            // And one that starts after the drop has no answer to go by.
            assert_eq!(net.no_answer(8, n * 1000 + 6), NoAnswer::Offline(2));
        }
        // The drop is enough by itself, with nothing failing after it.
        for n in 10..20 {
            net.answered(Some(1), n * 1000);
            assert_eq!(net.no_answer(7, n * 1000 + 5), NoAnswer::Alone(1));
            net.dropped();
        }
    }

    /// D222: what counts against a download is another one's answer within
    /// twenty seconds of its failure, before it or after; three times.
    #[test]
    fn an_answer_counts_only_beside_a_failure() {
        let net = Network::default();
        net.answered(Some(1), 0);
        assert_eq!(net.no_answer(7, 21), NoAnswer::Alone(1));
        net.answered(Some(1), 42);
        // Neither of those did. These do, each once.
        assert_eq!(net.no_answer(7, 62), NoAnswer::Alone(1));
        net.answered(Some(2), 63);
        assert_eq!(net.no_answer(7, 100), NoAnswer::Alone(1));
        net.answered(Some(1), 120);
        net.answered(Some(2), 121);
        assert_eq!(net.no_answer(7, 200), NoAnswer::Alone(1));
        net.answered(None, 201);
        assert_eq!(net.no_answer(7, 1000), NoAnswer::Gone);
        // And it starts over.
        assert_eq!(net.no_answer(7, 1001), NoAnswer::Alone(2));
    }

    /// D141, D222: an outage fails nothing, however long it is, whether the
    /// last answer came long before it or in the minute it began, and
    /// everything is still there to go on when it ends.
    #[test]
    fn an_outage_fails_nothing_however_long() {
        let here = std::env::temp_dir();
        let conn = queue_of(6, &here);
        let runner = RunnerHandle::default();
        for storms in 0..3 {
            // An answer, and the connection goes in the same minute.
            runner.network.answered(None, db::now());
            turn(&conn, &runner, &here, |_| false).expect("a download was running");
            // Ten hours of it.
            for _ in 0..600 {
                a_minute_later(&conn, &runner.network);
                turn(&conn, &runner, &here, |_| false).expect("nothing tested the connection");
            }
            let left: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM jobs WHERE status = 'queued'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(left, 6, "storm {storms} failed a download");
            lift(&conn).unwrap();
        }
    }

    /// D222: a download that has had bytes has a site that is there. The
    /// connection may drop under it as often as it likes, each time in the
    /// very minute something else got through, and one that was starting up
    /// beside it lost the same connection.
    #[test]
    fn a_connection_that_comes_and_goes_does_not_fail_what_was_downloading() {
        let here = std::env::temp_dir();
        let conn = queue_of(2, &here);
        let runner = RunnerHandle::default();
        for _ in 0..10 {
            assert_eq!(claimed_now(&conn, &here), [1, 2]);
            runner.network.answered(None, db::now());
            conn.execute(
                "UPDATE jobs SET stage = 'download', bytes_done = 4096 WHERE id = 1",
                [],
            )
            .unwrap();
            for id in [2, 1] {
                came_to_nothing(&conn, &runner, id, &unresolved()).unwrap();
                assert_eq!(status(&conn, id).as_deref(), Some("queued"), "job {id}");
            }
            assert_eq!(words(&conn, 1), OFFLINE_WAIT);
            conn.execute("UPDATE jobs SET not_before = NULL", [])
                .unwrap();
        }
    }

    /// D222: a download alone in the queue has no other to say whether it is
    /// the connection or the link. It is tried less and less often, five
    /// minutes apart at most, never failed for it, and says it may be
    /// either; and the first answer anything else has sends it on at once.
    #[test]
    fn a_download_alone_is_tried_less_often_and_never_failed_for_it() {
        let here = std::env::temp_dir();
        let conn = queue_of(1, &here);
        let runner = RunnerHandle::default();
        let mut waits = Vec::new();
        for _ in 0..7 {
            turn(&conn, &runner, &here, |_| false).expect("it was not tried again");
            waits.push(minutes_held(&conn, 1));
            conn.execute("UPDATE jobs SET not_before = 1", []).unwrap();
        }
        assert_eq!(waits, [1, 2, 3, 4, 5, 5, 5]);
        assert_eq!(words(&conn, 1), OFFLINE_FEW);
        assert_eq!(status(&conn, 1).as_deref(), Some("queued"));
        assert_eq!(lift(&conn).unwrap(), 1);
        assert_eq!(claimed_now(&conn, &here), [1]);
    }

    /// D222: what is known against a download is not held against a new one
    /// that was given its id, which SQLite does when the last row goes.
    #[test]
    fn a_new_download_does_not_inherit_a_cancelled_ones_record() {
        let here = std::env::temp_dir();
        let conn = queue_of(1, &here);
        let runner = RunnerHandle::default();
        for _ in 1..GONE_AFTER {
            runner.network.answered(None, db::now());
            turn(&conn, &runner, &here, |_| false).unwrap();
            a_minute_later(&conn, &runner.network);
        }
        cancel_row(&conn, 1).unwrap();
        conn.execute(
            "INSERT INTO jobs (id, url, status, stage, created_at, updated_at, download_root)
             VALUES (1, 'https://youtu.be/new', 'queued', 'probe', 1, 1, ?1)",
            [here.to_string_lossy()],
        )
        .unwrap();
        runner.network.answered(None, db::now());
        turn(&conn, &runner, &here, |_| false).unwrap();
        assert_eq!(status(&conn, 1).as_deref(), Some("queued"));
    }

    fn new_job<'a>(url: &'a str, want_video: bool, root: &str) -> NewJob<'a> {
        NewJob {
            url,
            want_video,
            playlist_id: None,
            root: Some(root.to_string()),
            batch_id: None,
            estimate_bytes: None,
        }
    }

    /// D222: a link queued a second time is the row it has, whatever that
    /// row is doing short of finished, and one that had stopped is set
    /// going. Another kind, another folder, a list or a prep run is another
    /// download.
    #[test]
    fn a_link_queued_again_is_the_row_it_already_has() {
        let conn = fixture();
        conn.execute("DELETE FROM jobs", []).unwrap();
        conn.execute("INSERT INTO batches (id, created_at) VALUES (1, 0)", [])
            .unwrap();
        let link = "https://youtu.be/abc";
        let first = queue(&conn, &new_job(link, false, "D:/Music")).unwrap();
        assert!(!first.already);
        let again = Queued {
            id: first.id,
            already: true,
        };
        for (was, then) in [
            ("queued", "queued"),
            ("running", "running"),
            ("paused", "queued"),
            ("failed", "queued"),
        ] {
            conn.execute("UPDATE jobs SET status = ?1, error = 'Oh no'", [was])
                .unwrap();
            assert_eq!(
                queue(&conn, &new_job(link, false, "D:/Music")).unwrap(),
                again,
                "{was}"
            );
            assert_eq!(status(&conn, first.id).as_deref(), Some(then), "{was}");
        }
        // Waiting for a connection: tried at once.
        conn.execute("UPDATE jobs SET not_before = 99999999999", [])
            .unwrap();
        assert_eq!(
            queue(&conn, &new_job(link, false, "D:/Music")).unwrap(),
            again
        );
        let held: Option<i64> = conn
            .query_row("SELECT not_before FROM jobs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(held, None);

        let mut others = vec![
            new_job(link, true, "D:/Music"),
            new_job(link, false, "E:/Music"),
            new_job("https://youtu.be/def", false, "D:/Music"),
        ];
        others.push(NewJob {
            playlist_id: Some(7),
            ..new_job(link, false, "D:/Music")
        });
        others.push(NewJob {
            batch_id: Some(1),
            ..new_job(link, false, "D:/Music")
        });
        for (n, other) in others.iter().enumerate() {
            assert!(!queue(&conn, other).unwrap().already, "number {n}");
        }
        // Finished: a new download, as it always was.
        conn.execute("UPDATE jobs SET status = 'done'", []).unwrap();
        assert!(
            !queue(&conn, &new_job(link, false, "D:/Music"))
                .unwrap()
                .already
        );
    }

    /// D222: a list is queued whole or not at all, its playlist with it, and
    /// every job of it knows the playlist (#137).
    #[test]
    fn a_list_is_queued_whole_or_not_at_all() {
        let mut conn = fixture();
        conn.execute("DELETE FROM jobs", []).unwrap();
        let urls = [
            "https://youtu.be/a",
            " https://youtu.be/b ",
            "https://youtu.be/a",
        ]
        .map(str::to_string);
        let count = |conn: &Connection, table: &str| -> i64 {
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        };
        conn.execute_batch(
            "CREATE TEMP TRIGGER full BEFORE INSERT ON jobs WHEN new.url LIKE '%/b'
             BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END;",
        )
        .unwrap();
        assert!(queue_list(&mut conn, "Songs", &urls, true, Some("D:/Music")).is_err());
        assert_eq!((count(&conn, "playlists"), count(&conn, "jobs")), (1, 0));

        conn.execute_batch("DROP TRIGGER full;").unwrap();
        let (list, ids) = queue_list(&mut conn, "Songs", &urls, true, Some("D:/Music")).unwrap();
        assert_eq!(ids.len(), 3, "an entry a list has twice is queued twice");
        let whole: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE playlist_id = ?1 AND want_video = 1
                 AND status = 'queued' AND download_root = 'D:/Music'",
                [list],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(whole, 3);
    }

    /// Three downloads of one video that nobody knew were one until they had
    /// asked: its audio for two lists, and its video.
    fn one_video_three_times(here: &Path) -> Connection {
        let conn = fixture();
        conn.execute("DELETE FROM jobs", []).unwrap();
        conn.execute(
            "INSERT INTO playlists (id, name, created_at, position) VALUES (8, 'other', 0, 1)",
            [],
        )
        .unwrap();
        for (id, want_video, list) in [(1, 0, Some(7)), (2, 0, Some(8)), (3, 1, None)] {
            conn.execute(
                "INSERT INTO jobs (id, url, status, stage, want_video, playlist_id,
                                   created_at, updated_at, download_root)
                 VALUES (?1, 'https://youtu.be/abc?n=' || ?1, 'queued', 'probe', ?2, ?3, ?1, ?1, ?4)",
                params![id, want_video, list, here.to_string_lossy()],
            )
            .unwrap();
        }
        conn
    }

    /// D222: one run a video and folder at a time. Of two that find out
    /// while both run that they are one video, the later goes back in the
    /// queue and says what it waits for; and none of the others is started
    /// beside the one that went on, its video for its audio included. Then
    /// they go, one after another.
    #[test]
    fn two_downloads_of_one_video_take_turns() {
        let here = std::env::temp_dir();
        let conn = one_video_three_times(&here);
        assert_eq!(claimed_now(&conn, &here), [1, 2, 3], "nobody knows yet");
        assert!(set_identity(&conn, 2, "Some Talk", "abc").unwrap());
        for later in [1, 3] {
            assert!(!set_identity(&conn, later, "Some Talk", "abc").unwrap());
            assert_eq!(status(&conn, later).as_deref(), Some("queued"));
            assert_eq!(words(&conn, later), SAME_VIDEO);
        }
        // Asked again, the one that went on still may.
        assert!(set_identity(&conn, 2, "Some Talk", "abc").unwrap());
        assert!(matches!(
            claim_next(&conn, &here, &idle()).unwrap(),
            Claim::Waiting
        ));
        finish(&conn, 2).unwrap();
        assert_eq!(claimed_now(&conn, &here), [1], "one at a time");
        assert_eq!(words(&conn, 1), "");
        finish(&conn, 1).unwrap();
        assert_eq!(claimed_now(&conn, &here), [3]);
    }

    /// D222: another folder is another file, and does not wait. A download
    /// whose twin was paused or lost its connection does not either: there
    /// is no run to wait for, and it picks up the bytes.
    #[test]
    fn only_a_run_into_the_same_folder_is_waited_for() {
        let here = std::env::temp_dir();
        let conn = one_video_three_times(&here);
        conn.execute("UPDATE jobs SET video_id = 'abc'", [])
            .unwrap();
        let there = here.join("hp-222-other");
        std::fs::create_dir_all(&there).unwrap();
        conn.execute(
            "UPDATE jobs SET download_root = ?1 WHERE id = 3",
            [there.to_string_lossy()],
        )
        .unwrap();
        assert_eq!(claimed_now(&conn, &here), [1, 3]);
        assert!(set_identity(&conn, 3, "Some Talk", "abc").unwrap());
        assert_eq!(words(&conn, 2), SAME_VIDEO);
        pause_row(&conn, 1).unwrap();
        assert_eq!(claimed_now(&conn, &here), [2]);
        // The one that was waiting rests with the queue.
        resume_in(&conn, 1).unwrap();
        assert!(claimed_now(&conn, &here).is_empty());
        assert_eq!(words(&conn, 1), SAME_VIDEO);
        hold_offline(&conn, 2, 1).unwrap();
        assert_eq!(words(&conn, 1), OFFLINE_WAIT);
        assert!(claimed_now(&conn, &here).is_empty());
        let _ = std::fs::remove_dir_all(&there);
    }

    /// D222: a video queued for two lists is one file and one track, in both
    /// of them.
    #[test]
    fn a_video_in_two_lists_lands_in_both() {
        let here = std::env::temp_dir();
        let conn = one_video_three_times(&here);
        let track = pipeline::Track {
            id: "abc".into(),
            title: "Some Talk".into(),
            uploader: None,
            duration_s: Some(60.0),
            path: here
                .join("youtube")
                .join("Some Talk [abc].mp3")
                .to_string_lossy()
                .into_owned(),
            filesize: 7_000,
            kind: "audio".into(),
            root: here.to_string_lossy().into_owned(),
            made_here: true,
        };
        let claim = || match claim_next(&conn, &here, &idle()).unwrap() {
            Claim::Job(j) => *j,
            _ => panic!("nothing was claimed"),
        };
        let (first, second) = (claim(), claim());
        assert!(set_identity(&conn, first.id, "Some Talk", "abc").unwrap());
        assert!(!set_identity(&conn, second.id, "Some Talk", "abc").unwrap());
        conn.execute("DELETE FROM jobs WHERE id = 3", []).unwrap();
        let media = land(&conn, &first, None, &track).expect("the first lands");
        let second = claim();
        assert!(set_identity(&conn, second.id, "Some Talk", "abc").unwrap());
        assert_eq!(land(&conn, &second, None, &track), Some(media));
        let filed: Vec<(i64, i64)> = conn
            .prepare("SELECT playlist_id, media_id FROM playlist_items ORDER BY playlist_id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();
        assert_eq!(filed, [(7, media), (8, media)]);
    }

    /// D204: a job knows the file its own download wrote from the moment it
    /// is whole, and goes on knowing through a kill and the launch after,
    /// which is when it matters: the run that comes back is the one that
    /// clears up. A download that has only started has written no file to
    /// know of, and still has none when it is made audio only part way
    /// (D138). One job's file is not another's.
    #[test]
    fn a_job_knows_the_file_its_own_download_wrote_through_a_kill() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::schema_for_tests()).unwrap();
        let here = std::env::temp_dir();
        job(&conn, 1, "running", false, Some("abc"));
        job(&conn, 2, "running", true, Some("def"));
        assert_eq!(own_output(&conn, 1), None, "nothing fetched yet");

        let wrote = Path::new("D:/Music/youtube/Some Talk [abc].webm");
        set_output(&conn, 1, wrote).unwrap();
        assert_eq!(own_output(&conn, 1).as_deref(), Some(wrote));
        assert_eq!(own_output(&conn, 2), None);
        assert_eq!(own_output(&conn, 99), None, "a job that is not there");

        // The app is killed; the next launch puts both back in the queue
        // (D10).
        assert_eq!(crate::db::recover_interrupted(&conn).unwrap(), 2);
        assert_eq!(
            own_output(&conn, 1).as_deref(),
            Some(wrote),
            "and it still knows"
        );

        // The video download that had only started is made audio only: it
        // comes back down the audio path with nothing it may clear away.
        assert!(matches!(
            switch_idle(&conn, 2).unwrap(),
            Some(("switched", _))
        ));
        assert_eq!(own_output(&conn, 2), None);

        // One whose video was whole before it was switched forgets it: the
        // audio path extracts from that file, and would clear away as its
        // own a source that it had fetched for the sound (D80, D222).
        job(&conn, 3, "failed", true, Some("ghi"));
        let video = Path::new("D:/Music/youtube/Clip [ghi].mp4");
        set_output(&conn, 3, video).unwrap();
        assert!(matches!(
            switch_idle(&conn, 3).unwrap(),
            Some(("switched", _))
        ));
        assert_eq!(own_output(&conn, 3), None);

        // The runner's claim leaves the note where it is.
        assert!(
            matches!(claim_next(&conn, &here, &idle()).unwrap(), Claim::Job(_)),
            "a job was not claimed again"
        );
        assert_eq!(own_output(&conn, 1).as_deref(), Some(wrote));
    }

    /// A finished download can be cleared from the list at once; one still
    /// under way cannot, and the row itself is kept.
    #[test]
    fn a_finished_download_is_cleared_from_the_list_and_kept() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::schema_for_tests()).unwrap();
        let t = db::now();
        for (id, status) in [(1, "done"), (2, "done"), (3, "queued")] {
            conn.execute(
                "INSERT INTO jobs (id, url, status, stage, created_at, updated_at)
                 VALUES (?1, 'https://youtu.be/x', ?2, 'verify', ?3, ?3)",
                params![id, status, t],
            )
            .unwrap();
        }
        assert_eq!(list(&conn).unwrap().len(), 3);
        assert_eq!(dismiss_in(&conn, &[1, 3, 99]).unwrap(), 1);
        let shown: Vec<i64> = list(&conn).unwrap().iter().map(|j| j.id).collect();
        assert_eq!(shown, [3, 2]);
        assert_eq!(dismiss_in(&conn, &[1]).unwrap(), 0);
        let kept: i64 = conn
            .query_row("SELECT COUNT(*) FROM jobs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, 3);
    }

    /// #162: a waiting, paused or failed video download becomes an audio
    /// one where it stands; a running one is left to its run, a finished one
    /// stays what it is, and asking twice is harmless.
    #[test]
    fn a_video_download_not_running_becomes_audio_where_it_stands() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::schema_for_tests()).unwrap();
        job(&conn, 1, "queued", true, None);
        job(&conn, 2, "paused", true, Some("abc123"));
        job(&conn, 3, "running", true, Some("run"));
        job(&conn, 4, "done", true, Some("done"));
        job(&conn, 5, "queued", false, None);

        assert_eq!(switch_idle(&conn, 1).unwrap(), Some(("switched", None)));
        assert_eq!(
            switch_idle(&conn, 2).unwrap(),
            Some(("switched", Some(("abc123".to_string(), None))))
        );
        assert_eq!(switch_idle(&conn, 3).unwrap(), None);
        assert_eq!(switch_idle(&conn, 4).unwrap(), Some(("finished", None)));
        assert_eq!(
            switch_idle(&conn, 5).unwrap(),
            Some(("already_audio", None))
        );
        assert_eq!(
            switch_idle(&conn, 1).unwrap(),
            Some(("already_audio", None))
        );
        assert_eq!(switch_idle(&conn, 99).unwrap(), Some(("gone", None)));

        let (want_video, want_audio, status): (i64, i64, String) = conn
            .query_row(
                "SELECT want_video, want_audio, status FROM jobs WHERE id = 2",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!((want_video, want_audio, status.as_str()), (0, 1, "paused"));
    }

    /// The video's partial download is named, never the finished video the
    /// audio download will extract from, and never another video's files.
    #[test]
    fn what_a_video_download_left_is_its_parts_and_streams() {
        let root = std::env::temp_dir().join("hp-162-leftovers");
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("youtube");
        std::fs::create_dir_all(&dir).unwrap();
        for (name, len) in [
            ("Song [abc123].f137.mp4", 7usize),
            ("Song [abc123].f251.webm.part", 3),
            ("Song [abc123].mp4.part", 2),
            ("Song [abc123].mp4", 11),
            ("Song [abc123].jpg", 1),
            ("Other [zzz999].f137.mp4", 5),
            // A Mac's own, on a stick (D265).
            ("._Song [abc123].f137.mp4", 4),
            ("._Song [abc123].mp4.part", 4),
        ] {
            let bytes = if name.starts_with("._") {
                crate::localimport::APPLE_DOUBLE.to_vec()
            } else {
                vec![0u8; len]
            };
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        let mut got: Vec<(String, u64)> = leftovers(&root, "abc123")
            .into_iter()
            .map(|l| {
                let name = Path::new(&l.path)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                (name, l.bytes)
            })
            .collect();
        got.sort();
        assert_eq!(
            got,
            [
                ("Song [abc123].f137.mp4".to_string(), 7),
                ("Song [abc123].f251.webm.part".to_string(), 3),
                ("Song [abc123].mp4.part".to_string(), 2),
            ]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_download_waits_for_its_folder_and_the_rest_carry_on() {
        let default = Path::new("/app/library");
        let usb = "/mnt/usb/music".to_string();
        let there = |p: &Path| p != Path::new("/mnt/usb/music");
        // Oldest first: the one for the missing drive waits, the next runs.
        let queued = vec![(1, Some(usb.clone())), (2, None), (3, Some(usb.clone()))];
        let (ready, waiting) = first_ready(&queued, default, there);
        assert_eq!(ready, Some(2));
        assert_eq!(waiting, vec![(1, PathBuf::from(&usb))]);
        // Nothing can run: every one is waiting, and says for what.
        let (ready, waiting) = first_ready(&[(1, Some(usb.clone()))], default, there);
        assert_eq!(ready, None);
        assert_eq!(waiting.len(), 1);
        assert!(waiting_for(&waiting[0].1).contains("music"));
        // The drive is back.
        assert_eq!(first_ready(&queued, default, |_| true).0, Some(1));
    }

    #[test]
    fn claiming_skips_a_missing_folder_marks_it_and_clears_it_when_it_runs() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::schema_for_tests()).unwrap();
        let here = std::env::temp_dir();
        let gone = here.join("hp-154-no-such-drive");
        for (id, root) in [
            (1, gone.to_string_lossy().into_owned()),
            (2, here.to_string_lossy().into_owned()),
        ] {
            conn.execute(
                "INSERT INTO jobs (id, url, status, stage, created_at, updated_at, download_root)
                 VALUES (?1, 'https://example.com', 'queued', 'probe', ?1, ?1, ?2)",
                params![id, root],
            )
            .unwrap();
        }
        match claim_next(&conn, &here, &idle()).unwrap() {
            Claim::Job(j) => assert_eq!(j.id, 2),
            _ => panic!("the job whose folder is there runs"),
        }
        let (status, error): (String, Option<String>) = conn
            .query_row("SELECT status, error FROM jobs WHERE id = 1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(status, "queued");
        assert!(error
            .unwrap()
            .starts_with("Waiting for the download folder"));
        assert!(matches!(
            claim_next(&conn, &here, &idle()).unwrap(),
            Claim::Waiting
        ));
        // Its folder comes back: it runs, and the waiting words go.
        std::fs::create_dir_all(&gone).unwrap();
        match claim_next(&conn, &here, &idle()).unwrap() {
            Claim::Job(j) => assert_eq!((j.id, j.error), (1, None)),
            _ => panic!("the job runs once its folder is back"),
        }
        std::fs::remove_dir_all(&gone).ok();
        assert!(matches!(
            claim_next(&conn, &here, &idle()).unwrap(),
            Claim::Empty
        ));
    }

    fn fixture() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::schema_for_tests()).unwrap();
        conn.execute(
            "INSERT INTO playlists (id, name, created_at, position) VALUES (7, 'import', 0, 0)",
            [],
        )
        .unwrap();
        // One import in every state a job can be in, plus a stranger.
        for (id, status, pid) in [
            (1, "queued", Some(7)),
            (2, "running", Some(7)),
            (3, "paused", Some(7)),
            (4, "failed", Some(7)),
            (5, "done", Some(7)),
            (6, "queued", None),
        ] {
            conn.execute(
                "INSERT INTO jobs (id, url, status, stage, playlist_id, created_at, updated_at)
                 VALUES (?1, 'https://x', ?2, 'download', ?3, 0, 0)",
                params![id, status, pid],
            )
            .unwrap();
        }
        conn
    }

    #[test]
    fn a_list_action_touches_only_what_it_can_change_in_that_import() {
        let conn = fixture();
        assert_eq!(list_ids(&conn, 7, ListAction::Pause).unwrap(), [1, 2]);
        assert_eq!(list_ids(&conn, 7, ListAction::Resume).unwrap(), [3]);
        // Cancel clears everything unfinished, failed included; a finished
        // job already happened, and job 6 belongs to no list.
        assert_eq!(
            list_ids(&conn, 7, ListAction::Cancel).unwrap(),
            [1, 2, 3, 4]
        );
        assert!(list_ids(&conn, 99, ListAction::Cancel).unwrap().is_empty());
    }

    fn status(conn: &Connection, id: i64) -> Option<String> {
        conn.query_row("SELECT status FROM jobs WHERE id = ?1", [id], |r| r.get(0))
            .ok()
    }

    /// D206: a run may go on only while its row says `running`. Paused,
    /// cancelled, and paused then resumed all read as a stop.
    #[test]
    fn a_run_goes_on_only_while_its_row_says_running() {
        let conn = fixture();
        assert!(holds(&conn, 2), "running");
        assert!(!holds(&conn, 3), "paused");
        assert!(!holds(&conn, 1), "queued: paused, then resumed");
        assert!(!holds(&conn, 4), "failed");
        assert!(!holds(&conn, 5), "done");
        conn.execute("DELETE FROM jobs WHERE id = 2", []).unwrap();
        assert!(!holds(&conn, 2), "cancelled: the row is gone");
    }

    /// D117, D206: a job a person paused or cancelled is not a failure, and
    /// is not done either. However its run ends, it writes that end only
    /// over a row that still says `running`: a paused row stays paused, a
    /// cancelled one stays gone, and one resumed while its run was still
    /// coming back stays in the queue.
    #[test]
    fn a_run_writes_its_end_only_over_the_row_it_holds() {
        type End = fn(&Connection, i64);
        let ends: [(&str, End); 4] = [
            ("done", |c, id| finish(c, id).unwrap()),
            ("failed", |c, id| {
                fail(c, id, "yt-dlp failed (1)").unwrap();
            }),
            ("queued", |c, id| hold_offline(c, id, 3).unwrap()),
            ("queued", |c, id| {
                hold(c, id, SITE_SILENT, 1).unwrap();
            }),
        ];
        for (written, end) in ends {
            let conn = fixture();
            // 1 is queued, 3 paused, and 4 failed; none is the run's to end.
            for (id, kept) in [(1, "queued"), (3, "paused"), (4, "failed"), (5, "done")] {
                end(&conn, id);
                assert_eq!(status(&conn, id).as_deref(), Some(kept), "{written}");
            }
            let waits: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM jobs WHERE not_before IS NOT NULL OR error IS NOT NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(waits, 0, "{written}: nothing was written beside the status");
            // Cancelled: no row comes back.
            conn.execute("DELETE FROM jobs WHERE id = 6", []).unwrap();
            end(&conn, 6);
            assert_eq!(status(&conn, 6), None, "{written}");
            // The one that is still running is the run's, and takes its end.
            end(&conn, 2);
            assert_eq!(status(&conn, 2).as_deref(), Some(written));
        }
    }

    /// D206: a stop that lands between two of a job's stages, when the
    /// registry holds no live child, is not lost. The next child is
    /// registered before the row is read, so a stop that came first is seen,
    /// and one that comes after finds the child.
    #[test]
    fn a_stop_between_two_stages_is_never_lost() {
        let conn = fixture();
        let running: Mutex<std::collections::HashMap<i64, &str>> = Mutex::default();
        let has = |id: i64| running.lock().unwrap().contains_key(&id);

        // Not stopped: the child is registered and the run goes on.
        assert_eq!(register(&running, 2, "probe", || holds(&conn, 2)), Ok(()));
        assert!(has(2));

        // Paused after the probe ended: Pause found only the dead child. The
        // download's child is handed back to be killed, and is not left
        // registered.
        conn.execute("UPDATE jobs SET status = 'paused' WHERE id = 2", [])
            .unwrap();
        running.lock().unwrap().remove(&2);
        assert_eq!(
            register(&running, 2, "download", || holds(&conn, 2)),
            Err(Some("download"))
        );
        assert!(!has(2));

        // Cancelled there instead: the same, with the row gone.
        conn.execute("DELETE FROM jobs WHERE id = 2", []).unwrap();
        assert_eq!(
            register(&running, 2, "download", || holds(&conn, 2)),
            Err(Some("download"))
        );
        assert!(!has(2));

        // Paused and resumed before the run looked: the row is queued, which
        // is not this run's either.
        assert_eq!(
            register(&running, 1, "download", || holds(&conn, 1)),
            Err(Some("download"))
        );

        // A Pause that lands in the very moment the row is read finds the
        // child already there to stop. It takes it, and the run stops with
        // nothing left to kill: the child is ended once, by the Pause.
        let conn = fixture();
        let mut taken = None;
        let pause_lands = || {
            // `try_lock`: the registry is free while the row is read, or
            // this would wait on itself for good.
            let mut held = running
                .try_lock()
                .expect("the registry is held while the row is read");
            conn.execute("UPDATE jobs SET status = 'paused' WHERE id = 2", [])
                .unwrap();
            taken = held.remove(&2);
            holds(&conn, 2)
        };
        assert_eq!(register(&running, 2, "extract", pause_lands), Err(None));
        assert_eq!(
            taken,
            Some("extract"),
            "the child was not registered when the row was read"
        );
        assert!(!has(2));
    }

    /// D206: a stop writes the row before it takes the child, Cancel as
    /// Pause does. A run between two stages that registers its next child
    /// and reads its row in the moment before the stop writes it goes on,
    /// rightly, by what it read; so the stop must come for the child after,
    /// and find it. Taken the other way round, that child is one nothing is
    /// left to stop.
    #[test]
    fn a_stop_writes_the_row_before_it_takes_the_child() {
        for cancel in [false, true] {
            let db = Mutex::new(fixture());
            let running: Mutex<std::collections::HashMap<i64, &str>> = Mutex::default();
            let mut owed = 0;
            // The probe has ended and nothing is registered for job 2.
            let (ids, taken) = stop(
                &db,
                &running,
                |conn| {
                    // The run, in the instant before its row changes: the
                    // download's child goes in, and the row still says
                    // running.
                    assert!(
                        running.try_lock().is_ok(),
                        "the registry is held while the row is written"
                    );
                    assert_eq!(register(&running, 2, "download", || holds(conn, 2)), Ok(()));
                    let sql = if cancel {
                        "DELETE FROM jobs WHERE id = 2"
                    } else {
                        "UPDATE jobs SET status = 'paused' WHERE id = 2"
                    };
                    conn.execute(sql, [])?;
                    Ok(vec![2])
                },
                || owed += 1,
            )
            .unwrap();
            assert_eq!(ids, [2]);
            assert_eq!(
                taken,
                ["download"],
                "the child the run had just registered was left running"
            );
            assert_eq!(owed, 1, "the child taken was not counted as owed (D210)");
            assert!(running.lock().unwrap().is_empty());
            assert!(!holds(&db.lock().unwrap(), 2));
        }
    }

    /// A gate a stand-in kill waits on, for ten seconds at most, so a test
    /// that fails never leaves a thread waiting for good.
    struct Gate {
        open: Mutex<bool>,
        moved: Condvar,
    }

    impl Gate {
        fn new() -> Arc<Self> {
            Arc::new(Gate {
                open: Mutex::new(false),
                moved: Condvar::new(),
            })
        }

        fn wait(&self) {
            let open = self.open.lock().unwrap();
            let _open = self
                .moved
                .wait_timeout_while(open, Duration::from_secs(10), |open| !*open)
                .unwrap();
        }

        fn open(&self) {
            *self.open.lock().unwrap() = true;
            self.moved.notify_all();
        }
    }

    /// D210: a stop counts a child as owed in the very hold of the registry
    /// in which it takes it, one for each child taken and none for a job
    /// that had no child. Counted after the registry is let go, a run that
    /// found its child gone could be back, and its job claimed, before the
    /// count said anything; a job with no child counted would hold the queue
    /// for a kill nobody is going to make.
    #[test]
    fn a_stop_counts_each_child_while_it_holds_the_registry() {
        let db = Mutex::new(fixture());
        // Job 2 of the import is downloading; so is a job of no list.
        let running: Mutex<std::collections::HashMap<i64, &str>> =
            Mutex::new(std::collections::HashMap::from([
                (2, "download"),
                (9, "another job's"),
            ]));
        let mut owed = 0;
        // Pause all: job 1 was waiting, with no child, and job 2 running.
        let (ids, children) = stop(
            &db,
            &running,
            |conn| stop_rows(conn, Many::List(7), ListAction::Pause),
            || {
                assert!(
                    running.try_lock().is_err(),
                    "the registry was let go before the child was counted"
                );
                owed += 1;
            },
        )
        .unwrap();
        assert_eq!(ids, [1, 2]);
        assert_eq!(children, ["download"]);
        assert_eq!(
            owed, 1,
            "one for each child taken, none for a job with no child"
        );
        assert!(
            running.lock().unwrap().contains_key(&9),
            "a job the stop did not name lost its child"
        );
    }

    /// D221: a quit says it is leaving, and what it owes, while it holds the
    /// registry. The count's own lock is held here, so the quit has to wait
    /// where it says so, and that shows: with the registry, and with every
    /// child still in it. A run that registers its next child as the app
    /// closes either has it taken or is told not to go on.
    #[test]
    fn a_quit_says_it_is_leaving_before_it_lets_the_registry_go() {
        let running: Mutex<std::collections::HashMap<i64, &str>> =
            Mutex::new(std::collections::HashMap::from([(2, "download")]));
        let holds = Holds::default();
        let counting = holds.held.lock().unwrap();
        thread::scope(|scope| {
            let quitting = scope.spawn(|| take_all(&running, &holds));
            // Until the quit has the registry, or has had it and gone.
            let deadline = Instant::now() + Duration::from_secs(5);
            while running
                .try_lock()
                .is_ok_and(|registry| registry.contains_key(&2))
            {
                assert!(Instant::now() < deadline, "the quit never came");
                thread::yield_now();
            }
            thread::sleep(Duration::from_millis(50));
            assert!(
                running.try_lock().is_err(),
                "the registry was let go before the quit said it was leaving"
            );
            assert!(!counting.leaving && counting.ending == 0);
            drop(counting);
            assert_eq!(quitting.join().unwrap(), ["download"]);
        });
        assert!(holds.is_leaving());
        assert!(!holds.wait_for_stops(Duration::ZERO), "nothing was owed");
    }

    /// D221: the whole of a quit, on stand-in children: each is ended once,
    /// and the exit waits for the last.
    #[test]
    fn a_quit_ends_every_child_and_waits_for_the_last() {
        let running: Mutex<std::collections::HashMap<i64, &str>> =
            Mutex::new(std::collections::HashMap::from([
                (2, "download"),
                (-1, "a pasted link"),
            ]));
        let holds = Arc::new(Holds::default());
        let ended = Arc::new(Mutex::new(Vec::new()));
        let kill = {
            let ended = ended.clone();
            move |child: &str| {
                thread::sleep(Duration::from_millis(30));
                ended.lock().unwrap().push(child.to_string());
            }
        };
        assert!(end_all(&running, &holds, kill, Duration::from_secs(5)));
        let mut ended = ended.lock().unwrap().clone();
        ended.sort();
        assert_eq!(ended, ["a pasted link", "download"]);
        assert!(running.lock().unwrap().is_empty());
    }

    /// D221: a program that was being started when the app closed is in
    /// nobody's hands yet, so the exit waits until it is. And none is started
    /// once the app is closing.
    #[test]
    fn a_quit_waits_for_a_program_that_is_being_started() {
        let running: Mutex<std::collections::HashMap<i64, &str>> = Mutex::default();
        let holds = Arc::new(Holds::default());
        let starting = holds.start().expect("the app is not closing");
        assert!(take_all(&running, &holds).is_empty());
        assert!(!holds.wait_for_stops(Duration::from_millis(20)));
        assert!(holds.start().is_none(), "one was started on the way out");

        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(30));
                // Its run registers it, is told not to go on, and ends it.
                assert_eq!(
                    register(&running, 2, "download", || !holds.is_leaving()),
                    Err(Some("download"))
                );
                drop(starting);
            });
            let from = Instant::now();
            assert!(holds.wait_for_stops(Duration::from_secs(5)));
            assert!(from.elapsed() < Duration::from_secs(4), "nobody woke it");
        });
        assert!(running.lock().unwrap().is_empty());
    }

    /// D226: letting a child go takes its temp folder with it, which can take
    /// a while, and a Pause waits for the registry on the windows' thread.
    #[test]
    fn a_child_is_let_go_of_when_the_registry_is_free() {
        type Registry = Arc<Mutex<std::collections::HashMap<i64, Child>>>;
        struct Child(Registry, Arc<Mutex<Vec<bool>>>);
        impl Drop for Child {
            fn drop(&mut self) {
                self.1.lock().unwrap().push(self.0.try_lock().is_ok());
            }
        }
        let running = Registry::default();
        let free = Arc::new(Mutex::new(Vec::new()));
        let child = || Child(running.clone(), free.clone());
        assert!(register(&running, 1, child(), || true).is_ok());
        // Its next stage, and then the end of the run.
        assert!(register(&running, 1, child(), || true).is_ok());
        assert_eq!(*free.lock().unwrap(), [true]);
        let_go(&running, 1);
        assert_eq!(*free.lock().unwrap(), [true, true]);
    }

    /// D221: a quit takes every child there is, each counted as owed, and
    /// from then on nothing is claimed, not even once the kills are done.
    #[test]
    fn a_quit_takes_every_child_and_nothing_starts_after_it() {
        let running: Mutex<std::collections::HashMap<i64, &str>> =
            Mutex::new(std::collections::HashMap::from([
                (2, "download"),
                (9, "another job's"),
            ]));
        let holds = Holds::default();
        assert_eq!(holds.busy(), Some(HashSet::new()));

        let mut children = take_all(&running, &holds);
        children.sort();
        assert_eq!(children, ["another job's", "download"]);
        assert!(running.lock().unwrap().is_empty());
        assert!(!holds.wait_for_stops(Duration::ZERO), "nothing was owed");
        holds.child_ended();
        assert!(!holds.wait_for_stops(Duration::ZERO), "one was not counted");
        holds.child_ended();
        assert!(holds.wait_for_stops(Duration::ZERO));
        assert!(holds.busy().is_none(), "a claim was open on the way out");

        // The run that was between two stages: its child is handed back.
        assert_eq!(
            register(&running, 3, "extract", || !holds.is_leaving()),
            Err(Some("extract"))
        );
    }

    /// D221: a download the app closed on is not a failed download. Its row
    /// goes on saying `running`, which the next launch puts back in the queue
    /// (D26). The same failure with the app open is still written down.
    #[test]
    fn a_download_the_app_closed_on_is_left_to_the_next_launch() {
        let conn = fixture();
        let killed = pipeline::PipelineError::YtDlp {
            code: 1,
            tail: String::new(),
            cookies: pipeline::Jar::None,
        };
        let closing = RunnerHandle::default();
        closing.in_flight.leave(0);
        came_to_nothing(&conn, &closing, 2, &killed).unwrap();
        assert_eq!(status(&conn, 2).as_deref(), Some("running"));
        came_to_nothing(&conn, &RunnerHandle::default(), 2, &killed).unwrap();
        assert_eq!(status(&conn, 2).as_deref(), Some("failed"));
    }

    /// D210: a stop does not wait for the kill. The child it took is owed
    /// from the moment it is taken, on the thread that pressed; the kill
    /// runs on another; and until that kill has returned nothing is to be
    /// claimed, and Audio only on a download it has just paused waits,
    /// though the stopped job's run is back.
    #[test]
    fn a_stop_does_not_wait_for_the_kill_and_nothing_is_claimed_until_it_is_done() {
        let db = Mutex::new(fixture());
        let running: Mutex<std::collections::HashMap<i64, &str>> = Mutex::default();
        let in_flight = Arc::new(Holds::default());
        // Job 2's run is in flight, with its download's child registered.
        in_flight.run_starts(2);
        assert_eq!(
            register(&running, 2, "download", || holds(&db.lock().unwrap(), 2)),
            Ok(())
        );

        let (_, children) = stop(
            &db,
            &running,
            |conn| pause_row(conn, 2),
            || in_flight.child_taken(),
        )
        .unwrap();
        assert_eq!(children, ["download"]);
        // Owed already, before any task that kills exists.
        assert!(
            !in_flight.wait_for_stops(Duration::ZERO),
            "nothing was owed for the child the stop took"
        );

        let gate = Gate::new();
        let pressed = thread::current().id();
        let (inline_tx, inline_rx) = mpsc::channel();
        let (kill_waits, counts) = (gate.clone(), in_flight.clone());
        end_each(
            children,
            move |_child: &str| {
                // A kill made on the thread that pressed says so and returns,
                // so the test fails here and does not sit on its own gate.
                if thread::current().id() == pressed {
                    let _ = inline_tx.send(());
                    return;
                }
                kill_waits.wait();
            },
            move || counts.child_ended(),
        );
        assert!(
            inline_rx.try_recv().is_err(),
            "the kill ran on the thread that pressed Pause"
        );
        // The run is back before the kill has returned, as it can be: the
        // child is gone before the call that ends its tree is over.
        in_flight.run_returns(2);
        assert!(
            in_flight.busy().is_none(),
            "a claim was open while a kill was owed"
        );
        assert!(
            in_flight.is_busy(2),
            "Audio only would not wait for the kill"
        );
        assert!(!in_flight.wait_for_stops(Duration::from_millis(50)));

        gate.open();
        assert!(
            in_flight.wait_for_stops(Duration::from_secs(5)),
            "the kill returned and was never counted as ended"
        );
        assert_eq!(in_flight.busy(), Some(HashSet::new()));
        assert!(!in_flight.is_busy(2));
    }

    /// D210: the whole of a stop, in the order the app makes it (`stop_jobs`
    /// hands `stop_and_end` its own parts and adds nothing). When the
    /// windows are told, the row is written, the child is already counted
    /// as owed, neither lock is held and no kill has been started. The call
    /// is back while the kill is still under way, with nothing to be
    /// claimed. And when the kill has returned the count comes down first
    /// and the runner is woken after, so the claim that wake brings finds
    /// nothing owed and does not go back to sleep on it.
    #[test]
    fn a_whole_stop_counts_then_tells_then_ends_and_wakes_the_runner_last() {
        let db = Mutex::new(fixture());
        let running: Mutex<std::collections::HashMap<i64, &str>> =
            Mutex::new(std::collections::HashMap::from([(2, "download")]));
        let in_flight = Arc::new(Holds::default());
        in_flight.run_starts(2);

        let gate = Gate::new();
        let pressed = thread::current().id();
        let (started_tx, started_rx) = mpsc::channel();
        let (woken_tx, woken_rx) = mpsc::channel();
        let (kill_waits, counts) = (gate.clone(), in_flight.clone());
        let mut told = 0;
        let stopped = stop_and_end(
            &db,
            &running,
            &in_flight,
            |conn| pause_row(conn, 2),
            || {
                told += 1;
                let row = db.try_lock().map(|conn| status(&conn, 2));
                assert_eq!(
                    row.ok().flatten().as_deref(),
                    Some("paused"),
                    "the windows were told before the row was written, or with the queue locked"
                );
                assert!(
                    running.try_lock().is_ok_and(|registry| registry.is_empty()),
                    "the windows were told before the child was taken, or with the registry held"
                );
                assert!(
                    !in_flight.wait_for_stops(Duration::ZERO),
                    "the windows were told with nothing owed for the child the stop took"
                );
                assert!(
                    started_rx.recv_timeout(Duration::from_millis(100)).is_err(),
                    "a kill was started before the windows were told"
                );
            },
            move |child: &'static str| {
                // As above: a kill on the thread that pressed says so and
                // returns, and does not sit on its own gate.
                let here = thread::current().id() == pressed;
                let _ = started_tx.send((child, here));
                if !here {
                    kill_waits.wait();
                }
            },
            // What the claim this wake brings would find.
            move || {
                let _ = woken_tx.send(counts.busy().is_some());
            },
        )
        .unwrap();
        assert_eq!(stopped, 1);
        assert_eq!(told, 1, "the windows are told once, kill or no kill");
        // The call is back, and the kill is under way on another thread.
        assert_eq!(
            started_rx.recv_timeout(Duration::from_secs(2)),
            Ok(("download", false)),
            "the child was not handed to a kill off the thread that pressed"
        );
        in_flight.run_returns(2);
        assert!(
            in_flight.busy().is_none(),
            "the stop is back, its kill is not, and a claim is open"
        );
        assert!(
            woken_rx.try_recv().is_err(),
            "the runner was woken before the kill had returned"
        );

        gate.open();
        assert_eq!(
            woken_rx.recv_timeout(Duration::from_secs(5)),
            Ok(true),
            "the kill returned, and the runner was not woken, or was woken with the kill still counted as owed"
        );
        assert_eq!(in_flight.busy(), Some(HashSet::new()));

        // A stop that takes no child tells the windows all the same, counts
        // nothing, and starts no kill.
        let mut told = 0;
        let stopped = stop_and_end(
            &db,
            &running,
            &in_flight,
            |conn| pause_row(conn, 1),
            || told += 1,
            |_child: &str| panic!("there was no child to end"),
            || panic!("there was no kill to come back from"),
        )
        .unwrap();
        assert_eq!((stopped, told), (1, 1));
        assert_eq!(in_flight.busy(), Some(HashSet::new()));
    }

    /// D210: a whole stop counts the child while it still holds the
    /// registry, which is what `stop` asks of whoever does the counting.
    /// The count's own lock is held here, so the stop has to wait in the
    /// moment it counts, and where it waits shows: with the registry, so no
    /// run can find its child gone (`register`'s `Err(None)`) and be back
    /// before the count says that child is still to be ended.
    #[test]
    fn a_whole_stop_counts_the_child_before_it_lets_the_registry_go() {
        let db = Mutex::new(fixture());
        let running: Mutex<std::collections::HashMap<i64, &str>> =
            Mutex::new(std::collections::HashMap::from([(2, "download")]));
        let in_flight = Arc::new(Holds::default());
        let counting = in_flight.held.lock().unwrap();
        thread::scope(|scope| {
            let stopping = scope.spawn(|| {
                stop_and_end(
                    &db,
                    &running,
                    &in_flight,
                    |conn| pause_row(conn, 2),
                    || {},
                    |_child: &str| {},
                    || {},
                )
                .unwrap()
            });
            // Until the stop has the registry, or has had it and gone.
            let deadline = Instant::now() + Duration::from_secs(5);
            while running
                .try_lock()
                .is_ok_and(|registry| registry.contains_key(&2))
            {
                assert!(
                    Instant::now() < deadline,
                    "the stop never came for the child"
                );
                thread::yield_now();
            }
            // It cannot count yet. Where is it waiting to?
            thread::sleep(Duration::from_millis(50));
            assert!(
                running.try_lock().is_err(),
                "the registry was let go before the child was counted"
            );
            assert_eq!(counting.ending, 0);
            drop(counting);
            assert_eq!(stopping.join().unwrap(), 1);
        });
        assert!(
            in_flight.wait_for_stops(Duration::from_secs(5)),
            "the kill returned and was never counted as ended"
        );
        assert!(running.lock().unwrap().is_empty());
    }

    /// D210: the case the count is for. A Pause that lands in the moment a
    /// run reads its row takes the child, and the run is back at once with
    /// that child not yet dead (`register`'s `Err(None)`). A Resume then
    /// reads `queued`, and no run of the job is in flight: only what the
    /// stop still owes keeps a second run off the first one's `.part`.
    #[test]
    fn a_run_that_finds_its_child_taken_leaves_nothing_to_claim() {
        let db = Mutex::new(fixture());
        let running: Mutex<std::collections::HashMap<i64, &str>> = Mutex::default();
        let in_flight = Holds::default();
        in_flight.run_starts(2);
        let mut taken = Vec::new();
        let pause_lands = || {
            let (_, children) = stop(
                &db,
                &running,
                |conn| pause_row(conn, 2),
                || in_flight.child_taken(),
            )
            .unwrap();
            taken = children;
            holds(&db.lock().unwrap(), 2)
        };
        assert_eq!(register(&running, 2, "download", pause_lands), Err(None));
        assert_eq!(taken, ["download"]);
        // The run is back at once.
        in_flight.run_returns(2);
        // Resume.
        db.lock()
            .unwrap()
            .execute("UPDATE jobs SET status = 'queued' WHERE id = 2", [])
            .unwrap();
        assert!(
            in_flight.busy().is_none(),
            "the run is back, its child is not dead, and the job can be claimed"
        );
        in_flight.child_ended();
        assert_eq!(in_flight.busy(), Some(HashSet::new()));
    }

    /// D210: the runner claims nothing while a stop still owes a kill, not
    /// the stopped job resumed in that time and not the same video queued
    /// again as a new job; when the kill has returned it claims as before,
    /// still passing over a job whose run is not back (D206).
    #[test]
    fn nothing_is_claimed_while_a_stop_still_owes_a_kill() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::schema_for_tests()).unwrap();
        let here = std::env::temp_dir();
        for id in [1, 2] {
            conn.execute(
                "INSERT INTO jobs (id, url, status, stage, created_at, updated_at, download_root)
                 VALUES (?1, 'https://youtu.be/x', 'queued', 'download', ?1, ?1, ?2)",
                params![id, here.to_string_lossy()],
            )
            .unwrap();
        }
        let in_flight = Holds::default();
        // A stop took a child and its kill has not returned. Job 1 is the
        // stopped job, resumed; job 2 is the same video queued again.
        in_flight.child_taken();
        assert!(
            matches!(claim(&conn, &here, &in_flight).unwrap(), Claim::Empty),
            "a job was claimed while a kill was owed"
        );
        for id in [1, 2] {
            assert_eq!(status(&conn, id).as_deref(), Some("queued"), "job {id}");
        }
        // The kill has returned: the oldest goes.
        in_flight.child_ended();
        match claim(&conn, &here, &in_flight).unwrap() {
            Claim::Job(j) => assert_eq!(j.id, 1),
            _ => panic!("the kill returned, and nothing was claimed"),
        }
        // A run that is not back is still passed over, and claimed once it
        // is.
        in_flight.run_starts(2);
        assert!(
            matches!(claim(&conn, &here, &in_flight).unwrap(), Claim::Empty),
            "a job was claimed while its run had not returned"
        );
        assert_eq!(status(&conn, 2).as_deref(), Some("queued"));
        in_flight.run_returns(2);
        match claim(&conn, &here, &in_flight).unwrap() {
            Claim::Job(j) => assert_eq!(j.id, 2),
            _ => panic!("the run returned, and the job was not claimed"),
        }
    }

    /// D210: the children of one stop are ended side by side, each by a
    /// task of its own and none on the thread that pressed: all four kills
    /// are under way before any has returned, and none is counted as ended
    /// until it has.
    #[test]
    fn four_kills_run_side_by_side() {
        let gate = Gate::new();
        let (started_tx, started_rx) = mpsc::channel();
        let (ended_tx, ended_rx) = mpsc::channel();
        let kill_waits = gate.clone();
        let pressed = thread::current().id();
        end_each(
            vec![1, 2, 3, 4],
            move |child: i32| {
                let here = thread::current().id() == pressed;
                let _ = started_tx.send((child, here));
                if !here {
                    kill_waits.wait();
                }
            },
            move || {
                let _ = ended_tx.send(());
            },
        );
        let mut started = Vec::new();
        for _ in 0..4 {
            let (child, here) = started_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("a kill waited for the one before it");
            assert!(!here, "the kill ran on the thread that pressed Pause");
            started.push(child);
        }
        started.sort_unstable();
        assert_eq!(started, [1, 2, 3, 4]);
        assert!(
            ended_rx.try_recv().is_err(),
            "a kill was counted as ended before it returned"
        );
        gate.open();
        for _ in 0..4 {
            ended_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("a kill returned and was never counted as ended");
        }
        assert!(
            ended_rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "a child was counted as ended twice"
        );
    }

    /// D210: a kill that panics is still counted as ended, so neither the
    /// queue nor an exit is held for a kill that will never return.
    #[test]
    fn a_kill_that_panics_is_still_counted_as_ended() {
        let in_flight = Arc::new(Holds::default());
        in_flight.child_taken();
        let counts = in_flight.clone();
        end_each(
            vec![()],
            |_child: ()| panic!("the kill fell over (this panic is the test's own)"),
            move || counts.child_ended(),
        );
        assert!(
            in_flight.wait_for_stops(Duration::from_secs(5)),
            "a kill that panicked left its child owed for good"
        );
    }

    /// D210: what an exit waits for (`before_exit`). With nothing owed it
    /// does not wait; with kills owed it waits for the last of them, is
    /// woken as that one returns, and gives up at its limit.
    #[test]
    fn an_exit_waits_for_what_a_stop_owes_and_no_longer() {
        let in_flight = Arc::new(Holds::default());
        let begun = Instant::now();
        assert!(in_flight.wait_for_stops(EXIT_WAIT));
        assert!(
            begun.elapsed() < Duration::from_secs(1),
            "nothing was owed, and the exit waited"
        );

        in_flight.child_taken();
        in_flight.child_taken();
        let begun = Instant::now();
        assert!(!in_flight.wait_for_stops(Duration::from_millis(50)));
        assert!(
            begun.elapsed() >= Duration::from_millis(50),
            "two kills were owed, and the exit did not wait its limit"
        );
        in_flight.child_ended();
        assert!(
            !in_flight.wait_for_stops(Duration::from_millis(50)),
            "one of two is not all"
        );

        let last = in_flight.clone();
        let ender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            last.child_ended();
        });
        let begun = Instant::now();
        assert!(in_flight.wait_for_stops(EXIT_WAIT));
        assert!(
            begun.elapsed() < Duration::from_secs(2),
            "the exit was not woken when the last kill returned"
        );
        ender.join().unwrap();
    }

    /// A stop names a job, and so takes its child, only when it stopped it.
    /// Pause is for a download that is waiting or running; Cancel is for
    /// anything unfinished, and a finished one already happened (D117).
    #[test]
    fn a_stop_names_only_the_job_it_stopped() {
        let conn = fixture();
        for (id, named, after) in [
            (1, true, Some("paused")),
            (2, true, Some("paused")),
            (3, false, Some("paused")),
            (4, false, Some("failed")),
            (5, false, Some("done")),
            (99, false, None),
        ] {
            let stopped = pause_row(&conn, id).unwrap();
            assert_eq!(stopped, if named { vec![id] } else { vec![] }, "{id}");
            assert_eq!(status(&conn, id).as_deref(), after, "{id}");
        }
        let conn = fixture();
        for (id, named, after) in [
            (1, true, None),
            (2, true, None),
            (3, true, None),
            (4, true, None),
            (5, false, Some("done")),
            (99, false, None),
        ] {
            let stopped = cancel_row(&conn, id).unwrap();
            assert_eq!(stopped, if named { vec![id] } else { vec![] }, "{id}");
            assert_eq!(status(&conn, id).as_deref(), after, "{id}");
        }
        // The stranger was nobody's to stop.
        assert_eq!(status(&conn, 6).as_deref(), Some("queued"));
    }

    /// D228: what a check knew of a file stands when the same link is queued
    /// again and the job only finds that file, so that one gone bad is seen to
    /// be. Of a file the job made at that path it was another's, and goes.
    #[test]
    fn a_landing_forgets_what_a_check_said_only_of_a_file_it_made() {
        let conn = fixture();
        let root = std::env::temp_dir().join("hp-228-landing");
        let mut track = pipeline::Track {
            id: "abc".into(),
            title: "Some Talk".into(),
            uploader: None,
            duration_s: Some(60.0),
            path: root.join("a [abc].mp3").to_string_lossy().into_owned(),
            filesize: 7_000,
            kind: "audio".into(),
            root: root.to_string_lossy().into_owned(),
            made_here: true,
        };
        let id = record_media(&conn, None, 2, &track).unwrap();
        let marked = "UPDATE media SET sha256 = 'aa', verified_at = 5, integrity = 'changed',
                                       integrity_note = 'why'";
        let known = || -> [Option<String>; 4] {
            conn.query_row(
                "SELECT sha256, CAST(verified_at AS TEXT), integrity, integrity_note FROM media",
                [],
                |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?]),
            )
            .unwrap()
        };
        for (made_here, left) in [(false, 4), (true, 0)] {
            conn.execute(marked, []).unwrap();
            track.made_here = made_here;
            assert_eq!(record_media(&conn, None, 2, &track).unwrap(), id);
            let left_of = known().iter().flatten().count();
            assert_eq!(left_of, left, "made here: {made_here}");
        }
    }

    /// D206: a job stopped in its last moment, when its file was whole and
    /// there was nothing left to kill, is still a stopped job: its run does
    /// not put its track in the library or in its list, and does not mark it
    /// done. A job still running lands in all three. What the folder watch
    /// then makes of the file a cancelled job left is the watch's, and under
    /// test there (`a_paused_downloads_file_waits_and_a_cancelled_ones_comes_in`).
    #[test]
    fn a_stopped_job_is_not_landed_by_its_run_and_a_running_one_lands_whole() {
        // Never made: recording a track touches no disk.
        let root = std::env::temp_dir().join("hp-206-land");
        let track = pipeline::Track {
            id: "abc".into(),
            title: "Some Talk".into(),
            uploader: None,
            duration_s: Some(60.0),
            path: root
                .join("youtube")
                .join("Some Talk [abc].mp3")
                .to_string_lossy()
                .into_owned(),
            filesize: 7_000,
            kind: "audio".into(),
            root: root.to_string_lossy().into_owned(),
            made_here: true,
        };
        let count = |conn: &Connection, table: &str| -> i64 {
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        };
        let job_of = |conn: &Connection, id: i64| -> Job {
            conn.query_row("SELECT * FROM jobs WHERE id = ?1", [id], row_to_job)
                .unwrap()
        };

        // Paused; paused and resumed; cancelled. Each was running, in list
        // 7, when its last child ended.
        let conn = fixture();
        let stopped = [job_of(&conn, 3), job_of(&conn, 1), job_of(&conn, 2)];
        conn.execute("DELETE FROM jobs WHERE id = 2", []).unwrap();
        for job in &stopped {
            assert_eq!(job.playlist_id, Some(7));
            assert_eq!(land(&conn, job, None, &track), None, "job {}", job.id);
        }
        for table in ["media", "playlist_items", "library_roots"] {
            assert_eq!(count(&conn, table), 0, "{table}");
        }
        assert_eq!(status(&conn, 3).as_deref(), Some("paused"));
        assert_eq!(status(&conn, 1).as_deref(), Some("queued"));
        assert_eq!(status(&conn, 2), None);

        // Still running: in the library, in its list, and done.
        let conn = fixture();
        let media_id = land(&conn, &job_of(&conn, 2), None, &track).expect("a running job lands");
        assert_eq!(count(&conn, "media"), 1);
        let filed: Vec<i64> = conn
            .prepare("SELECT media_id FROM playlist_items WHERE playlist_id = 7")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();
        assert_eq!(filed, [media_id]);
        assert_eq!(status(&conn, 2).as_deref(), Some("done"));
    }

    /// D206: one run a job at a time. A job whose last run has not returned
    /// is not claimed, whatever its row says, and is claimed once it has.
    #[test]
    fn a_job_whose_run_has_not_returned_is_not_claimed() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::schema_for_tests()).unwrap();
        let here = std::env::temp_dir();
        for id in [1, 2] {
            conn.execute(
                "INSERT INTO jobs (id, url, status, stage, created_at, updated_at, download_root)
                 VALUES (?1, 'https://youtu.be/x', 'queued', 'download', ?1, ?1, ?2)",
                params![id, here.to_string_lossy()],
            )
            .unwrap();
        }
        // Job 1 was paused and resumed; the run Pause stopped is still
        // coming back. The older job is passed over for the one behind it.
        let unwinding = HashSet::from([1]);
        match claim_next(&conn, &here, &unwinding).unwrap() {
            Claim::Job(j) => assert_eq!(j.id, 2),
            _ => panic!("the job behind it runs"),
        }
        assert!(matches!(
            claim_next(&conn, &here, &unwinding).unwrap(),
            Claim::Empty
        ));
        assert_eq!(status(&conn, 1).as_deref(), Some("queued"));
        // Its run is back: now it goes.
        match claim_next(&conn, &here, &idle()).unwrap() {
            Claim::Job(j) => assert_eq!(j.id, 1),
            _ => panic!("the run returned, and the job was not claimed"),
        }
    }

    /// D206: Pause all and Cancel the rest write every row before any child
    /// is stopped, so the slot a stopped download frees finds nothing of
    /// that list or that prep run left to start.
    #[test]
    fn stopping_many_leaves_the_runner_none_of_them_to_start() {
        let here = std::env::temp_dir();
        let more = |conn: &Connection| {
            // Two more of the import waiting behind the first, as a list of
            // forty has thirty-eight, and one of a prep run.
            conn.execute("INSERT INTO batches (id, created_at) VALUES (9, 0)", [])
                .unwrap();
            for (id, pid, batch) in [(7, Some(7), None), (8, Some(7), None), (9, None, Some(9))] {
                conn.execute(
                    "INSERT INTO jobs (id, url, status, stage, playlist_id, batch_id, created_at, updated_at)
                     VALUES (?1, 'https://x', 'queued', 'probe', ?2, ?3, 0, 0)",
                    params![id, pid, batch],
                )
                .unwrap();
            }
        };
        let left = |conn: &Connection| -> Vec<(i64, String)> {
            conn.prepare("SELECT id, status FROM jobs ORDER BY id")
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .filter_map(|r| r.ok())
                .collect()
        };
        let named = |rows: &[(i64, &str)]| -> Vec<(i64, String)> {
            rows.iter().map(|(id, s)| (*id, s.to_string())).collect()
        };

        let conn = fixture();
        more(&conn);
        assert_eq!(
            stop_rows(&conn, Many::List(7), ListAction::Pause).unwrap(),
            [1, 2, 7, 8]
        );
        assert_eq!(
            left(&conn),
            named(&[
                (1, "paused"),
                (2, "paused"),
                (3, "paused"),
                (4, "failed"),
                (5, "done"),
                (6, "queued"),
                (7, "paused"),
                (8, "paused"),
                (9, "queued"),
            ])
        );
        // Everything the runner can start now, with the list's slots free:
        // the two strangers, and nothing of the list.
        let mut started = Vec::new();
        while let Claim::Job(j) = claim_next(&conn, &here, &idle()).unwrap() {
            started.push(j.id);
        }
        started.sort_unstable();
        assert_eq!(started, [6, 9]);

        // Cancel the rest: everything unfinished goes, failed included; what
        // finished stays, and so does every other download.
        let conn = fixture();
        more(&conn);
        assert_eq!(
            stop_rows(&conn, Many::List(7), ListAction::Cancel).unwrap(),
            [1, 2, 3, 4, 7, 8]
        );
        assert_eq!(
            left(&conn),
            named(&[(5, "done"), (6, "queued"), (9, "queued")])
        );

        // A prep run's Pause is the same, by its batch.
        assert_eq!(
            stop_rows(&conn, Many::Batch(9), ListAction::Pause).unwrap(),
            [9]
        );
        assert_eq!(
            left(&conn),
            named(&[(5, "done"), (6, "queued"), (9, "paused")])
        );
        // A resume is not a stop, and a list that is not there has nothing.
        assert!(stop_rows(&conn, Many::Batch(9), ListAction::Resume)
            .unwrap()
            .is_empty());
        assert!(stop_rows(&conn, Many::List(99), ListAction::Cancel)
            .unwrap()
            .is_empty());
        assert_eq!(left(&conn).len(), 3);
    }

    /// D206: Retry is for a download that failed, or one waiting out a lost
    /// connection (D141). A running job is not put back in the queue, where
    /// a second run would be started on it; a paused one has Resume, and a
    /// finished one already happened.
    #[test]
    fn retry_is_for_a_failed_download_or_one_waiting_for_a_connection() {
        let conn = fixture();
        conn.execute(
            "UPDATE jobs SET error = 'Video unavailable' WHERE id = 4",
            [],
        )
        .unwrap();
        for (id, kept) in [(1, "queued"), (2, "running"), (3, "paused"), (5, "done")] {
            assert_eq!(retry_in(&conn, id).unwrap(), 0, "{kept}");
            assert_eq!(status(&conn, id).as_deref(), Some(kept));
        }
        assert_eq!(retry_in(&conn, 4).unwrap(), 1);
        let (state, error): (String, Option<String>) = conn
            .query_row("SELECT status, error FROM jobs WHERE id = 4", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((state.as_str(), error), ("queued", None));

        // Waiting its minute for a connection: a Retry cuts the wait short.
        hold_offline(&conn, 2, 1).unwrap();
        assert_eq!(retry_in(&conn, 2).unwrap(), 1);
        let (state, error, not_before): (String, Option<String>, Option<i64>) = conn
            .query_row(
                "SELECT status, error, not_before FROM jobs WHERE id = 2",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!((state.as_str(), error, not_before), ("queued", None, None));
        assert_eq!(retry_in(&conn, 99).unwrap(), 0);
    }

    /// D206: every stage the pipeline reports is one the row can hold, the
    /// last included. That one carries the finished file's size, and it is
    /// what a prep run counts as written (D140).
    #[test]
    fn a_finished_downloads_size_reaches_its_row() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::schema_for_tests()).unwrap();
        conn.execute("INSERT INTO batches (id, created_at) VALUES (1, 0)", [])
            .unwrap();
        conn.execute(
            "INSERT INTO jobs (id, url, status, stage, batch_id, created_at, updated_at)
             VALUES (1, 'https://youtu.be/x', 'running', 'probe', 1, 0, 0)",
            [],
        )
        .unwrap();
        let report = |stage: &'static str, bytes_done: u64, bytes_total: Option<u64>| {
            set_progress(
                &conn,
                1,
                &Progress {
                    url: "https://youtu.be/x".into(),
                    stage,
                    bytes_done,
                    bytes_total,
                    speed_bps: None,
                    eta_s: None,
                    note: None,
                },
            )
        };
        let row = || -> (String, i64, Option<i64>, f64) {
            conn.query_row(
                "SELECT stage, bytes_done, bytes_total, progress FROM jobs WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap()
        };
        // An audio download, as the pipeline reports it.
        report("probe", 0, None).unwrap();
        report("download", 4_096, Some(8_192)).unwrap();
        assert_eq!(row(), ("download".to_string(), 4_096, Some(8_192), 0.5));
        report("extract", 0, None).unwrap();
        assert_eq!(row(), ("extract".to_string(), 0, None, 0.0));
        report("done", 7_000, Some(7_000)).expect("the last report is one the row can hold");
        assert_eq!(row(), ("verify".to_string(), 7_000, Some(7_000), 1.0));

        finish(&conn, 1).unwrap();
        assert_eq!(status(&conn, 1).as_deref(), Some("done"));
        assert_eq!(row(), ("verify".to_string(), 7_000, Some(7_000), 1.0));
        // What the prep window reads of it: its real size, written and whole.
        let run = crate::prep::latest(&conn).unwrap().unwrap();
        assert_eq!(
            (run.done, run.written, run.expected, run.unknown),
            (1, 7_000, 7_000, 0)
        );
    }

    /// D218: a download goes only into a folder that has said it is there,
    /// which is also when the folder is let in to play from. One that has not
    /// said is passed over: the claim does not wait for it, and its row is
    /// not told that the folder is missing.
    #[test]
    fn a_folder_that_has_not_answered_is_passed_over_and_not_called_missing() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::schema_for_tests()).unwrap();
        let default = Path::new("/app/library");
        for (id, dir) in [(1, Some("/server/music")), (2, None), (3, Some("/stick"))] {
            job(&conn, id, "queued", false, None);
            conn.execute(
                "UPDATE jobs SET download_root = ?2, created_at = ?1 WHERE id = ?1",
                params![id, dir],
            )
            .unwrap();
        }
        let said = |id: i64| -> Option<String> {
            conn.query_row("SELECT error FROM jobs WHERE id = ?1", [id], |r| r.get(0))
                .unwrap()
        };
        let server = |p: &Path| (p != Path::new("/server/music")).then_some(p == default);
        match super::claim_next(&conn, default, &idle(), &server).unwrap() {
            Claim::Job(j) => assert_eq!(j.id, 2),
            _ => panic!("the app's own folder answered, and nothing was claimed"),
        }
        assert_eq!(said(1), None);

        // Only the stick has answered, and it is out.
        assert!(matches!(
            super::claim_next(&conn, default, &idle(), &server).unwrap(),
            Claim::Waiting
        ));
        assert_eq!(said(1), None);
        assert!(said(3).unwrap().contains("stick"));

        // Nobody has answered: every one waits, and none is claimed.
        assert!(matches!(
            super::claim_next(&conn, default, &idle(), &|_| None).unwrap(),
            Claim::Waiting
        ));
    }

    /// D218: the download folder's drive is asleep when the app starts. Its
    /// download waits, and its row says nothing until the folder has: that it
    /// is not there, or, by starting, that it is.
    #[test]
    fn a_folder_that_is_waking_at_launch_is_not_called_missing() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::schema_for_tests()).unwrap();
        job(&conn, 1, "queued", false, None);
        conn.execute("UPDATE jobs SET download_root = '/asleep'", [])
            .unwrap();
        let presence = Presence::default();
        let claim = |round: &[(&str, bool)]| {
            let round = round.iter().map(|(p, t)| (p.to_string(), *t)).collect();
            let present = |dir: &Path| super::said(&round, &presence, dir);
            super::claim_next(&conn, Path::new("/app/library"), &idle(), &present).unwrap()
        };
        let words = || -> Option<String> {
            conn.query_row("SELECT error FROM jobs", [], |r| r.get(0))
                .unwrap()
        };

        presence.expect("/asleep");
        assert!(matches!(claim(&[]), Claim::Waiting));
        assert_eq!(words(), None);

        // It has said that it is not there, and is being asked again.
        presence.note("/asleep", false);
        assert!(matches!(claim(&[]), Claim::Waiting));
        assert!(words().unwrap().contains("asleep"));

        // It was there, and does not say so again: it may be going.
        presence.note("/asleep", true);
        assert!(matches!(claim(&[]), Claim::Waiting));
        assert!(matches!(claim(&[("/asleep", true)]), Claim::Job(_)));
    }

    /// What the runner asks about before a claim: the folder of every
    /// download that may be tried now, once each, the app's own for a job
    /// with none, and with the drive a root remembers.
    #[test]
    fn the_folders_a_claim_needs_are_asked_about_once_each() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::schema_for_tests()).unwrap();
        conn.execute(
            "INSERT INTO library_roots (id, label, path, volume) VALUES (5, 'hp', '/stick', '1A2B')",
            [],
        )
        .unwrap();
        let rows = [
            (1, Some("/stick"), "queued", 0),
            (2, Some("/stick"), "queued", 0),
            (3, None, "queued", 0),
            (4, Some("/later"), "queued", db::now() + 60),
            (5, Some("/paused"), "paused", 0),
        ];
        for (id, dir, status, not_before) in rows {
            job(&conn, id, status, false, None);
            conn.execute(
                "UPDATE jobs SET download_root = ?2, not_before = ?3 WHERE id = ?1",
                params![id, dir, not_before],
            )
            .unwrap();
        }
        let mut folders = folders_queued(&conn, Path::new("/app/library")).unwrap();
        folders.sort_by(|a, b| a.path.cmp(&b.path));
        let folders: Vec<(&str, Option<&str>)> = folders
            .iter()
            .map(|k| (k.path.as_str(), k.volume.as_deref()))
            .collect();
        assert_eq!(folders, [("/app/library", None), ("/stick", Some("1A2B"))]);
    }
}
