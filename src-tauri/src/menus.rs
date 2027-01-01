//! The menus that are the system's own and not a page's: a Mac's menu bar
//! (D276), and the small one on the library's tray icon (D87). What is in the
//! tray's is `tray.rs`'s; what any choice does is here, for both.
//!
//! One place answers, because there is one stream of choices: Tauri gives
//! every menu handler the choices of every menu, and keeps a handler for good.
//! The tray's icon comes and goes with the library, and with a handler of its
//! own each time, the second time the library was hidden Play / Pause arrived
//! twice and undid itself.

use std::sync::Mutex;
use tauri::{
    menu::{AboutMetadata, Menu, MenuBuilder, MenuItemBuilder, SubmenuBuilder, WINDOW_SUBMENU_ID},
    AppHandle, Emitter, Manager, WebviewWindow, Wry,
};

use crate::{bond::WindowId, platform, tray, wm};

pub const LIBRARY: &str = "library";
pub const PLANNING: &str = "planning";
pub const TOGGLE: &str = "toggle";
pub const QUIT: &str = "quit";
const SETTINGS: &str = "settings";
const CLOSE: &str = "close";
const VISUALS: &str = "visuals";
const STOP: &str = "stop";
const NEXT: &str = "next";
const PREV: &str = "prev";
const MINIMIZE: &str = "minimize";
const MAIN: &str = "main";
const EQ: &str = "eq";
const PLAYLIST: &str = "playlist";

/// Give the app its menus. Where there is no menu bar none is made: Tauri
/// would hang it in every window there.
pub fn wire(app: tauri::Builder<Wry>) -> tauri::Builder<Wry> {
    let app = if platform::platform().menu_bar() {
        app.menu(bar)
    } else {
        app
    };
    app.on_menu_event(|app, e| chosen(app, e.id().as_ref()))
}

/// The menu bar. What only AppKit can do is its own item, and the Edit menu is
/// all of those: without them paste does not reach a text box. Minimize and
/// Close are ours, since AppKit's do nothing but beep on a window with no
/// title bar.
///
/// The page in front hears a key before the menu does, and keeps the ones it
/// uses: Cmd+Left in a text box moves the caret, and no track. Play / Pause
/// has no key, since a bare Space would be the menu's as well as the page's.
fn bar(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let item = |id: &str, text: &str, keys: &str| {
        MenuItemBuilder::with_id(id, text)
            .accelerator(keys)
            .build(app)
    };
    let name = &app.package_info().name;
    let about = AboutMetadata {
        name: Some(name.clone()),
        version: Some(app.package_info().version.to_string()),
        ..Default::default()
    };
    let ours = SubmenuBuilder::new(app, name)
        .about_with_text(format!("About {name}"), Some(about))
        .separator()
        .item(&item(SETTINGS, "Settings…", "Cmd+,")?)
        .separator()
        .services()
        .separator()
        .hide_with_text(format!("Hide {name}"))
        .hide_others()
        .show_all()
        .separator()
        .quit_with_text(format!("Quit {name}"))
        .build()?;
    let file = SubmenuBuilder::new(app, "File")
        .text(PLANNING, "Hurricane Party Planning")
        .separator()
        .item(&item(CLOSE, "Close Window", "Cmd+W")?)
        .build()?;
    let edit = SubmenuBuilder::new(app, "Edit")
        .undo()
        .redo()
        .separator()
        .cut()
        .copy()
        .paste()
        .select_all()
        .build()?;
    let view = SubmenuBuilder::new(app, "View")
        .text(VISUALS, "Visuals")
        .separator()
        .fullscreen()
        .build()?;
    let playback = SubmenuBuilder::new(app, "Playback")
        .text(TOGGLE, "Play / Pause")
        .text(STOP, "Stop")
        .separator()
        .item(&item(NEXT, "Next", "Cmd+Right")?)
        .item(&item(PREV, "Previous", "Cmd+Left")?)
        .build()?;
    // AppKit lists the open windows that have a title bar under these, in the
    // Dock too. It leaves out the classic ones, and a library that is hidden.
    let window = SubmenuBuilder::with_id(app, WINDOW_SUBMENU_ID, "Window")
        .item(&item(MINIMIZE, "Minimize", "Cmd+M")?)
        .maximize()
        .separator()
        .text(MAIN, "Main")
        .text(EQ, "Equalizer")
        .text(PLAYLIST, "Playlist")
        .text(LIBRARY, "Library")
        .build()?;
    MenuBuilder::new(app)
        .items(&[&ours, &file, &edit, &view, &playback, &window])
        .build()
}

/// What a choice does, in the menu bar or the tray's menu. On the main thread.
fn chosen(app: &AppHandle, id: &str) {
    let done = match id {
        LIBRARY => {
            tray::reveal_library(app);
            Ok(())
        }
        // From the tray too, the owner's call on #163.
        PLANNING => crate::show_prep(app),
        SETTINGS => crate::show_settings(app),
        VISUALS => crate::show_visuals(app),
        // A choice in a menu stays out of sight, as a media key does (#191).
        TOGGLE | STOP => crate::control::route(app, id, None, false),
        // Their keys are the caret's in a text box of the system's own, a file
        // panel's, and no page is there to keep them. With nothing of the
        // app's on the screen there is no caret, and the menu is all there is.
        NEXT | PREV if in_front(app).is_none() && platform::platform().panel_in_front() => Ok(()),
        NEXT | PREV => crate::control::route(app, id, None, false),
        MAIN | EQ | PLAYLIST => {
            show(app, id);
            Ok(())
        }
        MINIMIZE => {
            minimize(app);
            Ok(())
        }
        CLOSE => {
            close(app);
            Ok(())
        }
        // The tray's. The menu bar's Quit is AppKit's own.
        QUIT => {
            // D63's exit, saved layout and all.
            wm::save_now(app);
            app.exit(0);
            Ok(())
        }
        _ => Ok(()),
    };
    if let Err(e) = done {
        eprintln!("menu: {id}: {e}");
    }
}

/// The window of ours that has the keyboard. None where that is not a page's,
/// the About panel or a dialog hanging from a window, and where nothing has it.
fn in_front(app: &AppHandle) -> Option<WebviewWindow> {
    app.webview_windows()
        .into_values()
        .find(|w| w.is_focused().unwrap_or(false))
}

/// What Cmd+W does to a window (D276).
#[derive(Debug, PartialEq)]
enum Put {
    /// Down in the Dock, with its group.
    Down,
    /// Switched off, as by Main's EQ and PL buttons.
    Off,
    /// Closed, as by its own close button.
    Closed,
}

/// Cmd+W puts a window away, and never ends the music. Main's own × quits
/// (D63), but these keys mean "this window" on a Mac, and the next one to
/// press them on may be Main, once the library has gone: so there they
/// minimise. The EQ and the playlist refuse to close, and are switched off
/// instead (D109). The Window menu brings them back.
fn away(label: &str) -> Put {
    match wm::id_of(label) {
        Some(wm::MAIN) => Put::Down,
        Some(_) => Put::Off,
        None => Put::Closed,
    }
}

fn close(app: &AppHandle) {
    let Some(w) = in_front(app) else {
        platform::platform().close_front();
        return;
    };
    match away(w.label()) {
        Put::Down => player_down(app),
        Put::Off => switch(app, w.label(), false),
        Put::Closed => {
            let _ = w.close();
        }
    }
}

/// Cmd+M. In any of the three classic windows it is Main's minimise button,
/// and takes Main's group (D86): a satellite has no minimise of its own.
fn minimize(app: &AppHandle) {
    match in_front(app) {
        Some(w) if wm::id_of(w.label()).is_some() => player_down(app),
        Some(w) => {
            let _ = w.minimize();
        }
        None => {}
    }
}

/// Once: a group that is down already is not sent down again.
fn player_down(app: &AppHandle) {
    if !wm::player_down(app) {
        wm::minimize_group(app);
    }
}

/// Bring a classic window up, with the keyboard: back with Main's group where
/// that is down and it is one of them, and switched on where it is off. One
/// docked to nothing leaves the group where the person put it (D152).
fn show(app: &AppHandle, label: &str) {
    let Some(w) = app.get_webview_window(label) else {
        return;
    };
    if wm::player_down(app) && wm::id_of(label).is_some_and(|id| wm::goes_with_main(app, id)) {
        wm::restore_group(app);
    }
    if label != MAIN {
        switch(app, label, true);
    }
    platform::platform().activate(platform::handle_of(&w));
}

/// The classic windows that are switched off (D109). Kept here and not read
/// off the screen (D281): Main asks while it loads, before any of them has been
/// shown, and one that a minimise has hidden (D182) is switched on all the same.
/// Every launch starts with none.
static OFF: Mutex<Vec<WindowId>> = Mutex::new(Vec::new());

fn note(id: WindowId, on: bool) {
    let mut off = OFF.lock().unwrap();
    off.retain(|o| *o != id);
    if !on {
        off.push(id);
    }
}

/// Whether a classic window is switched on, wherever it is just now.
pub fn switched_on(label: &str) -> bool {
    wm::id_of(label).is_some_and(|id| !OFF.lock().unwrap().contains(&id))
}

/// Switch a classic window on or off (D109), and tell Main, whose EQ and PL
/// buttons light by it. The one way either is done.
pub fn switch(app: &AppHandle, label: &str, on: bool) {
    let (Some(w), Some(id)) = (app.get_webview_window(label), wm::id_of(label)) else {
        return;
    };
    note(id, on);
    let _ = if on { w.show() } else { w.hide() };
    // A hide moves nothing, so no window event says so (#181).
    crate::layout::ping(app);
    let said = serde_json::json!({ "label": label, "on": on });
    let _ = app.emit_to(wm::label_of(wm::MAIN), "window:switched", said);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmd_w_puts_a_window_away_and_never_quits() {
        assert_eq!(away("main"), Put::Down);
        assert_eq!(away("eq"), Put::Off);
        assert_eq!(away("playlist"), Put::Off);
        for page in [
            "library",
            "settings",
            "prep",
            "visuals",
            "video",
            "skinmaker",
        ] {
            assert_eq!(away(page), Put::Closed, "{page}");
        }
    }

    /// Main asks before a window of the app's is on the screen, or there at
    /// all: both are on, and only a switch says otherwise (D281).
    #[test]
    fn a_window_is_on_until_it_is_switched_off() {
        assert!(switched_on(EQ) && switched_on(PLAYLIST));
        note(wm::EQ, false);
        note(wm::EQ, false);
        assert!(!switched_on(EQ) && switched_on(PLAYLIST));
        note(wm::EQ, true);
        assert!(switched_on(EQ) && switched_on(PLAYLIST));
        assert!(!switched_on("library"));
    }

    /// The windows the menu names are found by these ids.
    #[test]
    fn the_windows_in_the_menu_go_by_their_labels() {
        assert_eq!(wm::id_of(MAIN), Some(wm::MAIN));
        assert_eq!(wm::id_of(EQ), Some(wm::EQ));
        assert_eq!(wm::id_of(PLAYLIST), Some(wm::PLAYLIST));
    }
}
