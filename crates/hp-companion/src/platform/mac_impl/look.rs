//! What the window server says of the player's window he is on (D166): whether
//! another is in front of it under his feet, and whether it is on the desktop
//! in front, where the layout has it. By its list of windows, which needs no
//! permission, and its own hit test.
//!
//! Whether that window is minimised is the player's word (`Spot::told`): to
//! another program one that is minimised, hidden or closed is the same.

use std::time::{Duration, Instant};

use objc2::MainThreadOnly;
use objc2_app_kit::NSWindow;
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGRect,
};
use objc2_core_graphics::{
    kCGWindowBounds, kCGWindowIsOnscreen, kCGWindowLayer, kCGWindowNumber, kCGWindowOwnerPID,
    CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption,
};
use objc2_foundation::NSPoint;

use super::first_height;
use crate::brain::{Seen, Spot};

/// How far (points, each edge) a window may be from the layout's rectangle and
/// still be the one it describes, where it says: rounding, no more.
const SLACK: i32 = 4;
/// Asking takes a quarter of a millisecond, most of what he costs, so it is
/// not done at every tick: this often, which is four times while he makes up
/// his mind that he is standing on nothing.
const LOOK_EVERY: Duration = Duration::from_millis(90);
/// And this often while his window is not in front of anybody, when every
/// window there is may have to be gone through.
const SEARCH_EVERY: Duration = Duration::from_millis(250);
/// Something is where the layout does not have it, and stays there, for this
/// long before it is believed: a window that is dragged or sized is ahead of
/// the layout too, but does not keep still, and changing desktops takes a while.
const ASTRAY: Duration = Duration::from_millis(500);
/// And back where the layout has it for this long, which is two looks, it is
/// not just passing.
const SETTLED: Duration = Duration::from_millis(80);

const STANDS: Seen = Seen {
    covered: false,
    minimised: false,
};
/// Nothing under his feet.
const NOTHING: Seen = Seen {
    covered: true,
    minimised: false,
};
/// Gone from under him, and he with it.
const GONE: Seen = Seen {
    covered: false,
    minimised: true,
};

type Box4 = (i32, i32, i32, i32);

/// A window in the window server's list.
#[derive(Clone, Copy, Debug)]
struct Listed {
    number: u32,
    pid: i32,
    layer: i32,
    rect: Box4,
    /// Drawn on the desktop in front, or on one of them with several displays.
    /// Not where another window covers it, which makes no difference.
    in_front: bool,
}

impl Listed {
    fn read(w: &CFDictionary<CFString, CFType>) -> Option<Listed> {
        let number = |key: &CFString| w.get(key)?.downcast_ref::<CFNumber>()?.as_i32();
        // SAFETY: constants of Core Graphics.
        let (id, pid, layer, bounds, drawn) = unsafe {
            (
                kCGWindowNumber,
                kCGWindowOwnerPID,
                kCGWindowLayer,
                kCGWindowBounds,
                kCGWindowIsOnscreen,
            )
        };
        let bounds = w.get(bounds)?;
        let mut r = CGRect::default();
        // SAFETY: the rectangle is ours, and what is not one is refused.
        unsafe { CGRectMakeWithDictionaryRepresentation(bounds.downcast_ref(), &mut r) }
            .then_some(())?;
        let r = [r.origin.x, r.origin.y, r.size.width, r.size.height].map(|v| v.round() as i32);
        Some(Listed {
            number: u32::try_from(number(id)?).ok()?,
            pid: number(pid)?,
            layer: number(layer)?,
            rect: r.into(),
            // Not there at all for one that is not.
            in_front: w
                .get(drawn)
                .and_then(|d| Some(d.downcast_ref::<CFBoolean>()?.as_bool()))
                .unwrap_or(false),
        })
    }
}

fn list(of: CGWindowListOption, number: u32) -> Vec<Listed> {
    let Some(list) = CGWindowListCopyWindowInfo(of, number) else {
        return Vec::new();
    };
    // SAFETY: an array of dictionaries whose keys are strings, by CGWindow.h.
    let list: CFRetained<CFArray<CFDictionary<CFString, CFType>>> =
        unsafe { CFRetained::cast_unchecked(list) };
    list.iter().filter_map(|w| Listed::read(&w)).collect()
}

/// One window by its number, on whichever desktop. `None` once it is closed,
/// and for one that is hidden or minimised.
fn by_number(number: u32) -> Option<Listed> {
    list(CGWindowListOption::OptionIncludingWindow, number)
        .first()
        .copied()
}

/// How far a window is from the layout's rectangle, all four edges together,
/// or `None` when it is not there.
fn off_by((x, y, w, h): Box4, (lx, ly, lw, lh): Box4) -> Option<i32> {
    let off = [x - lx, y - ly, x + w - lx - lw, y + h - ly - lh].map(i32::abs);
    off.iter().all(|d| *d <= SLACK).then(|| off.iter().sum())
}

fn holds((x, y, w, h): Box4, at: (i32, i32)) -> bool {
    (x..x + w).contains(&at.0) && (y..y + h).contains(&at.1)
}

/// Where his window is.
#[derive(Clone, Copy, Debug)]
enum Perch {
    /// On the desktop in front, if not always where the layout has it: in
    /// Stage Manager's strip (D257) and in Mission Control it is drawn
    /// somewhere else.
    Here(Listed),
    /// The player has it, and not on the desktop in front.
    Elsewhere,
    /// None of the player's windows is known to be it: one that is opening, or
    /// that was drawn somewhere else already when he came to it.
    Unknown,
}

/// The perch he is on, as last looked at.
struct Found {
    id: String,
    /// Its number, once it was found, which it keeps wherever it is drawn.
    number: Option<u32>,
    /// Where it is drawn on the desktop in front, or `None` for not at all,
    /// and since when, while that matters.
    drawn: Option<(Option<Box4>, Instant)>,
    said: Seen,
    /// What was said holds until then.
    until: Instant,
}

#[derive(Default)]
pub struct Looker {
    /// The player's process: its windows are the ones he stands on.
    player: Option<i32>,
    found: Option<Found>,
}

impl Looker {
    pub fn of(player: u32) -> Looker {
        Looker {
            player: i32::try_from(player).ok(),
            found: None,
        }
    }

    /// He is off it. Back on it, it is looked for afresh.
    pub fn look_away(&mut self) {
        self.found = None;
    }

    pub fn look(&mut self, spot: &Spot, him: &NSWindow) -> Seen {
        // Down, or closed: which, the player says, and there is nothing to see.
        let Some(told) = spot.told.filter(|w| w.visible) else {
            let down = spot.told.is_some_and(|w| w.minimised);
            // Its number it keeps while it is down, and is known by it if it
            // comes back drawn small.
            self.found = self.found.take().filter(|f| down && f.id == spot.id);
            if let Some(f) = &mut self.found {
                f.drawn = None;
                f.until = Instant::now();
            }
            return if down { GONE } else { STANDS };
        };
        let now = Instant::now();
        let mut f = match self.found.take() {
            Some(f) if f.id == spot.id && now < f.until => {
                let said = f.said;
                self.found = Some(f);
                return said;
            }
            Some(f) if f.id == spot.id => f,
            _ => Found {
                id: spot.id.into(),
                number: None,
                drawn: None,
                said: STANDS,
                until: now,
            },
        };
        let rect = (told.x, told.y, told.w, told.h);
        let perch = match f.number.and_then(by_number) {
            Some(w) if w.in_front => Perch::Here(w),
            Some(_) => Perch::Elsewhere,
            // A window closed and opened again is another to the window server.
            None => self.find(rect),
        };
        if let Perch::Here(w) = perch {
            f.number = Some(w.number);
        }
        f.said = if him.isVisible() {
            f.under_him(perch, rect, spot.at, him, now)
        } else {
            f.back(perch, rect, now)
        };
        // With no player to look for he does what he did before D166.
        if self.player.is_none() {
            f.said = STANDS;
        }
        let here = matches!(perch, Perch::Here(_));
        f.until = now + if here { LOOK_EVERY } else { SEARCH_EVERY };
        self.found.insert(f).said
    }

    /// The player's window at the layout's rectangle, and where it is.
    fn find(&self, rect: Box4) -> Perch {
        let nearest = |of| {
            list(of, 0)
                .into_iter()
                .filter(|w| Some(w.pid) == self.player)
                .filter_map(|w| Some((off_by(w.rect, rect)?, w)))
                .min_by_key(|(off, _)| *off)
                .map(|(_, w)| w)
        };
        match nearest(CGWindowListOption::OptionOnScreenOnly) {
            Some(w) => Perch::Here(w),
            None if nearest(CGWindowListOption::OptionAll).is_some() => Perch::Elsewhere,
            None => Perch::Unknown,
        }
    }
}

impl Found {
    /// He is drawn: whether his window is still under him.
    fn under_him(
        &mut self,
        perch: Perch,
        rect: Box4,
        at: (i32, i32),
        him: &NSWindow,
        now: Instant,
    ) -> Seen {
        let me = u32::try_from(him.windowNumber()).ok();
        let here = me.and_then(by_number).is_some_and(|w| w.in_front);
        match perch {
            Perch::Here(w) if here && off_by(w.rect, rect).is_some() => {
                self.drawn = None;
                if in_front(&w, at, him) {
                    NOTHING
                } else {
                    STANDS
                }
            }
            // Put aside: the layout has it where it was. Or taken to another
            // desktop, and he is on the one it left. He goes, to come back
            // where it is.
            Perch::Here(w) if self.still(Some(w.rect), now) >= ASTRAY => GONE,
            Perch::Here(_) => STANDS,
            // On a desktop that is not in front, and it with him.
            _ if !here => {
                self.drawn = None;
                STANDS
            }
            // He was put down on an edge the layout has and this desktop has
            // not. There is nothing under him.
            _ if self.still(None, now) >= ASTRAY => NOTHING,
            _ => STANDS,
        }
    }

    /// He is gone with his window: whether it is back. Not before it is where
    /// the layout has it, or he would stand in the air there while it is on its
    /// way, and whenever its picture in the strip moves.
    fn back(&mut self, perch: Perch, rect: Box4, now: Instant) -> Seen {
        match perch {
            Perch::Here(w) => {
                let settled = self.still(Some(w.rect), now) >= SETTLED;
                if settled && off_by(w.rect, rect).is_some() {
                    STANDS
                } else {
                    GONE
                }
            }
            Perch::Elsewhere => GONE,
            Perch::Unknown => STANDS,
        }
    }

    /// For how long it has been drawn there.
    fn still(&mut self, there: Option<Box4>, now: Instant) -> Duration {
        let since = match self.drawn {
            Some((was, since)) if was == there => since,
            _ => now,
        };
        self.drawn = Some((there, since));
        now - since
    }
}

/// The window a click at `at` would reach, of those behind `below`, or of all.
fn window_at(at: (i32, i32), below: isize, him: &NSWindow) -> Option<u32> {
    let (x, y) = (f64::from(at.0) + 0.5, f64::from(at.1) + 0.5);
    let at = NSPoint::new(x, first_height() - y);
    let n = NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(at, below, him.mtm());
    u32::try_from(n).ok().filter(|n| *n != 0)
}

/// Whether another window is in front of `perch` where his feet are. Not one
/// above the ordinary layer: a menu, a tooltip, the Dock, the rolled-up player
/// and whatever else is kept on top are in his, and not something the player
/// went behind (D166).
fn in_front(perch: &Listed, at: (i32, i32), him: &NSWindow) -> bool {
    let me = him.windowNumber();
    let mut top = window_at(at, 0, him);
    if top.is_some_and(|t| t as isize == me) {
        top = window_at(at, me, him);
    }
    let Some(top) = top.filter(|t| *t != perch.number) else {
        return false;
    };
    // A window that can be sized is hit a little outside its edges too, and a
    // round corner of his own lets the one behind it through.
    by_number(top).is_some_and(|w| w.layer == 0 && holds(w.rect, at))
        && list(CGWindowListOption::OptionOnScreenAboveWindow, perch.number)
            .iter()
            .any(|w| w.number == top)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_is_known_by_its_four_edges() {
        let main = (603, 144, 550, 232);
        assert_eq!(off_by(main, main), Some(0));
        assert_eq!(off_by((605, 143, 550, 232), main), Some(6));
        assert_eq!(off_by((608, 144, 550, 232), main), None, "moved");
        assert_eq!(off_by((603, 144, 550, 28), main), None, "rolled up");
        assert_eq!(off_by((603, 144, 180, 76), main), None, "in the strip");
    }

    #[test]
    fn a_window_holds_its_first_row_and_not_the_one_after_its_last() {
        let w = (100, 200, 50, 20);
        assert!(holds(w, (100, 200)) && holds(w, (149, 219)));
        assert!(!holds(w, (150, 200)) && !holds(w, (100, 220)) && !holds(w, (99, 200)));
    }
}
