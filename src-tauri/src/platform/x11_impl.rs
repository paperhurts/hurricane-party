//! Linux, as an X11 client: under XWayland on a Wayland desktop (D181), or on
//! an X session. Measured on GNOME by the spike (`spike-linux.md`, D182).
//!
//! The window calls are X's; processes, folders and drives are Linux's own,
//! in `procs`, `tree` and `drives`. The companion's leave event is still the
//! stub's until the port reaches the companion.
//!
//! Xlib is loaded at run time through `x11-dl`, and each thread opens its own
//! connection: Xlib is not thread-safe without `XInitThreads`, and the window
//! engine calls in from command threads, as it does Win32 on Windows. GTK's
//! own connection is never touched, so none of this has to run on the main
//! thread, and D54's deadlock cannot happen here.

use super::stub::StubPlatform;
use super::{DiskSpace, NativeWindow, ProcessTree, TreeEvent, TreeWatch, Volume, WindowPlatform};
use std::ffi::{CStr, CString};
use std::os::raw::{c_long, c_uchar, c_ulong};
use std::ptr::{self, NonNull};
use std::sync::Mutex;
use x11_dl::xlib;

mod drives;
mod procs;
mod tree;

pub struct X11Platform;

/// The windows this process has floated (D196). Mutter raises a window on
/// every `_NET_WM_STATE_ABOVE` message, a removal too, without asking which
/// application has the focus; the ownership plan sinks every window outside
/// a shaded Main's group on every apply, so a window never floated is not
/// told to stop, or an apply made while another app is in front (the
/// launch's `confirm_layout`, a drag ended by its lost release) would lift
/// it over that app.
static FLOATED: Mutex<Vec<c_ulong>> = Mutex::new(Vec::new());

/// Whether to tell the window manager `on` for window `w`, given the windows
/// `floated` so far, which it keeps: a float always, so one the window
/// manager dropped comes back; a sink only for a window that was floated.
fn worth_saying(floated: &mut Vec<c_ulong>, w: c_ulong, on: bool) -> bool {
    let was = floated.contains(&w);
    if on {
        if !was {
            floated.push(w);
        }
        true
    } else {
        floated.retain(|f| *f != w);
        was
    }
}

/// Xlib and a display this thread opened. Closed with the thread: the ones
/// that settle the windows (D182) live a second or two, and each would leave
/// its connection open for good, out of the few hundred an X server takes.
struct Connection {
    x: xlib::Xlib,
    d: NonNull<xlib::Display>,
}

/// Held to open a display and to close one. Xlib keeps the process's
/// displays in one list, which before libX11 1.8 only `XInitThreads` guards.
static DISPLAYS: Mutex<()> = Mutex::new(());

impl Connection {
    /// The display of this name, or the one `DISPLAY` names. None when it
    /// cannot be opened: no X server, or one that has all the clients it takes.
    fn open(name: Option<&CStr>) -> Option<Connection> {
        let x = xlib::Xlib::open().ok()?;
        let _list = DISPLAYS.lock();
        let d = unsafe { (x.XOpenDisplay)(name.map_or(ptr::null(), CStr::as_ptr)) };
        // Made only once there is a display to close: dropping one takes the
        // lock held here, and this thread would wait for itself for good.
        let d = NonNull::new(d)?;
        Some(Connection { x, d })
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _list = DISPLAYS.lock();
        // Nothing of ours goes with it: the windows are GTK's. An X error it
        // brings in goes to GDK's handler, which lets another display's be.
        unsafe { (self.x.XCloseDisplay)(self.d.as_ptr()) };
    }
}

thread_local! {
    /// This thread's connection, opened on first use and kept for the life
    /// of the thread. None when there is no X server to talk to.
    static X: Option<Connection> = Connection::open(None);
}

/// None too as the thread ends, once its connection is closed, for a call
/// made from another thread-local's destructor.
fn with_x<R>(f: impl FnOnce(&xlib::Xlib, *mut xlib::Display) -> R) -> Option<R> {
    X.try_with(|c| c.as_ref().map(|c| f(&c.x, c.d.as_ptr())))
        .ok()?
}

fn atom(x: &xlib::Xlib, d: *mut xlib::Display, name: &str) -> c_ulong {
    let n = CString::new(name).unwrap();
    unsafe { (x.XInternAtom)(d, n.as_ptr(), 0) }
}

/// A window property as bytes, or None when the window does not have it.
fn property(
    x: &xlib::Xlib,
    d: *mut xlib::Display,
    w: c_ulong,
    name: &str,
    ty: c_ulong,
) -> Option<Vec<u8>> {
    let prop = atom(x, d, name);
    let (mut actual, mut format, mut n, mut after) = (0, 0, 0, 0);
    let mut data: *mut c_uchar = ptr::null_mut();
    let ok = unsafe {
        (x.XGetWindowProperty)(
            d,
            w,
            prop,
            0,
            1024,
            0,
            ty,
            &mut actual,
            &mut format,
            &mut n,
            &mut after,
            &mut data,
        )
    };
    if ok != 0 || data.is_null() || actual == 0 {
        return None;
    }
    // Format 32 comes back as C longs, whatever the size of a long.
    let unit = match format {
        8 => 1,
        16 => 2,
        _ => std::mem::size_of::<c_long>(),
    };
    let bytes = unsafe { std::slice::from_raw_parts(data, n as usize * unit).to_vec() };
    unsafe { (x.XFree)(data.cast()) };
    Some(bytes)
}

fn first_long(bytes: &[u8]) -> Option<c_long> {
    bytes
        .get(..std::mem::size_of::<c_long>())
        .map(|b| c_long::from_ne_bytes(b.try_into().unwrap()))
}

/// Ask the window manager for something about window `w`, as EWMH has it: a
/// client message to the root, with what is asked in `data`.
fn ask_wm(x: &xlib::Xlib, d: *mut xlib::Display, w: c_ulong, what: &str, data: [c_long; 4]) {
    unsafe {
        let root = (x.XDefaultRootWindow)(d);
        let mut ev: xlib::XEvent = std::mem::zeroed();
        ev.client_message.type_ = xlib::ClientMessage;
        ev.client_message.window = w;
        ev.client_message.message_type = atom(x, d, what);
        ev.client_message.format = 32;
        for (i, v) in data.into_iter().enumerate() {
            ev.client_message.data.set_long(i, v);
        }
        (x.XSendEvent)(
            d,
            root,
            0,
            xlib::SubstructureRedirectMask | xlib::SubstructureNotifyMask,
            &mut ev,
        );
        (x.XFlush)(d);
    }
}

/// The X window of this process titled `title`, searched from the root down.
///
/// This is `handle_of` without GTK, whose objects may only be touched on the
/// main thread, while the window engine asks from command threads. None for a
/// window GTK has not realized yet: a window that has never been shown has no
/// X window at all, which is also why D41's hidden roots do not exist here
/// (D182).
pub fn find_window(title: &str) -> Option<c_ulong> {
    let pid = std::process::id() as c_long;
    with_x(|x, d| {
        let utf8 = atom(x, d, "UTF8_STRING");
        let mut stack = vec![unsafe { (x.XDefaultRootWindow)(d) }];
        while let Some(w) = stack.pop() {
            if property(x, d, w, "_NET_WM_NAME", utf8).as_deref() == Some(title.as_bytes())
                && property(x, d, w, "_NET_WM_PID", xlib::XA_CARDINAL).and_then(|b| first_long(&b))
                    == Some(pid)
            {
                return Some(w);
            }
            let (mut r, mut p, mut kids, mut n) = (0, 0, ptr::null_mut(), 0);
            if unsafe { (x.XQueryTree)(d, w, &mut r, &mut p, &mut kids, &mut n) } != 0
                && !kids.is_null()
            {
                stack.extend_from_slice(unsafe { std::slice::from_raw_parts(kids, n as usize) });
                unsafe { (x.XFree)(kids.cast()) };
            }
        }
        None
    })
    .flatten()
}

impl WindowPlatform for X11Platform {
    fn assert_dpi_aware(&self) -> String {
        "n/a (X11: one scale for the whole screen)".to_string()
    }

    /// X11 has no owner the classic windows can use: the hidden roots are
    /// never realized, so there is nothing to own a group (D182). The group's
    /// z-order comes from `raise_no_activate` alone.
    fn owner_of(&self, _w: NativeWindow) -> NativeWindow {
        NativeWindow::NONE
    }

    fn set_owner(&self, _w: NativeWindow, _owner: NativeWindow) -> NativeWindow {
        NativeWindow::NONE
    }

    /// `XRaiseWindow`. Mutter honours it from the app that has the focus,
    /// which is the app the person just clicked, so raising each member on a
    /// click brings the whole group up together (D182).
    fn raise_no_activate(&self, w: NativeWindow) {
        if w.is_none() {
            return;
        }
        with_x(|x, d| unsafe {
            (x.XRaiseWindow)(d, w.0 as c_ulong);
            (x.XFlush)(d);
        });
    }

    /// Root coordinates in X's own pixels, which under XWayland are the
    /// physical pixels the bond math is in.
    fn cursor_pos(&self) -> (i32, i32) {
        with_x(|x, d| {
            let (mut root_ret, mut child) = (0, 0);
            let (mut rx, mut ry, mut wx, mut wy, mut mask) = (0, 0, 0, 0, 0);
            unsafe {
                let root = (x.XDefaultRootWindow)(d);
                (x.XQueryPointer)(
                    d,
                    root,
                    &mut root_ret,
                    &mut child,
                    &mut rx,
                    &mut ry,
                    &mut wx,
                    &mut wy,
                    &mut mask,
                );
            }
            (rx, ry)
        })
        .unwrap_or((0, 0))
    }

    /// D61 as EWMH has it: ask the window manager to add or remove
    /// `_NET_WM_STATE_ABOVE`, a client message to the root. A removal only
    /// for a window this process floated (D196, `FLOATED`).
    fn set_topmost(&self, w: NativeWindow, on: bool) {
        if w.is_none() || !worth_saying(&mut FLOATED.lock().unwrap(), w.0 as c_ulong, on) {
            return;
        }
        with_x(|x, d| {
            let above = atom(x, d, "_NET_WM_STATE_ABOVE") as c_long;
            // Source indication 1: a normal application.
            ask_wm(
                x,
                d,
                w.0 as c_ulong,
                "_NET_WM_STATE",
                [on as c_long, above, 0, 1],
            );
        });
    }

    /// `_NET_ACTIVE_WINDOW`: out of the taskbar, raised, and given the
    /// keyboard, by a window manager that will. With no time on it, which
    /// Mutter takes as now: the press was made in another process, and with
    /// the last one this process saw Mutter would only say that the window is
    /// ready. Any X program can ask this of any window, so asking it for one
    /// gives nothing away. True says it was asked.
    ///
    /// Asked once GTK has nothing else to do. tao's `show` and `unminimize`
    /// wait in a queue of GTK's, and the library they bring back is to come
    /// up before this window and not over it.
    fn activate(&self, w: NativeWindow) -> bool {
        if w.is_none() || with_x(|_, _| ()).is_none() {
            return false;
        }
        gtk::glib::idle_add_once(move || {
            with_x(|x, d| {
                // Source indication 1, as above; no time; no window of ours
                // named as the one in front.
                ask_wm(x, d, w.0 as c_ulong, "_NET_ACTIVE_WINDOW", [1, 0, 0, 0]);
            });
        });
        true
    }

    /// ICCCM: `WM_STATE` is IconicState (3). Not the map state: Mutter keeps
    /// a minimised X window mapped.
    fn is_minimized(&self, w: NativeWindow) -> bool {
        if w.is_none() {
            return false;
        }
        with_x(|x, d| {
            let ty = atom(x, d, "WM_STATE");
            property(x, d, w.0 as c_ulong, "WM_STATE", ty).and_then(|b| first_long(&b)) == Some(3)
        })
        .unwrap_or(false)
    }

    /// ICCCM: mapping an iconic window asks for NormalState.
    fn restore_no_activate(&self, w: NativeWindow) {
        if w.is_none() {
            return;
        }
        with_x(|x, d| unsafe {
            (x.XMapWindow)(d, w.0 as c_ulong);
            (x.XFlush)(d);
        });
    }

    /// GTK's own box. tao has started GTK by now; without a display to start
    /// it on there is nowhere to put one.
    fn message_box(&self, text: &str, wrong: bool) {
        use gtk::prelude::{DialogExt, GtkWindowExt};
        if gtk::init().is_err() {
            return;
        }
        let kind = if wrong {
            gtk::MessageType::Error
        } else {
            gtk::MessageType::Info
        };
        let d = gtk::MessageDialog::new(
            None::<&gtk::Window>,
            gtk::DialogFlags::empty(),
            kind,
            gtk::ButtonsType::Ok,
            text,
        );
        d.set_title("hurricane-party");
        d.run();
    }

    fn show_minimized_no_activate(&self, w: NativeWindow) {
        StubPlatform.show_minimized_no_activate(w)
    }

    /// X's own answer: a window GTK has shown is not placed until Mutter has
    /// mapped it, and until then tao reports the position it last asked for.
    fn placed(&self, w: NativeWindow) -> Option<(i32, i32, u32, u32)> {
        if w.is_none() {
            return None;
        }
        with_x(|x, d| unsafe {
            let mut attrs: xlib::XWindowAttributes = std::mem::zeroed();
            if (x.XGetWindowAttributes)(d, w.0 as c_ulong, &mut attrs) == 0
                || attrs.map_state != xlib::IsViewable
            {
                return None;
            }
            let (mut rx, mut ry, mut child) = (0, 0, 0);
            (x.XTranslateCoordinates)(
                d,
                w.0 as c_ulong,
                (x.XDefaultRootWindow)(d),
                0,
                0,
                &mut rx,
                &mut ry,
                &mut child,
            );
            Some((rx, ry, attrs.width as u32, attrs.height as u32))
        })
        .flatten()
    }

    /// Mutter keeps a client-placed window wholly inside the work area, one
    /// window at a time (D182).
    fn confines_to_work_area(&self) -> bool {
        true
    }

    /// Mutter will not minimise a window that skips the taskbar (D182).
    fn minimises_taskbarless(&self) -> bool {
        false
    }

    /// Mutter honours `XRaiseWindow` from the focused app over every other
    /// app's windows, and no hidden root ties a group together (D182), so a
    /// raise of another group lifts it over them too (D201).
    fn raises_over_other_apps(&self) -> bool {
        true
    }

    /// WebKitGTK's GStreamer cannot play from the asset protocol (D185).
    fn media_over_loopback(&self) -> bool {
        true
    }

    /// X has one scale for the whole screen (D182).
    fn one_scale(&self) -> bool {
        true
    }

    fn hold_tree(&self, pid: u32) -> Box<dyn ProcessTree> {
        Box::new(procs::Tree::new(pid))
    }

    fn spawn_quiet(
        &self,
        exe: &std::path::Path,
        args: &[&str],
    ) -> std::io::Result<std::process::Child> {
        StubPlatform.spawn_quiet(exe, args)
    }

    fn ask_companion_to_leave(&self) {
        StubPlatform.ask_companion_to_leave()
    }

    fn companion_is_running(&self) -> bool {
        StubPlatform.companion_is_running()
    }

    fn run_quiet(
        &self,
        exe: &std::path::Path,
        args: &[&std::ffi::OsStr],
    ) -> std::io::Result<std::process::Output> {
        StubPlatform.run_quiet(exe, args)
    }

    fn open_folder(&self, path: &std::path::Path) -> Result<(), String> {
        // The desktop's own "open", as Explorer's is on Windows: whatever
        // file manager the person has. Not waited on: xdg-open hands over
        // and returns, but a file manager it starts in its place does not.
        let mut child = std::process::Command::new("xdg-open")
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("couldn't run xdg-open: {e}"))?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }

    fn watch_tree(
        &self,
        root: &std::path::Path,
        on_event: Box<dyn FnMut(TreeEvent) + Send>,
    ) -> Result<TreeWatch, String> {
        tree::watch(root, on_event)
    }

    fn in_use(&self, path: &std::path::Path) -> bool {
        procs::in_use(path)
    }

    fn disk_space(&self, path: &std::path::Path) -> Option<DiskSpace> {
        drives::disk_space(path)
    }

    fn volume_of(&self, path: &std::path::Path) -> Option<Volume> {
        drives::volume_of(path)
    }

    fn mounts_of(&self, id: &str) -> Vec<std::path::PathBuf> {
        drives::mounts_of(id)
    }

    /// A mount point is a folder, and outlives its drive: left empty when a
    /// drive mounted by hand goes, or a dead mount whose every read fails
    /// (#275). So a root marked with a drive is there only where its folder
    /// can be read and is on that drive. Unmarked, it is its folder, as
    /// before; a network share has no id, so is never read here.
    fn root_here(&self, path: &std::path::Path, volume: Option<&str>) -> bool {
        if !path.is_dir() {
            return false;
        }
        let Some(id) = volume.filter(|v| !v.is_empty()) else {
            return true;
        };
        std::fs::read_dir(path).is_ok() && drives::volume_of(path).is_some_and(|v| v.id == id)
    }

    /// By what the file is and not by its path: a stick formatted for Windows
    /// takes `Song.mp3` and `song.mp3` for one file here too, and a path
    /// comes back in the capitals it was asked in.
    ///
    /// Two hard links are one file as well, and yet two: deleting one leaves
    /// the other. So a file with more than one name is the same only by one
    /// of them, in one folder. The folder is asked what it is too, since a
    /// drive bound to a second place has two paths for it.
    fn same_file(&self, a: &std::path::Path, b: &std::path::Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        let what = |p: &std::path::Path| p.metadata().ok().map(|m| (m.dev(), m.ino()));
        let Ok(meta) = a.metadata() else {
            return false;
        };
        if what(b) != Some((meta.dev(), meta.ino())) {
            return false;
        }
        if meta.is_dir() || meta.nlink() < 2 {
            return true;
        }
        let named = |p: &std::path::Path| {
            let real = p.canonicalize().ok()?;
            let name = real.file_name()?.to_string_lossy().to_lowercase();
            Some((name, what(real.parent()?)?))
        };
        named(a).is_some_and(|a| Some(a) == named(b))
    }

    /// By what each folder on the way lists, for the same reason.
    fn as_spelled(&self, root: &std::path::Path, rel: &std::path::Path) -> bool {
        let mut at = root.to_path_buf();
        rel.components().all(|part| {
            let listed = std::fs::read_dir(&at).is_ok_and(|names| {
                names
                    .flatten()
                    .any(|entry| entry.file_name() == part.as_os_str())
            });
            at.push(part);
            listed
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #275: a root marked with a drive is there only on that drive. The
    /// checkout is on a real drive with an id; the test folder is made in
    /// its build folder for that.
    #[test]
    fn a_root_is_there_only_on_the_drive_it_was_marked_with() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/hp-root-here");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = X11Platform;
        // Unmarked: its folder, as before.
        assert!(p.root_here(&dir, None));
        assert!(p.root_here(&dir, Some("")));
        // Marked with the drive it is on.
        if let Some(v) = drives::volume_of(&dir) {
            assert!(p.root_here(&dir, Some(&v.id)));
        }
        // Marked with another: an empty mount point left by the drive that
        // was there, or a folder of the same name on the system drive.
        assert!(!p.root_here(&dir, Some("0000-0000")));
        // Not there at all.
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!p.root_here(&dir, None));
    }

    /// D228: one file by another path is the same; one of its hard links is
    /// not, since deleting that leaves this.
    #[test]
    fn a_hard_link_is_a_file_of_its_own() {
        let dir = std::env::temp_dir().join("hp-x11-same-file");
        let _ = std::fs::remove_dir_all(&dir);
        for folder in ["A", "B"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let (a, b) = (dir.join("A/s.mp3"), dir.join("B/s.mp3"));
        std::fs::write(&a, b"x").unwrap();
        std::os::unix::fs::symlink(dir.join("A"), dir.join("Way")).unwrap();
        let way = dir.join("Way/s.mp3");
        let p = X11Platform;
        assert!(p.same_file(&a, &way), "one name");
        std::fs::hard_link(&a, &b).unwrap();
        std::fs::hard_link(&a, dir.join("A/other.mp3")).unwrap();
        assert!(p.same_file(&a, &way), "one of three names, by two paths");
        assert!(!p.same_file(&a, &b));
        assert!(!p.same_file(&a, &dir.join("A/other.mp3")));
        assert!(!p.same_file(&a, &dir.join("A/none.mp3")));
        assert!(p.same_file(&dir.join("A"), &dir.join("Way")), "a folder");
        assert!(!p.same_file(&dir.join("A"), &dir.join("B")));

        let spelled = |rel: &str| p.as_spelled(&dir, std::path::Path::new(rel));
        assert!(spelled("A/s.mp3"));
        assert!(!spelled("a/s.mp3"));
        assert!(!spelled("A/S.mp3"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_window_never_floated_is_not_told_to_sink() {
        // D196: on Mutter the removal would raise it over the focused app.
        let mut floated = Vec::new();
        assert!(!worth_saying(&mut floated, 7, false));
        assert!(worth_saying(&mut floated, 7, true));
        assert!(
            worth_saying(&mut floated, 7, true),
            "said again, so a float the window manager dropped comes back"
        );
        assert!(worth_saying(&mut floated, 7, false));
        assert!(!worth_saying(&mut floated, 7, false), "sunk already");
        assert!(floated.is_empty());
    }

    /// What `f` gives on a thread that has since ended. One that is stuck
    /// fails the test in ten seconds, where a join would wait for good.
    fn on_a_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || tx.send(f()).unwrap());
        let said = rx.recv_timeout(std::time::Duration::from_secs(10));
        let said = said.expect("the thread is stuck");
        thread.join().unwrap();
        said
    }

    /// A name with no `:` in it is no display's, so Xlib looks for no server
    /// and this is the same with an X server and without.
    #[test]
    fn a_display_that_cannot_be_opened_is_none() {
        assert!(on_a_thread(|| Connection::open(Some(c"nowhere")).is_none()));
    }

    /// Needs an X server; where there is none, as on CI, there is no
    /// connection to leave open.
    #[test]
    fn a_thread_that_ends_closes_its_connection() {
        let socket = on_a_thread(|| {
            with_x(|x, d| {
                let fd = unsafe { (x.XConnectionNumber)(d) };
                std::fs::read_link(format!("/proc/self/fd/{fd}")).unwrap()
            })
        });
        let open: Vec<_> = std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(|e| std::fs::read_link(e.ok()?.path()).ok())
            .collect();
        if let Some(socket) = socket {
            assert!(!open.contains(&socket), "{} is open", socket.display());
        }
    }
}
