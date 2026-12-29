//! His window on a Mac (#187, D273): a borderless panel that never activates,
//! with one view whose layer is given his pixels, premultiplied, as they are
//! on Windows. Everything is counted in points from the top left of the first
//! display, as the player's layout is (D247).
//!
//! **Three things here look as if they could be written another way, and
//! cannot.** A click lands on him only where he is drawn (D156) as long as the
//! layer is the one AppKit makes for the view, and as long as nothing ever
//! calls `setIgnoresMouseEvents`, not even with false: with a layer of our own,
//! or after that call, his whole cell catches the mouse. And a window below
//! the menu bar's level is moved out from under it unless the panel says no.
//! Measured on macOS 26; `tests/mac_window.rs` asks it of every Mac the checks
//! run on.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use objc2::rc::{autoreleasepool, Retained};
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSEvent,
    NSEventMask, NSPanel, NSScreen, NSView, NSViewLayerContentsRedrawPolicy,
    NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CFData, CFRetained};
use objc2_core_graphics::{
    kCGColorSpaceSRGB, CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider,
    CGDisplayBounds, CGEvent, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo, CGMainDisplayID,
};
use objc2_foundation::{
    ns_string, NSActivityOptions, NSDate, NSDefaultRunLoopMode, NSPoint, NSProcessInfo, NSRect,
    NSSize,
};
use objc2_quartz_core::{kCAFilterNearest, kCAGravityResize, CATransaction};

use crate::brain::{Hand, Seen, Spot};
use crate::perch::Rect;
use crate::sprite::Bgra;

mod look;

#[cfg(test)]
pub use super::session::endpoint;
pub use super::session::{is_stream, only_one, open_pipe, pipe_server, Leave};

/// One below the Dock's: over every ordinary and floating window (D166), and
/// under the Dock, the menu bar and every menu.
const LEVEL: isize = 19;

/// The button seen up for this long with no word of it, the release is lost.
/// The button is a moment ahead of the events.
const LOST: Duration = Duration::from_millis(60);

/// The pointer on him since the last tick, and whether the button is down.
#[derive(Default)]
struct Touch {
    heard: RefCell<Vec<Hand>>,
    pressed: Cell<bool>,
}

define_class!(
    // SAFETY: NSPanel asks nothing of a subclass, and this has no Drop.
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "HPCompanionPanel"]
    struct Panel;

    impl Panel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            false
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool {
            false
        }

        /// He stands where he is put, behind the menu bar too.
        #[unsafe(method(constrainFrameRect:toScreen:))]
        fn constrain(&self, frame: NSRect, _screen: Option<&NSScreen>) -> NSRect {
            frame
        }
    }
);

define_class!(
    // SAFETY: NSView asks nothing of a subclass here, and this has no Drop.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "HPCompanionView"]
    #[ivars = Touch]
    struct Skin;

    /// The primary button on him. AppKit gives the view that was pressed every
    /// move until the release, wherever the pointer goes.
    impl Skin {
        /// The first click on him counts, though another app is in front.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.ivars().pressed.set(true);
            let (x, y) = place(event);
            self.hear(Hand::Down(x, y));
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            if self.ivars().pressed.get() {
                let (x, y) = place(event);
                self.hear(Hand::Move(x, y));
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            if self.ivars().pressed.replace(false) {
                let (x, y) = place(event);
                self.hear(Hand::Up(x, y));
            }
        }
    }
);

impl Skin {
    fn hear(&self, hand: Hand) {
        self.ivars().heard.borrow_mut().push(hand);
    }

    /// The button is no longer on him, and no release will say so.
    fn let_go(&self) {
        if self.ivars().pressed.replace(false) {
            self.hear(Hand::Cancel);
        }
    }
}

/// Where an event was, by the window server's own event: his window may have
/// moved since, and AppKit's coordinates in it with him.
fn place(event: &NSEvent) -> (i32, i32) {
    let p = match event.CGEvent() {
        Some(e) => CGEvent::location(Some(&e)),
        // Where the pointer is now.
        None => CGEvent::location(CGEvent::new(None).as_deref()),
    };
    (p.x.round() as i32, p.y.round() as i32)
}

/// How high the first display is. AppKit counts up from its foot and the
/// layout down from its top.
fn first_height() -> f64 {
    CGDisplayBounds(CGMainDisplayID()).size.height
}

/// His pixels for a layer. Called sRGB, as WebKit calls a PNG that does not
/// say, so his colours are the ones the player would show.
fn picture(img: &Bgra) -> Option<CFRetained<CGImage>> {
    let (w, h) = (img.w as usize, img.h as usize);
    if w == 0 || h == 0 || img.px.len() != w * h * 4 {
        return None;
    }
    let bytes = CGDataProvider::with_cf_data(Some(&CFData::from_bytes(&img.px)))?;
    // SAFETY: a constant of Core Graphics.
    let srgb = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    let bgra = CGBitmapInfo(
        CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
    );
    // SAFETY: the provider has its own copy of h rows of w * 4 bytes, checked
    // above, and there is no decode array.
    unsafe {
        CGImage::new(
            w,
            h,
            8,
            32,
            w * 4,
            Some(&srgb),
            bgra,
            Some(&bytes),
            std::ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

pub fn init() {}

pub struct Surface {
    panel: Retained<Panel>,
    view: Retained<Skin>,
    drawn: Option<Bgra>,
    shown: bool,
    /// A window of one desktop, and not of all, as it was last told.
    on_a_desktop: Option<bool>,
    /// Since when the button has been up with no word of a release.
    up_since: Option<Instant>,
    looker: look::Looker,
}

impl Surface {
    pub fn new() -> Result<Surface, String> {
        let main = MainThreadMarker::new().ok_or("his window belongs to the main thread")?;
        // No Dock icon, no menu bar, not in Cmd+Tab. A program that is not in
        // an app starts as one that may have no windows at all.
        NSApplication::sharedApplication(main)
            .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        let at = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0));
        // Never activating has to be said here: said later, the window server
        // is not told.
        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        // SAFETY: NSPanel's own initialiser, on a class that adds no state.
        let panel: Retained<Panel> = unsafe {
            msg_send![
                super(Panel::alloc(main).set_ivars(())),
                initWithContentRect: at,
                styleMask: style,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        // SAFETY: Rust holds it, so closing it must not let it go as well.
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setTitle(ns_string!("Cap'n Capy"));
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(false);
        panel.setHidesOnDeactivate(false);
        // Nor with Hide Others, which is not about him.
        panel.setCanHide(false);
        panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
        panel.setLevel(LEVEL);

        // SAFETY: NSView's own initialiser, on a class whose state is set.
        let view: Retained<Skin> = unsafe {
            msg_send![
                super(Skin::alloc(main).set_ivars(Touch::default())),
                initWithFrame: at
            ]
        };
        view.setWantsLayer(true);
        view.setLayerContentsRedrawPolicy(NSViewLayerContentsRedrawPolicy::Never);
        panel.setContentView(Some(&view));
        let layer = view.layer().ok_or("AppKit gave his view no layer")?;
        // SAFETY: constants of Core Animation.
        unsafe {
            layer.setContentsGravity(kCAGravityResize);
            layer.setMagnificationFilter(kCAFilterNearest);
            layer.setMinificationFilter(kCAFilterNearest);
        }
        let mut him = Surface {
            panel,
            view,
            drawn: None,
            shown: false,
            on_a_desktop: None,
            up_since: None,
            looker: look::Looker::default(),
        };
        him.stands(false);
        Ok(him)
    }

    /// How many pixels his display draws a point with: 2 on a Retina one.
    pub fn density(&self) -> u32 {
        (self.panel.backingScaleFactor().round() as u32).max(1)
    }

    /// Draw `img`, `density` of its pixels to a point, with its top-left at
    /// (`x`, `y`), and show the window the first time. Moved and redrawn in
    /// one transaction, so he is not seen moved and not yet redrawn.
    pub fn present(&mut self, img: &Bgra, x: i32, y: i32) -> Result<(), String> {
        let k = f64::from(self.density());
        let size = NSSize::new(f64::from(img.w) / k, f64::from(img.h) / k);
        let foot = first_height() - (f64::from(y) + size.height);
        let at = NSRect::new(NSPoint::new(f64::from(x), foot), size);
        let new = match &self.drawn {
            Some(was) if was == img => None,
            _ => Some(picture(img).ok_or("his picture could not be made")?),
        };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if let (Some(picture), Some(layer)) = (&new, self.view.layer()) {
            layer.setContentsScale(k);
            // SAFETY: a CGImage is one of the things a layer shows.
            unsafe { layer.setContents(Some(picture.as_ref())) };
        }
        if self.panel.frame().size == size {
            self.panel.setFrameOrigin(at.origin);
        } else {
            self.panel.setFrame_display(at, false);
        }
        CATransaction::commit();
        if !self.shown {
            self.panel.orderFrontRegardless();
            self.shown = true;
        }
        if new.is_some() {
            self.drawn = Some(img.clone());
        }
        Ok(())
    }

    /// Whether he is on one of the player's windows. On one he is a window of
    /// its desktop, and is swiped away with it. Off them he is his own (D168):
    /// on every desktop, and over an app in full screen (D166).
    pub fn stands(&mut self, on_a_window: bool) {
        self.belongs(on_a_window);
        if !on_a_window {
            self.looker.look_away();
        }
    }

    /// To the desktop in front, or to them all.
    fn belongs(&mut self, to_this_one: bool) {
        type B = NSWindowCollectionBehavior;
        if self.on_a_desktop.replace(to_this_one) == Some(to_this_one) {
            return;
        }
        self.panel.setCollectionBehavior(if to_this_one {
            B::Managed | B::IgnoresCycle | B::FullScreenNone
        } else {
            B::CanJoinAllSpaces | B::Transient | B::IgnoresCycle | B::FullScreenAuxiliary
        });
    }

    pub fn hide(&mut self) {
        if self.shown {
            self.panel.orderOut(None);
            // Or he would be back on the desktop he went from, and by then his
            // window may be on another.
            self.belongs(false);
            self.shown = false;
            self.view.let_go();
        }
    }

    /// The pointer on him since the last call. A release that never comes (the
    /// screen locked, or Mission Control opened, with him in the hand) is told
    /// by the button itself.
    pub fn hands(&mut self) -> Vec<Hand> {
        if !self.view.ivars().pressed.get() || NSEvent::pressedMouseButtons() & 1 != 0 {
            self.up_since = None;
        } else if self.up_since.get_or_insert_with(Instant::now).elapsed() >= LOST {
            self.view.let_go();
        }
        self.view.ivars().heard.take()
    }

    /// The player's process, from the socket. A new one is a new player, with
    /// new windows.
    pub fn player(&mut self, pid: u32) {
        self.looker = look::Looker::of(pid);
    }

    pub fn look(&mut self, spot: &Spot) -> Seen {
        self.looker.look(spot, &self.panel)
    }
}

/// Each display minus its menu bar and its Dock. The first one's own height is
/// what turns them over, so that both are from one look when displays change.
pub fn work_areas() -> Vec<Rect> {
    let Some(main) = MainThreadMarker::new() else {
        return Vec::new();
    };
    let screens = NSScreen::screens(main);
    let first = screens.firstObject().map_or(0.0, |s| s.frame().size.height);
    screens
        .iter()
        .map(|s| {
            let f = s.visibleFrame();
            let (l, r) = (f.origin.x.ceil(), (f.origin.x + f.size.width).floor());
            let top = (first - f.origin.y - f.size.height).ceil();
            let foot = (first - f.origin.y).floor();
            Rect {
                x: l as i32,
                y: top as i32,
                w: (r - l) as i32,
                h: (foot - top) as i32,
            }
        })
        .collect()
}

/// AppKit's events, with `tick` called every `interval_ms`.
pub fn run(interval_ms: u32, mut tick: impl FnMut()) {
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(main);
    app.finishLaunching();
    // Or macOS may take him for a program nobody is looking at, and slow him
    // down (App Nap). The Mac sleeps when it would have.
    let _awake = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
        NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
        ns_string!("Cap'n Capy is on the screen"),
    );
    let every = Duration::from_millis(interval_ms.into());
    let mut next = Instant::now() + every;
    loop {
        autoreleasepool(|_| {
            let left = next.saturating_duration_since(Instant::now());
            let until = NSDate::dateWithTimeIntervalSinceNow(left.as_secs_f64());
            // SAFETY: a constant of Foundation.
            let mode = unsafe { NSDefaultRunLoopMode };
            let event = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&until),
                mode,
                true,
            );
            if let Some(event) = event {
                app.sendEvent(&event);
            }
            let now = Instant::now();
            if now >= next {
                tick();
                // One that was missed is not made up for: he goes by the clock.
                next = (next + every).max(now);
            }
        });
    }
}
