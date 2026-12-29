//! Where the windows are, on the control pipe (#181, D148).
//!
//! A program outside the player (Cap'n Capy first, D147; an overlay; an LED
//! rig that wants to know where the screen's windows sit) asks `layout` once
//! and then hears `layout_changed`. Both carry the same thing: every window a
//! companion could stand on, in physical pixels (points on a Mac, D247), and
//! the bond graph between the classic three.
//!
//! **Visibility comes from the OS, not from this app's bookkeeping** (D58):
//! what a window reports is what is on screen. That means window getters,
//! which on Windows ask the UI thread and wait for it, so nothing here runs on
//! that thread or under the window manager's lock (D54, D55). The UI thread
//! only *pings*: a send on a channel that never blocks. A thread of this
//! module's own does the looking, at most every 50 ms, and always once more
//! after the last ping, so a drag streams at about 20 events a second and
//! still ends on the true final layout.
//!
//! **Why a window is not visible** the OS cannot always say. Where Main's
//! minimise hides the EQ and the playlist (D182) they are hidden as one that
//! was switched off is (D109), and only the window manager's book tells the
//! two apart.

use crate::bond::{Layout, WindowGraph, WindowId};
use crate::control::Broadcaster;
use crate::platform::{self, OnScreen};
use crate::wm::{self, Wm};
use hp_control::{BondRect, Event, LayoutInfo, WindowRect};
use std::collections::BTreeSet;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

/// The fastest a client hears a drag.
pub(crate) const EVERY: Duration = Duration::from_millis(50);

/// The decorated windows a companion may also stand on (#181, the owner's
/// call). Listed while they exist; never bonded.
const DECORATED: [&str; 5] = ["library", "video", "prep", "visuals", "settings"];

/// A decorated window as the OS reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct Decorated {
    pub id: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub shown: OnScreen,
    pub own_desktop: bool,
}

/// Put a layout into the pipe's words. Pure: the window manager's rectangles
/// and bonds, which classic windows are shaded, what has become of each, and
/// the decorated windows the OS reported.
pub fn describe(
    layout: &Layout,
    graph: &WindowGraph,
    shaded: &BTreeSet<WindowId>,
    shown: &dyn Fn(WindowId) -> OnScreen,
    decorated: &[Decorated],
) -> LayoutInfo {
    let mut windows: Vec<WindowRect> = wm::CLASSIC
        .iter()
        .filter_map(|id| {
            let r = layout.get(id)?;
            Some(WindowRect {
                id: wm::label_of(*id).into(),
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
                group: true,
                shaded: shaded.contains(id),
                visible: shown(*id) == OnScreen::Up,
                minimised: shown(*id) == OnScreen::Minimised,
                own_desktop: false,
            })
        })
        .collect();
    windows.extend(decorated.iter().map(|d| WindowRect {
        id: d.id.clone(),
        x: d.x,
        y: d.y,
        w: d.w,
        h: d.h,
        group: false,
        shaded: false,
        visible: d.shown == OnScreen::Up,
        minimised: d.shown == OnScreen::Minimised,
        own_desktop: d.own_desktop,
    }));
    let bonds = graph
        .bonds
        .iter()
        .map(|b| BondRect {
            a: wm::label_of(b.a).into(),
            b: wm::label_of(b.b).into(),
            edge: wm::edge_name(b.edge).into(),
            span: [b.span.0, b.span.1],
        })
        .collect();
    LayoutInfo { windows, bonds }
}

/// By the OS's account. A window there is not is not on the screen.
fn on_screen(app: &AppHandle, label: &str) -> OnScreen {
    app.get_webview_window(label)
        .map_or(OnScreen::Off, |w| platform::platform().on_screen(&w))
}

/// Hidden with Main's minimise is minimised with it (D182).
fn or_put_away(shown: OnScreen, put_away: bool) -> OnScreen {
    match shown {
        OnScreen::Off if put_away => OnScreen::Minimised,
        shown => shown,
    }
}

/// The layout now. **Never call this on the UI thread**: the getters wait for
/// it (see the module doc).
pub fn current(app: &AppHandle) -> LayoutInfo {
    let (layout, graph, shaded, mut put_away) = {
        let state = app.state::<Wm>();
        let s = state.0.lock().unwrap();
        let put_away = s.put_away.clone();
        (
            s.layout.clone(),
            s.graph.clone(),
            s.shaded.clone(),
            put_away,
        )
    }; // The lock is let go before any window is asked anything (D54).
    let decorated: Vec<Decorated> = DECORATED
        .iter()
        .filter_map(|label| {
            let w = app.get_webview_window(label)?;
            let (pos, size) = platform::outer_rect_of(&w)?;
            Some(Decorated {
                id: (*label).into(),
                x: pos.x,
                y: pos.y,
                w: size.width as i32,
                h: size.height as i32,
                shown: on_screen(app, label),
                own_desktop: platform::platform().own_desktop(&w),
            })
        })
        .collect();
    let classic = wm::CLASSIC.map(|id| (id, on_screen(app, wm::label_of(id))));
    // Read again: a satellite is written down before it is hidden, and struck
    // off before it is shown. So one found hidden by a minimise, or a restore,
    // that came in the middle of this is in one of the two, and is never taken
    // for one that was switched off.
    put_away.extend(&app.state::<Wm>().0.lock().unwrap().put_away);
    let shown = |id| {
        let found = classic.iter().find(|(has, _)| *has == id);
        or_put_away(found.map_or(OnScreen::Off, |f| f.1), put_away.contains(&id))
    };
    describe(&layout, &graph, &shaded, &shown, &decorated)
}

/// The way in: something may have moved, shown, hidden, shaded or bonded.
/// With it, the windows that are on their way down.
pub struct Pinger(Sender<()>, Mutex<BTreeSet<String>>);

/// The windows the system says are going down (`follow_windows`), taken.
fn going(app: &AppHandle) -> BTreeSet<String> {
    let p = app.state::<Pinger>();
    let mut going = std::mem::take(&mut *p.1.lock().unwrap());
    if !going.is_empty() {
        let state = app.state::<Wm>();
        let s = state.0.lock().unwrap();
        going.extend(s.put_away.iter().map(|id| wm::label_of(*id).into()));
    }
    going
}

/// The last layout with these windows minimised, or none where that says
/// nothing new.
fn gone_down(told: &LayoutInfo, going: &BTreeSet<String>) -> Option<LayoutInfo> {
    let mut now = told.clone();
    for w in now.windows.iter_mut() {
        if w.visible && going.contains(&w.id) {
            w.visible = false;
            w.minimised = true;
        }
    }
    (now != *told).then_some(now)
}

/// Say the layout may have changed. Cheap and never blocks, so it is safe
/// from the UI thread and from inside a window event handler.
pub fn ping(app: &AppHandle) {
    if let Some(p) = app.try_state::<Pinger>() {
        let _ = p.0.send(());
    }
}

/// Start the thread that turns pings into `layout_changed`. After the
/// broadcaster and the window manager are managed.
pub fn spawn(app: &AppHandle) {
    let (tx, rx) = channel();
    app.manage(Pinger(tx, Mutex::default()));
    let told = app.clone();
    platform::platform().follow_windows(Box::new(move |down| {
        let of = |down| {
            let all = told.webview_windows().into_iter();
            let mut its = all.filter(|(_, w)| platform::handle_of(w) == down);
            its.next().map(|(label, _)| label)
        };
        if let Some(label) = down.and_then(of) {
            told.state::<Pinger>().1.lock().unwrap().insert(label);
        }
        ping(&told);
    }));
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("hp-layout".into())
        .spawn(move || run(app, rx));
    if let Err(e) = spawned {
        eprintln!("layout_changed will not be sent: {e}");
    }
}

fn run(app: AppHandle, rx: Receiver<()>) {
    let mut told: Option<LayoutInfo> = None;
    let mut sent_at: Option<Instant> = None;
    // A window on its way into a Mac's Dock keeps the UI thread for half a
    // second, and with it any look. So that much is told without one.
    let tell_going = |told: &mut Option<LayoutInfo>| {
        let going = going(&app);
        if let Some(now) = told.as_ref().and_then(|t| gone_down(t, &going)) {
            app.state::<Broadcaster>()
                .send(&Event::LayoutChanged(now.clone()));
            *told = Some(now);
        }
    };
    // Wait for a ping; then hold until 50 ms have passed since the last send,
    // taking every ping that arrives meanwhile; then look once and tell.
    while rx.recv().is_ok() {
        tell_going(&mut told);
        if let Some(due) = sent_at.map(|t| t + EVERY) {
            loop {
                let left = due.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                match rx.recv_timeout(left) {
                    Ok(()) => tell_going(&mut told),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        }
        while rx.try_recv().is_ok() {}
        sent_at = Some(Instant::now());
        if !app.state::<Broadcaster>().has_clients() {
            // Nobody is listening, so nothing is asked of the windows; the
            // next client asks `layout` for where things stand.
            told = None;
            continue;
        }
        let now = current(&app);
        if told.as_ref() != Some(&now) {
            app.state::<Broadcaster>()
                .send(&Event::LayoutChanged(now.clone()));
            told = Some(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bond::{Bond, Edge, Rect};
    use crate::wm::{EQ, MAIN, PLAYLIST};

    #[test]
    fn the_classic_three_bond_and_a_decorated_window_stands_apart() {
        let mut layout = Layout::new();
        layout.insert(MAIN, Rect::new(420, 300, 550, 232));
        layout.insert(EQ, Rect::new(420, 532, 550, 232));
        layout.insert(PLAYLIST, Rect::new(420, 764, 550, 28));
        let mut graph = WindowGraph::default();
        graph
            .bonds
            .push(Bond::new(MAIN, EQ, Edge::Bottom, (420, 970)));
        // Stored canonically: eq's top is main's bottom, whichever way round
        // it was made.
        graph
            .bonds
            .push(Bond::new(PLAYLIST, EQ, Edge::Top, (420, 970)));
        let shaded: BTreeSet<WindowId> = [PLAYLIST].into_iter().collect();
        let library = Decorated {
            id: "library".into(),
            x: -1200,
            y: 80,
            w: 916,
            h: 659,
            shown: OnScreen::Minimised,
            own_desktop: false,
        };
        let visuals = Decorated {
            id: "visuals".into(),
            x: 0,
            y: 0,
            w: 1680,
            h: 1050,
            shown: OnScreen::Up,
            own_desktop: true,
        };

        let shown = |id| match id {
            EQ => OnScreen::Off,
            _ => OnScreen::Up,
        };
        let info = describe(&layout, &graph, &shaded, &shown, &[library, visuals]);
        let ids: Vec<(&str, [bool; 5])> = info
            .windows
            .iter()
            .map(|w| {
                let is = [w.group, w.shaded, w.visible, w.minimised, w.own_desktop];
                (w.id.as_str(), is)
            })
            .collect();
        assert_eq!(
            ids,
            [
                ("main", [true, false, true, false, false]),
                ("eq", [true, false, false, false, false]),
                ("playlist", [true, true, true, false, false]),
                ("library", [false, false, false, true, false]),
                ("visuals", [false, false, true, false, true]),
            ]
        );
        assert_eq!(info.windows[3].x, -1200, "physical, even off to the left");
        let bonds: Vec<(&str, &str, &str, [i32; 2])> = info
            .bonds
            .iter()
            .map(|b| (b.a.as_str(), b.b.as_str(), b.edge.as_str(), b.span))
            .collect();
        assert_eq!(
            bonds,
            [
                ("main", "eq", "bottom", [420, 970]),
                ("eq", "playlist", "bottom", [420, 970]),
            ]
        );
    }

    #[test]
    fn a_window_the_manager_has_not_placed_is_left_out() {
        let mut layout = Layout::new();
        layout.insert(MAIN, Rect::new(0, 0, 275, 116));
        let info = describe(
            &layout,
            &WindowGraph::default(),
            &BTreeSet::new(),
            &|_| OnScreen::Up,
            &[],
        );
        assert_eq!(info.windows.len(), 1);
        assert!(info.bonds.is_empty());
    }

    /// The EQ hidden by Main's minimise and the EQ switched off are the same
    /// to the system (D109, D182), and not to somebody standing on it (D166).
    #[test]
    fn hidden_with_main_is_minimised_and_switched_off_is_not() {
        assert_eq!(or_put_away(OnScreen::Off, true), OnScreen::Minimised);
        assert_eq!(or_put_away(OnScreen::Off, false), OnScreen::Off);
        // Back already, and not struck off yet.
        assert_eq!(or_put_away(OnScreen::Up, true), OnScreen::Up);
        let minimised = OnScreen::Minimised;
        assert_eq!(or_put_away(minimised, false), minimised);
    }

    #[test]
    fn a_window_going_down_is_told_of_once_and_no_other_is_touched() {
        let mut layout = Layout::new();
        layout.insert(MAIN, Rect::new(0, 0, 275, 116));
        layout.insert(EQ, Rect::new(0, 116, 275, 116));
        layout.insert(PLAYLIST, Rect::new(400, 0, 275, 116));
        let (graph, shaded) = (WindowGraph::default(), BTreeSet::new());
        let shown = |id| match id {
            EQ => OnScreen::Off,
            _ => OnScreen::Up,
        };
        let told = describe(&layout, &graph, &shaded, &shown, &[]);
        let going = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect();
        assert_eq!(gone_down(&told, &going(&[])), None);
        let now = gone_down(&told, &going(&["main", "eq"])).unwrap();
        let after: Vec<[bool; 2]> = now
            .windows
            .iter()
            .map(|w| [w.visible, w.minimised])
            .collect();
        // The EQ was switched off before, and is not coming back with Main.
        assert_eq!(after, [[false, true], [false, false], [true, false]]);
        assert_eq!(gone_down(&now, &going(&["main"])), None, "said already");
    }
}
