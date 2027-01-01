//! His window on Linux: an X11 client under XWayland on a Wayland desktop, or
//! on an X session, as the player is (D181, D241). A 32-bit window drawn from
//! the same premultiplied pixels as on Windows, so his outline is his own.
//!
//! - **Override-redirect**: the window manager leaves him alone. He is never
//!   given the keyboard, not even when he is clicked or carried (#191, #192),
//!   has no taskbar button and no Alt+Tab entry, is above every other window
//!   (D166), and stands exactly where he is put, where a managed window would
//!   be kept inside the work area (D182).
//! - **Clickable only where he is.** X hit-tests a window by its input shape,
//!   so his is cut to the pixels that are not wholly transparent, and the
//!   empty corners of his cell let the mouse through (D156).
//! - A press grabs the pointer until it is released, by X's own rule, so a
//!   drag keeps going when the pointer runs ahead of him.
//!
//! **What X cannot see:** on a Wayland desktop the windows of Wayland programs
//! are not X's, so one of those in front of the window he stands on is not
//! something `look` can find, and he stays where he is (D241). A window of
//! another X program, or another of the player's, is seen as on Windows.
//!
//! The connection belongs to the thread that makes his window and runs his
//! clock. The sockets, and the only-one-of-him, are in `platform/session.rs`.

use crate::brain::{Hand, Seen, Spot};
use crate::perch::Rect;
use crate::sprite::Bgra;
use std::rc::Rc;
use std::time::{Duration, Instant};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    AtomEnum, ButtonIndex, ChangeWindowAttributesAux, ClipOrdering, ColormapAlloc,
    ConfigureWindowAux, ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask, Gcontext,
    ImageFormat, MapState, Pixmap, PropMode, Rectangle, StackMode, VisualClass, Visualid, Window,
    WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::NONE;

#[cfg(test)]
pub use super::session::endpoint;
pub use super::session::{is_stream, only_one, open_pipe, pipe_server, Leave};

/// A player's window not found for his perch is looked for again this often:
/// a layout can be a moment behind the screen.
const LOOK_AGAIN: Duration = Duration::from_secs(1);
/// How far (physical pixels, each edge) a window's own rectangle may be from
/// the layout's and still be the one it describes: rounding, no more.
const SLACK: i32 = 4;
/// Not looked at for this long, a window found for his perch is not the one he
/// is on now, though it is where it was: he has been off it and is back.
const BEEN_OFF: Duration = Duration::from_secs(1);
/// The windows Main's minimise hides, having no taskbar button to go to
/// (D182). Any other that leaves the screen was closed, or put in the tray.
const HIDDEN_WITH_MAIN: [&str; 2] = ["eq", "playlist"];
/// How long one of those that has just left the screen is given to turn out to
/// have gone with Main. The player hides it and minimises Main in
/// one go; Mutter marks Main minimised a few milliseconds later.
const GOING_DOWN: Duration = Duration::from_millis(150);
/// Main's title, which the player gives it and nothing changes (`wm.rs`).
const MAIN_TITLE: &str = "hurricane-party — main";

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        UTF8_STRING,
        WM_STATE,
        _NET_WM_NAME,
        _NET_WM_PID,
        _NET_WM_STATE,
        _NET_WM_STATE_ABOVE,
        _NET_WM_STATE_HIDDEN,
        _NET_WM_DESKTOP,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_DOCK,
        _NET_CLIENT_LIST,
        _NET_CURRENT_DESKTOP,
        _NET_FRAME_EXTENTS,
        _NET_WORKAREA,
    }
}

/// The X server, as he talks to it.
struct Desk {
    conn: RustConnection,
    root: Window,
    screen: usize,
    atoms: Atoms,
}

thread_local! {
    /// One connection for the thread his window and his clock are on. `None`
    /// when there is no X server to talk to.
    static DESK: Option<Rc<Desk>> = Desk::open().map(Rc::new);
}

fn desk() -> Option<Rc<Desk>> {
    DESK.with(Clone::clone)
}

impl Desk {
    fn open() -> Option<Desk> {
        let (conn, screen) = x11rb::connect(None).ok()?;
        let atoms = Atoms::new(&conn).ok()?.reply().ok()?;
        let root = conn.setup().roots[screen].root;
        Some(Desk {
            conn,
            root,
            screen,
            atoms,
        })
    }

    /// A property of 32-bit numbers. Empty when the window does not have it,
    /// or is gone.
    fn numbers(&self, w: Window, prop: u32) -> Vec<u32> {
        self.conn
            .get_property(false, w, prop, AtomEnum::ANY, 0, 4096)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(Iterator::collect))
            .unwrap_or_default()
    }

    fn number(&self, w: Window, prop: u32) -> Option<u32> {
        self.numbers(w, prop).first().copied()
    }

    fn title(&self, w: Window) -> Vec<u8> {
        let a = &self.atoms;
        self.conn
            .get_property(false, w, a._NET_WM_NAME, a.UTF8_STRING, 0, 1024)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.value)
            .unwrap_or_default()
    }

    /// Whether the window is on X's screen. `None` when there is no such
    /// window any more.
    fn viewable(&self, w: Window) -> Option<bool> {
        let attrs = self.conn.get_window_attributes(w).ok()?.reply().ok()?;
        Some(attrs.map_state == MapState::VIEWABLE)
    }

    /// Whether the window is minimised, wherever it is. Not by its map state,
    /// since Mutter keeps a minimised X window mapped. By ICCCM's `WM_STATE`,
    /// IconicState (3), but Mutter says that of a window on a workspace that
    /// is not showing as well; EWMH's word for the one and not the other is
    /// `_NET_WM_STATE_HIDDEN`.
    fn minimised(&self, w: Window) -> bool {
        self.numbers(w, self.atoms._NET_WM_STATE)
            .contains(&self.atoms._NET_WM_STATE_HIDDEN)
            || (self.number(w, self.atoms.WM_STATE) == Some(3) && !self.elsewhere(w))
    }

    /// Whether the window is on a workspace that is not the one showing. One
    /// on every workspace says so with the largest number there is. Mutter
    /// does not say which is showing until it first changes, and starts on
    /// the first.
    fn elsewhere(&self, w: Window) -> bool {
        let on = self.number(w, self.atoms._NET_WM_DESKTOP);
        on.is_some_and(|on| on != u32::MAX && on != self.workspace())
    }

    fn workspace(&self) -> u32 {
        self.number(self.root, self.atoms._NET_CURRENT_DESKTOP)
            .unwrap_or(0)
    }

    fn children(&self, w: Window) -> Vec<Window> {
        self.conn
            .query_tree(w)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.children)
            .unwrap_or_default()
    }

    /// The window under the root that holds `w`: itself, or the frame the
    /// window manager put around it.
    fn top_of(&self, w: Window) -> Option<Window> {
        let mut w = w;
        loop {
            let tree = self.conn.query_tree(w).ok()?.reply().ok()?;
            if tree.parent == self.root || tree.parent == NONE {
                return Some(w);
            }
            w = tree.parent;
        }
    }

    /// The program's own window in a top-level one: itself, or what the
    /// window manager's frame is around. ICCCM's mark of a managed window is
    /// `WM_STATE`; `None` for one nobody manages, a menu or a tooltip.
    fn client_in(&self, top: Window) -> Option<Window> {
        let managed = |w: &Window| self.number(*w, self.atoms.WM_STATE).is_some();
        if managed(&top) {
            return Some(top);
        }
        let inside = self.children(top);
        inside
            .iter()
            .copied()
            .find(managed)
            .or_else(|| inside.iter().flat_map(|w| self.children(*w)).find(managed))
    }

    /// The top-level window a click at this point would reach, and so not one
    /// whose input shape leaves the point out: X's own hit test.
    fn window_at(&self, (x, y): (i32, i32)) -> Option<Window> {
        let r = self
            .conn
            .translate_coordinates(self.root, self.root, x as i16, y as i16)
            .ok()?
            .reply()
            .ok()?;
        (r.child != NONE).then_some(r.child)
    }

    /// Always on top, so in his layer and not something the player went
    /// behind (D166): a window kept above the rest, the dock or the bar, or
    /// one the window manager has no hand in, a menu or a tooltip.
    fn pinned(&self, top: Window) -> bool {
        let a = &self.atoms;
        let Some(client) = self.client_in(top) else {
            return true;
        };
        self.numbers(client, a._NET_WM_STATE)
            .contains(&a._NET_WM_STATE_ABOVE)
            || self
                .numbers(client, a._NET_WM_WINDOW_TYPE)
                .contains(&a._NET_WM_WINDOW_TYPE_DOCK)
    }

    /// The windows of process `pid`, whatever state they are in: the window
    /// manager's list, and the root's own children for one it does not keep
    /// there (hidden, or never managed).
    fn windows_of(&self, pid: u32) -> Vec<Window> {
        let mut all = self.numbers(self.root, self.atoms._NET_CLIENT_LIST);
        for w in self.children(self.root) {
            if !all.contains(&w) {
                all.push(w);
            }
        }
        all.retain(|w| self.number(*w, self.atoms._NET_WM_PID) == Some(pid));
        all
    }

    /// Where the window is with the frame drawn around it, which is where the
    /// player says it is: left, top, width and height.
    fn rect_of(&self, w: Window) -> Option<[i32; 4]> {
        let size = self.conn.get_geometry(w).ok()?.reply().ok()?;
        let at = self
            .conn
            .translate_coordinates(w, self.root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        let edges = self.numbers(w, self.atoms._NET_FRAME_EXTENTS);
        let [l, r, t, b] = match edges[..] {
            [l, r, t, b] => [l as i32, r as i32, t as i32, b as i32],
            _ => [0; 4],
        };
        Some([
            at.dst_x as i32 - l,
            at.dst_y as i32 - t,
            size.width as i32 + l + r,
            size.height as i32 + t + b,
        ])
    }

    /// The player's window that is up at `rect`, the layout's rectangle for
    /// it, or the nearest within `SLACK` on every edge. Only the player's own
    /// process, so a maximised library is never mistaken for another app
    /// maximised beside it.
    fn player_window(&self, pid: u32, rect: (i32, i32, i32, i32)) -> Option<Window> {
        self.windows_of(pid)
            .into_iter()
            .filter(|w| self.viewable(*w) == Some(true) && !self.minimised(*w))
            .filter_map(|w| Some((off_by(self.rect_of(w)?, rect)?, w)))
            .min_by_key(|(off, _)| *off)
            .map(|(_, w)| w)
    }

    /// Whether the player's Main is minimised. Its minimise hides the EQ and
    /// the playlist with it, since Mutter will not minimise a window that has
    /// no taskbar button (D182).
    fn main_is_down(&self, pid: u32) -> bool {
        self.windows_of(pid)
            .into_iter()
            .any(|w| self.title(w) == MAIN_TITLE.as_bytes() && self.minimised(w))
    }
}

/// How far a window's rectangle is from the layout's, all four edges together,
/// or `None` when it is not the window the layout means.
fn off_by([l, t, w, h]: [i32; 4], (x, y, want_w, want_h): (i32, i32, i32, i32)) -> Option<i32> {
    let off = [l - x, t - y, l + w - (x + want_w), t + h - (y + want_h)].map(i32::abs);
    off.iter().all(|d| *d <= SLACK).then(|| off.iter().sum())
}

/// Physical pixels everywhere: under X they are X's own, which is what the
/// player's layout is in (D182). Nothing to set.
pub fn init() {}

/// The parts of him that catch the pointer: every pixel that is not wholly
/// transparent, as runs along each row, rows that are alike joined into one.
/// In the order X calls banded, which it is told so it does not sort them.
fn outline(img: &Bgra) -> Vec<Rectangle> {
    let w = img.w as usize;
    let mut out: Vec<Rectangle> = Vec::new();
    // Where the last row's runs start in `out`, to grow them by a row.
    let mut last = 0;
    for (y, row) in img.px.chunks_exact(w * 4).enumerate() {
        let solid = |x: usize| x < w && row[x * 4 + 3] != 0;
        let mut runs: Vec<(i16, u16)> = Vec::new();
        let mut x = 0;
        while x < w {
            let from = x;
            while solid(x) {
                x += 1;
            }
            if x > from {
                runs.push((from as i16, (x - from) as u16));
            }
            x += 1;
        }
        let above = &mut out[last..];
        let joined = !runs.is_empty()
            && above.len() == runs.len()
            && above
                .iter()
                .zip(&runs)
                .all(|(r, run)| (r.x, r.width) == *run && r.y as usize + r.height as usize == y);
        if joined {
            above.iter_mut().for_each(|r| r.height += 1);
            continue;
        }
        last = out.len();
        out.extend(runs.into_iter().map(|(x, width)| Rectangle {
            x,
            y: y as i16,
            width,
            height: 1,
        }));
    }
    out
}

pub struct Surface {
    desk: Rc<Desk>,
    win: Window,
    gc: Gcontext,
    /// What is drawn, kept on the server at its own size, to put back when X
    /// asks for it.
    drawn: Option<(Pixmap, Bgra)>,
    shown: bool,
    /// The button is down on him.
    pressed: bool,
    /// It was when he was hidden, and he has still to be told he is let go.
    dropped: bool,
    /// The player's process: its windows are the ones he stands on.
    player: Option<u32>,
    /// The player's window found for his perch, kept while he is on it.
    perch: Option<Found>,
}

/// The window found for a layout id and rectangle, or none, and when.
struct Found {
    id: String,
    rect: (i32, i32, i32, i32),
    win: Option<Window>,
    /// The frame around it, when it has one.
    top: Option<Window>,
    /// It was on screen when last looked at.
    up: bool,
    /// It has been on the workspace that is showing since he got on it.
    here: bool,
    /// When it was found, and when it was last looked at.
    at: Instant,
    looked: Instant,
}

/// What a request can come back with: the connection gone, or a refusal.
fn said(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl Surface {
    pub fn new() -> Result<Surface, String> {
        let desk = desk().ok_or("no X server to draw on (is DISPLAY set?)")?;
        let c = &desk.conn;
        let screen = &c.setup().roots[desk.screen];
        let visual = argb(screen).ok_or("this X server has no 32-bit windows")?;
        let id = || c.generate_id().map_err(said);
        let (colours, win, gc) = (id()?, id()?, id()?);
        c.create_colormap(ColormapAlloc::NONE, colours, desk.root, visual)
            .map_err(said)?;
        // A colour of its own for the border too, though it has none: a
        // window of another depth than the root's cannot take the root's.
        let look = CreateWindowAux::new()
            .background_pixel(0)
            .border_pixel(0)
            .colormap(colours)
            .override_redirect(1)
            .event_mask(
                EventMask::BUTTON_PRESS
                    | EventMask::BUTTON_RELEASE
                    | EventMask::BUTTON1_MOTION
                    | EventMask::EXPOSURE,
            );
        c.create_window(
            32,
            win,
            desk.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            visual,
            &look,
        )
        .map_err(said)?
        .check()
        .map_err(said)?;
        c.create_gc(gc, win, &CreateGCAux::new().graphics_exposures(0))
            .map_err(said)?;
        let surface = Surface {
            desk: desk.clone(),
            win,
            gc,
            drawn: None,
            shown: false,
            pressed: false,
            dropped: false,
            player: None,
            perch: None,
        };
        surface.introduce().map_err(said)?;
        // Without one he is touched with the arrow, which works as well.
        let _ = surface.offer_a_hand();
        Ok(surface)
    }

    /// Who he is, for anything that lists windows.
    fn introduce(&self) -> Result<(), x11rb::errors::ConnectionError> {
        let (c, a) = (&self.desk.conn, &self.desk.atoms);
        let set = |prop: u32, ty: u32, text: &str| {
            c.change_property8(PropMode::REPLACE, self.win, prop, ty, text.as_bytes())
        };
        set(a._NET_WM_NAME, a.UTF8_STRING, "Cap'n Capy")?;
        set(
            AtomEnum::WM_NAME.into(),
            AtomEnum::STRING.into(),
            "Cap'n Capy",
        )?;
        set(
            AtomEnum::WM_CLASS.into(),
            AtomEnum::STRING.into(),
            "hp-companion\0hp-companion\0",
        )?;
        c.change_property32(
            PropMode::REPLACE,
            self.win,
            a._NET_WM_PID,
            AtomEnum::CARDINAL,
            &[std::process::id()],
        )?;
        c.flush()
    }

    /// A hand cursor over him: he is something to pet and pick up. The
    /// desktop's own, by the names its cursor themes give it.
    fn offer_a_hand(&self) -> Result<(), x11rb::errors::ReplyOrIdError> {
        let c = &self.desk.conn;
        let db = x11rb::resource_manager::new_from_default(c)?;
        let theme = x11rb::cursor::Handle::new(c, self.desk.screen, &db)?.reply()?;
        for name in ["pointer", "hand2", "hand1"] {
            let cursor = theme.load_cursor(c, name)?;
            if cursor != NONE {
                let hand = ChangeWindowAttributesAux::new().cursor(cursor);
                c.change_window_attributes(self.win, &hand)?;
                break;
            }
        }
        c.flush()?;
        Ok(())
    }

    /// The layout is in his pixels here: one to one.
    pub fn density(&self) -> u32 {
        1
    }

    /// Nothing to tell: the one window does for both.
    pub fn stands(&mut self, _on_a_window: bool) {}

    /// Draw `img` with its top-left at (`x`, `y`), and show the window the
    /// first time. Everything goes in one batch, so he is not seen moved and
    /// not yet redrawn.
    pub fn present(&mut self, img: &Bgra, x: i32, y: i32) -> Result<(), String> {
        let same = self.drawn.as_ref().is_some_and(|(_, was)| was == img);
        if !same {
            self.draw(img).map_err(said)?;
        }
        let c = &self.desk.conn;
        let mut place = ConfigureWindowAux::new()
            .x(x)
            .y(y)
            .width(img.w)
            .height(img.h);
        if !self.shown {
            place = place.stack_mode(StackMode::ABOVE);
        }
        c.configure_window(self.win, &place).map_err(said)?;
        if !self.shown {
            c.map_window(self.win).map_err(said)?;
            self.shown = true;
        }
        if !same {
            self.redraw().map_err(said)?;
        }
        c.flush().map_err(said)
    }

    /// His pixels to the server, and his outline with them.
    fn draw(&mut self, img: &Bgra) -> Result<(), x11rb::errors::ReplyOrIdError> {
        let c = &self.desk.conn;
        let (w, h) = (img.w as u16, img.h as u16);
        let pixmap = match self.drawn.take() {
            Some((p, was)) if (was.w, was.h) == (img.w, img.h) => p,
            old => {
                if let Some((p, _)) = old {
                    c.free_pixmap(p)?;
                }
                let p = c.generate_id()?;
                c.create_pixmap(32, p, self.win, w, h)?;
                p
            }
        };
        // In strips no longer than one request can be: a large companion on a
        // large screen is more than that in one piece.
        let row = img.w as usize * 4;
        let rows = ((c.maximum_request_bytes() - 64) / row).clamp(1, h as usize);
        for (i, strip) in img.px.chunks(row * rows).enumerate() {
            c.put_image(
                ImageFormat::Z_PIXMAP,
                pixmap,
                self.gc,
                w,
                (strip.len() / row) as u16,
                0,
                (i * rows) as i16,
                0,
                32,
                strip,
            )?;
        }
        c.shape_rectangles(
            shape::SO::SET,
            shape::SK::INPUT,
            ClipOrdering::YX_BANDED,
            self.win,
            0,
            0,
            &outline(img),
        )?;
        self.drawn = Some((pixmap, img.clone()));
        Ok(())
    }

    fn redraw(&self) -> Result<(), x11rb::errors::ConnectionError> {
        if let Some((pixmap, img)) = &self.drawn {
            let (w, h) = (img.w as u16, img.h as u16);
            self.desk
                .conn
                .copy_area(*pixmap, self.win, self.gc, 0, 0, 0, 0, w, h)?;
        }
        Ok(())
    }

    pub fn hide(&mut self) {
        if self.shown {
            let c = &self.desk.conn;
            let _ = c.unmap_window(self.win);
            let _ = c.flush();
            self.shown = false;
            // X lets go of the pointer with the window, and says nothing.
            self.dropped = std::mem::take(&mut self.pressed);
        }
    }

    /// The pointer on him since the last call.
    ///
    /// A release always comes, but not always soon. Under XWayland the desktop
    /// can take the pointer in the middle of a drag (the overview, a locked
    /// screen), and X is told that the button is up only once the pointer is
    /// back over an X window: until then he hangs where he was, and then he is
    /// dropped there. Nor does X know better if it is asked.
    pub fn hands(&mut self) -> Vec<Hand> {
        let mut heard = Vec::new();
        if std::mem::take(&mut self.dropped) {
            heard.push(Hand::Cancel);
        }
        self.listen(&mut heard);
        heard
    }

    /// Everything X has sent, the pointer's part of it into `heard`.
    fn listen(&mut self, heard: &mut Vec<Hand>) {
        let left = u8::from(ButtonIndex::M1);
        loop {
            match self.desk.conn.poll_for_event() {
                Ok(Some(Event::ButtonPress(e))) if e.detail == left => {
                    self.pressed = true;
                    heard.push(Hand::Down(e.root_x.into(), e.root_y.into()));
                }
                Ok(Some(Event::MotionNotify(e))) if self.pressed => {
                    heard.push(Hand::Move(e.root_x.into(), e.root_y.into()));
                }
                Ok(Some(Event::ButtonRelease(e))) if self.pressed && e.detail == left => {
                    self.pressed = false;
                    heard.push(Hand::Up(e.root_x.into(), e.root_y.into()));
                }
                Ok(Some(Event::Expose(e))) if e.count == 0 => {
                    let _ = self.redraw();
                    let _ = self.desk.conn.flush();
                }
                Ok(Some(_)) => {}
                Ok(None) => return,
                // The X server has gone, and the desktop with it.
                Err(_) => std::process::exit(0),
            }
        }
    }

    /// The player's process, from the socket. A new one is a new player, with
    /// new windows.
    pub fn player(&mut self, pid: u32) {
        if self.player != Some(pid) {
            self.player = Some(pid);
            self.perch = None;
        }
    }

    /// What X says about the player's window he is on (D166): whether it is
    /// minimised, and whether another window is in front of it at the spot
    /// under his feet. Nothing, when that window cannot be found.
    ///
    /// A window on a workspace that is not showing is off the screen without
    /// having gone. If the person went to another workspace while he was on
    /// it, he goes with it as if it were minimised, and is back where he stood
    /// when they are. If it was on another when he got there, falling past an
    /// edge the layout has and the screen does not, he is standing on nothing.
    /// On the floor he is his own, and on every workspace (D168).
    pub fn look(&mut self, spot: &Spot) -> Seen {
        let gone = Seen {
            covered: false,
            minimised: true,
        };
        let nothing = Seen {
            covered: true,
            minimised: false,
        };
        let Some(perch) = self.perch_window(spot) else {
            return Seen::default();
        };
        let d = self.desk.clone();
        let Some(f) = &mut self.perch else {
            return Seen::default();
        };
        if d.minimised(perch) {
            return gone;
        }
        if d.elsewhere(perch) {
            return if f.here { gone } else { nothing };
        }
        f.here = true;
        let up = d.viewable(perch) == Some(true);
        let was_up = std::mem::replace(&mut f.up, up);
        if !up {
            let with_main = HIDDEN_WITH_MAIN.contains(&spot.id) && self.went_down_with_main(was_up);
            return if with_main { gone } else { Seen::default() };
        }
        let Some(top) = d.window_at(spot.at) else {
            return Seen::default();
        };
        if top == self.win || self.is_perch(perch, top) || d.pinned(top) {
            return Seen::default();
        }
        nothing
    }

    /// Whether his window, which is off the screen, went with Main's minimise
    /// and was not closed. When it has only just gone (`waiting`), Main is
    /// given a moment to be marked minimised too.
    fn went_down_with_main(&self, waiting: bool) -> bool {
        let Some(pid) = self.player else {
            return false;
        };
        let until = Instant::now() + GOING_DOWN;
        loop {
            if self.desk.main_is_down(pid) {
                return true;
            }
            if !waiting || Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Whether the top-level window `top` is his perch, or the frame around
    /// it. A frame can be made afresh, so one that is not known is asked for.
    fn is_perch(&mut self, perch: Window, top: Window) -> bool {
        if top == perch {
            return true;
        }
        let Some(f) = &mut self.perch else {
            return false;
        };
        if f.top != Some(top) {
            f.top = self.desk.top_of(perch);
        }
        f.top == Some(top)
    }

    /// The player's window for `spot`, found once while he is on it and kept.
    /// Only one that is up is found, which it is when he lands on it.
    fn perch_window(&mut self, spot: &Spot) -> Option<Window> {
        if let Some(f) = &mut self.perch {
            let off = std::mem::replace(&mut f.looked, Instant::now()).elapsed() > BEEN_OFF;
            if f.id == spot.id && f.rect == spot.rect && !off {
                match f.win {
                    Some(w) if self.desk.viewable(w).is_some() => return Some(w),
                    None if f.at.elapsed() < LOOK_AGAIN => return None,
                    _ => {}
                }
            }
        }
        let win = self
            .player
            .and_then(|pid| self.desk.player_window(pid, spot.rect));
        self.perch = Some(Found {
            id: spot.id.to_string(),
            rect: spot.rect,
            win,
            top: None,
            up: win.is_some(),
            here: false,
            at: Instant::now(),
            looked: Instant::now(),
        });
        win
    }
}

/// The visual of a 32-bit window: red, green, blue and alpha, eight bits each
/// and in the order `Bgra` has them.
fn argb(screen: &x11rb::protocol::xproto::Screen) -> Option<Visualid> {
    screen
        .allowed_depths
        .iter()
        .filter(|d| d.depth == 32)
        .flat_map(|d| &d.visuals)
        .find(|v| v.class == VisualClass::TRUE_COLOR && v.red_mask == 0x00ff_0000)
        .map(|v| v.visual_id)
}

/// Each monitor's work area (the monitor minus the desktop's bars), physical
/// pixels.
pub fn work_areas() -> Vec<Rect> {
    desk().map(|d| d.work_areas()).unwrap_or_default()
}

impl Desk {
    /// As GTK, and so the player, works it out. Mutter says it per monitor, in
    /// a property of its own for each workspace. Elsewhere there is EWMH's one
    /// rectangle for the whole screen, which with two monitors is a box round
    /// both and says nothing about the bars on either; so it cuts only the
    /// first monitor.
    fn work_areas(&self) -> Vec<Rect> {
        let now = self.workspace();
        let per_monitor = self
            .conn
            .intern_atom(true, format!("_GTK_WORKAREAS_D{now}").as_bytes())
            .ok()
            .and_then(|c| c.reply().ok())
            .filter(|r| r.atom != NONE)
            .map(|r| as_rects(&self.numbers(self.root, r.atom)))
            .unwrap_or_default();
        if !per_monitor.is_empty() {
            return per_monitor;
        }
        let whole = as_rects(&self.numbers(self.root, self.atoms._NET_WORKAREA))
            .get(now as usize)
            .copied();
        let mut monitors = self.monitors();
        if let (Some(first), Some(area)) = (monitors.first_mut(), whole) {
            *first = overlap(*first, area).unwrap_or(*first);
        }
        monitors
    }

    /// The monitors, the primary one first; the whole X screen when it cannot
    /// say.
    fn monitors(&self) -> Vec<Rect> {
        let mut found = self
            .conn
            .randr_get_monitors(self.root, true)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.monitors)
            .unwrap_or_default();
        found.sort_by_key(|m| !m.primary);
        let found: Vec<Rect> = found
            .iter()
            .map(|m| Rect {
                x: m.x.into(),
                y: m.y.into(),
                w: m.width.into(),
                h: m.height.into(),
            })
            .filter(|r| r.w > 0 && r.h > 0)
            .collect();
        if !found.is_empty() {
            return found;
        }
        let s = &self.conn.setup().roots[self.screen];
        vec![Rect {
            x: 0,
            y: 0,
            w: s.width_in_pixels.into(),
            h: s.height_in_pixels.into(),
        }]
    }
}

/// Four numbers to a rectangle, as the desktop writes work areas down.
fn as_rects(numbers: &[u32]) -> Vec<Rect> {
    numbers
        .chunks_exact(4)
        .map(|n| Rect {
            x: n[0] as i32,
            y: n[1] as i32,
            w: n[2] as i32,
            h: n[3] as i32,
        })
        .filter(|r| r.w > 0 && r.h > 0)
        .collect()
}

fn overlap(a: Rect, b: Rect) -> Option<Rect> {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    let (w, h) = (
        (a.x + a.w).min(b.x + b.w) - x,
        (a.y + a.h).min(b.y + b.h) - y,
    );
    (w > 0 && h > 0).then_some(Rect { x, y, w, h })
}

/// His clock: `tick` every `interval_ms`, for as long as he is here. What X
/// has to say is heard in `hands`, a tick at a time, as on Windows.
pub fn run(interval_ms: u32, mut tick: impl FnMut()) {
    let every = Duration::from_millis(interval_ms.into());
    let mut due = Instant::now();
    loop {
        tick();
        due += every;
        let now = Instant::now();
        match due.checked_duration_since(now) {
            Some(left) => std::thread::sleep(left),
            // Late (the machine was asleep): from here, not all at once.
            None => due = now,
        }
    }
}

#[cfg(test)]
mod tests;
