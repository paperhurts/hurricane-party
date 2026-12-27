//! docs/spike-macos.md: what a stage needs in order to be measured on a Mac,
//! and nothing more. On `spike/macos`, which is not merged.

use std::ffi::{c_void, OsStr};
use std::path::{Path, PathBuf};
use std::process::{Child, Output};

use dispatch2::DispatchQueue;
use objc2::{msg_send, runtime::AnyObject};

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
    fn CGDisplayCopyDisplayMode(display: u32) -> *const c_void;
    fn CGDisplayModeGetWidth(mode: *const c_void) -> usize;
    fn CGDisplayModeGetPixelWidth(mode: *const c_void) -> usize;
    fn CGDisplayModeRelease(mode: *const c_void);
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
    let scale = main_scale();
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
