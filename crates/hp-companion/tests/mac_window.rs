//! His window on a Mac, asked of the window server itself (#187, D273): that a
//! click lands only where he is drawn, that he stands where he is put, that
//! the pointer is heard, and what he is told of the window he stands on. None
//! of the first is in Apple's documentation, so every Mac the checks run on is
//! asked.
//!
//! A program of its own (`harness = false`), because AppKit's windows belong to
//! a main thread. It needs a screen that is not locked, since behind the lock
//! no click reaches anything, and nothing kept on top of its windows. Run by a
//! person without, it says so and passes, and in the checks it fails. The
//! windows are small, at the top left, for some seconds.

// Not every part of him is used here, and none anywhere else.
#![allow(dead_code, unused_imports)]

#[cfg(target_os = "macos")]
#[path = "../src/brain.rs"]
mod brain;
#[cfg(target_os = "macos")]
#[path = "../src/pack.rs"]
mod pack;
#[cfg(target_os = "macos")]
#[path = "../src/perch.rs"]
mod perch;
#[cfg(target_os = "macos")]
#[path = "../src/platform/mod.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "../src/sprite.rs"]
mod sprite;

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--as-the-player") => mac::player(),
        _ => mac::test(),
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::brain::{Hand, Seen, Spot};
    use super::platform::{work_areas, Surface};
    use super::sprite::Bgra;
    use hp_control::WindowRect;
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSEvent,
        NSEventMask, NSEventModifierFlags, NSEventType, NSScreen, NSWindow,
        NSWindowAnimationBehavior, NSWindowStyleMask,
    };
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSSize};
    use std::io::{BufRead, Write};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::time::{Duration, Instant};

    type Box4 = (i32, i32, i32, i32);

    /// Where the player's window is, and the spot on it he stands at.
    const PERCH: Box4 = (60, 200, 240, 80);
    const AT: (i32, i32) = (180, 202);

    fn main_thread() -> MainThreadMarker {
        MainThreadMarker::new().unwrap()
    }

    fn height() -> f64 {
        let screens = NSScreen::screens(main_thread());
        screens.firstObject().unwrap().frame().size.height
    }

    /// AppKit's events for this long.
    fn wait(ms: u64) {
        let app = NSApplication::sharedApplication(main_thread());
        let until = Instant::now() + Duration::from_millis(ms);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let date = NSDate::dateWithTimeIntervalSinceNow(left.as_secs_f64());
            // SAFETY: a constant of Foundation.
            let mode = unsafe { NSDefaultRunLoopMode };
            match app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&date),
                mode,
                true,
            ) {
                Some(e) => app.sendEvent(&e),
                None if left.is_zero() => return,
                None => {}
            }
        }
    }

    /// A rectangle of the layout's, as AppKit counts.
    fn frame((x, y, w, h): Box4) -> NSRect {
        let foot = height() - f64::from(y + h);
        NSRect::new(
            NSPoint::new(f64::from(x), foot),
            NSSize::new(f64::from(w), f64::from(h)),
        )
    }

    /// An ordinary window with nothing on it, in front of all in its level.
    /// Not faded in and out, which takes macOS a while.
    fn a_window(at: Box4, level: isize) -> Retained<NSWindow> {
        // SAFETY: AppKit's own initialiser, and Rust alone holds the window.
        let window = unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(main_thread()),
                frame(at),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            );
            window.setReleasedWhenClosed(false);
            window
        };
        window.setBackgroundColor(Some(&NSColor::blackColor()));
        window.setLevel(level);
        window.setAnimationBehavior(NSWindowAnimationBehavior::None);
        window.orderFrontRegardless();
        window
    }

    /// A program with the player's window, which does as it is told: a line is
    /// where the window is to go, `new` for another in place of it, or `away`
    /// for off the screen, which is how one on another desktop is listed.
    pub fn player() {
        NSApplication::sharedApplication(main_thread())
            .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                let _ = tx.send(line);
            }
            std::process::exit(0);
        });
        let mut window = a_window(PERCH, 0);
        println!("up");
        loop {
            wait(5);
            let Ok(line) = rx.try_recv() else { continue };
            let rect: Vec<i32> = line.split(' ').filter_map(|n| n.parse().ok()).collect();
            if let [x, y, w, h] = rect[..] {
                window.setFrame_display(frame((x, y, w, h)), true);
                window.orderFrontRegardless();
            } else if line == "away" {
                window.orderOut(None);
            } else {
                window.close();
                window = a_window(PERCH, 0);
            }
            println!("done");
        }
    }

    struct Player(
        Child,
        ChildStdin,
        std::io::Lines<std::io::BufReader<std::process::ChildStdout>>,
    );

    impl Player {
        fn start() -> Player {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .arg("--as-the-player")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let tells = child.stdin.take().unwrap();
            let says = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
            let mut p = Player(child, tells, says);
            assert_eq!(p.2.next().unwrap().unwrap(), "up");
            p
        }

        fn tell(&mut self, line: &str) {
            writeln!(self.1, "{line}").unwrap();
            assert_eq!(self.2.next().unwrap().unwrap(), "done");
        }
    }

    impl Drop for Player {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// The window a click at the middle of this pixel would reach.
    fn hit(x: f64, y: f64) -> isize {
        NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(
            NSPoint::new(x, height() - y),
            0,
            main_thread(),
        )
    }

    /// `w` by `h` points at `k` pixels each, with the alpha `at` gives a point.
    fn picture(w: u32, h: u32, k: u32, at: impl Fn(u32, u32) -> u8) -> Bgra {
        let mut px = Vec::new();
        for y in 0..h * k {
            for x in 0..w * k {
                let a = at(x / k, y / k);
                px.extend([a, a / 2, 0, a]);
            }
        }
        Bgra {
            w: w * k,
            h: h * k,
            px,
        }
    }

    pub fn test() {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(60));
            eprintln!("it did not end");
            std::process::exit(1);
        });
        assert!(!work_areas().is_empty(), "a display with room on it");
        let mut him = Surface::new().unwrap();
        let app = NSApplication::sharedApplication(main_thread());
        let windows = app.windows();
        assert_eq!(windows.len(), 1, "his is the only window of his");
        let his = windows.objectAtIndex(0);

        he_stands_where_he_is_put(&mut him, &his);
        the_pointer_is_heard(&mut him, &his);
        if !in_sight() {
            assert!(
                std::env::var_os("CI").is_none(),
                "no click reaches its windows"
            );
            println!(
                "mac_window: no click reaches its windows (the screen is locked, or \
                 something is kept on top of them), so half of it was not asked"
            );
            return;
        }
        a_click_lands_only_where_he_is_drawn(&mut him, &his);
        what_is_said_of_his_perch(&mut him, &his);
        assert!(!app.isActive(), "and he never came to the front");
        println!("mac_window: ok");
    }

    /// Whether a click reaches an ordinary window at all.
    fn in_sight() -> bool {
        let w = a_window(PERCH, 0);
        wait(200);
        let hit = hit(f64::from(AT.0), f64::from(AT.1));
        w.close();
        hit == w.windowNumber()
    }

    fn he_stands_where_he_is_put(him: &mut Surface, his: &NSWindow) {
        let k = him.density();
        let img = picture(64, 64, k, |_, _| 255);
        // The second is behind the menu bar, the last off the left edge.
        for (x, y) in [(100, 300), (100, 4), (-20, 300)] {
            him.present(&img, x, y).unwrap();
            let f = his.frame();
            let top = height() - f.origin.y - f.size.height;
            assert_eq!((f.origin.x, top), (f64::from(x), f64::from(y)));
            assert_eq!((f.size.width, f.size.height), (64.0, 64.0));
        }
        him.hide();
        assert!(!his.isVisible());
    }

    /// By events AppKit is handed here. A real press is a hand test.
    fn the_pointer_is_heard(him: &mut Surface, his: &NSWindow) {
        let app = NSApplication::sharedApplication(main_thread());
        let post = |kind, x: i32, y: i32| {
            let f = his.frame();
            let at = NSPoint::new(
                f64::from(x) - f.origin.x,
                height() - f64::from(y) - f.origin.y,
            );
            let e = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                kind, at, NSEventModifierFlags::empty(), 0.0, his.windowNumber(), None, 0, 1, 1.0,
            )
            .unwrap();
            app.postEvent_atStart(&e, false);
        };
        let img = picture(64, 64, him.density(), |_, _| 255);
        him.present(&img, 100, 300).unwrap();
        post(NSEventType::LeftMouseDown, 110, 310);
        post(NSEventType::LeftMouseDragged, 400, 500);
        post(NSEventType::LeftMouseUp, 401, 501);
        post(NSEventType::RightMouseDown, 110, 310);
        wait(20);
        let (down, up) = (Hand::Down(110, 310), Hand::Up(401, 501));
        assert_eq!(him.hands(), [down, Hand::Move(400, 500), up]);

        // Nobody has the button down, so this release is one that was lost.
        post(NSEventType::LeftMouseDown, 110, 310);
        wait(20);
        assert_eq!(him.hands(), [down], "it may still come");
        wait(80);
        assert_eq!(him.hands(), [Hand::Cancel]);
        post(NSEventType::LeftMouseUp, 110, 310);
        wait(20);
        assert_eq!(him.hands(), [], "and late it is nothing");

        post(NSEventType::LeftMouseDown, 110, 310);
        wait(20);
        him.hide();
        assert_eq!(him.hands(), [down, Hand::Cancel], "hidden in the hand");
    }

    fn a_click_lands_only_where_he_is_drawn(him: &mut Surface, his: &NSWindow) {
        let (me, k) = (his.windowNumber(), him.density());
        // Solid at the left, clear at the right, as faint as can be between.
        let faint = picture(60, 40, k, |x, _| [255, 1, 0][x as usize / 20]);
        let turned = picture(60, 40, k, |x, _| [0, 1, 255][x as usize / 20]);
        for (img, solid, clear) in [(&faint, 10.0, 50.0), (&turned, 50.0, 10.0)] {
            for (x, on_a_window) in [(100, false), (140, true)] {
                him.stands(on_a_window);
                him.present(img, x, 300).unwrap();
                wait(100);
                let hit = |at: f64| hit(f64::from(x) + at, 320.0) == me;
                assert!(hit(solid), "drawn, at {x}");
                assert!(hit(30.0), "drawn, if hardly, at {x}");
                assert!(!hit(clear), "not drawn, at {x}");
            }
        }
        him.hide();
        wait(100);
        assert_ne!(hit(190.0, 320.0), me, "hidden");
    }

    fn what_is_said_of_his_perch(him: &mut Surface, _his: &NSWindow) {
        let stands = Seen::default();
        let nothing = Seen {
            covered: true,
            minimised: false,
        };
        let gone = Seen {
            covered: false,
            minimised: true,
        };
        // Where the player has its window, and whether up or down.
        let told = |(x, y, w, h): Box4, visible, minimised| WindowRect {
            id: "main".into(),
            x,
            y,
            w,
            h,
            group: true,
            shaded: false,
            visible,
            minimised,
            own_desktop: false,
        };
        let say = |him: &mut Surface, now: &WindowRect| {
            him.look(&Spot {
                id: "main",
                rect: PERCH,
                at: AT,
                told: Some(now),
            })
        };
        // Long enough for the window server, and for him to ask again.
        let ask = |him: &mut Surface, now: &WindowRect| {
            wait(300);
            say(him, now)
        };
        let (up, down) = (told(PERCH, true, false), told(PERCH, false, true));
        let look = |him: &mut Surface, what: &str, want: Seen| {
            assert_eq!(ask(him, &up), want, "{what}");
        };
        // His feet end at its top, and his cell a little below that.
        let img = picture(64, 64, him.density(), |_, _| 255);
        let show = |him: &mut Surface| {
            him.stands(true);
            him.present(&img, AT.0 - 32, AT.1 - 54).unwrap();
        };
        show(him);
        look(him, "no player known yet", stands);
        wait(300);
        look(him, "and he stands all the same", stands);
        assert_eq!(ask(him, &down), gone, "the player's word");

        let mut player = Player::start();
        him.player(player.0.id());
        look(him, "on the player's window", stands);

        let front = a_window((150, 150, 80, 200), 0);
        look(him, "another window in front", nothing);
        front.close();
        look(him, "and gone again", stands);
        let on_top = a_window((150, 150, 80, 200), 3);
        look(him, "one that is always on top", stands);
        on_top.close();

        player.tell("new");
        look(him, "closed and opened again", stands);

        // PERCH, a third of its size, as Stage Manager and Mission Control
        // draw a window.
        player.tell("20 420 80 27");
        look(him, "drawn small at the side, just now", stands);
        wait(300);
        look(him, "and staying there", gone);
        him.hide();
        player.tell("20 440 80 27");
        look(him, "small still, and moved", gone);
        look(him, "and staying there again", gone);
        player.tell("60 200 240 80");
        look(him, "back from it, or just passing", gone);
        look(him, "back from it", stands);

        show(him);
        player.tell("away");
        let not_its = a_window(PERCH, 0);
        look(him, "on another desktop, just now", stands);
        wait(300);
        look(him, "and he on this one", nothing);
        not_its.close();
        him.hide();
        look(him, "gone, he waits until he sees it", gone);
        let off = told(PERCH, false, false);
        assert_eq!(ask(him, &off), stands, "not for one switched off");
        player.tell("300 420 240 80");
        let moved = told((300, 420, 240, 80), true, false);
        assert_eq!(ask(him, &moved), gone, "up again at another place");
        assert_eq!(ask(him, &moved), stands, "where the player says it is");

        // Minimised, and up again by the player's word while macOS still draws
        // it small.
        let down = told((300, 420, 240, 80), false, true);
        assert_eq!(say(him, &down), gone);
        assert_eq!(say(him, &moved), gone, "not what was said before");
        assert_eq!(say(him, &down), gone);
        player.tell("300 420 216 72");
        assert_eq!(ask(him, &moved), gone, "known by its number");
        assert_eq!(ask(him, &moved), gone, "however long it takes");
        player.tell("300 420 240 80");
        assert_eq!(ask(him, &moved), gone, "just there");
        assert_eq!(ask(him, &moved), stands, "there");
    }
}
