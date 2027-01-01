use super::*;
use crate::brain::UNDERFOOT;
use x11rb::protocol::composite::{ConnectionExt as _, Redirect};
use x11rb::COPY_DEPTH_FROM_PARENT;

/// A picture from rows of text: `#` is him, `.` is nothing, `-` is a pixel
/// that only just shows.
fn picture(rows: &[&str]) -> Bgra {
    let px = rows
        .iter()
        .flat_map(|r| r.bytes())
        .flat_map(|c| match c {
            b'#' => [10, 20, 30, 255],
            b'-' => [0, 0, 1, 1],
            _ => [0; 4],
        })
        .collect();
    Bgra {
        w: rows[0].len() as u32,
        h: rows.len() as u32,
        px,
    }
}

fn boxes(img: &Bgra) -> Vec<(i16, i16, u16, u16)> {
    outline(img)
        .iter()
        .map(|r| (r.x, r.y, r.width, r.height))
        .collect()
}

#[test]
fn he_is_touched_only_where_he_is_drawn() {
    let him = picture(&[
        "......", //
        ".##.-.", //
        ".##.#.", //
        "######", //
        "......", //
        "#....#",
    ]);
    assert_eq!(
        boxes(&him),
        [
            (1, 1, 2, 2),
            (4, 1, 1, 2),
            (0, 3, 6, 1),
            (0, 5, 1, 1),
            (5, 5, 1, 1)
        ]
    );
    assert_eq!(boxes(&picture(&["....", "...."])), [], "nothing to touch");
}

#[test]
fn alike_rows_with_a_gap_between_them_are_not_one() {
    assert_eq!(
        boxes(&picture(&["##", "..", "##"])),
        [(0, 0, 2, 1), (0, 2, 2, 1)]
    );
}

/// The pack that ships, not a drawing of a test's own: what is cut out is
/// what is drawn, to the pixel.
#[test]
fn the_captains_outline_is_his_pixels() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skins/companions/captain");
    let pack = crate::pack::Pack::load(&dir).unwrap();
    let (cell, by) = pack.cell_for(0, 2);
    let img = crate::sprite::render(cell, by, true);
    let mut covered = vec![false; (img.w * img.h) as usize];
    for r in outline(&img) {
        for y in r.y as u32..r.y as u32 + r.height as u32 {
            for x in r.x as u32..r.x as u32 + r.width as u32 {
                let at = (y * img.w + x) as usize;
                assert!(!covered[at], "twice at {x},{y}");
                covered[at] = true;
            }
        }
    }
    for (i, inside) in covered.iter().enumerate() {
        assert_eq!(*inside, img.px[i * 4 + 3] != 0, "pixel {i}");
    }
}

#[test]
fn a_window_is_known_by_its_four_edges() {
    let at = [100, 200, 300, 116];
    assert_eq!(off_by(at, (100, 200, 300, 116)), Some(0));
    assert_eq!(off_by(at, (100, 200, 300, 116 + SLACK)), Some(SLACK));
    assert_eq!(off_by(at, (100, 200, 340, 116)), None, "another window");
    assert_eq!(off_by(at, (90, 200, 300, 116)), None);
}

#[test]
fn work_areas_are_read_four_numbers_at_a_time() {
    let r = |x, y, w, h| Rect { x, y, w, h };
    assert_eq!(
        as_rects(&[67, 32, 1853, 1048, 1920, 0, 2560, 1440]),
        [r(67, 32, 1853, 1048), r(1920, 0, 2560, 1440)]
    );
    assert_eq!(as_rects(&[0, 0, 0, 0]), [], "a monitor that is not there");
    assert_eq!(as_rects(&[1, 2, 3]), []);
    let screen = r(0, 0, 1920, 1080);
    assert_eq!(
        overlap(screen, r(67, 32, 1853, 1048)),
        Some(r(67, 32, 1853, 1048))
    );
    assert_eq!(overlap(screen, r(1920, 0, 100, 100)), None);
}

// ---- against an X server ----------------------------------------------------
//
// These need one: the desktop's, or Xvfb (`xvfb-run`, as CI has it). Without
// one they say so and pass. Their windows are off every screen, nobody
// manages them, and no pointer is moved. Each test has a height of its own,
// and each run a column, so two at once on one desktop are not in each
// other's way.

fn column() -> i32 {
    -32000 + (std::process::id() % 40) as i32 * 400
}

fn have_x() -> bool {
    let have = std::env::var_os("DISPLAY").is_some();
    if !have {
        eprintln!("no X server: not tested");
    }
    have
}

/// A window standing in for one of the player's, or for another program's:
/// marked as a window manager would mark it.
fn a_window(d: &Desk, (x, y, w, h): (i32, i32, i32, i32), pid: u32, title: &str) -> Window {
    let win = d.conn.generate_id().unwrap();
    d.conn
        .create_window(
            COPY_DEPTH_FROM_PARENT,
            win,
            d.root,
            x as i16,
            y as i16,
            w as u16,
            h as u16,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().override_redirect(1),
        )
        .unwrap();
    d.conn
        .change_property8(
            PropMode::REPLACE,
            win,
            d.atoms._NET_WM_NAME,
            d.atoms.UTF8_STRING,
            title.as_bytes(),
        )
        .unwrap();
    set(d, win, d.atoms._NET_WM_PID, &[pid]);
    state(d, win, 1);
    d.conn.map_window(win).unwrap();
    d.conn.sync().unwrap();
    win
}

fn set(d: &Desk, w: Window, prop: u32, to: &[u32]) {
    d.conn
        .change_property32(PropMode::REPLACE, w, prop, AtomEnum::CARDINAL, to)
        .unwrap();
    d.conn.sync().unwrap();
}

/// ICCCM's `WM_STATE`: 1 up, 3 minimised.
fn state(d: &Desk, w: Window, to: u32) {
    set(d, w, d.atoms.WM_STATE, &[to, 0]);
}

/// A process number no window on this desktop has: above the kernel's limit.
fn a_player(n: u32) -> u32 {
    0x7000_0000 + std::process::id() * 8 + n
}

const EMPTY: Seen = Seen {
    covered: false,
    minimised: false,
};
const COVERED: Seen = Seen {
    covered: true,
    minimised: false,
};
const MINIMISED: Seen = Seen {
    covered: false,
    minimised: true,
};

#[test]
fn the_players_window_is_found_by_its_rectangle_and_seen_minimised() {
    if !have_x() {
        return;
    }
    let d = desk().unwrap();
    let pid = a_player(0);
    let rect = (column(), -20000, 300, 100);
    let (x, y, w, h) = rect;
    let win = a_window(&d, rect, pid, "library");
    assert_eq!(d.player_window(pid, rect), Some(win));
    assert_eq!(d.player_window(pid, (x + SLACK, y, w, h)), Some(win));
    assert_eq!(d.player_window(pid, (x, y, w + 40, h)), None);
    assert_eq!(d.player_window(a_player(1), rect), None, "another process");
    // With a title bar of 37 round it, as the library has: the player says
    // where the whole of it is.
    set(&d, win, d.atoms._NET_FRAME_EXTENTS, &[0, 0, 37, 0]);
    assert_eq!(d.player_window(pid, (x, y - 37, w, h + 37)), Some(win));
    assert_eq!(d.player_window(pid, rect), None);
    set(&d, win, d.atoms._NET_FRAME_EXTENTS, &[0; 4]);

    let mut him = Surface::new().unwrap();
    him.player(pid);
    let spot = Spot {
        id: "library",
        rect,
        at: (x + 10, y + UNDERFOOT),
        told: None,
    };
    assert_eq!(him.look(&spot), EMPTY, "up, with nothing in front");
    state(&d, win, 3);
    assert_eq!(him.look(&spot), MINIMISED);
    state(&d, win, 1);
    assert_eq!(him.look(&spot), EMPTY, "back");
    d.conn.destroy_window(win).unwrap();
    d.conn.sync().unwrap();
    assert_eq!(him.look(&spot), EMPTY, "gone: nothing to say");
}

#[test]
fn a_window_in_front_of_his_covers_it_unless_it_is_always_on_top() {
    if !have_x() {
        return;
    }
    let d = desk().unwrap();
    let pid = a_player(2);
    let rect = (column(), -19000, 300, 100);
    let (x, y, ..) = rect;
    a_window(&d, rect, pid, "eq");
    let mut him = Surface::new().unwrap();
    him.player(pid);
    let spot = Spot {
        id: "eq",
        rect,
        at: (x + 10, y + UNDERFOOT),
        told: None,
    };
    let other = a_window(&d, (x - 50, y - 50, 200, 100), a_player(3), "other");
    assert_eq!(him.look(&spot), COVERED);
    // Said until it holds: a window manager that is there writes this too,
    // a moment after it first sees the window.
    let above = (0..200).any(|_| {
        std::thread::sleep(Duration::from_millis(5));
        set(
            &d,
            other,
            d.atoms._NET_WM_STATE,
            &[d.atoms._NET_WM_STATE_ABOVE],
        );
        him.look(&spot) == EMPTY
    });
    assert!(above, "always on top: his own layer");
    set(&d, other, d.atoms._NET_WM_STATE, &[]);
    assert_eq!(him.look(&spot), COVERED);
    d.conn
        .delete_property(other, d.atoms.WM_STATE)
        .unwrap()
        .check()
        .unwrap();
    assert_eq!(him.look(&spot), EMPTY, "a menu: nobody manages it");
    state(&d, other, 1);
    // Let through where the spot is, as he is himself round the edges.
    d.conn
        .shape_rectangles(
            shape::SO::SET,
            shape::SK::INPUT,
            ClipOrdering::UNSORTED,
            other,
            0,
            0,
            &[],
        )
        .unwrap()
        .check()
        .unwrap();
    assert_eq!(him.look(&spot), EMPTY, "a click goes through it");
}

/// D182: Main's minimise hides the EQ, which is not the EQ being closed.
#[test]
fn a_window_hidden_with_main_is_minimised_and_one_closed_is_not() {
    if !have_x() {
        return;
    }
    let d = desk().unwrap();
    let pid = a_player(4);
    let rect = (column(), -18000, 300, 100);
    let (x, y, ..) = rect;
    let main = a_window(&d, (x, y - 200, 300, 100), pid, MAIN_TITLE);
    let eq = a_window(&d, rect, pid, "hurricane-party — eq");
    let mut him = Surface::new().unwrap();
    him.player(pid);
    let spot = Spot {
        id: "eq",
        rect,
        at: (x + 10, y + UNDERFOOT),
        told: None,
    };
    assert_eq!(him.look(&spot), EMPTY);
    d.conn.unmap_window(eq).unwrap();
    d.conn.sync().unwrap();
    assert_eq!(him.look(&spot), EMPTY, "closed, with Main still up");

    d.conn.map_window(eq).unwrap();
    d.conn.sync().unwrap();
    assert_eq!(him.look(&spot), EMPTY);
    d.conn.unmap_window(eq).unwrap();
    d.conn.sync().unwrap();
    // Main is marked a moment later, as Mutter does it.
    let marks = std::thread::spawn(move || {
        std::thread::sleep(GOING_DOWN / 3);
        let d = desk().unwrap();
        state(&d, main, 3);
    });
    assert_eq!(him.look(&spot), MINIMISED, "it went with Main");
    marks.join().unwrap();
    assert_eq!(him.look(&spot), MINIMISED, "and it is still down");
    state(&d, main, 1);
    d.conn.map_window(eq).unwrap();
    d.conn.sync().unwrap();
    assert_eq!(him.look(&spot), EMPTY, "both back");

    // Main on another workspace is not minimised, though Mutter gives it
    // the same `WM_STATE`; the EQ closed under him is closed.
    set(&d, main, d.atoms._NET_WM_DESKTOP, &[d.workspace() + 1]);
    state(&d, main, 3);
    d.conn.unmap_window(eq).unwrap();
    d.conn.sync().unwrap();
    assert_eq!(him.look(&spot), EMPTY, "closed, with Main elsewhere");
    // Minimised there, it says so in the other way.
    set(
        &d,
        main,
        d.atoms._NET_WM_STATE,
        &[d.atoms._NET_WM_STATE_HIDDEN],
    );
    assert_eq!(him.look(&spot), MINIMISED);
}

/// The library goes to the tray by being hidden, as the EQ does with Main,
/// and Main being minimised at the time has nothing to do with it.
#[test]
fn the_library_put_in_the_tray_while_main_is_down_is_gone() {
    if !have_x() {
        return;
    }
    let d = desk().unwrap();
    let pid = a_player(5);
    let rect = (column(), -17000, 300, 100);
    let (x, y, ..) = rect;
    let main = a_window(&d, (x, y - 200, 300, 100), pid, MAIN_TITLE);
    let library = a_window(&d, rect, pid, "library");
    let mut him = Surface::new().unwrap();
    him.player(pid);
    let spot = Spot {
        id: "library",
        rect,
        at: (x + 10, y + UNDERFOOT),
        told: None,
    };
    state(&d, main, 3);
    assert_eq!(him.look(&spot), EMPTY);
    d.conn.unmap_window(library).unwrap();
    d.conn.sync().unwrap();
    assert_eq!(him.look(&spot), EMPTY);
}

/// Mutter has a window on another workspace mapped, and iconic.
#[test]
fn he_goes_with_his_window_to_another_workspace_and_does_not_land_on_one_there() {
    if !have_x() {
        return;
    }
    let d = desk().unwrap();
    let pid = a_player(6);
    let rect = (column(), -16000, 300, 100);
    let (x, y, ..) = rect;
    let win = a_window(&d, rect, pid, MAIN_TITLE);
    let here = d.workspace();
    let mut him = Surface::new().unwrap();
    him.player(pid);
    let spot = Spot {
        id: "main",
        rect,
        at: (x + 10, y + UNDERFOOT),
        told: None,
    };
    let put = |on: u32, as_state: u32| {
        set(&d, win, d.atoms._NET_WM_DESKTOP, &[on]);
        state(&d, win, as_state);
    };
    put(here, 1);
    assert_eq!(him.look(&spot), EMPTY);
    put(here + 1, 3);
    assert_eq!(him.look(&spot), MINIMISED, "he was on it: he goes with it");
    put(here, 1);
    assert_eq!(him.look(&spot), EMPTY, "back");
    // Off it a while, and dropped where it is on the other workspace.
    put(here + 1, 3);
    him.perch.as_mut().unwrap().looked -= BEEN_OFF * 2;
    assert_eq!(him.look(&spot), COVERED, "there is nothing under him here");
    assert_eq!(him.look(&spot), COVERED);
    put(u32::MAX, 1);
    assert_eq!(him.look(&spot), EMPTY, "on every workspace");
}

#[test]
fn hidden_in_the_hand_he_is_told_he_is_let_go() {
    if !have_x() {
        return;
    }
    let mut him = Surface::new().unwrap();
    him.present(&picture(&["#"]), column(), -13000).unwrap();
    him.pressed = true;
    him.hide();
    assert_eq!(him.hands(), [Hand::Cancel]);
    assert_eq!(him.hands(), [], "once");
}

fn on_his_window(d: &Desk, him: &Surface, img: &Bgra) -> Vec<u8> {
    let (w, h) = (img.w as u16, img.h as u16);
    d.conn
        .get_image(ImageFormat::Z_PIXMAP, him.win, 0, 0, w, h, u32::MAX)
        .unwrap()
        .reply()
        .unwrap()
        .data
}

#[test]
fn he_is_drawn_as_he_is_and_catches_the_pointer_only_there() {
    if !have_x() {
        return;
    }
    let d = desk().unwrap();
    let mut him = Surface::new().unwrap();
    let small = picture(&["....", ".##.", ".#-.", "...."]);
    // Larger than one request can carry without help: 300 x 300 is 360 KB.
    let large = Bgra {
        w: 300,
        h: 300,
        px: (0..300 * 300u32)
            .flat_map(|i| [i as u8, (i >> 8) as u8, 7, 255])
            .collect(),
    };
    // Kept whole off the screen, as a desktop that composites keeps every
    // window, so what is read back below is his window and not the screen.
    d.conn
        .composite_redirect_window(him.win, Redirect::AUTOMATIC)
        .unwrap()
        .check()
        .unwrap();
    for (img, at) in [(&small, (column(), -15000)), (&large, (column(), -14000))] {
        him.present(img, at.0, at.1).unwrap();
        let g = d.conn.get_geometry(him.win).unwrap().reply().unwrap();
        assert_eq!((g.x as i32, g.y as i32, g.depth), (at.0, at.1, 32));
        assert_eq!((g.width as u32, g.height as u32), (img.w, img.h));
        assert!(on_his_window(&d, &him, img) == img.px, "as he is drawn");
        // Wiped, and put back when X asks.
        d.conn.clear_area(true, him.win, 0, 0, 0, 0).unwrap();
        d.conn.sync().unwrap();
        assert!(on_his_window(&d, &him, img) != img.px, "wiped");
        him.hands();
        assert!(on_his_window(&d, &him, img) == img.px, "put back");
    }
    him.present(&small, column(), -15000).unwrap();
    d.conn.sync().unwrap();
    let hit = |x, y| d.window_at((column() + x, -15000 + y)) == Some(him.win);
    assert!(hit(1, 1), "his fur");
    assert!(hit(2, 2), "a pixel that only just shows");
    assert!(!hit(0, 0), "an empty corner");
    let a = d
        .conn
        .get_window_attributes(him.win)
        .unwrap()
        .reply()
        .unwrap();
    assert!(a.override_redirect, "no window manager, so no focus");
    him.hide();
    d.conn.sync().unwrap();
    assert_eq!(d.viewable(him.win), Some(false));
    assert!(!him.shown);
}

#[test]
fn the_desktop_says_where_there_is_room() {
    if !have_x() {
        return;
    }
    let work = work_areas();
    assert!(!work.is_empty());
    assert!(work.iter().all(|r| r.w > 0 && r.h > 0), "{work:?}");
}
