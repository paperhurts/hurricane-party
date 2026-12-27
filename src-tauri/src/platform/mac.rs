//! docs/spike-macos.md: what a stage needs in order to be measured on a Mac,
//! and nothing more. On `spike/macos`, which is not merged.

use std::ffi::c_void;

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
