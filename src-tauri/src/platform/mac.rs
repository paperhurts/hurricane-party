//! docs/spike-macos.md: what a stage needs in order to be measured on a Mac,
//! and nothing more. On `spike/macos`, which is not merged.

use std::ffi::{c_void, OsStr};
use std::path::{Path, PathBuf};
use std::process::{Child, Output};

use dispatch2::DispatchQueue;
use objc2::{msg_send, runtime::AnyObject};
use objc2_foundation::{NSPoint, NSRect, NSSize};

use super::stub::StubPlatform;
use super::{DiskSpace, NativeWindow, ProcessTree, TreeEvent, TreeWatch, Volume, WindowPlatform};

#[repr(C)]
#[derive(Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventCreate(source: *const c_void) -> *const c_void;
    fn CGEventGetLocation(event: *const c_void) -> Point;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> NSRect;
    fn CGDisplayCopyDisplayMode(display: u32) -> *const c_void;
    fn CGDisplayModeGetWidth(mode: *const c_void) -> usize;
    fn CGDisplayModeGetPixelWidth(mode: *const c_void) -> usize;
    fn CGDisplayModeRelease(mode: *const c_void);
}

extern "C" {
    fn pthread_main_np() -> i32;
}

/// Whether the engine counts in points: one space over every display,
/// whatever each one's scale. tao's pixels are a window's points times the
/// scale of the display it is on, so two displays at different scales overlap.
/// `HP_SPIKE_TAO` keeps tao's, to measure the one against the other.
pub fn points() -> bool {
    static POINTS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *POINTS.get_or_init(|| std::env::var_os("HP_SPIKE_TAO").is_none())
}

/// AppKit counts up from the bottom of the first display, the engine down
/// from its top.
fn first_height() -> f64 {
    unsafe { CGDisplayBounds(CGMainDisplayID()) }.size.height
}

/// A window's rect in points from the top left of the first display.
pub fn frame_of(w: NativeWindow) -> Option<(i32, i32, u32, u32)> {
    if w.is_none() {
        return None;
    }
    let f: NSRect = unsafe { msg_send![&*(w.0 as *const AnyObject), frame] };
    Some((
        f.origin.x.round() as i32,
        (first_height() - f.origin.y - f.size.height).round() as i32,
        f.size.width.round() as u32,
        f.size.height.round() as u32,
    ))
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(thing: *const c_void);
}

/// How many pixels the first display draws for a point.
fn main_scale() -> f64 {
    unsafe {
        let mode = CGDisplayCopyDisplayMode(CGMainDisplayID());
        if mode.is_null() {
            return 1.0;
        }
        let (points, pixels) = (
            CGDisplayModeGetWidth(mode),
            CGDisplayModeGetPixelWidth(mode),
        );
        CGDisplayModeRelease(mode);
        if points == 0 {
            1.0
        } else {
            pixels as f64 / points as f64
        }
    }
}

/// The pointer, in the pixels the window engine counts in: Core Graphics has
/// it in points from the top left of the first display, needs no permission
/// for it, and answers on any thread.
pub fn cursor_pos() -> (i32, i32) {
    let at = unsafe {
        let event = CGEventCreate(std::ptr::null());
        if event.is_null() {
            return (0, 0);
        }
        let at = CGEventGetLocation(event);
        CFRelease(event);
        at
    };
    let scale = if points() { 1.0 } else { main_scale() };
    ((at.x * scale).round() as i32, (at.y * scale).round() as i32)
}

/// The spike's platform: the few calls a stage needs, and the stub's answer
/// for everything else.
pub struct MacPlatform;

const REST: StubPlatform = StubPlatform;

/// Does something to a window on the main thread, where AppKit wants it, and
/// after whatever tao has queued there already: it queues each move and each
/// resize the same way. The classic windows live as long as the app does.
fn on_main(w: NativeWindow, f: impl FnOnce(&AnyObject) + Send + 'static) {
    if w.is_none() {
        return;
    }
    DispatchQueue::main().exec_async(move || f(unsafe { &*(w.0 as *const AnyObject) }));
}

impl WindowPlatform for MacPlatform {
    fn assert_dpi_aware(&self) -> String {
        format!("macOS draws {} pixels to a point", main_scale())
    }
    fn owner_of(&self, w: NativeWindow) -> NativeWindow {
        REST.owner_of(w)
    }
    fn set_owner(&self, w: NativeWindow, owner: NativeWindow) -> NativeWindow {
        REST.set_owner(w, owner)
    }
    fn raise_no_activate(&self, w: NativeWindow) {
        on_main(w, |w| unsafe {
            let _: () = msg_send![w, orderFrontRegardless];
        });
    }
    // A raised window comes up over other apps' (D201).
    fn raises_over_other_apps(&self) -> bool {
        true
    }
    fn cursor_pos(&self) -> (i32, i32) {
        cursor_pos()
    }
    // NSFloatingWindowLevel is 3, NSNormalWindowLevel 0. Only on a change:
    // setting a level puts the window at the front of it.
    fn set_topmost(&self, w: NativeWindow, on: bool) {
        on_main(w, move |w| unsafe {
            let level: isize = msg_send![w, level];
            let want: isize = if on { 3 } else { 0 };
            if level != want {
                let _: () = msg_send![w, setLevel: want];
            }
        });
    }
    // Every display at one scale, as far as the engine can tell, so nothing it
    // does for a change of scale ever starts and every placement is `place`.
    fn window_scale(&self, _w: NativeWindow) -> Option<f64> {
        points().then_some(1.0)
    }
    fn placed(&self, w: NativeWindow) -> Option<(i32, i32, u32, u32)> {
        let up: bool = !w.is_none() && unsafe { msg_send![&*(w.0 as *const AnyObject), isVisible] };
        up.then(|| frame_of(w)).flatten()
    }
    // Position and size in one step and at once, where tao queues the two
    // apart and answers with the old ones until they have run.
    fn place(&self, w: NativeWindow, x: i32, y: i32, cx: i32, cy: i32) -> bool {
        if !points() || w.is_none() {
            return false;
        }
        let put = move || {
            let at = NSPoint::new(x as f64, first_height() - (y + cy) as f64);
            let to = NSRect::new(at, NSSize::new(cx as f64, cy as f64));
            unsafe {
                let w = &*(w.0 as *const AnyObject);
                // A window the system may not move by itself, to measure.
                if std::env::var_os("HP_SPIKE_FIXED").is_some() {
                    let _: () = msg_send![w, setMovable: false];
                }
                let _: () = msg_send![w, setFrame: to, display: true];
            }
            if let Some(is) = frame_of(w) {
                if is != (x, y, cx as u32, cy as u32) {
                    eprintln!("spike-place asked {x},{y} {cx}x{cy}, got {is:?}");
                }
            }
        };
        if unsafe { pthread_main_np() } != 0 {
            put();
        } else {
            DispatchQueue::main().exec_sync(put);
        }
        true
    }
    // Each minimised window gets a place of its own in the Dock, so the
    // satellites are hidden, as on X11 (D182).
    fn minimises_taskbarless(&self) -> bool {
        false
    }
    fn is_minimized(&self, w: NativeWindow) -> bool {
        if w.is_none() {
            return false;
        }
        unsafe {
            let w = &*(w.0 as *const AnyObject);
            msg_send![w, isMiniaturized]
        }
    }
    fn restore_no_activate(&self, w: NativeWindow) {
        on_main(w, |w| unsafe {
            let _: () = msg_send![w, deminiaturize: std::ptr::null::<AnyObject>()];
        });
    }
    fn show_minimized_no_activate(&self, w: NativeWindow) {
        on_main(w, |w| unsafe {
            let _: () = msg_send![w, miniaturize: std::ptr::null::<AnyObject>()];
        });
    }
    // The loopback server Linux plays from (D185), or tauri's own scheme.
    fn media_over_loopback(&self) -> bool {
        std::env::var_os("HP_SPIKE_ASSET").is_none()
    }
    fn hold_tree(&self, pid: u32) -> Box<dyn ProcessTree> {
        REST.hold_tree(pid)
    }
    fn ask_companion_to_leave(&self) {
        REST.ask_companion_to_leave()
    }
    fn companion_is_running(&self) -> bool {
        REST.companion_is_running()
    }
    fn run_quiet(&self, exe: &Path, args: &[&OsStr]) -> std::io::Result<Output> {
        REST.run_quiet(exe, args)
    }
    fn spawn_quiet(&self, exe: &Path, args: &[&str]) -> std::io::Result<Child> {
        REST.spawn_quiet(exe, args)
    }
    fn open_folder(&self, path: &Path) -> Result<(), String> {
        REST.open_folder(path)
    }
    fn watch_tree(
        &self,
        root: &Path,
        on_event: Box<dyn FnMut(TreeEvent) + Send>,
    ) -> Result<TreeWatch, String> {
        REST.watch_tree(root, on_event)
    }
    fn in_use(&self, path: &Path) -> bool {
        REST.in_use(path)
    }
    fn disk_space(&self, path: &Path) -> Option<DiskSpace> {
        REST.disk_space(path)
    }
    fn volume_of(&self, path: &Path) -> Option<Volume> {
        REST.volume_of(path)
    }
    fn mounts_of(&self, id: &str) -> Vec<PathBuf> {
        REST.mounts_of(id)
    }
}
