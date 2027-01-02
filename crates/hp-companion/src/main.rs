//! Cap'n Capy: a desktop companion for hurricane-party (#192, v1.1; D147,
//! D153). A separate process on the public control pipe (D22), so a crash in
//! him never stops the music, and the protocol is proven by its first real
//! client.
//!
//! He lives on the player's windows (D154, D155): he stands on a top edge with
//! room, walks along it now and then, dances on the beat while music plays,
//! sleeps when nothing has played for a while, and jumps and falls to the next
//! ledge down when the window under him moves, shades or goes. He is always on
//! top, so when another window comes in front of the one he stands on, he is
//! standing on nothing and falls to the floor; when it is minimised, so is he,
//! until it is back (D166). Standing on them, he goes when the player's
//! windows all do; on the floor he is detached, and stays out front until he
//! is put back on a window (D168). Click him
//! and he leans into the pet; drag him and he hangs by his scruff, kicking,
//! until he is dropped (D156).
//!
//!     hp-companion [--with-player] [--pack <folder>]
//!
//! Without `--pack` he looks for the `companions/captain` he ships with, and in
//! a debug build for the repo's own `skins/companions/captain`.
//!
//! The player's switch starts him with `--with-player` (D157): he leaves when
//! the player's pipe closes, however the player went. Started by hand, he
//! waits for the player and outlasts a restart of it. Either way there is only
//! ever one of him.

// A release build has no console: the player starts him, or a double-click
// does, and a black window beside a capybara is nobody's idea of fun. A debug
// build keeps its console for `cargo run` and `HP_COMPANION_TRACE`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod brain;
mod link;
mod pack;
mod perch;
mod platform;
mod sprite;

use brain::{Brain, World};
use hp_control::LayoutInfo;
use link::Msg;
use pack::Pack;
use perch::{Body, Rect};
use sprite::Bgra;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// About 30 steps a second: smooth enough for a walk and a fall; the frame
/// only changes at the pack's own rate, or on the beat.
const TICK_MS: u32 = 33;
/// A stalled tick (the machine asleep, a debugger) is not a long fall.
const MAX_STEP: f32 = 0.1;
/// Monitors change rarely (D55); their work areas are re-read this often, and
/// whenever the layout changes.
const WORK_AREAS_EVERY: Duration = Duration::from_secs(2);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args = Args::parse(&args).unwrap_or_else(|e| fail(&e));
    if args.help {
        println!("hp-companion [--with-player] [--pack <folder>]");
        println!("hp-companion --check --pack <folder>");
        return;
    }
    // The player checks a pack before installing it (D162), with these rules
    // and no others: load it as he would, say so, and go. No window, and no
    // claim on being the only one, so it works while he is on screen.
    if args.check {
        let Some(dir) = args.pack else {
            fail("--check needs --pack <folder>")
        };
        match Pack::load(&dir) {
            Ok(p) => println!("ok: {}", p.name),
            Err(e) => {
                println!("refused: {e}");
                std::process::exit(1)
            }
        }
        return;
    }
    if !platform::only_one() {
        eprintln!("hp-companion: Cap'n Capy is already here");
        return;
    }
    let dir = args
        .pack
        .map(Ok)
        .unwrap_or_else(pack_dir)
        .unwrap_or_else(|e| fail(&e));
    let pack = Pack::load(&dir).unwrap_or_else(|e| fail(&e));
    eprintln!("hp-companion: {} from {}", pack.name, dir.display());

    platform::init();
    let (tx, rx) = mpsc::channel();
    link::spawn(tx, args.with_player);
    let mut surface = platform::Surface::new().unwrap_or_else(|e| fail(&e));
    let mut captain = Captain::new(pack, rx, platform::Leave::new());
    platform::run(TICK_MS, || captain.tick(&mut surface));
}

fn fail(e: &str) -> ! {
    eprintln!("hp-companion: {e}");
    std::process::exit(1)
}

#[derive(Debug, Default, PartialEq)]
struct Args {
    pack: Option<PathBuf>,
    /// Started by the player's switch: leave when the player does.
    with_player: bool,
    /// Load the pack, say whether it is good, and exit (D162).
    check: bool,
    help: bool,
}

impl Args {
    fn parse(args: &[String]) -> Result<Args, String> {
        let mut out = Args::default();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match a.as_str() {
                "--pack" => {
                    let dir = it.next().ok_or("--pack needs a folder")?;
                    out.pack = Some(PathBuf::from(dir));
                }
                "--with-player" => out.with_player = true,
                "--check" => out.check = true,
                "-h" | "--help" => out.help = true,
                other => return Err(format!("unknown argument {other:?}; try --help")),
            }
        }
        Ok(out)
    }
}

/// The pack he ships with, or in a debug build the repo's.
fn pack_dir() -> Result<PathBuf, String> {
    let mut places = Vec::new();
    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(PathBuf::from))
    {
        let packs = platform::packs_folder(&exe_dir).join("companions");
        places.push(packs.join("captain"));
    }
    #[cfg(debug_assertions)]
    places.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../skins/companions/captain"));
    places
        .into_iter()
        .find(|d| d.join("companion.json").is_file())
        .ok_or_else(|| "no pack found; pass --pack <folder>".into())
}

struct Captain {
    pack: Pack,
    rx: Receiver<Msg>,
    brain: Brain,
    layout: Option<LayoutInfo>,
    playing: bool,
    work: Vec<Rect>,
    work_read: Instant,
    last_tick: Instant,
    /// Rendered frames by (cell, scale in pixels, mirrored).
    frames: HashMap<(u32, u32, bool), Bgra>,
    /// What is on screen now: (x, y, cell, scale, mirrored). Nothing is
    /// redrawn until it changes.
    drawn: Option<(i32, i32, u32, u32, bool)>,
    complained: bool,
    /// The player's box asking him to go, however he was started (D161).
    leave: platform::Leave,
    /// `HP_COMPANION_TRACE=1`: print each change of state, for a hand test.
    trace: bool,
    traced: Option<&'static str>,
}

impl Captain {
    fn new(pack: Pack, rx: Receiver<Msg>, leave: platform::Leave) -> Captain {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x5eed);
        Captain {
            pack,
            rx,
            brain: Brain::new(seed),
            layout: None,
            playing: false,
            work: platform::work_areas(),
            work_read: Instant::now(),
            last_tick: Instant::now(),
            frames: HashMap::new(),
            drawn: None,
            complained: false,
            leave,
            trace: std::env::var_os("HP_COMPANION_TRACE").is_some_and(|v| v == "1"),
            traced: None,
        }
    }

    fn tick(&mut self, surface: &mut platform::Surface) {
        if self.leave.asked() {
            std::process::exit(0);
        }
        let dt = self.last_tick.elapsed().as_secs_f32().min(MAX_STEP);
        self.last_tick = Instant::now();

        let (mut moved, mut beat) = (false, false);
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Layout(l) => {
                    self.layout = Some(l);
                    moved = true;
                }
                Msg::Player(pid) => surface.player(pid),
                Msg::Playing(p) => self.playing = p,
                Msg::Beat => beat = true,
                Msg::Gone => {
                    self.layout = None;
                    self.playing = false;
                    moved = true;
                }
                // The player that started him has gone: so does he.
                Msg::Bye => std::process::exit(0),
            }
        }
        if moved || self.work_read.elapsed() >= WORK_AREAS_EVERY {
            // None at all is a moment between two displays, and not a world
            // with no floor for him to fall out of.
            let work = platform::work_areas();
            if !work.is_empty() {
                self.work = work;
            }
            self.work_read = Instant::now();
        }

        // Heard even with no player there, when nobody is on screen to be
        // touched: it is also how he finds out that the desktop has gone.
        let hands = surface.hands();
        let Some(layout) = &self.layout else {
            return self.away(surface);
        };
        let scale = perch::zoom(layout);
        let body = self.body(scale);
        let ledges = perch::ledges(layout, &self.work, body);
        // Carried, the hand is at his scruff: his feet hang this far below it.
        let hang = body.ay as f32 - brain::SCRUFF * scale as f32;
        for h in hands {
            self.brain.hand(h, hang);
        }
        // What the layout does not say of the window he is on, or says late
        // (D166).
        let seen = self
            .brain
            .perch(layout)
            .map(|spot| surface.look(&spot))
            .unwrap_or_default();
        self.brain.step(
            dt,
            &World {
                layout,
                ledges: &ledges,
                playing: self.playing,
                beat,
                zoom: scale as f32,
                walk_px_per_sec: self.pack.walk_px_per_sec,
                frames_per_beat: self.pack.state("dance").frames_per_beat,
                seen,
            },
        );
        // With none of the player's windows showing, the brain has let him go.
        if !self.brain.is_placed() {
            return self.away(surface);
        }
        if !self.brain.is_shown() {
            if self.trace && self.traced != Some("minimised") {
                eprintln!("hp-companion: minimised with his window");
                self.traced = Some("minimised");
            }
            return self.hide(surface);
        }

        let pose = self.brain.pose(&self.pack);
        if self.trace && self.traced != Some(pose.state) {
            eprintln!(
                "hp-companion: {} at {},{}",
                pose.state, pose.feet.0, pose.feet.1
            );
            self.traced = Some(pose.state);
        }
        surface.stands(self.brain.perch(layout).is_some());
        let (x, y) = (pose.feet.0 - body.ax, pose.feet.1 - body.ay);
        let scale = scale * surface.density();
        let now = (x, y, pose.cell, scale, pose.flip);
        if self.drawn == Some(now) {
            return;
        }
        let pack = &self.pack;
        let img = self
            .frames
            .entry((pose.cell, scale, pose.flip))
            .or_insert_with(|| {
                let (cell, fit) = pack.cell_for(pose.cell, scale);
                sprite::render(cell, fit, pose.flip)
            });
        match surface.present(img, x, y) {
            Ok(()) => {
                self.drawn = Some(now);
                self.complained = false;
            }
            Err(e) if !self.complained => {
                eprintln!("hp-companion: could not draw ({e})");
                self.complained = true;
            }
            Err(_) => {}
        }
    }

    /// No player, or none of its windows showing: he goes with it, and
    /// appears afresh when it is back.
    fn away(&mut self, surface: &mut platform::Surface) {
        self.brain.leave();
        self.hide(surface);
    }

    /// Not drawn, and drawn again from scratch when he is back.
    fn hide(&mut self, surface: &mut platform::Surface) {
        self.drawn = None;
        surface.hide();
    }

    fn body(&self, scale: u32) -> Body {
        let (fw, fh) = self.pack.frame;
        let (ax, ay) = self.pack.anchor;
        Body {
            w: (fw * scale) as i32,
            h: (fh * scale) as i32,
            ax: (ax * scale) as i32,
            ay: ((ay + 1) * scale) as i32,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(a: &[&str]) -> Result<Args, String> {
        Args::parse(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn by_hand_he_waits_for_the_player_and_by_the_switch_he_leaves_with_it() {
        assert_eq!(parse(&[]).unwrap(), Args::default());
        assert!(parse(&["--with-player"]).unwrap().with_player);
    }

    #[test]
    fn a_pack_folder_goes_with_either() {
        let a = parse(&["--with-player", "--pack", "packs/kittens"]).unwrap();
        assert!(a.with_player);
        assert_eq!(a.pack, Some(PathBuf::from("packs/kittens")));
        assert_eq!(
            parse(&["--pack", "p", "--with-player"]).unwrap(),
            a_with("p")
        );
    }

    fn a_with(p: &str) -> Args {
        Args {
            pack: Some(PathBuf::from(p)),
            with_player: true,
            ..Args::default()
        }
    }

    #[test]
    fn check_is_a_flag_beside_the_pack() {
        let a = parse(&["--check", "--pack", "companions/mine"]).unwrap();
        assert!(a.check && !a.with_player);
        assert_eq!(a.pack, Some(PathBuf::from("companions/mine")));
    }

    #[test]
    fn anything_else_is_refused_by_name() {
        assert!(parse(&["--pack"])
            .unwrap_err()
            .contains("--pack needs a folder"));
        assert!(parse(&["--dance"]).unwrap_err().contains("--dance"));
    }
}
