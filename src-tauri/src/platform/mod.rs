//! The platform surface.
//!
//! D44 measured this in the v0.0 spike and it came back much smaller than
//! `windows.md` assumed: the whole of stages 0–5 needed **four** Win32 calls.
//! Stage 6 added a fifth and sixth for display-change recovery (D57). That is
//! the entire non-portable surface of the window engine, so it is a file, not a
//! subsystem.
//!
//! The project rule is that platform-specific calls go behind a trait rather
//! than scattering `#[cfg(windows)]` through the callers. The **only** `cfg` in
//! the window engine is the one below, choosing the implementation.
//!
//! All handles are `NativeWindow`, an opaque integer. On Windows it is an HWND;
//! nothing above this module is allowed to know that.
//!
//! The control API's transport (D9) is the other non-portable thing in the
//! app and lives in `pipe`, so the rule covers it too (#20).

pub mod pipe;

/// An opaque OS window handle. HWND on Windows.
///
/// Deliberately not `HWND`: a newtype over `isize` is what lets `bond.rs` and
/// the group logic above it stay cross-platform and unit-testable.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, PartialOrd, Ord)]
pub struct NativeWindow(pub isize);

impl NativeWindow {
    pub const NONE: NativeWindow = NativeWindow(0);

    pub fn is_none(self) -> bool {
        self.0 == 0
    }
}

/// What the primary button and the pointer did, where the platform tells of it
/// (D250). A place is in the engine's units, and is the event's own: by the
/// time anybody hears of an event, the pointer has moved on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pointer {
    Down(i32, i32),
    /// It moved with the button down. Where to is `cursor_pos`.
    Moved,
    Up(i32, i32),
}

/// What has become of a window, for the control pipe (D148).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OnScreen {
    Up,
    /// Off the screen and back with a restore.
    Minimised,
    /// Switched off (D109), or in the tray (D87). Nor is a window that cannot
    /// be asked on the screen.
    Off,
}

/// The whole non-portable surface of the window engine.
///
/// **D54 — never call any of these while holding the window-state lock.** A
/// cross-thread Win32 call on another thread's window sends a message and waits
/// for that thread's message pump; if the pump is blocked on the same lock, the
/// process deadlocks hard. Compute a plan under the lock, drop it, then call.
pub trait WindowPlatform: Send + Sync {
    /// D37: assert per-monitor-v2 DPI awareness. Returns the awareness level as
    /// a human-readable string for the log; **panics** if it is not v2.
    ///
    /// Not a diagnostic print. Tauri ships no `<dpiAware>` manifest element and
    /// tao reaches v2 through a four-rung fallback ladder where every rung below
    /// the top is a silent `let _ =`. A v1 or system-aware fallback still reads
    /// `scale_factor() == 1.5` on a single monitor while breaking every
    /// cross-monitor coordinate in the process.
    fn assert_dpi_aware(&self) -> String;

    /// The current owner of a window, or `NativeWindow::NONE`.
    fn owner_of(&self, w: NativeWindow) -> NativeWindow;

    /// Set the owner of a top-level window; `NativeWindow::NONE` clears it.
    /// Returns the previous owner.
    ///
    /// D41's hidden-root topology is built entirely out of this call. There is
    /// no Tauri API for it at runtime — `WebviewWindowBuilder::owner()` exists
    /// only at construction, and a bond group re-parents constantly.
    fn set_owner(&self, w: NativeWindow, owner: NativeWindow) -> NativeWindow;

    /// D42: force the pending ownership change to take effect now.
    ///
    /// Ownership applies lazily, on next activation, so after a re-parent the
    /// z-order is stale-but-plausible until the user clicks something. Not
    /// activating is the point: a bond break must never steal focus.
    fn raise_no_activate(&self, w: NativeWindow);

    /// The mouse cursor, in physical virtual-desktop coordinates.
    ///
    /// The drag loop asks the OS rather than converting the webview's
    /// `screenX`/`screenY`, which arrive in CSS pixels and would need a scale
    /// factor applied at exactly the boundary where mixing logical and physical
    /// produces bugs that only appear on a second monitor. Reading the cursor
    /// natively means the drag never converts anything.
    ///
    /// Unlike the calls above this takes no window handle, so it sends no
    /// message and cannot deadlock under D54.
    fn cursor_pos(&self) -> (i32, i32);

    /// D61: keep a window above every non-topmost window, without activating it.
    ///
    /// Applied to a whole bond group rather than one window: the classic three
    /// are owned by a hidden root and not by each other (D41), so topmost does
    /// not propagate along ownership the way a raise does. Lifting only the
    /// shaded Main window would leave its bonded neighbours behind other apps.
    /// Applied through the ownership plan on every apply, after the owners and
    /// before the raise, and again to a window shown again (D196).
    fn set_topmost(&self, w: NativeWindow, on: bool);

    /// D57: is this window minimized?
    ///
    /// Losing a display minimizes the group rather than relocating it. The
    /// window lands at `-32000,-32000` with `IsIconic = true` while
    /// `IsVisible` stays true, so visibility is not the signal — this is.
    fn is_minimized(&self, w: NativeWindow) -> bool;

    /// D57: un-minimize without taking focus, so a rescue after
    /// `WM_DISPLAYCHANGE` does not yank the user out of whatever they are doing.
    ///
    /// D59 is why this has to exist at all: `skipTaskbar` + undecorated +
    /// minimized is unrecoverable by the user, and the classic windows are
    /// undecorated by design, so the constraint is permanent.
    fn restore_no_activate(&self, w: NativeWindow);

    /// Show a window that was hidden and leave the keyboard where it is. False
    /// where the toolkit's own show is the one to use. A Mac's hands the
    /// window the keyboard, so the satellites that come back with Main (D86)
    /// would take it from there, and the last of them would have it.
    fn show_no_activate(&self, _w: NativeWindow) -> bool {
        false
    }

    /// D217: bring a window to the front with the keyboard, out of the taskbar
    /// if it is there, for a person who started the app again. False when the
    /// window system will not have it, and then the window is where it was:
    /// on Windows its taskbar button flashes instead, and that is the right
    /// answer, because any program can ask for this over the pipe. The
    /// toolkit's `set_focus` is not it: on Windows tao presses Alt when it is
    /// refused, to be let through all the same, and a minimised window is one
    /// it does nothing for. On the main thread.
    fn activate(&self, _w: NativeWindow) -> bool {
        false
    }

    /// D217: open the file a player keeps its lock on, making it if it is not
    /// there. Where the system can refuse it, it cannot be deleted or renamed
    /// while it is open: the next start would make another, and lock that.
    fn open_lock(&self, path: &std::path::Path) -> std::io::Result<std::fs::File> {
        lock_options().open(path)
    }

    /// D217: say something in a box of the system's own and wait for it to be
    /// closed, for when the app cannot start: there is no window of ours to
    /// say it in yet, and the dialog plugin's box is not one to wait for on
    /// the main thread, by its own account. On the main thread, before the
    /// event loop runs. `wrong`: something failed, and it is not only news.
    /// Where there is no box, the log has had it already.
    fn message_box(&self, _text: &str, _wrong: bool) {}

    /// Whether the system has one menu bar, the app's and not a window's: a
    /// Mac (D276). Elsewhere Tauri hangs a menu in every window, so none is
    /// made.
    fn menu_bar(&self) -> bool {
        false
    }

    /// Ask whatever has the keyboard to close as its own close button would,
    /// for a window that is not a page's: a Mac's About panel (D276).
    fn close_front(&self) {}

    /// Whether the keyboard is with a window of the app's that the system made
    /// and no page: that panel, or a file dialog (D276).
    fn panel_in_front(&self) -> bool {
        false
    }

    /// D257: a window is about to be minimised. With Stage Manager on, a Mac
    /// never calls it minimised, so there `is_minimized` has to know which
    /// one to look for.
    fn goes_down(&self, _w: NativeWindow) {}

    /// D148: what has become of a window. By the toolkit, for which a window
    /// that is minimised still counts as visible, and one closed while it was
    /// down does not. Takes the toolkit's window, since on X11 finding its
    /// handle is work. Not on the main thread, which it waits for.
    fn on_screen(&self, w: &tauri::WebviewWindow) -> OnScreen {
        match (w.is_visible(), w.is_minimized()) {
            (Ok(true), Ok(true)) => OnScreen::Minimised,
            (Ok(true), _) => OnScreen::Up,
            _ => OnScreen::Off,
        }
    }

    /// D273: in full screen on a desktop of its own, as a Mac does it, and so
    /// over none of the player's others. Not on the main thread either.
    fn own_desktop(&self, _w: &tauri::WebviewWindow) -> bool {
        false
    }

    /// D280: do something to a window that is not in full screen, now, or once
    /// it has left it: hidden in there, a Mac's leaves a black screen behind.
    /// Asked again meanwhile, the first stands.
    fn out_of_full_screen(&self, _w: &tauri::WebviewWindow, then: Box<dyn FnOnce() + Send>) {
        then();
    }

    /// Hear of what the toolkit passes over: a window on its way down, by its
    /// handle, and none for anything else that a window has left the screen
    /// by, or come back to it. A Mac's is told of neither the Dock nor Cmd+H.
    /// Called on the main thread, for as long as the app runs.
    fn follow_windows(&self, _heard: Box<dyn Fn(Option<NativeWindow>)>) {}

    /// #191: show a window that has never been shown, minimised and without
    /// focus: into the taskbar and nowhere else. A video that comes up in the
    /// queue while the person has the player minimised gets its window this
    /// way, so nothing pops up in front of what they are doing.
    fn show_minimized_no_activate(&self, w: NativeWindow);

    /// Where the window is on screen and how big, as the window system has it
    /// now, in physical pixels: `(x, y, w, h)`. None while it is not mapped.
    /// For waiting out a window manager that places a window of its own
    /// accord (D182); where the toolkit's own answer is already the truth,
    /// None, and the caller asks the toolkit.
    fn placed(&self, _w: NativeWindow) -> Option<(i32, i32, u32, u32)> {
        None
    }

    /// D188: the scale the window system draws this window at now, where each
    /// display has its own (Windows: the window's DPI over 96). None where one
    /// scale covers the desktop, and the engine's own answer is the truth.
    ///
    /// Windows, not the engine, decides which display a window belongs to:
    /// mostly the one holding most of it, the first display on a tie (D193,
    /// measured, not documented), and a window's owner can give it its own
    /// for a moment. So the engine asks. A read of the window's own state;
    /// sends no message.
    fn window_scale(&self, _w: NativeWindow) -> Option<f64> {
        None
    }

    /// D275: have the web view draw this window's page at the window's own
    /// scale (`window_scale`) and no larger. Windows has a text size for the
    /// whole desktop, 100 to 225 %, beside each display's scale, and WebView2
    /// draws a page at the two multiplied, its pictures and its measurements
    /// too, so a page made for its window's size does not fit in it. To be
    /// called again after the window's scale or the text size has changed.
    /// Nothing where the web view adds nothing to a window's scale.
    fn leave_text_size_out(&self, _w: &tauri::WebviewWindow) {}

    /// D275: call `changed` when the person sets another text size, for as
    /// long as the app runs and on a thread of the system's own.
    fn on_text_size(&self, _changed: Box<dyn Fn() + Send + Sync>) {}

    /// D188: put a window at `(x, y)` and make it `w x h`, in one call that
    /// returns when the window is there. A change of scale the move causes
    /// may land after it returns (D191), so `window_scale` straight after is
    /// a hint, not the answer. False where there is no such call; the caller
    /// then uses the toolkit's setters. Called on the UI thread, which owns
    /// the windows (D191); D54 applies all the same. On a Mac it may be called
    /// from another thread, and then waits for the UI thread.
    fn place(&self, _w: NativeWindow, _x: i32, _y: i32, _cx: i32, _cy: i32) -> bool {
        false
    }

    /// D192: deliver a change of scale the window system has waiting for this
    /// window now, rather than whenever the UI thread next pumps messages.
    /// On the UI thread only: at launch, and when a window's owner is set
    /// (D193). Nothing where there is nothing to deliver.
    fn pump(&self, _w: NativeWindow) {}

    /// D182: does the window manager keep every window it places wholly
    /// inside the work area? Mutter does, one window at a time, so a group
    /// pushed past an edge would shear; the engine clamps the whole group
    /// first instead. Windows lets a window hang off a display (D88).
    fn confines_to_work_area(&self) -> bool {
        false
    }

    /// D182: can a window that skips the taskbar be minimised? Mutter
    /// refuses, and on a Mac each window minimised takes a place of its own in
    /// the Dock, so there Main's minimise hides its satellites instead (D86).
    fn minimises_taskbarless(&self) -> bool {
        true
    }

    /// D201: does raising a window from the focused app lift it over other
    /// applications' windows? Then only the group the person touched is
    /// raised, since lifting the others would bring a window they had put
    /// apart from it up over whatever they were working in. Windows keeps
    /// each group under its own hidden root (D41) and raises every window to
    /// force the order D42 asks for, and a group apart stays behind another
    /// app there (#257's hand test).
    fn raises_over_other_apps(&self) -> bool {
        false
    }

    /// D185: must the player's media come over loopback HTTP rather than the
    /// asset protocol? WebKitGTK plays through GStreamer, which cannot fetch
    /// from a custom scheme. On a Mac tauri's scheme answers with at most 1 MB
    /// at a time, and a long video fails on it. WebView2 plays from it.
    fn media_over_loopback(&self) -> bool {
        false
    }

    /// D258: what this system's web view leaves to the pages that play.
    fn engine(&self) -> Engine {
        Engine::default()
    }

    /// D182: is there one scale for the whole desktop? X has one, so a
    /// display coming or going can change the scale of every window at once,
    /// and the toolkit follows it without resizing anything; the engine
    /// re-derives the layout. Windows scales per display, and rescales a
    /// window itself as it crosses (D52).
    fn one_scale(&self) -> bool {
        false
    }

    /// D247: does the engine count in points? A Mac has one space over every
    /// display, in points, whatever each one's scale. The toolkit answers in
    /// pixels at the scale of the display a thing is on, so two displays at
    /// different scales overlap in its numbers. So there a display is read
    /// back into points, all of them at scale 1, and windows are only placed
    /// with `place`.
    fn counts_in_points(&self) -> bool {
        false
    }

    /// D250: hear of the primary button and the pointer from the system
    /// itself, wherever in the app's windows they are, until the app ends.
    /// `heard` is called on the main thread, before the page has the event.
    /// True where it is, and then the engine moves a gesture on by it and not
    /// by the page's moves, which WebKit hands over late. The page still
    /// begins the gesture and ends it. Asked once, on the main thread.
    fn follow_pointer(&self, _heard: Box<dyn Fn(Pointer)>) -> bool {
        false
    }

    /// D41: do hidden roots own the groups? Where a window cannot be given an
    /// owner, three webviews with nothing to do are not built. X11 has them
    /// and does without (D182).
    fn hidden_roots(&self) -> bool {
        true
    }

    /// Does the system call a minimised window not visible? A Mac does, for
    /// one in the Dock, and not for one in Stage Manager's strip (D257). Then
    /// one that is not visible may be one a person minimised, and not one
    /// they switched off (D109).
    fn hides_minimised(&self) -> bool {
        false
    }

    /// D246: does the room on a display change with no display having changed?
    /// A Mac's Dock grows with what is in it, a minimised window included. So
    /// there that alone rescues nobody.
    fn work_area_moves(&self) -> bool {
        false
    }

    /// D248: is every display asleep? A Mac has none to list then, or lists
    /// what it has otherwise, and neither is a display lost. Any thread.
    fn displays_asleep(&self) -> bool {
        false
    }

    /// D246: can a page never begin to load, and its window stay blank? On
    /// macOS 15, when several are asked for at once.
    fn pages_can_hang(&self) -> bool {
        false
    }

    /// End the process of a page that never began, so that it can be asked for
    /// again: WebKit does not start one that is stuck by itself.
    fn end_page(&self, _w: &tauri::WebviewWindow) {}

    /// D219: the address the webview is given for the app's own pages.
    /// WebView2 has no schemes of an app's own, so there Tauri answers for a
    /// host that exists nowhere; elsewhere it has a scheme.
    fn own_pages(&self) -> &'static str {
        "tauri://localhost"
    }

    /// D117, D221: hold a program the app has just started, so that it
    /// **and every process it starts** can be ended together.
    ///
    /// The one call here that is not about a window, and it is here for the
    /// same reason the others are: the portable answer is wrong on Windows.
    /// The bundled yt-dlp is a PyInstaller one-file build, so the process the
    /// app spawns is a bootloader whose child does the downloading.
    /// `CommandChild::kill` ends the bootloader and orphans the child, which
    /// keeps writing the `.part` file — and a Resume then starts a second
    /// writer on the same file. Measured on the real binary before this
    /// existed: Pause ended one of the two processes and not the other.
    ///
    /// Asked at once after the start, by a caller that keeps its own handle
    /// to the child for as long as it keeps the answer.
    fn hold_tree(&self, pid: u32) -> Box<dyn ProcessTree>;

    /// Where yt-dlp is, on a system whose build of it is a folder and not the
    /// one file that `externalBin` puts beside the player: a Mac (D262).
    fn ytdlp(&self) -> Option<std::path::PathBuf> {
        None
    }

    /// The folder of the companion's program in a shipped player, whose own
    /// program is in `beside`: the same one. In a Mac's app it has a place of
    /// its own, or macOS takes the one for the other (D286).
    fn companion_folder(&self, beside: &std::path::Path) -> std::path::PathBuf {
        beside.into()
    }

    /// The folder the shipped companions' packs are in, by the same measure.
    /// A Mac's app keeps what is not a program apart from what is.
    fn packs_folder(&self, beside: &std::path::Path) -> std::path::PathBuf {
        beside.into()
    }

    /// The video codecs this computer has no picture for, by the beginnings
    /// of the names yt-dlp's formats give them, so that another is asked for
    /// where a site has one (D263). None on Windows and Linux, whose engines
    /// have their decoders with them or beside them (D239).
    fn cannot_show(&self) -> &'static [&'static str] {
        &[]
    }

    /// Keep an idle computer from going to sleep for as long as the answer is
    /// held (D264). The screen may still go dark. `None` where nothing is
    /// held: Windows and Linux are left to the person's own settings.
    fn keep_awake(&self, _why: &str) -> Option<Box<dyn Send + Sync>> {
        None
    }

    /// Take no notice of being told to hang up where a Mac may say so by
    /// mistake (D264), and nor do the programs started from here on. Before
    /// the first of them. Nothing on Windows, which has no such signal, nor
    /// on Linux.
    fn never_hang_up(&self) {}

    /// See to it that this program may have enough files open at once, before
    /// the library is watched. A Mac gives an app 256 unless it asks for more,
    /// and a watch there takes one for each folder on the way to the root
    /// (D272). Nothing on Windows or Linux, where a watch takes one.
    fn room_for_files(&self) {}

    /// Start a program of our own with no console window and nothing on its
    /// standard streams (#192, D157: Cap'n Capy). Here for the reason
    /// `hold_tree` is: without the flag, a console program started from a GUI
    /// app flashes a console window up, and the flag is Windows-only.
    fn spawn_quiet(
        &self,
        exe: &std::path::Path,
        args: &[&str],
    ) -> std::io::Result<std::process::Child>;

    /// Ask any running desktop companion to leave (#192, D161), whoever
    /// started it: set the named event it watches
    /// (`hp_control::COMPANION_LEAVE_EVENT`), or on Linux and a Mac write to the socket
    /// it listens on under that name (D241). When none is running there is
    /// nothing to set, and nothing to do.
    fn ask_companion_to_leave(&self);

    /// Whether any companion is running: its leave event exists, or its
    /// socket answers, while one does (D161). Switching companions waits on this, since only one may
    /// run and a new one would otherwise meet the old and leave (D162).
    fn companion_is_running(&self) -> bool;

    /// Run a program of our own to completion with no console window and
    /// its output captured: the companion's `--check` of a pack (D162).
    fn run_quiet(
        &self,
        exe: &std::path::Path,
        args: &[&std::ffi::OsStr],
    ) -> std::io::Result<std::process::Output>;

    /// D231: the system's media controls for this app, in the name of `w`,
    /// with `pressed` called for each key, on any thread. `None` where the
    /// engine keeps them, as WebKit does on Linux and on a Mac, where the page
    /// passes them on (`Engine::keys_to_page`). On the main thread.
    fn take_media_controls(
        &self,
        _w: NativeWindow,
        _pressed: Box<dyn Fn(MediaKey) + Send + Sync>,
    ) -> Option<Box<dyn MediaControls>> {
        None
    }

    /// D232: which program the engine behind this window is, by its number,
    /// told to `found` where the system lists the app's sound under the
    /// engine's name. Never told on Linux.
    fn engine_process(&self, _w: &tauri::WebviewWindow, _found: Box<dyn FnOnce(u32) + Send>) {}

    /// D232: give the engine's sound this name in the system's volume list,
    /// and the app's icon. Whether there was a sound, and it has the name
    /// now. Asks the system about every sound there is: not on the main
    /// thread.
    fn name_sound(&self, _engine: u32, _name: &str) -> bool {
        true
    }

    /// Open a folder in the OS file manager (#155). Not about a window
    /// either, and here for the same reason as `hold_tree`: there is no
    /// portable call, and the shell's own "open" is the one that gets a path
    /// with spaces or commas right, where handing it to `explorer.exe` on a
    /// command line does not. The caller decides which folder; nothing from
    /// the webview reaches this as a path.
    fn open_folder(&self, path: &std::path::Path) -> Result<(), String>;

    /// Watch a folder and everything under it (#111, D137), calling
    /// `on_event` from a thread of the watch's own. Not about a window
    /// either: the portable crates for this are a dependency the app does
    /// not need, and on Windows a watch has one duty they skip, letting go of
    /// the drive when a person ejects it.
    ///
    /// `on_event` must not block. The watch cannot read the next change
    /// while it runs, and dropping the watch waits for its thread.
    fn watch_tree(
        &self,
        root: &std::path::Path,
        on_event: Box<dyn FnMut(TreeEvent) + Send>,
    ) -> Result<TreeWatch, String>;

    /// Whether another program has this file open (#111). A file still being
    /// copied in is not read: its tags and its length are not there yet.
    fn in_use(&self, path: &std::path::Path) -> bool;

    /// The space on the drive a folder is on (#162, D138): what this process
    /// may still write there, and the drive's size, in bytes. `None` when the
    /// folder is not there, which is an unplugged drive, not a full one.
    fn disk_space(&self, path: &std::path::Path) -> Option<DiskSpace>;

    /// The drive a folder is on, and where that drive is mounted (D28,
    /// D143). `None` when the folder is not there. The id is the volume's
    /// serial number, or its UUID on Linux and a Mac, which travels with a
    /// flash drive from one letter to the next, so a root can be found again when its drive comes back
    /// somewhere else.
    fn volume_of(&self, path: &std::path::Path) -> Option<Volume>;

    /// Where a drive with this id is mounted now: every local drive letter
    /// whose volume carries it. Empty when it is not plugged in. Network
    /// and optical drives are not asked, since asking a mapped drive whose
    /// server has gone can take a long time and a disc is not a root.
    fn mounts_of(&self, id: &str) -> Vec<std::path::PathBuf>;

    /// #275: is a root's folder there, on the drive it was marked with
    /// (`volume`, the id `volume_of` gave)? Where a drive's folder goes with
    /// the drive (a Windows drive letter), the folder being there is enough.
    fn root_here(&self, path: &std::path::Path, volume: Option<&str>) -> bool {
        let _ = volume;
        path.is_dir()
    }

    /// Do these two paths lead to one file, or one folder, there now (D228)?
    /// In other capitals, through a link, or by a mapped drive's letter and
    /// its server's name. Where the system gives a path back as the disk
    /// spells it, that answer is compared. It asks the disk, twice.
    fn same_file(&self, a: &std::path::Path, b: &std::path::Path) -> bool {
        match (a.canonicalize(), b.canonicalize()) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        }
    }

    /// Does the disk spell a file's path under `root` as it is written here
    /// (D228)? A walk has every name from the disk. A path the watch was told
    /// of can be the name a file had before it was renamed, which still opens
    /// it where a disk takes two names that differ in capitals for one.
    fn as_spelled(&self, root: &std::path::Path, rel: &std::path::Path) -> bool {
        root.join(rel)
            .canonicalize()
            .is_ok_and(|real| real.ends_with(rel))
    }

    /// `rel`, a file's path under `root`, in the names the folders on the way
    /// list, which are the ones a scan has. The same path, but on a Mac: a
    /// stick there lists an accented name in other letters than it was
    /// written in (D272). It asks the disk.
    fn as_listed(&self, root: &std::path::Path, rel: &std::path::Path) -> std::path::PathBuf {
        let _ = root;
        rel.to_path_buf()
    }
}

/// What a web view leaves to the pages that play, as they are told it
/// (`webview::engine`, D258). Nothing, where the engine does it all.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Engine {
    /// The timers of a page nobody can see run about once a second. A
    /// Worker's do not.
    pub slows_hidden: bool,
    /// A track that goes on after a pause has lost its place, unless its file
    /// was loaded anew at the pause.
    pub anew_on_pause: bool,
    /// The same after a seek.
    pub anew_on_seek: bool,
    /// What was played and paused while nobody could see its page starts by
    /// itself when the page is seen again.
    pub starts_when_shown: bool,
    /// The media keys and the system's own controls are the page's to hear
    /// and to fill in.
    pub keys_to_page: bool,
    /// A video it has no decoder for can open without an error, and then
    /// never show a picture.
    pub blind_without_error: bool,
}

/// A key of the system's media controls (D231).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaKey {
    Play,
    Pause,
    Stop,
    Next,
    Previous,
}

/// What the system's media controls say is on (D231).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct NowPlaying {
    pub playing: bool,
    pub title: String,
    pub artist: String,
}

/// The system's media controls, taken for this app until it ends (D231).
pub trait MediaControls: Send + Sync {
    /// Show this, or with `None` leave them, and the keys, to others. May
    /// wait on the system: not on the main thread.
    fn show(&self, now: Option<&NowPlaying>);
}

/// How the lock file is opened everywhere (D217): made once, never emptied.
fn lock_options() -> std::fs::OpenOptions {
    let mut o = std::fs::OpenOptions::new();
    o.read(true).write(true).create(true).truncate(false);
    o
}

/// A drive, by the id that follows it between letters (D143).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    pub id: String,
    /// Where it is mounted: `E:\`, or the folder a volume is mounted in.
    pub mount: std::path::PathBuf,
}

/// A drive's room, in bytes (#162).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct DiskSpace {
    /// What this process may still write. Quotas count, so this is the
    /// figure that fills up, not the drive's raw free space.
    pub free: u64,
    pub total: u64,
}

/// What a watched folder says happened (#111).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeEvent {
    /// Something at this path changed: added, removed, renamed to or from,
    /// written. Relative to the watched folder. What it is now is the
    /// caller's to look at; the event says only where.
    Changed(std::path::PathBuf),
    /// More changed than the platform could list: look at the whole folder.
    Overflow,
    /// The OS asked for the drive (an eject), and the watch let go of it so
    /// the eject is not refused on the app's account. The watch has ended.
    Released,
    /// The watch stopped on its own: the folder went away, or reading it
    /// failed.
    Ended,
}

/// A program the app started and every process that program starts (D117,
/// D221), held from the moment it was started.
///
/// On Windows, letting go of this ends whatever is left of it, so that no
/// download outlives the app however the app ends. So it is kept for as long
/// as the program is wanted, also where nothing will ever ask for its end.
#[must_use = "on Windows the program is ended when this is dropped"]
pub trait ProcessTree: Send {
    /// End all of it now. A program that has already gone is no error.
    fn end(&self);
}

/// A running watch. Dropping it stops the watch, and returns once it has.
pub struct TreeWatch {
    _guard: Box<dyn Send>,
}

impl TreeWatch {
    pub fn new(guard: Box<dyn Send>) -> TreeWatch {
        TreeWatch { _guard: guard }
    }
}

/// The native handle behind a Tauri window.
///
/// Kept here rather than in the window manager so that `wm.rs` — which is
/// otherwise pure logic over `NativeWindow` — needs no `cfg` of its own.
/// `HWND`'s single field is a raw pointer in every version of the `windows`
/// crate, so this does not care whether Tauri's copy matches ours.
#[cfg(windows)]
pub fn handle_of(w: &tauri::WebviewWindow) -> NativeWindow {
    match w.hwnd() {
        Ok(h) => NativeWindow(h.0 as isize),
        Err(_) => NativeWindow::NONE,
    }
}

/// On X11 the window's own X id, found by its title (D182). NONE for a window
/// GTK has not realized, which is every window that has never been shown.
#[cfg(target_os = "linux")]
pub fn handle_of(w: &tauri::WebviewWindow) -> NativeWindow {
    w.title()
        .ok()
        .and_then(|t| x11_impl::find_window(&t))
        .map(|x| NativeWindow(x as isize))
        .unwrap_or(NativeWindow::NONE)
}

/// The NSWindow, which is there from the moment the window is built. Off the
/// main thread this waits for it, as every getter of Tauri's does, so not
/// with a lock held (D54).
#[cfg(target_os = "macos")]
pub fn handle_of(w: &tauri::WebviewWindow) -> NativeWindow {
    mac_impl::handle_of(w)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub fn handle_of(_w: &tauri::WebviewWindow) -> NativeWindow {
    NativeWindow::NONE
}

/// GTK3 holds a non-resizable window to at least 200 px tall unless the
/// window itself asks for its size (D182). The classic windows stay
/// non-resizable on Linux too: there tauri-runtime-wry starts a native resize
/// from any press within 5 px of a resizable undecorated window's edge, which
/// is the seam (D43). So every size the app sets is also asked for here,
/// before the resize, on the main thread GTK needs.
#[cfg(target_os = "linux")]
pub fn hold_size(w: &tauri::WebviewWindow, width: u32, height: u32) {
    use gtk::prelude::WidgetExt;
    let scale = w.scale_factor().unwrap_or(1.0);
    let logical = |px: u32| (px as f64 / scale).round() as i32;
    let (lw, lh) = (logical(width), logical(height));
    let win = w.clone();
    let _ = w.run_on_main_thread(move || {
        if let Ok(g) = win.gtk_window() {
            g.set_size_request(lw, lh);
        }
    });
}

#[cfg(not(target_os = "linux"))]
pub fn hold_size(_w: &tauri::WebviewWindow, _width: u32, _height: u32) {}

/// D202: on X11 a window both moved and resized by one push is asked for the
/// whole rect once more, in one request, once the main loop is idle: after
/// tao's move and resize and GTK's layout pass, and on GTK's own connection,
/// so it reaches X after them. tao's move goes out at the old size, and
/// Mutter confines each request on its own (D182), so a playlist moved down
/// as it shrank was clamped up over the EQ and the resize after kept it
/// there. `gdk_window_move_resize` is one request, judged where it lands.
///
/// `now` gives the rect (x, y, width, height) when the request is made, not
/// when it is asked for: a later push goes out ahead of the idle loop, and a
/// rect kept from before it would put the window back.
#[cfg(target_os = "linux")]
pub fn settle(
    w: &tauri::WebviewWindow,
    now: impl FnOnce() -> Option<(i32, i32, u32, u32)> + Send + 'static,
) {
    use gtk::prelude::WidgetExt;
    let win = w.clone();
    let _ = w.run_on_main_thread(move || {
        gtk::glib::idle_add_local_once(move || {
            let Some((x, y, width, height)) = now() else {
                return;
            };
            let scale = win.scale_factor().unwrap_or(1.0);
            let logical = |px: f64| (px / scale).round() as i32;
            if let Some(g) = win.gtk_window().ok().and_then(|g| g.window()) {
                g.move_resize(
                    logical(x as f64),
                    logical(y as f64),
                    logical(width as f64),
                    logical(height as f64),
                );
            }
        });
    });
}

#[cfg(not(target_os = "linux"))]
pub fn settle(
    _w: &tauri::WebviewWindow,
    _now: impl FnOnce() -> Option<(i32, i32, u32, u32)> + Send + 'static,
) {
}

/// A classic window's own rect, in physical pixels: where `set_position` puts
/// it and what `set_size` makes it.
///
/// On X11 tao's outer geometry adds the window manager's `_NET_FRAME_EXTENTS`,
/// which a window manager may claim even for an undecorated window (WSLg's
/// Weston claims 38/38/59/38), so the position set would never read back; the
/// window's own rect is the inner one. And X keeps no geometry for a window
/// that is not mapped (GTK reports tao's default 800x600 at 0,0 for one), so a
/// hidden window has no answer yet: None. On Windows an undecorated window's
/// outer rect is its own, and a hidden window has its real rect. So on a Mac,
/// in points (D247).
#[cfg(target_os = "linux")]
pub fn rect_of(
    w: &tauri::WebviewWindow,
) -> Option<(tauri::PhysicalPosition<i32>, tauri::PhysicalSize<u32>)> {
    if !w.is_visible().ok()? {
        return None;
    }
    Some((w.inner_position().ok()?, w.inner_size().ok()?))
}

#[cfg(not(target_os = "linux"))]
pub fn rect_of(
    w: &tauri::WebviewWindow,
) -> Option<(tauri::PhysicalPosition<i32>, tauri::PhysicalSize<u32>)> {
    outer_rect_of(w)
}

/// Any window's rect with its title bar, in the units the engine counts in
/// (D247): what the pipe says of the library beside the classic windows.
#[cfg(not(target_os = "macos"))]
pub fn outer_rect_of(
    w: &tauri::WebviewWindow,
) -> Option<(tauri::PhysicalPosition<i32>, tauri::PhysicalSize<u32>)> {
    Some((w.outer_position().ok()?, w.outer_size().ok()?))
}

#[cfg(target_os = "macos")]
pub fn outer_rect_of(
    w: &tauri::WebviewWindow,
) -> Option<(tauri::PhysicalPosition<i32>, tauri::PhysicalSize<u32>)> {
    let (x, y, width, height) = mac_impl::frame_of(w)?;
    Some((
        tauri::PhysicalPosition::new(x, y),
        tauri::PhysicalSize::new(width, height),
    ))
}

/// Whether the person has started the app again while it runs, by the system's
/// own word: a click on its icon in a Mac's Dock, which starts no second copy
/// (D217).
#[cfg(target_os = "macos")]
pub fn opened_again(event: &tauri::RunEvent) -> bool {
    matches!(event, tauri::RunEvent::Reopen { .. })
}

#[cfg(not(target_os = "macos"))]
pub fn opened_again(_event: &tauri::RunEvent) -> bool {
    false
}

#[cfg(windows)]
mod windows_impl;

#[cfg(not(windows))]
mod stub;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod companion;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod family;

#[cfg(target_os = "linux")]
mod x11_impl;

#[cfg(target_os = "macos")]
mod mac_impl;

/// The one place the platform is chosen.
#[cfg(windows)]
pub fn platform() -> &'static dyn WindowPlatform {
    &windows_impl::Win32Platform
}

#[cfg(target_os = "linux")]
pub fn platform() -> &'static dyn WindowPlatform {
    &x11_impl::X11Platform
}

#[cfg(target_os = "macos")]
pub fn platform() -> &'static dyn WindowPlatform {
    &mac_impl::MacPlatform
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub fn platform() -> &'static dyn WindowPlatform {
    &stub::StubPlatform
}

/// A link to a folder, made as anybody can make one (D227): a junction on
/// Windows, which takes no rights, and a symlink anywhere else.
#[cfg(all(test, windows))]
pub fn link_folder(to: &std::path::Path, at: &std::path::Path) {
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([at, to])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
}

#[cfg(all(test, not(windows)))]
pub fn link_folder(to: &std::path::Path, at: &std::path::Path) {
    std::os::unix::fs::symlink(to, at).unwrap();
}

/// What a Mac is asked and the others are not (D247 to D250). Windows and
/// Linux answer by the defaults, so a default moved here would move them.
#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    #[test]
    fn a_macs_questions_are_answered_as_before() {
        let p = super::platform();
        assert!(!p.menu_bar());
        assert!(!p.panel_in_front());
        assert!(!p.counts_in_points());
        assert!(!p.follow_pointer(Box::new(|_| {})));
        assert!(p.hidden_roots());
        assert!(!p.hides_minimised());
        assert!(!p.work_area_moves());
        assert!(!p.displays_asleep());
        assert!(!p.show_no_activate(super::NativeWindow::NONE));
        assert!(!p.pages_can_hang());
        p.follow_windows(Box::new(|_| unreachable!()));
        assert_eq!(p.ytdlp(), None);
        assert!(p.cannot_show().is_empty());
        assert!(p.keep_awake("a test").is_none());
    }
}
