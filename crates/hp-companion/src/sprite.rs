//! A cell made ready for the screen: scaled by a whole number, so pixel art
//! stays pixel art (the same rule as the player's chrome, D76: no fractional
//! scaling), or smoothed to size when it is a painting drawn past its own
//! sheets (D238); mirrored when he faces left, and premultiplied BGRA, which is
//! the one layout a per-pixel-alpha layered window takes.

use crate::pack::{Fit, Rgba};

/// Premultiplied BGRA, top-down.
#[derive(Debug, Clone, PartialEq)]
pub struct Bgra {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

/// `cell` brought to size as `fit` says, mirrored if `flip`, premultiplied.
pub fn render(cell: &Rgba, fit: Fit, flip: bool) -> Bgra {
    match fit {
        Fit::Whole(scale) => repeated(cell, scale, flip),
        Fit::Smooth(w, h) => smoothed(cell, w, h, flip),
    }
}

/// Catmull-Rom, one way and then the other: smooth between the pixels, and
/// sharper at an edge than a plain blend. Premultiplied first, so the colour
/// under a transparent pixel never bleeds into the outline. Past the cell's
/// edge the edge itself is repeated, so his feet stay solid on the line they
/// stand on.
fn smoothed(cell: &Rgba, w: u32, h: u32, flip: bool) -> Bgra {
    let src = repeated(cell, 1, flip);
    let (across, down) = (taps(src.w, w), taps(src.h, h));
    let mut wide = vec![0f32; (w * src.h * 4) as usize];
    for (y, row) in wide.chunks_exact_mut((w * 4) as usize).enumerate() {
        let line = y * (src.w * 4) as usize;
        for (out, tap) in row.chunks_exact_mut(4).zip(&across) {
            for &(at, k) in tap {
                for (c, v) in out.iter_mut().enumerate() {
                    *v += k * src.px[line + at * 4 + c] as f32;
                }
            }
        }
    }
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for tap in &down {
        for x in 0..w as usize {
            let mut sum = [0f32; 4];
            for &(at, k) in tap {
                let i = (at * w as usize + x) * 4;
                for (c, v) in sum.iter_mut().enumerate() {
                    *v += k * wide[i + c];
                }
            }
            // The curve overshoots at a hard edge, and a premultiplied colour
            // brighter than its alpha is not a colour.
            let a = sum[3].round().clamp(0.0, 255.0);
            px.extend(sum[..3].iter().map(|v| v.round().clamp(0.0, a) as u8));
            px.push(a as u8);
        }
    }
    Bgra { w, h, px }
}

/// For each of `to` pixels, the four of `from` it is made of and their weights,
/// which add up to one.
fn taps(from: u32, to: u32) -> Vec<[(usize, f32); 4]> {
    let last = from as i64 - 1;
    (0..to)
        .map(|i| {
            let at = (i as f32 + 0.5) * from as f32 / to as f32 - 0.5;
            let (first, t) = (at.floor(), at - at.floor());
            let (t2, t3) = (t * t, t * t * t);
            let k = [
                (-t3 + 2.0 * t2 - t) / 2.0,
                (3.0 * t3 - 5.0 * t2 + 2.0) / 2.0,
                (-3.0 * t3 + 4.0 * t2 + t) / 2.0,
                (t3 - t2) / 2.0,
            ];
            let pixel = |n: i64| (first as i64 - 1 + n).clamp(0, last) as usize;
            [
                (pixel(0), k[0]),
                (pixel(1), k[1]),
                (pixel(2), k[2]),
                (pixel(3), k[3]),
            ]
        })
        .collect()
}

/// Nearest-neighbour by `scale` (1 or more), mirrored if `flip`, premultiplied.
fn repeated(cell: &Rgba, scale: u32, flip: bool) -> Bgra {
    let s = scale.max(1);
    let (w, h) = (cell.w * s, cell.h * s);
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let sx = if flip { cell.w - 1 - x / s } else { x / s };
            let i = (((y / s) * cell.w + sx) * 4) as usize;
            let [r, g, b, a] = [cell.px[i], cell.px[i + 1], cell.px[i + 2], cell.px[i + 3]];
            px.extend_from_slice(&[premul(b, a), premul(g, a), premul(r, a), a]);
        }
    }
    Bgra { w, h, px }
}

/// `c * a / 255`, rounded, so a fully transparent pixel is all zeros and an
/// opaque one is unchanged.
fn premul(c: u8, a: u8) -> u8 {
    ((c as u32 * a as u32 + 127) / 255) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell() -> Rgba {
        // 2x1: an opaque red pixel, then a half-transparent white one.
        Rgba {
            w: 2,
            h: 1,
            px: vec![255, 0, 0, 255, 255, 255, 255, 128],
        }
    }

    #[test]
    fn channels_come_out_bgra_and_premultiplied() {
        let b = render(&cell(), Fit::Whole(1), false);
        assert_eq!(&b.px[0..4], &[0, 0, 255, 255], "red, opaque, as BGRA");
        assert_eq!(
            &b.px[4..8],
            &[128, 128, 128, 128],
            "white at half alpha is half bright"
        );
    }

    #[test]
    fn a_transparent_pixel_is_all_zeros() {
        let c = Rgba {
            w: 1,
            h: 1,
            px: vec![200, 100, 50, 0],
        };
        assert_eq!(render(&c, Fit::Whole(1), false).px, vec![0, 0, 0, 0]);
    }

    #[test]
    fn scale_repeats_each_pixel_whole() {
        let b = render(&cell(), Fit::Whole(2), false);
        assert_eq!((b.w, b.h), (4, 2));
        let row = |y: usize| &b.px[y * 16..y * 16 + 16];
        assert_eq!(row(0), row(1), "both rows the same");
        assert_eq!(&row(0)[0..4], &row(0)[4..8], "the red pixel twice");
    }

    #[test]
    fn flip_mirrors_left_to_right() {
        let b = render(&cell(), Fit::Whole(1), true);
        assert_eq!(&b.px[0..4], &[128, 128, 128, 128]);
        assert_eq!(&b.px[4..8], &[0, 0, 255, 255]);
    }

    /// A 4 x 4 cell, clear but for its bottom row. The clear pixels are bright
    /// green underneath, which must never show.
    fn feet() -> Rgba {
        let clear = [0, 255, 0, 0].repeat(12);
        let solid = [200, 100, 50, 255].repeat(4);
        Rgba {
            w: 4,
            h: 4,
            px: [clear, solid].concat(),
        }
    }

    #[test]
    fn smoothing_keeps_a_flat_colour_flat() {
        let c = Rgba {
            w: 4,
            h: 4,
            px: [200, 100, 50, 255].repeat(16),
        };
        let b = render(&c, Fit::Smooth(6, 6), false);
        assert_eq!((b.w, b.h), (6, 6));
        assert!(b.px.chunks_exact(4).all(|p| p == [50, 100, 200, 255]));
    }

    #[test]
    fn smoothing_leaves_his_feet_solid_and_no_fringe_round_him() {
        let b = render(&feet(), Fit::Smooth(6, 6), false);
        let alpha = |y: usize| b.px[y * 24 + 3];
        assert_eq!(alpha(5), 255, "solid on the line he stands on");
        assert_eq!(alpha(0), 0, "clear well above him");
        for p in b.px.chunks_exact(4) {
            assert!(p[..3].iter().all(|&c| c <= p[3]), "still premultiplied");
            assert!(p[1] <= p[2], "no green from under the clear pixels: {p:?}");
        }
        assert!(
            b.px.chunks_exact(4).any(|p| p[3] > 0 && p[3] < 255),
            "an edge between the two, not a step"
        );
    }

    #[test]
    fn smoothing_leans_on_the_nearer_pixel_and_no_colour_outshines_its_alpha() {
        // White, black, white at half strength, then nothing.
        let c = Rgba {
            w: 4,
            h: 1,
            px: [
                [255, 255, 255, 255],
                [0, 0, 0, 255],
                [255, 255, 255, 128],
                [0; 4],
            ]
            .concat(),
        };
        let b = render(&c, Fit::Smooth(8, 1), false);
        let (blue, alpha): (Vec<u8>, Vec<u8>) = b.px.chunks_exact(4).map(|p| (p[0], p[3])).unzip();
        assert!(blue[0] > 250 && blue[1] > 150, "white: {blue:?}");
        assert!(blue[2] < 100 && blue[3] < 60, "black: {blue:?}");
        assert!(alpha[2] > 250 && alpha[7] < 10, "solid to clear: {alpha:?}");
        assert!(
            blue.iter().zip(&alpha).all(|(b, a)| b <= a),
            "{blue:?} over {alpha:?}"
        );
    }

    #[test]
    fn a_smoothed_flip_is_the_mirror_of_the_smoothed_picture() {
        let c = Rgba {
            w: 4,
            h: 1,
            px: (0..16u8).map(|i| 255 - i * 15).collect(),
        };
        let (a, b) = (
            render(&c, Fit::Smooth(6, 3), false),
            render(&c, Fit::Smooth(6, 3), true),
        );
        for (l, r) in a.px.chunks_exact(24).zip(b.px.chunks_exact(24)) {
            let back: Vec<&[u8]> = r.chunks_exact(4).rev().collect();
            for (p, q) in l.chunks_exact(4).zip(back) {
                assert!(p.iter().zip(q).all(|(x, y)| x.abs_diff(*y) <= 1));
            }
        }
    }
}
