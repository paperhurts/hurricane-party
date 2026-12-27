//! The media keys of a keyboard or a headset, and the player in the system's
//! own media controls (D231). A key goes through the pipe's router like any
//! other press (D81), and what the system shows is what the channel says.

use crate::platform::{self, MediaControls, MediaKey, NowPlaying};
use hp_control::PlayerState;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager};

/// The controls, once they are taken. `None` where the engine keeps them.
#[derive(Default)]
pub struct MediaKeys(Arc<Mutex<Option<Box<dyn MediaControls>>>>);

/// The router's word for a key.
fn command(key: MediaKey) -> &'static str {
    match key {
        MediaKey::Play => "play",
        MediaKey::Pause => "pause",
        MediaKey::Stop => "stop",
        MediaKey::Next => "next",
        MediaKey::Previous => "prev",
    }
}

/// What the system is to show: whatever the channel describes, a stopped
/// track too, since Play starts it again. Nothing before the first track and
/// after the last one is let go of, so the keys are another program's then.
fn shown(now: &PlayerState) -> Option<NowPlaying> {
    now.media_id?;
    Some(NowPlaying {
        playing: now.state == "playing",
        title: now
            .title
            .clone()
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "hurricane-party".into()),
        artist: now.uploader.clone().unwrap_or_default(),
    })
}

/// The router's word for a key that came through one of our pages
/// (`Engine::keys_to_page`). The system gives the keys to one of them, which
/// is not always the one that plays, and makes the one key of a keyboard a
/// Play or a Pause by whether that page plays. So its Play is either: from a
/// paused video's page while the track plays, it is meant for the track.
fn command_from_page(key: MediaKey) -> &'static str {
    match key {
        MediaKey::Play => "toggle",
        key => command(key),
    }
}

/// A key from a page. It raises no window (#191).
#[tauri::command]
pub fn media_key(app: AppHandle, key: MediaKey) -> Result<(), String> {
    crate::control::route(&app, command_from_page(key), None, false)
}

/// Take the media controls, for Main: it lives as long as the app does. On
/// the main thread, once the windows are built.
pub fn take(app: &AppHandle) {
    let Some(main) = app.get_webview_window("main") else {
        return;
    };
    let handle = app.clone();
    let controls = platform::platform().take_media_controls(
        platform::handle_of(&main),
        Box::new(move |key| {
            // A key raises no window (#191).
            if let Err(e) = crate::control::route(&handle, command(key), None, false) {
                eprintln!("media keys: {e}");
            }
        }),
    );
    *app.state::<MediaKeys>().0.lock().unwrap() = controls;
    tell(app);
}

/// What the system is to show, for a page that has just loaded, where the
/// pages show it (`Engine::keys_to_page`).
#[tauri::command]
pub fn media_shown(app: AppHandle) -> Option<NowPlaying> {
    shown(&crate::control::current(&app))
}

/// The channel's state or its track has changed: show it. Where the pages
/// have the controls every one of them is told, since the system shows what
/// one of them says and not always the one that plays.
///
/// Where the app has them, from a thread of its own, because the system
/// answers in its own time and the report comes in on the main thread. What
/// is shown is read once it is this call's turn, so the last of several calls
/// leaves the latest standing.
pub fn tell(app: &AppHandle) {
    if platform::platform().engine().keys_to_page {
        let _ = app.emit("media:shown", shown(&crate::control::current(app)));
        return;
    }
    let controls = app.state::<MediaKeys>().0.clone();
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(c) = controls.lock().unwrap().as_ref() {
            c.show(shown(&crate::control::current(&app)).as_ref());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(state: &str, media_id: Option<i64>, title: Option<&str>) -> PlayerState {
        PlayerState {
            state: state.into(),
            media_id,
            title: title.map(Into::into),
            ..Default::default()
        }
    }

    #[test]
    fn a_track_is_shown_until_it_is_let_go_of() {
        assert_eq!(shown(&state("stopped", None, None)), None);
        for (word, playing) in [("playing", true), ("paused", false), ("stopped", false)] {
            let now = shown(&state(word, Some(7), Some("A song"))).expect(word);
            assert_eq!((now.playing, now.title.as_str()), (playing, "A song"));
            assert_eq!(now.artist, "");
        }
    }

    /// The page is told by `mediakeys.ts` which keys to send, by these names.
    #[test]
    fn a_play_from_a_page_is_a_play_or_a_pause() {
        let said = |key: &str| {
            let key = serde_json::from_value::<MediaKey>(key.into()).unwrap();
            command_from_page(key)
        };
        let names = ["play", "pause", "stop", "next", "previous"];
        let words = ["toggle", "pause", "stop", "next", "prev"];
        assert_eq!(names.map(said), words);
        // A key the app took itself says which it is.
        assert_eq!(command(MediaKey::Play), "play");
    }

    #[test]
    fn a_track_without_a_name_is_shown_under_the_apps() {
        for title in [None, Some("")] {
            let now = shown(&state("paused", Some(7), title)).unwrap();
            assert_eq!(now.title, "hurricane-party");
        }
    }
}
