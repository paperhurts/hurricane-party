//! An `hp-companion/1` pack: a sprite sheet plus the manifest that says which
//! cells belong to which state (`docs/purricane.md`, "Companions are
//! skinnable"). Art comes in, code does not: the seven states are fixed here,
//! and a pack only supplies pictures and a few numbers for them.
//!
//! Packs are untrusted input, so one loads whole or not at all. The sheet's
//! size is checked before a pixel is decoded, a missing `idle` is a hard
//! failure, a missing optional state falls back to `idle`, and unknown keys
//! are ignored so an `hp-companion/2` pack degrades instead of failing.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

pub const FORMAT: &str = "hp-companion/1";

/// The fixed vocabulary, in the sheet's row order. A pack cannot add to it.
pub const STATES: [&str; 7] = ["idle", "sleep", "dance", "walk", "startle", "pet", "carry"];

/// A sheet bigger than this is refused before it is decoded: a 16k x 16k PNG
/// is a denial of service dressed as a unicorn (`purricane.md`). These two
/// are what bound the pixels a pack can cost.
pub const MAX_SHEET_SIDE: u32 = 4096;
pub const MAX_FRAME_SIDE: u32 = 256;
/// A state's frame list is only cell indices, and each distinct cell is cut
/// once however often it is listed, so a long list costs next to nothing.
/// This only refuses an absurd manifest: idle written as each pose held
/// eleven frames and its moment once is twelve entries a pose, and 32 poses
/// in a row are under 400 (D183).
pub const MAX_FRAMES_PER_STATE: usize = 1024;
/// A dance can show this many frames in a beat. At the shortest step he takes
/// (`brain::STEP_RANGE`) each is still up for longer than a tick, so none is
/// passed over.
pub const MAX_FRAMES_PER_BEAT: u32 = 8;

/// One cell, straight (not premultiplied) RGBA, top-down.
#[derive(Debug, Clone, PartialEq)]
pub struct Rgba {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub frames: Vec<u32>,
    /// Frames per second; a `syncTo` state advances on its cue instead.
    #[serde(default)]
    pub fps: Option<f32>,
    #[serde(default = "yes", rename = "loop")]
    pub looping: bool,
    /// The state a non-looping one hands over to when it ends.
    #[serde(default)]
    pub then: Option<String>,
    /// `"beat"`: advance on the beat flags of the viz stream.
    #[serde(default)]
    pub sync_to: Option<String>,
    /// How many frames each beat plays. One is a pose held on every beat; more
    /// is a move, played through between one beat and the next.
    #[serde(default = "one")]
    pub frames_per_beat: u32,
}

fn yes() -> bool {
    true
}

fn one() -> u32 {
    1
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    format: String,
    name: String,
    sprite: String,
    frame_size: [u32; 2],
    anchor: [u32; 2],
    states: BTreeMap<String, State>,
    #[serde(default = "default_walk")]
    walk_px_per_sec: f32,
    #[serde(default = "default_count")]
    default_count: u32,
}

fn default_walk() -> f32 {
    24.0
}

fn default_count() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pack {
    pub name: String,
    /// The cell, in sheet pixels.
    pub frame: (u32, u32),
    /// The contact point at the feet, in cell pixels: what stands on a window's edge.
    pub anchor: (u32, u32),
    pub walk_px_per_sec: f32,
    pub default_count: u32,
    states: BTreeMap<String, State>,
    /// Every cell some state uses, by its index on the sheet.
    cells: BTreeMap<u32, Rgba>,
    /// The same cells at twice the size, from `<sheet>@2x.png` when the pack
    /// has one (D160), for drawing beside 2x chrome from real detail.
    cells2x: Option<BTreeMap<u32, Rgba>>,
    /// What the pack's art is, which decides how it is drawn past 2x.
    art: Art,
}

/// The kinds of art a pack can be. Nothing in the manifest says which: the
/// sheets show it (D238).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Art {
    /// Pixel art at the 1x size: the 2x cells are the 1x ones doubled, or
    /// there are none.
    Pixels,
    /// Pixel art at the 2x size: the 2x cells hold more, and every pixel of
    /// theirs is there or it is not.
    BigPixels,
    /// A painting shrunk to the cell, which leaves its edges half there.
    Painting,
}

/// How a cell becomes the size he is drawn at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fit {
    /// Each pixel repeated this many times.
    Whole(u32),
    /// Smoothed to this many pixels, wide and tall.
    Smooth(u32, u32),
}

impl Pack {
    /// Load a pack folder: `companion.json`, the sheet it names beside it,
    /// and that sheet's `@2x` twin if there is one (`sheet.png` and
    /// `sheet@2x.png`, the convention the skins' chrome already uses, D76).
    pub fn load(dir: &Path) -> Result<Pack, String> {
        let json = std::fs::read_to_string(dir.join("companion.json"))
            .map_err(|e| format!("{}: no companion.json ({e})", dir.display()))?;
        let sprite = sprite_name(&json)?;
        let sheet = std::fs::read(dir.join(&sprite))
            .map_err(|e| format!("{}: the sheet {sprite} would not open ({e})", dir.display()))?;
        let stem = &sprite[..sprite.len() - ".png".len()];
        let twin = dir.join(format!("{stem}@2x.png"));
        let sheet2x = if twin.is_file() {
            Some(std::fs::read(&twin).map_err(|e| format!("{}: {e}", twin.display()))?)
        } else {
            None
        };
        Pack::parse_with_2x(&json, &sheet, sheet2x.as_deref())
    }

    /// Check a manifest against its sheet and cut the cells out. Pure, for tests.
    #[cfg(test)]
    pub fn parse(json: &str, sheet_png: &[u8]) -> Result<Pack, String> {
        Pack::parse_with_2x(json, sheet_png, None)
    }

    /// As `parse`, with the sheet's `@2x` twin when there is one. The twin must
    /// be exactly twice the sheet, or the pack is refused, not half-loaded.
    pub fn parse_with_2x(
        json: &str,
        sheet_png: &[u8],
        sheet2x_png: Option<&[u8]>,
    ) -> Result<Pack, String> {
        let m: Manifest = serde_json::from_str(json).map_err(|e| format!("companion.json: {e}"))?;
        if m.format != FORMAT {
            return Err(format!("not an {FORMAT} pack (format is {:?})", m.format));
        }
        plain_png(&m.sprite)?;
        let [fw, fh] = m.frame_size;
        if fw == 0 || fh == 0 || fw > MAX_FRAME_SIDE || fh > MAX_FRAME_SIDE {
            return Err(format!(
                "frameSize {fw}x{fh} is outside 1..={MAX_FRAME_SIDE}"
            ));
        }
        let [ax, ay] = m.anchor;
        if ax >= fw || ay >= fh {
            return Err(format!("anchor {ax},{ay} is outside the {fw}x{fh} cell"));
        }
        if !(m.walk_px_per_sec.is_finite() && m.walk_px_per_sec >= 0.0) {
            return Err("walkPxPerSec must be a number, zero or more".into());
        }

        // Unknown states are ignored, like unknown keys: a pack cannot add a
        // behaviour, and a newer format's extra state is not an error here.
        let mut states = BTreeMap::new();
        for (name, s) in m.states {
            if !STATES.contains(&name.as_str()) || s.frames.is_empty() {
                continue;
            }
            check_state(&name, &s)?;
            states.insert(name, s);
        }
        if !states.contains_key("idle") {
            return Err("no idle frames: idle is the one state a pack cannot go without".into());
        }

        let sheet = decode(sheet_png, MAX_SHEET_SIDE)?;
        let cols = sheet.w / fw;
        let rows = sheet.h / fh;
        let mut cells = BTreeMap::new();
        for s in states.values() {
            for &i in &s.frames {
                if i >= cols * rows {
                    return Err(format!(
                        "frame {i} is off the sheet ({cols} x {rows} cells of {fw}x{fh})"
                    ));
                }
                cells
                    .entry(i)
                    .or_insert_with(|| cut(&sheet, (i % cols) * fw, (i / cols) * fh, fw, fh));
            }
        }
        let cells2x = match sheet2x_png {
            None => None,
            Some(bytes) => {
                let big = decode(bytes, 2 * MAX_SHEET_SIDE)?;
                if (big.w, big.h) != (2 * sheet.w, 2 * sheet.h) {
                    return Err(format!(
                        "the @2x sheet is {}x{}; it must be twice the sheet, {}x{}",
                        big.w,
                        big.h,
                        2 * sheet.w,
                        2 * sheet.h
                    ));
                }
                let (w2, h2) = (2 * fw, 2 * fh);
                let cut2 = |i: u32| cut(&big, (i % cols) * w2, (i / cols) * h2, w2, h2);
                Some(cells.keys().map(|&i| (i, cut2(i))).collect())
            }
        };
        let art = art(&cells, cells2x.as_ref());
        Ok(Pack {
            name: m.name,
            frame: (fw, fh),
            anchor: (ax, ay),
            walk_px_per_sec: m.walk_px_per_sec,
            default_count: m.default_count.max(1),
            states,
            cells,
            cells2x,
            art,
        })
    }

    /// A state by name, or `idle` when the pack has no frames for it.
    pub fn state(&self, name: &str) -> &State {
        self.states.get(name).unwrap_or(&self.states["idle"])
    }

    /// A cell by its sheet index. Every index a state names was cut at load.
    #[cfg(test)]
    pub fn cell(&self, index: u32) -> &Rgba {
        &self.cells[&index]
    }

    /// The cell to draw at a whole-number `scale`, and how to bring it to that
    /// size. At 1x and 2x that is the sheet of that size (D160). Past them,
    /// pixel art is repeated wherever its own pixels go in whole, and anything
    /// else is smoothed up from the 2x cell, the most detail there is (D238).
    pub fn cell_for(&self, index: u32, scale: u32) -> (&Rgba, Fit) {
        let scale = scale.max(1);
        let even = scale.is_multiple_of(2);
        let goes_in_whole = match self.art {
            Art::Pixels => true,
            Art::BigPixels => even,
            Art::Painting => false,
        };
        match &self.cells2x {
            Some(big) if scale > 2 && !goes_in_whole => {
                let (w, h) = self.frame;
                (&big[&index], Fit::Smooth(w * scale, h * scale))
            }
            Some(big) if even => (&big[&index], Fit::Whole(scale / 2)),
            _ => (&self.cells[&index], Fit::Whole(scale)),
        }
    }
}

/// The sheet's file name, read before anything else so a manifest cannot
/// point outside its own folder.
fn sprite_name(json: &str) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Just {
        sprite: String,
    }
    let s = serde_json::from_str::<Just>(json)
        .map_err(|e| format!("companion.json: {e}"))?
        .sprite;
    plain_png(&s)?;
    Ok(s)
}

/// A file name beside `companion.json`: no folder, no drive, no `..`.
fn plain_png(s: &str) -> Result<(), String> {
    let plain = !s.is_empty()
        && s != "."
        && s != ".."
        && !s.contains(['/', '\\', ':'])
        && s.to_ascii_lowercase().ends_with(".png");
    if plain {
        Ok(())
    } else {
        Err(format!("sprite {s:?} must be a .png beside companion.json"))
    }
}

fn check_state(name: &str, s: &State) -> Result<(), String> {
    if s.frames.len() > MAX_FRAMES_PER_STATE {
        return Err(format!("{name}: more than {MAX_FRAMES_PER_STATE} frames"));
    }
    if let Some(fps) = s.fps {
        if !(fps > 0.0 && fps <= 60.0) {
            return Err(format!("{name}: fps {fps} is outside (0, 60]"));
        }
    }
    match s.sync_to.as_deref() {
        None | Some("beat") => {}
        Some(other) => return Err(format!("{name}: syncTo {other:?} is not \"beat\"")),
    }
    if !(1..=MAX_FRAMES_PER_BEAT).contains(&s.frames_per_beat) {
        return Err(format!(
            "{name}: framesPerBeat {} is outside 1..={MAX_FRAMES_PER_BEAT}",
            s.frames_per_beat
        ));
    }
    if s.frames_per_beat > 1 && s.sync_to.is_none() {
        return Err(format!("{name}: framesPerBeat needs syncTo \"beat\""));
    }
    if let Some(then) = &s.then {
        if !STATES.contains(&then.as_str()) {
            return Err(format!("{name}: then {then:?} is not a state"));
        }
    }
    if s.fps.is_none() && s.sync_to.is_none() {
        return Err(format!("{name}: needs fps or syncTo"));
    }
    Ok(())
}

/// Decode a PNG to straight RGBA8, refusing one over `max` a side before it is read.
fn decode(bytes: &[u8], max: u32) -> Result<Rgba, String> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec
        .read_info()
        .map_err(|e| format!("the sheet is not a PNG: {e}"))?;
    let (w, h) = {
        let info = reader.info();
        (info.width, info.height)
    };
    if w > max || h > max {
        return Err(format!("the sheet is {w}x{h}; the limit is {max} a side"));
    }
    let mut buf = vec![
        0;
        reader
            .output_buffer_size()
            .ok_or("the sheet is too large")?
    ];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("the sheet would not decode: {e}"))?;
    let n = (w * h) as usize;
    let px = match info.color_type {
        png::ColorType::Rgba => buf[..n * 4].to_vec(),
        png::ColorType::Rgb => buf[..n * 3]
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => buf[..n * 2]
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => buf[..n].iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return Err("the sheet's palette did not expand".into()),
    };
    Ok(Rgba { w, h, px })
}

/// What the cells a pack shows are, all of them together: he does not change
/// style from one pose to the next.
fn art(cells: &BTreeMap<u32, Rgba>, cells2x: Option<&BTreeMap<u32, Rgba>>) -> Art {
    let Some(big) = cells2x else {
        return Art::Pixels;
    };
    let half_there = |c: &Rgba| c.px.chunks_exact(4).any(|p| p[3] != 0 && p[3] != 255);
    if cells.iter().all(|(i, small)| is_doubled(small, &big[i])) {
        Art::Pixels
    } else if big.values().any(half_there) {
        Art::Painting
    } else {
        Art::BigPixels
    }
}

/// Whether `big` is `small` with every pixel doubled, as pixel art's twin is.
/// It may sit one pixel to either side: the importer centres a pose on each
/// sheet by itself, and half a pixel on one is a whole one on the other
/// (D165). The colour under a fully transparent pixel is nobody's business.
fn is_doubled(small: &Rgba, big: &Rgba) -> bool {
    let at = |c: &Rgba, x: i64, y: u32| {
        if x < 0 || x >= c.w as i64 {
            return [0; 4];
        }
        let i = ((y * c.w + x as u32) * 4) as usize;
        let p = [c.px[i], c.px[i + 1], c.px[i + 2], c.px[i + 3]];
        if p[3] == 0 {
            [0; 4]
        } else {
            p
        }
    };
    [0, -1, 1].into_iter().any(|aside| {
        (0..big.h).all(|y| {
            (0..big.w as i64).all(|x| at(big, x, y) == at(small, (x - aside).div_euclid(2), y / 2))
        })
    })
}

fn cut(sheet: &Rgba, x: u32, y: u32, w: u32, h: u32) -> Rgba {
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for row in y..y + h {
        let start = ((row * sheet.w + x) * 4) as usize;
        px.extend_from_slice(&sheet.px[start..start + (w * 4) as usize]);
    }
    Rgba { w, h, px }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A sheet of `cols` x `rows` cells of `side` px, each cell filled with its
    /// own index in the red channel, fully opaque.
    pub(crate) fn sheet(cols: u32, rows: u32, side: u32) -> Vec<u8> {
        let (w, h) = (cols * side, rows * side);
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let i = (y / side) * cols + x / side;
                px.extend_from_slice(&[i as u8, 0, 0, 255]);
            }
        }
        encode(w, h, &px)
    }

    fn encode(w: u32, h: u32, px: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, w, h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().unwrap().write_image_data(px).unwrap();
        }
        out
    }

    fn manifest(states: &str) -> String {
        format!(
            r#"{{"format":"hp-companion/1","name":"T","sprite":"sheet.png",
                "frameSize":[4,4],"anchor":[2,3],"states":{{{states}}}}}"#
        )
    }

    const IDLE: &str = r#""idle":{"frames":[0,1],"fps":4,"loop":true}"#;

    #[test]
    fn the_captains_own_pack_loads() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skins/companions/captain");
        let p = Pack::load(&dir).expect("the shipped pack loads");
        assert_eq!(p.name, "Cap'n Capy");
        assert_eq!(p.frame, (96, 106), "room to dance beside the boombox");
        assert_eq!(p.anchor, (48, 105), "feet on the cell's bottom edge");
        assert_eq!(p.default_count, 1, "one captain, not a flock (#192)");
        assert_eq!(p.state("dance").sync_to.as_deref(), Some("beat"));
        assert_eq!(p.state("dance").frames_per_beat, 4, "whole moves (D288)");
        assert_eq!(
            p.state("dance").frames.len() % 16,
            0,
            "whole bars, so the routine comes round on the one"
        );
        let idle = p.cell(p.state("idle").frames[0]);
        assert_eq!((idle.w, idle.h), (96, 106));
        assert_eq!(idle.px[3], 0, "the corner is transparent");
        let (big, by) = p.cell_for(p.state("idle").frames[0], 2);
        assert_eq!(
            (big.w, by),
            (192, Fit::Whole(1)),
            "beside 2x chrome, drawn from sheet@2x.png"
        );
    }

    #[test]
    fn the_shipped_packs_are_paintings_and_are_smoothed_past_2x() {
        for name in ["captain", "wee-man", "senor-bones"] {
            let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../skins/companions")
                .join(name);
            let p = Pack::load(&dir).expect("the shipped pack loads");
            let (c, fit) = p.cell_for(p.state("idle").frames[0], 3);
            let (w, h) = p.frame;
            assert_eq!((c.w, fit), (2 * w, Fit::Smooth(3 * w, 3 * h)), "{name}");
        }
    }

    #[test]
    fn wee_mans_own_pack_loads() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skins/companions/wee-man");
        let p = Pack::load(&dir).expect("the shipped pack loads");
        assert_eq!(p.name, "Wee Man");
        assert_eq!((p.frame, p.anchor), ((64, 64), (32, 63)));
        assert_eq!(p.default_count, 1, "one kitten with a name");
        assert_eq!(p.state("dance").frames_per_beat, 1, "a pose a beat, unsaid");
        // His grooming row became idle's moments: the pose, then a blink, a
        // lick and a look up, each after the pose held eleven frames (D164).
        let idle = &p.state("idle").frames;
        assert_eq!(idle.len(), 36);
        assert_eq!((idle[11], idle[23], idle[35]), (1, 2, 3));
        assert_eq!(
            p.state("startle").frames,
            [32, 33],
            "the leap, then landing puffed"
        );
        assert_eq!(p.cell_for(p.state("walk").frames[0], 2).0.w, 128);
    }

    #[test]
    fn senor_bones_own_pack_loads() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skins/companions/senor-bones");
        let p = Pack::load(&dir).expect("the shipped pack loads");
        assert_eq!(p.name, "Señor Bones");
        assert_eq!((p.frame, p.anchor), ((64, 64), (32, 63)));
        assert_eq!(p.default_count, 1);
        // His first row became idle's moments: the pose, then a blink, a
        // strum and two verses sung, each after the pose held (D176).
        let idle = &p.state("idle").frames;
        assert_eq!(
            (idle[0], idle[11], idle[23], idle[35], idle[47]),
            (0, 1, 2, 3, 4)
        );
        assert_eq!(p.state("walk").frames.len(), 7);
        assert_eq!(p.state("dance").frames.len(), 6);
        assert_eq!(
            p.state("startle").frames,
            [32, 33],
            "the jump, then landing dizzy"
        );
        // The sheet has no scruff pose: held up, he sits with his legs out.
        assert_eq!(p.state("carry").frames, [48]);
        assert_eq!(p.cell_for(p.state("walk").frames[0], 2).0.w, 128);
    }

    #[test]
    fn an_even_scale_draws_the_2x_cell_and_an_odd_one_the_1x() {
        let p =
            Pack::parse_with_2x(&manifest(IDLE), &sheet(8, 1, 4), Some(&sheet(8, 1, 8))).unwrap();
        let w = |scale| {
            let (c, by) = p.cell_for(0, scale);
            (c.w, by)
        };
        assert_eq!(w(1), (4, Fit::Whole(1)));
        assert_eq!(w(2), (8, Fit::Whole(1)));
        assert_eq!(
            w(3),
            (4, Fit::Whole(3)),
            "an odd scale has no 2x cell to halve"
        );
        assert_eq!(w(4), (8, Fit::Whole(2)));
        assert_eq!(p.cell_for(1, 2).0.px[0], 1, "the 2x twin of the same cell");
    }

    /// `sheet`, with one pixel of the cell at `index` at this alpha and lit in
    /// the blue channel.
    fn touched(cols: u32, side: u32, index: u32, alpha: u8) -> Vec<u8> {
        let mut s = decode(&sheet(cols, 1, side), MAX_SHEET_SIDE).unwrap();
        let at = (index * side * 4) as usize;
        s.px[at + 2] = 9;
        s.px[at + 3] = alpha;
        encode(s.w, s.h, &s.px)
    }

    #[test]
    fn a_painting_is_drawn_from_its_own_sheets_and_smoothed_past_them() {
        // One pixel half there that the 1x sheet does not have makes it a
        // painting, whichever cell is being drawn.
        let twin = touched(8, 8, 1, 128);
        let p = Pack::parse_with_2x(&manifest(IDLE), &sheet(8, 1, 4), Some(&twin)).unwrap();
        let w = |scale| {
            let (c, fit) = p.cell_for(0, scale);
            (c.w, fit)
        };
        assert_eq!(w(1), (4, Fit::Whole(1)));
        assert_eq!(w(2), (8, Fit::Whole(1)), "its own size: untouched");
        assert_eq!(w(3), (8, Fit::Smooth(12, 12)));
        assert_eq!(w(4), (8, Fit::Smooth(16, 16)));
    }

    #[test]
    fn pixel_art_at_the_2x_size_is_repeated_where_it_goes_in_whole() {
        // The same detail, but no pixel half there: drawn at that size.
        let twin = touched(8, 8, 1, 255);
        let p = Pack::parse_with_2x(&manifest(IDLE), &sheet(8, 1, 4), Some(&twin)).unwrap();
        let w = |scale| {
            let (c, fit) = p.cell_for(0, scale);
            (c.w, fit)
        };
        assert_eq!(w(1), (4, Fit::Whole(1)));
        assert_eq!(w(2), (8, Fit::Whole(1)));
        assert_eq!(w(3), (8, Fit::Smooth(12, 12)), "8 into 12 does not go");
        assert_eq!(w(4), (8, Fit::Whole(2)));
        assert_eq!(w(6), (8, Fit::Whole(3)));
    }

    #[test]
    fn a_cell_no_state_shows_does_not_make_pixel_art_a_painting() {
        let twin = touched(8, 8, 5, 128);
        let p = Pack::parse_with_2x(&manifest(IDLE), &sheet(8, 1, 4), Some(&twin)).unwrap();
        assert_eq!(p.cell_for(0, 3).1, Fit::Whole(3));
    }

    /// A 6 x 6 cell with a pose two pixels wide in it, and that cell doubled
    /// with the pose moved `aside` pixels.
    fn pose_and_twin(aside: i64) -> (Rgba, Rgba) {
        let draw = |side: i64, on: &dyn Fn(i64) -> Option<i64>| Rgba {
            w: side as u32,
            h: side as u32,
            px: (0..side * side)
                .flat_map(|i| match on(i % side) {
                    Some(n) => [60 * n as u8, 50, 7, 255],
                    None => [0; 4],
                })
                .collect(),
        };
        let pose = |x: i64| (2..4).contains(&x).then_some(x);
        (
            draw(6, &pose),
            draw(12, &|x| pose((x - aside).div_euclid(2))),
        )
    }

    #[test]
    fn pixel_art_whose_twin_sits_a_pixel_aside_is_still_pixel_art() {
        for (aside, doubled) in [(0, true), (-1, true), (1, true), (2, false), (-2, false)] {
            let (small, big) = pose_and_twin(aside);
            assert_eq!(is_doubled(&small, &big), doubled, "moved {aside}");
        }
    }

    #[test]
    fn a_painting_in_a_cell_that_is_not_square_keeps_its_shape() {
        // Eight cells of 4 x 2, with one pixel of the twin's first cell lit.
        let json = manifest(IDLE)
            .replace("[4,4]", "[4,2]")
            .replace("[2,3]", "[2,1]");
        let top = |png: &[u8], h: u32| {
            let s = decode(png, MAX_SHEET_SIDE).unwrap();
            encode(s.w, h, &s.px[..(s.w * h * 4) as usize])
        };
        let (small, big) = (top(&sheet(8, 1, 4), 2), top(&touched(8, 8, 0, 128), 4));
        let p = Pack::parse_with_2x(&json, &small, Some(&big)).unwrap();
        assert_eq!(p.cell_for(0, 3).1, Fit::Smooth(12, 6));
    }

    #[test]
    fn the_colour_under_a_transparent_pixel_does_not_make_a_painting() {
        let clear = |rgb: u8, w: u32, h: u32| Rgba {
            w,
            h,
            px: [rgb, rgb, rgb, 0].repeat((w * h) as usize),
        };
        assert!(is_doubled(&clear(0, 2, 2), &clear(255, 4, 4)));
    }

    #[test]
    fn without_a_2x_sheet_the_1x_cell_is_doubled() {
        let p = Pack::parse(&manifest(IDLE), &sheet(8, 1, 4)).unwrap();
        let (c, by) = p.cell_for(0, 2);
        assert_eq!((c.w, by), (4, Fit::Whole(2)));
    }

    #[test]
    fn a_2x_sheet_that_is_not_twice_the_sheet_refuses_the_pack() {
        let e = Pack::parse_with_2x(&manifest(IDLE), &sheet(8, 1, 4), Some(&sheet(8, 1, 6)));
        assert!(e.unwrap_err().contains("twice the sheet"));
    }

    #[test]
    fn cells_are_cut_by_index_row_by_row() {
        let p = Pack::parse(&manifest(IDLE), &sheet(8, 2, 4)).unwrap();
        assert_eq!(p.cell(0).px[0], 0);
        assert_eq!(p.cell(1).px[0], 1);
        let p = Pack::parse(
            &manifest(&format!(r#"{IDLE},"sleep":{{"frames":[8,9],"fps":1}}"#)),
            &sheet(8, 2, 4),
        )
        .unwrap();
        assert_eq!(p.cell(9).px[0], 9, "index 9 is row 1, column 1");
    }

    #[test]
    fn a_missing_state_falls_back_to_idle() {
        let p = Pack::parse(&manifest(IDLE), &sheet(8, 1, 4)).unwrap();
        assert_eq!(p.state("walk"), p.state("idle"));
    }

    #[test]
    fn no_idle_is_a_hard_failure() {
        let e = Pack::parse(
            &manifest(r#""walk":{"frames":[0],"fps":8}"#),
            &sheet(8, 1, 4),
        );
        assert!(e.unwrap_err().contains("idle"));
    }

    #[test]
    fn unknown_keys_and_states_are_ignored() {
        let json = manifest(&format!(r#"{IDLE},"fly":{{"frames":[0],"fps":2}}"#))
            .replace(r#""name":"T""#, r#""name":"T","hat":"tall""#);
        let p = Pack::parse(&json, &sheet(8, 1, 4)).unwrap();
        assert_eq!(
            p.state("fly"),
            p.state("idle"),
            "a pack cannot add a behaviour"
        );
    }

    #[test]
    fn a_long_frame_list_loads_and_only_an_absurd_one_is_refused() {
        // Idle as `sheet.ps1` writes 32 poses: each later pose after the
        // first held eleven frames, 372 entries over 32 cells (D183).
        let held: Vec<String> = (1..32)
            .flat_map(|m| std::iter::repeat_n(0, 11).chain(std::iter::once(m)))
            .map(|i: u32| i.to_string())
            .collect();
        let idle =
            |frames: &[String]| format!(r#""idle":{{"frames":[{}],"fps":4}}"#, frames.join(","));
        let p = Pack::parse(&manifest(&idle(&held)), &sheet(32, 1, 4)).unwrap();
        assert_eq!(p.state("idle").frames.len(), 372);
        assert_eq!(p.cell(31).px[0], 31, "every distinct cell is cut once");
        let most = vec!["0".to_string(); MAX_FRAMES_PER_STATE];
        assert!(Pack::parse(&manifest(&idle(&most)), &sheet(8, 1, 4)).is_ok());
        let past = vec!["0".to_string(); MAX_FRAMES_PER_STATE + 1];
        let e = Pack::parse(&manifest(&idle(&past)), &sheet(8, 1, 4)).unwrap_err();
        assert!(e.contains("more than 1024 frames"), "{e}");
    }

    #[test]
    fn a_sheet_wider_than_eight_cells_is_read_by_its_own_width() {
        // 20 cells a row: dance's 20th pose is row 2, column 19.
        let dance = format!(
            r#"{IDLE},"dance":{{"frames":[{}],"syncTo":"beat"}}"#,
            (40..60)
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
        let p = Pack::parse_with_2x(&manifest(&dance), &sheet(20, 7, 4), Some(&sheet(20, 7, 8)))
            .unwrap();
        assert_eq!(p.state("dance").frames.len(), 20);
        assert_eq!(p.cell(59).px[0], 59);
        assert_eq!(p.cell_for(59, 2).0.px[0], 59, "the twin's cell too");
    }

    #[test]
    fn a_frame_off_the_sheet_refuses_the_whole_pack() {
        let e = Pack::parse(
            &manifest(r#""idle":{"frames":[0,99],"fps":4}"#),
            &sheet(8, 1, 4),
        );
        assert!(e.unwrap_err().contains("off the sheet"));
    }

    #[test]
    fn bad_values_are_refused() {
        for (states, why) in [
            (r#""idle":{"frames":[0],"fps":0}"#, "fps"),
            (r#""idle":{"frames":[0],"fps":4,"then":"explode"}"#, "then"),
            (r#""idle":{"frames":[0],"syncTo":"bar"}"#, "syncTo"),
            (r#""idle":{"frames":[0]}"#, "fps or syncTo"),
            (
                r#""idle":{"frames":[0],"syncTo":"beat","framesPerBeat":0}"#,
                "framesPerBeat 0",
            ),
            (
                r#""idle":{"frames":[0],"syncTo":"beat","framesPerBeat":9}"#,
                "framesPerBeat 9",
            ),
            (
                r#""idle":{"frames":[0],"fps":4,"framesPerBeat":4}"#,
                "framesPerBeat needs syncTo",
            ),
        ] {
            let e = Pack::parse(&manifest(states), &sheet(8, 1, 4)).unwrap_err();
            assert!(e.contains(why), "{states} -> {e}");
        }
        let wrong = manifest(IDLE).replace("hp-companion/1", "hp-companion/9");
        assert!(Pack::parse(&wrong, &sheet(8, 1, 4)).is_err());
        let outside = manifest(IDLE).replace("[2,3]", "[2,4]");
        assert!(Pack::parse(&outside, &sheet(8, 1, 4))
            .unwrap_err()
            .contains("anchor"));
    }

    #[test]
    fn a_sprite_path_cannot_leave_the_pack() {
        for bad in ["../x.png", "..\\x.png", "C:x.png", "sub/x.png", "x.gif", ""] {
            let json = format!(r#"{{"sprite":{bad:?}}}"#);
            assert!(sprite_name(&json).is_err(), "{bad}");
        }
        assert_eq!(
            sprite_name(r#"{"sprite":"sheet.png"}"#).unwrap(),
            "sheet.png"
        );
    }

    #[test]
    fn an_oversized_sheet_is_refused_before_decoding() {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, MAX_SHEET_SIDE + 1, 1);
            enc.set_color(png::ColorType::Grayscale);
            enc.write_header()
                .unwrap()
                .write_image_data(&vec![0; (MAX_SHEET_SIDE + 1) as usize])
                .unwrap();
        }
        assert!(Pack::parse(&manifest(IDLE), &out)
            .unwrap_err()
            .contains("limit"));
    }
}
