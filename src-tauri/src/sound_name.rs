//! The player's own name and icon on its sound in the system's volume list
//! (D232). The engine plays the sound, from a program of its own, and the
//! system lists it under that program's name unless it is told another.

use crate::platform;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::OnceLock;
use std::time::Duration;
use tauri::{AppHandle, Manager};

/// As a person reads it in the list.
const NAME: &str = "Hurricane Party";

/// Between two looks for a sound that is only just beginning, and how many of
/// those there are before the search is given up.
const SOON: Duration = Duration::from_millis(300);
const SOON_LOOKS: u32 = 20;
/// Between two looks while a track plays on. Its sound is a new one, with no
/// name, once it has moved to other speakers or headphones.
const LATER: Duration = Duration::from_secs(10);

/// Where the watch hears that something may have begun to play. Never set
/// where the system needs no telling.
#[derive(Default)]
pub struct SoundName(OnceLock<Sender<()>>);

/// Begin the watch, once Main is built.
pub fn watch(app: &AppHandle) {
    let Some(main) = app.get_webview_window("main") else {
        return;
    };
    let app = app.clone();
    platform::platform().engine_process(
        &main,
        Box::new(move |engine| {
            let (poke, pokes) = channel();
            if app.state::<SoundName>().0.set(poke).is_err() {
                return;
            }
            let handle = app.clone();
            // Without it the sound keeps the engine's name, and plays.
            let spawned = std::thread::Builder::new()
                .name("sound-name".into())
                .spawn(move || keep_named(&handle, engine, &pokes));
            if let Err(e) = spawned {
                eprintln!("sound name: no thread to keep it: {e}");
            }
            // For what began to play before there was a watch.
            tell(&app);
        }),
    );
}

/// The channel's state or its track has changed.
pub fn tell(app: &AppHandle) {
    if let Some(poke) = app.state::<SoundName>().0.get() {
        let _ = poke.send(());
    }
}

/// Look for a sound as `Search` says, and wait to be told between searches.
fn keep_named(app: &AppHandle, engine: u32, pokes: &Receiver<()>) {
    let mut search = Search::default();
    let mut wait = None;
    loop {
        let told = match wait {
            None => pokes.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(t) => pokes.recv_timeout(t),
        };
        // The channel describes a video as it does a track (D70).
        let playing = crate::control::current(app).state == "playing";
        match told {
            Ok(()) => search.told(playing),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if search.wants_a_look(playing) {
            search.looked(platform::platform().name_sound(engine, NAME));
        }
        wait = search.wait(playing);
    }
}

/// The search for a sound that has just begun: how many close looks it has
/// left. It outlasts a pause. The player says that it plays a moment before
/// there is a sound, so a pause within that moment would otherwise leave the
/// sound unnamed in the list for as long as it lasts.
#[derive(Default)]
struct Search {
    left: u32,
}

impl Search {
    /// The channel has changed, and something plays now or does not.
    fn told(&mut self, playing: bool) {
        if playing {
            self.left = SOON_LOOKS;
        }
    }

    fn wants_a_look(&self, playing: bool) -> bool {
        playing || self.left > 0
    }

    /// A look has been taken, and there is a sound with the name or not.
    fn looked(&mut self, named: bool) {
        self.left = if named {
            0
        } else {
            self.left.saturating_sub(1)
        };
    }

    /// How long until the next look; `None` is until something is told.
    fn wait(&self, playing: bool) -> Option<Duration> {
        if self.left > 0 {
            Some(SOON)
        } else {
            playing.then_some(LATER)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many looks are taken, none of which finds a sound, before the
    /// wait is no longer the short one.
    fn close_looks(search: &mut Search, playing: bool) -> u32 {
        let mut looks = 0;
        while search.wants_a_look(playing) {
            search.looked(false);
            looks += 1;
            if search.wait(playing) != Some(SOON) {
                break;
            }
        }
        looks
    }

    #[test]
    fn a_sound_is_looked_for_closely_and_then_at_leisure() {
        let mut search = Search::default();
        search.told(true);
        assert_eq!(close_looks(&mut search, true), SOON_LOOKS);
        assert_eq!(search.wait(true), Some(LATER));
        // And goes on so, for a sound that has moved to other speakers.
        assert!(search.wants_a_look(true));
        search.looked(false);
        assert_eq!(search.wait(true), Some(LATER));
        // The next track is looked for closely again, until it is named.
        search.told(true);
        search.looked(true);
        assert_eq!(search.wait(true), Some(LATER));
    }

    #[test]
    fn a_pause_does_not_end_a_search_that_has_begun() {
        let mut search = Search::default();
        search.told(true);
        search.looked(false);
        search.told(false);
        assert!(search.wants_a_look(false));
        search.looked(false);
        assert_eq!(search.wait(false), Some(SOON));
        search.looked(true);
        assert!(!search.wants_a_look(false));
        assert_eq!(search.wait(false), None);
        // One that finds nothing ends too.
        search.told(true);
        assert_eq!(close_looks(&mut search, false), SOON_LOOKS);
        assert_eq!(search.wait(false), None);
    }

    #[test]
    fn nothing_is_looked_for_while_nothing_plays() {
        let mut search = Search::default();
        search.told(false);
        assert!(!search.wants_a_look(false));
        assert_eq!(search.wait(false), None);
    }
}
