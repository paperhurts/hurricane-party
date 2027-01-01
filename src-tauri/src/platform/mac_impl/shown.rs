//! What AppKit tells of windows and the toolkit does not pass on (D148): one
//! on its way into the Dock, there, and out of it, however that was asked for
//! (its own button, Cmd+M, the player's), and the whole app hidden and shown
//! again (Cmd+H, or Hide Others from another app).
//!
//! **While a window goes into the Dock or comes out of it the main thread
//! stands still**, for as long as macOS draws that: half a second, measured.
//! So whoever is to know of it in time is told before it begins, and must not
//! ask the main thread anything first.
//!
//! With Stage Manager on none of this is told of a minimise (D257): the
//! player's own is in `strip`, and any other goes unheard.

use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::ptr::NonNull;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSApplicationDidHideNotification, NSApplicationDidUnhideNotification,
    NSApplicationWillHideNotification, NSWindow, NSWindowDidBecomeKeyNotification,
    NSWindowDidDeminiaturizeNotification, NSWindowDidExitFullScreenNotification,
    NSWindowDidMiniaturizeNotification, NSWindowWillMiniaturizeNotification,
};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSNotificationName};

use super::super::NativeWindow;
use super::{asks, contained, strip};

type Heard = Box<dyn Fn(Option<NativeWindow>)>;

thread_local! {
    /// The main thread's.
    static HEARD: OnceCell<Heard> = const { OnceCell::new() };
}

/// The windows that were up when the app was hidden, which are back when it
/// is shown. Hidden, AppKit calls every window of it not visible, and one
/// that was switched off before is no different to it.
static WITH_THE_APP: Mutex<BTreeSet<isize>> = Mutex::new(BTreeSet::new());

type Then = Box<dyn FnOnce() + Send>;

/// How long a window may take to leave full screen, which is well under a
/// second. macOS can refuse, and says so to nobody here: after this it is
/// asked again, rather than never.
const LEAVING: Duration = Duration::from_secs(3);

/// What is to be done to a window once it is out of full screen. Taken out of
/// sight in there it leaves its desktop behind, and the person in front of a
/// black screen (D280).
static ONCE_OUT: Mutex<Vec<(isize, Instant, Then)>> = Mutex::new(Vec::new());

fn once_out<R>(f: impl FnOnce(&mut Vec<(isize, Instant, Then)>) -> R) -> R {
    f(&mut ONCE_OUT.lock().unwrap_or_else(PoisonError::into_inner))
}

pub fn is_leaving(w: NativeWindow, now: Instant) -> bool {
    once_out(|waiting| {
        waiting.retain(|(_, asked, _)| now.duration_since(*asked) < LEAVING);
        waiting.iter().any(|(has, ..)| *has == w.0)
    })
}

pub fn leaves_full_screen(w: NativeWindow, now: Instant, then: Then) {
    once_out(|waiting| waiting.push((w.0, now, then)));
}

fn is_out(w: NativeWindow) -> Option<Then> {
    once_out(|waiting| {
        let at = waiting.iter().position(|(has, ..)| *has == w.0)?;
        Some(waiting.swap_remove(at).2)
    })
}

pub fn hidden_with_the_app(w: NativeWindow) -> bool {
    with_the_app(|hidden| hidden.contains(&w.0))
}

fn with_the_app<R>(f: impl FnOnce(&mut BTreeSet<isize>) -> R) -> R {
    f(&mut WITH_THE_APP.lock().unwrap_or_else(PoisonError::into_inner))
}

/// A window has been asked down and has not gone yet.
pub fn going(w: NativeWindow) {
    if !w.is_none() {
        strip::asked(w);
        tell(Some(w));
    }
}

fn tell(down: Option<NativeWindow>) {
    // On another thread there is nobody to tell, and AppKit's own word follows.
    HEARD.with(|h| {
        if let Some(heard) = h.get() {
            heard(down);
        }
    });
}

/// From here on, on the main thread, until the app ends. Asked once.
pub fn follow(heard: Heard) {
    if HEARD.with(|h| h.set(heard)).is_err() {
        return;
    }
    // SAFETY: constants of AppKit.
    unsafe {
        when(NSWindowWillMiniaturizeNotification, |n| {
            if let Some(w) = window_of(n) {
                going(w);
            }
        });
        when(NSWindowDidExitFullScreenNotification, |n| {
            if let Some(then) = window_of(n).and_then(is_out) {
                // After what tao queues as it hears of this.
                DispatchQueue::main().exec_async(|| contained("leaving full screen", then));
            }
        });
        when(NSWindowDidBecomeKeyNotification, |n| {
            if let Some(w) = n.object().and_then(|w| w.downcast::<NSWindow>().ok()) {
                asks::second_is_escape(&w);
            }
        });
        when(NSWindowDidMiniaturizeNotification, |_| tell(None));
        when(NSWindowDidDeminiaturizeNotification, |_| tell(None));
        when(NSApplicationWillHideNotification, |_| {
            let up = up_now();
            with_the_app(|hidden| *hidden = up);
        });
        when(NSApplicationDidHideNotification, |_| tell(None));
        when(NSApplicationDidUnhideNotification, |_| {
            with_the_app(BTreeSet::clear);
            tell(None);
        });
    }
}

fn window_of(n: &NSNotification) -> Option<NativeWindow> {
    let w = n.object()?.downcast::<NSWindow>().ok()?;
    Some(NativeWindow(objc2::rc::Retained::as_ptr(&w) as isize))
}

fn up_now() -> BTreeSet<isize> {
    let Some(main) = MainThreadMarker::new() else {
        return BTreeSet::new();
    };
    NSApplication::sharedApplication(main)
        .windows()
        .iter()
        .filter(|w| w.isVisible())
        .map(|w| objc2::rc::Retained::as_ptr(&w) as isize)
        .collect()
}

fn when(name: &'static NSNotificationName, f: impl Fn(&NSNotification) + 'static) {
    let block = block2::RcBlock::new(move |n: NonNull<NSNotification>| {
        // SAFETY: the center's, for as long as this call.
        contained("hearing of a window", || f(unsafe { n.as_ref() }));
    });
    // SAFETY: no queue, so it is called where it is posted, and AppKit posts
    // these on the main thread, which is the one `f` is for.
    let token = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(name),
            None,
            None,
            &block,
        )
    };
    // For as long as the app runs, so never taken out.
    std::mem::forget(token);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn what_appkit_says_of_a_window_is_passed_on() {
        let heard = Rc::new(Cell::new(0));
        let hears = heard.clone();
        follow(Box::new(move |down| {
            assert_eq!(down, None, "there is no window in this test");
            hears.set(hears.get() + 1);
        }));
        // Posted here, so called here, and there is no window behind it.
        let post = |name| unsafe {
            NSNotificationCenter::defaultCenter().postNotificationName_object(name, None);
        };
        unsafe {
            post(NSWindowDidMiniaturizeNotification);
            post(NSWindowDidDeminiaturizeNotification);
            assert_eq!(heard.get(), 2);
            post(NSWindowWillMiniaturizeNotification);
            assert_eq!(heard.get(), 2, "of no window");
            with_the_app(|hidden| hidden.insert(7));
            assert!(hidden_with_the_app(NativeWindow(7)));
            post(NSApplicationDidHideNotification);
            assert!(hidden_with_the_app(NativeWindow(7)));
            post(NSApplicationDidUnhideNotification);
            assert!(!hidden_with_the_app(NativeWindow(7)), "it is back");
        }
        assert_eq!(heard.get(), 4);
    }

    #[test]
    fn what_waits_for_a_window_to_leave_full_screen_is_done_once() {
        let done = std::sync::Arc::new(Mutex::new(Vec::new()));
        let note = |what: &'static str| -> Then {
            let done = done.clone();
            Box::new(move || done.lock().unwrap().push(what))
        };
        let w = NativeWindow(11);
        let now = Instant::now();
        assert!(!is_leaving(w, now));
        leaves_full_screen(w, now, note("never"));
        assert!(is_leaving(w, now), "on its way");
        assert!(!is_leaving(w, now + LEAVING), "macOS refused");
        leaves_full_screen(w, now, note("hidden"));
        assert!(is_out(NativeWindow(12)).is_none(), "another window");
        is_out(w).expect("it was waiting")();
        assert!(!is_leaving(w, now) && is_out(w).is_none());
        assert_eq!(*done.lock().unwrap(), ["hidden"]);
    }
}
