mod again;
pub mod bond;
mod companion;
mod control;
mod db;
mod drives;
mod egress;
mod eq_presets;
mod frames;
mod integrity;
mod jobs;
mod layout;
mod library;
mod localimport;
mod media_keys;
mod media_server;
mod one_player;
mod packs;
mod pages;
mod painted;
mod pipeline;
pub mod platform;
mod playlist;
mod prep;
mod radar;
mod skins;
mod smart;
mod sound_name;
mod storage;
mod tray;
mod unpacked;
mod video;
mod viz;
mod watch;
mod webview;
pub mod wm;

use db::Db;
use jobs::{Job, RunnerHandle};
use tauri::{AppHandle, Emitter, Manager};

// ---- import -----------------------------------------------------------------

/// Phase 1 — show the user what they're about to download before downloading it.
#[tauri::command]
async fn probe_url(
    app: AppHandle,
    url: String,
) -> Result<pipeline::Probed, pipeline::PipelineError> {
    pipeline::probe(&app, url.trim(), None).await
}

/// Queue a URL, or find it queued already (D222). Returns immediately; the
/// runner picks it up.
#[tauri::command]
fn enqueue_url(
    app: AppHandle,
    url: String,
    want_video: Option<bool>,
) -> Result<jobs::Queued, String> {
    // Validate before it reaches the queue so a bad URL fails at the button,
    // not three seconds later inside a worker.
    let clean = pipeline::validate_url(&url).map_err(|e| e.to_string())?;
    // A list with no video in it is not one job (#137): `--no-playlist` has
    // nothing to reduce, so yt-dlp would download the entire list under a
    // single queue row. It is read with `probe_playlist` instead.
    if pipeline::list_id_of(&clean).is_some() && !pipeline::names_a_video(&clean) {
        return Err(
            "That link is a playlist, not a video. Paste it in the URL field to pick from it."
                .to_string(),
        );
    }
    jobs::enqueue(&app, url.trim(), want_video.unwrap_or(false)).map_err(|e| e.to_string())
}

/// Whether a link names one video, and not only a list (#137). The library
/// asks when a pasted list will not be read, and queues the video instead.
#[tauri::command]
fn names_a_video(url: String) -> bool {
    pipeline::validate_url(&url).is_ok_and(|url| pipeline::names_a_video(&url))
}

/// Read a pasted list without downloading anything (#137): its title, and
/// every entry with whether the library already has it.
#[tauri::command]
async fn probe_playlist(
    app: AppHandle,
    url: String,
) -> Result<pipeline::PlaylistProbe, pipeline::PipelineError> {
    pipeline::probe_playlist(&app, url.trim()).await
}

/// Queue the entries a person kept, into a playlist named after the list
/// (#137).
///
/// Every job carries the playlist's id, so the association survives a kill:
/// forty jobs that come back after a power cut still know which list they
/// were for. Returns the playlist and how many jobs went in.
#[tauri::command]
fn enqueue_playlist(
    app: AppHandle,
    name: String,
    urls: Vec<String>,
    want_video: Option<bool>,
) -> Result<QueuedList, String> {
    for url in &urls {
        pipeline::validate_url(url).map_err(|e| e.to_string())?;
    }
    let name = name.trim();
    let name = if name.is_empty() { "Playlist" } else { name };
    // The folder is decided at the press, as it is for one link (D136).
    let root = pipeline::library_root(&app)
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    let (playlist_id, ids) = {
        let state = app.state::<Db>();
        let mut conn = state.0.lock().unwrap();
        jobs::queue_list(
            &mut conn,
            name,
            &urls,
            want_video.unwrap_or(false),
            root.as_deref(),
        )
        .map_err(|e| e.to_string())?
    };
    jobs::tell_queued(&app);
    let _ = app.emit("library-changed", ());
    Ok(QueuedList {
        playlist_id,
        queued: ids.len(),
        ids,
    })
}

/// What `enqueue_playlist` made.
#[derive(serde::Serialize)]
struct QueuedList {
    playlist_id: i64,
    queued: usize,
    /// The jobs, so a storage warning can offer to make them audio (#162).
    ids: Vec<i64>,
}

/// Work that waits on a disk, off the thread that serves the windows (D218).
///
/// A command that is not `async` runs on that thread, and while it waits no
/// window draws, drags or answers. A drive asleep takes seconds and a server
/// that has gone takes half a minute, so a command that asks a disk a person
/// can unplug does it through here, or is all of it marked `command(async)`,
/// as the ones that read or write what a person picked are. The answer comes
/// back a moment later, which its caller has to be ready for.
async fn off_the_windows<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, db::DbError> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| db::DbError::Io(e.to_string()))
}

// ---- the storage budget (#162, D138) ------------------------------------------

/// What the library takes, the download drive's room, the ceiling, and the
/// rates estimates are made from.
#[tauri::command]
async fn storage_status(app: AppHandle) -> Result<storage::Status, db::DbError> {
    off_the_windows(move || storage::status(&app)).await?
}

/// Set a ceiling on the whole library in bytes, or take it away with null.
#[tauri::command]
async fn set_storage_ceiling(
    app: AppHandle,
    bytes: Option<u64>,
) -> Result<storage::Status, db::DbError> {
    {
        let state = app.state::<Db>();
        let conn = state.0.lock().unwrap();
        storage::set_ceiling(&conn, bytes)?;
    }
    off_the_windows(move || storage::status(&app)).await?
}

// ---- integrity checking (#164, D142) ------------------------------------------

/// The rows a check has marked, for the library's line.
#[tauri::command]
async fn integrity_failures(app: AppHandle) -> Result<Vec<integrity::Failed>, db::DbError> {
    off_the_windows(move || {
        integrity::failures(&app.state::<Db>(), &app.state::<drives::Presence>())
    })
    .await?
}

/// Take a file as it is now and hash it again: what a person presses when
/// they changed it themselves. The database is handed over whole, not
/// locked here: `accept` holds it to find the file and to write, and lets it
/// go for the read, which for a film is minutes (D205).
#[tauri::command]
async fn integrity_accept(app: AppHandle, id: i64) -> Result<(), String> {
    let app2 = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app2.state::<Db>();
        integrity::accept(&state, id)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    let _ = app.emit("integrity:changed", ());
    Ok(())
}

/// Delete a damaged download and fetch it again for the same track (D220).
/// `path` is the file the dialog named and the person agreed to delete;
/// `None` when the track had no file to ask about.
#[tauri::command]
async fn download_again(app: AppHandle, id: i64, path: Option<String>) -> Result<(), db::DbError> {
    off_the_windows(move || again::download_again(&app, id, path.as_deref())).await?
}

/// Check everything now, for the day before a storm. Returns as soon as the
/// pass has started; it says how far it has got on `integrity:progress`.
#[tauri::command]
fn integrity_check_now(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let report = integrity::sweep(&app, integrity::Pace::Now).await;
        let _ = app.emit("integrity:done", report);
        let _ = app.emit("integrity:changed", ());
    });
}

// ---- Hurricane Party Planning: prep mode (#163, D140) -------------------------

/// The prep window, opened on demand and brought forward if it is open (O5).
/// Async, as a window must be built off the main thread on Windows.
#[tauri::command]
async fn open_prep(app: AppHandle) -> Result<(), String> {
    show_prep(&app)
}

pub(crate) fn show_prep(app: &AppHandle) -> Result<(), String> {
    const LABEL: &str = "prep";
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        layout::ping(app);
        return Ok(());
    }
    webview::window(app, LABEL, "prep.html")
        .title("Hurricane Party Planning")
        .inner_size(760.0, 620.0)
        .min_inner_size(520.0, 420.0)
        .resizable(true)
        .decorations(true)
        .build()
        .map_err(|e| e.to_string())?;
    Ok(())
}

// ---- the settings window (#233, D173) ----------------------------------------

/// The settings window, opened from the library's ⚙ Settings and brought
/// forward if it is open: the set-once things that crowded the library's
/// header, in a decorated window of their own like prep mode (O5).
#[tauri::command]
async fn open_settings(app: AppHandle) -> Result<(), String> {
    const LABEL: &str = "settings";
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        layout::ping(&app);
        return Ok(());
    }
    webview::window(&app, LABEL, "settings.html")
        .title("hurricane-party — settings")
        .inner_size(780.0, 540.0)
        .min_inner_size(380.0, 360.0)
        .resizable(true)
        .decorations(true)
        .build()
        .map_err(|e| e.to_string())?;
    Ok(())
}

// ---- the visuals window (#167, D169) -----------------------------------------

const VISUALS: &str = "visuals";

/// The visuals window, opened by Main's VIS button and brought forward if it
/// is open. Decorated and outside the bond group, like the video window (D13).
#[tauri::command]
async fn open_visuals(app: AppHandle) -> Result<(), String> {
    if let Some(w) = app.get_webview_window(VISUALS) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        layout::ping(&app);
        return Ok(());
    }
    let w = webview::window(&app, VISUALS, "visuals.html")
        .title("hurricane-party — visuals")
        .inner_size(960.0, 540.0)
        .min_inner_size(320.0, 180.0)
        .resizable(true)
        .decorations(true)
        .build()
        .map_err(|e| e.to_string())?;
    let handle = app.clone();
    w.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::Destroyed) {
            viz::visuals_gone(&handle);
        }
    });
    Ok(())
}

/// The visuals page listens here for its frames: sixty a second while the
/// window is open, from the analyser Main already has (D169).
#[tauri::command]
fn visuals_subscribe(app: AppHandle, frames: tauri::ipc::Channel<tauri::ipc::InvokeResponseBody>) {
    viz::subscribe_visuals(&app, frames);
}

/// Full screen on or off (`None` toggles). Returns what it is now.
#[tauri::command]
fn visuals_fullscreen(app: AppHandle, on: Option<bool>) -> Result<bool, String> {
    let w = app
        .get_webview_window(VISUALS)
        .ok_or("the visuals window is not open")?;
    let now = w.is_fullscreen().map_err(|e| e.to_string())?;
    let want = on.unwrap_or(!now);
    if want != now {
        w.set_fullscreen(want).map_err(|e| e.to_string())?;
    }
    Ok(want)
}

#[tauri::command]
fn prep_lines(app: AppHandle, text: String) -> Vec<prep::Line> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    prep::lines(&conn, &text)
}

#[tauri::command]
async fn prep_read(app: AppHandle, url: String) -> prep::Read {
    prep::read(&app, url.trim()).await
}

#[tauri::command]
fn prep_go(app: AppHandle, run: prep::Go) -> Result<i64, String> {
    prep::go(&app, &run)
}

#[tauri::command]
fn prep_progress(app: AppHandle) -> Result<Option<prep::Progress>, String> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    prep::latest(&conn).map_err(|e| e.to_string())
}

#[tauri::command]
fn prep_act(app: AppHandle, batch_id: i64, action: String) -> Result<usize, String> {
    prep::act(&app, batch_id, &action)
}

#[tauri::command]
fn get_prep_draft(app: AppHandle) -> String {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    db::get_setting(&conn, prep::DRAFT_SETTING).unwrap_or_default()
}

#[tauri::command]
fn set_prep_draft(app: AppHandle, text: String) -> Result<(), String> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    db::set_setting(&conn, prep::DRAFT_SETTING, &text).map_err(|e| e.to_string())
}

/// What `audio_from_video` queued.
#[derive(serde::Serialize)]
struct FromVideo {
    job_id: i64,
    title: String,
    /// What the video takes, the space removing it would give back.
    bytes: Option<i64>,
}

/// Make an MP3 of a video already in the library (#162, D138): an audio job
/// for the same video, queued for the folder the video is in, so the audio
/// path extracts from the file on disk (D80). The video stays; removing it
/// and deleting its file is the person's next step, as it always is (D83).
#[tauri::command]
fn audio_from_video(app: AppHandle, id: i64) -> Result<FromVideo, String> {
    let (root, relpath, kind, title, bytes) = {
        let state = app.state::<Db>();
        let conn = state.0.lock().unwrap();
        conn.query_row(
            "SELECT r.path, m.relpath, m.kind, m.title, m.filesize
             FROM media m JOIN library_roots r ON r.id = m.root_id WHERE m.id = ?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                ))
            },
        )
        .map_err(|_| "That track is not in the library any more.".to_string())?
    };
    if kind != "video" {
        return Err("That is already audio.".into());
    }
    let file = std::path::Path::new(&root).join(&relpath);
    // D138 refuses a .webm video, because the audio path used to tidy any
    // .webm next to the MP3 it made as its own scratch, so the video would go
    // before a person chose to delete it. It no longer does (D204: a job
    // clears away only the file its own download wrote), so the reason has
    // gone and the words no longer give it. Lifting the refusal is the
    // owner's call, and is not made here.
    if file
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("webm"))
    {
        return Err("A .webm video can't be made audio only here.".into());
    }
    let (link, from_a_download) = {
        let state = app.state::<Db>();
        let conn = state.0.lock().unwrap();
        // The answer Download again… goes by: a video is about to be deleted
        // for what this link sends (D227).
        let link = again::link_of(&conn, &file).map_err(|e| e.to_string())?;
        let from = again::from_a_download(&conn, &file).map_err(|e| e.to_string())?;
        (link.map(|(url, _)| url), from)
    };
    let url = link
        .or_else(|| {
            // Downloads nest by extractor (`youtube\Song [id].mp4`); a row whose
            // job has been cleared still says where it came from.
            let folder = relpath.split(['\\', '/']).next()?;
            let video_id = pipeline::video_id_of(&file)?;
            folder
                .eq_ignore_ascii_case("youtube")
                .then(|| format!("https://www.youtube.com/watch?v={video_id}"))
        })
        .ok_or(if from_a_download {
            "Two downloads share this video's name, so there is no telling which link to make its audio from."
        } else {
            "This video didn't come from a download, so there is no link to make its audio from."
        })?;
    let job_id = jobs::enqueue_in(&app, &url, false, Some(root))
        .map_err(|e| e.to_string())?
        .id;
    Ok(FromVideo {
        job_id,
        title,
        bytes,
    })
}

/// Make video downloads audio ones, the way out a storage warning offers.
/// Each says what happened to it, and what its video download left behind.
#[tauri::command]
async fn make_audio_only(app: AppHandle, ids: Vec<i64>) -> Result<Vec<jobs::AudioOnly>, String> {
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        out.push(
            jobs::make_audio(&app, id)
                .await
                .map_err(|e| e.to_string())?,
        );
    }
    Ok(out)
}

// ---- queue ------------------------------------------------------------------

#[tauri::command]
fn list_jobs(app: AppHandle) -> Result<Vec<Job>, db::DbError> {
    let conn = app.state::<Db>();
    let conn = conn.0.lock().unwrap();
    jobs::list(&conn)
}

#[tauri::command]
fn retry_job(app: AppHandle, id: i64) -> Result<(), db::DbError> {
    jobs::retry(&app, id)
}

/// Stop a download and drop it from the queue (D117). Before this, the
/// button that called `cancel_job` was labelled Pause and did neither.
#[tauri::command]
fn cancel_job(app: AppHandle, id: i64) -> Result<(), db::DbError> {
    jobs::cancel(&app, id)
}

/// Clear finished downloads from the Downloads list. Returns how many.
#[tauri::command]
fn dismiss_jobs(app: AppHandle, ids: Vec<i64>) -> Result<usize, db::DbError> {
    jobs::dismiss(&app, &ids)
}

/// Stop a download and keep its bytes for later (D117).
#[tauri::command]
fn pause_job(app: AppHandle, id: i64) -> Result<(), db::DbError> {
    jobs::pause(&app, id)
}

/// Pick a paused download up where it stopped (D117).
#[tauri::command]
fn resume_job(app: AppHandle, id: i64) -> Result<(), db::DbError> {
    jobs::resume(&app, id)
}

/// Pause, resume or cancel every unfinished download of one playlist import
/// (D117). `action` is "pause", "resume" or "cancel"; returns how many changed.
#[tauri::command]
fn playlist_jobs(app: AppHandle, playlist_id: i64, action: String) -> Result<usize, String> {
    let action = match action.as_str() {
        "pause" => jobs::ListAction::Pause,
        "resume" => jobs::ListAction::Resume,
        "cancel" => jobs::ListAction::Cancel,
        other => return Err(format!("no such action: {other}")),
    };
    jobs::apply_to_list(&app, playlist_id, action).map_err(|e| e.to_string())
}

// ---- library ----------------------------------------------------------------

#[tauri::command]
fn list_tracks(app: AppHandle) -> Result<Vec<playlist::MediaRow>, db::DbError> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    playlist::list_media(&conn)
}

#[tauri::command]
fn library_path(app: AppHandle) -> Result<String, pipeline::PipelineError> {
    Ok(pipeline::library_root(&app)?.to_string_lossy().to_string())
}

/// Where downloads go (#154, D136): the folder, whether a person chose it or
/// it is the app's own, and whether it is there: false once it has said that
/// it is not (`drives::Presence::out`). `library-changed` says that it has
/// answered something else since.
#[derive(serde::Serialize)]
struct DownloadDir {
    path: String,
    chosen: bool,
    present: bool,
}

fn download_dir(app: &AppHandle) -> Result<DownloadDir, String> {
    let chosen = pipeline::chosen_root(app);
    let path = pipeline::library_root(app).map_err(|e| e.to_string())?;
    let path = path.to_string_lossy().into_owned();
    Ok(DownloadDir {
        present: !app.state::<drives::Presence>().out(&path),
        chosen: chosen.is_some(),
        path,
    })
}

#[tauri::command]
fn get_download_dir(app: AppHandle) -> Result<DownloadDir, String> {
    download_dir(&app)
}

/// Send new downloads to another folder, or back to the app's own with "".
///
/// Downloads already queued keep the folder they were queued for, and what
/// is already downloaded stays where it is (#154, the owner's calls). The
/// folder must exist and take a file now, so a read-only or mistyped choice
/// fails at the button. Its files are allowed to play at once, and the queue
/// is woken in case downloads were waiting on a folder.
#[tauri::command]
async fn set_download_dir(app: AppHandle, path: String) -> Result<DownloadDir, String> {
    let mut p = path.trim().to_string();
    if !p.is_empty() {
        if !std::path::Path::new(&p).is_absolute() {
            return Err("that path is not absolute".into());
        }
        let app2 = app.clone();
        p = off_the_windows(move || {
            if !drives::here(&p, None) {
                return Err("there is no folder there".to_string());
            }
            let probe = std::path::Path::new(&p).join(".hurricane-party-write-test");
            std::fs::write(&probe, b"").map_err(|e| format!("the app cannot write there: {e}"))?;
            let _ = std::fs::remove_file(&probe);
            // As the library calls it, so what lands there is in one root with
            // what is there (D228). A drive the system will not say more of
            // keeps the name it was picked by: it takes a file, as was seen.
            let (db, presence) = (app2.state::<Db>(), app2.state::<drives::Presence>());
            let name = localimport::name_of_folder(&db, std::path::Path::new(&p), |root| {
                presence.out(root)
            });
            let path = name.unwrap_or(p);
            // Chosen again with its drive out, a root is out all the same,
            // however much of a folder its mount point is (#275).
            let volume = {
                let conn = db.0.lock().unwrap();
                drives::at(&conn, &path).map_err(|e| e.to_string())?.volume
            };
            drives::check(&app2, &path, volume.as_deref());
            Ok(path)
        })
        .await
        .map_err(|e| e.to_string())??;
    }
    {
        let state = app.state::<Db>();
        let conn = state.0.lock().unwrap();
        db::set_setting(&conn, pipeline::DOWNLOAD_DIR_SETTING, &p).map_err(|e| e.to_string())?;
    }
    app.state::<RunnerHandle>().notify.notify_one();
    let _ = app.emit("jobs-changed", ());
    download_dir(&app)
}

/// Open the library folder in Explorer (#155). It takes no path: the folder
/// is the one downloads go to, so a page that asks can open that and nothing
/// else. `library_root` makes the app's own folder again if it has gone, as a
/// download would.
///
/// Whether there is a folder to open is all it asks, and it tells nobody.
/// That is not whether the root is there: on Linux a mount point is a folder
/// with its drive out too (#275), and an answer from here put its tracks back
/// as ones that play.
#[tauri::command]
async fn open_library_folder(app: AppHandle) -> Result<(), String> {
    let dir = pipeline::library_root(&app).map_err(|e| e.to_string())?;
    show_folder(&app, dir).await
}

/// Open one of the app's own folders in Explorer. Never a command itself: the
/// commands that use it each say which folder, and none takes one from a page.
async fn show_folder(app: &AppHandle, dir: std::path::PathBuf) -> Result<(), String> {
    let path = dir.to_string_lossy().into_owned();
    if !off_the_windows(move || drives::here(&path, None))
        .await
        .map_err(|e| e.to_string())?
    {
        return Err(format!("{} is not there", dir.display()));
    }
    // The shell is spoken to from the thread the windows are on, which is
    // the one that is set up for it, and now that the folder has answered.
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(platform::platform().open_folder(&dir));
    })
    .map_err(|e| e.to_string())?;
    rx.await.map_err(|e| e.to_string())?
}

// ---- local folder import (D28 roots, D34 titles, D50 tags) -----------------

#[tauri::command]
async fn add_local_folder(
    app: AppHandle,
    path: String,
    label: Option<String>,
) -> Result<localimport::ScanReport, db::DbError> {
    let p = std::path::PathBuf::from(&path);
    let label = label.unwrap_or_else(|| {
        p.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or(path.clone())
    });
    // Scanning a big folder blocks on I/O and tag reads, so keep it off the
    // main thread rather than freezing the window.
    let app2 = app.clone();
    let report =
        tauri::async_runtime::spawn_blocking(move || localimport::scan_root(&app2, &p, &label))
            .await
            .map_err(|e| db::DbError::Io(e.to_string()))??;
    // A folder just added is watched from now, not in ten seconds (#111).
    watch::nudge(&app);
    Ok(report)
}

#[tauri::command]
fn list_roots(app: AppHandle) -> Result<Vec<localimport::Root>, db::DbError> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    localimport::list_roots(&conn, &app.state::<drives::Presence>())
}

/// The root a track is under, named, when its drive is out (D143). Main asks
/// when a file will not open, so it says "plug it in" rather than offering to
/// remove a track that is only away.
///
/// The file not opening is newer than the root's last answer, so a root that
/// was there is asked again. One that was out already is not waited for.
#[tauri::command]
async fn track_drive_out(app: AppHandle, id: i64) -> Result<Option<String>, db::DbError> {
    let root = {
        let state = app.state::<Db>();
        let conn = state.0.lock().unwrap();
        drives::root_of(&conn, id)?
    };
    let Some(root) = root else {
        return Ok(None);
    };
    if !app.state::<drives::Presence>().there(&root.path) {
        return Ok(Some(root.label));
    }
    off_the_windows(move || {
        let there = drives::check(&app, &root.path, root.volume.as_deref());
        (!there).then_some(root.label)
    })
    .await
}

// ---- taking things out (#78) -------------------------------------------------

/// The row goes; the file stays. Returns where the file still is, so the
/// library window can offer the separate step.
#[tauri::command]
async fn remove_from_library(app: AppHandle, id: i64) -> Result<library::Removed, db::DbError> {
    let app2 = app.clone();
    let removed = off_the_windows(move || library::remove(&app2.state::<Db>(), id)).await??;
    let _ = app.emit("library-changed", ());
    Ok(removed)
}

/// A checked selection goes together (D84), in one transaction.
#[tauri::command]
async fn remove_tracks(
    app: AppHandle,
    ids: Vec<i64>,
) -> Result<Vec<library::Removed>, db::DbError> {
    let app2 = app.clone();
    let removed =
        off_the_windows(move || library::remove_many(&app2.state::<Db>(), &ids)).await??;
    if !removed.is_empty() {
        let _ = app.emit("library-changed", ());
    }
    Ok(removed)
}

/// Drop the rows under one root whose files are gone. Returns how many.
#[tauri::command]
async fn prune_root(app: AppHandle, root_id: i64) -> Result<usize, db::DbError> {
    let app2 = app.clone();
    let n = off_the_windows(move || library::prune(&app2.state::<Db>(), root_id)).await??;
    if n > 0 {
        let _ = app.emit("library-changed", ());
    }
    Ok(n)
}

/// The one destructive action. Inside a library root only; the frontend has
/// already shown the path and asked.
#[tauri::command]
async fn delete_media_file(app: AppHandle, path: String) -> Result<(), db::DbError> {
    off_the_windows(move || {
        let presence = app.state::<drives::Presence>();
        library::delete_file(&app.state::<Db>(), &path, |root| presence.out(root))
    })
    .await?
}

// ---- control API (D9/D15) ---------------------------------------------------

/// The webview reporting playback state. Rust has no audio (D5), so this is
/// the only way the control channel can answer `status` truthfully.
///
/// `started` comes only from Main, with the report it makes as it asks its
/// element to play a track that has not begun (D214); the video window never
/// sends it.
#[tauri::command]
fn report_state(app: AppHandle, state: hp_control::PlayerState, started: Option<bool>) {
    control::update_state(&app, state, started.unwrap_or(false));
}

/// Main reporting the analyser's ramp, which it resolves from the skin and
/// the theme (#183, D101). The pipe's `palette` and `palette_changed` come
/// from what Main last said.
#[tauri::command]
fn report_palette(app: AppHandle, viscolor: Vec<String>) -> Result<(), String> {
    control::update_palette(&app, &viscolor)
}

/// Main's own buttons, seek bar and volume, through the same router as the
/// pipe (D81): whatever is playing gets the command.
#[tauri::command]
fn transport(app: AppHandle, cmd: String, arg: Option<f64>) -> Result<(), String> {
    // A press in Main or its mini-player: the person is here, so a video it
    // resumes may come up (#191).
    control::route(&app, &cmd, arg, true)
}

/// What the channel says is playing, for Main's display on mount (D81);
/// after that Rust pushes every change as `player:current`.
#[tauri::command]
fn transport_state(app: AppHandle) -> hp_control::PlayerState {
    control::current(&app)
}

/// The track's level, as Main last set it: what a video window with no level
/// of its own plays its first video at (D214). It asks, so no window has to
/// be told. `None` until Main has reported.
#[tauri::command]
fn track_level(app: AppHandle) -> Option<f64> {
    control::track_level(&app)
}

// ---- viz stream (D15, #6) ---------------------------------------------------

/// One source frame from Main's stream analyser: scalars in the headers, the
/// raw FFT bins as the body. Sixty times a second while anyone is subscribed,
/// so it takes bytes rather than a JSON array of numbers.
#[tauri::command]
fn viz_frame(app: AppHandle, request: tauri::ipc::Request<'_>) -> Result<(), String> {
    viz::on_request(&app, &request)
}

/// Main asks on mount whether anyone is listening and how fast; afterwards
/// the hub pushes changes as `viz:capture`.
#[tauri::command]
fn viz_demand(app: AppHandle) -> viz::Demand {
    viz::demand(&app)
}

// ---- video window (D13) -----------------------------------------------------

/// Open (or focus) the video window for a track.
///
/// A real OS window: decorated, resizable, and deliberately NOT part of the
/// bond group — the three classic 275px windows are the only skinned,
/// undecorated ones. It loads its own HTML entry point rather than a route, so
/// the frontend stays plain Vite; v0.4 adds eq.html and playlist.html the same
/// way.
#[tauri::command]
async fn open_video(app: AppHandle, id: i64, raise: Option<bool>) -> Result<(), String> {
    const LABEL: &str = "video";
    // #191, D152: `raise` is true only when the person pressed play on that
    // video's row. Then the window comes up, out of the taskbar if it is
    // there, without taking focus. Anything automatic, a track ending into a
    // video, Next, the pipe, leaves it where it is.
    let raise = raise.unwrap_or(false);

    // Serialized, ack wait included: see `video::OpenLock` for the gap this
    // closes. Held to the end of the function on every path.
    let lock = app.state::<video::OpenLock>();
    let _one_at_a_time = lock.0.lock().await;

    if let Some(w) = app.get_webview_window(LABEL) {
        // Already open: tell it to switch, and wait for it to say it has.
        //
        // D67: the emit cannot report a dead webview, so the ack's absence is
        // the only failure signal there is. D68: an event rather than a
        // navigation, so the bundle does not reload and a re-click of the
        // track already showing does not rewind it. Register before the emit
        // so an ack that beats the wait is already in the channel.
        let pending = app.state::<video::SwitchAcks>().expect(id);
        let started = std::time::Instant::now();
        app.emit_to(LABEL, video::SWITCH_EVENT, id)
            .map_err(|e| e.to_string())?;
        pending
            .wait(video::ACK_TIMEOUT)
            .await
            .map_err(|e| e.to_string())?;
        // Measured so the hand test can judge ACK_TIMEOUT's margin.
        eprintln!("video: switch to {id} acked in {:?}", started.elapsed());
        // Best-effort: failing to raise the window is not failing to switch
        // the track (D67).
        if raise {
            video_forward(&w);
        }
        layout::ping(&app);
        return Ok(());
    }

    // D68 applied to creation. The label is in the map the instant `build()`
    // returns, long before the page exists, so without this a click in that
    // window would take the branch above and lose its event (D67). Register,
    // build, then wait for the page to say it is up and listening; only then
    // does the lock release and let the next click through.
    let quiet = !raise && wm::player_down(&app);
    let pending = app.state::<video::SwitchAcks>().expect(id);
    let started = std::time::Instant::now();
    let window = webview::window(&app, LABEL, &format!("video.html?id={id}"))
        .title("hurricane-party — video")
        .inner_size(960.0, 560.0)
        .min_inner_size(320.0, 200.0)
        .resizable(true)
        .decorations(true)
        // Never takes the keyboard (#191). While the person has the player down
        // in the taskbar and did not ask for this video, it is built hidden and
        // then shown straight into the taskbar beside it.
        .focused(false)
        .visible(!quiet)
        .build()
        .map_err(|e| e.to_string())?;
    if quiet {
        platform::platform().show_minimized_no_activate(platform::handle_of(&window));
    } else if raise {
        video_forward(&window);
    }
    // The window reports its own playback while it lives (D70); when the user
    // closes it, nothing is left to report, so Rust says so on its behalf.
    let gone = app.clone();
    window.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::Destroyed) {
            control::video_gone(&gone);
        }
    });
    pending
        .wait(video::MOUNT_TIMEOUT)
        .await
        .map_err(|e| e.to_string())?;
    // Measured so the hand test can judge MOUNT_TIMEOUT's margin.
    eprintln!("video: window up on {id} in {:?}", started.elapsed());
    Ok(())
}

/// Bring the video window up for a person's own press (#191, D152): out of
/// the taskbar if it is there, and to the front of this app's windows,
/// without taking the keyboard from wherever the person clicked. Called only
/// for a play they pressed; nothing automatic calls it.
pub(crate) fn video_forward(w: &tauri::WebviewWindow) {
    let h = platform::handle_of(w);
    if h.is_none() {
        return;
    }
    let p = platform::platform();
    if p.is_minimized(h) {
        p.restore_no_activate(h);
    }
    p.raise_no_activate(h);
}

/// The video window confirming it has switched to `id` (D68). Completes the
/// wait in `open_video`; an ack that arrives after the timeout finds nobody and
/// is dropped, which is right, because that click has already reported
/// failure. Internal: not part of the control protocol (D15).
#[tauri::command]
fn video_ready(app: AppHandle, id: i64) {
    app.state::<video::SwitchAcks>().complete(id);
}

// ---- window manager ---------------------------------------------------------
//
// These are synchronous on purpose. Tauri runs a non-async command on the main
// thread, which is where our windows live — so every SetWindowPos in a drag
// frame is same-thread, and D54's cross-thread deadlock is structurally out of
// reach rather than merely avoided. It also keeps the drag off the async
// runtime, where a scheduling hiccup would show up as a stutter.

/// Title-bar pointerdown. Snapshots the group and the cursor; everything after
/// this is derived from that origin (D40).
///
/// `seq` names the press (D191): a start that arrives after its own end is
/// for a gesture already over, and starts nothing.
#[tauri::command]
fn wm_drag_start(app: AppHandle, label: String, seq: u64) {
    if let Some(id) = wm::id_of(&label) {
        if wm::gesture_begins(&app, id, seq) {
            wm::drag_start(&app, id);
            wm::gesture_started(&app, id, seq);
        }
    }
}

/// A title bar or seam was pressed; the drag, if one follows, measures from
/// here (D182).
#[tauri::command]
fn wm_press(app: AppHandle) {
    wm::press(&app);
}

/// One drag frame. The webview coalesces pointermove to one per display frame,
/// so this is called at roughly refresh rate and has to stay cheap.
#[tauri::command]
fn wm_drag_move(app: AppHandle) {
    if !platform::follows() {
        wm::drag_move(&app);
    }
}

/// A stage's files, in the order of their names, when it is asked for.
#[tauri::command]
fn spike_files(which: String) -> Vec<String> {
    let Some(dir) = std::env::var_os(format!("HP_SPIKE_{which}")) else {
        return Vec::new();
    };
    let mut files: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|f| f.path().to_string_lossy().into_owned())
        .collect();
    files.sort();
    files
}

/// A folder to add to the library as if a person had picked it.
#[tauri::command]
fn spike_library() -> Option<String> {
    std::env::var("HP_SPIKE_LIBRARY").ok()
}

#[tauri::command]
fn spike_say(line: String) {
    eprintln!("sound {line}");
}

/// The end of a drag. `release` is whether the pointer was let go here,
/// rather than the drag being ended late, its release lost (D192).
#[tauri::command]
fn wm_drag_end(app: AppHandle, label: String, seq: u64, release: bool, why: String) {
    eprintln!("spike-why {why}");
    // D191: an end for another press than the live one is late, and leaves
    // the live gesture alone.
    if wm::id_of(&label).is_none_or(|id| wm::gesture_ends(&app, id, seq)) {
        wm::drag_end(&app, release);
    }
}

/// What a classic window asks for on mount.
///
/// The push events fire when things change; a window still loading its bundle
/// misses them. This is the pull half of that pair.
#[tauri::command]
fn wm_hello(app: AppHandle, label: String) -> Option<wm::Hello> {
    eprintln!("spike-hello {label}");
    wm::SPIKE_SAID.lock().unwrap().push(label.clone());
    wm::id_of(&label).map(|id| wm::hello(&app, id))
}

/// D60: title-bar double-click collapses a window to the 275 x 14 strip, and
/// expands it again. D61 handles the always-on-top half.
#[tauri::command]
fn wm_toggle_shade(app: AppHandle, label: String) {
    if let Some(id) = wm::id_of(&label) {
        wm::toggle_shade(&app, id);
    }
}

/// Pointerdown on a bonded edge.
///
/// Returns which gesture the caller actually got. D35: a seam whose neighbours
/// cannot resize is a move handle, so rather than offering a splitter and then
/// doing nothing, the gesture degrades to a group move and says so.
#[tauri::command]
fn wm_seam_down(app: AppHandle, label: String, edge: String, seq: u64) -> &'static str {
    let (Some(id), Some(edge)) = (wm::id_of(&label), wm::edge_from_str(&edge)) else {
        return "none";
    };
    if !wm::gesture_begins(&app, id, seq) {
        return "none";
    }
    let got = if wm::splitter_start(&app, id, edge) {
        "splitter"
    } else {
        wm::drag_start(&app, id);
        "move"
    };
    wm::gesture_started(&app, id, seq);
    got
}

#[tauri::command]
fn wm_splitter_move(app: AppHandle) {
    if !platform::follows() {
        wm::splitter_move(&app);
    }
}

#[tauri::command]
fn wm_splitter_end(app: AppHandle, label: String, seq: u64) {
    // D191: an end for another press than the live one is late, and leaves
    // the live gesture alone.
    if wm::id_of(&label).is_none_or(|id| wm::gesture_ends(&app, id, seq)) {
        wm::splitter_end(&app);
    }
}

/// Double-click on a seam. Breaking a bond in the middle of a chain splits one
/// group into two, so the components are recomputed and each side gets its own
/// hidden root (D41).
#[tauri::command]
fn wm_demagnetize(app: AppHandle, label: String, edge: String) -> bool {
    let (Some(id), Some(edge)) = (wm::id_of(&label), wm::edge_from_str(&edge)) else {
        return false;
    };
    wm::demagnetize(&app, id, edge)
}

/// Pointerdown anywhere in a classic window: raise the whole group (D42).
#[tauri::command]
fn wm_focus(app: AppHandle, label: String) {
    if let Some(id) = wm::id_of(&label) {
        wm::focus_group(&app, Some(id));
    }
}

/// Playback started from another window: bring the group forward, and back
/// from minimized, without stealing focus from where the user is working.
#[tauri::command]
fn wm_raise(app: AppHandle, label: String) {
    if let Some(id) = wm::id_of(&label) {
        wm::raise_group(&app, id);
    }
}

/// The classic chrome at 1x or 2x (#47). Integer only; fractional chrome
/// scaling is anti-scope.
#[tauri::command]
fn wm_set_double(app: AppHandle, on: bool) {
    wm::set_double(&app, on);
}

/// Corner grip on the playlist: pointerdown. False means nothing to resize.
#[tauri::command]
fn wm_resize_start(app: AppHandle, label: String, seq: u64) -> bool {
    match wm::id_of(&label) {
        Some(id) => {
            let ok = wm::gesture_begins(&app, id, seq) && wm::resize_start(&app, id);
            wm::gesture_started_if(&app, id, seq, ok);
            ok
        }
        None => false,
    }
}

#[tauri::command]
fn wm_resize_move(app: AppHandle) {
    if !platform::follows() {
        wm::resize_move(&app);
    }
}

#[tauri::command]
fn wm_resize_end(app: AppHandle, label: String, seq: u64) {
    // D191: an end for another press than the live one is late, and leaves
    // the live gesture alone.
    if wm::id_of(&label).is_none_or(|id| wm::gesture_ends(&app, id, seq)) {
        wm::resize_end(&app);
    }
}

/// #86: Main's minimise button. The whole group goes; see `wm::minimize_group`.
#[tauri::command]
fn wm_minimize(app: AppHandle) {
    wm::minimize_group(&app);
}

/// #3: the close button the sprite chrome gave Main's title bar. It asks the
/// window to close rather than exiting here, so D63's `CloseRequested` handler
/// stays the single exit — one place that saves the layout and calls it a day,
/// whether the click landed on this button, the taskbar or Alt+F4. A satellite
/// refuses to close there, and so refuses here.
#[tauri::command]
fn wm_close(app: AppHandle, label: String) {
    if let Some(win) = app.get_webview_window(&label) {
        let _ = win.close();
    }
}

/// The EQ and PL buttons a classic skin puts on Main (D109). They hide and show
/// their window rather than closing it: `wm_close` destroys, and a destroyed
/// satellite cannot come back until the next launch, which is the wrong price
/// for a button a person taps to get the clutter off the screen. Returns
/// whether the window is on screen afterwards, so the button lights without a
/// second call.
#[tauri::command]
fn wm_toggle_visible(app: AppHandle, label: String) -> bool {
    let Some(win) = app.get_webview_window(&label) else {
        return false;
    };
    let shown = win.is_visible().unwrap_or(false);
    let _ = if shown { win.hide() } else { win.show() };
    // A hide moves nothing, so no window event says so (#181).
    layout::ping(&app);
    !shown
}

/// What those buttons show at mount, since nothing pushes visibility.
#[tauri::command]
fn wm_visible(app: AppHandle, label: String) -> bool {
    app.get_webview_window(&label)
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
}

/// Which store the jar in use was read from, or "" when it was picked as a
/// file or never read (D115).
#[tauri::command]
fn get_cookies_from(app: AppHandle) -> String {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    db::get_setting(&conn, pipeline::COOKIES_FROM_SETTING).unwrap_or_default()
}

/// The `cookies.txt` this app hands yt-dlp, or "" when there is none (D112).
#[tauri::command]
fn get_cookies_file(app: AppHandle) -> String {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    db::get_setting(&conn, pipeline::COOKIES_SETTING).unwrap_or_default()
}

/// Point the app at one, or clear it with an empty string.
///
/// The file is a person's own session, exported from their own browser, and it
/// stays exactly where they put it: this stores the path and nothing else,
/// never the contents, never a copy in the library, never in a log (D112). It
/// must exist when it is set, so a typo fails at the button rather than three
/// minutes later inside a download.
#[tauri::command]
async fn set_cookies_file(app: AppHandle, path: String) -> Result<String, String> {
    let p = path.trim();
    if !p.is_empty() {
        let pb = std::path::PathBuf::from(p);
        if !pb.is_absolute() {
            return Err("that path is not absolute".into());
        }
        let there = off_the_windows(move || pb.is_file()).await;
        if !there.map_err(|e| e.to_string())? {
            return Err("there is no file there".into());
        }
    }
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    db::set_setting(&conn, pipeline::COOKIES_SETTING, p).map_err(|e| e.to_string())?;
    // A file picked by hand came from no store this app read, and a cleared
    // path has no jar at all, so the label naming a browser goes (D118). It
    // used to outlive the jar it described and say "firefox" about a file
    // that was not.
    db::set_setting(&conn, pipeline::COOKIES_FROM_SETTING, "").map_err(|e| e.to_string())?;
    Ok(p.to_string())
}

/// The ffmpeg a person picked instead of the one that ships (D133): its path,
/// "" for the bundled one, and whether it is still there. A path that has gone
/// is kept, so the library can say so, and the bundled one runs meanwhile.
#[derive(serde::Serialize)]
struct OwnFfmpeg {
    path: String,
    present: bool,
    /// What an ffmpeg is called here, for the picker: `ffmpeg.exe` on
    /// Windows, `ffmpeg` on Linux (#187).
    file: String,
}

/// Which system this is, for help written for it: `windows`, `linux`.
#[tauri::command]
fn os_name() -> &'static str {
    std::env::consts::OS
}

#[tauri::command]
async fn get_ffmpeg(app: AppHandle) -> Result<OwnFfmpeg, db::DbError> {
    let app2 = app.clone();
    let own = off_the_windows(move || pipeline::own_ffmpeg(&app2)).await?;
    // The setting last: it may have been changed while the drive was asked.
    let path = {
        let state = app.state::<Db>();
        let conn = state.0.lock().unwrap();
        db::get_setting(&conn, pipeline::FFMPEG_SETTING).unwrap_or_default()
    };
    Ok(OwnFfmpeg {
        present: own.is_some_and(|p| p == std::path::Path::new(path.trim())),
        path,
        file: format!("ffmpeg{}", std::env::consts::EXE_SUFFIX),
    })
}

/// Use an ffmpeg of a person's own, or the bundled one again with "".
///
/// It is asked what it is before it is kept (`-version`, `-encoders`), so a
/// program that is not ffmpeg, or an ffmpeg that cannot make an MP3, is
/// refused at the button with the reason rather than three minutes into a
/// download. The version line comes back for the library to show.
#[tauri::command]
async fn set_ffmpeg(app: AppHandle, path: String) -> Result<String, String> {
    use tauri_plugin_shell::ShellExt;
    let p = path.trim().to_string();
    let mut said = String::new();
    if !p.is_empty() {
        let pb = std::path::PathBuf::from(&p);
        if !pb.is_absolute() {
            return Err("that path is not absolute".into());
        }
        if !pb.is_file() {
            return Err("there is no file there".into());
        }
        // Asking a program what it is means running it, so only a file that
        // says it is ffmpeg gets run. Picking Notepad opened Notepad, and the
        // check then waited for someone to close it (#18).
        let named = pb
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        pipeline::named_like_ffmpeg(&named)?;
        let ask = |flag: &'static str| {
            let cmd = app.shell().command(&pb).args(["-hide_banner", flag]);
            let app = app.clone();
            async move {
                use tauri_plugin_shell::process::CommandEvent;
                let closing = || "the app is closing".to_string();
                let starting = jobs::starting(&app).ok_or_else(closing)?;
                let (mut rx, child) = cmd.spawn().map_err(|e| format!("it would not run: {e}"))?;
                // With whatever it starts (D221): a package manager's ffmpeg
                // is often a small program that starts the real one.
                let child = jobs::Child::new(child, None);
                let held = jobs::Reading::of(&app, child, starting).ok_or_else(closing)?;
                let mut out = Vec::new();
                // An ffmpeg answers these in well under a second. One that
                // has not answered in ten is not one to keep, and is stopped.
                let read = async {
                    while let Some(ev) = rx.recv().await {
                        match ev {
                            CommandEvent::Stdout(b) => {
                                out.extend_from_slice(&b);
                                out.push(b'\n');
                            }
                            CommandEvent::Terminated(_) => break,
                            _ => {}
                        }
                    }
                };
                if tokio::time::timeout(std::time::Duration::from_secs(10), read)
                    .await
                    .is_err()
                {
                    held.end();
                    return Err("it did not answer within ten seconds".to_string());
                }
                Ok(String::from_utf8_lossy(&out).into_owned())
            }
        };
        let version = ask("-version").await?;
        let encoders = ask("-encoders").await?;
        said = pipeline::check_ffmpeg(&version, &encoders)?;
    }
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    db::set_setting(&conn, pipeline::FFMPEG_SETTING, &p).map_err(|e| e.to_string())?;
    Ok(said)
}

/// Every browser profile a cookie export can read (D113, D115). Built in
/// Rust, so the picker cannot offer a store the export would then refuse —
/// and so a second Chrome profile, which is where a YouTube sign-in often
/// lives, is offered by name instead of hidden behind "chrome".
#[tauri::command]
fn cookie_browsers() -> Vec<pipeline::CookieSource> {
    pipeline::cookie_sources()
}

/// Read a browser's cookies with yt-dlp, keep the jar in the app's own folder
/// and use it from now on (D113).
///
/// This is the one place the app holds a credential rather than a path to
/// one: the person asked for it with a click, the file is theirs, it sits in
/// their own per-user app data, and the app only ever reports how many
/// cookies are in it.
#[tauri::command]
async fn export_cookies_from_browser(
    app: AppHandle,
    browser: String,
) -> Result<pipeline::CookieExport, String> {
    let spec = browser.trim();
    let made = pipeline::export_cookies(&app, spec)
        .await
        .map_err(|e| e.to_string())?;
    {
        let state = app.state::<Db>();
        let conn = state.0.lock().unwrap();
        db::set_setting(&conn, pipeline::COOKIES_SETTING, &made.path).map_err(|e| e.to_string())?;
        // Which store the jar in use came from, so a read that is not kept
        // can say what was kept instead. Unchanged when this one was not.
        if !made.kept {
            let label = pipeline::cookie_sources()
                .into_iter()
                .find(|s| s.spec == spec)
                .map(|s| s.label)
                .unwrap_or_else(|| spec.to_string());
            db::set_setting(&conn, pipeline::COOKIES_FROM_SETTING, &label)
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(made)
}

/// The playlist window's ADD button: the library is where tracks come from.
/// A library hidden to the tray (#87) comes back the same way.
#[tauri::command]
fn show_library(app: AppHandle) {
    tray::reveal_library(&app);
}

/// The playlist's LIB button (D123): put away a library that was in front, and
/// bring back any other. `show_library` stays for what only ever shows it —
/// Main's eject, and the tray.
#[tauri::command]
fn toggle_library(app: AppHandle) {
    tray::toggle_library(&app);
}

// ---- playlists --------------------------------------------------------------

#[tauri::command]
fn list_playlists(app: AppHandle) -> Result<Vec<playlist::Playlist>, db::DbError> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    playlist::list(&conn, &app.state::<drives::Presence>())
}

#[tauri::command]
fn create_playlist(app: AppHandle, name: String) -> Result<i64, db::DbError> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    playlist::create(&conn, name.trim())
}

/// A playlist that fills itself from a rule (#165, D144). The rule arrives
/// typed: a field this app does not know is refused by its name before it
/// gets here.
#[tauri::command]
fn create_smart_playlist(
    app: AppHandle,
    name: String,
    rule: smart::Rule,
) -> Result<i64, db::DbError> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    playlist::create_smart(&conn, name.trim(), &rule)
}

/// Change a smart playlist's rule (#165).
#[tauri::command]
fn set_smart_rule(app: AppHandle, id: i64, rule: smart::Rule) -> Result<(), db::DbError> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    playlist::set_rule(&conn, id, &rule)
}

/// Rename a playlist (D116).
#[tauri::command]
fn rename_playlist(app: AppHandle, id: i64, name: String) -> Result<(), db::DbError> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    playlist::rename(&conn, id, &name)
}

/// Delete a playlist and keep every track in it (D116).
#[tauri::command]
fn delete_playlist(app: AppHandle, id: i64) -> Result<(), db::DbError> {
    let state = app.state::<Db>();
    let mut conn = state.0.lock().unwrap();
    playlist::delete(&mut conn, id)
}

/// Put a playlist at index `to` in the list (D116).
#[tauri::command]
fn move_playlist(app: AppHandle, id: i64, to: i64) -> Result<(), db::DbError> {
    let state = app.state::<Db>();
    let mut conn = state.0.lock().unwrap();
    playlist::move_to(&mut conn, id, to)
}

#[tauri::command]
fn playlist_items(app: AppHandle, id: i64) -> Result<Vec<playlist::MediaRow>, db::DbError> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    playlist::items(&conn, id)
}

#[tauri::command]
fn add_to_playlist(app: AppHandle, playlist_id: i64, media_id: i64) -> Result<(), db::DbError> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    playlist::add(&conn, playlist_id, media_id)
}

/// A checked selection into a playlist, in one go (#114, D84).
#[tauri::command]
fn add_tracks_to_playlist(
    app: AppHandle,
    playlist_id: i64,
    media_ids: Vec<i64>,
) -> Result<usize, db::DbError> {
    let state = app.state::<Db>();
    let mut conn = state.0.lock().unwrap();
    playlist::add_many(&mut conn, playlist_id, &media_ids)
}

/// Take a row out of a hand list. The row is named by its id and its track,
/// and found where it is now, so an edit made before the last one was drawn
/// back still takes the row pointed at (#252, D197). False when it has gone.
#[tauri::command]
fn remove_playlist_item(
    app: AppHandle,
    playlist_id: i64,
    item: i64,
    media_id: i64,
) -> Result<bool, db::DbError> {
    let state = app.state::<Db>();
    let mut conn = state.0.lock().unwrap();
    playlist::remove_item(&mut conn, playlist_id, item, media_id)
}

/// Move a row of a hand list to the place between the rows it was dropped
/// between, all found where they are now (#252, D197). False when nothing
/// moved.
#[tauri::command]
fn move_playlist_item(
    app: AppHandle,
    playlist_id: i64,
    item: i64,
    media_id: i64,
    place: playlist::Place,
) -> Result<bool, db::DbError> {
    let state = app.state::<Db>();
    let mut conn = state.0.lock().unwrap();
    playlist::move_item(&mut conn, playlist_id, item, media_id, place)
}

// ---- settings ---------------------------------------------------------------

#[tauri::command]
fn get_concurrency(app: AppHandle) -> usize {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    db::concurrency(&conn)
}

/// How many downloads run at once. The runner is woken for it: with every
/// slot taken it sleeps until one frees, and a person who raised the number
/// saw nothing start until a film had ended (D222).
#[tauri::command]
fn set_concurrency(app: AppHandle, n: usize) -> Result<(), db::DbError> {
    {
        let state = app.state::<Db>();
        let conn = state.0.lock().unwrap();
        db::set_setting(&conn, "download.concurrency", &n.clamp(1, 4).to_string())?;
    }
    app.state::<jobs::RunnerHandle>().notify.notify_one();
    Ok(())
}

/// Shuffle and repeat (#115, D97). The library holds them while it runs and
/// saves them here, so they outlive a relaunch and the control pipe's
/// `status` can answer with them.
#[derive(serde::Serialize)]
struct PlayMode {
    shuffle: bool,
    repeat: String,
}

#[tauri::command]
fn get_play_mode(app: AppHandle) -> PlayMode {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    let (shuffle, repeat) = db::play_mode(&conn);
    PlayMode { shuffle, repeat }
}

#[tauri::command]
fn set_play_mode(app: AppHandle, shuffle: bool, repeat: String) -> Result<(), db::DbError> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    db::set_play_mode(&conn, shuffle, &repeat)
}

// ---- skins (#107, D6) ------------------------------------------------------
//
// Importing is a click, never a watched folder (D91): the dialog, the
// validation and the refusal all happen where the person who chose the file
// is looking. Rust unpacks and stores; the frontend maps a `.wsz` into a
// manifest and validates it, then asks for it to be written or thrown away.

/// Where imported skins live. Configurable like every other sensitive path,
/// and under the app's own data directory by default.
fn skins_dir(app: &AppHandle) -> std::path::PathBuf {
    let state = app.state::<Db>();
    let configured = {
        let conn = state.0.lock().unwrap();
        db::get_setting(&conn, SKINS_DIR_SETTING)
    };
    match configured {
        Some(p) if !p.is_empty() => std::path::PathBuf::from(p),
        _ => app
            .path()
            .app_data_dir()
            .expect("no app data dir")
            .join("skins"),
    }
}

const SKINS_DIR_SETTING: &str = "skins.dir";

#[tauri::command(async)]
fn import_skin(app: AppHandle, path: String) -> Result<skins::Unpacked, skins::SkinError> {
    let p = std::path::Path::new(&path);
    // A painted folder is picked by its manifest (#146), so the one dialog
    // takes a `.wsz`, a zip of either kind, and a folder.
    let manifest = p
        .file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("manifest.json"));
    if manifest {
        skins::copy_folder(p, &skins_dir(&app))
    } else {
        skins::unpack(p, &skins_dir(&app))
    }
}

/// Start a template to paint (#146): a new folder inside the one the person
/// chose, remembered as the only place `write_template_file` may write.
#[tauri::command(async)]
fn start_template(app: AppHandle, parent: String) -> Result<String, skins::SkinError> {
    let dir = skins::start_template(std::path::Path::new(&parent), "my-skin")?;
    *app.state::<skins::TemplateDir>().0.lock().unwrap() = Some(dir.clone());
    Ok(dir.to_string_lossy().into_owned())
}

/// One of the template's files, as a raw body with its name in a header.
#[tauri::command(async)]
fn write_template_file(app: AppHandle, request: tauri::ipc::Request<'_>) -> Result<(), String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("write_template_file: expected a raw body".into());
    };
    let name = request
        .headers()
        .get("x-hp-name")
        .and_then(|v| v.to_str().ok())
        .ok_or("write_template_file: no x-hp-name")?;
    let dir = app
        .state::<skins::TemplateDir>()
        .0
        .lock()
        .unwrap()
        .clone()
        .ok_or("no template has been started")?;
    skins::write_template_file(&dir, name, bytes).map_err(|e| e.to_string())
}

#[tauri::command]
fn write_skin_manifest(app: AppHandle, id: String, json: String) -> Result<(), skins::SkinError> {
    skins::write_manifest(&skins_dir(&app), &id, &json)
}

/// Start a skin made from a picture (#131): a folder with Eyewall's sheets.
#[tauri::command]
fn make_skin(app: AppHandle, name: String) -> Result<skins::Made, skins::SkinError> {
    skins::make(&skins_dir(&app), name.trim())
}

/// The bytes of a picture the person chose, for the webview to decode. Raw, so
/// a large photo does not become a JSON array of numbers on the way (#131).
#[tauri::command(async)]
fn read_picture(path: String) -> Result<tauri::ipc::Response, skins::SkinError> {
    skins::read_picture(std::path::Path::new(&path)).map(tauri::ipc::Response::new)
}

/// The backdrop the webview cropped, as a raw PNG body with the skin and the
/// scale in headers — the same shape `viz_frame` uses for bytes (#131).
#[tauri::command]
fn write_skin_picture(app: AppHandle, request: tauri::ipc::Request<'_>) -> Result<(), String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("write_skin_picture: expected a raw body".into());
    };
    let h = request.headers();
    let header = |name: &str| {
        h.get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let id = header("x-hp-skin").ok_or("write_skin_picture: no skin")?;
    let scale: u8 = header("x-hp-scale")
        .and_then(|s| s.parse().ok())
        .ok_or("write_skin_picture: no scale")?;
    skins::write_picture(&skins_dir(&app), &id, scale, bytes).map_err(|e| e.to_string())
}

#[tauri::command]
fn discard_skin(app: AppHandle, id: String) -> Result<(), skins::SkinError> {
    skins::discard(&skins_dir(&app), &id)
}

/// Every skin a person can pick: the two that ship, first and always (D90,
/// D132), then whatever they have imported.
#[tauri::command]
fn list_skins(app: AppHandle) -> Vec<String> {
    let mut out: Vec<String> = skins::SHIPPED.iter().map(|s| s.to_string()).collect();
    out.extend(skins::installed(&skins_dir(&app)));
    out
}

#[tauri::command]
fn get_skin(app: AppHandle) -> String {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    db::skin(&conn)
}

/// Wear a skin. The three classic windows hear `skin:changed` and reload,
/// so a switch is immediate rather than a relaunch. A skin that ships with a
/// theme puts the theme on too (D132); the theme worn afterwards comes back,
/// so the library can show it.
#[tauri::command]
fn set_skin(app: AppHandle, id: String) -> Result<String, db::DbError> {
    let (theme, changed) = {
        let state = app.state::<Db>();
        let conn = state.0.lock().unwrap();
        db::wear_skin(&conn, &id)?
    };
    let _ = app.emit("skin:changed", &id);
    if changed {
        let _ = app.emit("theme:changed", &theme);
    }
    Ok(theme)
}

/// The manifest of an imported skin, and the folder its sheets are in, so the
/// webview can ask for them over the asset protocol.
#[derive(serde::Serialize)]
struct SkinOnDisk {
    manifest: String,
    dir: String,
    /// Everything the importer needs to build the manifest again: the art it
    /// maps and the two text files it reads (D107).
    files: Vec<String>,
    pledit: Option<String>,
    viscolor: Option<String>,
}

#[tauri::command]
fn read_skin(app: AppHandle, id: String) -> Result<SkinOnDisk, skins::SkinError> {
    // The id names an installed skin, one of the folders `list_skins` offers
    // from the skins directory, and never a path (`manifest_of`).
    let (dir, manifest) = skins::manifest_of(&skins_dir(&app), &id)?;
    let art = skins::contents(&dir);
    Ok(SkinOnDisk {
        manifest,
        dir: dir.to_string_lossy().to_string(),
        files: art.files,
        pledit: art.pledit,
        viscolor: art.viscolor,
    })
}

/// The chrome's glow (#108, D100). Every classic window reads it at mount
/// and hears `chrome:glow` when it changes, so the three windows turn over
/// together rather than on their next launch.
#[tauri::command]
fn get_glow(app: AppHandle) -> bool {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    db::glow(&conn)
}

// ---- the theme (#147) ---------------------------------------------------------

/// The theme the app wears. Every window asks at mount and hears
/// `theme:changed`, so the library, the three classic windows and the video
/// window turn over together, the way a skin change does.
#[tauri::command]
fn get_theme(app: AppHandle) -> String {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    db::theme(&conn)
}

/// Wear a theme, and the skin that ships with it (D132). Both settings are
/// written before either event goes out, so a window reloading on the first
/// reads the pair. The skin worn afterwards comes back for the library.
#[tauri::command]
fn set_theme(app: AppHandle, name: String) -> Result<String, db::DbError> {
    let (skin, changed) = {
        let state = app.state::<Db>();
        let conn = state.0.lock().unwrap();
        db::wear_theme(&conn, &name)?
    };
    if changed {
        let _ = app.emit("skin:changed", &skin);
    }
    let _ = app.emit("theme:changed", &name);
    // Cone fetches as soon as it is put on, not at the next tick.
    radar::wake(&app);
    Ok(skin)
}

// ---- Cone's radar (#85) -------------------------------------------------------

/// The radars a person can pick, by state.
#[tauri::command]
fn radar_sites() -> Vec<radar::Site> {
    radar::sites()
}

/// The loop on disk, how old it is, and the alerts: what the windows draw.
#[tauri::command]
fn get_radar(app: AppHandle) -> radar::Status {
    radar::status(&app)
}

/// Pick a radar by its id, or "" for none. The windows hear `radar:updated`
/// with the new one's cache straight away, and the timer fetches for it.
/// A radar clears the ZIP code, so the loop is centred on one thing (#161).
#[tauri::command]
fn set_radar_site(app: AppHandle, id: String) -> Result<radar::Status, String> {
    let id = id.trim();
    if !id.is_empty() && radar::site(id).is_none() {
        return Err(format!("{id} is not a radar this app knows"));
    }
    set_radar_centre(&app, id, "")
}

/// Centre the loop on a ZIP code instead (#161), or "" for none. Refused,
/// with the reason, when it is not five digits, not in the Census Bureau's
/// table, or beyond every radar's reach. A ZIP code clears the radar.
#[tauri::command]
fn set_radar_zip(app: AppHandle, zip: String) -> Result<radar::Status, String> {
    let code = match zip.trim() {
        "" => String::new(),
        typed => radar::Centre::of_zip(typed)?.zip.unwrap_or_default(),
    };
    set_radar_centre(&app, "", &code)
}

fn set_radar_centre(app: &AppHandle, site: &str, zip: &str) -> Result<radar::Status, String> {
    {
        let state = app.state::<Db>();
        let conn = state.0.lock().unwrap();
        db::set_setting(&conn, radar::SITE_SETTING, site).map_err(|e| e.to_string())?;
        db::set_setting(&conn, radar::ZIP_SETTING, zip).map_err(|e| e.to_string())?;
    }
    let status = radar::status(app);
    let _ = app.emit("radar:updated", &status);
    radar::wake(app);
    Ok(status)
}

/// Calm: the kaleidoscope still (#147). Main asks at mount and hears
/// `vis:calm`.
#[tauri::command]
fn get_calm(app: AppHandle) -> bool {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    db::calm(&conn)
}

#[tauri::command]
fn set_calm(app: AppHandle, on: bool) -> Result<(), db::DbError> {
    {
        let state = app.state::<Db>();
        let conn = state.0.lock().unwrap();
        db::set_calm(&conn, on)?;
    }
    let _ = app.emit("vis:calm", on);
    Ok(())
}

/// The kaleidoscope's segments, six or eight, once a person has picked on
/// Purricane's Main (D132). Main asks at mount and hears `vis:segments`.
#[tauri::command]
fn get_segments(app: AppHandle) -> Option<u8> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    db::segments(&conn)
}

#[tauri::command]
fn set_segments(app: AppHandle, n: u8) -> Result<(), db::DbError> {
    {
        let state = app.state::<Db>();
        let conn = state.0.lock().unwrap();
        db::set_segments(&conn, n)?;
    }
    let _ = app.emit("vis:segments", n);
    Ok(())
}

// ---- EQ presets (#145) --------------------------------------------------------

/// The person's own EQ presets, oldest first. The four that ship are the
/// frontend's constant and never pass through here.
#[tauri::command]
fn eq_presets(app: AppHandle) -> Result<Vec<eq_presets::Preset>, db::DbError> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    eq_presets::list(&conn)
}

/// Save the EQ as it is under a name; the same name again replaces it.
#[tauri::command]
fn save_eq_preset(
    app: AppHandle,
    name: String,
    preamp: f64,
    bands: Vec<f64>,
) -> Result<eq_presets::Preset, db::DbError> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    eq_presets::save(&conn, &name, preamp, &bands)
}

#[tauri::command]
fn delete_eq_preset(app: AppHandle, id: i64) -> Result<(), db::DbError> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    eq_presets::delete(&conn, id)
}

/// A track's own EQ, if it keeps one (#121, D178): what AUTO plays it with.
#[tauri::command]
fn track_eq(app: AppHandle, id: i64) -> Result<Option<eq_presets::Preset>, db::DbError> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    eq_presets::for_track(&conn, id)
}

/// Keep this EQ as the track's own: FOR THIS TRACK in the preset menu.
#[tauri::command]
fn set_track_eq(
    app: AppHandle,
    id: i64,
    preamp: f64,
    bands: Vec<f64>,
) -> Result<eq_presets::Preset, db::DbError> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    eq_presets::set_for_track(&conn, id, preamp, &bands)
}

/// Forget a track's own EQ: NOT FOR THIS TRACK.
#[tauri::command]
fn clear_track_eq(app: AppHandle, id: i64) -> Result<(), db::DbError> {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    eq_presets::clear_for_track(&conn, id)
}

/// Every preset in the `.eqf` files the person picked (D31). Read here, not
/// over the asset protocol: a preset file lives wherever they keep it.
#[tauri::command]
async fn import_eqf(
    app: AppHandle,
    paths: Vec<String>,
    shipped: Vec<eq_presets::Shipped>,
) -> Result<eq_presets::Imported, db::DbError> {
    let files = off_the_windows(move || eq_presets::read_all(paths)).await?;
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    Ok(eq_presets::import(&conn, &files, &shipped))
}

#[tauri::command]
fn set_glow(app: AppHandle, on: bool) -> Result<(), db::DbError> {
    {
        let state = app.state::<Db>();
        let conn = state.0.lock().unwrap();
        db::set_glow(&conn, on)?;
    }
    let _ = app.emit("chrome:glow", on);
    Ok(())
}

/// Cap'n Capy's switch (#192, D157): whether the player starts him.
#[tauri::command]
fn get_companion(app: AppHandle) -> bool {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    db::companion_on(&conn)
}

/// Turn him on or off. On starts him now and at every launch after; off ends
/// the one the player started. The switch is only remembered once he has
/// started, so a missing program leaves it off and says why.
#[tauri::command]
fn set_companion(app: AppHandle, on: bool) -> Result<(), String> {
    if on {
        companion::start(&app)?;
    } else {
        companion::stop(&app);
    }
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    db::set_companion_on(&conn, on).map_err(|e| e.to_string())
}

/// Where imported companion packs live (#208, D162): configurable like the
/// skins folder, and under the app's own data directory by default.
pub(crate) fn companions_dir(app: &AppHandle) -> std::path::PathBuf {
    let configured = {
        let state = app.state::<Db>();
        let conn = state.0.lock().unwrap();
        db::get_setting(&conn, COMPANIONS_DIR_SETTING)
    };
    match configured {
        Some(p) if !p.is_empty() => std::path::PathBuf::from(p),
        _ => app
            .path()
            .app_data_dir()
            .expect("no app data dir")
            .join("companions"),
    }
}

const COMPANIONS_DIR_SETTING: &str = "companions.dir";

/// Every companion that can be picked: the ones that ship, Cap'n Capy first
/// and then Wee Man (D164), then the imported ones by name (#208).
#[tauri::command]
fn list_companions(app: AppHandle) -> Vec<packs::PackInfo> {
    let mut all = packs::shipped(companion::shipped_dir().as_deref());
    all.extend(packs::list(&companions_dir(&app)));
    all
}

/// Open the folder the imported companions are kept in. It is not the
/// `companions` folder beside the exe, which holds the ones that ship: a
/// person who looked for theirs in there took them for lost. Before the first
/// import there is no folder yet, so it is made, as an import would.
#[tauri::command]
async fn open_companions_folder(app: AppHandle) -> Result<(), String> {
    let dir = companions_dir(&app);
    let made = dir.clone();
    off_the_windows(move || std::fs::create_dir_all(&made))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    show_folder(&app, dir).await
}

#[tauri::command]
fn get_companion_pick(app: AppHandle) -> String {
    let state = app.state::<Db>();
    let conn = state.0.lock().unwrap();
    db::companion_pick(&conn)
}

/// Pick which companion the box starts. With the box ticked, the one on
/// screen is sent off and the pick comes in his place.
#[tauri::command]
fn set_companion_pick(app: AppHandle, id: String) -> Result<(), String> {
    if id != packs::CAPTAIN && companion::folder_for(&app, &id).is_none() {
        return Err("no such companion".into());
    }
    let on = {
        let state = app.state::<Db>();
        let conn = state.0.lock().unwrap();
        db::set_companion_pick(&conn, &id).map_err(|e| e.to_string())?;
        db::companion_on(&conn)
    };
    if on {
        companion::restart(&app)?;
    }
    Ok(())
}

/// Bring a finished companion in (#208): its companion.json or a zip of one.
/// The companion's own loader checks it (D162), and a pack it refuses is
/// taken out again, with its reason.
#[tauri::command(async)]
fn import_companion(app: AppHandle, path: String) -> Result<packs::PackInfo, String> {
    let dir = companions_dir(&app);
    let id = packs::import(std::path::Path::new(&path), &dir)?;
    match companion::check(&dir.join(&id)) {
        Ok(name) => Ok(packs::PackInfo {
            id,
            name,
            shipped: false,
        }),
        Err(e) => {
            let _ = packs::remove(&dir, &id);
            Err(e)
        }
    }
}

/// Take an imported companion out of the library (#223): its folder in the
/// app's companions folder is deleted; whatever it was imported from stays
/// where it was. The ones that ship cannot be. When it is the pick, Cap'n
/// Capy is the pick again, and with the box ticked he comes in its place:
/// the one on screen is sent off before its files go.
#[tauri::command]
fn remove_companion(app: AppHandle, id: String) -> Result<(), String> {
    if packs::SHIPPED.contains(&id.as_str()) {
        return Err("that companion ships with the app and stays".into());
    }
    let (picked, on) = {
        let state = app.state::<Db>();
        let conn = state.0.lock().unwrap();
        (db::companion_pick(&conn) == id, db::companion_on(&conn))
    };
    if picked {
        {
            let state = app.state::<Db>();
            let conn = state.0.lock().unwrap();
            db::set_companion_pick(&conn, packs::CAPTAIN).map_err(|e| e.to_string())?;
        }
        if on {
            companion::stop(&app);
        }
    }
    packs::remove(&companions_dir(&app), &id)?;
    if picked && on {
        companion::restart(&app)?;
    }
    Ok(())
}

/// Start a companion to paint (D163): a new folder inside the one the person
/// chose, remembered as the only place `write_companion_template_file` may
/// write.
#[tauri::command(async)]
fn start_companion_template(app: AppHandle, parent: String) -> Result<String, String> {
    let dir = skins::start_template(std::path::Path::new(&parent), "my-companion")
        .map_err(|e| e.to_string())?;
    *app.state::<packs::TemplateDir>().0.lock().unwrap() = Some(dir.clone());
    Ok(dir.to_string_lossy().into_owned())
}

/// One of the companion template's files, as a raw body with its name in a
/// header.
#[tauri::command(async)]
fn write_companion_template_file(
    app: AppHandle,
    request: tauri::ipc::Request<'_>,
) -> Result<(), String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("write_companion_template_file: expected a raw body".into());
    };
    let name = request
        .headers()
        .get("x-hp-name")
        .and_then(|v| v.to_str().ok())
        .ok_or("write_companion_template_file: no x-hp-name")?;
    let dir = app
        .state::<packs::TemplateDir>()
        .0
        .lock()
        .unwrap()
        .clone()
        .ok_or("no companion template has been started")?;
    packs::write_template_file(&dir, name, bytes)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
/// Focus is a group property (v0.4-brief): when any bonded window has focus, all
/// of them render active.
///
/// The deferred re-check on focus loss is not defensive, it is required.
/// Windows sends `WM_KILLFOCUS` to the old window *before* `WM_SETFOCUS` to the
/// new one, so clicking from main to eq passes through a moment where nothing
/// in the group is focused. Deactivating on that intermediate state flickers
/// the entire group on every click inside it — which is precisely the thing the
/// brief says looks broken immediately.
fn wire_focus_events(app: &AppHandle) {
    for id in wm::CLASSIC {
        let Some(win) = app.get_webview_window(wm::label_of(id)) else {
            continue;
        };
        let handle = app.clone();
        win.on_window_event(move |event| {
            // D63: closing the Main window quits the app; the satellites refuse
            // to close at all.
            //
            // This is not a nicety, it is the only way out. Tauri exits when
            // every window is closed, and D41's three hidden roots are windows
            // that are never shown and can never be closed — so that condition
            // could not be met, and the app had no exit path whatsoever.
            // Worse, closing Main from the taskbar destroyed only Main and left
            // eq and playlist behind as undecorated windows with no taskbar
            // button and no title bar: D59's unrecoverable state, reached
            // without a monitor ever being unplugged.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if id == wm::MAIN {
                    wm::save_now(&handle);
                    handle.exit(0);
                } else {
                    // The satellites have no close affordance of their own and
                    // nothing yet to bring them back, so Alt+F4 doing nothing
                    // beats a window that vanishes for good. Reopening them is
                    // v0.4b, with the sprite chrome that offers it.
                    api.prevent_close();
                }
                return;
            }
            let tauri::WindowEvent::Focused(gained) = event else {
                return;
            };
            if *gained {
                wm::focus_group(&handle, Some(id));
                return;
            }
            let handle = handle.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                let still_ours = wm::CLASSIC.iter().any(|id| {
                    handle
                        .get_webview_window(wm::label_of(*id))
                        .and_then(|w| w.is_focused().ok())
                        .unwrap_or(false)
                });
                if !still_ours {
                    wm::focus_group(&handle, None);
                }
            });
        });
    }
}

/// D63, the other half, and #87: the library's × hides it behind a tray icon
/// (D87) rather than closing it, and the music keeps playing. It must not be
/// able to leave the app running with no way out either: if the classic
/// windows are somehow already gone, the library is the last window the user
/// can actually see, the hidden roots would keep the process alive invisibly,
/// and a tray icon is not a way out, so that case still exits.
fn wire_library_close(app: &AppHandle) {
    let Some(win) = app.get_webview_window("library") else {
        return;
    };
    let handle = app.clone();
    win.on_window_event(move |event| {
        // LIB's toggle needs to know the library was in front a moment ago
        // (D123), and losing focus is how it finds out.
        if let tauri::WindowEvent::Focused(false) = event {
            tray::library_lost_focus();
            return;
        }
        let tauri::WindowEvent::CloseRequested { api, .. } = event else {
            return;
        };
        let any_classic_left = wm::CLASSIC
            .iter()
            .any(|id| handle.get_webview_window(wm::label_of(*id)).is_some());
        if !any_classic_left {
            handle.exit(0);
            return;
        }
        api.prevent_close();
        tray::hide_library(&handle);
    });
}

pub fn run() {
    tauri::Builder::default()
        .on_page_load(|w, p| {
            eprintln!("spike-page {} {:?}", w.label(), p.event());
            if p.event() == tauri::webview::PageLoadEvent::Started {
                let began = format!("{} began", w.label());
                wm::SPIKE_SAID.lock().unwrap().push(began);
            } else if w.label() == "library" {
                wm::SPIKE_SAID.lock().unwrap().push("library".into());
            }
        })
        // First: whether there is a library for the rest to work on, and
        // whether it is ours to open (D217).
        .plugin(one_player::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(pages::own_pages_only())
        .manage(RunnerHandle::default())
        .manage(jobs::Running::default())
        .manage(control::ControlState::default())
        .manage(control::Broadcaster::default())
        .manage(media_keys::MediaKeys::default())
        .manage(sound_name::SoundName::default())
        .manage(viz::VizHub::default())
        .manage(companion::Companion::default())
        .manage(wm::Wm::default())
        .manage(video::SwitchAcks::default())
        .manage(video::OpenLock::default())
        .manage(skins::TemplateDir::default())
        .manage(packs::TemplateDir::default())
        .manage(radar::Wake::default())
        // Any window that moves, resizes or closes may change what the pipe's
        // `layout_changed` says (#181). A ping only: this runs on the UI
        // thread, and the looking happens on the layout thread.
        .on_window_event(|window, event| {
            if matches!(
                event,
                tauri::WindowEvent::Moved(_)
                    | tauri::WindowEvent::Resized(_)
                    | tauri::WindowEvent::Destroyed
            ) {
                layout::ping(window.app_handle());
            }
            // D190: Windows changes a window's scale after the call that
            // moved it has returned; the window engine follows it. D191: this
            // only queues the following, which runs on this thread once tao's
            // own resize for the new scale is done.
            if matches!(event, tauri::WindowEvent::ScaleFactorChanged { .. }) {
                wm::scale_changed(window.app_handle());
            }
        })
        .setup(|app| {
            // D37: the gate, and it runs first. Every physical coordinate this
            // process computes after this line depends on the answer, so there
            // is no useful work to do if it is wrong. Panics if awareness is
            // not per-monitor-v2 — deliberately, and permanently.
            eprintln!("DPI awareness: {}", platform::platform().assert_dpi_aware());
            platform::follow(app.handle());
            // D185: where the webview cannot play from the asset protocol.
            if platform::platform().media_over_loopback() {
                media_server::start(app.handle());
            }

            let handle = app.handle().clone();
            let data = handle.path().app_data_dir().expect("no app data dir");
            pipeline::forget_cookie_read(&data);
            pipeline::sweep_unpacked(&handle);
            // Opened by `one_player`, before there was a window to ask it
            // anything (D217).
            let db = app.state::<Db>();
            let mut conn = db.0.lock().unwrap();

            // D10: anything that was mid-flight when the process died goes back
            // in the queue. This re-enters the runner; it does NOT start over,
            // and it deliberately leaves .part files alone (D26).
            match db::recover_interrupted(&conn) {
                Ok(0) => {}
                Ok(n) => eprintln!("recovered {n} interrupted job(s) from the last run"),
                Err(e) => eprintln!("recovery failed: {e}"),
            }

            // #78: a root the scanner stored in Windows' verbatim form is the
            // same folder the download pipeline stored plain, and it doubled
            // every row; and a root a Linux follow stored with a trailing `/`
            // is the same folder its next rescan stored without one (D194).
            // Fold them before anything reads the library.
            match db::normalize_roots(&mut conn) {
                Ok(0) => {}
                Ok(n) => eprintln!("put {n} library root(s) into their plain form"),
                Err(e) => eprintln!("root normalization failed: {e}"),
            }

            drop(conn);
            app.manage(drives::Presence::default());

            // Asset-protocol scope is runtime state and doesn't survive a
            // restart the way the library_roots rows do, so re-grant it or
            // yesterday's imported folder stops playing today. A root that
            // does not answer in a second is waited for from here on by a
            // thread of its own, not by this one, which has the windows to
            // show (D218).
            drives::at_launch(&handle);

            jobs::spawn_runner(handle.clone());
            // The roots, watched while the app runs (#111, D137).
            watch::spawn(handle.clone());
            // Where the windows are, told to the pipe (#181).
            layout::spawn(&handle);

            // The public control pipe, protocol 1 (docs/control-api.md,
            // frozen with v1.0, #184).
            let bc = app.state::<control::Broadcaster>().inner().clone();
            control::spawn_server(handle.clone(), bc);

            // The three classic windows, their hidden roots (D41), and the
            // ownership topology. Last in setup because it is the only part
            // that puts pixels on screen.
            // Seed first: a webview starts loading the instant its window is
            // constructed and asks for its bonds before setup has finished.
            wm::seed_state(&handle)?;
            wm::build_classic_windows(&handle)?;
            wm::register(&handle)?;
            wire_focus_events(&handle);
            wire_library_close(&handle);
            // The media keys, in Main's name (D231).
            media_keys::take(&handle);
            // And its name on its sound in the volume list (D232).
            sound_name::watch(&handle);
            // Last: the windows are only revealed once the bond graph and the
            // ownership topology behind them are real.
            wm::show_classic_windows(&handle)?;
            wm::spike_take_turns(&handle);
            wm::spike_ask_again(&handle);
            // D62: the display watchdog. Polls rather than hooking
            // WM_DISPLAYCHANGE, and covers a group already stranded at launch
            // as well as one stranded while running.
            wm::spawn_display_watch(&handle);
            // Cone's radar timer (#85, D19): idle unless Cone is the theme and
            // a radar is picked, and never before the windows are up.
            radar::spawn(handle.clone());
            // Cap'n Capy, if his switch was left on (#192, D157). After the
            // windows, so he has something to stand on; he knocks on the pipe
            // every 2 s anyway.
            companion::at_launch(&handle);
            // The library read back quietly, a while after launch (#164, D142).
            integrity::spawn(handle.clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            spike_files,
            spike_library,
            spike_say,
            probe_url,
            enqueue_url,
            names_a_video,
            probe_playlist,
            enqueue_playlist,
            list_jobs,
            retry_job,
            cancel_job,
            pause_job,
            resume_job,
            playlist_jobs,
            list_tracks,
            library_path,
            list_playlists,
            create_playlist,
            create_smart_playlist,
            set_smart_rule,
            rename_playlist,
            delete_playlist,
            move_playlist,
            playlist_items,
            add_to_playlist,
            add_tracks_to_playlist,
            remove_playlist_item,
            move_playlist_item,
            get_concurrency,
            set_concurrency,
            get_play_mode,
            set_play_mode,
            get_glow,
            set_glow,
            get_theme,
            set_theme,
            get_calm,
            set_calm,
            get_segments,
            set_segments,
            eq_presets,
            save_eq_preset,
            delete_eq_preset,
            track_eq,
            set_track_eq,
            clear_track_eq,
            import_eqf,
            import_skin,
            start_template,
            write_template_file,
            write_skin_manifest,
            discard_skin,
            make_skin,
            read_picture,
            write_skin_picture,
            list_skins,
            get_skin,
            set_skin,
            read_skin,
            add_local_folder,
            list_roots,
            track_drive_out,
            remove_from_library,
            remove_tracks,
            prune_root,
            delete_media_file,
            open_video,
            video_ready,
            report_state,
            report_palette,
            transport,
            transport_state,
            track_level,
            viz_frame,
            viz_demand,
            wm_drag_start,
            wm_press,
            wm_drag_move,
            wm_drag_end,
            wm_focus,
            wm_raise,
            wm_set_double,
            wm_resize_start,
            wm_resize_move,
            wm_resize_end,
            wm_minimize,
            wm_close,
            wm_toggle_visible,
            wm_visible,
            cookie_browsers,
            export_cookies_from_browser,
            get_cookies_file,
            get_ffmpeg,
            os_name,
            media_server::media_base,
            set_ffmpeg,
            open_library_folder,
            get_download_dir,
            set_download_dir,
            storage_status,
            set_storage_ceiling,
            make_audio_only,
            open_prep,
            open_settings,
            open_visuals,
            visuals_subscribe,
            visuals_fullscreen,
            prep_lines,
            prep_read,
            prep_go,
            prep_progress,
            prep_act,
            get_prep_draft,
            set_prep_draft,
            integrity_failures,
            integrity_accept,
            download_again,
            integrity_check_now,
            dismiss_jobs,
            audio_from_video,
            radar_sites,
            get_radar,
            set_radar_site,
            set_radar_zip,
            get_cookies_from,
            set_cookies_file,
            show_library,
            toggle_library,
            wm_hello,
            wm_toggle_shade,
            wm_seam_down,
            wm_splitter_move,
            wm_splitter_end,
            wm_demagnetize,
            get_companion,
            set_companion,
            list_companions,
            open_companions_folder,
            get_companion_pick,
            set_companion_pick,
            remove_companion,
            import_companion,
            start_companion_template,
            write_companion_template_file
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        // The one thing done on the way out: what is still downloading is
        // ended (D221) and the kills are waited for (D210). The exits
        // themselves (D63, D87) are untouched.
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                jobs::before_exit(app);
            }
            // A click on the Dock's icon.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                eprintln!("spike-reopen");
                wm::restore_group(app);
            }
        });
}
