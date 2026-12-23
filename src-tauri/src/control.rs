//! The control channel server: named pipe in, NDJSON, transport out.
//!
//! **Protocol 1, frozen with v1.0** (#184, D151); `docs/control-api.md` is the
//! reference. Each connection says `hello` first and is held to the
//! capabilities it asked for there (`gate`), its events included.
//!
//! The awkward part, flagged honestly in `control-api.md`: the audio graph
//! lives in the webview (D5), so Rust is not the source of truth for playback.
//! A command arrives on the pipe, gets relayed to the frontend as a Tauri
//! event, the frontend acts, and reports state back. Rust caches the last
//! reported state so `status` can answer without a round trip.
//!
//! That hop is the cost of getting `AnalyserNode` and `BiquadFilterNode` for
//! free instead of hand-rolling FFT in Rust. Worth it — but it's why the viz
//! channel (v0.4) needs its latency measured before v1.0 freezes anything.

use hp_control::{
    hello_result, Command, Event, PlayerState, PlaylistSummary, Request, Response, SearchResult,
    Status, TrackSummary, SEARCH_LIMIT,
};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager};

/// What each transport last reported. Not authoritative — a mirror.
///
/// Two of them, because two windows report (D70): the Main window for the
/// `<audio>` element and the video window for its `<video>`. One thing plays
/// at a time (D69), so `status` answers from whichever kind last said
/// "playing"; a "paused" from the other side does not take the channel back.
/// The video window gives it back itself, by closing or by saying it has
/// nothing to play (D81, D209). A track says "playing" only once it has
/// begun to play, so one started while a video has the channel takes it as
/// it is started, by saying so (D214).
#[derive(Default)]
pub struct ControlState(pub Arc<Mutex<Mirror>>);

#[derive(Default)]
pub struct Mirror {
    pub audio: PlayerState,
    pub video: PlayerState,
    /// The video window is the transport.
    pub active_video: bool,
    /// What clients last heard, for deriving events by diff.
    told: PlayerState,
    /// The analyser's ramp as Main last reported it (#183): 24 `#rrggbb`,
    /// empty until Main has mounted.
    pub palette: Vec<String>,
}

impl Mirror {
    /// The one state the channel reports.
    pub fn current(&self) -> PlayerState {
        let mut s = if self.active_video {
            self.video.clone()
        } else {
            self.audio.clone()
        };
        s.kind = if self.active_video { "video" } else { "audio" }.into();
        s
    }

    /// Take in what a window says it is doing, and settle which of the two
    /// is the transport.
    ///
    /// D69: whichever last started playing is the transport. A pause or a
    /// stop from the other side reports itself but does not take it back.
    ///
    /// D209: the video window is the transport only while it has something
    /// to play. `stopped` is its word for having nothing: its track let go,
    /// or a message where the picture was (a video the person stopped is a
    /// paused one, D69). On that word the channel goes back to the track, as
    /// it does when the window closes (`video_gone`, D81). Kept, the window
    /// stayed the transport with no element to act on a command, so Main's
    /// Play, Stop, seek and volume, the tray's and the pipe's all went to it
    /// and were dropped there.
    ///
    /// D214: Main says a track is playing only once its element has begun to
    /// play it, which is later than the ask by however long the file takes
    /// to open, and never for a file that will not. The track was started
    /// all the same: a video was paused for it (D69), and Play is its to
    /// answer from here (D209). `started` is Main saying that, as it asks
    /// its element to play a track that has not begun, with the track
    /// reported as paused. While a video has the channel the track takes it
    /// on that word, so `status` and Main describe the track from the ask,
    /// as they did when it was called playing there. While the track has the
    /// channel already the report is not taken in at all: it would put a
    /// pause on the channel between one playing track and the next, and what
    /// the track said last stands until its element says which it is. Only
    /// the ask takes the channel: a failure that comes later is a plain
    /// "paused", and takes nothing from a video started since.
    ///
    /// And only a start takes it by playing: a side the mirror already reads
    /// as playing has started nothing. Both windows say "playing" at every
    /// tick of their clock until they have acted on the pause they are sent
    /// (D69), so a tick can land after the other side has taken the channel.
    /// Taken as a start, that tick gave the channel back to a video about to
    /// pause, and a track that then would not open was silent on Main.
    fn absorb(&mut self, incoming: PlayerState, started: bool) {
        let video = incoming.kind == "video";
        if started && !video {
            if self.active_video {
                self.audio = incoming;
                self.active_video = false;
            }
            return;
        }
        let state = incoming.state.clone();
        let side = if video {
            &mut self.video
        } else {
            &mut self.audio
        };
        let began = state == "playing" && side.state != "playing";
        *side = incoming;
        if began {
            self.active_video = video;
        } else if video && state == "stopped" {
            self.active_video = false;
        }
    }

    /// What changed about the one state since clients were last told, and
    /// that state: whether `state_changed` is owed, whether
    /// `now_playing_changed` is, and what to say. Events come from this diff
    /// and nowhere else, so a position tick is silent, and so is anything
    /// the transport that is not active says.
    fn changed(&mut self) -> (bool, bool, PlayerState) {
        let now = self.current();
        let state = self.told.state != now.state;
        let track = self.told.media_id != now.media_id || self.told.kind != now.kind;
        self.told = now.clone();
        (state, track, now)
    }

    /// The track's level, as Main last set it, for a video window that has
    /// no level of its own yet (D214). `None` until Main has said anything:
    /// every report names a state, and before the first the mirror's volume
    /// is a zero nobody chose.
    pub fn track_level(&self) -> Option<f64> {
        (!self.audio.state.is_empty()).then_some(self.audio.volume)
    }
}

/// Broadcast an event to every connected client.
#[derive(Default, Clone)]
pub struct Broadcaster(Arc<Mutex<Vec<Sub>>>);

/// One connection's feed: each event's line, and the capability it belongs
/// to, so the connection can keep only what it asked for at `hello` (#184).
type Sub = tokio::sync::mpsc::UnboundedSender<(&'static str, String)>;

impl Broadcaster {
    pub fn subscribe(&self) -> tokio::sync::mpsc::UnboundedReceiver<(&'static str, String)> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.0.lock().unwrap().push(tx);
        rx
    }
    /// Whether anyone has connected and not yet been found gone. A client that
    /// left is only noticed on the next send, so this can say yes for a
    /// moment too long, never no too early.
    pub fn has_clients(&self) -> bool {
        !self.0.lock().unwrap().is_empty()
    }
    pub fn send(&self, ev: &Event) {
        let Ok(line) = serde_json::to_string(ev) else {
            return;
        };
        // Dropping closed senders here is the only cleanup: a client that went
        // away is discovered on the next send, not tracked separately.
        self.0
            .lock()
            .unwrap()
            .retain(|tx| tx.send((ev.capability(), line.clone())).is_ok());
    }
}

/// Handle one parsed command.
///
/// Transport commands are *relayed*, not executed: this process has no audio.
/// The reply says the command was accepted, not that it has taken effect —
/// which is honest, and is why `status` reads the mirrored state rather than
/// pretending to know synchronously.
/// #184: hello first, then only what the connection asked for at hello.
/// Enforced at the freeze because loosening a rule later is additive and
/// tightening one is not. `granted` is `None` until hello.
fn gate(granted: Option<&[&'static str]>, cmd: &Command, name: &str) -> Result<(), String> {
    if matches!(cmd, Command::Hello { .. }) {
        return Ok(());
    }
    let Some(g) = granted else {
        return Err(r#"say hello first: {"cmd":"hello", "protocol_version":1}"#.into());
    };
    match cmd.capability() {
        Some(cap) if !g.contains(&cap) => Err(format!(
            "{name:?} needs {cap:?}, and this connection asked for {g:?} at hello"
        )),
        _ => Ok(()),
    }
}

fn handle(
    app: &AppHandle,
    state: &ControlState,
    granted: &mut Option<Vec<&'static str>>,
    req: &Request,
) -> Response {
    let cmd = match req.parse() {
        Ok(c) => c,
        Err(e) => return Response::err(req.id, e.to_string()),
    };

    if let Err(why) = gate(granted.as_deref(), &cmd, &req.cmd) {
        return Response::err(req.id, why);
    }

    match cmd {
        Command::Hello { client, want, .. } => {
            let g = hp_control::granted(want.as_deref());
            eprintln!("hp-control: {client} connected, for {g:?}");
            let result = hello_result(env!("CARGO_PKG_VERSION"), &g);
            *granted = Some(g);
            Response::ok(req.id, result)
        }
        Command::Status => {
            // The transport's state is the mirror's; shuffle and repeat are
            // the library's, saved in settings (D97). One lock, then the other,
            // never both held.
            let player = state.0.lock().unwrap().current();
            let (shuffle, repeat) = {
                let db = app.state::<crate::db::Db>();
                let conn = db.0.lock().unwrap();
                crate::db::play_mode(&conn)
            };
            let s = Status {
                player,
                shuffle,
                repeat,
            };
            Response::ok(req.id, serde_json::to_value(s).unwrap_or_default())
        }
        // The ramp Main last reported (#183); empty until Main has mounted.
        Command::Palette => {
            let viscolor = state.0.lock().unwrap().palette.clone();
            Response::ok(req.id, serde_json::json!({ "viscolor": viscolor }))
        }
        // The library on the pipe (#182). Asking is answered here from the
        // database; playing goes to the library window, which holds the
        // queue (D120), after Rust has made sure there is something to play,
        // so a bad id or an unplugged drive is an error the client can read
        // rather than a silence.
        Command::Playlists => {
            let lists = {
                let db = app.state::<crate::db::Db>();
                let conn = db.0.lock().unwrap();
                crate::playlist::list(&conn)
            };
            match lists {
                Ok(lists) => {
                    let lists: Vec<PlaylistSummary> = lists
                        .into_iter()
                        .map(|p| PlaylistSummary {
                            id: p.id,
                            name: p.name,
                            count: p.count - p.offline,
                            smart: p.smart,
                        })
                        .collect();
                    Response::ok(req.id, serde_json::json!({ "playlists": lists }))
                }
                Err(e) => Response::err(req.id, e.to_string()),
            }
        }
        Command::Search(q) => {
            let found = {
                let db = app.state::<crate::db::Db>();
                let conn = db.0.lock().unwrap();
                crate::playlist::search(&conn, &q, SEARCH_LIMIT)
            };
            match found {
                Ok((total, rows)) => {
                    let result = SearchResult {
                        total,
                        tracks: rows
                            .into_iter()
                            .map(|t| TrackSummary {
                                id: t.id,
                                title: t.title,
                                uploader: t.uploader,
                                kind: t.kind,
                                duration_s: t.duration_s,
                            })
                            .collect(),
                    };
                    Response::ok(req.id, serde_json::to_value(result).unwrap_or_default())
                }
                Err(e) => Response::err(req.id, e.to_string()),
            }
        }
        Command::QueuePlaylist(id) => {
            let found = {
                let db = app.state::<crate::db::Db>();
                let conn = db.0.lock().unwrap();
                crate::playlist::playable(&conn, id)
            };
            match found {
                Ok(None) => Response::err(req.id, format!("no playlist {id}")),
                Ok(Some((name, 0))) => {
                    Response::err(req.id, format!("“{name}” has nothing that can play now"))
                }
                Ok(Some((name, count))) => {
                    match app.emit_to("library", "pipe:queue-playlist", id) {
                        Ok(()) => Response::ok(
                            req.id,
                            serde_json::json!({ "playlist_id": id, "name": name, "count": count }),
                        ),
                        Err(e) => Response::err(req.id, e.to_string()),
                    }
                }
                Err(e) => Response::err(req.id, e.to_string()),
            }
        }
        Command::PlayMedia(id) => {
            let found = {
                let db = app.state::<crate::db::Db>();
                let conn = db.0.lock().unwrap();
                let title: Option<String> = conn
                    .query_row("SELECT title FROM media WHERE id = ?1", [id], |r| r.get(0))
                    .ok();
                title.map(|t| (t, crate::drives::out_for(&conn, id).ok().flatten()))
            };
            match found {
                None => Response::err(req.id, format!("track {id} is not in the library")),
                Some((title, Some(drive))) => Response::err(
                    req.id,
                    format!("“{title}” is on {drive}, which isn't plugged in"),
                ),
                Some((title, None)) => match app.emit_to("library", "pipe:play-media", id) {
                    Ok(()) => Response::ok(
                        req.id,
                        serde_json::json!({ "media_id": id, "title": title }),
                    ),
                    Err(e) => Response::err(req.id, e.to_string()),
                },
            }
        }
        // Answered here, off the UI thread, which is where the window getters
        // behind it have to be asked from (#181).
        Command::Layout => Response::ok(
            req.id,
            serde_json::to_value(crate::layout::current(app)).unwrap_or_default(),
        ),
        // Another start of the app, which leaves once this one says it came
        // forward (D217). Waited for, so it is never said too early.
        Command::Show => match crate::one_player::show(app) {
            Ok(shown) => Response::ok(req.id, serde_json::json!({ "shown": shown })),
            Err(e) => Response::err(req.id, e),
        },
        // The one command answered here rather than relayed: the pipe is
        // created before the reply, so the client never finds it missing.
        Command::SubscribeViz(params) => match crate::viz::subscribe(app, params) {
            Ok(stream) => Response::ok(req.id, serde_json::json!({ "stream": stream })),
            Err(e) => Response::err(req.id, e),
        },
        other => {
            let (name, arg) = match other {
                Command::Play => ("play", None),
                Command::Pause => ("pause", None),
                Command::Toggle => ("toggle", None),
                Command::Stop => ("stop", None),
                Command::Next => ("next", None),
                Command::Prev => ("prev", None),
                Command::Seek(p) => ("seek", Some(p)),
                Command::Volume(v) => ("volume", Some(v)),
                _ => unreachable!("handled above"),
            };
            // From the pipe: another program, which never raises a window (#191).
            match route(app, name, arg, false) {
                Ok(()) => Response::ok(req.id, serde_json::json!({ "accepted": name })),
                Err(e) => Response::err(req.id, e),
            }
        }
    }
}

/// Send a transport command to whichever window is the transport.
///
/// D70: `play` `pause` `toggle` `stop` `seek` `volume` go to the video window
/// while it is the transport, otherwise to Main. `next` and `prev` always go
/// to Main, which asks the library to step: the library's cursor walks over
/// videos and tracks alike, so they work from either. Targeted, not
/// broadcast, or both windows would obey and D69's one transport becomes two.
///
/// One router for three callers: the pipe, the tray, and Main's own buttons
/// (D81), so a press in Main and a `pause` over the pipe do exactly the same
/// thing to the transport. `raise` is the one difference (#191, D152): true
/// only for a press in Main or its mini-player, which may bring a resumed
/// video up; the pipe and the tray never raise a window.
pub fn route(app: &AppHandle, cmd: &str, arg: Option<f64>, raise: bool) -> Result<(), String> {
    let needs_arg = matches!(cmd, "seek" | "volume");
    match cmd {
        "play" | "pause" | "toggle" | "stop" | "next" | "prev" | "seek" | "volume" => {}
        other => return Err(format!("unknown transport command {other:?}")),
    }
    let arg = match (needs_arg, arg) {
        (true, None) => return Err(format!("{cmd:?} needs a value")),
        (true, Some(v)) if cmd == "volume" => Some(v.clamp(0.0, 1.0)),
        (_, a) => a,
    };
    let steps = matches!(cmd, "next" | "prev");
    // Read what the lock knows, then drop it: the raise below is a Win32
    // call on another thread's window, never made under the state lock (D54).
    let (to_video, video_paused) = {
        let st = app.state::<ControlState>();
        let m = st.0.lock().unwrap();
        let to_video = !steps && m.active_video && app.get_webview_window("video").is_some();
        (to_video, m.video.state != "playing")
    };
    app.emit_to(
        if to_video { "video" } else { "main" },
        "control-command",
        serde_json::json!({ "cmd": cmd, "arg": arg }),
    )
    .map_err(|e| e.to_string())?;
    // A resume the person pressed brings the video up, as their press on a
    // video row does (`open_video`): it may have gone behind something while
    // it sat paused. Only when the command would start it, so a toggle that
    // pauses does not pull a window forward on its way to stopping; never
    // with focus, and never for the pipe or the tray (#191).
    if raise && to_video && (cmd == "play" || (cmd == "toggle" && video_paused)) {
        if let Some(w) = app.get_webview_window("video") {
            crate::video_forward(&w);
        }
        crate::layout::ping(app);
    }
    Ok(())
}

/// The one state the channel reports, for Main's display (D81).
pub fn current(app: &AppHandle) -> PlayerState {
    app.state::<ControlState>().0.lock().unwrap().current()
}

/// The track's level, for a video window's first video (D214).
pub fn track_level(app: &AppHandle) -> Option<f64> {
    app.state::<ControlState>().0.lock().unwrap().track_level()
}

/// Accept clients on the control pipe, one task each, forever.
///
/// The transport is `platform::pipe` (D9, #20): this file knows it has a byte
/// stream and that the framing is lines, nothing about the OS.
pub fn spawn_server(app: AppHandle, broadcaster: Broadcaster) {
    use crate::platform::pipe;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    tauri::async_runtime::spawn(async move {
        // Tried again every few seconds while something else holds the name,
        // and said once, not on every try. Not another player of this data
        // folder, which `one_player` never lets this far (D217): one from
        // before that, another person's, or a program that wants the clients
        // for itself.
        let mut said = None;
        let mut listener = loop {
            match pipe::listen(hp_control::PIPE_NAME, pipe::ListenOptions::default()) {
                Ok(l) => {
                    if said.is_some() {
                        eprintln!("hp-control: the pipe is this player's now");
                    }
                    break l;
                }
                Err(e) => {
                    let e = e.to_string();
                    if said.as_ref() != Some(&e) {
                        eprintln!(
                            "hp-control: can't create pipe: {e}. Nothing can connect; trying again"
                        );
                        said = Some(e);
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                }
            }
        };
        loop {
            let server = match listener.accept().await {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("hp-control: accept failed: {e}");
                    // A failure that repeats (out of file handles) must not spin.
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    continue;
                }
            };

            let app = app.clone();
            let mut events = broadcaster.subscribe();
            // Nothing is granted, and no event is sent, until hello (#184).
            let mut granted: Option<Vec<&'static str>> = None;
            tauri::async_runtime::spawn(async move {
                let (reader, mut writer) = tokio::io::split(server);
                let mut lines = BufReader::new(reader).lines();
                loop {
                    tokio::select! {
                        // Unsolicited events, pushed as they happen.
                        Some((cap, line)) = events.recv() => {
                            if !granted.as_ref().is_some_and(|g| g.contains(&cap)) {
                                continue;
                            }
                            if writer.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                                break;
                            }
                        }
                        line = lines.next_line() => {
                            let Ok(Some(line)) = line else { break };
                            if line.trim().is_empty() {
                                continue;
                            }
                            let resp = match serde_json::from_str::<Request>(&line) {
                                Ok(req) => {
                                    let st = app.state::<ControlState>();
                                    handle(&app, &st, &mut granted, &req)
                                }
                                Err(e) => Response::err(0, format!("malformed request: {e}")),
                            };
                            let Ok(mut out) = serde_json::to_string(&resp) else { break };
                            out.push('\n');
                            if writer.write_all(out.as_bytes()).await.is_err() {
                                break;
                            }
                        }
                        else => break,
                    }
                }
            });
        }
    });
}

/// Main's ramp, checked against what the pipe promises (`hp_control::ramp`)
/// and told to clients only when it changed (#183). The lock is let go
/// before anything is sent.
pub fn update_palette(app: &AppHandle, viscolor: &[String]) -> Result<(), String> {
    let ramp = hp_control::ramp(viscolor)?;
    {
        let st = app.state::<ControlState>();
        let mut m = st.0.lock().unwrap();
        if m.palette == ramp {
            return Ok(());
        }
        m.palette = ramp.clone();
    }
    app.state::<Broadcaster>()
        .send(&Event::PaletteChanged { viscolor: ramp });
    Ok(())
}

/// The webview reporting what it's actually doing. Also the point where
/// unsolicited events are derived — by diffing against the previous mirror,
/// so a client isn't spammed with a state_changed on every position tick.
/// `started` is Main's, of a track it is asking its element to play that has
/// not begun (D214).
pub fn update_state(app: &AppHandle, incoming: PlayerState, started: bool) {
    apply(app, |m| m.absorb(incoming, started));
}

/// The video window closed. Its `<video>` is gone with it, so its mirror is
/// stopped; if it was the transport, `status` says stopped rather than going
/// on describing a window that no longer exists (D70).
pub fn video_gone(app: &AppHandle) {
    apply(app, |m| {
        let volume = m.video.volume;
        m.video = PlayerState {
            state: "stopped".into(),
            kind: "video".into(),
            volume,
            ..Default::default()
        };
        // Hand the channel back to the track (D81): what `status` describes,
        // and what Main displays and its buttons act on, is now the paused
        // or stopped track, which is what a press of play would resume.
        m.active_video = false;
    });
}

/// Change the mirror, then tell clients what changed about the one state
/// they see. Events come from the diff against what they were last told
/// (`Mirror::changed`), so a position tick on the transport that is not
/// active is silent.
fn apply(app: &AppHandle, change: impl FnOnce(&mut Mirror)) {
    let (state_changed, track_changed, now) = {
        let st = app.state::<ControlState>();
        let mut m = st.0.lock().unwrap();
        change(&mut m);
        m.changed()
    };

    // Main displays and drives whatever is playing (D81), so it hears the
    // same state the pipe would: every change, position ticks included.
    let _ = app.emit_to("main", "player:current", &now);

    let bc = app.state::<Broadcaster>();
    if track_changed {
        bc.send(&Event::NowPlaying {
            kind: now.kind.clone(),
            media_id: now.media_id,
            title: now.title.clone(),
            uploader: now.uploader.clone(),
            duration_s: now.duration_s,
        });
    }
    if state_changed {
        bc.send(&Event::StateChanged { state: now.state });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(json: &str) -> Command {
        serde_json::from_str::<Request>(json)
            .unwrap()
            .parse()
            .unwrap()
    }

    /// #184: nothing before hello; after it, only what was asked for, with
    /// the refusal naming the capability; hello again is always allowed.
    #[test]
    fn a_connection_says_hello_first_and_gets_what_it_asked_for() {
        let status = cmd(r#"{"cmd":"status"}"#);
        let why = gate(None, &status, "status").unwrap_err();
        assert!(why.contains("hello first"), "{why}");

        let all = hp_control::granted(None);
        assert!(gate(Some(&all), &status, "status").is_ok());

        let bars = hp_control::granted(Some(&["viz".to_string()]));
        assert!(gate(
            Some(&bars),
            &cmd(r#"{"cmd":"subscribe_viz"}"#),
            "subscribe_viz"
        )
        .is_ok());
        let why = gate(Some(&bars), &cmd(r#"{"cmd":"next"}"#), "next").unwrap_err();
        assert!(
            why.contains("\"transport\"") && why.contains("[\"viz\"]"),
            "{why}"
        );
        let why = gate(Some(&bars), &cmd(r#"{"cmd":"search","q":"x"}"#), "search").unwrap_err();
        assert!(why.contains("\"library\""), "{why}");

        let hello = cmd(r#"{"cmd":"hello","protocol_version":1}"#);
        assert!(gate(None, &hello, "hello").is_ok());
        assert!(gate(Some(&bars), &hello, "hello").is_ok());
    }

    fn says(kind: &str, state: &str, media_id: Option<i64>) -> PlayerState {
        PlayerState {
            state: state.into(),
            kind: kind.into(),
            media_id,
            volume: 1.0,
            ..Default::default()
        }
    }

    /// D69: whichever last started playing is the transport, and a pause or
    /// a stop from the other side does not take it back.
    #[test]
    fn whichever_last_started_playing_is_the_transport() {
        let mut m = Mirror::default();
        m.absorb(says("audio", "playing", Some(1)), false);
        assert_eq!(m.current().kind, "audio");
        m.absorb(says("video", "playing", Some(2)), false);
        assert_eq!(m.current().kind, "video");
        // The track pausing, as it does when a video starts, changes nothing.
        m.absorb(says("audio", "paused", Some(1)), false);
        assert_eq!(m.current().media_id, Some(2));
        // Nor does the track being let go of.
        m.absorb(says("audio", "stopped", None), false);
        assert_eq!(m.current().kind, "video");
        // A video paused, or stopped by the person, which is paused on its
        // first frame, is still what Play would resume.
        m.absorb(says("video", "paused", Some(2)), false);
        assert!(m.active_video);
        assert_eq!(m.current().state, "paused");
    }

    /// D209: a video window with nothing to play hands the channel back to
    /// the track, as closing it does, so a command reaches something that
    /// can act on it.
    #[test]
    fn a_video_window_with_nothing_to_play_hands_the_channel_back() {
        // Its track removed from the library: it holds none.
        let mut m = Mirror::default();
        m.absorb(says("audio", "paused", Some(1)), false);
        m.absorb(says("video", "playing", Some(2)), false);
        m.absorb(says("video", "stopped", None), false);
        assert!(!m.active_video);
        let now = m.current();
        assert_eq!(
            (now.kind.as_str(), now.state.as_str(), now.media_id),
            ("audio", "paused", Some(1))
        );

        // A file that would not open: it holds a track and cannot play it.
        let mut m = Mirror::default();
        m.absorb(says("video", "playing", Some(2)), false);
        m.absorb(says("video", "stopped", Some(3)), false);
        assert!(!m.active_video);
        assert_eq!(m.current().kind, "audio");

        // And it is the transport again as soon as it plays.
        m.absorb(says("video", "playing", Some(3)), false);
        assert!(m.active_video);
    }

    /// D214: a track started while a video has the channel takes it as it is
    /// started, read as paused, without ever being called playing. So Main
    /// shows and drives the track while it opens, and Play on one that would
    /// not open is the retry (D209), not the resume of the video that was
    /// paused for it (D69).
    #[test]
    fn a_track_started_over_a_video_takes_the_channel_at_the_ask() {
        let mut m = Mirror::default();
        m.absorb(says("video", "playing", Some(2)), false);
        m.absorb(says("audio", "paused", Some(3)), true);
        assert!(!m.active_video);
        let now = m.current();
        assert_eq!(
            (now.kind.as_str(), now.state.as_str(), now.media_id),
            ("audio", "paused", Some(3))
        );
        // The video's own "paused", for the track (D69), changes nothing.
        m.absorb(says("video", "paused", Some(2)), false);
        assert_eq!(m.current().media_id, Some(3));
        // It would not open: a plain "paused", and it is the transport still.
        m.absorb(says("audio", "paused", Some(3)), false);
        assert!(!m.active_video);

        // The same when the video's "paused" beats the ask to the mirror.
        let mut m = Mirror::default();
        m.absorb(says("video", "playing", Some(2)), false);
        m.absorb(says("video", "paused", Some(2)), false);
        assert!(m.active_video);
        m.absorb(says("audio", "paused", Some(3)), true);
        assert_eq!(m.current().media_id, Some(3));

        // A pause that is only a pause takes nothing (D69).
        let mut m = Mirror::default();
        m.absorb(says("video", "playing", Some(2)), false);
        m.absorb(says("audio", "paused", Some(3)), false);
        assert!(m.active_video);
    }

    /// D214: only the ask takes the channel, and this is the mirror's half
    /// of that. A plain "paused" or "stopped" from the track takes nothing
    /// from a video that has the channel (D69), so a track that fails after
    /// the person has gone on to a video takes nothing back, however late
    /// the failure lands, for as long as Main reports a failure as a plain
    /// "paused". That it does is Main's wiring (`onError` in
    /// `src/windows/Main.svelte`), which no test in this crate can see: this
    /// one passes whatever Main sends with a failure.
    #[test]
    fn a_plain_paused_from_the_track_takes_nothing_from_a_video_started_since() {
        let mut m = Mirror::default();
        // The track is started with nothing else playing: the ask is not
        // taken in, since the track has the channel already.
        m.absorb(says("audio", "paused", Some(3)), true);
        // Still opening when the person clicks a video: the track is paused
        // for it (D69), and the video plays.
        m.absorb(says("audio", "paused", Some(3)), false);
        m.absorb(says("video", "playing", Some(2)), false);
        // The person pauses the video. Play is the video's to resume.
        m.absorb(says("video", "paused", Some(2)), false);
        // Seconds later the track's file fails to open, which Main reports
        // as a plain "paused".
        m.absorb(says("audio", "paused", Some(3)), false);
        assert!(m.active_video);
        assert_eq!(m.current().media_id, Some(2));
        m.absorb(says("audio", "stopped", Some(3)), false);
        assert!(m.active_video);
    }

    /// D214: a window goes on saying "playing", a tick at a time, until it
    /// has acted on the pause it was sent, and such a tick takes nothing
    /// back. The track here will not open: with the tick taken for a start,
    /// the channel was the paused video's again, and nothing on Main said
    /// what was wrong.
    #[test]
    fn a_late_tick_from_the_video_does_not_take_the_channel_back() {
        let mut m = Mirror::default();
        m.absorb(says("video", "playing", Some(2)), false);
        m.absorb(says("audio", "paused", Some(3)), true);
        m.absorb(says("video", "playing", Some(2)), false);
        assert_eq!(m.current().media_id, Some(3));
        m.absorb(says("video", "paused", Some(2)), false);
        m.absorb(says("audio", "paused", Some(3)), false);
        assert!(!m.active_video);

        // The video played again, from its pause, is a start.
        m.absorb(says("video", "playing", Some(2)), false);
        assert!(m.active_video);
    }

    /// The same the other way: the track's last tick, landing after a video
    /// has started over it, does not take the channel from the video.
    #[test]
    fn a_late_tick_from_the_track_does_not_take_the_channel_back() {
        let mut m = Mirror::default();
        m.absorb(says("audio", "playing", Some(1)), false);
        m.absorb(says("video", "playing", Some(2)), false);
        m.absorb(says("audio", "playing", Some(1)), false);
        assert_eq!(m.current().media_id, Some(2));
        m.absorb(says("audio", "paused", Some(1)), false);
        assert!(m.active_video);

        // The track resumed is a start, and so is one track after another
        // while the track has the channel.
        m.absorb(says("audio", "playing", Some(1)), false);
        assert!(!m.active_video);
        m.absorb(says("audio", "playing", Some(4)), false);
        assert_eq!(m.current().media_id, Some(4));
    }

    /// What a client hears, in order, as the windows say these things.
    fn heard(m: &mut Mirror, said: &[(&str, &str, Option<i64>, bool)]) -> Vec<String> {
        let mut out = Vec::new();
        for &(kind, state, id, started) in said {
            m.absorb(says(kind, state, id), started);
            let (state_changed, track_changed, now) = m.changed();
            if track_changed {
                out.push(format!("now {} {:?}", now.kind, now.media_id));
            }
            if state_changed {
                out.push(now.state);
            }
        }
        out
    }

    /// D214, on the wire. From one playing track to the next the channel
    /// says no pause; from a video to a track that has to be opened it says
    /// the pause the video was put in, as from a track to a video it always
    /// has; to a track that had begun, resumed, it says none, as before; and
    /// a track that will not open is never playing, wherever it was started
    /// from.
    #[test]
    fn what_a_client_hears_when_a_track_is_started() {
        // A track playing, and another started that opens: Main says
        // nothing of the new one until it plays.
        let mut m = Mirror::default();
        heard(&mut m, &[("audio", "playing", Some(1), false)]);
        assert_eq!(
            heard(
                &mut m,
                &[
                    ("audio", "paused", Some(2), true),
                    ("audio", "playing", Some(2), false),
                ]
            ),
            ["now audio Some(2)"]
        );
        // And one that will not open: paused, and never playing.
        assert_eq!(
            heard(
                &mut m,
                &[
                    ("audio", "paused", Some(3), true),
                    ("audio", "paused", Some(3), false),
                ]
            ),
            ["now audio Some(3)", "paused"]
        );

        // From stopped: the same, with nothing said at the ask.
        let mut m = Mirror::default();
        heard(&mut m, &[("audio", "stopped", None, false)]);
        assert_eq!(
            heard(
                &mut m,
                &[
                    ("audio", "paused", Some(1), true),
                    ("audio", "playing", Some(1), false),
                ]
            ),
            ["now audio Some(1)", "playing"]
        );

        // A video playing, and a track started that opens: one pause, the
        // track named at the ask, then playing. Which of the first two comes
        // first is which report reached the mirror first, the track's ask or
        // the video's own pause; the pause is said once either way.
        for video_first in [false, true] {
            let mut m = Mirror::default();
            heard(
                &mut m,
                &[
                    ("audio", "stopped", None, false),
                    ("video", "playing", Some(9), false),
                ],
            );
            let ask = ("audio", "paused", Some(1), true);
            let pause = ("video", "paused", Some(9), false);
            let (said, wire) = if video_first {
                ([pause, ask], ["paused", "now audio Some(1)", "playing"])
            } else {
                ([ask, pause], ["now audio Some(1)", "paused", "playing"])
            };
            let mut all = heard(&mut m, &said);
            all.extend(heard(&mut m, &[("audio", "playing", Some(1), false)]));
            assert_eq!(all, wire);
        }

        // A video playing, and a track started that will not open: the
        // track, paused, and nothing more when the failure comes.
        let mut m = Mirror::default();
        heard(&mut m, &[("video", "playing", Some(9), false)]);
        assert_eq!(
            heard(
                &mut m,
                &[
                    ("audio", "paused", Some(1), true),
                    ("video", "paused", Some(9), false),
                    ("audio", "paused", Some(1), false),
                ]
            ),
            ["now audio Some(1)", "paused"]
        );

        // A video the person had paused: the track, and no state to change
        // until it plays.
        let mut m = Mirror::default();
        heard(
            &mut m,
            &[
                ("video", "playing", Some(9), false),
                ("video", "paused", Some(9), false),
            ],
        );
        assert_eq!(
            heard(
                &mut m,
                &[
                    ("audio", "paused", Some(1), true),
                    ("audio", "playing", Some(1), false),
                ]
            ),
            ["now audio Some(1)", "playing"]
        );

        // A video playing, and the track Main holds, paused for it, played
        // again. It had begun, so it is playing as it is asked, and Main has
        // no ask to report: the track is named and no state changes, as
        // before D214. Main sends that playing along with the pause it asks
        // of the video, so the video's own pause comes after it, from the
        // side that no longer has the channel, and is not heard.
        let resumed = |m: &mut Mirror| {
            heard(
                m,
                &[
                    ("audio", "playing", Some(1), false),
                    ("audio", "paused", Some(1), false),
                    ("video", "playing", Some(9), false),
                ],
            );
        };
        let mut m = Mirror::default();
        resumed(&mut m);
        assert_eq!(
            heard(
                &mut m,
                &[
                    ("audio", "playing", Some(1), false),
                    ("video", "paused", Some(9), false),
                ]
            ),
            ["now audio Some(1)"]
        );
        // Were the video's pause to reach the mirror first, it would be
        // heard, as it is for a track that has to be opened.
        let mut m = Mirror::default();
        resumed(&mut m);
        assert_eq!(
            heard(
                &mut m,
                &[
                    ("video", "paused", Some(9), false),
                    ("audio", "playing", Some(1), false),
                ]
            ),
            ["paused", "now audio Some(1)", "playing"]
        );
    }

    /// D214: the level a video window's first video plays at is the
    /// track's, as Main last set it, whichever of the two has the channel.
    #[test]
    fn the_tracks_level_is_mains_as_last_set() {
        let mut m = Mirror::default();
        // Nothing said yet: not the zero the mirror starts with.
        assert_eq!(m.track_level(), None);
        let mut main = says("audio", "stopped", None);
        main.volume = 0.05;
        m.absorb(main, false);
        assert_eq!(m.track_level(), Some(0.05));
        // A video at its own level, with the channel, does not change it.
        m.absorb(says("video", "playing", Some(2)), false);
        assert!(m.active_video);
        assert_eq!(m.track_level(), Some(0.05));
        // A zero Main chose is a level.
        let mut main = says("audio", "paused", Some(1));
        main.volume = 0.0;
        m.absorb(main, false);
        assert_eq!(m.track_level(), Some(0.0));
    }
}
