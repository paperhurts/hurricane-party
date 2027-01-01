//! D246's third rule: AppKit does not put a classic window right during a drag.
//!
//! It has two ways of its own to move a window for the display it has come to,
//! and uses them on one window at a time, a moment after the engine has placed
//! it. A group carried across displays then comes apart, or jumps back.
//! Chromium refuses both while a drag is on, and so does this, for the windows
//! that have no title bar of AppKit's. The library's and the video's drags are
//! AppKit's own.
//!
//! Neither is a public method. So both are given to tao's window class only
//! while NSWindow has them in the shape known here; if it has not, a drag
//! across displays goes as AppKit likes, and nothing worse.
//!
//! And the same windows are not AppKit's to place (D280): it puts Fill, Center
//! and Move & Resize in every app's Window menu, and each moved the one window
//! in front out of its group, which the engine never heard of. A window is
//! asked whether a menu item is for it, and these say no. The menu asks only
//! where it is told to (`window_menu_asks`).

use std::ffi::CStr;

use objc2::encode::{Encode, Encoding};
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Method, Sel};
use objc2::{class, ffi, msg_send, sel, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSEvent, NSWindow, NSWindowStyleMask};
use objc2_foundation::{NSPoint, NSRect};

type AfterMove = unsafe extern "C-unwind" fn(&NSWindow, Sel, NSRect);
type ToScreen =
    unsafe extern "C-unwind" fn(&NSWindow, Sel, NSRect, *mut AnyObject, *mut NSPoint, Bool);
type IsForIt = unsafe extern "C-unwind" fn(&NSWindow, Sel, *mut AnyObject) -> Bool;

/// Once, on the main thread, when there is a window: tao makes its class with
/// the first.
pub fn leave_ours_alone() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let Some(tao) = AnyClass::get(c"TaoWindow") else {
            eprintln!("mac: tao's windows are of another class now; AppKit places them too");
            return;
        };
        for (name, shape, ours) in ways() {
            let own = class!(NSWindow).instance_method(name);
            let Some(own) = own.filter(|m| shape_of(types_of(m)) == shape) else {
                eprintln!("mac: AppKit's {name} is not as it was; it is left alone");
                continue;
            };
            // SAFETY: `ours` takes and returns what `own` does, which is what
            // the shape says, and it is given `own`'s own description.
            let added = unsafe {
                ffi::class_addMethod(
                    std::ptr::from_ref(tao).cast_mut(),
                    name,
                    ours,
                    types_of(own).as_ptr(),
                )
            };
            if !added.as_bool() {
                eprintln!("mac: tao has a {name} of its own; it is left alone");
            }
        }
    });
}

/// muda's menus leave every item as it was made, and so the ones AppKit put
/// among them too, which are then there for any window.
pub fn window_menu_asks(app: MainThreadMarker) {
    if let Some(menu) = NSApplication::sharedApplication(app).windowsMenu() {
        menu.setAutoenablesItems(true);
    }
}

/// Each way: the method, the shape it has to have, and what is done instead.
fn ways() -> [(Sel, String, Imp); 3] {
    let rect = NSRect::ENCODING;
    let place = Encoding::Pointer(&NSPoint::ENCODING);
    let flag = Bool::ENCODING;
    // SAFETY: an `Imp` is a pointer to a function and is called as what it
    // was: `ways` pairs each with the shape that says so.
    unsafe {
        [
            (
                sel!(_setFrameAfterMove:),
                format!("v@:{rect}"),
                std::mem::transmute::<AfterMove, Imp>(after_move),
            ),
            (
                sel!(_setFrame:fromAdjustmentToScreen:anchorIfNeeded:animate:),
                format!("v@:{rect}@{place}{flag}"),
                std::mem::transmute::<ToScreen, Imp>(to_screen),
            ),
            (
                sel!(validateMenuItem:),
                format!("{flag}@:@"),
                std::mem::transmute::<IsForIt, Imp>(is_for_it),
            ),
        ]
    }
}

fn types_of(m: &Method) -> &CStr {
    // SAFETY: a method of a class that is never unloaded, and its description
    // lives as long.
    unsafe {
        let types = ffi::method_getTypeEncoding(m);
        if types.is_null() {
            c""
        } else {
            CStr::from_ptr(types)
        }
    }
}

/// What a method takes and returns, without where on the stack: the runtime
/// writes `v24@0:8{CGRect=...}16` for `v@:{CGRect=...}`.
fn shape_of(types: &CStr) -> String {
    types
        .to_string_lossy()
        .chars()
        .filter(|c| !c.is_ascii_digit())
        .collect()
}

/// Whether this is one of the engine's windows: no title bar of AppKit's.
fn ours(w: &NSWindow) -> bool {
    !w.styleMask().contains(NSWindowStyleMask::Titled)
}

/// Whether the engine is dragging it: the button is down, and there is no
/// title bar for AppKit to have drag it by.
fn ours_to_move(w: &NSWindow) -> bool {
    NSEvent::pressedMouseButtons() & 1 == 1 && ours(w)
}

/// Whether a menu item with this action puts the window somewhere: Zoom, what
/// macOS 15 added to the Window menu, `_zoomFill:` and its like, and the ones
/// to another display or an iPad, which are there when that is.
fn places(action: &CStr) -> bool {
    let action = action.to_bytes();
    action == b"performZoom:"
        || [&b"_zoom"[..], b"_tile", b"_moveTo", b"_toggleIPad"]
            .iter()
            .any(|family| action.starts_with(family))
}

/// NSWindow's own way, for a window that is not being dragged.
fn own(name: Sel) -> Option<Imp> {
    class!(NSWindow)
        .instance_method(name)
        .map(Method::implementation)
}

unsafe extern "C-unwind" fn after_move(w: &NSWindow, name: Sel, to: NSRect) {
    if ours_to_move(w) {
        return;
    }
    if let Some(own) = own(name) {
        // SAFETY: this is only installed where `own` has this shape.
        unsafe { std::mem::transmute::<Imp, AfterMove>(own)(w, name, to) };
    }
}

unsafe extern "C-unwind" fn to_screen(
    w: &NSWindow,
    name: Sel,
    to: NSRect,
    screen: *mut AnyObject,
    anchor: *mut NSPoint,
    animate: Bool,
) {
    if ours_to_move(w) {
        return;
    }
    if let Some(own) = own(name) {
        // SAFETY: as above.
        unsafe {
            std::mem::transmute::<Imp, ToScreen>(own)(w, name, to, screen, anchor, animate);
        }
    }
}

unsafe extern "C-unwind" fn is_for_it(w: &NSWindow, name: Sel, item: *mut AnyObject) -> Bool {
    if ours(w) {
        // SAFETY: a menu item, which is what has an action, or nothing.
        let action: Option<Sel> = unsafe { item.as_ref().and_then(|i| msg_send![i, action]) };
        if action.is_some_and(|a| places(a.name())) {
            return Bool::NO;
        }
    }
    match own(name) {
        // SAFETY: as above.
        Some(own) => unsafe { std::mem::transmute::<Imp, IsForIt>(own)(w, name, item) },
        None => Bool::YES,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A macOS that changes one fails here, where the checks run on it
    /// (D255), and not in a person's drag.
    #[test]
    fn appkit_still_has_them_in_the_shape_known_here() {
        for (name, shape, _) in ways() {
            let own = class!(NSWindow).instance_method(name);
            let own = own.unwrap_or_else(|| panic!("NSWindow has no {name}"));
            assert_eq!(shape_of(types_of(own)), shape, "{name}");
        }
    }

    #[test]
    fn what_places_a_window_is_known_by_its_action() {
        for name in [
            sel!(performZoom:),
            sel!(_zoomFill:),
            sel!(_zoomCenter:),
            sel!(_moveToDisplay:),
            sel!(_toggleIPad:),
        ] {
            assert!(places(name.name()), "{name}");
            let has = class!(NSWindow).instance_method(name).is_some();
            assert!(has, "AppKit's {name} is called something else now");
        }
        for name in [sel!(performMiniaturize:), sel!(undo:), sel!(paste:)] {
            assert!(!places(name.name()), "{name}");
        }
    }

    #[test]
    fn where_things_are_on_the_stack_is_no_part_of_a_shape() {
        assert_eq!(shape_of(c"v24@0:8@16"), "v@:@");
        assert_ne!(shape_of(c"v24@0:8@16"), shape_of(c"B24@0:8@16"));
        assert_ne!(shape_of(c"v24@0:8@16"), shape_of(c"v32@0:8@16@24"));
        assert_eq!(shape_of(c""), "");
    }
}
