//! The pointer, from Core Graphics and from AppKit's own events (D250).

use std::ptr::NonNull;

use objc2_app_kit::{NSEvent, NSEventMask, NSEventType};
use objc2_core_graphics::CGEvent;

use super::super::Pointer;
use super::contained;

/// Where the pointer is now. Core Graphics has it in points from the top left
/// of the first display, needs no permission for it, and answers on any
/// thread without waiting.
pub fn cursor_pos() -> (i32, i32) {
    at(CGEvent::new(None).as_deref()).unwrap_or((0, 0))
}

fn at(event: Option<&CGEvent>) -> Option<(i32, i32)> {
    let p = CGEvent::location(Some(event?));
    Some((p.x.round() as i32, p.y.round() as i32))
}

/// Tells `heard` of each press, move and release of the primary button in the
/// app's windows, as AppKit takes them from its queue and before the page has
/// them. Each goes on to the page as it came, whatever happens here.
pub fn follow(heard: Box<dyn Fn(Pointer)>) -> bool {
    let told = block2::RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        contained("following the pointer", || {
            // SAFETY: AppKit's, for as long as this call.
            let event = unsafe { event.as_ref() };
            // An event with none behind it is one an app made up.
            let place = || at(event.CGEvent().as_deref()).unwrap_or_else(cursor_pos);
            match event.r#type() {
                NSEventType::LeftMouseDown => {
                    let (x, y) = place();
                    heard(Pointer::Down(x, y));
                }
                NSEventType::LeftMouseDragged => heard(Pointer::Moved),
                NSEventType::LeftMouseUp => {
                    let (x, y) = place();
                    heard(Pointer::Up(x, y));
                }
                _ => {}
            }
        });
        event.as_ptr()
    });
    let mask =
        NSEventMask::LeftMouseDown | NSEventMask::LeftMouseDragged | NSEventMask::LeftMouseUp;
    // SAFETY: the block gives back the event it was given.
    let monitor = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &told) };
    let is = monitor.is_some();
    // For as long as the app runs, so never taken out.
    std::mem::forget(monitor);
    if !is {
        eprintln!("mac: AppKit gave no monitor, so the page moves a drag on");
    }
    is
}
