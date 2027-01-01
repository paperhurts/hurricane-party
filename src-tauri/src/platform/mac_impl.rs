//! macOS, measured by the spike (`spike-macos.md`, D246, D248).
//!
//! The window calls are AppKit's, which answers on the main thread and nowhere
//! else. So a read (`ask`) waits for that thread when it is called from
//! another, and D54 holds here as it does on Windows: never with a lock held
//! that the main thread may want. What only changes a window and returns
//! nothing (`later`) is queued there and never waits.
//!
//! A handle is an NSWindow's address, and it is not followed blind. It is
//! looked for among the windows the app has, and one that has closed since is
//! asked nothing.
//!
//! Everything is counted in points from the top left of the first display
//! (D247). wry turns off objc2's own check of a message's types, so the calls
//! here are the crates' typed ones wherever there is one.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Child, Output};
use std::time::Instant;

use dispatch2::{run_on_main, DispatchQueue};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, sel, MainThreadMarker};
use objc2_app_kit::{
    NSAlert, NSAlertStyle, NSApplication, NSApplicationActivationPolicy, NSNormalWindowLevel,
    NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayBounds, CGDisplayIsAsleep, CGError, CGGetActiveDisplayList,
    CGMainDisplayID,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

use super::stub::StubPlatform;
use super::{
    DiskSpace, Engine, NativeWindow, OnScreen, Pointer, ProcessTree, TreeEvent, TreeWatch, Volume,
    WindowPlatform,
};

mod adjust;
mod asks;
mod awake;
mod drives;
mod pointer;
mod procs;
mod shown;
#[cfg(test)]
mod stick;
mod strip;
mod tree;

pub struct MacPlatform;

/// The window of this app that has the keyboard. None off the main thread.
fn key_window() -> Option<Retained<NSWindow>> {
    NSApplication::sharedApplication(MainThreadMarker::new()?).keyWindow()
}

/// `(x, y, w, h)` in points, from the top left of the first display.
type Frame = (i32, i32, u32, u32);

/// NSFloatingWindowLevel: over other apps' windows, under the Dock and menus.
const FLOATING: isize = 3;

/// AppKit counts up from the foot of the first display, the engine down from
/// its top.
fn from_appkit(f: NSRect, first_height: f64) -> Frame {
    (
        f.origin.x.round() as i32,
        (first_height - f.origin.y - f.size.height).round() as i32,
        f.size.width.round() as u32,
        f.size.height.round() as u32,
    )
}

fn to_appkit(x: i32, y: i32, w: i32, h: i32, first_height: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(x as f64, first_height - (y as f64 + h as f64)),
        NSSize::new(w as f64, h as f64),
    )
}

fn first_height() -> f64 {
    CGDisplayBounds(CGMainDisplayID()).size.height
}

/// The folder of yt-dlp's Mac build, and the program in it (D262).
const YTDLP: &str = "yt-dlp_macos";

/// Where that folder is: in the app's own, or in a debug build where
/// `tools/fetch-sidecars.sh` puts it, so that nothing is copied. macOS looks
/// through every library of a copy the first time it runs.
fn ytdlp_folder() -> Option<PathBuf> {
    let mut places = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        let contents = exe.parent().and_then(Path::parent);
        places.extend(contents.map(|c| c.join("Resources").join(YTDLP)));
    }
    #[cfg(debug_assertions)]
    places.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("binaries")
            .join(YTDLP),
    );
    places.into_iter().find(|dir| dir.join(YTDLP).is_file())
}

/// What WebKit has no picture for (D263): AV1 without a decoder in the chip,
/// and HEVC by the name `hev1`, where `hvc1` plays. A format that says only
/// h265 could be either.
fn no_picture_for(av1_decoder: bool) -> &'static [&'static str] {
    const ALL: [&str; 5] = ["av01", "av1", "hev", "h265", "h.265"];
    if av1_decoder {
        &ALL[2..]
    } else {
        &ALL
    }
}

#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    fn VTIsHardwareDecodeSupported(codec: u32) -> u8;
}

/// Whether this Mac's chip decodes AV1, asked as WebKit asks it. From the M3.
fn decodes_av1() -> bool {
    // SAFETY: a number in, a Boolean out, on any thread.
    unsafe { VTIsHardwareDecodeSupported(u32::from_be_bytes(*b"av01")) != 0 }
}

/// Runs what AppKit or the main queue called us for. A panic may not unwind
/// into their frames, and one event lost is better than the app.
fn contained(what: &str, f: impl FnOnce()) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err() {
        eprintln!("mac: {what} panicked, and was given up");
    }
}

/// The window at this address, if the app still has it.
fn window(app: MainThreadMarker, w: NativeWindow) -> Option<Retained<NSWindow>> {
    NSApplication::sharedApplication(app)
        .windows()
        .iter()
        .find(|has| Retained::as_ptr(has) as isize == w.0)
}

/// Asks a window something, now: on the main thread, waiting for it from any
/// other. None for no window, without going there: a test has no main loop.
fn ask<R: Send>(w: NativeWindow, f: impl FnOnce(&NSWindow) -> R + Send) -> Option<R> {
    if w.is_none() {
        return None;
    }
    on_main("a window", |main| window(main, w).map(|w| f(&w)))
}

/// Asks something on the main thread and waits for the answer: never with the
/// engine's lock held (D54). None too where it panicked, which must not go on
/// through macOS's queue: that ends the app.
fn on_main<R: Send>(what: &str, f: impl FnOnce(MainThreadMarker) -> Option<R> + Send) -> Option<R> {
    run_on_main(|main| {
        let mut answer = None;
        contained(what, || answer = f(main));
        answer
    })
}

/// Does something to a window on the main thread, after what is queued there
/// already. tao queues its own moves the same way, so the order holds.
fn later(w: NativeWindow, what: &'static str, f: impl FnOnce(&NSWindow) + Send + 'static) {
    if w.is_none() {
        return;
    }
    DispatchQueue::main().exec_async(move || {
        contained(what, || {
            if let Some(w) = MainThreadMarker::new().and_then(|main| window(main, w)) {
                f(&w);
            }
        });
    });
}

/// The whole of it in one visit to the main thread: Tauri follows the window's
/// view on whatever thread it is called on, and a window that closes meanwhile
/// would take the view with it.
fn ns_window<R: Send>(
    w: &tauri::WebviewWindow,
    f: impl FnOnce(&NSWindow) -> R + Send,
) -> Option<R> {
    on_main("a window of Tauri's", |_| {
        let at = w.ns_window().ok()?.cast::<NSWindow>();
        // SAFETY: Tauri has just taken it from a view that is in it, on the
        // thread that closes windows.
        unsafe { at.as_ref() }.map(f)
    })
}

pub fn handle_of(w: &tauri::WebviewWindow) -> NativeWindow {
    ns_window(w, |w| NativeWindow(std::ptr::from_ref(w) as isize)).unwrap_or(NativeWindow::NONE)
}

pub fn frame_of(w: &tauri::WebviewWindow) -> Option<Frame> {
    ns_window(w, |w| from_appkit(w.frame(), first_height()))
}

/// The displays the system draws on now. None when it will not say.
fn active_displays() -> Option<Vec<CGDirectDisplayID>> {
    let mut ids = [0; 32];
    let mut n = 0;
    // SAFETY: both are ours, and the length is the array's.
    let said = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut n) };
    (said == CGError::Success).then(|| ids[..n as usize].to_vec())
}

/// D248: no display is awake. Not known is not asleep.
fn all_asleep(active: Option<&[CGDirectDisplayID]>, asleep: impl Fn(u32) -> bool) -> bool {
    active.is_some_and(|ids| ids.iter().all(|id| asleep(*id)))
}

/// What WebKit leaves to the player's pages (D258), by its version: `21624.5.1`
/// is the 624 of macOS 26, whatever the digits before it.
///
/// Up to 624 a track that goes on after a pause skips some 0.4 s of itself.
/// From 625, macOS 27's, it plays old sound first, after a seek as well
/// (WebKit bug 328316). Not known to be mended in any version, so there is no
/// upper end: one that is said to be has to be measured first.
fn engine_of(webkit: &str) -> Engine {
    let major = webkit.split('.').next().and_then(|n| n.parse::<u32>().ok());
    Engine {
        slows_hidden: true,
        anew_on_pause: true,
        anew_on_seek: major.is_some_and(|n| n % 1000 >= 625),
        starts_when_shown: true,
        keys_to_page: true,
        blind_without_error: true,
    }
}

impl WindowPlatform for MacPlatform {
    fn assert_dpi_aware(&self) -> String {
        "n/a (macOS counts in points)".to_string()
    }

    // A Mac window cannot be given an owner; `raises_over_other_apps` and a
    // raise of the whole group stand in for it (D246).
    fn owner_of(&self, w: NativeWindow) -> NativeWindow {
        StubPlatform.owner_of(w)
    }

    fn set_owner(&self, w: NativeWindow, owner: NativeWindow) -> NativeWindow {
        StubPlatform.set_owner(w, owner)
    }

    /// Only a window that shows: ordering one to the front shows it, and one
    /// that is switched off (D109) or down (D152) stays there. In the Dock it
    /// is not visible, and in Stage Manager's strip it is (D257).
    fn raise_no_activate(&self, w: NativeWindow) {
        later(w, "a raise", move |has| {
            if has.isVisible() && !strip::holds(w, has) {
                has.orderFrontRegardless();
            }
        });
    }

    fn show_no_activate(&self, w: NativeWindow) -> bool {
        later(w, "a show", NSWindow::orderFrontRegardless);
        !w.is_none()
    }

    fn raises_over_other_apps(&self) -> bool {
        true
    }

    fn cursor_pos(&self) -> (i32, i32) {
        pointer::cursor_pos()
    }

    /// Only on a change, since setting a level puts a window at the front of
    /// it. A window above the normal level goes along to every desktop unless
    /// it says it is one of its own desktop's windows, so it says so (D256).
    fn set_topmost(&self, w: NativeWindow, on: bool) {
        later(w, "a float", move |w| {
            let level = if on { FLOATING } else { NSNormalWindowLevel };
            if w.level() != level {
                let mut ways = w.collectionBehavior();
                ways.remove(NSWindowCollectionBehavior::Transient);
                ways.insert(NSWindowCollectionBehavior::Managed);
                w.setCollectionBehavior(ways);
                w.setLevel(level);
            }
        });
    }

    /// The strip first: it forgets a window that turns out to be in the Dock.
    fn is_minimized(&self, w: NativeWindow) -> bool {
        ask(w, |has| strip::holds(w, has) || has.isMiniaturized()).unwrap_or(false)
    }

    /// In one visit: a window goes into the Dock between two.
    fn on_screen(&self, w: &tauri::WebviewWindow) -> OnScreen {
        ns_window(w, |has| {
            let w = NativeWindow(std::ptr::from_ref(has) as isize);
            if strip::holds(w, has) || has.isMiniaturized() || shown::hidden_with_the_app(w) {
                OnScreen::Minimised
            } else if has.isVisible() {
                OnScreen::Up
            } else {
                OnScreen::Off
            }
        })
        .unwrap_or(OnScreen::Off)
    }

    fn own_desktop(&self, w: &tauri::WebviewWindow) -> bool {
        ns_window(w, |has| {
            has.styleMask().contains(NSWindowStyleMask::FullScreen)
        })
        .unwrap_or(false)
    }

    fn out_of_full_screen(&self, w: &tauri::WebviewWindow, then: Box<dyn FnOnce() + Send>) {
        // tao calls it out from the moment it is asked, which is half a second
        // before it is.
        let at = handle_of(w);
        let now = Instant::now();
        if shown::is_leaving(at, now) {
            return;
        }
        let full = w.is_fullscreen().unwrap_or(false);
        if !full && !self.own_desktop(w) {
            then();
            return;
        }
        shown::leaves_full_screen(at, now, then);
        if full {
            let _ = w.set_fullscreen(false);
        } else {
            // macOS refused the last time, and tao has it out.
            later(at, "leaving full screen", |w| w.toggleFullScreen(None));
        }
    }

    fn follow_windows(&self, heard: Box<dyn Fn(Option<NativeWindow>)>) {
        shown::follow(heard);
    }

    fn goes_down(&self, w: NativeWindow) {
        shown::going(w);
    }

    /// Out of the Dock, or out of Stage Manager's strip (D257), which a window
    /// leaves when it is ordered to the front.
    fn restore_no_activate(&self, w: NativeWindow) {
        later(w, "a restore", |w| {
            if w.isMiniaturized() {
                w.deminiaturize(None);
            } else {
                w.orderFrontRegardless();
            }
        });
    }

    fn show_minimized_no_activate(&self, w: NativeWindow) {
        strip::asked(w);
        later(w, "a minimise", |w| w.miniaturize(None));
    }

    /// An alert, which AppKit runs before the app has started as well as
    /// after. Its first paragraph is the bold line.
    fn message_box(&self, text: &str, wrong: bool) {
        let Some(main) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(main);
        // tao says so when the loop starts, and it has not: until then a
        // program that is not in a bundle may show nothing.
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        let (what, rest) = text.split_once("\n\n").unwrap_or((text, ""));
        let alert = NSAlert::new(main);
        alert.setAlertStyle(if wrong {
            NSAlertStyle::Critical
        } else {
            NSAlertStyle::Informational
        });
        alert.setMessageText(&NSString::from_str(what));
        alert.setInformativeText(&NSString::from_str(rest));
        alert.runModal();
    }

    fn menu_bar(&self) -> bool {
        true
    }

    fn close_front(&self) {
        if let Some(w) = key_window() {
            w.performClose(None);
        }
    }

    /// Asked only where no page has the keyboard, so any window that has it is
    /// one of AppKit's.
    fn panel_in_front(&self) -> bool {
        key_window().is_some()
    }

    /// Queued, so that it keeps its place among the raises and restores asked
    /// for around it. macOS has the last word on which app is in front.
    fn activate(&self, w: NativeWindow) -> bool {
        later(w, "coming forward", |w| {
            let Some(main) = MainThreadMarker::new() else {
                return;
            };
            let app = NSApplication::sharedApplication(main);
            if app.isHidden() {
                app.unhide(None);
            }
            if w.isMiniaturized() {
                w.deminiaturize(None);
            }
            w.makeKeyAndOrderFront(None);
            // Its successor takes macOS 14, and asks where this one tells.
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
        });
        !w.is_none()
    }

    fn placed(&self, w: NativeWindow) -> Option<Frame> {
        ask(w, |w| {
            w.isVisible()
                .then(|| from_appkit(w.frame(), first_height()))
        })
        .flatten()
    }

    /// One scale for every window, in points (D247), so nothing the engine
    /// does for a change of scale ever starts.
    fn window_scale(&self, _w: NativeWindow) -> Option<f64> {
        Some(1.0)
    }

    /// Position and size in one step and at once, where tao queues the two
    /// apart and answers with the old ones until they have run.
    fn place(&self, w: NativeWindow, x: i32, y: i32, cx: i32, cy: i32) -> bool {
        ask(w, |w| {
            w.setFrame_display(to_appkit(x, y, cx, cy, first_height()), true);
        });
        !w.is_none()
    }

    fn minimises_taskbarless(&self) -> bool {
        false
    }

    fn counts_in_points(&self) -> bool {
        true
    }

    fn follow_pointer(&self, heard: Box<dyn Fn(Pointer)>) -> bool {
        adjust::leave_ours_alone();
        if let Some(main) = MainThreadMarker::new() {
            adjust::window_menu_asks(main);
        }
        pointer::follow(heard)
    }

    fn media_over_loopback(&self) -> bool {
        true
    }

    fn engine(&self) -> Engine {
        // A debug build plays as another WebKit would have it, for trying
        // macOS 27's way on a Mac that has not got it: HP_WEBKIT=625.
        let tried = std::env::var("HP_WEBKIT").ok();
        let webkit = tried.filter(|_| cfg!(debug_assertions));
        engine_of(&webkit.unwrap_or_else(|| tauri::webview_version().unwrap_or_default()))
    }

    fn hidden_roots(&self) -> bool {
        false
    }

    fn hides_minimised(&self) -> bool {
        true
    }

    fn work_area_moves(&self) -> bool {
        true
    }

    fn displays_asleep(&self) -> bool {
        all_asleep(active_displays().as_deref(), |id| CGDisplayIsAsleep(id))
    }

    // There was no macOS 16: 26 followed 15, and calls itself 16 to a program
    // built before it.
    fn pages_can_hang(&self) -> bool {
        !objc2::available!(macos = 16.0)
    }

    fn end_page(&self, w: &tauri::WebviewWindow) {
        let label = w.label().to_string();
        let asked = w.with_webview(move |view| {
            // SAFETY: the WKWebView, on the main thread, which is where Tauri
            // calls this. The method takes nothing and returns nothing, and is
            // WebKit's own, so it is asked for first.
            unsafe {
                let view = &*view.inner().cast::<AnyObject>();
                let has: bool = msg_send![
                    view,
                    respondsToSelector: sel!(_killWebContentProcessAndResetState)
                ];
                if has {
                    let _: () = msg_send![view, _killWebContentProcessAndResetState];
                } else {
                    eprintln!("mac: WebKit has no way to end {label}'s page any more");
                }
            }
        });
        if let Err(e) = asked {
            eprintln!("mac: a page could not be ended: {e}");
        }
    }

    fn hold_tree(&self, pid: u32) -> Box<dyn ProcessTree> {
        Box::new(procs::Tree::new(pid))
    }

    fn ytdlp(&self) -> Option<PathBuf> {
        ytdlp_folder().map(|dir| dir.join(YTDLP))
    }

    fn companion_folder(&self, beside: &Path) -> PathBuf {
        beside.with_file_name("Helpers")
    }

    fn packs_folder(&self, beside: &Path) -> PathBuf {
        beside.with_file_name("Resources")
    }

    fn cannot_show(&self) -> &'static [&'static str] {
        no_picture_for(decodes_av1())
    }

    fn keep_awake(&self, why: &str) -> Option<Box<dyn Send + Sync>> {
        Some(Box::new(awake::Awake::new(why)))
    }

    /// A Mac sends this to a whole process group by a miscount (`procs`), and
    /// a program that has not said otherwise is ended by it. `end_all` keeps
    /// to an order that does not lead there; a yt-dlp that dies by itself and
    /// leaves an ffmpeg behind does not. Only in launchd's session, where an
    /// app opened from Finder is: from a terminal there is no miscount, and
    /// closing the terminal is to end the player.
    fn never_hang_up(&self) {
        // SAFETY: two numbers asked for, and no code of ours runs for the
        // signal.
        unsafe {
            if libc::getsid(0) == libc::getsid(1) {
                libc::signal(libc::SIGHUP, libc::SIG_IGN);
            }
        }
    }

    /// As many as macOS says a program may count on. Only ever more: a
    /// terminal gives a hundred times that.
    fn room_for_files(&self) {
        /// `sys/syslimits.h`, which libc does not have for a Mac.
        const OPEN_MAX: libc::rlim_t = 10240;
        // SAFETY: a struct of two numbers, read and written by the call.
        unsafe {
            let mut room: libc::rlimit = std::mem::zeroed();
            if libc::getrlimit(libc::RLIMIT_NOFILE, &mut room) != 0 {
                return;
            }
            let want = room.rlim_max.min(OPEN_MAX);
            if room.rlim_cur < want {
                room.rlim_cur = want;
                libc::setrlimit(libc::RLIMIT_NOFILE, &room);
            }
        }
    }

    fn spawn_quiet(&self, exe: &Path, args: &[&str]) -> std::io::Result<Child> {
        StubPlatform.spawn_quiet(exe, args)
    }

    fn ask_companion_to_leave(&self) {
        super::companion::ask_to_leave()
    }

    fn companion_is_running(&self) -> bool {
        super::companion::is_running()
    }

    fn run_quiet(&self, exe: &Path, args: &[&OsStr]) -> std::io::Result<Output> {
        StubPlatform.run_quiet(exe, args)
    }

    fn open_folder(&self, path: &Path) -> Result<(), String> {
        drives::open_folder(path)
    }

    fn watch_tree(
        &self,
        root: &Path,
        on_event: Box<dyn FnMut(TreeEvent) + Send>,
    ) -> Result<TreeWatch, String> {
        tree::watch(root, on_event)
    }

    fn in_use(&self, path: &Path) -> bool {
        procs::in_use(path)
    }

    fn disk_space(&self, path: &Path) -> Option<DiskSpace> {
        drives::disk_space(path)
    }

    fn volume_of(&self, path: &Path) -> Option<Volume> {
        drives::volume_of(path)
    }

    fn mounts_of(&self, id: &str) -> Vec<PathBuf> {
        drives::mounts_of(id)
    }

    /// A drive's place under `/Volumes` goes with it, and the next drive of
    /// that name gets the same one. So a root marked with a drive is there
    /// only on that drive, as on Linux (#275). The folder is not asked for
    /// its list, as it is there: that is what macOS asks a person's leave
    /// for, and this runs at launch.
    fn root_here(&self, path: &Path, volume: Option<&str>) -> bool {
        match volume.filter(|v| !v.is_empty()) {
            Some(id) => drives::volume_of(path).is_some_and(|v| v.id == id),
            None => path.is_dir(),
        }
    }

    /// By what the file is, and by its path once links are followed: two hard
    /// links are one file, and deleting one leaves the other. The path by its
    /// letters alone, since a stick gives it back as it was last asked for.
    fn same_file(&self, a: &Path, b: &Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        let what = |p: &Path| {
            let meta = p.metadata().ok()?;
            let real = p.canonicalize().ok()?;
            let real = crate::localimport::letters(&real.to_string_lossy());
            Some((meta.dev(), meta.ino(), real))
        };
        what(a).is_some_and(|a| Some(a) == what(b))
    }

    /// By what each folder on the way lists, for the same reason.
    fn as_spelled(&self, root: &Path, rel: &Path) -> bool {
        super::family::as_spelled(root, rel)
    }

    fn as_listed(&self, root: &Path, rel: &Path) -> PathBuf {
        tree::Listed::default().spell(root, rel.to_path_buf())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Started as Finder starts an app, with room for 256. In a program of
    /// its own, since the room is the whole program's.
    #[test]
    fn there_is_room_for_more_files_than_an_app_is_given() {
        const WANT: &str = "HP_WANT_ROOM";
        let room = || {
            // SAFETY: a struct of two numbers for the call to fill.
            unsafe {
                let mut room: libc::rlimit = std::mem::zeroed();
                assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut room), 0);
                room.rlim_cur
            }
        };
        if let Ok(want) = std::env::var(WANT) {
            MacPlatform.room_for_files();
            assert_eq!(room().to_string(), want);
            return;
        }
        let me = std::env::current_exe().unwrap();
        for (given, want) in [("256", "10240"), ("20000", "20000")] {
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", r#"ulimit -S -n "$1" && exec "$0" "$2""#])
                .arg(&me)
                .args([given, "there_is_room_for_more_files"])
                .env(WANT, want)
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(said.contains("1 passed"), "{given}: {said}");
        }
    }

    #[test]
    fn a_seek_loads_anew_from_macos_27s_webkit_on() {
        for (version, anew) in [
            ("20621.2.5", false),
            ("21624.5.1.11.3", false),
            ("22625.1.29.11.28", true),
            ("21625.2.8", true),
            ("22626.1.17", true),
            ("", false),
        ] {
            let e = engine_of(version);
            assert_eq!(e.anew_on_seek, anew, "{version}");
            assert!(e.anew_on_pause && e.slows_hidden && e.keys_to_page);
        }
        // And this machine's WebKit has a version that is read.
        let here = tauri::webview_version().unwrap();
        let major: u32 = here.split('.').next().unwrap().parse().unwrap();
        assert!(major % 1000 >= 600, "{here}");
    }

    #[test]
    fn the_top_left_is_the_top_left() {
        // A first display 900 points high.
        let f = to_appkit(0, 0, 275, 116, 900.0);
        assert_eq!((f.origin.x, f.origin.y), (0.0, 784.0));
        assert_eq!((f.size.width, f.size.height), (275.0, 116.0));
        // At its foot AppKit counts from nothing.
        assert_eq!(to_appkit(0, 784, 275, 116, 900.0).origin.y, 0.0);
    }

    #[test]
    fn a_frame_goes_there_and_back() {
        for (x, y) in [(120, 90), (-1700, 40), (60, -1100), (60, 1300)] {
            let f = to_appkit(x, y, 550, 290, 1050.0);
            assert_eq!(from_appkit(f, 1050.0), (x, y, 550, 290), "at {x},{y}");
        }
    }

    /// A test has no main loop, so one that waited would never end.
    #[test]
    fn no_window_is_never_waited_for() {
        let (p, none) = (MacPlatform, NativeWindow::NONE);
        assert!(!p.is_minimized(none));
        assert_eq!(p.placed(none), None);
        assert!(!p.place(none, 0, 0, 275, 116));
        assert!(!p.activate(none));
        p.raise_no_activate(none);
        p.set_topmost(none, true);
        p.restore_no_activate(none);
        p.show_minimized_no_activate(none);
    }

    #[test]
    fn only_a_chip_with_a_decoder_shows_av1() {
        assert!(no_picture_for(false).contains(&"av01"));
        assert!(!no_picture_for(true).iter().any(|c| c.starts_with("av")));
        for chip in [false, true] {
            assert!(no_picture_for(chip).contains(&"hev"));
            assert!(!no_picture_for(chip).contains(&"hvc"));
        }
        // The real call answers, whichever chip this is.
        assert_eq!(MacPlatform.cannot_show(), no_picture_for(decodes_av1()));
    }

    #[test]
    fn asleep_is_every_display_asleep() {
        assert!(all_asleep(Some(&[]), |_| false), "none to draw on");
        assert!(all_asleep(Some(&[1, 2]), |_| true));
        // A lid shut with another display on, say.
        assert!(!all_asleep(Some(&[1, 2]), |id| id == 1));
        assert!(!all_asleep(None, |_| true), "not known");
    }
}
