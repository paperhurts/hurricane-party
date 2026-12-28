//! Stage Manager's strip, where a minimised window goes while it is on (D257).
//!
//! With Stage Manager on, a window that is minimised is not put in the Dock:
//! it goes to the strip at the side of the screen. AppKit says nothing of it.
//! `isMiniaturized` stays false, the window is as visible as before, its frame
//! is where it was, and no notification is sent. What does change is how the
//! window server draws it, so that is what is read: small in the strip, and
//! its own width on the desktop. Mission Control draws it large too, and it is
//! as far from being back as before, so while that is open nothing is decided.
//!
//! Only a window that was asked down is looked for there. The strip also holds
//! whatever the person has merely turned away from, and that is not minimised.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use objc2::MainThreadOnly;
use objc2_app_kit::{NSApplication, NSRunningApplication, NSWindow};
use objc2_core_foundation::{
    CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGRect,
};
use objc2_core_graphics::{
    kCGWindowBounds, kCGWindowLayer, kCGWindowOwnerPID, CGRectMakeWithDictionaryRepresentation,
    CGWindowListCopyWindowInfo, CGWindowListOption,
};
use objc2_foundation::ns_string;

use super::super::NativeWindow;

/// How long a window asked down has to get there. Measured: 130 ms at most.
/// One that has not gone by then was not taken, and is up.
const GOES_WITHIN: Duration = Duration::from_secs(1);

/// Drawn narrower than this much of its width, a window is in the strip.
/// Measured: 0.27 to 0.76 there, from 2x down to a rolled-up player at 1x, and
/// never under 0.97 on the desktop. On its way back it passes this early.
const SMALL: f64 = 0.9;

/// The layer the Dock covers the screen on for as long as Mission Control, or
/// the view of one app's windows, is open. Measured: up before a window from
/// the strip has grown, and gone 200 ms after it is small again.
const COVER: i32 = 18;

/// A window that was asked down, by its handle.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Down {
    Asked(Instant),
    There,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Aside {
    is: Down,
    /// Whether the Dock's cover says anything. Mission Control is not open
    /// while a person presses minimise, so on a macOS where the cover is up
    /// then it always is, and would keep the window down for good.
    cover_tells: bool,
}

static DOWN: Mutex<BTreeMap<isize, Aside>> = Mutex::new(BTreeMap::new());

/// A window is about to be minimised.
pub fn asked(w: NativeWindow) {
    if !w.is_none() {
        let aside = Aside {
            is: Down::Asked(Instant::now()),
            cover_tells: !windows_are_spread(),
        };
        note(w, Some(aside));
    }
}

/// Whether a window that was asked down is still down, though AppKit calls it
/// open. Once it is not, it is forgotten until it is asked again. While the
/// app is hidden there is nothing to see of it, and it is as it was.
pub fn holds(w: NativeWindow, window: &NSWindow) -> bool {
    let was = DOWN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&w.0)
        .copied();
    let Some(was) = was else {
        return false;
    };
    // The Dock has it, so Stage Manager is off and AppKit answers for itself.
    let is = if window.isMiniaturized() {
        None
    } else {
        let spread = || was.cover_tells && windows_are_spread();
        let hidden = NSApplication::sharedApplication(window.mtm()).isHidden();
        let small = (!hidden).then(|| drawn_small(window)).flatten();
        next(was.is, small, spread, Instant::now()).map(|is| Aside { is, ..was })
    };
    if is != Some(was) {
        note(w, is);
    }
    is.is_some()
}

fn note(w: NativeWindow, is: Option<Aside>) {
    let mut down = DOWN.lock().unwrap_or_else(PoisonError::into_inner);
    match is {
        Some(is) => down.insert(w.0, is),
        None => down.remove(&w.0),
    };
}

/// None once it is up: it came back, or it never went. `small` is none where
/// the window is not drawn at all.
fn next(was: Down, small: Option<bool>, spread: impl Fn() -> bool, now: Instant) -> Option<Down> {
    match (was, small) {
        (_, Some(true)) => Some(Down::There),
        (Down::Asked(at), _) => (now.duration_since(at) < GOES_WITHIN).then_some(was),
        (Down::There, None) => Some(was),
        (Down::There, Some(false)) => spread().then_some(was),
    }
}

/// Whether the window server draws a window smaller than it is.
fn drawn_small(w: &NSWindow) -> Option<bool> {
    drawn_width(w).map(|drawn| drawn < w.frame().size.width * SMALL)
}

fn drawn_width(w: &NSWindow) -> Option<f64> {
    let id = u32::try_from(w.windowNumber()).ok()?;
    let list = described(CGWindowListOption::OptionIncludingWindow, id)?;
    // SAFETY: a constant of Core Graphics.
    let bounds = list.get(0)?.get(unsafe { kCGWindowBounds })?;
    let mut rect = CGRect::default();
    // SAFETY: the rect is ours, and what is not one is refused.
    let is = unsafe { CGRectMakeWithDictionaryRepresentation(bounds.downcast_ref(), &mut rect) };
    is.then_some(rect.size.width)
}

/// Whether Mission Control is open, or the view of one app's windows. macOS
/// has no call for it, so it is told by the window the Dock covers the screen
/// with. By its process, since an app's name is translated.
fn windows_are_spread() -> bool {
    let dock =
        NSRunningApplication::runningApplicationsWithBundleIdentifier(ns_string!("com.apple.dock"));
    let Some(dock) = dock.iter().next().map(|d| d.processIdentifier()) else {
        return false;
    };
    // SAFETY: constants of Core Graphics.
    let (owner, layer) = unsafe { (kCGWindowOwnerPID, kCGWindowLayer) };
    described(CGWindowListOption::OptionOnScreenOnly, 0).is_some_and(|list| {
        list.iter()
            .any(|w| number(&w, owner) == Some(dock) && number(&w, layer) == Some(COVER))
    })
}

type Described = CFDictionary<CFString, CFType>;

/// Needs no permission: macOS asks for one only for a window's name and its
/// picture.
fn described(of: CGWindowListOption, id: u32) -> Option<CFRetained<CFArray<Described>>> {
    let list = CGWindowListCopyWindowInfo(of, id)?;
    // SAFETY: an array of dictionaries whose keys are strings, by CGWindow.h.
    Some(unsafe { CFRetained::cast_unchecked(list) })
}

fn number(w: &Described, key: &CFString) -> Option<i32> {
    w.get(key)?.downcast_ref::<CFNumber>()?.as_i32()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_asked_down_is_down_until_it_is_back() {
        let at = Instant::now();
        let after = |ms| at + Duration::from_millis(ms);
        let next = |was, small, ms| next(was, Some(small), || false, after(ms));
        let (asked, there) = (Down::Asked(at), Down::There);
        assert_eq!(next(asked, false, 100), Some(asked), "on its way");
        assert_eq!(next(asked, true, 130), Some(there));
        assert_eq!(next(there, true, 3_600_000), Some(there), "it stays");
        assert_eq!(next(there, false, 3_600_100), None, "it is back");
    }

    /// Cmd+H, or Hide Others from another app.
    #[test]
    fn hiding_the_app_brings_nothing_back() {
        let there = Down::There;
        let hidden = next(there, None, || false, Instant::now());
        assert_eq!(hidden, Some(there));
    }

    /// Mission Control draws Main at its own size again, and what is hidden
    /// with it must not come up without it.
    #[test]
    fn a_window_mission_control_shows_is_not_back() {
        let now = Instant::now();
        let there = Down::There;
        assert_eq!(next(there, Some(false), || true, now), Some(there));
        assert_eq!(
            next(there, Some(false), || false, now),
            None,
            "picked there"
        );
    }

    /// Stage Manager may not take the only window there is. Then it is up, and
    /// what went down with it has to come back.
    #[test]
    fn a_window_that_never_went_is_up() {
        let at = Instant::now();
        for spread in [true, false] {
            for small in [Some(false), None] {
                let is = next(Down::Asked(at), small, || spread, at + GOES_WITHIN);
                assert_eq!(is, None);
            }
        }
    }

    #[test]
    fn no_window_is_not_noted() {
        asked(NativeWindow::NONE);
        assert!(DOWN.lock().unwrap().is_empty());
    }
}
