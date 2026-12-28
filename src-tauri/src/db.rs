//! SQLite: library, playlists, job queue.
//!
//! Raw `rusqlite`, not `tauri-plugin-sql`. The plugin exists to let the
//! frontend run SQL over IPC, which is precisely what we don't want — same
//! reasoning that removed the webview's shell permissions. SQL stays in Rust.
//!
//! **WAL is the point** (D10). The job queue has to survive a hard power loss,
//! which is the whole reason this app exists rather than a folder of files.

use rusqlite::{Connection, OptionalExtension};
use std::path::PathBuf;
use std::sync::Mutex;

/// The one connection, behind one lock, and the thread that serves every
/// window takes it too. So nothing waits on a disk with it held (D218): read
/// the paths, let it go, ask, and take it again to write.
pub struct Db(pub Mutex<Connection>);

/// Give a test's bare connection to something that takes the database whole.
#[cfg(test)]
pub fn lend<T>(conn: &mut Connection, f: impl FnOnce(&Db) -> T) -> T {
    let spare = Connection::open_in_memory().unwrap();
    let db = Db(Mutex::new(std::mem::replace(conn, spare)));
    let out = f(&db);
    *conn = db.0.into_inner().unwrap();
    out
}

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("database: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("{0}")]
    Io(String),
}

impl serde::Serialize for DbError {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

/// The schema from architecture.md. One migration — there is no deployed data
/// yet, so this ships whole rather than as a chain. The columns that exist
/// purely to avoid a painful retrofit (`profile_id` per O9, `library_roots` +
/// `relpath` per D28, `media.title` per D34) are the reason it was worth
/// getting right before the first migration was written.
const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS library_roots (
  id            INTEGER PRIMARY KEY,
  label         TEXT NOT NULL,
  path          TEXT UNIQUE NOT NULL,
  is_removable  INTEGER NOT NULL DEFAULT 0,
  last_seen_at  INTEGER,
  -- The drive it is on, by the serial that follows a flash drive from one
  -- letter to the next, and where on that drive (D28, D143). Written while
  -- the root is there, read when it is not.
  volume        TEXT,
  volume_rel    TEXT
);

CREATE TABLE IF NOT EXISTS sources (
  id            INTEGER PRIMARY KEY,
  url           TEXT UNIQUE NOT NULL,
  extractor     TEXT NOT NULL,
  title         TEXT,
  uploader      TEXT,
  upload_date   TEXT,
  duration_s    INTEGER,
  thumb_path    TEXT,
  info_json     TEXT,
  added_at      INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS eq_presets (
  id            INTEGER PRIMARY KEY,
  name          TEXT NOT NULL,
  preamp_db     REAL NOT NULL DEFAULT 0,
  bands_db      TEXT NOT NULL,
  is_builtin    INTEGER DEFAULT 0,
  created_at    INTEGER NOT NULL,
  -- 1: a track's own EQ (#121), which its media.eq_preset_id points at and
  -- the list a person picks from leaves out.
  for_track     INTEGER NOT NULL DEFAULT 0
);

-- (root_id, relpath), never an absolute path (D28): an external drive that
-- comes back as a different letter must not orphan the library.
CREATE TABLE IF NOT EXISTS media (
  id            INTEGER PRIMARY KEY,
  source_id     INTEGER REFERENCES sources(id) ON DELETE CASCADE,
  root_id       INTEGER NOT NULL REFERENCES library_roots(id),
  relpath       TEXT NOT NULL,
  kind          TEXT NOT NULL CHECK (kind IN ('audio','video')),
  title         TEXT NOT NULL,
  uploader      TEXT,
  duration_s    REAL,
  container     TEXT,
  bitrate_kbps  INTEGER,
  filesize      INTEGER,
  sha256        TEXT,
  verified_at   INTEGER,
  -- What the last check made of it (#164, D142): NULL is fine, 'changed' is
  -- bytes that are not the ones hashed, 'unreadable' will not open or has
  -- gone short. The note says which, in words.
  integrity     TEXT,
  integrity_note TEXT,
  eq_preset_id  INTEGER REFERENCES eq_presets(id),
  added_at      INTEGER NOT NULL,
  UNIQUE (root_id, relpath)
);

-- A track a person removed whose file was kept (D213): where the file is and
-- the size it had, so the watch leaves it out as it leaves a row's file. Read
-- only for a file with no media row. (root_id, relpath) like media (D28), so
-- it follows a drive to a new letter. ON DELETE CASCADE is for a build from
-- before this table: its fold_root deletes a root, and a plain reference
-- would refuse that.
CREATE TABLE IF NOT EXISTS removed (
  root_id       INTEGER NOT NULL REFERENCES library_roots(id) ON DELETE CASCADE,
  relpath       TEXT NOT NULL,
  filesize      INTEGER NOT NULL,
  PRIMARY KEY (root_id, relpath)
);

CREATE TABLE IF NOT EXISTS playlists (
  id            INTEGER PRIMARY KEY,
  name          TEXT NOT NULL,
  is_smart      INTEGER DEFAULT 0,
  rule_json     TEXT,
  profile_id    INTEGER NOT NULL DEFAULT 1,
  created_at    INTEGER NOT NULL,
  -- Where it sits in the list a person arranged (D116). Dense from 0, and
  -- not UNIQUE: a move rewrites every row in one transaction.
  position      INTEGER
);

-- The unique (playlist_id, position) invariant is real and worth keeping, but
-- SQLite has no deferred UNIQUE, so a reorder cannot be a naive sequence of
-- UPDATEs. See `playlist::rewrite` for the two-phase form. A row's rowid is
-- its identity to the windows (D197): nothing may VACUUM or rebuild this table
-- without first giving it an explicit id column.
CREATE TABLE IF NOT EXISTS playlist_items (
  playlist_id   INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
  media_id      INTEGER NOT NULL REFERENCES media(id) ON DELETE CASCADE,
  position      INTEGER NOT NULL,
  PRIMARY KEY (playlist_id, position)
);

-- A prep run (#163, D140): the downloads one press of Hurricane Party
-- Planning queued, so its progress can be shown as one thing and survive a
-- restart like the rest of the queue.
CREATE TABLE IF NOT EXISTS batches (
  id            INTEGER PRIMARY KEY,
  want_video    INTEGER NOT NULL DEFAULT 0,
  created_at    INTEGER NOT NULL
);

-- Survives power loss. This is the point (D10).
CREATE TABLE IF NOT EXISTS jobs (
  id            INTEGER PRIMARY KEY,
  url           TEXT NOT NULL,
  want_video    INTEGER NOT NULL DEFAULT 0,
  want_audio    INTEGER NOT NULL DEFAULT 1,
  status        TEXT NOT NULL CHECK (status IN ('queued','running','done','failed','paused')),
  stage         TEXT NOT NULL DEFAULT 'probe'
                CHECK (stage IN ('probe','download','extract','verify')),
  title         TEXT,
  video_id      TEXT,
  outtmpl       TEXT,
  progress      REAL NOT NULL DEFAULT 0,
  bytes_done    INTEGER NOT NULL DEFAULT 0,
  bytes_total   INTEGER,
  error         TEXT,
  attempts      INTEGER NOT NULL DEFAULT 0,
  playlist_id   INTEGER REFERENCES playlists(id) ON DELETE SET NULL,
  profile_id    INTEGER NOT NULL DEFAULT 1,
  created_at    INTEGER NOT NULL,
  updated_at    INTEGER NOT NULL,
  -- The folder this download was queued for (#154, D136). NULL on a job
  -- queued before a person could choose, which is the app's own folder.
  download_root TEXT,
  -- A finished download a person has cleared from the Downloads list. The
  -- row stays: making audio from a finished video finds its link here.
  dismissed     INTEGER NOT NULL DEFAULT 0,
  -- The prep run it was queued by, and what prep estimated it would take
  -- (#163, D140).
  batch_id      INTEGER REFERENCES batches(id) ON DELETE SET NULL,
  estimate_bytes INTEGER,
  -- Not tried again before this time: a download that failed for want of a
  -- connection waits a minute and tries again (D141).
  not_before    INTEGER,
  -- The track this download is for, when it was asked for from a row that is
  -- already here (Download again…, D220): it lands on that row, whatever the
  -- new file is called. A row that goes takes the pointer with it, since
  -- SQLite may hand its id to another track.
  replaces      INTEGER REFERENCES media(id) ON DELETE SET NULL
);

CREATE TABLE IF NOT EXISTS play_history (
  media_id      INTEGER REFERENCES media(id) ON DELETE CASCADE,
  played_at     INTEGER NOT NULL,
  completed     INTEGER,
  profile_id    INTEGER NOT NULL DEFAULT 1
);

-- Settings live here, not a side file (D32), so a hard power loss cannot
-- desync them from the library they describe.
CREATE TABLE IF NOT EXISTS settings (
  key           TEXT PRIMARY KEY,
  value         TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS window_layout (
  window_id     TEXT PRIMARY KEY,
  x INTEGER NOT NULL, y INTEGER NOT NULL,
  w INTEGER NOT NULL, h INTEGER NOT NULL,
  shaded        INTEGER NOT NULL DEFAULT 0,
  visible       INTEGER NOT NULL DEFAULT 1,
  monitor_id    TEXT,
  -- D191: the scale w and h were derived at, where each display has its
  -- own. NULL in a row written before it was kept.
  scale         REAL
);

CREATE TABLE IF NOT EXISTS window_bonds (
  a TEXT NOT NULL, b TEXT NOT NULL,
  edge TEXT NOT NULL,
  span_start INTEGER NOT NULL, span_end INTEGER NOT NULL,
  PRIMARY KEY (a, b)
);

CREATE INDEX IF NOT EXISTS idx_jobs_status  ON jobs(status, created_at);
CREATE INDEX IF NOT EXISTS idx_media_root   ON media(root_id);
CREATE INDEX IF NOT EXISTS idx_items_plist  ON playlist_items(playlist_id, position);
"#;

pub fn open(path: &PathBuf) -> Result<Connection, DbError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| DbError::Io(e.to_string()))?;
    }
    let conn = Connection::open(path)?;

    // WAL is what makes D10 true rather than aspirational: a reader never
    // blocks the writer, and a hard kill leaves a recoverable log rather than
    // a truncated database.
    conn.pragma_update(None, "journal_mode", "WAL")?;
    // NORMAL is the right pairing with WAL — FULL fsyncs every commit and the
    // job queue commits on every progress tick.
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    // On a Mac an fsync leaves the drive to write in what order it likes, so
    // a power cut could keep the database and lose the log it was made from
    // (D264). This asks for the call that waits for the drive, where the log
    // is folded in. Windows and Linux have no such call and do as before.
    conn.pragma_update(None, "checkpoint_fullfsync", "ON")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;

    conn.execute_batch(SCHEMA)?;
    migrate(&conn)?;
    Ok(conn)
}

/// Columns added after their table first shipped (D116).
///
/// `CREATE TABLE IF NOT EXISTS` does nothing to a table that is already there,
/// so a database made before a column existed never gains it from `SCHEMA`.
/// Each such column gets one idempotent step, checked against the table's own
/// description rather than a version counter, so running it twice, or against
/// a database made yesterday, is a no-op.
pub fn migrate(conn: &Connection) -> Result<(), DbError> {
    // `id` is on every jobs table there has been, so its absence is no table.
    if has_column(conn, "jobs", "id")? && !has_column(conn, "jobs", "download_root")? {
        conn.execute_batch("ALTER TABLE jobs ADD COLUMN download_root TEXT;")?;
    }
    if has_column(conn, "jobs", "id")? && !has_column(conn, "jobs", "dismissed")? {
        conn.execute_batch("ALTER TABLE jobs ADD COLUMN dismissed INTEGER NOT NULL DEFAULT 0;")?;
    }
    // #164, D142.
    for (column, ddl) in [
        ("integrity", "ALTER TABLE media ADD COLUMN integrity TEXT;"),
        (
            "integrity_note",
            "ALTER TABLE media ADD COLUMN integrity_note TEXT;",
        ),
    ] {
        if has_column(conn, "media", "id")? && !has_column(conn, "media", column)? {
            conn.execute_batch(ddl)?;
        }
    }
    // D143.
    for (column, ddl) in [
        (
            "volume",
            "ALTER TABLE library_roots ADD COLUMN volume TEXT;",
        ),
        (
            "volume_rel",
            "ALTER TABLE library_roots ADD COLUMN volume_rel TEXT;",
        ),
    ] {
        if has_column(conn, "library_roots", "id")? && !has_column(conn, "library_roots", column)? {
            conn.execute_batch(ddl)?;
        }
    }
    // #163, D140 and D141.
    for (column, ddl) in [
        (
            "batch_id",
            "ALTER TABLE jobs ADD COLUMN batch_id INTEGER REFERENCES batches(id) ON DELETE SET NULL;",
        ),
        (
            "estimate_bytes",
            "ALTER TABLE jobs ADD COLUMN estimate_bytes INTEGER;",
        ),
        ("not_before", "ALTER TABLE jobs ADD COLUMN not_before INTEGER;"),
    ] {
        if has_column(conn, "jobs", "id")? && !has_column(conn, "jobs", column)? {
            conn.execute_batch(ddl)?;
        }
    }
    // D220.
    if has_column(conn, "jobs", "id")? && !has_column(conn, "jobs", "replaces")? {
        conn.execute_batch(
            "ALTER TABLE jobs ADD COLUMN replaces INTEGER REFERENCES media(id) ON DELETE SET NULL;",
        )?;
    }
    // Every track that goes is looked for here by its foreign key, and without
    // an index that reads every job there has been. It is made here and not in
    // `SCHEMA`, which an old database runs before it has the column.
    if has_column(conn, "jobs", "replaces")? {
        conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_jobs_replaces ON jobs(replaces);")?;
    }
    // #121, D178: a track's own EQ is a preset row the person's list leaves
    // out; one whose track has gone (a row removed, a duplicate merged) is
    // swept away here, every launch.
    if has_column(conn, "eq_presets", "id")? && !has_column(conn, "eq_presets", "for_track")? {
        conn.execute_batch(
            "ALTER TABLE eq_presets ADD COLUMN for_track INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if has_column(conn, "eq_presets", "for_track")? && has_column(conn, "media", "eq_preset_id")? {
        conn.execute_batch(
            "DELETE FROM eq_presets WHERE for_track = 1 AND id NOT IN
               (SELECT eq_preset_id FROM media WHERE eq_preset_id IS NOT NULL);",
        )?;
    }
    // D191.
    if has_column(conn, "window_layout", "window_id")?
        && !has_column(conn, "window_layout", "scale")?
    {
        conn.execute_batch("ALTER TABLE window_layout ADD COLUMN scale REAL;")?;
    }
    if !has_column(conn, "playlists", "position")? {
        // The order a person already sees is creation order, so that is the
        // order the new column starts in.
        conn.execute_batch(
            "ALTER TABLE playlists ADD COLUMN position INTEGER;
             UPDATE playlists SET position = (
               SELECT COUNT(*) FROM playlists q
               WHERE q.created_at < playlists.created_at
                  OR (q.created_at = playlists.created_at AND q.id < playlists.id)
             );",
        )?;
    }
    Ok(())
}

fn has_column(conn: &Connection, table: &str, column: &str) -> Result<bool, DbError> {
    let mut st = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let found = st
        .query_map([], |r| r.get::<_, String>("name"))?
        .filter_map(|n| n.ok())
        .any(|n| n == column);
    Ok(found)
}

/// Crash recovery, run once at launch (D10, refined by D26).
///
/// `running` -> `queued` means "re-enter the runner", NOT "start over". The row
/// keeps its `stage`, `video_id` and `outtmpl`, and the runner picks the
/// recovery that matches where it died. Critically, this does **not** touch
/// `.part` files on disk — deleting them here would silently convert resume
/// into restart, which is the exact failure this milestone exists to prevent.
pub fn recover_interrupted(conn: &Connection) -> Result<usize, DbError> {
    let n = conn.execute(
        "UPDATE jobs SET status = 'queued', updated_at = ?1 WHERE status = 'running'",
        [now()],
    )?;
    Ok(n)
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Ensure a row for the default library root and return its id. Whether the
/// drive it was marked with still fits is asked apart from this
/// (`drives::drop_wrong_mark`), since this runs with the database held.
pub fn ensure_root(conn: &Connection, label: &str, path: &str) -> Result<i64, DbError> {
    conn.execute(
        "INSERT INTO library_roots (label, path, last_seen_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(path) DO UPDATE SET last_seen_at = excluded.last_seen_at",
        rusqlite::params![label, path, now()],
    )?;
    Ok(conn.query_row(
        "SELECT id FROM library_roots WHERE path = ?1",
        [path],
        |r| r.get(0),
    )?)
}

/// A path as Windows shows it, not as `canonicalize` returns it.
///
/// On Windows `canonicalize` yields the verbatim form: `\\?\C:\x`, or
/// `\\?\UNC\server\share` for a network path. The scanner stored that, the
/// download pipeline stored the plain form, and `library_roots.path` is UNIQUE
/// on the string, so the same folder added by both routes became two roots
/// and every file in it two rows (#78). Everything that stores a root goes
/// through here first. Plain string work, no platform gate: the prefix never
/// occurs elsewhere, so stripping it is a no-op there.
///
/// A POSIX path loses any trailing `/` too, as `canonicalize` gives it: a
/// stick's root followed to a new mount was once stored as `/mnt/stick/`, and
/// the next scan of `/mnt/stick` became a second root beside it. Only a path
/// starting with `/` is touched, so a Windows path, `E:\` included, is not.
pub fn plain_path(s: &str) -> String {
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else if s.starts_with('/') {
        match s.trim_end_matches('/') {
            "" => "/".to_string(),
            t => t.to_string(),
        }
    } else {
        s.to_string()
    }
}

/// Fold roots stored in a form a scan would not store into their plain
/// twins. Run on open.
///
/// A root with no twin is simply renamed. A verbatim root with a twin gives
/// it every row the twin does not already have; the rest are the same file
/// twice, so the copy's playlist entries and history move to the survivor and
/// the copy goes. A root stored with a trailing `/` was put there by `follow`
/// (D194), and its twin by a rescan after it, so it is folded the way
/// `follow` folds one: the twin into the root that was followed, which keeps
/// the rows its downloads, checks and EQ wrote on, then takes the plain path.
/// Returns how many roots were touched.
pub fn normalize_roots(conn: &mut Connection) -> Result<usize, DbError> {
    let roots: Vec<(i64, String)> = {
        let mut st = conn.prepare("SELECT id, path FROM library_roots ORDER BY id")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        rows.filter_map(|r| r.ok()).collect()
    };
    let tx = conn.transaction()?;
    let mut touched = 0;
    for (id, path) in &roots {
        let plain = plain_path(path);
        if plain == *path {
            continue;
        }
        let twin: Option<i64> = tx
            .query_row(
                "SELECT id FROM library_roots WHERE path = ?1 AND id != ?2",
                rusqlite::params![plain, id],
                |r| r.get(0),
            )
            .optional()?;
        let followed = path.starts_with('/');
        match twin {
            Some(twin) if !followed => fold_root(&tx, *id, twin)?,
            twin => {
                if let Some(twin) = twin {
                    fold_root(&tx, twin, *id)?;
                }
                tx.execute(
                    "UPDATE library_roots SET path = ?1 WHERE id = ?2",
                    rusqlite::params![plain, id],
                )?;
            }
        }
        touched += 1;
    }
    tx.commit()?;
    Ok(touched)
}

/// Fold root `from` into root `into`, which holds the same folder: `into`
/// gains every row it does not already have, the rest are the same file
/// twice, so the copy's playlist entries and history move to the survivor
/// and the copy goes, and then `from` goes too. What a person removed under
/// `from` and kept on disk (D213) moves with the rows.
pub fn fold_root(tx: &rusqlite::Transaction, from: i64, into: i64) -> Result<(), DbError> {
    // Rows `into` does not have move over as they are; OR IGNORE leaves
    // behind exactly the ones it does.
    tx.execute(
        "UPDATE OR IGNORE media SET root_id = ?1 WHERE root_id = ?2",
        rusqlite::params![into, from],
    )?;
    // A fold carries the removals with the rows (D213); one `into` already
    // has stays behind and goes with the root.
    tx.execute(
        "UPDATE OR IGNORE removed SET root_id = ?1 WHERE root_id = ?2",
        rusqlite::params![into, from],
    )?;
    let dups: Vec<(i64, i64)> = {
        let mut st = tx.prepare(
            "SELECT d.id, s.id FROM media d
             JOIN media s ON s.root_id = ?1 AND s.relpath = d.relpath
             WHERE d.root_id = ?2",
        )?;
        let rows = st.query_map(rusqlite::params![into, from], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })?;
        rows.filter_map(|r| r.ok()).collect()
    };
    for (dup, keep) in dups {
        fold_media(tx, dup, keep)?;
    }
    tx.execute("DELETE FROM library_roots WHERE id = ?1", [from])?;
    Ok(())
}

/// One file with two rows becomes `keep`: what names `dup` names it instead,
/// its playlist entries, its history and a download that is to land on it
/// (D220), it takes `dup`'s EQ if it has none of its own (D178), and `dup`
/// goes. Its callers have a transaction open.
pub fn fold_media(tx: &Connection, dup: i64, keep: i64) -> Result<(), DbError> {
    for sql in [
        "UPDATE playlist_items SET media_id = ?1 WHERE media_id = ?2",
        "UPDATE play_history SET media_id = ?1 WHERE media_id = ?2",
        "UPDATE jobs SET replaces = ?1 WHERE replaces = ?2",
        "UPDATE media SET eq_preset_id = (SELECT eq_preset_id FROM media WHERE id = ?2)
          WHERE id = ?1 AND eq_preset_id IS NULL",
    ] {
        tx.execute(sql, rusqlite::params![keep, dup])?;
    }
    tx.execute("DELETE FROM media WHERE id = ?1", [dup])?;
    Ok(())
}

pub fn get_setting(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
        r.get::<_, String>(0)
    })
    .ok()
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) -> Result<(), DbError> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [key, value],
    )?;
    Ok(())
}

/// Download concurrency (O12): default 2, clamped to 1-4. Higher gets you
/// throttled, not faster.
pub fn concurrency(conn: &Connection) -> usize {
    get_setting(conn, "download.concurrency")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(2)
        .clamp(1, 4)
}

/// The play order's two switches (#115, D97), saved like every other setting.
pub const SHUFFLE_SETTING: &str = "play.shuffle";
pub const REPEAT_SETTING: &str = "play.repeat";

/// The repeat modes, in the order the button cycles them.
pub const REPEATS: [&str; 3] = ["off", "one", "all"];

/// Shuffle on or off, and repeat as `"off"`, `"one"` or `"all"`. A missing or
/// unreadable value reads as the default rather than an error: a setting is a
/// preference, and the transport should still play with a stray row in it.
pub fn play_mode(conn: &Connection) -> (bool, String) {
    let shuffle = get_setting(conn, SHUFFLE_SETTING).is_some_and(|v| v == "1");
    let repeat = get_setting(conn, REPEAT_SETTING)
        .filter(|v| REPEATS.contains(&v.as_str()))
        .unwrap_or_else(|| "off".into());
    (shuffle, repeat)
}

/// Save both switches. An unknown repeat mode is refused rather than stored,
/// so `play_mode` never has to guess what a bad row meant.
pub fn set_play_mode(conn: &Connection, shuffle: bool, repeat: &str) -> Result<(), DbError> {
    if !REPEATS.contains(&repeat) {
        return Err(DbError::Io(format!(
            "repeat is off, one or all, not {repeat:?}"
        )));
    }
    set_setting(conn, SHUFFLE_SETTING, if shuffle { "1" } else { "0" })?;
    set_setting(conn, REPEAT_SETTING, repeat)
}

/// The chrome's glow (#108, D100): the halo a `glow: renderer` skin gets
/// from the renderer. On unless a person turned it off; anything but "0"
/// reads as on, since the default is what the skin was drawn for.
pub const GLOW_SETTING: &str = "chrome.glow";

pub fn glow(conn: &Connection) -> bool {
    get_setting(conn, GLOW_SETTING).is_none_or(|v| v != "0")
}

pub fn set_glow(conn: &Connection, on: bool) -> Result<(), DbError> {
    set_setting(conn, GLOW_SETTING, if on { "1" } else { "0" })
}

/// Cap'n Capy's switch (#192, D157): whether the player starts him. Off
/// until a person turns him on; a capybara on the desktop is asked for.
pub const COMPANION_SETTING: &str = "companion.on";

pub fn companion_on(conn: &Connection) -> bool {
    get_setting(conn, COMPANION_SETTING).is_some_and(|v| v == "1")
}

pub fn set_companion_on(conn: &Connection, on: bool) -> Result<(), DbError> {
    set_setting(conn, COMPANION_SETTING, if on { "1" } else { "0" })
}

/// Which companion the box starts (#208, D162): `captain`, or the folder name
/// of an imported pack.
pub const COMPANION_PICK_SETTING: &str = "companion.pick";

pub fn companion_pick(conn: &Connection) -> String {
    get_setting(conn, COMPANION_PICK_SETTING)
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| crate::packs::CAPTAIN.to_string())
}

pub fn set_companion_pick(conn: &Connection, id: &str) -> Result<(), DbError> {
    set_setting(conn, COMPANION_PICK_SETTING, id)
}

/// The theme the app wears (#147): which theme in `design/tokens.json`
/// paints the library and every mask skin. The frontend has the tokens and
/// says which names are themes; here a name is only ever a short slug, so a
/// setting nobody could have written reads as Eyewall.
pub const THEME_SETTING: &str = "theme.current";

fn is_theme_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 32 && s.chars().all(|c| c.is_ascii_lowercase() || c == '-')
}

pub fn theme(conn: &Connection) -> String {
    get_setting(conn, THEME_SETTING)
        .filter(|t| is_theme_name(t))
        .unwrap_or_else(|| "eyewall".into())
}

pub fn set_theme(conn: &Connection, name: &str) -> Result<(), DbError> {
    if !is_theme_name(name) {
        return Err(DbError::Io(format!("{name:?} is not a theme name")));
    }
    set_setting(conn, THEME_SETTING, name)
}

/// Calm (#147, `docs/purricane.md`): the kaleidoscope as a still mandala that
/// answers the music in size only, no rotation and no bloom. Off unless a
/// person turns it on; `prefers-reduced-motion` gives the same whatever this
/// says.
pub const CALM_SETTING: &str = "vis.calm";

pub fn calm(conn: &Connection) -> bool {
    get_setting(conn, CALM_SETTING).is_some_and(|v| v == "1")
}

pub fn set_calm(conn: &Connection, on: bool) -> Result<(), DbError> {
    set_setting(conn, CALM_SETTING, if on { "1" } else { "0" })
}

/// How many segments the kaleidoscope is cut into, when a person has picked
/// on Purricane's Main (D132): six or eight, the two `design/tokens.json`
/// allows. None until then, and the theme's number stands.
pub const SEGMENTS_SETTING: &str = "vis.segments";

pub fn segments(conn: &Connection) -> Option<u8> {
    get_setting(conn, SEGMENTS_SETTING)
        .and_then(|v| v.parse().ok())
        .filter(|n| *n == 6 || *n == 8)
}

pub fn set_segments(conn: &Connection, n: u8) -> Result<(), DbError> {
    if n != 6 && n != 8 {
        return Err(DbError::Io(format!("{n} segments: six or eight")));
    }
    set_setting(conn, SEGMENTS_SETTING, &n.to_string())
}

/// The skin a person wears, by id: `eyewall`, `purricane`, or an imported
/// folder's name.
pub const SKIN_SETTING: &str = "skin.current";

/// The skin that ships with a theme and is that theme's look (D132). Wearing
/// the theme wears the skin, and wearing the skin wears the theme.
const PAIRS: &[(&str, &str)] = &[("purricane", "purricane")];

pub fn skin(conn: &Connection) -> String {
    get_setting(conn, SKIN_SETTING).unwrap_or_else(|| "eyewall".into())
}

/// Wear a theme, and its skin with it (D132). Leaving a paired theme for
/// one without a skin of its own takes its skin off too, back to Eyewall:
/// Purricane's pink chrome under another theme's library is neither. Any
/// other skin stays on, since its colours are already its own or follow the
/// theme. The skin worn afterwards, and whether it changed.
pub fn wear_theme(conn: &Connection, name: &str) -> Result<(String, bool), DbError> {
    set_theme(conn, name)?;
    let was = skin(conn);
    let now = match PAIRS.iter().find(|(theme, _)| *theme == name) {
        Some((_, paired)) => (*paired).to_string(),
        None if PAIRS.iter().any(|(_, paired)| *paired == was) => "eyewall".to_string(),
        None => was.clone(),
    };
    if now != was {
        set_setting(conn, SKIN_SETTING, &now)?;
    }
    Ok((now.clone(), now != was))
}

/// Wear a skin, and its theme with it when it has one (D132). The theme
/// worn afterwards, and whether it changed.
pub fn wear_skin(conn: &Connection, id: &str) -> Result<(String, bool), DbError> {
    set_setting(conn, SKIN_SETTING, id)?;
    let was = theme(conn);
    match PAIRS.iter().find(|(_, paired)| *paired == id) {
        Some((paired, _)) if *paired != was => {
            set_theme(conn, paired)?;
            Ok((paired.to_string(), true))
        }
        _ => Ok((was, false)),
    }
}

/// The schema, exposed for in-memory test fixtures.
#[cfg(test)]
pub fn schema_for_tests() -> &'static str {
    SCHEMA
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_path_strips_the_verbatim_prefix_and_a_posix_trailing_slash() {
        assert_eq!(plain_path(r"\\?\C:\dev\mp3"), r"C:\dev\mp3");
        assert_eq!(plain_path(r"\\?\UNC\nas\music"), r"\\nas\music");
        assert_eq!(plain_path(r"C:\dev\mp3"), r"C:\dev\mp3");
        assert_eq!(plain_path(r"E:\"), r"E:\");
        assert_eq!(plain_path("/home/x/music"), "/home/x/music");
        assert_eq!(plain_path("/mnt/stick/"), "/mnt/stick");
        assert_eq!(plain_path("/mnt/stick//"), "/mnt/stick");
        assert_eq!(plain_path("/"), "/");
    }

    #[test]
    fn a_database_from_before_the_order_column_gains_it_in_creation_order() {
        let conn = Connection::open_in_memory().unwrap();
        // The table as it shipped before D116.
        conn.execute_batch(
            "CREATE TABLE playlists (
               id INTEGER PRIMARY KEY, name TEXT NOT NULL, is_smart INTEGER DEFAULT 0,
               rule_json TEXT, profile_id INTEGER NOT NULL DEFAULT 1,
               created_at INTEGER NOT NULL);
             INSERT INTO playlists (id, name, created_at) VALUES (1, 'newest', 30);
             INSERT INTO playlists (id, name, created_at) VALUES (2, 'oldest', 10);
             INSERT INTO playlists (id, name, created_at) VALUES (3, 'middle', 20);",
        )
        .unwrap();
        migrate(&conn).unwrap();
        let order: Vec<String> = conn
            .prepare("SELECT name FROM playlists ORDER BY position")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();
        assert_eq!(order, ["oldest", "middle", "newest"]);
        // And a second run is a no-op rather than a duplicate column.
        migrate(&conn).unwrap();
    }

    fn fresh() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn
    }

    #[test]
    fn the_play_mode_defaults_to_in_order_with_no_repeat() {
        let conn = fresh();
        assert_eq!(play_mode(&conn), (false, "off".to_string()));
    }

    #[test]
    fn the_play_mode_round_trips_every_repeat() {
        let conn = fresh();
        for r in REPEATS {
            set_play_mode(&conn, true, r).unwrap();
            assert_eq!(play_mode(&conn), (true, r.to_string()));
        }
        set_play_mode(&conn, false, "all").unwrap();
        assert_eq!(play_mode(&conn), (false, "all".to_string()));
    }

    #[test]
    fn an_unknown_repeat_is_refused_and_a_stray_row_reads_as_off() {
        let conn = fresh();
        assert!(set_play_mode(&conn, false, "twice").is_err());
        assert_eq!(play_mode(&conn).1, "off");
        // A row written some other way still cannot make the transport guess.
        set_setting(&conn, REPEAT_SETTING, "sometimes").unwrap();
        set_setting(&conn, SHUFFLE_SETTING, "yes").unwrap();
        assert_eq!(play_mode(&conn), (false, "off".to_string()));
    }

    #[test]
    fn the_glow_is_on_until_turned_off_and_stays_off() {
        let conn = fresh();
        assert!(glow(&conn), "a fresh library glows, as the skin was drawn");
        set_glow(&conn, false).unwrap();
        assert!(!glow(&conn));
        set_glow(&conn, true).unwrap();
        assert!(glow(&conn));
        // Only an explicit off is off.
        set_setting(&conn, GLOW_SETTING, "maybe").unwrap();
        assert!(glow(&conn));
    }

    #[test]
    fn the_theme_is_eyewall_until_a_theme_name_is_saved_and_calm_is_off() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        assert_eq!(theme(&conn), "eyewall");
        set_theme(&conn, "purricane").unwrap();
        assert_eq!(theme(&conn), "purricane");
        assert!(set_theme(&conn, "../../etc").is_err());
        assert!(set_theme(&conn, "").is_err());
        // A value written some other way than set_theme reads as Eyewall.
        set_setting(&conn, THEME_SETTING, "Not A Theme!").unwrap();
        assert_eq!(theme(&conn), "eyewall");
        assert!(!calm(&conn));
        set_calm(&conn, true).unwrap();
        assert!(calm(&conn));
    }

    #[test]
    fn an_old_jobs_table_gains_its_download_folder() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE playlists (id INTEGER PRIMARY KEY, position INTEGER);
             CREATE TABLE jobs (id INTEGER PRIMARY KEY, url TEXT NOT NULL);",
        )
        .unwrap();
        assert!(!has_column(&conn, "jobs", "download_root").unwrap());
        migrate(&conn).unwrap();
        assert!(has_column(&conn, "jobs", "download_root").unwrap());
        assert!(has_column(&conn, "jobs", "dismissed").unwrap());
        assert!(has_column(&conn, "jobs", "batch_id").unwrap());
        assert!(has_column(&conn, "jobs", "estimate_bytes").unwrap());
        assert!(has_column(&conn, "jobs", "not_before").unwrap());
        // Twice is a no-op.
        migrate(&conn).unwrap();
    }

    /// D220: a library from before a download could be for a row that is
    /// already here opens, twice, with its queue as it was and every job in
    /// it for no row. Through `open`, so the foreign keys are as the app has
    /// them: a job queued for a track then lets go of it when it goes.
    #[test]
    fn a_library_from_before_download_again_opens_and_its_jobs_are_for_no_row() {
        let dir = std::env::temp_dir().join(format!("hp-db-220-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hurricane-party.db");
        // Yesterday's schema is today's with the jobs table ending where the
        // new column begins.
        let (before, rest) = SCHEMA
            .split_once(",\n  -- The track this download is for")
            .unwrap();
        let after = rest.split_once("\n);").unwrap().1;
        let old = Connection::open(&path).unwrap();
        old.execute_batch(&format!("{before}\n);{after}")).unwrap();
        old.execute_batch(
            "INSERT INTO jobs (id, url, status, created_at, updated_at)
             VALUES (1, 'https://youtu.be/x', 'queued', 5, 5);",
        )
        .unwrap();
        assert!(!has_column(&old, "jobs", "replaces").unwrap());
        drop(old);

        drop(open(&path).unwrap());
        let conn = open(&path).unwrap();
        let replaces = |id: i64| -> Option<i64> {
            conn.query_row("SELECT replaces FROM jobs WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
        };
        assert_eq!(replaces(1), None);

        root(&conn, 1, "D:/Music");
        let song = track(&conn, 1, "song.mp3");
        conn.execute("UPDATE jobs SET replaces = ?1", [song])
            .unwrap();
        conn.execute("DELETE FROM media WHERE id = ?1", [song])
            .unwrap();
        assert_eq!(replaces(1), None, "the id may be another track's next");
        // SQLite looks for such a job at every removal: by the index, not by
        // reading every job there has been.
        let plan: String = conn
            .query_row(
                "EXPLAIN QUERY PLAN SELECT id FROM jobs WHERE replaces = 1",
                [],
                |r| r.get("detail"),
            )
            .unwrap();
        assert!(plan.contains("idx_jobs_replaces"), "{plan}");

        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D220: a root folded into another keeps a track's download for it, as
    /// it keeps its place in a list.
    #[test]
    fn a_folded_row_hands_its_download_to_the_one_that_stays() {
        let mut conn = fresh();
        root(&conn, 2, r"\\?\C:\lib");
        root(&conn, 3, r"C:\lib");
        let dup = track(&conn, 2, "both.mp3");
        let keep = track(&conn, 3, "both.mp3");
        conn.execute(
            "INSERT INTO jobs (id, url, status, created_at, updated_at, replaces)
             VALUES (1, 'https://youtu.be/x', 'queued', 0, 0, ?1)",
            [dup],
        )
        .unwrap();

        assert_eq!(normalize_roots(&mut conn).unwrap(), 1);
        let replaces: Option<i64> = conn
            .query_row("SELECT replaces FROM jobs WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(replaces, Some(keep));
    }

    /// D191: a layout saved before the scale was kept gains the column, and
    /// its rows read it as unknown.
    #[test]
    fn an_old_window_layout_gains_the_scale_its_sizes_are_in() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE playlists (id INTEGER PRIMARY KEY, position INTEGER);
             CREATE TABLE window_layout (
               window_id TEXT PRIMARY KEY,
               x INTEGER NOT NULL, y INTEGER NOT NULL,
               w INTEGER NOT NULL, h INTEGER NOT NULL,
               shaded INTEGER NOT NULL DEFAULT 0,
               visible INTEGER NOT NULL DEFAULT 1,
               monitor_id TEXT);
             INSERT INTO window_layout (window_id, x, y, w, h) VALUES ('main', 0, 0, 275, 116);",
        )
        .unwrap();
        migrate(&conn).unwrap();
        migrate(&conn).unwrap();
        let scale: Option<f64> = conn
            .query_row(
                "SELECT scale FROM window_layout WHERE window_id = 'main'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(scale, None);
    }

    /// #164: a library made before the check existed gains the two columns a
    /// failure is kept on, and running the migration again changes nothing.
    #[test]
    fn an_old_media_table_gains_what_a_check_writes_on_it() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE playlists (id INTEGER PRIMARY KEY, position INTEGER);
             CREATE TABLE media (id INTEGER PRIMARY KEY, relpath TEXT NOT NULL);
             CREATE TABLE jobs (id INTEGER PRIMARY KEY, url TEXT NOT NULL);",
        )
        .unwrap();
        assert!(!has_column(&conn, "media", "integrity").unwrap());
        migrate(&conn).unwrap();
        assert!(has_column(&conn, "media", "integrity").unwrap());
        assert!(has_column(&conn, "media", "integrity_note").unwrap());
        migrate(&conn).unwrap();
    }

    #[test]
    fn segments_are_six_or_eight_or_the_themes() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        assert_eq!(segments(&conn), None);
        set_segments(&conn, 8).unwrap();
        assert_eq!(segments(&conn), Some(8));
        assert!(set_segments(&conn, 7).is_err());
        assert_eq!(segments(&conn), Some(8));
        set_setting(&conn, SEGMENTS_SETTING, "12").unwrap();
        assert_eq!(segments(&conn), None);
    }

    #[test]
    fn purricane_the_theme_and_purricane_the_skin_are_worn_together() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        // The theme puts its skin on, over whatever was worn.
        set_setting(&conn, SKIN_SETTING, "skellyoops-2").unwrap();
        assert_eq!(
            wear_theme(&conn, "purricane").unwrap(),
            ("purricane".into(), true)
        );
        assert_eq!(skin(&conn), "purricane");
        // Back to Eyewall takes it off.
        assert_eq!(
            wear_theme(&conn, "eyewall").unwrap(),
            ("eyewall".into(), true)
        );
        // A skin of a person's own stays on through a change of theme.
        wear_skin(&conn, "skellyoops-2").unwrap();
        assert_eq!(
            wear_theme(&conn, "eyewall").unwrap(),
            ("skellyoops-2".into(), false)
        );
        // The skin puts its theme on, and Eyewall's skin leaves the theme be.
        assert_eq!(
            wear_skin(&conn, "purricane").unwrap(),
            ("purricane".into(), true)
        );
        assert_eq!(theme(&conn), "purricane");
        assert_eq!(
            wear_skin(&conn, "eyewall").unwrap(),
            ("purricane".into(), false)
        );
        assert_eq!(theme(&conn), "purricane");
    }

    fn root(conn: &Connection, id: i64, path: &str) {
        conn.execute(
            "INSERT INTO library_roots (id, label, path) VALUES (?1, 'r', ?2)",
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

    #[test]
    fn a_verbatim_root_with_no_twin_is_renamed_in_place() {
        let mut conn = fresh();
        root(&conn, 1, r"\\?\C:\dev\mp3");
        let id = track(&conn, 1, "a.mp3");
        assert_eq!(normalize_roots(&mut conn).unwrap(), 1);
        let path: String = conn
            .query_row("SELECT path FROM library_roots WHERE id = 1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(path, r"C:\dev\mp3");
        let still: i64 = conn
            .query_row("SELECT root_id FROM media WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(still, 1);
        // Idempotent: a second run finds nothing to do.
        assert_eq!(normalize_roots(&mut conn).unwrap(), 0);
    }

    /// The shape the live database was in (#78): the download root stored
    /// plain by the pipeline, the same folder stored verbatim by "Add folder",
    /// and a playlist pointing at the verbatim copy of a file both had.
    #[test]
    fn a_verbatim_twin_is_folded_into_the_plain_root() {
        let mut conn = fresh();
        root(&conn, 2, r"\\?\C:\lib");
        root(&conn, 3, r"C:\lib");
        let dup = track(&conn, 2, "both.mp3");
        let only_verbatim = track(&conn, 2, "only-in-2.mp3");
        let keep = track(&conn, 3, "both.mp3");
        let pid = crate::playlist::create(&conn, "p").unwrap();
        crate::playlist::add(&conn, pid, dup).unwrap();
        crate::playlist::add(&conn, pid, only_verbatim).unwrap();

        assert_eq!(normalize_roots(&mut conn).unwrap(), 1);

        let roots: i64 = conn
            .query_row("SELECT COUNT(*) FROM library_roots", [], |r| r.get(0))
            .unwrap();
        assert_eq!(roots, 1);
        let mut rows: Vec<(i64, i64, String)> = conn
            .prepare("SELECT id, root_id, relpath FROM media ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();
        rows.sort();
        assert_eq!(
            rows,
            [
                (only_verbatim, 3, "only-in-2.mp3".to_string()),
                (keep, 3, "both.mp3".to_string()),
            ]
        );
        // The playlist kept both members; the duplicate now names the survivor.
        let members: Vec<i64> = conn
            .prepare("SELECT media_id FROM playlist_items WHERE playlist_id = ?1 ORDER BY position")
            .unwrap()
            .query_map([pid], |r| r.get(0))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();
        assert_eq!(members, [keep, only_verbatim]);
    }

    /// The shape a Linux follow left (D194): the stick's root followed to
    /// `/mnt/stick/`, then a rescan of it stored `/mnt/stick` as a second
    /// root with every file again. The followed root keeps its rows, which
    /// the playlist names, takes the one the rescan alone found, and the
    /// plain path.
    #[test]
    fn a_followed_root_with_a_trailing_slash_takes_its_rescanned_twin_in() {
        let mut conn = fresh();
        root(&conn, 3, "/mnt/stick/");
        root(&conn, 4, "/mnt/stick");
        let keep = track(&conn, 3, "both.mp3");
        let dup = track(&conn, 4, "both.mp3");
        let only_rescan = track(&conn, 4, "only-in-4.mp3");
        let pid = crate::playlist::create(&conn, "p").unwrap();
        crate::playlist::add(&conn, pid, keep).unwrap();
        crate::playlist::add(&conn, pid, dup).unwrap();

        assert_eq!(normalize_roots(&mut conn).unwrap(), 1);

        let roots: Vec<(i64, String)> = conn
            .prepare("SELECT id, path FROM library_roots")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();
        assert_eq!(roots, [(3, "/mnt/stick".to_string())]);
        let mut rows: Vec<(i64, i64)> = conn
            .prepare("SELECT id, root_id FROM media")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();
        rows.sort();
        assert_eq!(rows, [(keep, 3), (only_rescan, 3)]);
        let members: Vec<i64> = conn
            .prepare("SELECT media_id FROM playlist_items WHERE playlist_id = ?1 ORDER BY position")
            .unwrap()
            .query_map([pid], |r| r.get(0))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();
        assert_eq!(members, [keep, keep]);
        assert_eq!(normalize_roots(&mut conn).unwrap(), 0);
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

    /// D213: a fold carries what a person removed under the root that goes,
    /// as it carries the rows. Where both roots have a removal on record at
    /// one path, the survivor keeps its own.
    #[test]
    fn a_folded_root_keeps_what_was_removed_under_it() {
        let mut conn = fresh();
        root(&conn, 2, "/mnt/stick-added-by-hand");
        root(&conn, 3, "/mnt/stick");
        for (root_id, rel, size) in [
            (2, "both.mp3", 5),
            (2, "only-in-2.mp3", 6),
            (3, "both.mp3", 7),
        ] {
            conn.execute(
                "INSERT INTO removed (root_id, relpath, filesize) VALUES (?1, ?2, ?3)",
                rusqlite::params![root_id, rel, size],
            )
            .unwrap();
        }

        let tx = conn.transaction().unwrap();
        fold_root(&tx, 2, 3).unwrap();
        tx.commit().unwrap();

        assert_eq!(
            removals(&conn),
            [
                (3, "both.mp3".to_string(), 7),
                (3, "only-in-2.mp3".to_string(), 6),
            ]
        );
    }

    /// D213: the installed release opens this database too and knows nothing
    /// of `removed`. Its `fold_root` ends by deleting the root, and a plain
    /// reference from a removal would refuse that; the cascade lets it
    /// through and takes the root's removals with it. Through `open`, so
    /// foreign keys are as the app has them.
    #[test]
    fn a_build_from_before_the_table_can_still_let_go_of_a_root() {
        let dir = std::env::temp_dir().join(format!("hp-db-removed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let conn = open(&dir.join("hurricane-party.db")).unwrap();
        root(&conn, 2, r"\\?\C:\lib");
        conn.execute(
            "INSERT INTO removed (root_id, relpath, filesize) VALUES (2, 'kept.mp3', 5)",
            [],
        )
        .unwrap();

        // All that build's fold does to the root, once its rows have moved.
        conn.execute("DELETE FROM library_roots WHERE id = ?1", [2])
            .unwrap();
        assert!(removals(&conn).is_empty());

        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every job, every column, by name: what a row knows.
    fn job_rows(conn: &Connection) -> Vec<Vec<(String, rusqlite::types::Value)>> {
        let mut st = conn.prepare("SELECT * FROM jobs ORDER BY id").unwrap();
        let names: Vec<String> = st.column_names().iter().map(|n| n.to_string()).collect();
        st.query_map([], |r| {
            names
                .iter()
                .enumerate()
                .map(|(i, name)| Ok((name.clone(), r.get(i)?)))
                .collect()
        })
        .unwrap()
        .map(|row| row.unwrap())
        .collect()
    }

    /// D10, D26: at launch, a download the last run left `running` goes
    /// back in the queue, and that is all that happens to it. It keeps the
    /// stage it died in, the video it is, the bytes it had and the file it
    /// wrote, which is what makes the run that takes it up a resume and not
    /// a restart. Nothing that was not running is touched.
    #[test]
    fn a_download_left_running_goes_back_in_the_queue_as_it_was() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        for (id, status, stage) in [
            (1, "running", "download"),
            (2, "paused", "download"),
            (3, "failed", "download"),
            (4, "done", "verify"),
            (5, "queued", "probe"),
            (6, "running", "extract"),
        ] {
            conn.execute(
                "INSERT INTO jobs (id, url, want_video, status, stage, title, video_id, outtmpl,
                                   progress, bytes_done, bytes_total, error, attempts,
                                   created_at, updated_at, download_root, estimate_bytes)
                 VALUES (?1, 'https://youtu.be/x', 1, ?2, ?3, 'Some Talk', 'abc',
                         'D:/Music/youtube/Some Talk [abc].webm', 0.5, 4096, 8192, 'was offline',
                         2, 7, 7, 'D:/Music', 9000)",
                rusqlite::params![id, status, stage],
            )
            .unwrap();
        }
        let before = job_rows(&conn);

        assert_eq!(recover_interrupted(&conn).unwrap(), 2);

        let after = job_rows(&conn);
        assert_eq!(after.len(), before.len());
        for (was, is) in before.iter().zip(&after) {
            let text = |v: &rusqlite::types::Value| match v {
                rusqlite::types::Value::Text(s) => s.clone(),
                other => format!("{other:?}"),
            };
            let id = text(&was[0].1);
            let ran = was
                .iter()
                .any(|(n, v)| n == "status" && text(v) == "running");
            for ((name, old), (_, new)) in was.iter().zip(is) {
                match (ran, name.as_str()) {
                    (true, "status") => assert_eq!(text(new), "queued", "job {id}"),
                    // When it was put back, and nothing else about it.
                    (true, "updated_at") => assert_ne!(new, old, "job {id}"),
                    _ => assert_eq!(new, old, "job {id}: {name}"),
                }
            }
        }
        // A second launch finds nothing left to recover.
        assert_eq!(recover_interrupted(&conn).unwrap(), 0);
    }

    /// D10: the queue comes back after a hard stop because the database is
    /// opened in WAL, and this is the only place that says so. What `open`
    /// sets is read back from the connection it returns; then the files are
    /// taken as they stand while that connection is still open, with
    /// nothing closed or checkpointed, which is what a killed app leaves,
    /// and the launch after it finds the download in them and puts it back
    /// in the queue.
    ///
    /// A kill, not a power cut, and no test here can stand in for one: the
    /// copy is read through the system's cache, so it holds every commit
    /// whether or not it had reached the disk. Under `synchronous = NORMAL`,
    /// which this pins, a power cut leaves the database whole and may still
    /// take the last commits before it (SQLite's own account of WAL; D204
    /// lists a job whose last writes went that way). That is the trade
    /// `open` makes on purpose, against a sync on every progress tick.
    #[test]
    fn the_database_opens_in_wal_and_the_queue_is_there_after_the_app_is_killed() {
        let dir = std::env::temp_dir().join(format!("hp-db-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // `open` makes the folder: a first launch has none.
        let path = dir.join("first-launch").join("hurricane-party.db");
        let wal = |p: &std::path::Path| PathBuf::from(format!("{}-wal", p.display()));
        let pragma = |conn: &Connection, name: &str| -> String {
            conn.query_row(&format!("PRAGMA {name}"), [], |r| {
                r.get::<_, rusqlite::types::Value>(0)
            })
            .map(|v| match v {
                rusqlite::types::Value::Text(s) => s,
                rusqlite::types::Value::Integer(n) => n.to_string(),
                other => format!("{other:?}"),
            })
            .unwrap()
        };

        let conn = open(&path).unwrap();
        assert_eq!(pragma(&conn, "journal_mode"), "wal");
        assert_eq!(pragma(&conn, "synchronous"), "1", "NORMAL, WAL's pairing");
        assert_eq!(pragma(&conn, "checkpoint_fullfsync"), "1", "a Mac's (D264)");
        // On, whoever turned them on: the bundled SQLite is built with them
        // on, so this notices `open` switching them off, and would not
        // notice its own line going while that build default stands.
        assert_eq!(pragma(&conn, "foreign_keys"), "1");
        // And they are enforced, not only switched on: a track cannot name a
        // root that is not there.
        assert!(conn
            .execute(
                "INSERT INTO media (root_id, relpath, kind, title, added_at)
                 VALUES (99, 'x.mp3', 'audio', 'x', 0)",
                [],
            )
            .is_err());
        conn.execute(
            "INSERT INTO jobs (id, url, status, stage, video_id, bytes_done, created_at, updated_at)
             VALUES (1, 'https://youtu.be/x', 'running', 'download', 'abc', 4096, 0, 0)",
            [],
        )
        .unwrap();
        assert!(wal(&path).is_file(), "the write went to the log");

        // The app is killed. What it leaves is these two files as they are
        // now, unclosed and uncheckpointed; the connection above never
        // closes them.
        let cut = dir.join("after-the-kill").join("hurricane-party.db");
        std::fs::create_dir_all(cut.parent().unwrap()).unwrap();
        for (from, to) in [(path.clone(), cut.clone()), (wal(&path), wal(&cut))] {
            std::fs::write(to, std::fs::read(from).unwrap()).unwrap();
        }

        // The next launch: the same `open`, on a database that is already
        // there, and the recovery lib.rs runs after it.
        let next = open(&cut).unwrap();
        assert_eq!(pragma(&next, "journal_mode"), "wal");
        assert_eq!(recover_interrupted(&next).unwrap(), 1);
        let kept: (String, String, String, i64) = next
            .query_row(
                "SELECT status, stage, video_id, bytes_done FROM jobs WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            kept,
            (
                "queued".to_string(),
                "download".to_string(),
                "abc".to_string(),
                4096
            )
        );

        drop(next);
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
