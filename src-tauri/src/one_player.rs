//! One player at a time on one data folder (D217).
//!
//! Two players on one database are not two views of one library. Each takes
//! the other's running downloads for ones a crash left behind and queues them
//! again (`db::recover_interrupted`), so two yt-dlps write one file; each has
//! its own idea of what is playing; and the second one's control pipe goes
//! unheard. So the first takes a lock on the folder and keeps it, and a
//! second start of the app never opens the database: it asks the first to
//! come forward, and goes.
//!
//! All of it is a plugin's `setup`, because that is what Tauri runs before it
//! makes a window. The library window is in `tauri.conf.json`, so by the
//! app's own `.setup` it exists already: a second start would flash one up,
//! and its page would be asking for a database nobody had opened.

use crate::db::{self, Db, DbError};
use crate::platform::{self, pipe};
use std::fs::{File, TryLockError};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

const DATABASE: &str = "hurricane-party.db";
/// Beside the database and always empty: the lock is on the file, not in it.
const LOCK: &str = "hurricane-party.lock";

/// How long a second start waits for the first to be gone. A Quit waits up to
/// 5 s for the downloads it stopped (D210) with the lock still held, and
/// Windows lets go of a dead process's locks in its own time; a person who
/// quits and starts again, or `tauri dev` replacing the exe, is not to be
/// told the player is running.
const PATIENCE: Duration = Duration::from_secs(8);
const PAUSE: Duration = Duration::from_millis(200);

/// How long the player has to come forward before it answers that it did not,
/// and how long the one asking waits for the answer. A player that is closing
/// still answers its pipe, but its windows no longer do.
const SHOW_WAIT: Duration = Duration::from_secs(1);
const ANSWER_WAIT: Duration = Duration::from_secs(2);
/// More than any answer to `hello` or `show`. The name could be held by
/// anything, and what holds it could write for ever.
const ANSWER_LIMIT: u64 = 64 * 1024;

/// What came of asking for the lock.
enum Claim<L> {
    Ours(L),
    /// Another player has it.
    Taken,
    /// The file could not be made, or this disk has no locks to give. That is
    /// not another player.
    NoLock(io::Error),
}

/// Ask for the folder's lock, without waiting.
///
/// The OS lets it go when the process ends, however it ends: a crash, a kill,
/// a power cut. Both say so, `LockFileEx` of Windows ("If a process terminates
/// with a portion of a file locked … the locks are unlocked by the operating
/// system") and `flock` of Linux, which drops it with the last descriptor. So
/// a lock file left behind means nothing, and there is no number in it to
/// check against the running processes. Rust opens files so that a child does
/// not inherit them, or a yt-dlp that outlived the player would keep it.
///
/// Nor is it one to tidy away: with the file gone the next start makes another
/// and locks that. Windows refuses to delete it while a player has it
/// (`open_lock`). Linux deletes what is open, so there it can still be done.
fn claim(dir: &Path) -> Claim<File> {
    match platform::platform().open_lock(&dir.join(LOCK)) {
        Ok(f) => match f.try_lock() {
            Ok(()) => Claim::Ours(f),
            Err(TryLockError::WouldBlock) => Claim::Taken,
            Err(TryLockError::Error(e)) => Claim::NoLock(e),
        },
        Err(e) => Claim::NoLock(e),
    }
}

/// How a start of the app turned out.
enum Turn<L> {
    /// The library is this process's to open.
    Ours(L),
    NoLock(io::Error),
    /// The player that has it came forward.
    CameForward,
    /// It has it still, and is not in front: it never answered, or the window
    /// system would not let it.
    StillThere,
}

/// Ask for the lock until it is given, the player that has it has answered, or
/// `again` says to stop. `ask` is whether that player came forward, and None
/// while it has not answered.
///
/// Asked each time round, not once: a player that is only just starting has
/// the lock before it has a pipe, and one that is closing has no way to come
/// forward, which is how waiting for it is told from giving up at once. One
/// that says it was not let to the front is there to stay.
fn wait_for_turn<L>(
    mut claim: impl FnMut() -> Claim<L>,
    mut ask: impl FnMut() -> Option<bool>,
    mut again: impl FnMut() -> bool,
) -> Turn<L> {
    loop {
        match claim() {
            Claim::Ours(l) => return Turn::Ours(l),
            Claim::NoLock(e) => return Turn::NoLock(e),
            Claim::Taken => {}
        }
        match ask() {
            Some(true) => return Turn::CameForward,
            Some(false) => return Turn::StillThere,
            None => {}
        }
        if !again() {
            return Turn::StillThere;
        }
    }
}

/// Ask the player on this pipe to come forward. What it says came of that, or
/// None when it does not say.
fn ask_to_show(name: &str) -> Option<bool> {
    tauri::async_runtime::block_on(async {
        let asked = tokio::time::timeout(ANSWER_WAIT, asked_to_show(name));
        asked.await.ok()?.ok()?
    })
}

async fn asked_to_show(name: &str) -> io::Result<Option<bool>> {
    let mut player = pipe::knock(name).await?;
    let hello = serde_json::json!({
        "id": 1,
        "cmd": "hello",
        "client": "hurricane-party",
        "protocol_version": hp_control::PROTOCOL_VERSION,
        "want": ["show"],
    });
    let show = serde_json::json!({ "id": 2, "cmd": "show" });
    player
        .write_all(format!("{hello}\n{show}\n").as_bytes())
        .await?;
    let mut lines = BufReader::new(player.take(ANSWER_LIMIT)).lines();
    while let Some(line) = lines.next_line().await? {
        let v: serde_json::Value = serde_json::from_str(&line).unwrap_or_default();
        if v["id"] == 2 {
            return Ok(v["result"]["shown"].as_bool());
        }
    }
    Ok(None)
}

/// The other end: `show` on the pipe. Does it on the UI thread, where the
/// windows are, and answers once it is done: whether the player came forward.
pub fn show(app: &AppHandle) -> Result<bool, String> {
    let a = app.clone();
    done_within(
        SHOW_WAIT,
        |job| app.run_on_main_thread(job).map_err(|e| e.to_string()),
        move || come_forward(&a),
    )
}

/// Hand `job` to another thread through `post` and wait for what comes of it.
/// An error when it has not run in `wait`, so a player whose UI thread has
/// stopped turning (it is closing, or stuck) never says it came forward.
///
/// Nor does it start after that. A thread that was stuck and turns again would
/// otherwise do it once for every start that was told no, long after the
/// person had gone on to something else.
fn done_within<T: Send + 'static>(
    wait: Duration,
    post: impl FnOnce(Box<dyn FnOnce() + Send>) -> Result<(), String>,
    job: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let (done, told) = std::sync::mpsc::channel();
    let until = Instant::now() + wait;
    post(Box::new(move || {
        if Instant::now() < until {
            let _ = done.send(job());
        }
    }))?;
    told.recv_timeout(wait)
        .map_err(|_| "the player did not come forward in time".to_string())
}

/// Bring the player to the front, as the person would find it if it had just
/// been started: Main in front with the keyboard, the library out of the
/// notification area or the taskbar (D87), the classic windows out of the
/// taskbar. False when the window system will not have it, and then nothing
/// has been touched.
///
/// D152 keeps every command on the pipe from raising a window, and this one is
/// asked for by nothing else than the person starting the app. Any program of
/// theirs can send it, so it does no more than that press would: nothing is
/// played, stopped or changed, and on Windows the keyboard is not taken from
/// someone who is typing (`WindowPlatform::activate`).
///
/// A click on the app's icon in a Mac's Dock is that same press (D253): macOS
/// starts no second copy for it, and tells the one there is.
pub fn come_forward(app: &AppHandle) -> bool {
    let p = platform::platform();
    let window = |label: &str| {
        app.get_webview_window(label)
            .map_or(platform::NativeWindow::NONE, |w| platform::handle_of(&w))
    };
    let main = window(crate::wm::label_of(crate::wm::MAIN));
    let came = front_first(
        || p.activate(main),
        || {
            crate::tray::bring_back_library(app);
            crate::wm::restore_group(app);
            // Under the player, which has the last word.
            p.raise_no_activate(window("library"));
        },
    );
    if came {
        crate::wm::raise_group(app, crate::wm::MAIN);
        crate::layout::ping(app);
    }
    came
}

/// Ask for the front, and only with it in hand bring up the rest. On Windows a
/// window that comes out of the taskbar takes the keyboard with it, whichever
/// call brings it and whoever is typing, so the asking cannot be left until
/// after (measured: `SW_RESTORE` and `SW_SHOWNOACTIVATE` both did, where
/// `SetForegroundWindow` had just been refused). Then once more, since one of
/// the rest may have taken the front from the one it was asked for.
fn front_first(front: impl Fn() -> bool, rest: impl FnOnce()) -> bool {
    if !front() {
        return false;
    }
    rest();
    front();
    true
}

/// The plugin: take the folder, then open the library in it. Leaves the
/// process here when there is no library to go on with.
pub fn init() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri::plugin::Builder::new("one-player")
        .setup(|app, _| {
            open(app);
            Ok(())
        })
        .build()
}

fn open(app: &AppHandle) {
    let dir = app
        .path()
        .app_data_dir()
        .unwrap_or_else(|e| leave(&no_folder(None, &e.to_string()), 1));
    if let Err(e) = std::fs::create_dir_all(&dir) {
        leave(&no_folder(Some(&dir), &e.to_string()), 1);
    }

    let until = Instant::now() + PATIENCE;
    let turn = wait_for_turn(
        || claim(&dir),
        || ask_to_show(hp_control::PIPE_NAME),
        || {
            let more = Instant::now() < until;
            if more {
                std::thread::sleep(PAUSE);
            }
            more
        },
    );
    match turn {
        // Never closed, so it is held until there is no process to hold it.
        Turn::Ours(lock) => std::mem::forget(lock),
        // As before there was a lock. If the folder is the trouble the
        // database says so next, in words.
        Turn::NoLock(e) => {
            eprintln!("one player: {LOCK} could not be locked ({e}); starting without it")
        }
        Turn::CameForward => {
            eprintln!("one player: already running, and brought to the front");
            std::process::exit(0);
        }
        Turn::StillThere => leave(&already(std::env::consts::OS), 0),
    }

    let path = dir.join(DATABASE);
    match db::open(&path) {
        Ok(conn) => {
            app.manage(Db(std::sync::Mutex::new(conn)));
        }
        Err(e) => leave(&no_library(&path, &e), 1),
    }
}

/// Say why in a box, since a release build has nowhere else to say it, and go.
fn leave(why: &str, code: i32) -> ! {
    eprintln!("{why}");
    platform::platform().message_box(why, code != 0);
    std::process::exit(code)
}

/// Where to look for the one that is running, and how to end it, by the names
/// they have on a Mac (D277) and on Windows.
fn already(os: &str) -> String {
    let (look, end) = match os {
        "macos" => (
            "in the Dock, or for its icon in the menu bar",
            "press Option-Command-Esc, pick hurricane-party and click Force Quit",
        ),
        _ => (
            "on the taskbar, or in the notification area",
            "end it in Task Manager, or sign out and in again",
        ),
    };
    format!(
        "hurricane-party is already running, but it did not come to the front when it was \
         asked.\n\nLook for it {look}. If you have just closed it, give it a moment and start it \
         again.\n\nIf it is nowhere to be found, or does not respond, {end}. Then start it again."
    )
}

fn no_folder(dir: Option<&Path>, e: &str) -> String {
    let which = match dir {
        Some(d) => format!(
            "could not make the folder it keeps its library in:\n\n{}",
            d.display()
        ),
        None => "could not find the folder it keeps its library in.".to_string(),
    };
    format!("hurricane-party {which}\n\nThe reason given: {e}\n\nIt cannot start without it.")
}

/// Why the library would not open, for a person. Nothing is set aside or
/// deleted for them: a file that will not open today can still be the only
/// copy of the library, and what to do with it is theirs to choose.
///
/// Moving it away is the one way on, so it says what goes with it. SQLite
/// keeps the newest changes in the `-wal` until it folds them in, and a new
/// database under the old name throws away the one it finds there.
fn no_library(path: &Path, e: &DbError) -> String {
    use rusqlite::ErrorCode as C;
    let code = match e {
        DbError::Sql(rusqlite::Error::SqliteFailure(f, _)) => Some(f.code),
        _ => None,
    };
    let plain = match code {
        Some(C::NotADatabase | C::DatabaseCorrupt) => {
            "The file is damaged, or it is not a library."
        }
        Some(C::DatabaseBusy | C::DatabaseLocked) => "Another program is using the file.",
        Some(C::ReadOnly) => "The file, or the folder it is in, can only be read.",
        Some(C::DiskFull) => "The drive is full.",
        Some(C::CannotOpen | C::PermissionDenied) => {
            "The file could not be opened. You may not have permission, or something else is in its place."
        }
        Some(C::SystemIoFailure) => "The drive could not be read or written.",
        _ => "Something in it could not be read.",
    };
    format!(
        "hurricane-party could not open its library:\n\n{}\n\n{plain} ({e})\n\nNothing has been \
         deleted or replaced, and your music and videos are not touched. It cannot start until \
         this file opens.\n\nIf you move it away to start with an empty library, move \
         {DATABASE}-wal and {DATABASE}-shm with it if they are there, and keep them together: \
         the newest changes can be in them.",
        path.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::path::PathBuf;

    /// A folder of this test's own, empty.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hp-one-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_folder_has_one_player_and_another_once_it_has_gone() {
        let dir = folder("lock");
        let Claim::Ours(first) = claim(&dir) else {
            panic!("an empty folder is free")
        };
        assert!(matches!(claim(&dir), Claim::Taken));
        assert!(matches!(claim(&dir), Claim::Taken), "asking takes nothing");
        // Another folder is another library.
        let other = folder("lock-other");
        assert!(matches!(claim(&other), Claim::Ours(_)));
        drop(first);
        assert!(matches!(claim(&dir), Claim::Ours(_)));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }

    /// The file outlives the process that made it, and says nothing by being
    /// there, whatever an older or a broken player left in it.
    #[test]
    fn a_lock_file_left_by_a_dead_player_stops_nobody() {
        let dir = folder("stale");
        std::fs::write(dir.join(LOCK), b"4242").unwrap();
        assert!(matches!(claim(&dir), Claim::Ours(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lock_that_cannot_be_made_is_not_another_player() {
        let dir = folder("nolock");
        std::fs::create_dir(dir.join(LOCK)).unwrap();
        assert!(matches!(claim(&dir), Claim::NoLock(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A player that is closing: it cannot come forward, and then it is gone.
    #[test]
    fn a_start_waits_for_a_player_that_is_closing() {
        let left = Cell::new(3);
        let asked = Cell::new(0);
        let turn = wait_for_turn(
            || match left.get() {
                0 => Claim::Ours(()),
                n => {
                    left.set(n - 1);
                    Claim::Taken
                }
            },
            || {
                asked.set(asked.get() + 1);
                None
            },
            || true,
        );
        assert!(matches!(turn, Turn::Ours(())));
        assert_eq!(asked.get(), 3);
    }

    /// One that is only just starting: no pipe the first time, then one.
    #[test]
    fn a_start_leaves_as_soon_as_the_player_comes_forward() {
        let asked = Cell::new(0);
        let waits = Cell::new(0);
        let turn = wait_for_turn(
            || Claim::<()>::Taken,
            || {
                asked.set(asked.get() + 1);
                (asked.get() == 2).then_some(true)
            },
            || {
                waits.set(waits.get() + 1);
                waits.get() < 5
            },
        );
        assert!(matches!(turn, Turn::CameForward));
        assert_eq!(waits.get(), 1);
    }

    #[test]
    fn a_start_gives_up_when_its_patience_does_and_asks_for_the_lock_last() {
        let claims = Cell::new(0);
        let rounds = Cell::new(2);
        let turn = wait_for_turn(
            || {
                claims.set(claims.get() + 1);
                Claim::<()>::Taken
            },
            || None,
            || {
                rounds.set(rounds.get() - 1);
                rounds.get() >= 0
            },
        );
        assert!(matches!(turn, Turn::StillThere));
        // Once to begin with, and once after each wait.
        assert_eq!(claims.get(), 3);
        // Longer than a Quit may take (D210).
        assert!(PATIENCE > Duration::from_secs(5) + SHOW_WAIT);
    }

    /// It answered, so it is not on its way out, and another try would only
    /// flash its taskbar button again.
    #[test]
    fn a_start_does_not_wait_on_a_player_that_was_not_let_to_the_front() {
        let turn = wait_for_turn(
            || Claim::<()>::Taken,
            || Some(false),
            || panic!("nothing to wait for"),
        );
        assert!(matches!(turn, Turn::StillThere));
    }

    /// Nothing to wait for: neither asked of anyone nor waited on.
    #[test]
    fn a_start_with_no_lock_to_be_had_goes_straight_on() {
        let turn = wait_for_turn(
            || Claim::<()>::NoLock(io::Error::other("no locks here")),
            || panic!("nobody to ask"),
            || panic!("nothing to wait for"),
        );
        assert!(matches!(turn, Turn::NoLock(_)));
    }

    /// A player on a pipe of this test's own, which answers `show` with
    /// `answer` and hands back what it was sent.
    fn player(what: &str, answer: &'static str) -> (String, impl Fn() -> Vec<String>) {
        let name = format!(r"\\.\pipe\hp-test-{}-show-{what}", std::process::id());
        let mut l = tauri::async_runtime::block_on(async {
            pipe::listen(&name, pipe::ListenOptions::default()).unwrap()
        });
        let (tx, rx) = std::sync::mpsc::channel();
        tauri::async_runtime::spawn(async move {
            let (reader, mut writer) = tokio::io::split(l.accept().await.unwrap());
            let mut lines = BufReader::new(reader).lines();
            let hello = lines.next_line().await.unwrap().unwrap();
            let show = lines.next_line().await.unwrap().unwrap();
            tx.send(vec![hello, show]).unwrap();
            let said = format!("{{\"id\":1,\"ok\":true,\"result\":{{}}}}\n{answer}\n");
            let _ = writer.write_all(said.as_bytes()).await;
            // Until the client has gone, so the answer is not cut off.
            let _ = lines.next_line().await;
        });
        (name, move || rx.recv().unwrap())
    }

    /// What is sent is what the pipe takes, and only what is said of `show`
    /// is an answer: not the yes to `hello`, and not a refusal, which a player
    /// that is closing gives.
    #[test]
    fn the_running_player_is_asked_and_only_its_yes_counts() {
        let (name, sent) = player("yes", r#"{"id":2,"ok":true,"result":{"shown":true}}"#);
        assert_eq!(ask_to_show(&name), Some(true));
        let said: Vec<_> = sent()
            .iter()
            .map(|l| {
                serde_json::from_str::<hp_control::Request>(l)
                    .unwrap()
                    .parse()
                    .unwrap()
            })
            .collect();
        let hp_control::Command::Hello { want, .. } = &said[0] else {
            panic!("{:?}", said[0])
        };
        assert_eq!(want.as_deref(), Some(&["show".to_string()][..]));
        assert_eq!(said[1], hp_control::Command::Show);

        let (name, _sent) = player("kept", r#"{"id":2,"ok":true,"result":{"shown":false}}"#);
        assert_eq!(ask_to_show(&name), Some(false));

        let (name, _sent) = player("no", r#"{"id":2,"ok":false,"error":"too busy"}"#);
        assert_eq!(ask_to_show(&name), None);

        // Nobody there at all.
        let nobody = format!(r"\\.\pipe\hp-test-{}-show-nobody", std::process::id());
        assert_eq!(ask_to_show(&nobody), None);
    }

    #[test]
    fn a_player_says_it_came_forward_only_once_it_has() {
        let (ran, seen) = std::sync::mpsc::channel();
        let here = |job: Box<dyn FnOnce() + Send>| {
            job();
            Ok(())
        };
        let long = Duration::from_secs(60);
        assert_eq!(
            done_within(long, here, move || {
                ran.send(()).unwrap();
                false
            }),
            Ok(false)
        );
        assert!(seen.try_recv().is_ok());

        // A UI thread that has stopped turning: the job is only kept.
        let (ran, seen) = std::sync::mpsc::channel();
        let kept = Cell::new(None);
        let late = done_within(
            Duration::ZERO,
            |job| {
                kept.set(Some(job));
                Ok(())
            },
            move || ran.send(()).unwrap(),
        );
        assert!(late.is_err());
        // And when it turns again, a start that was told no is left at that.
        kept.take().unwrap()();
        assert!(seen.try_recv().is_err());
    }

    #[test]
    fn nothing_is_brought_up_until_the_front_is_given() {
        let did = std::cell::RefCell::new(Vec::new());
        let front = |given: bool| {
            did.borrow_mut().push("front");
            given
        };
        let rest = || did.borrow_mut().push("rest");
        assert!(!front_first(|| front(false), rest));
        assert_eq!(did.take(), ["front"]);
        assert!(front_first(|| front(true), rest));
        assert_eq!(did.take(), ["front", "rest", "front"]);
    }

    /// Each system's own names, or a person is sent to look for what is not
    /// there (D277).
    #[test]
    fn a_player_that_will_not_come_forward_is_looked_for_where_the_system_has_it() {
        let (mac, windows) = (already("macos"), already("windows"));
        assert!(mac.contains("Dock") && mac.contains("Force Quit"), "{mac}");
        for theirs in ["taskbar", "notification area", "Task Manager", "  "] {
            assert!(!mac.contains(theirs), "{mac}");
        }
        assert!(windows.contains("on the taskbar") && windows.contains("Task Manager"));
        assert!(!windows.contains("  "), "{windows}");
    }

    #[test]
    fn a_file_that_is_not_a_library_is_named_and_left_as_it_was() {
        let dir = folder("junk");
        let path = dir.join(DATABASE);
        let junk = b"this is not a database, and it is long enough to be read as one".repeat(20);
        std::fs::write(&path, &junk).unwrap();
        let e = db::open(&path).err().unwrap();
        let said = no_library(&path, &e);
        assert!(said.contains(&path.display().to_string()), "{said}");
        assert!(said.contains("damaged"), "{said}");
        // What holds the newest changes goes with it, or they are lost.
        assert!(said.contains("hurricane-party.db-wal"), "{said}");
        assert_eq!(std::fs::read(&path).unwrap(), junk);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_library_that_cannot_be_opened_says_so_in_words() {
        let dir = folder("dir");
        let path = dir.join(DATABASE);
        std::fs::create_dir(&path).unwrap();
        let e = db::open(&path).err().unwrap();
        let said = no_library(&path, &e);
        assert!(said.contains("could not be opened"), "{said}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
