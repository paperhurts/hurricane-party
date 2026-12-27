//! docs/spike-macos.md: what a stage needs in order to be measured on a Mac,
//! and nothing more. On `spike/macos`, which is not merged.

use std::ffi::{c_void, OsStr};
use std::path::{Path, PathBuf};
use std::process::{Child, Output};

use dispatch2::DispatchQueue;
use std::collections::HashMap;
use std::sync::Mutex;

use objc2::encode::{Encoding, RefEncode};
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{class, ffi, msg_send, sel};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSThread};

use super::stub::StubPlatform;
use super::{DiskSpace, NativeWindow, ProcessTree, TreeEvent, TreeWatch, Volume, WindowPlatform};

#[repr(C)]
#[derive(Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}

/// A CGEvent, as AppKit's own method describes it: a debug build checks.
#[repr(C)]
struct Event {
    _own: [u8; 0],
}

unsafe impl RefEncode for Event {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__CGEvent", &[]));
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

/// Where `place` last put each window, to tell who else moves one.
static PUT: Mutex<Option<HashMap<usize, (i32, i32, u32, u32)>>> = Mutex::new(None);

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    static NSWindowDidMoveNotification: *const AnyObject;
}

/// Whether the primary button is down: a drag, as far as this needs to know.
fn button_down() -> bool {
    let down: usize = unsafe { msg_send![class!(NSEvent), pressedMouseButtons] };
    down & 1 == 1
}

fn adjusts(w: *const AnyObject, how: &str, to: NSRect) -> bool {
    let keep = std::env::var_os("HP_SPIKE_LET").is_none() && button_down();
    eprintln!(
        "spike-adjust {how} from {:?} to {:.0},{:.0} {:.0}x{:.0}{}",
        frame_of(NativeWindow(w as _)),
        to.origin.x,
        first_height() - to.origin.y - to.size.height,
        to.size.width,
        to.size.height,
        if keep { ", refused" } else { "" }
    );
    !keep
}

type AfterMove = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, NSRect);
type ToScreen =
    unsafe extern "C-unwind" fn(*mut AnyObject, Sel, NSRect, *mut AnyObject, *mut NSPoint, Bool);

/// What NSWindow itself does for a method that TaoWindow is given here.
fn own(name: Sel) -> Imp {
    class!(NSWindow)
        .instance_method(name)
        .unwrap()
        .implementation()
}

unsafe extern "C-unwind" fn after_move(w: *mut AnyObject, name: Sel, to: NSRect) {
    if adjusts(w, "after a move", to) {
        std::mem::transmute::<Imp, AfterMove>(own(name))(w, name, to);
    }
}

unsafe extern "C-unwind" fn to_screen(
    w: *mut AnyObject,
    name: Sel,
    to: NSRect,
    screen: *mut AnyObject,
    anchor: *mut NSPoint,
    animate: Bool,
) {
    if adjusts(w, "to a screen", to) {
        std::mem::transmute::<Imp, ToScreen>(own(name))(w, name, to, screen, anchor, animate);
    }
}

/// A method, what TaoWindow is to do for it, and how its arguments are laid out.
type Way = (Sel, Imp, &'static std::ffi::CStr);

/// Who moves a window that the engine did not: AppKit's two ways to put a
/// window right for the display it has come to, which Chromium refuses during
/// a drag (so does this, unless `HP_SPIKE_LET`), and anything else by its stack.
pub fn watch_moves() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        let Some(tao) = AnyClass::get(c"TaoWindow") else {
            eprintln!("spike-adjust no TaoWindow");
            return;
        };
        let ways: [Way; 2] = [
            (
                sel!(_setFrameAfterMove:),
                std::mem::transmute::<AfterMove, Imp>(after_move),
                c"v@:{CGRect={CGPoint=dd}{CGSize=dd}}",
            ),
            (
                sel!(_setFrame:fromAdjustmentToScreen:anchorIfNeeded:animate:),
                std::mem::transmute::<ToScreen, Imp>(to_screen),
                c"v@:{CGRect={CGPoint=dd}{CGSize=dd}}@^{CGPoint=dd}B",
            ),
        ];
        for (name, imp, types) in ways {
            let there = class!(NSWindow).instance_method(name).is_some();
            let ours = there
                && ffi::class_addMethod(tao as *const _ as *mut _, name, imp, types.as_ptr())
                    .as_bool();
            eprintln!("spike-adjust {name}: NSWindow has it {there}, watched {ours}");
        }

        let told = std::sync::atomic::AtomicUsize::new(0);
        let moved = block2::RcBlock::new(move |note: *mut AnyObject| {
            let w: *const AnyObject = msg_send![&*note, object];
            let is = frame_of(NativeWindow(w as _));
            let put = PUT
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|p| p.get(&(w as usize)).copied());
            if put.is_none() || is == put {
                return;
            }
            let n = told.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            eprintln!("spike-moved to {is:?}, was put at {put:?}");
            if n < 8 {
                for line in NSThread::callStackSymbols().iter().take(24) {
                    eprintln!("spike-stack {n} {line}");
                }
            }
        });
        let centre: *mut AnyObject = msg_send![class!(NSNotificationCenter), defaultCenter];
        let none = std::ptr::null::<AnyObject>();
        let _: *mut AnyObject = msg_send![
            &*centre,
            addObserverForName: NSWindowDidMoveNotification,
            object: none,
            queue: none,
            usingBlock: &*moved
        ];
    });
}

/// Whether Rust follows the pointer itself during a drag, from the events
/// AppKit hands the app, and not from what the page makes of them.
/// `HP_SPIKE_PAGE` leaves it to the page.
pub fn follows() -> bool {
    static FOLLOWS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FOLLOWS.get_or_init(|| std::env::var_os("HP_SPIKE_PAGE").is_none())
}

/// Where the last press was, from the event itself. A page's word of a press
/// comes when the page gets to it, and by then the pointer has moved on.
static PRESSED: Mutex<Option<(i32, i32)>> = Mutex::new(None);

/// `HP_SPIKE_PRESS=cursor` leaves a press to the cursor, as the page's word
/// of it is taken on Windows and Linux.
/// Ends the process of a page that never began, so that the page can be asked
/// for again: a page that has not begun is not one WebKit loads by itself.
pub fn end_page(w: &tauri::WebviewWindow) {
    let label = w.label().to_string();
    let asked = w.with_webview(move |v| unsafe {
        let v = v.inner() as *mut AnyObject;
        let end = sel!(_killWebContentProcessAndResetState);
        let has: Bool = msg_send![v, respondsToSelector: end];
        eprintln!("spike-again {label} has it {}", has.as_bool());
        if has.as_bool() {
            let _: () = msg_send![v, _killWebContentProcessAndResetState];
        }
    });
    if let Err(e) = asked {
        eprintln!("spike-again {e}");
    }
}

pub fn pressed() -> Option<(i32, i32)> {
    if std::env::var_os("HP_SPIKE_PRESS").is_some() {
        return None;
    }
    *PRESSED.lock().unwrap()
}

/// NSEventMaskLeftMouseDown.
fn note_presses() {
    let down = block2::RcBlock::new(|event: *mut AnyObject| -> *mut AnyObject {
        let at = unsafe {
            let e: *const Event = msg_send![event, CGEvent];
            (!e.is_null()).then(|| CGEventGetLocation(e.cast()))
        };
        if let Some(at) = at {
            *PRESSED.lock().unwrap() = Some((at.x.round() as i32, at.y.round() as i32));
        }
        event
    });
    let _: *mut AnyObject = unsafe {
        msg_send![
            class!(NSEvent),
            addLocalMonitorForEventsMatchingMask: 1u64 << 1,
            handler: &*down
        ]
    };
}

/// NSEventMaskLeftMouseDragged. The page still begins the drag and ends it.
pub fn follow(app: &tauri::AppHandle) {
    note_presses();
    if !follows() {
        return;
    }
    let app = app.clone();
    let dragged = block2::RcBlock::new(move |event: *mut AnyObject| -> *mut AnyObject {
        // Each does nothing unless its own gesture is on.
        crate::wm::drag_move(&app);
        crate::wm::splitter_move(&app);
        crate::wm::resize_move(&app);
        event
    });
    let watching: *mut AnyObject = unsafe {
        msg_send![
            class!(NSEvent),
            addLocalMonitorForEventsMatchingMask: 1u64 << 6,
            handler: &*dragged
        ]
    };
    eprintln!("spike-follow {}", !watching.is_null());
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
            watch_moves();
            PUT.lock()
                .unwrap()
                .get_or_insert_default()
                .insert(w.0 as usize, (x, y, cx as u32, cy as u32));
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
