//! Integrity checking (#164, D142).
//!
//! `architecture.md` lists this among the constraints the app is built on:
//! "find the corrupt file the day before, not during". A download is
//! fingerprinted as it lands, and the library is read back quietly afterwards,
//! so a file that has changed, gone short or stopped opening is found while
//! there is still a connection to fix it with.
//!
//! Four results, kept apart (D205 added the last and narrowed the third):
//!
//!   - **missing** — the file is not there. That is #78's path already (the
//!     row stays, a rescan counts it, a person prunes it), so this marks
//!     nothing. Check files counts them apart from the files it read, in the
//!     line it ends on, and leaves what to do about them to a rescan.
//!   - **changed** — the bytes are not the ones that were hashed. A retag in
//!     another program looks exactly like damage, so nothing is deleted and
//!     nothing is re-downloaded: a person accepts it with one press (the
//!     owner's call) or takes the row out.
//!   - **unreadable** — `lofty` cannot open it, or it has fallen short of the
//!     length the library recorded. No ffmpeg decode: that is a process per
//!     file and minutes per film (D50). Said only of a container `lofty` has
//!     a reader for, never of bytes that are still the ones hashed, and never
//!     of a film for having no sound (D270).
//!   - **not read** — the file is there and a read of it failed: a drive
//!     pulled part way through, a share that dropped, another program holding
//!     it. That says nothing about the file, so it marks nothing either, and
//!     the next pass reads it again. The first three a pass fails to read,
//!     in the order it takes them, are named instead, with the reason the
//!     system gave, and the rest are counted: in the line Check files ends
//!     on, and in a notice from the quiet pass. A file that fails every
//!     read, a bad sector, is the damage this check is for, and with no mark
//!     on its row that name is the only thing that tells a person which file
//!     it is. Nothing is written for such a file, so the order among the
//!     ones that keep failing does not change: while they do, the three a
//!     pass names are the same three every time, and the others are found
//!     only once those three are dealt with (removed, replaced, or readable
//!     again). How the rest should be found is the owner's call, left open
//!     in D205.
//!
//! The pass never touches a `.part` (D26): it reads only files that have a
//! `media` row.

use crate::db::{self, Db, DbError};
use crate::drives::Presence;
use crate::{localimport, mp4};
use lofty::file::{AudioFile, FileType};
use lofty::probe::Probe;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::{BufReader, ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

/// How long after launch the quiet pass starts. The windows come up first and
/// the radar's own timer waits three seconds; this waits longer again, so
/// nothing a person does in the first moments waits on a disk read.
const START_DELAY: Duration = Duration::from_secs(20);
/// Between files in the quiet pass. A gap is what keeps the read off the head
/// of whatever is playing from the same drive.
const QUIET_GAP: Duration = Duration::from_millis(250);
/// Between files when a person asked for the check themselves.
const NOW_GAP: Duration = Duration::from_millis(20);
/// What one launch reads before it stops for the day: a large library is
/// covered over several launches rather than in one long read (D95's
/// complaint about launch answered by never being at launch, and by stopping).
const LAUNCH_BUDGET_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// How many rows a pass takes from its list at a time. The database is held
/// for the taking, not for the reading, and Check files says how far it has
/// got after each lot.
const BATCH: usize = 32;
/// How short is short: a file that lost its tail rather than a second of
/// rounding between what wrote it and what reads it.
const SHORT_ENOUGH: f64 = 0.9;
/// Read size. Small enough to interleave with anything else on the drive.
const CHUNK: usize = 256 * 1024;
/// How fast the quiet pass may read. A library holds films: the owner's has a
/// 17 GB one, and hashing it flat out is minutes of the drive at full tilt
/// under whatever is playing from it. At this rate that film takes about ten
/// minutes in the background and nobody hears it. A check a person asked for
/// reads as fast as the drive will go.
const QUIET_BYTES_A_SECOND: u64 = 30 * 1024 * 1024;

/// What one file came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// It is what it was: hashed for the first time, or the hash matched.
    Passed { sha256: String },
    /// Not on disk. #78's path, not this one's.
    Missing,
    /// The bytes are not the ones that were hashed.
    Changed,
    /// `lofty` will not open it, or it has fallen short.
    Unreadable(String),
    /// It is there, and a read of it failed. Nothing is known about the file.
    NotRead(String),
}

/// The SHA-256 of a file, read a little at a time.
pub fn hash_file(path: &Path) -> std::io::Result<String> {
    hash_file_at(path, None)
}

/// The same, holding the read to `limit` bytes a second when there is one, so
/// a long file cannot take the drive from whatever is playing.
pub fn hash_file_at(path: &Path, limit: Option<u64>) -> std::io::Result<String> {
    hash_reader(std::fs::File::open(path)?, limit)
}

/// The SHA-256 of everything a reader gives, at that pace.
fn hash_reader(mut file: impl Read, limit: Option<u64>) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    let per_chunk = limit.map(|bytes| Duration::from_secs_f64(CHUNK as f64 / bytes as f64));
    loop {
        let started = std::time::Instant::now();
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        if let Some(pace) = per_chunk {
            // What the read itself took counts towards the pace: a slow drive
            // is already slow enough.
            if let Some(rest) = pace.checked_sub(started.elapsed()) {
                std::thread::sleep(rest);
            }
        }
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as i64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Look at one file: is it there, does it still open, is it still as long as
/// the library says, and are its bytes the ones that were hashed.
pub fn examine(path: &Path, sha256: Option<&str>, duration_s: Option<f64>) -> Outcome {
    examine_at(path, sha256, duration_s, None)
}

/// The same, at a bounded reading pace (the quiet pass).
pub fn examine_at(
    path: &Path,
    sha256: Option<&str>,
    duration_s: Option<f64>,
    limit: Option<u64>,
) -> Outcome {
    examine_through(path, |p| std::fs::File::open(p), sha256, duration_s, limit)
}

/// The same, reading the file through `open`, which is `File::open` everywhere
/// but in a test: a drive that fails a read cannot be had from a real file.
fn examine_through<R: Read + Seek>(
    path: &Path,
    open: impl Fn(&Path) -> std::io::Result<R>,
    sha256: Option<&str>,
    duration_s: Option<f64>,
    limit: Option<u64>,
) -> Outcome {
    if !path.is_file() {
        return Outcome::Missing;
    }
    // Invariant (D205): a read that failed is not a verdict about the file.
    // Every failed read below, the tag reader's or the hash's, comes out
    // through this, and it never says changed or unreadable. It looks again
    // instead: a file that went with its drive is missing, and one still
    // there was not read. Neither is written down, so the next pass reads
    // it again.
    let not_read = |e: std::io::Error| {
        if path.is_file() {
            Outcome::NotRead(e.to_string())
        } else {
            Outcome::Missing
        }
    };
    let hash = || open(path).and_then(|file| hash_reader(file, limit));

    let Some(was) = sha256 else {
        // Never fingerprinted, so there are no bytes to hold it to: the tag
        // reader is asked first, and a file with something against it is not
        // read through.
        return match complaint(path, &open, duration_s) {
            Err(e) => not_read(e),
            Ok(Some(why)) => Outcome::Unreadable(why),
            Ok(None) => match hash() {
                Err(e) => not_read(e),
                Ok(got) => Outcome::Passed { sha256: got },
            },
        };
    };
    match hash() {
        Err(e) => not_read(e),
        // Invariant (D205): a file whose bytes are the ones fingerprinted
        // passes, whatever the tag reader makes of it. A fingerprint is only
        // ever written for a file the reader opened and did not find short
        // of the length recorded for it, or one it has no reader for, which
        // is held to its bytes and nothing more, or a film with no sound,
        // which is held to them too (D270), or one a person accepted;
        // and what the reader makes of a file follows from its bytes. So
        // these bytes were found good, or were never the reader's to judge,
        // or were taken as they are, and asking again could only take an
        // Accept back.
        Ok(got) if got == was => Outcome::Passed { sha256: got },
        // The bytes have changed. The reader says how, where it has
        // something against them.
        Ok(_) => match complaint(path, &open, duration_s) {
            Err(e) => not_read(e),
            Ok(Some(why)) => Outcome::Unreadable(why),
            Ok(None) => Outcome::Changed,
        },
    }
}

/// A file being read, that keeps the first read the drive failed.
///
/// `lofty` gives one error for a file it can make no sense of and for a read
/// that did not come back, and only the first is about the file. So its reads
/// are watched where they are made: an error from the drive is kept here, and
/// one `lofty` raises itself over the bytes it was given, the end of the file
/// arriving early among them, is not. That is the thing itself, where the
/// kind of error is only what usually goes with it.
struct Watched<R> {
    file: R,
    failed: Option<std::io::Error>,
}

impl<R: Read> Read for Watched<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let got = self.file.read(buf);
        if let Err(e) = &got {
            // Interrupted is "ask again", and every reader does.
            if e.kind() != ErrorKind::Interrupted && self.failed.is_none() {
                self.failed = Some(std::io::Error::new(e.kind(), e.to_string()));
            }
        }
        got
    }
}

impl<R: Seek> Seek for Watched<R> {
    /// Not watched. A seek the system refuses is nearly always `lofty`
    /// following a damaged file's own numbers to somewhere that does not
    /// exist, which is about the file; and a drive that has gone is caught
    /// by the look `complaint` takes after a refusal.
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.file.seek(to)
    }
}

/// What the tag reader has against a file: that it will not open, or that it
/// has fallen short of `duration_s`. `None` when it has nothing against it,
/// and `Err` when a read failed, which is nothing against the file either.
fn complaint<R: Read + Seek>(
    path: &Path,
    open: impl Fn(&Path) -> std::io::Result<R>,
    duration_s: Option<f64>,
) -> std::io::Result<Option<String>> {
    // Invariant (D205): a container `lofty` has no reader for is never judged
    // by whether `lofty` opens it. `lofty` knows a file by its extension and
    // refuses every .mkv, .webm, .mov, .avi, .wma, .oga and .alac there is,
    // all of which a folder scan claims (D64). This is the question `lofty`
    // asks itself before it reads, not a list kept here to drift from its
    // own. Such a file is fingerprinted and held to its bytes, nothing more.
    let Some(kind) = FileType::from_path(path) else {
        return Ok(None);
    };
    let mut file = Watched {
        file: open(path)?,
        failed: None,
    };
    let read = Probe::with_file_type(BufReader::new(&mut file), kind).read();
    // Invariant (D270): a film with no sound is not held against for it.
    // `lofty` reads the length of a sound, and refuses an MP4 that has none
    // as it refuses a broken one, so the file's own list of tracks is asked
    // which it is. Such a film is then as one `lofty` has no reader for:
    // fingerprinted, and held to its bytes. A track (.m4a) with no sound has
    // nothing to play, and stays refused.
    let silent = read.is_err()
        && file.failed.is_none()
        && kind == FileType::Mp4
        && localimport::kind_of(path) != Some("audio")
        && mp4::is_silent_film(&mut BufReader::new(&mut file)).unwrap_or(false);
    if let Some(e) = file.failed {
        return Err(e);
    }
    if silent {
        return Ok(None);
    }
    let Ok(tagged) = read else {
        // Refused over bytes that every read gave up. If the drive went in
        // the moment since, the file went with it, and that is not a refusal.
        if !path.is_file() {
            return Err(ErrorKind::NotFound.into());
        }
        return Ok(Some("it will not open any more".into()));
    };
    let now = tagged.properties().duration().as_secs_f64();
    if let Some(was) = duration_s.filter(|d| *d > 1.0) {
        if now > 0.0 && now < was * SHORT_ENOUGH {
            return Ok(Some(format!(
                "it is {} long now, where it was {}",
                clock(now),
                clock(was)
            )));
        }
    }
    Ok(None)
}

/// A row to look at.
#[derive(Debug, Clone)]
struct Row {
    id: i64,
    path: PathBuf,
    sha256: Option<String>,
    duration_s: Option<f64>,
    size: i64,
}

/// One pass over the library: the rows it will look at, settled when it
/// starts, and each handed out once.
///
/// It used to ask the table for "the next rows that are not marked" each
/// time round, and that question never runs out. A file that passes is not
/// marked: it only has `verified_at` moved on, so once every other row was
/// newer it was handed out again, and Check files, which has no budget, read
/// the library in a circle until the app was quit and never said it was done.
/// A missing file is not written at all (#78), and a row on a drive that is
/// out is not looked at (D28), so a batch's worth of either at the head of
/// the order came back every time and nothing behind them was ever checked.
/// So the list is taken once and walked to its end.
struct Pass {
    /// What is left of the list. An iterator, so that taking from it is the
    /// only way to read it: there is no place to forget to move on from.
    rest: std::vec::IntoIter<i64>,
}

impl Pass {
    /// The rows this pass will look at, in the order it will look: never one
    /// already marked, those never hashed first, then the ones checked
    /// longest ago.
    fn begin(conn: &Connection) -> Result<Pass, DbError> {
        let mut st = conn.prepare(
            "SELECT id FROM media WHERE integrity IS NULL
             ORDER BY (sha256 IS NOT NULL), IFNULL(verified_at, 0), id",
        )?;
        let ids = st
            .query_map([], |r| r.get::<_, i64>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Pass {
            rest: ids.into_iter(),
        })
    }

    /// The next rows to look at, as they are when they are taken, or `None`
    /// when the pass is over. Up to `limit` of the list are taken at a time,
    /// and a row that cannot be looked at is passed over, never waited for:
    /// one removed or marked since the pass began, one that will not read,
    /// and one on a drive that is not plugged in (D28).
    ///
    /// A lot with nothing left in it is not handed out; the next is taken
    /// instead. So `None` is the only way a pass ends, and no caller has to
    /// tell an empty lot from the end of the list, which is the mistake the
    /// old loop made.
    ///
    /// `there` is what each root last answered: this runs with the database
    /// held, which is no time to ask a disk (D218).
    fn next(
        &mut self,
        conn: &Connection,
        limit: usize,
        there: &dyn Fn(&str) -> bool,
    ) -> Result<Option<Vec<Row>>, DbError> {
        let mut st = conn.prepare(
            "SELECT r.path AS root, m.relpath, m.sha256, m.duration_s, IFNULL(m.filesize, 0) AS size
             FROM media m JOIN library_roots r ON r.id = m.root_id
             WHERE m.id = ?1 AND m.integrity IS NULL",
        )?;
        loop {
            let batch: Vec<i64> = self.rest.by_ref().take(limit.max(1)).collect();
            if batch.is_empty() {
                return Ok(None);
            }
            let mut rows = Vec::with_capacity(batch.len());
            for id in batch {
                let found = st.query_row([id], |r| {
                    Ok((
                        r.get::<_, String>("root")?,
                        r.get::<_, String>("relpath")?,
                        r.get::<_, Option<String>>("sha256")?,
                        r.get::<_, Option<f64>>("duration_s")?,
                        r.get::<_, i64>("size")?,
                    ))
                });
                let (root, relpath, sha256, duration_s, size) = match found {
                    Ok(row) => row,
                    // Removed, or marked, since the pass began.
                    Err(rusqlite::Error::QueryReturnedNoRows) => continue,
                    // One row that will not read must not end the pass for
                    // everything behind it, on this pass and every one after.
                    Err(e) => {
                        eprintln!("integrity: row {id} will not read: {e}");
                        continue;
                    }
                };
                if !there(&root) {
                    continue;
                }
                rows.push(Row {
                    id,
                    path: Path::new(&root).join(relpath),
                    sha256,
                    duration_s,
                    size,
                });
            }
            if !rows.is_empty() {
                return Ok(Some(rows));
            }
        }
    }
}

/// What a look cost the quiet pass's budget: the file's size when it was
/// read, and nothing when it was not there to read. A missing file is never
/// written down (#78), so it keeps its place at the head of the order, and
/// charging it the size the library has for it spent the whole of every
/// launch's budget on a film that had been moved away. A file a read failed
/// on is not written down either (D205), so it is charged nothing for the
/// same reason: charged, a film that fails late would end every launch's
/// pass where it stands, with nothing behind it ever looked at.
///
/// What that costs, and D205 says so: the bytes before the failure were read
/// and are not counted, so while such a file stands the quiet pass reads it
/// up to the failure at every launch, over and above its budget.
fn bytes_read(outcome: &Outcome, size: i64) -> u64 {
    match outcome {
        Outcome::Missing | Outcome::NotRead(_) => 0,
        _ => size.max(0) as u64,
    }
}

/// What a mark for changed bytes says.
const CHANGED: &str = "its bytes are not the ones this app hashed. A retag looks like this too.";

/// The mark a look puts on a row, with its reason, when it puts one.
fn mark_of(outcome: &Outcome) -> Option<(&str, &str)> {
    match outcome {
        Outcome::Changed => Some(("changed", CHANGED)),
        Outcome::Unreadable(why) => Some(("unreadable", why)),
        _ => None,
    }
}

/// Write what a look came to. A pass that found nothing wrong moves the row's
/// `verified_at` on, which is also what puts it at the back of the queue.
fn record(conn: &Connection, id: i64, outcome: &Outcome) -> Result<(), DbError> {
    match outcome {
        Outcome::Passed { sha256 } => conn.execute(
            "UPDATE media SET sha256 = ?2, verified_at = ?3, integrity = NULL, integrity_note = NULL
             WHERE id = ?1",
            params![id, sha256, db::now()],
        )?,
        // Missing is #78's, not this pass's, and a read that failed says
        // nothing about the file (D205): the row is left exactly as it is.
        Outcome::Missing | Outcome::NotRead(_) => 0,
        Outcome::Changed | Outcome::Unreadable(_) => {
            let (mark, note) = mark_of(outcome).unzip();
            conn.execute(
                "UPDATE media SET integrity = ?2, integrity_note = ?3, verified_at = ?4
                 WHERE id = ?1",
                params![id, mark, note, db::now()],
            )?
        }
    };
    Ok(())
}

/// Write what a pass came to, if the row still is what the pass read: at that
/// path, unmarked, and with the fingerprint the bytes were held to. Says
/// whether it is.
///
/// Invariant (D227): a verdict is written on what was read and on nothing
/// else. A pass takes its rows some at a time and is minutes reading a film,
/// or hours waiting for a queue of downloads. In that time a person accepts
/// a file, or downloads it again onto the same row, or takes a track out and
/// its id is handed to the next one that lands. By its id alone, the old
/// file's verdict marked the good new one as damaged, and what the library
/// offers beside such a mark is to delete it. What is dropped here is only
/// this look: the next pass takes the row as it is then.
///
/// A row another pass has given these very bytes in the meantime stands. So
/// does one that another has marked as this one would: the quiet pass and a
/// check can come to one file at one time, and the later of them still has it
/// to tell of.
fn settle(conn: &Connection, row: &Row, outcome: &Outcome) -> Result<bool, DbError> {
    type Now = (Option<String>, Option<String>, Option<String>);
    let now: Option<Now> = conn
        .query_row(
            "SELECT sha256, integrity, integrity_note FROM media WHERE id = ?1",
            [row.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((sha, mark, note)) = now else {
        return Ok(false);
    };
    let these_bytes = match outcome {
        Outcome::Passed { sha256 } => sha.as_ref() == Some(sha256),
        _ => false,
    };
    if !(sha == row.sha256 || these_bytes) || file_of(conn, row.id)?.as_ref() != Some(&row.path) {
        return Ok(false);
    }
    if mark.is_some() {
        return Ok(mark_of(outcome) == mark.as_deref().zip(note.as_deref()));
    }
    record(conn, row.id, outcome)?;
    Ok(true)
}

/// How many of the files a pass could not read its report names. The library
/// shows them in one notice, each with its path and the system's reason, so
/// the first three in the pass's order are named and the rest are counted.
///
/// Which three is not chance. Nothing is written for a read that failed, so
/// those rows keep their places while every row that passed moves behind
/// them: for as long as the same files keep failing, the three a pass names
/// are the same three every time, and a fourth is named only once one of
/// those is dealt with. How the rest should be found is the owner's call,
/// left open in D205.
const UNREAD_NAMED: usize = 3;

/// A file a pass could not read, for the line that names it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Unread {
    pub path: String,
    /// What the system said when the read failed.
    pub why: String,
}

/// What a pass did.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Report {
    pub looked: usize,
    pub passed: usize,
    pub failed: usize,
    pub missing: usize,
    /// There, and a read of them failed: not checked, and not marked.
    pub unread: usize,
    /// The first of those in the pass's order, by name, `UNREAD_NAMED` at
    /// most. Nothing is written on a row for a read that failed, so this is
    /// the one place a person can learn which file it was (D205): the
    /// library shows them when a check ends, and in a notice from the quiet
    /// pass. A file past those is counted in `unread` and named nowhere.
    pub unread_files: Vec<Unread>,
    /// True when it stopped on its budget with rows still to look at.
    pub more: bool,
}

impl Report {
    /// Count one look at the file at `path`, and say whether it found a
    /// failure to show.
    ///
    /// Invariant (D205): a file a read failed on is counted on its own. It is
    /// not a pass, so the line Check files ends on cannot say everything is
    /// as it was over it, and it is not a failure, so no row is marked for a
    /// drive that was pulled.
    ///
    /// Invariant (D205): and the first `UNREAD_NAMED` of them are named
    /// here, where they are counted. A file that fails every read is never
    /// marked, the release build has no console and writes no log, so a
    /// count alone would leave a person knowing that a file is going bad and
    /// not which. A count alone is what a file past those gets.
    fn count(&mut self, path: &Path, outcome: &Outcome) -> bool {
        self.looked += 1;
        match outcome {
            Outcome::Passed { .. } => self.passed += 1,
            Outcome::Missing => self.missing += 1,
            Outcome::NotRead(why) => {
                self.unread += 1;
                if self.unread_files.len() < UNREAD_NAMED {
                    self.unread_files.push(Unread {
                        path: path.to_string_lossy().into_owned(),
                        why: why.clone(),
                    });
                }
            }
            Outcome::Changed | Outcome::Unreadable(_) => {
                self.failed += 1;
                return true;
            }
        }
        false
    }
}

/// How a pass is run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pace {
    /// After launch, in the background, until the budget is spent.
    Quiet,
    /// Everything, now, because a person asked (the day before a storm).
    Now,
}

/// A moment at which the quiet pass may send the library its report.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Moment {
    /// It has just counted a file it could not read.
    Found,
    /// It has returned.
    Returned,
}

/// Whether the quiet pass sends its report at `moment` (`integrity:quiet`).
///
/// Each report sent replaces the library's notice line, and a pass that sent
/// one for every file it could not read rewrote that line about four times
/// a second for as long as a folder of them lasted, over whatever a person
/// had just been told there. So it is sent only when it has something new
/// to say.
///
/// As a file is found, while the names can still change: that is up to the
/// last name the report keeps, and it is said then because the pass ends
/// minutes later and the app may be shut by then. After that only the count
/// moves, so that is sent once, when the pass returns, and only if it
/// counted more than it named. That is `UNREAD_NAMED` reports and one more a
/// launch at most, however many reads fail.
fn quiet_says(report: &Report, moment: Moment) -> bool {
    match moment {
        Moment::Found => (1..=UNREAD_NAMED).contains(&report.unread),
        Moment::Returned => report.unread > report.unread_files.len(),
    }
}

/// Read the library back, each row once. Returns what it found.
pub async fn sweep(app: &AppHandle, pace: Pace) -> Report {
    let mut report = Report::default();
    let mut read = 0u64;
    let mut pass = {
        let state = app.state::<Db>();
        let conn = state.0.lock().unwrap();
        match Pass::begin(&conn) {
            Ok(pass) => pass,
            Err(e) => {
                eprintln!("integrity: {e}");
                return report;
            }
        }
    };
    loop {
        let rows = {
            let state = app.state::<Db>();
            let conn = state.0.lock().unwrap();
            let presence = app.state::<Presence>();
            match pass.next(&conn, BATCH, &|root| presence.there(root)) {
                Ok(Some(rows)) => rows,
                // The end of the list is the end of the pass, and the only
                // end: a lot is never empty.
                Ok(None) => return report,
                Err(e) => {
                    eprintln!("integrity: {e}");
                    return report;
                }
            }
        };
        for row in rows {
            if pace == Pace::Quiet && read >= LAUNCH_BUDGET_BYTES {
                report.more = true;
                return report;
            }
            // A download has the drive; the check can wait for it.
            while pace == Pace::Quiet && busy(app) {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            let path = row.path.clone();
            let (sha, duration) = (row.sha256.clone(), row.duration_s);
            let limit = (pace == Pace::Quiet).then_some(QUIET_BYTES_A_SECOND);
            let outcome = tauri::async_runtime::spawn_blocking(move || {
                examine_at(&path, sha.as_deref(), duration, limit)
            })
            .await
            .unwrap_or(Outcome::Unreadable("the check itself failed".into()));
            read += bytes_read(&outcome, row.size);
            // Settled before it is counted or told: a look at a file the row
            // no longer names is news about nothing (D227).
            let stands = {
                let state = app.state::<Db>();
                let conn = state.0.lock().unwrap();
                settle(&conn, &row, &outcome).unwrap_or(true)
            };
            let failed = stands && report.count(&row.path, &outcome);
            if let (true, Outcome::NotRead(why)) = (stands, &outcome) {
                // For whoever is running a debug build beside a console.
                eprintln!("integrity: row {} was not read: {why}", row.id);
                // A person is told by the report, which names the first of
                // these and counts the rest. A check they asked for shows it
                // when it ends. The quiet pass marks what it finds and says
                // nothing else, and this file has no mark (D205), so while
                // the report still has a name to add it is said now and not
                // when the pass ends: that is minutes away, the app may be
                // shut by then, and a file that fails every read keeps its
                // place near the head of the order, so it is reached early.
                // Past the last name it is said once more, by `spawn`.
                if pace == Pace::Quiet && quiet_says(&report, Moment::Found) {
                    let _ = app.emit("integrity:quiet", report.clone());
                }
            }
            // The library reads its list of failures again for this, so it is
            // sent for the file that failed, not for every file after it.
            if failed {
                let _ = app.emit("integrity:changed", ());
            }
            tokio::time::sleep(match pace {
                Pace::Quiet => QUIET_GAP,
                Pace::Now => NOW_GAP,
            })
            .await;
        }
        if pace == Pace::Now {
            let _ = app.emit("integrity:progress", report.clone());
        }
    }
}

/// Whether a download is running, so the quiet pass can leave the drive alone.
fn busy(app: &AppHandle) -> bool {
    let state = app.state::<Db>();
    let Ok(conn) = state.0.lock() else {
        return false;
    };
    conn.query_row(
        "SELECT 1 FROM jobs WHERE status = 'running' LIMIT 1",
        [],
        |_| Ok(()),
    )
    .is_ok()
}

/// The quiet pass: after launch, never at it (D95), and it stops for the day
/// when its budget is spent. It marks what it finds and otherwise says
/// nothing, but for the files it could not read: `sweep` sends the library
/// its report as each of the first few is found, and it is sent once more
/// from here when the pass counted more of them than it named.
pub fn spawn(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(START_DELAY).await;
        let report = sweep(&app, Pace::Quiet).await;
        if quiet_says(&report, Moment::Returned) {
            let _ = app.emit("integrity:quiet", report.clone());
        }
        if report.looked > 0 {
            eprintln!(
                "integrity: looked at {} file(s), {} failed, {} not read{}",
                report.looked,
                report.failed,
                report.unread,
                if report.more {
                    ", more next launch"
                } else {
                    ""
                }
            );
            let _ = app.emit("integrity:changed", ());
        }
    });
}

/// Fingerprint a download as it lands (#164): its hash, and a length that
/// matches what the site said it would be. A file that came down short is
/// marked where a person will see it rather than passing as good.
pub fn at_import(app: &AppHandle, media_id: i64, path: &Path, expected_s: Option<f64>) {
    let outcome = examine(path, None, expected_s);
    let state = app.state::<Db>();
    let Ok(conn) = state.0.lock() else { return };
    let _ = record_file(&conn, media_id, path, &outcome);
}

/// `record`, on a row that still names the file that was read (D227). The
/// download that landed can have been taken out of the library while it was
/// hashed, and its id given to the next one.
///
/// A row that has a fingerprint is held to it (D228). The job then fetched
/// nothing: it found the file it was to make, and `record_media` left what
/// was known of it. Written over, a file that had gone bad in its place was
/// good again for having been asked for twice.
fn record_file(conn: &Connection, id: i64, path: &Path, outcome: &Outcome) -> Result<(), DbError> {
    if file_of(conn, id)?.as_deref() != Some(path) {
        return Ok(());
    }
    let hashed: Option<String> =
        conn.query_row("SELECT sha256 FROM media WHERE id = ?1", [id], |r| r.get(0))?;
    match (outcome, hashed) {
        (Outcome::Passed { sha256 }, Some(was)) if was != *sha256 => {
            record(conn, id, &Outcome::Changed)
        }
        _ => record(conn, id, outcome),
    }
}

/// A row a check marked, for the library's line.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Failed {
    pub id: i64,
    pub title: String,
    pub state: String,
    pub note: Option<String>,
    pub path: String,
    /// The link it came from, when a download's `[id]` names it: the offer to
    /// fetch it again (the owner's call).
    pub url: Option<String>,
    /// The file is not there, under a root that is (D28): Download again…
    /// took it and nothing has landed since (D220), or it left by hand. There
    /// is then nothing to accept and nothing to delete.
    pub gone: bool,
}

/// The marked rows, and whether each still has its file, asked with the
/// database let go (D218). On a root that was last heard to be out, nothing
/// is asked and nothing is said to have gone.
pub fn failures(db: &Db, presence: &crate::drives::Presence) -> Result<Vec<Failed>, DbError> {
    let marked = marked(&db.0.lock().unwrap())?;
    Ok(marked
        .into_iter()
        .map(|(f, root, volume)| Failed {
            gone: !presence.out(&root)
                && matches!(Path::new(&f.path).try_exists(), Ok(false))
                && crate::drives::here(&root, volume.as_deref()),
            ..f
        })
        .collect())
}

/// What the database says of the marked rows, each with its root and the
/// drive that remembers.
fn marked(conn: &Connection) -> Result<Vec<(Failed, String, Option<String>)>, DbError> {
    let mut st = conn.prepare(
        "SELECT m.id, m.title, m.integrity, m.integrity_note, r.path AS root, r.volume, m.relpath
         FROM media m JOIN library_roots r ON r.id = m.root_id
         WHERE m.integrity IS NOT NULL ORDER BY m.id",
    )?;
    let rows = st.query_map([], |r| {
        let root: String = r.get("root")?;
        let relpath: String = r.get("relpath")?;
        let path = Path::new(&root).join(relpath);
        let failed = Failed {
            id: r.get("id")?,
            title: r.get("title")?,
            state: r.get("integrity")?,
            note: r.get("integrity_note")?,
            gone: false,
            path: path.to_string_lossy().into_owned(),
            url: None,
        };
        Ok((failed, root, r.get("volume")?))
    })?;
    let mut failed: Vec<_> = rows.filter_map(|r| r.ok()).collect();
    for (f, ..) in &mut failed {
        f.url = crate::again::link_of(conn, Path::new(&f.path))?.map(|(url, _)| url);
    }
    Ok(failed)
}

/// Take a file as it is now: hash it again and clear the mark. What a person
/// presses when they retagged it themselves (the owner's call), and what
/// settles a file marked unreadable, since bytes that match their fingerprint
/// pass from then on (D205).
///
/// A file that is not there, or that a read fails on, is not taken: the row
/// is left as it was and the reason comes back, where this used to write
/// "unreadable" over whatever the mark said and report that it had worked.
pub fn accept(db: &Db, id: i64) -> Result<(), DbError> {
    accept_with(db, id, hash_file)
}

/// The file a row names, when there is such a row.
fn file_of(conn: &Connection, id: i64) -> Result<Option<PathBuf>, DbError> {
    Ok(conn
        .query_row(
            "SELECT r.path, m.relpath FROM media m
             JOIN library_roots r ON r.id = m.root_id WHERE m.id = ?1",
            [id],
            |r| Ok(Path::new(&r.get::<_, String>(0)?).join(r.get::<_, String>(1)?)),
        )
        .optional()?)
}

/// What a row says while a person accepts its file: where that is, what a
/// check made of it, and whether another is on its way to take its place.
#[derive(Debug, PartialEq)]
struct Accepting {
    path: PathBuf,
    sha256: Option<String>,
    mark: Option<String>,
    note: Option<String>,
    coming: bool,
}

fn accepting(conn: &Connection, id: i64) -> Result<Option<Accepting>, DbError> {
    let Some(path) = file_of(conn, id)? else {
        return Ok(None);
    };
    let sql = format!(
        "SELECT sha256, integrity, integrity_note, {} FROM media m WHERE id = ?1",
        crate::library::COMING
    );
    Ok(conn
        .query_row(&sql, [id], |r| {
            Ok(Accepting {
                path,
                sha256: r.get(0)?,
                mark: r.get(1)?,
                note: r.get(2)?,
                coming: r.get(3)?,
            })
        })
        .optional()?)
}

/// `accept`, reading the file with `hash`, which is `hash_file` everywhere
/// but in a test that wants to stand where the read happens.
fn accept_with(
    db: &Db,
    id: i64,
    hash: impl FnOnce(&Path) -> std::io::Result<String>,
) -> Result<(), DbError> {
    // Invariant (D205): the database is never held while a file is read.
    // There is one connection behind one lock, a film is minutes to hash,
    // and every window waits on that lock. So it is taken to find the file,
    // let go for the read, and taken again to write, as the pass does.
    let found = accepting(&db.0.lock().unwrap(), id)?;
    let Some(was) = found else {
        return Ok(());
    };
    let path = &was.path;
    if was.coming {
        return Err(DbError::Io(format!(
            "{} is being downloaded again, so there is nothing to take yet. Cancel that download first to keep a file you have put there.",
            path.display()
        )));
    }
    let sha = hash(path).map_err(|e| {
        DbError::Io(if path.is_file() {
            format!(
                "{} could not be read, so it is left as it was: {e}",
                path.display()
            )
        } else {
            format!("{} is not there to take", path.display())
        })
    })?;
    let conn = db.0.lock().unwrap();
    // The library carried on while the file was read. What was read is
    // written only on a row that still names that file: a row that went is
    // nothing to write on, and an id handed out again is another file's.
    // And only on one that says of it what it said then (D227). Download
    // again… keeps the row and deletes the file, which this goes on reading
    // to its end all the same, and the mark cleared then is the one that
    // offers the download once more.
    match accepting(&conn, id)? {
        Some(now) if now == was => record(&conn, id, &Outcome::Passed { sha256: sha }),
        // Taken already, by a second press that was reading beside this one.
        Some(now)
            if now.path == *path
                && !now.coming
                && now.mark.is_none()
                && now.sha256.as_ref() == Some(&sha) =>
        {
            Ok(())
        }
        Some(now) => Err(DbError::Io(format!(
            "{} {} while it was read, so nothing was taken",
            path.display(),
            if now.path == *path {
                "changed in the library"
            } else {
                "was moved in the library"
            }
        ))),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A root's answer, asked of the disk itself.
    fn on_disk(root: &str) -> bool {
        Path::new(root).is_dir()
    }
    use std::cell::Cell;
    use std::sync::Mutex;

    /// A real, tiny sound file: PCM, mono, 8 kHz, so `lofty` opens it and
    /// reads a length from it, which is what half the check is about.
    fn wav(seconds: f64, fill: u8) -> Vec<u8> {
        let rate = 8_000u32;
        let samples = (rate as f64 * seconds) as u32;
        let mut v = Vec::with_capacity(44 + samples as usize);
        v.extend(b"RIFF");
        v.extend((36 + samples).to_le_bytes());
        v.extend(b"WAVEfmt ");
        v.extend(16u32.to_le_bytes());
        v.extend(1u16.to_le_bytes()); // PCM
        v.extend(1u16.to_le_bytes()); // mono
        v.extend(rate.to_le_bytes());
        v.extend(rate.to_le_bytes()); // bytes a second
        v.extend(1u16.to_le_bytes()); // block align
        v.extend(8u16.to_le_bytes()); // bits a sample
        v.extend(b"data");
        v.extend(samples.to_le_bytes());
        v.extend(std::iter::repeat_n(fill, samples as usize));
        v
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hp-164-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn library(dir: &Path) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(db::schema_for_tests()).unwrap();
        conn.execute(
            "INSERT INTO library_roots (id, label, path) VALUES (1, 'lib', ?1),
                                                               (2, 'drive', 'Z:/not/plugged/in')",
            [dir.to_string_lossy()],
        )
        .unwrap();
        conn
    }

    fn row(
        conn: &Connection,
        id: i64,
        root: i64,
        rel: &str,
        sha: Option<&str>,
        verified: Option<i64>,
    ) {
        conn.execute(
            "INSERT INTO media (id, root_id, relpath, kind, title, sha256, verified_at, added_at)
             VALUES (?1, ?2, ?3, 'audio', ?3, ?4, ?5, 0)",
            params![id, root, rel, sha, verified],
        )
        .unwrap();
    }

    /// The same bytes hash the same, and a file that is not there is missing,
    /// which is #78's business and not a failure here.
    #[test]
    fn a_file_is_what_it_was_until_its_bytes_change() {
        let dir = scratch("hash");
        let f = dir.join("song.wav");
        std::fs::write(&f, wav(30.0, 7)).unwrap();
        let first = hash_file(&f).unwrap();
        assert_eq!(first.len(), 64);
        // Held to a pace, it is the same file and the same hash.
        assert_eq!(hash_file_at(&f, Some(1024 * 1024)).unwrap(), first);
        // Never hashed: this is its fingerprint. Hashed before: it matches.
        assert_eq!(
            examine(&f, None, Some(30.0)),
            Outcome::Passed {
                sha256: first.clone()
            }
        );
        assert_eq!(
            examine(&f, Some(&first), Some(30.0)),
            Outcome::Passed {
                sha256: first.clone()
            }
        );

        // Retagged, or damaged: it opens, it is as long as it was, and its
        // bytes are not the ones that were hashed.
        std::fs::write(&f, wav(30.0, 9)).unwrap();
        assert_eq!(examine(&f, Some(&first), Some(30.0)), Outcome::Changed);
        assert_eq!(
            examine(&dir.join("gone.wav"), Some(&first), None),
            Outcome::Missing
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file that will not open, and one that has lost its tail, are both
    /// unreadable, and each says which.
    #[test]
    fn a_file_that_will_not_open_or_has_gone_short_says_so() {
        let dir = scratch("short");
        let f = dir.join("not-really.mp3");
        std::fs::write(&f, b"this is not an mp3").unwrap();
        match examine(&f, None, None) {
            Outcome::Unreadable(why) => assert!(why.contains("will not open"), "{why}"),
            other => panic!("{other:?}"),
        }

        // The download that came down short: it opens, and it is a minute
        // where the library recorded three.
        let cut = dir.join("cut.wav");
        std::fs::write(&cut, wav(60.0, 3)).unwrap();
        match examine(&cut, None, Some(180.0)) {
            Outcome::Unreadable(why) => assert_eq!(why, "it is 1:00 long now, where it was 3:00"),
            other => panic!("{other:?}"),
        }
        // A second of rounding between what wrote it and what reads it is
        // not short.
        assert!(matches!(
            examine(&cut, None, Some(61.0)),
            Outcome::Passed { .. }
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Never a row already marked, never a drive that is not plugged in
    /// (D28), those never hashed first, then the ones checked longest ago.
    #[test]
    fn the_pass_takes_the_never_hashed_first_and_leaves_an_unplugged_drive_alone() {
        let dir = scratch("order");
        let conn = library(&dir);
        row(&conn, 1, 1, "old.mp3", Some("aa"), Some(10));
        row(&conn, 2, 1, "never.mp3", None, None);
        row(&conn, 3, 1, "fresh.mp3", Some("bb"), Some(999));
        row(&conn, 4, 2, "on-the-drive.mp3", None, None);
        row(&conn, 5, 1, "marked.mp3", Some("cc"), Some(1));
        conn.execute("UPDATE media SET integrity = 'changed' WHERE id = 5", [])
            .unwrap();

        let mut pass = Pass::begin(&conn).unwrap();
        let ids: Vec<i64> = pass
            .next(&conn, 10, &on_disk)
            .unwrap()
            .unwrap()
            .iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(ids, [2, 1, 3]);
        assert!(
            pass.next(&conn, 10, &on_disk).unwrap().is_none(),
            "and then it is over"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Walk a pass the way `sweep` does, writing down `outcome` for every row
    /// it hands out, and return the ids in the order they came. A pass that
    /// takes more lots than the library has, or hands out more rows than it
    /// holds, is the fault itself, so it is stopped there rather than left to
    /// run for ever.
    fn walk(conn: &Connection, outcome: &Outcome) -> Vec<i64> {
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM media", [], |r| r.get(0))
            .unwrap();
        let mut pass = Pass::begin(conn).unwrap();
        let mut seen = Vec::new();
        let mut lots = 0;
        while let Some(batch) = pass.next(conn, BATCH, &on_disk).unwrap() {
            assert!(
                !batch.is_empty(),
                "a lot with nothing in it is not handed out"
            );
            lots += 1;
            assert!(
                lots <= rows / BATCH as i64 + 1,
                "lot {lots} of a library of {rows} rows: the pass would never end"
            );
            for row in batch {
                record(conn, row.id, outcome).unwrap();
                seen.push(row.id);
                assert!(
                    seen.len() as i64 <= rows,
                    "the pass handed out row {} again: it would never end",
                    row.id
                );
            }
        }
        seen
    }

    /// Check files never finished: a file that passes is not marked, only
    /// moved to the back of the order, so asking for "the next rows not
    /// marked" came round to it again and the pass read the library in a
    /// circle. A pass looks at each row once and then it is over.
    #[test]
    fn a_pass_looks_at_each_row_once_and_ends() {
        let dir = scratch("once");
        let conn = library(&dir);
        // More than two lots, and not a whole number of them.
        let n = BATCH as i64 * 2 + 7;
        for id in 1..=n {
            row(&conn, id, 1, &format!("{id}.mp3"), Some("aa"), Some(id));
        }

        let seen = walk(
            &conn,
            &Outcome::Passed {
                sha256: "aa".into(),
            },
        );
        assert_eq!(seen, (1..=n).collect::<Vec<_>>());

        // Nothing was marked, so the next pass has the whole library again.
        assert_eq!(Pass::begin(&conn).unwrap().rest.len() as i64, n);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A missing file is not written down (#78) and a row on a drive that is
    /// out is not looked at (D28), so neither ever leaves the head of the
    /// order. A lot's worth of them used to come back every time: the pass
    /// either never ended or checked nothing behind them, and Check files
    /// said all was well.
    #[test]
    fn rows_it_cannot_look_at_do_not_hold_up_the_ones_behind_them() {
        let dir = scratch("behind");
        let conn = library(&dir);
        let lot = BATCH as i64;
        // First in the order, never hashed: a lot and more on the drive that
        // is out, then a lot and more whose files are missing.
        for id in 1..=lot + 3 {
            row(&conn, id, 2, &format!("out-{id}.mp3"), None, None);
        }
        for id in 101..=101 + lot + 3 {
            row(&conn, id, 1, &format!("missing-{id}.mp3"), None, None);
        }
        // Behind them all, the files that can be checked.
        for id in 201..=205 {
            row(&conn, id, 1, &format!("{id}.mp3"), Some("aa"), Some(id));
        }

        // What `record` does with a missing file: nothing.
        let seen = walk(&conn, &Outcome::Missing);
        assert!(
            seen.iter().all(|id| *id > 100),
            "a drive that is out is left alone"
        );
        let behind: Vec<i64> = seen.iter().copied().filter(|id| *id > 200).collect();
        assert_eq!(
            behind,
            [201, 202, 203, 204, 205],
            "and the rest are reached"
        );
        assert_eq!(seen.len() as i64, lot + 4 + 5, "each of them once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The quiet pass stops for the day when it has read its budget, and a
    /// file that is not there was not read. Charged the size the library
    /// has for it, one film moved away ended every launch's pass at the next
    /// row, for good: it is never written down, so it never leaves the head
    /// of the order.
    #[test]
    fn a_missing_file_costs_the_quiet_pass_nothing() {
        let film = 17 * 1024 * 1024 * 1024;
        assert_eq!(bytes_read(&Outcome::Missing, film), 0);
        // Nor is one a read failed on written down (D205), so a film held
        // open by another program at every launch would do the same.
        let not_read = Outcome::NotRead("the device is not ready".into());
        assert_eq!(bytes_read(&not_read, film), 0);
        for read in [
            Outcome::Passed {
                sha256: "aa".into(),
            },
            Outcome::Changed,
            Outcome::Unreadable("it will not open any more".into()),
        ] {
            assert_eq!(bytes_read(&read, film), film as u64, "{read:?}");
        }
        assert_eq!(bytes_read(&Outcome::Changed, -1), 0, "a size nobody wrote");
    }

    /// One row that will not read, written by something other than this
    /// app, is passed over like one that has gone. It must not end the pass
    /// for everything behind it, this time and every time after.
    #[test]
    fn a_row_that_will_not_read_does_not_end_the_pass() {
        let dir = scratch("unreadable-row");
        let conn = library(&dir);
        row(&conn, 1, 1, "1.mp3", Some("aa"), Some(1));
        row(&conn, 3, 1, "3.mp3", Some("aa"), Some(3));
        // Its path is not text.
        conn.execute(
            "INSERT INTO media (id, root_id, relpath, kind, title, sha256, verified_at, added_at)
             VALUES (2, 1, x'ff00fe', 'audio', 'not text', 'aa', 2, 0)",
            [],
        )
        .unwrap();

        let seen = walk(
            &conn,
            &Outcome::Passed {
                sha256: "aa".into(),
            },
        );
        assert_eq!(seen, [1, 3]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The list is settled when the pass starts, and the library carries on
    /// under it: a row taken out, or marked by something else, before its
    /// turn is passed over.
    #[test]
    fn a_row_removed_or_marked_since_the_pass_began_is_passed_over() {
        let dir = scratch("since");
        let conn = library(&dir);
        for id in 1..=4 {
            row(&conn, id, 1, &format!("{id}.mp3"), Some("aa"), Some(id));
        }
        let mut pass = Pass::begin(&conn).unwrap();
        conn.execute("DELETE FROM media WHERE id = 2", []).unwrap();
        conn.execute("UPDATE media SET integrity = 'changed' WHERE id = 3", [])
            .unwrap();

        let ids: Vec<i64> = pass
            .next(&conn, 10, &on_disk)
            .unwrap()
            .unwrap()
            .iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(ids, [1, 4]);
        assert!(pass.next(&conn, 10, &on_disk).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `accept`, for a test that is about something else. It stands where the
    /// file is read and asks for the database with `try_lock`, so if Accept
    /// ever kept the database for the read again the test fails there. Called
    /// through `accept` itself it would reach the second lock with the first
    /// still held and wait on it for ever, and the run would hang where it
    /// should fail.
    fn take(db: &Db, id: i64) -> Result<(), DbError> {
        accept_with(db, id, |path| {
            assert!(
                db.0.try_lock().is_ok(),
                "the database is held while the file is read"
            );
            hash_file(path)
        })
    }

    /// What each result writes: a pass moves the row on, a failure is kept on
    /// it with its reason, and accepting takes the file as it now is.
    #[test]
    fn a_failure_stays_on_the_row_until_it_is_accepted() {
        let dir = scratch("record");
        let db = Db(Mutex::new(library(&dir)));
        let f = dir.join("song.mp3");
        std::fs::write(&f, b"bytes").unwrap();
        {
            let conn = db.0.lock().unwrap();
            row(&conn, 1, 1, "song.mp3", Some("nottherightone"), Some(1));

            record(&conn, 1, &Outcome::Changed).unwrap();
            let failed = marked(&conn).unwrap();
            assert_eq!(failed.len(), 1);
            assert_eq!(failed[0].0.state, "changed");
            assert!(failed[0].0.note.as_deref().unwrap().contains("retag"));
            assert!(failed[0].0.path.ends_with("song.mp3"));
        }

        take(&db, 1).unwrap();
        let conn = db.0.lock().unwrap();
        assert!(marked(&conn).unwrap().is_empty());
        let (sha, integrity): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT sha256, integrity FROM media WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(sha.as_deref(), Some(hash_file(&f).unwrap().as_str()));
        assert_eq!(integrity, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Everything a check writes on a row, for every row: to see that
    /// nothing was written.
    type Written = (
        i64,
        Option<String>,
        Option<i64>,
        Option<String>,
        Option<String>,
    );
    fn written(conn: &Connection) -> Vec<Written> {
        let mut st = conn
            .prepare(
                "SELECT id, sha256, verified_at, integrity, integrity_note FROM media ORDER BY id",
            )
            .unwrap();
        st.query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
    }

    /// One pass over the library the way `sweep` makes it, without the app:
    /// each row looked at as it is handed out, its file read through `open`,
    /// and what it came to counted and written down. Returns the report.
    ///
    /// Bounded the way `walk` is. A pass that takes more lots than the
    /// library has, or hands out more rows than it holds, is the fault of a
    /// pass that never ends, and a test that waited on one would hang the run
    /// where it should fail it.
    fn pass_through<R: Read + Seek>(db: &Db, open: impl Fn(&Path) -> std::io::Result<R>) -> Report {
        let held: i64 =
            db.0.lock()
                .unwrap()
                .query_row("SELECT COUNT(*) FROM media", [], |r| r.get(0))
                .unwrap();
        let mut pass = Pass::begin(&db.0.lock().unwrap()).unwrap();
        let mut report = Report::default();
        let mut lots = 0;
        loop {
            let rows = {
                let conn = db.0.lock().unwrap();
                pass.next(&conn, BATCH, &on_disk).unwrap()
            };
            let Some(rows) = rows else { break };
            lots += 1;
            assert!(
                lots <= held / BATCH as i64 + 1,
                "lot {lots} of a library of {held} rows: the pass would never end"
            );
            for row in rows {
                let outcome = examine_through(
                    &row.path,
                    &open,
                    row.sha256.as_deref(),
                    row.duration_s,
                    None,
                );
                report.count(&row.path, &outcome);
                assert!(
                    report.looked as i64 <= held,
                    "the pass handed out row {} again: it would never end",
                    row.id
                );
                record(&db.0.lock().unwrap(), row.id, &outcome).unwrap();
            }
        }
        report
    }

    /// A pass over the real files. Returns what is marked afterwards, as
    /// (id, reason).
    fn check(db: &Db) -> Vec<(i64, String)> {
        pass_through(db, |path| std::fs::File::open(path));
        let conn = db.0.lock().unwrap();
        marked(&conn)
            .unwrap()
            .into_iter()
            .map(|(f, ..)| (f.id, f.note.unwrap_or_default()))
            .collect()
    }

    /// `lofty` knows a file by its extension, and has no reader for seven of
    /// the containers a folder scan claims (D64). Every such file was marked
    /// "it will not open any more" by the first pass to reach it, intact and
    /// playing. It is fingerprinted and held to its bytes, which is all this
    /// check can say of it (D205).
    #[test]
    fn a_container_the_tag_reader_cannot_read_is_fingerprinted_not_judged_by_it() {
        let dir = scratch("containers");
        for ext in ["mkv", "webm", "mov", "avi", "wma", "oga", "alac", "MKV"] {
            let f = dir.join(format!("film.{ext}"));
            std::fs::write(&f, b"a film, as far as anything here can tell").unwrap();
            assert!(
                Probe::open(&f).and_then(|p| p.read()).is_err(),
                "{ext}: lofty refuses it, which is why it used to be marked"
            );
            let sha = hash_file(&f).unwrap();
            let passed = Outcome::Passed {
                sha256: sha.clone(),
            };
            // The first pass to reach it: this is its fingerprint, with a
            // length on its row or without one.
            assert_eq!(examine(&f, None, None), passed, "{ext}");
            assert_eq!(examine(&f, None, Some(5400.0)), passed, "{ext}");
            // Every pass after: it is what it was until its bytes change.
            assert_eq!(examine(&f, Some(&sha), Some(5400.0)), passed, "{ext}");
            std::fs::write(&f, b"not the film it was").unwrap();
            assert_eq!(
                examine(&f, Some(&sha), Some(5400.0)),
                Outcome::Changed,
                "{ext}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `lofty` refuses an MP4 with no sound, so a film without any was marked
    /// as one that will not open, while it played (D270).
    #[test]
    fn a_film_with_no_sound_is_not_unreadable_for_it() {
        let dir = scratch("silent");
        let film = mp4::tests::mp4(&[b"vide"], "Beach");
        // The last is named as a stream yt-dlp is making, and is a person's.
        for name in ["film.mp4", "film.m4v", "Race [2021].f1.mp4"] {
            let f = dir.join(name);
            std::fs::write(&f, &film).unwrap();
            assert!(
                Probe::open(&f).and_then(|p| p.read()).is_err(),
                "{name}: lofty refuses it, which is why it used to be marked"
            );
            let sha = hash_file(&f).unwrap();
            let passed = Outcome::Passed {
                sha256: sha.clone(),
            };
            // Found in a folder, with no length known, and downloaded, with
            // the one the site gave.
            assert_eq!(examine(&f, None, None), passed, "{name}");
            assert_eq!(examine(&f, None, Some(5400.0)), passed, "{name}");
            // From then on it is held to its bytes.
            std::fs::write(&f, mp4::tests::mp4(&[b"vide"], "Reach")).unwrap();
            assert_eq!(
                examine(&f, Some(&sha), Some(5400.0)),
                Outcome::Changed,
                "{name}"
            );
            // And one that is damaged is still found: cut short, with a sound
            // that has lost what says how long it is, and with one that the
            // power took as the end of the file was written.
            std::fs::write(&f, &film[..film.len() - 1000]).unwrap();
            assert!(
                matches!(examine(&f, None, None), Outcome::Unreadable(_)),
                "{name}: cut short"
            );
            let mut hurt = mp4::tests::mp4(&[b"soun", b"vide"], "Beach");
            let mdhd = hurt.windows(4).position(|w| w == b"mdhd").unwrap();
            hurt[mdhd..mdhd + 4].copy_from_slice(b"free");
            std::fs::write(&f, hurt).unwrap();
            assert!(
                matches!(examine(&f, None, None), Outcome::Unreadable(_)),
                "{name}: a damaged sound"
            );
            let mut lost = mp4::tests::list_last(&[b"vide", b"soun"], "Beach");
            let zeros = mp4::tests::at(&lost, b"stco") + 20;
            lost[zeros..].fill(0);
            std::fs::write(&f, lost).unwrap();
            assert!(
                matches!(examine(&f, None, None), Outcome::Unreadable(_)),
                "{name}: a sound that was lost"
            );
        }
        // A track with no sound in it is not a film without any.
        let f = dir.join("song.m4a");
        std::fs::write(&f, &film).unwrap();
        assert!(matches!(examine(&f, None, None), Outcome::Unreadable(_)));
        // A read the drive fails is no verdict, whoever was reading (D205):
        // failed at any point on the way, the film is not read, until there
        // is nothing left to fail.
        let f = dir.join("film.mp4");
        std::fs::write(&f, &film).unwrap();
        let mut answers: Vec<_> = (0..200_000)
            .step_by(499)
            .map(
                |left| match examine_through(&f, Pulled::after(left), None, None, None) {
                    Outcome::NotRead(_) => "not read",
                    Outcome::Passed { .. } => "passed",
                    _ => "a verdict",
                },
            )
            .collect();
        answers.dedup();
        assert_eq!(answers, ["not read", "passed"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Accept cleared the mark and nothing else, so the next pass found the
    /// same short download, or the same file `lofty` refuses, and marked it
    /// again: it held only for a file that had changed. Bytes that are still
    /// the ones fingerprinted pass (D205), so what a person took stays taken,
    /// and it is those bytes that were taken, not the file for ever.
    #[test]
    fn an_accepted_file_stays_accepted_until_its_bytes_change() {
        let dir = scratch("accepted");
        let db = Db(Mutex::new(library(&dir)));
        // A download that came down at a minute where the site said three,
        // and a file the tag reader will not open.
        std::fs::write(dir.join("cut.wav"), wav(60.0, 3)).unwrap();
        std::fs::write(dir.join("odd.mp3"), b"this is not an mp3").unwrap();
        {
            let conn = db.0.lock().unwrap();
            row(&conn, 1, 1, "cut.wav", None, None);
            row(&conn, 2, 1, "odd.mp3", None, None);
            conn.execute("UPDATE media SET duration_s = 180 WHERE id = 1", [])
                .unwrap();
        }
        let short = (1, "it is 1:00 long now, where it was 3:00".to_string());
        let shut = (2, "it will not open any more".to_string());
        assert_eq!(check(&db), [short.clone(), shut.clone()]);
        // A marked row is left alone, so another pass changes nothing.
        assert_eq!(check(&db), [short, shut.clone()]);

        take(&db, 1).unwrap();
        take(&db, 2).unwrap();
        // The pass after the press, and the one after that.
        assert_eq!(check(&db), []);
        assert_eq!(check(&db), []);

        // Shorter again, and still not an MP3: neither is what was taken.
        std::fs::write(dir.join("cut.wav"), wav(50.0, 4)).unwrap();
        std::fs::write(dir.join("odd.mp3"), b"nor is this one").unwrap();
        assert_eq!(
            check(&db),
            [
                (1, "it is 0:50 long now, where it was 3:00".to_string()),
                shut
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file on a drive that stops answering: it gives up `left` bytes and
    /// then every read of it fails, as a read does when a stick is pulled or
    /// a share drops.
    struct Pulled {
        file: std::fs::File,
        left: usize,
    }

    impl Pulled {
        /// How `examine_through` is handed a file that fails after `left`.
        fn after(left: usize) -> impl Fn(&Path) -> std::io::Result<Pulled> {
            move |path| {
                Ok(Pulled {
                    file: std::fs::File::open(path)?,
                    left,
                })
            }
        }
    }

    impl Read for Pulled {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.left == 0 {
                return Err(std::io::Error::other("the device is not ready"));
            }
            let most = buf.len().min(self.left);
            let got = self.file.read(&mut buf[..most])?;
            self.left -= got;
            Ok(got)
        }
    }

    impl Seek for Pulled {
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            self.file.seek(to)
        }
    }

    /// A drive pulled part way through a film, or a file another program is
    /// holding, was written down as "unreadable", and a marked row is skipped
    /// by every pass after, so it stayed for good on a healthy file. A read
    /// that failed is no verdict (D205): wherever it fails, the file is not
    /// read, and when it has gone with its drive it is missing.
    #[test]
    fn a_read_that_failed_is_not_a_verdict_about_the_file() {
        let dir = scratch("pulled");
        let f = dir.join("film.wav");
        std::fs::write(&f, wav(30.0, 7)).unwrap();
        let sha = hash_file(&f).unwrap();
        let not_read = |outcome: Outcome, at: &str| match outcome {
            Outcome::NotRead(why) => assert!(why.contains("not ready"), "{at}: {why}"),
            other => panic!("{at}: {other:?}"),
        };

        // Never fingerprinted, and the tag reader's first read fails.
        not_read(
            examine_through(&f, Pulled::after(0), None, Some(30.0), None),
            "the tag reader's read",
        );
        // The tag reader gets all it asks for, and the hash after it does
        // not: the file is opened once for each.
        let opens = Cell::new(0);
        let second = |path: &Path| {
            opens.set(opens.get() + 1);
            Pulled::after(if opens.get() == 1 {
                usize::MAX
            } else {
                100_000
            })(path)
        };
        not_read(
            examine_through(&f, second, None, Some(30.0), None),
            "the first hash",
        );
        assert_eq!(opens.get(), 2, "it had got as far as the hash");
        // Fingerprinted, and pulled part way through the hash.
        not_read(
            examine_through(&f, Pulled::after(100_000), Some(&sha), Some(30.0), None),
            "a later hash",
        );
        // Fingerprinted and since changed: the hash comes back whole and
        // different, and the read that fails is the tag reader's after it.
        opens.set(0);
        let second = |path: &Path| {
            opens.set(opens.get() + 1);
            Pulled::after(if opens.get() == 1 { usize::MAX } else { 0 })(path)
        };
        not_read(
            examine_through(&f, second, Some("nottheseones"), Some(30.0), None),
            "the tag reader's read, after the hash",
        );
        assert_eq!(opens.get(), 2, "it had got as far as the tag reader");
        // It will not even open: another program has it.
        let held = |_: &Path| Err::<Pulled, _>(std::io::Error::other("the device is not ready"));
        not_read(examine_through(&f, held, None, None, None), "the open");
        not_read(
            examine_through(&f, held, Some(&sha), None, None),
            "the open",
        );

        // Nothing was wrong with the file: read whole, it is what it was.
        assert_eq!(
            examine(&f, Some(&sha), Some(30.0)),
            Outcome::Passed {
                sha256: sha.clone()
            }
        );

        // The drive went, and the file with it: that is a missing file.
        let gone = |path: &Path| {
            std::fs::remove_file(path).unwrap();
            Err::<Pulled, _>(std::io::Error::other("the device is not ready"))
        };
        assert_eq!(
            examine_through(&f, gone, Some(&sha), None, None),
            Outcome::Missing
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file on a drive that goes between two reads: every read it is asked
    /// for comes back, and the first seek after takes the file with it.
    struct Unplugged {
        file: std::fs::File,
        path: PathBuf,
    }

    impl Read for Unplugged {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.file.read(buf)
        }
    }

    impl Seek for Unplugged {
        fn seek(&mut self, _: SeekFrom) -> std::io::Result<u64> {
            let _ = std::fs::remove_file(&self.path);
            Err(std::io::Error::other("the device is not ready"))
        }
    }

    /// No read failed, so nothing was kept by the watch on them, and `lofty`
    /// reports a refused seek the way it reports a file it can make no sense
    /// of. The look taken after a refusal is what tells the two apart: the
    /// file went with its drive, and that is a missing file.
    #[test]
    fn a_drive_that_went_at_a_seek_is_a_missing_file_not_an_unreadable_one() {
        let dir = scratch("unplugged");
        let f = dir.join("film.wav");
        std::fs::write(&f, wav(30.0, 7)).unwrap();
        let unplugged = |path: &Path| {
            Ok(Unplugged {
                file: std::fs::File::open(path)?,
                path: path.to_path_buf(),
            })
        };
        assert_eq!(
            examine_through(&f, unplugged, None, Some(30.0), None),
            Outcome::Missing
        );
        assert!(!f.exists(), "the tag reader did seek, and the file went");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The other side of the same line: a file `lofty` refuses over bytes it
    /// was given is unreadable, and that includes one whose end comes before
    /// its own header says it should. No read failed; the file is short.
    #[test]
    fn a_file_the_tag_reader_refuses_with_every_read_answered_is_still_unreadable() {
        let dir = scratch("refused");
        let f = dir.join("cut-off.wav");
        std::fs::write(&f, &wav(30.0, 7)[..20]).unwrap();
        // Through a drive that never fails a read, however far it goes.
        match examine_through(&f, Pulled::after(usize::MAX), None, None, None) {
            Outcome::Unreadable(why) => assert_eq!(why, "it will not open any more"),
            other => panic!("{other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What is written for a file that was not read: nothing, so it keeps
    /// its place and the next pass takes it again; and it is counted on its
    /// own, as neither a pass nor a failure.
    #[test]
    fn a_file_that_was_not_read_is_left_as_it_was_and_counted_apart() {
        let dir = scratch("not-read");
        let conn = library(&dir);
        row(&conn, 1, 1, "film.wav", Some("aa"), Some(7));
        row(&conn, 2, 1, "never.wav", None, None);
        let before = written(&conn);
        let not_read = Outcome::NotRead("the device is not ready".into());
        record(&conn, 1, &not_read).unwrap();
        record(&conn, 2, &not_read).unwrap();
        assert_eq!(written(&conn), before);
        assert!(marked(&conn).unwrap().is_empty());
        let next: Vec<i64> = Pass::begin(&conn).unwrap().rest.collect();
        assert_eq!(next, [2, 1], "both are taken again, in the order they had");

        let film = dir.join("film.wav");
        let named = vec![Unread {
            path: film.to_string_lossy().into_owned(),
            why: "the device is not ready".into(),
        }];
        let mut report = Report::default();
        assert!(
            !report.count(&film, &not_read),
            "there is nothing to show on a row"
        );
        assert_eq!(
            report,
            Report {
                looked: 1,
                unread: 1,
                unread_files: named.clone(),
                ..Report::default()
            }
        );
        // One of each of the others, to see none of them lands in its place,
        // or is named as a file that was not read.
        let other = dir.join("other.wav");
        assert!(!report.count(
            &other,
            &Outcome::Passed {
                sha256: "aa".into()
            }
        ));
        assert!(!report.count(&other, &Outcome::Missing));
        assert!(report.count(&other, &Outcome::Changed));
        assert!(report.count(
            &other,
            &Outcome::Unreadable("it will not open any more".into())
        ));
        assert_eq!(
            report,
            Report {
                looked: 5,
                passed: 1,
                failed: 2,
                missing: 1,
                unread: 1,
                unread_files: named,
                more: false
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file that fails every read, a bad sector under it, is never marked
    /// (D205), and the release build has no console and no log. So the report
    /// carries which files were not read and why, for the line that ends a
    /// check and for the quiet pass: a count alone would tell a person that a
    /// file is going bad and not which. The first few are named and the rest
    /// counted, since the library shows them in one notice.
    #[test]
    fn a_file_that_was_not_read_is_named_in_the_report() {
        let dir = scratch("named");
        let mut report = Report::default();
        let crc = "Data error (cyclic redundancy check). (os error 23)";
        for n in 1..=UNREAD_NAMED + 2 {
            report.count(
                &dir.join(format!("film {n}.mp4")),
                &Outcome::NotRead(crc.into()),
            );
        }
        assert_eq!(report.unread, UNREAD_NAMED + 2, "every one is counted");
        let names: Vec<&str> = report
            .unread_files
            .iter()
            .map(|f| f.path.as_str())
            .collect();
        let first: Vec<String> = (1..=UNREAD_NAMED)
            .map(|n| {
                dir.join(format!("film {n}.mp4"))
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, first, "the first of them are named, in order");
        assert!(report.unread_files.iter().all(|f| f.why == crc));

        // As the library is sent it: `doneLine` and `quietLine` in
        // src/lib/integrity.ts read these names.
        let sent = serde_json::to_value(&report).unwrap();
        assert_eq!(sent["unread"], UNREAD_NAMED + 2);
        assert_eq!(sent["unread_files"][0]["path"], first[0].as_str());
        assert_eq!(sent["unread_files"][0]["why"], crc);
        assert_eq!(sent["unread_files"].as_array().unwrap().len(), UNREAD_NAMED);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What the quiet pass sends the library over a pass that could not read
    /// `unread` files, with one it could read after each: every report it
    /// sends, in order. `quiet_says` is asked where `sweep` asks it, after a
    /// file that was not read is counted, and where `spawn` asks it, when
    /// the pass has returned.
    fn quiet_reports(unread: usize) -> Vec<Report> {
        let mut report = Report::default();
        let mut sent = Vec::new();
        for n in 1..=unread {
            let film = PathBuf::from(format!("film {n}.mp4"));
            report.count(&film, &Outcome::NotRead("the device is not ready".into()));
            if quiet_says(&report, Moment::Found) {
                sent.push(report.clone());
            }
            let song = PathBuf::from(format!("song {n}.mp3"));
            report.count(
                &song,
                &Outcome::Passed {
                    sha256: "aa".into(),
                },
            );
        }
        if quiet_says(&report, Moment::Returned) {
            sent.push(report.clone());
        }
        sent
    }

    /// The quiet pass sent its whole report for every file it could not
    /// read, a quarter second apart, and each one replaces the library's
    /// notice line: a folder of 2,000 that refuse a read held that line for
    /// more than eight minutes of every launch. It says so while there is a
    /// name to add, and once more when it returns if there were more than
    /// it named.
    #[test]
    fn the_quiet_pass_says_what_it_could_not_read_a_few_times_not_once_a_file() {
        // Nothing unread, nothing said: not as it goes, and not at the end.
        assert!(quiet_reports(0).is_empty());
        assert!(!quiet_says(&Report::default(), Moment::Found));
        assert!(!quiet_says(&Report::default(), Moment::Returned));

        // Up to the last name the report keeps, each is said as it is found,
        // and the end has nothing to add.
        for unread in 1..=UNREAD_NAMED {
            let sent = quiet_reports(unread);
            let names: Vec<usize> = sent.iter().map(|r| r.unread_files.len()).collect();
            assert_eq!(names, (1..=unread).collect::<Vec<_>>(), "{unread} unread");
            assert_eq!(sent.last().unwrap().unread, unread);
        }

        // Past it only the count moves, and that is said once, at the end,
        // however many there were.
        for unread in [UNREAD_NAMED + 1, UNREAD_NAMED + 2, 2_000] {
            let sent = quiet_reports(unread);
            assert_eq!(sent.len(), UNREAD_NAMED + 1, "{unread} unread");
            let counts: Vec<usize> = sent.iter().map(|r| r.unread).collect();
            let mut said: Vec<usize> = (1..=UNREAD_NAMED).collect();
            said.push(unread);
            assert_eq!(counts, said, "the last one counts them all");
            assert_eq!(sent.last().unwrap().unread_files.len(), UNREAD_NAMED);
        }
    }

    /// The whole road, with a real file: a pass over a library where another
    /// program holds one file. The row is left as it was, the other file is
    /// checked, and what comes out names the held file with what the system
    /// said about it.
    #[test]
    fn a_pass_names_the_file_it_could_not_read_and_checks_the_rest() {
        let dir = scratch("pass-names");
        let db = Db(Mutex::new(library(&dir)));
        std::fs::write(dir.join("held.wav"), wav(2.0, 1)).unwrap();
        std::fs::write(dir.join("free.wav"), wav(2.0, 2)).unwrap();
        {
            let conn = db.0.lock().unwrap();
            row(&conn, 1, 1, "held.wav", None, None);
            row(&conn, 2, 1, "free.wav", None, None);
        }
        let before = written(&db.0.lock().unwrap());
        let held = dir.join("held.wav");
        let in_use = "it is being used by another process";
        let report = pass_through(&db, |path| {
            if path == held {
                Err(std::io::Error::other(in_use))
            } else {
                std::fs::File::open(path)
            }
        });
        assert_eq!(
            (report.looked, report.passed, report.unread, report.failed),
            (2, 1, 1, 0)
        );
        assert_eq!(
            report.unread_files,
            [Unread {
                path: held.to_string_lossy().into_owned(),
                why: in_use.into()
            }]
        );
        {
            let conn = db.0.lock().unwrap();
            assert_eq!(written(&conn)[0], before[0], "the held row is untouched");
            assert!(marked(&conn).unwrap().is_empty(), "and nothing is marked");
        }

        // Let go, the next pass reads it and has nothing to name.
        let report = pass_through(&db, |path| std::fs::File::open(path));
        assert_eq!((report.passed, report.unread), (2, 0));
        assert!(report.unread_files.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Accept read the whole file with the database locked, and there is one
    /// lock: every window waited on it for the length of a film. It is let go
    /// for the read (D205). `try_lock`, never `lock`: with the database held
    /// this has to fail where it stands, not wait for ever.
    #[test]
    fn accept_lets_the_database_go_while_it_reads_the_file() {
        let dir = scratch("accept-lock");
        let db = Db(Mutex::new(library(&dir)));
        let f = dir.join("film.mp3");
        std::fs::write(&f, b"a film's worth of bytes").unwrap();
        {
            let conn = db.0.lock().unwrap();
            row(&conn, 1, 1, "film.mp3", Some("nottherightone"), Some(1));
            record(&conn, 1, &Outcome::Changed).unwrap();
        }

        let read = Cell::new(false);
        accept_with(&db, 1, |path| {
            assert!(
                db.0.try_lock().is_ok(),
                "the database is held while the file is read"
            );
            read.set(true);
            hash_file(path)
        })
        .unwrap();
        assert!(read.get(), "and the file was read");

        let conn = db.0.lock().unwrap();
        assert_eq!(
            written(&conn)[0].1.as_deref(),
            Some(hash_file(&f).unwrap().as_str())
        );
        assert!(marked(&conn).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Accept on a file it could not read wrote "unreadable" over whatever
    /// the mark said and told the library it had worked. It takes nothing it
    /// did not read: the row is left as it was, and the reason comes back.
    #[test]
    fn accept_does_not_take_a_file_it_could_not_read() {
        let dir = scratch("accept-unread");
        let db = Db(Mutex::new(library(&dir)));
        std::fs::write(dir.join("song.mp3"), b"bytes").unwrap();
        {
            let conn = db.0.lock().unwrap();
            row(&conn, 1, 1, "song.mp3", Some("was"), Some(1));
            row(&conn, 2, 1, "gone.mp3", Some("was"), Some(1));
            record(&conn, 1, &Outcome::Changed).unwrap();
            record(&conn, 2, &Outcome::Changed).unwrap();
        }
        let before = written(&db.0.lock().unwrap());

        // There, and the read fails.
        let pulled = |_: &Path| Err(std::io::Error::other("the device is not ready"));
        let why = accept_with(&db, 1, pulled).unwrap_err().to_string();
        assert!(why.contains("song.mp3 could not be read"), "{why}");
        assert!(why.contains("the device is not ready"), "{why}");
        // Not there at all.
        let why = accept(&db, 2).unwrap_err().to_string();
        assert!(why.contains("gone.mp3 is not there to take"), "{why}");

        assert_eq!(written(&db.0.lock().unwrap()), before);
        // A row that is not in the library is nothing to take, as before.
        accept(&db, 99).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D227: a pass holds a row for minutes, and by the time it has read the
    /// file the row can be about another one. Its verdict is written only on
    /// what it read.
    #[test]
    fn a_verdict_is_written_only_on_what_was_read() {
        let dir = scratch("settle");
        let conn = library(&dir);
        for name in ["a.mp3", "b.mp3"] {
            std::fs::write(dir.join(name), b"bytes").unwrap();
        }
        let start = || {
            conn.execute("DELETE FROM media", []).unwrap();
            row(&conn, 1, 1, "a.mp3", Some("old"), Some(1));
            let mut pass = Pass::begin(&conn).unwrap();
            pass.next(&conn, 32, &on_disk).unwrap().unwrap().remove(0)
        };
        let sql = |s: &str| conn.execute(s, []).unwrap();
        let changed = Outcome::Changed;
        let passed = |sha: &str| Outcome::Passed { sha256: sha.into() };

        // Nothing happened meanwhile: it is written, and counted.
        let held = start();
        assert!(settle(&conn, &held, &changed).unwrap());
        assert_eq!(written(&conn)[0].3.as_deref(), Some("changed"));
        // The quiet pass and a check came to it together: the second has the
        // same to say, and says it. Of another reason it is not the one.
        let after = written(&conn);
        assert!(settle(&conn, &held, &changed).unwrap());
        let short = Outcome::Unreadable("short".into());
        assert!(!settle(&conn, &held, &short).unwrap());
        assert!(!settle(&conn, &held, &passed("old")).unwrap());
        assert_eq!(written(&conn), after);

        // Accepted, or downloaded again onto its own row: the fingerprint is
        // the new bytes', and the old verdict is about bytes that are gone.
        for new in [
            "UPDATE media SET sha256 = 'new'",
            "UPDATE media SET sha256 = NULL",
            // Marked by another pass, or by Download again… as deleted.
            "UPDATE media SET integrity = 'unreadable', integrity_note = 'deleted'",
            // The id is another track's now, never hashed or hashed alike.
            "UPDATE media SET relpath = 'b.mp3'",
            "DELETE FROM media",
        ] {
            for outcome in [&changed, &passed("old")] {
                let held = start();
                sql(new);
                let before = written(&conn);
                assert!(!settle(&conn, &held, outcome).unwrap(), "{new}");
                assert_eq!(written(&conn), before, "{new}");
            }
        }

        // Another pass got there first with the same bytes: that is the same
        // news, and it stands.
        conn.execute("DELETE FROM media", []).unwrap();
        row(&conn, 1, 1, "a.mp3", None, None);
        let mut pass = Pass::begin(&conn).unwrap();
        let held = pass.next(&conn, 32, &on_disk).unwrap().unwrap().remove(0);
        sql("UPDATE media SET sha256 = 'these'");
        assert!(settle(&conn, &held, &passed("these")).unwrap());
        assert!(!settle(&conn, &held, &passed("others")).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D227: a film taken out of the library while it is hashed as it lands,
    /// and its id given to the song that landed next.
    #[test]
    fn a_landing_is_fingerprinted_on_its_own_row_only() {
        let dir = scratch("landing");
        let conn = library(&dir);
        row(&conn, 1, 1, "song.mp3", None, None);
        let passed = |sha: &str| Outcome::Passed { sha256: sha.into() };
        let before = written(&conn);
        record_file(&conn, 1, &dir.join("film.mp4"), &passed("film's")).unwrap();
        record_file(&conn, 2, &dir.join("film.mp4"), &passed("film's")).unwrap();
        assert_eq!(written(&conn), before);
        let song = dir.join("song.mp3");
        record_file(&conn, 1, &song, &passed("song's")).unwrap();
        let now = || written(&conn).remove(0);
        assert_eq!(now().1.as_deref(), Some("song's"));

        // D228: asked for again, the job finds that file and fetches none.
        // Its bytes are not the ones that were hashed, so it is marked, and
        // the fingerprint it is held to stays.
        record_file(&conn, 1, &song, &passed("rotten")).unwrap();
        assert_eq!(now().1.as_deref(), Some("song's"));
        assert_eq!(now().3.as_deref(), Some("changed"));
        // Put right by hand, it passes, and the mark goes.
        record_file(&conn, 1, &song, &passed("song's")).unwrap();
        assert_eq!(now().3, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D228: Accept pressed twice reads the file twice, and the first to end
    /// has taken it. The second says no more than that.
    #[test]
    fn accept_pressed_twice_is_accepted() {
        let dir = scratch("accept-twice");
        let db = Db(Mutex::new(library(&dir)));
        std::fs::write(dir.join("song.mp3"), b"bytes").unwrap();
        {
            let conn = db.0.lock().unwrap();
            row(&conn, 1, 1, "song.mp3", Some("was"), Some(1));
            record(&conn, 1, &Outcome::Changed).unwrap();
        }
        accept_with(&db, 1, |path| {
            accept(&db, 1).unwrap();
            hash_file(path)
        })
        .unwrap();
        // Taken by the other as something else, it is not what was read here.
        let why = accept_with(&db, 1, |_| {
            accept(&db, 1).unwrap();
            db.0.lock()
                .unwrap()
                .execute("UPDATE media SET sha256 = 'other'", [])
                .unwrap();
            Ok("mine".into())
        });
        assert!(why.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D220, D227: Download again… deletes the file and keeps the row, and a
    /// file open for reading is read to its end after that. The mark it left
    /// is what offers the download once more, so an Accept that was still
    /// reading must not clear it.
    #[test]
    fn accept_does_not_clear_the_mark_of_a_file_deleted_under_it() {
        let dir = scratch("accept-again");
        let db = Db(Mutex::new(library(&dir)));
        std::fs::write(dir.join("song.mp3"), b"bytes").unwrap();
        let sql = |s: &str| db.0.try_lock().unwrap().execute(s, []).unwrap();
        {
            let conn = db.0.lock().unwrap();
            row(&conn, 1, 1, "song.mp3", Some("was"), Some(1));
            record(&conn, 1, &Outcome::Changed).unwrap();
        }
        let queue = || {
            sql("UPDATE media SET integrity = 'unreadable', integrity_note = 'deleted'");
            sql(
                "INSERT INTO jobs (url, status, replaces, created_at, updated_at)
                 VALUES ('https://x', 'queued', 1, 0, 0)",
            );
        };
        let mark = || written(&db.0.try_lock().unwrap()).remove(0);

        let why = accept_with(&db, 1, |path| {
            let sha = hash_file(path);
            queue();
            sha
        })
        .unwrap_err()
        .to_string();
        assert!(why.contains("changed in the library while"), "{why}");
        assert_eq!(mark().3.as_deref(), Some("unreadable"));

        // Pressed while that download is on its way: nothing is read.
        let why = accept_with(&db, 1, |_| panic!("read for nothing"))
            .unwrap_err()
            .to_string();
        assert!(why.contains("is being downloaded again"), "{why}");

        // Cancelled, and a file put back by hand: that one can be taken.
        sql("DELETE FROM jobs");
        accept(&db, 1).unwrap();
        assert_eq!(mark().3, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With the database let go for the read, the library carries on under
    /// it. What was read is written only on the row that still names that
    /// file: SQLite hands the highest id out again, so a track taken out and
    /// a download landing during the read must not be given the old file's
    /// fingerprint, or have its own mark cleared.
    #[test]
    fn accept_writes_only_on_the_row_that_still_names_the_file_it_read() {
        let dir = scratch("accept-moved");
        let db = Db(Mutex::new(library(&dir)));
        std::fs::write(dir.join("old.mp3"), b"bytes").unwrap();
        std::fs::write(dir.join("new.mp3"), b"other bytes").unwrap();
        {
            let conn = db.0.lock().unwrap();
            row(&conn, 1, 1, "old.mp3", Some("was"), Some(1));
            record(&conn, 1, &Outcome::Changed).unwrap();
        }
        let short = Outcome::Unreadable("it is 1:00 long now, where it was 3:00".into());

        // Taken out during the read, and its id given to a download that
        // came down short.
        let why = accept_with(&db, 1, |path| {
            let conn = db.0.try_lock().expect("the database is let go");
            conn.execute("DELETE FROM media WHERE id = 1", []).unwrap();
            row(&conn, 1, 1, "new.mp3", None, None);
            record(&conn, 1, &short).unwrap();
            hash_file(path)
        })
        .unwrap_err()
        .to_string();
        assert!(why.contains("nothing was taken"), "{why}");
        {
            let conn = db.0.lock().unwrap();
            let (_, sha, _, integrity, _) = written(&conn).remove(0);
            assert_eq!(
                (sha, integrity.as_deref()),
                (None, Some("unreadable")),
                "the row that has the id now is as it was"
            );
        }

        // Taken out and nothing in its place: there is no row to write on.
        accept_with(&db, 1, |path| {
            let conn = db.0.try_lock().expect("the database is let go");
            conn.execute("DELETE FROM media WHERE id = 1", []).unwrap();
            hash_file(path)
        })
        .unwrap();
        assert!(written(&db.0.lock().unwrap()).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
