//! The library of brush tips and stamps: what there is, in what group, and what you have added. Tips are greyscale
//! pictures a brush lays in place of its round dab (`shape.rs`); stamps are vector displacement stamps (`vdm.rs`) that the
//! Stamp brush lays whole. Forty-nine tips and four stamps are made in code, so nothing needs a licence; the rest are
//! files in the config folder (`tips/` and `stamps/`), each in a group of your own choosing, with favourites kept beside them in `tips.json`.
//!
//! No window or card is touched here: `tipspanel.rs` draws it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::shape::{Made, Stamp, TipId, lattice, noise};
use crate::vdm::{MadeStamp, Vdm};

/// How many points across a tip made in code is.
const GEN_SIDE: usize = 96;

/// The groups the library sorts into.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize)]
pub enum Category {
    Shapes,
    Skin,
    Stone,
    Fabric,
    Scales,
    Fur,
    Wood,
    Ornament,
    Mine,
}

impl Category {
    pub const ALL: [Category; 9] = [Category::Shapes, Category::Skin, Category::Stone, Category::Fabric, Category::Scales, Category::Fur, Category::Wood, Category::Ornament, Category::Mine];

    pub fn name(self) -> &'static str {
        match self {
            Category::Shapes => "Shapes",
            Category::Skin => "Skin",
            Category::Stone => "Stone",
            Category::Fabric => "Fabric",
            Category::Scales => "Scales",
            Category::Fur => "Fur",
            Category::Wood => "Wood",
            Category::Ornament => "Ornament",
            Category::Mine => "Mine",
        }
    }
}

/// A tip made in code: its short name, what it's called, its group, the words to find it by, what it leaves, and its picture.
pub struct Gen {
    pub slug: &'static str,
    pub name: &'static str,
    pub category: Category,
    pub words: &'static str,
    pub about: &'static str,
    value: fn(f32, f32) -> f32,
}

impl Gen {
    /// The picture, `GEN_SIDE` points each way.
    pub fn stamp(&self) -> Stamp {
        let mut data = Vec::with_capacity(GEN_SIDE * GEN_SIDE);
        for j in 0..GEN_SIDE {
            for i in 0..GEN_SIDE {
                let (x, y) = ((i as f32 + 0.5) / GEN_SIDE as f32 * 2.0 - 1.0, (j as f32 + 0.5) / GEN_SIDE as f32 * 2.0 - 1.0);
                data.push((self.value)(x, y).clamp(0.0, 1.0));
            }
        }
        Stamp::from_unit(GEN_SIDE, GEN_SIDE, &data)
    }
}

pub fn generated(slug: &str) -> Option<&'static Gen> {
    GENERATED.iter().find(|g| g.slug == slug)
}

// ---- The pictures ----

use std::f32::consts::PI;

fn sstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn fract(x: f32) -> f32 {
    x - x.floor()
}

/// 1 inside, easing to 0 at the rim of the circle.
fn round_win(x: f32, y: f32, from: f32) -> f32 {
    1.0 - sstep(from, 1.0, (x * x + y * y).sqrt())
}

/// 1 inside, easing to 0 at the edges of the square.
fn square_win(x: f32, y: f32, from: f32) -> f32 {
    1.0 - sstep(from, 1.0, x.abs().max(y.abs()))
}

fn fbm(x: f32, y: f32, seed: u32) -> f32 {
    0.55 * noise(x, y, seed) + 0.3 * noise(x * 2.0, y * 2.0, seed + 1) + 0.15 * noise(x * 4.0, y * 4.0, seed + 2)
}

/// Cellular noise: the distance to the nearest point and to the next, and a number for the nearest point's cell (0 to 1). Cells are 1 across; `jitter` is how far a point strays from its cell's middle.
fn cells(x: f32, y: f32, seed: u32, jitter: f32) -> (f32, f32, f32) {
    let (ix, iy) = (x.floor() as i32, y.floor() as i32);
    let (mut f1, mut f2, mut id) = (9.0f32, 9.0f32, 0.0f32);
    for dj in -1..=1 {
        for di in -1..=1 {
            let (cx, cy) = (ix + di, iy + dj);
            let px = cx as f32 + 0.5 + (lattice(cx, cy, seed) - 0.5) * jitter;
            let py = cy as f32 + 0.5 + (lattice(cx, cy, seed + 7) - 0.5) * jitter;
            let d = ((x - px) * (x - px) + (y - py) * (y - py)).sqrt();
            if d < f1 {
                f2 = f1;
                f1 = d;
                id = lattice(cx, cy, seed + 13);
            } else if d < f2 {
                f2 = d;
            }
        }
    }
    (f1, f2, id)
}

fn pores(x: f32, y: f32) -> f32 {
    let (f1, _, _) = cells(x * 5.5, y * 5.5, 3, 0.85);
    (1.0 - sstep(0.06, 0.3, f1)) * round_win(x, y, 0.6)
}

fn fine_skin(x: f32, y: f32) -> f32 {
    sstep(0.25, 0.75, fbm(x * 9.0, y * 9.0, 5)) * round_win(x, y, 0.55)
}

fn wrinkles(x: f32, y: f32) -> f32 {
    let w = fbm(x * 2.0, y * 2.0, 9) * 0.8;
    let v = fbm(x * 1.6 + w, y * 5.0 + w * 2.0, 14);
    (1.0 - ((v - 0.5).abs() * 9.0).clamp(0.0, 1.0)).powf(1.5) * round_win(x, y, 0.55)
}

fn goosebumps(x: f32, y: f32) -> f32 {
    let (f1, _, _) = cells(x * 8.0, y * 8.0, 21, 0.7);
    (1.0 - sstep(0.0, 0.52, f1)) * round_win(x, y, 0.6)
}

fn scar(x: f32, y: f32) -> f32 {
    let wob = 0.06 * (x * 5.0).sin() + 0.04 * (x * 11.0 + 1.0).sin();
    let line = 1.0 - sstep(0.0, 0.16, (y - wob).abs());
    let ends = 1.0 - sstep(0.5, 0.92, x.abs());
    let tick = 1.0 - sstep(0.0, 0.07, (fract(x * 6.0) - 0.5).abs());
    let band = 1.0 - sstep(0.12, 0.36, (y - wob).abs());
    line.max(0.7 * tick * band) * ends
}

fn hide(x: f32, y: f32) -> f32 {
    let (f1, f2, _) = cells(x * 4.2, y * 4.2, 31, 0.9);
    sstep(0.0, 0.22, f2 - f1) * (0.8 + 0.2 * noise(x * 12.0, y * 12.0, 32)) * round_win(x, y, 0.65)
}

fn cracks(x: f32, y: f32) -> f32 {
    let (xw, yw) = (x + 0.35 * (noise(x * 2.5, y * 2.5, 2) - 0.5), y + 0.35 * (noise(x * 2.5 + 9.0, y * 2.5, 3) - 0.5));
    let (f1, f2, _) = cells(xw * 2.2, yw * 2.2, 41, 1.0);
    (1.0 - sstep(0.015, 0.09, f2 - f1)) * round_win(x, y, 0.7)
}

fn rough_stone(x: f32, y: f32) -> f32 {
    let n = fbm(x * 4.0, y * 4.0, 51) * 0.65 + fbm(x * 14.0, y * 14.0, 52) * 0.35;
    sstep(0.2, 0.8, n) * round_win(x, y, 0.45)
}

fn chipped(x: f32, y: f32) -> f32 {
    let (f1, f2, id) = cells(x * 3.2, y * 3.2, 61, 0.9);
    (0.25 + 0.75 * id) * sstep(0.0, 0.05, f2 - f1) * round_win(x, y, 0.6)
}

fn craters(x: f32, y: f32) -> f32 {
    let (f1, _, _) = cells(x * 3.0, y * 3.0, 71, 0.8);
    let t = f1 / 0.42;
    (1.0 - ((t - 0.85).abs() / 0.3).min(1.0)) * round_win(x, y, 0.6)
}

fn cobbles(x: f32, y: f32) -> f32 {
    let (f1, f2, _) = cells(x * 3.4, y * 3.4, 81, 0.55);
    sstep(0.0, 0.42, f2 - f1).powf(0.7) * round_win(x, y, 0.65)
}

fn strata(x: f32, y: f32) -> f32 {
    let w = fbm(x * 2.0, y * 1.0, 91);
    let band = 0.5 + 0.5 * ((y * 11.0 + w * 5.0) * PI).sin();
    band.powf(2.0) * (0.7 + 0.3 * noise(x * 20.0, y * 3.0, 92)) * round_win(x, y, 0.6)
}

fn weave(x: f32, y: f32) -> f32 {
    let (gx, gy) = (x * 3.0 + 3.0, y * 3.0 + 3.0);
    let (cx, cy) = (gx.floor() as i32, gy.floor() as i32);
    let (fx, fy) = (fract(gx), fract(gy));
    let v = if (cx + cy) & 1 == 0 { (PI * fy).sin().powf(0.7) * (0.75 + 0.25 * (PI * fx).sin()) } else { (PI * fx).sin().powf(0.7) * (0.75 + 0.25 * (PI * fy).sin()) };
    v * square_win(x, y, 0.75)
}

fn twill(x: f32, y: f32) -> f32 {
    (PI * fract((x + y) * 3.0)).sin().powf(0.8) * (0.85 + 0.15 * noise(x * 30.0, y * 30.0, 5)) * square_win(x, y, 0.7)
}

fn canvas(x: f32, y: f32) -> f32 {
    let (a, b) = ((x * 34.0).sin() * 0.5 + 0.5, (y * 34.0).sin() * 0.5 + 0.5);
    (a * 0.5 + b * 0.5).powf(1.2) * square_win(x, y, 0.8)
}

fn knit(x: f32, y: f32) -> f32 {
    let (u, v) = (fract(x * 4.0 + 0.5), fract(y * 5.0 + 0.5));
    let d = ((u - 0.5).abs() - (1.0 - v) * 0.45).abs();
    (1.0 - sstep(0.04, 0.2, d)) * square_win(x, y, 0.75)
}

fn stitches(x: f32, y: f32) -> f32 {
    let (px, py) = (fract(x * 2.2 + 0.5) - 0.5, y * 2.2);
    // Distance to a slanted dash.
    let (a, b) = ((-0.28f32, -0.1f32), (0.28f32, 0.1f32));
    let (ab, ap) = ((b.0 - a.0, b.1 - a.1), (px - a.0, py - a.1));
    let t = ((ap.0 * ab.0 + ap.1 * ab.1) / (ab.0 * ab.0 + ab.1 * ab.1)).clamp(0.0, 1.0);
    let d = ((px - a.0 - ab.0 * t).powi(2) + (py - a.1 - ab.1 * t).powi(2)).sqrt();
    (1.0 - sstep(0.06, 0.14, d)) * (1.0 - sstep(0.75, 1.0, x.abs()))
}

/// Distance from `(px, py)` to the line segment `a` to `b`.
fn seg_dist(px: f32, py: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (ab, ap) = ((b.0 - a.0, b.1 - a.1), (px - a.0, py - a.1));
    let t = ((ap.0 * ab.0 + ap.1 * ab.1) / (ab.0 * ab.0 + ab.1 * ab.1)).clamp(0.0, 1.0);
    ((px - a.0 - ab.0 * t).powi(2) + (py - a.1 - ab.1 * t).powi(2)).sqrt()
}

/// A round thread's height across its width: 1 on its line, 0 `half` away, rounded like a cord lying on the cloth.
fn thread(d: f32, half: f32) -> f32 {
    (PI * 0.5 * (d / half).min(1.0)).cos()
}

/// One running stitch, the picture's x along the stroke: a short thread lying on the cloth. Laid with a gap of two radii the stitches stand one dash and one dash apart.
fn running_stitch(x: f32, y: f32) -> f32 {
    thread(seg_dist(x, y, (-0.5, 0.0), (0.5, 0.0)), 0.22)
}

/// One cross stitch: two threads crossing in an X. Laid with a gap of about one and a half radii they make a row of crosses.
fn cross_stitch(x: f32, y: f32) -> f32 {
    let down = thread(seg_dist(x, y, (-0.45, -0.45), (0.45, 0.45)), 0.2);
    let up = thread(seg_dist(x, y, (-0.45, 0.45), (0.45, -0.45)), 0.2);
    // The second thread crosses over the first.
    down.max(up)
}

/// One blanket stitch: a leg standing across the edge and the loop along it that joins it to its neighbours, fading out at the ends so the loops of a row run on into each other.
fn blanket_stitch(x: f32, y: f32) -> f32 {
    let leg = thread(seg_dist(x, y, (0.0, -0.6), (0.0, 0.55)), 0.15);
    let hem = thread((y - 0.55).abs(), 0.17) * (1.0 - sstep(0.8, 1.0, x.abs()));
    leg.max(hem)
}

/// A round-topped lip across the stroke: 1 at `centre`, easing to 0 (and flat there) `half` either side.
fn lip(y: f32, centre: f32, half: f32) -> f32 {
    let d = ((y - centre).abs() / half).min(1.0);
    0.5 + 0.5 * (PI * d).cos()
}

/// How a line-like tip runs along the stroke: level for the middle of its length and easing to nothing at both ends, so the dabs of a stroke (laid a fraction of a radius apart and summed) run on into one level ridge, and its ends round off.
fn along_the_stroke(x: f32) -> f32 {
    1.0 - sstep(0.45, 1.0, x.abs())
}

/// A seam: a round puffed lip either side of a bare channel, the same all along its length (with Alt the lips dig in instead; the Seam brush cuts the channel itself). A stroke sums the tip at each dab, so what runs along the stroke is
/// level and only what is across it is drawn: a channel 0.4 of a radius wide with a lip each side of it a third of a radius across, and the rim left bare.
fn seam(x: f32, y: f32) -> f32 {
    lip(y.abs(), 0.58, 0.36) * along_the_stroke(x)
}

/// Soft drape folds: three broad rounded ridges side by side along the stroke, one wide and full, one narrower and lower each side, running into each other with a soft hollow between. The folds differ across the stroke and not along it, which a tip summed at every dab could only blur.
fn folds(x: f32, y: f32) -> f32 {
    let ridges = 0.75 * lip(y, -0.58, 0.42) + lip(y, 0.0, 0.5) + 0.85 * lip(y, 0.6, 0.4);
    ridges.min(1.0) * along_the_stroke(x)
}

/// Knife pleats: three, side by side along the stroke and all facing one way, each a smooth ramp up to a crest and a crisp drop to the foot of the next. The outer two fade out at the sides so a turn of the stroke, which swings them about the dab, doesn't scatter them.
fn pleats(x: f32, y: f32) -> f32 {
    let t = fract((y + 1.0) / (2.0 / 3.0));
    let u = (t / 0.8).min(1.0);
    let rise = 0.5 * u + 0.5 * sstep(0.0, 1.0, u);
    let drop = 1.0 - sstep(0.8, 0.96, t);
    rise * drop * (1.0 - sstep(0.75, 1.0, y.abs())) * along_the_stroke(x)
}

/// Gathers: ridges fanning out from a tight seam on the left, narrow and low there and broad and full where the cloth is let go.
fn gathers(x: f32, y: f32) -> f32 {
    let fan = y / (x + 1.4);
    (0.5 + 0.5 * (2.0 * PI * fan * 2.2).cos()) * sstep(-0.9, -0.2, x) * square_win(x, y, 0.7)
}

fn quilt(x: f32, y: f32) -> f32 {
    let (u, v) = (fract(x * 2.0 + 0.5) - 0.5, fract(y * 2.0 + 0.5) - 0.5);
    let m = (u.abs() + v.abs()) / 0.5;
    (1.0 - m.min(1.0)).powf(0.6) * square_win(x, y, 0.8)
}

fn corduroy(x: f32, y: f32) -> f32 {
    (PI * fract(x * 5.0 + 0.5)).sin().powf(0.7) * square_win(x, y, 0.75)
}

fn fish_scales(x: f32, y: f32) -> f32 {
    // Scales on two staggered lattices, each a circle; where they overlap the lower one is on top.
    let (px, py) = (x * 2.6 + 4.0, y * 2.6 + 4.0);
    let (ix, iy) = (px.floor() as i32, py.floor() as i32);
    let mut best: Option<(f32, f32)> = None;
    for dj in -1..=1 {
        for di in -1..=1 {
            for (ox, oy) in [(0.5, 0.5), (1.0, 1.0)] {
                let (cx, cy) = ((ix + di) as f32 + ox, (iy + dj) as f32 + oy);
                let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() / 0.78;
                if d < 1.0 && best.is_none_or(|(by, _)| cy > by) {
                    best = Some((cy, d));
                }
            }
        }
    }
    best.map_or(0.0, |(_, d)| 0.3 + 0.7 * (1.0 - sstep(0.15, 1.0, d))) * round_win(x, y, 0.7)
}

fn reptile_scales(x: f32, y: f32) -> f32 {
    let (f1, f2, _) = cells(x * 3.6, y * 3.6, 111, 0.2);
    (0.5 + 0.5 * sstep(0.0, 0.34, f2 - f1)).powf(1.2) * (0.92 + 0.08 * noise(x * 20.0, y * 20.0, 112)) * round_win(x, y, 0.65) * (0.35 + 0.65 * sstep(0.0, 0.06, f2 - f1))
}

fn plates(x: f32, y: f32) -> f32 {
    let (gy, gx) = (y * 3.5 + 2.0, x * 2.6);
    let row = gy.floor() as i32;
    let fx = fract(gx + if row & 1 == 0 { 0.0 } else { 0.5 });
    fract(gy).powf(0.7) * sstep(0.0, 0.12, fx) * sstep(0.0, 0.12, 1.0 - fx) * square_win(x, y, 0.8)
}

fn feather(x: f32, y: f32) -> f32 {
    let ax = x.abs();
    let half = 0.55 * (1.0 - ((y + 0.05) / 1.0).powi(2)).max(0.0).powf(0.6);
    let stem = if ax < 0.04 { 1.0 } else { 0.0 };
    let barbs = 0.5 + 0.5 * (y * 20.0 - ax * 14.0).sin();
    let inside = if ax < half { (0.45 + 0.5 * barbs) * (1.0 - sstep(0.6, 1.0, ax / half.max(1e-3))) } else { 0.0 };
    f32::max(stem, inside) * (1.0 - sstep(0.85, 1.0, y.abs()))
}

fn scutes(x: f32, y: f32) -> f32 {
    let (f1, f2, _) = cells(x * 2.0, y * 2.0, 121, 0.6);
    sstep(0.0, 0.12, f2 - f1) * (0.55 + 0.45 * (1.0 - sstep(0.0, 0.6, f1)).powf(0.8)) * round_win(x, y, 0.7)
}

fn dome_at(x: f32, y: f32, cx: f32, cy: f32, r: f32) -> f32 {
    let t = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt() / r;
    if t >= 1.0 { 0.0 } else { (1.0 - t * t).sqrt() }
}

fn rivet(x: f32, y: f32) -> f32 {
    let d = (x * x + y * y).sqrt();
    let ring = 1.0 - ((d - 0.55).abs() / 0.09).min(1.0);
    dome_at(x, y, 0.0, 0.0, 0.36).powf(0.7).max(0.4 * ring) * (1.0 - sstep(0.7, 0.92, d))
}

fn rivet_row(x: f32, y: f32) -> f32 {
    let r = [-0.62f32, 0.0, 0.62].into_iter().map(|cx| dome_at(x, y, cx, 0.0, 0.26).powf(0.7).max(0.4 * (1.0 - ((((x - cx).powi(2) + y * y).sqrt() - 0.34).abs() / 0.05).min(1.0)))).fold(0.0, f32::max);
    r * (1.0 - sstep(0.85, 1.0, x.abs()))
}

fn stud(x: f32, y: f32) -> f32 {
    (1.0 - (x.abs() + y.abs()) / 0.62).max(0.0).powf(0.9)
}

fn beads(x: f32, y: f32) -> f32 {
    let beads = (0..5).map(|k| dome_at(x, y, -0.76 + k as f32 * 0.38, 0.0, 0.2)).fold(0.0, f32::max);
    let string = if y.abs() < 0.04 { 0.15 } else { 0.0 };
    f32::max(beads, string) * (1.0 - sstep(0.88, 1.0, x.abs()))
}

fn spiral(x: f32, y: f32) -> f32 {
    let (d, a) = ((x * x + y * y).sqrt(), y.atan2(x));
    (PI * fract(d * 3.2 - a / (2.0 * PI))).sin().powf(1.6) * (1.0 - sstep(0.7, 0.95, d))
}

fn rosette(x: f32, y: f32) -> f32 {
    let (d, a) = ((x * x + y * y).sqrt(), y.atan2(x));
    let petal = (0.5 + 0.5 * (8.0 * a).cos()).powf(0.8);
    let edge = 0.35 + 0.55 * petal;
    let body = (1.0 - (d / edge).powi(2)).max(0.0).powf(0.6);
    f32::max(body * 0.8, if d < 0.12 { 1.0 } else { 0.0 })
}

fn rope(x: f32, y: f32) -> f32 {
    let env = (1.0 - (y / 0.42).powi(2)).max(0.0).sqrt();
    env * (0.35 + 0.65 * (0.5 + 0.5 * (x * 13.0 + y * 9.0).sin())) * (1.0 - sstep(0.8, 1.0, x.abs()))
}

fn zigzag(x: f32, y: f32) -> f32 {
    let tri = (fract(x * 1.5 * 0.5 + 0.25) * 2.0 - 1.0).abs();
    let zy = 0.3 * (tri * 2.0 - 1.0);
    (1.0 - sstep(0.04, 0.1, (y - zy).abs())) * (1.0 - sstep(0.8, 1.0, x.abs()))
}

fn ripples(x: f32, y: f32) -> f32 {
    let d = (x * x + y * y).sqrt();
    (0.5 + 0.5 * (d * PI * 5.0).cos()) * (1.0 - sstep(0.5, 1.0, d))
}

fn wood_grain(x: f32, y: f32) -> f32 {
    let w = fbm(x * 1.3, y * 2.5, 121);
    let rings = 0.5 + 0.5 * ((y * 17.0 + w * 9.0)).sin();
    (rings.powf(2.5) * 0.8 + noise(x * 3.0, y * 60.0, 122) * 0.2) * round_win(x, y, 0.6)
}

fn bark(x: f32, y: f32) -> f32 {
    let (f1, f2, _) = cells(x * 2.2, y * 0.9, 131, 0.9);
    sstep(0.0, 0.3, f2 - f1) * (0.7 + 0.3 * noise(x * 6.0, y * 14.0, 132)) * round_win(x, y, 0.6)
}

fn knot(x: f32, y: f32) -> f32 {
    let r = (x * x * 0.8 + y * y * 1.6).sqrt();
    let warp = 0.06 * (y * 9.0).sin();
    (0.5 + 0.5 * ((r + warp) * 26.0).cos()) * (1.0 - sstep(0.55, 0.95, r))
}

// Fur: chunky clumps and tufts, not strands. Each lobe is a leaf that narrows from a full root to a point, with a crease where it meets its neighbour. A tip's root is at the bottom of the picture and its points are towards the top, the way the stroke leaves them.

/// One lobe of fur, 1 along its spine and easing to 0 at its edges. It stands from `root` (the bottom, the larger y) to `tip` (the point, the smaller y), `half` wide either side of its spine `cx` at the widest, narrowing to a point. Its foot eases to nothing so a lobe grows out of the surface, and its height falls a little towards the point.
fn lobe(x: f32, y: f32, cx: f32, root: f32, tip: f32, half: f32) -> f32 {
    if y > root || y < tip {
        return 0.0;
    }
    let t = (root - y) / (root - tip);
    let width = half * (1.0 - t).powf(0.7);
    let d = (x - cx).abs() / width.max(1e-3);
    if d >= 1.0 {
        return 0.0;
    }
    (1.0 - d * d).sqrt() * (0.55 + 0.45 * (1.0 - t)) * sstep(0.0, 0.14, t)
}

/// A lobe whose spine leans: it shifts `lean` of the picture's half width over its length, more towards the point.
fn leaning_lobe(x: f32, y: f32, cx: f32, root: f32, tip: f32, half: f32, lean: f32) -> f32 {
    let t = ((root - y) / (root - tip)).clamp(0.0, 1.0);
    lobe(x - lean * t * t, y, cx, root, tip, half)
}

fn clump(x: f32, y: f32) -> f32 {
    // One fat lobe with a shorter one tucked in at each side, all rooted at the bottom; the side ones are a little lower so the creases between them read.
    let main = leaning_lobe(x, y, 0.0, 0.85, -0.85, 0.36, 0.06);
    let left = leaning_lobe(x, y, -0.36, 0.85, -0.5, 0.28, -0.1);
    let right = leaning_lobe(x, y, 0.36, 0.85, -0.58, 0.28, 0.12);
    f32::max(main, 0.85 * f32::max(left, right)) * round_win(x, y, 0.92)
}

fn tuft(x: f32, y: f32) -> f32 {
    // Five lobes fanned out from one root, the middle the tallest and the outer ones leaning away.
    let mut v = 0.0f32;
    for (cx, tip, lean, h) in [(-0.28f32, -0.35f32, -0.3f32, 0.82f32), (-0.14, -0.62, -0.15, 0.9), (0.0, -0.88, 0.0, 1.0), (0.14, -0.66, 0.15, 0.9), (0.28, -0.4, 0.3, 0.82)] {
        v = v.max(h * leaning_lobe(x, y, cx, 0.85, tip, 0.22, lean));
    }
    v * round_win(x, y, 0.92)
}

fn fur_swirl(x: f32, y: f32) -> f32 {
    // Lobes laid round a middle as a cowlick lies: five arms, each turning as it goes out, wide near the middle and ending in a point at the rim.
    let (d, a) = ((x * x + y * y).sqrt(), y.atan2(x));
    let len = ((d - 0.08) / 0.84).clamp(0.0, 1.0);
    let across = (fract(a / (2.0 * PI) * 5.0 - d * 0.9) - 0.5).abs() * 2.0;
    let width = (1.0 - len).powf(0.8);
    let ridge = if across < width { (1.0 - (across / width.max(1e-3)).powi(2)).sqrt() } else { 0.0 };
    ridge * (0.5 + 0.5 * (1.0 - len)) * sstep(0.08, 0.2, d) * (1.0 - sstep(0.8, 0.98, d))
}

fn fur_fringe(x: f32, y: f32) -> f32 {
    // A row of seven pointed locks hanging from the top of the picture, long and short by turns. The lobe stands up from its root, so y is flipped to hang it.
    let n = 7.0;
    let w = 2.0 / n;
    let k = ((x + 1.0) / w).floor().clamp(0.0, n - 1.0);
    let cx = -1.0 + (k + 0.5) * w;
    let tip = if (k as i32) % 2 == 0 { 0.75 } else { 0.45 };
    lobe(x, -y, cx, 0.75, -tip, w * 0.5) * (1.0 - sstep(0.88, 1.0, x.abs()))
}

fn fur_locks(x: f32, y: f32) -> f32 {
    // Three long locks swaying down the picture, each a little out of step with the next, as a wave of hair lies.
    let mut v = 0.0f32;
    for (k, cx) in [-0.5f32, 0.0, 0.5].into_iter().enumerate() {
        let sway = 0.14 * ((0.85 - y) * 2.6 + k as f32 * 1.7).sin();
        v = v.max(lobe(x - sway, y, cx, 0.88, -0.9 + 0.1 * k as f32, 0.24));
    }
    v * (1.0 - sstep(0.88, 1.0, x.abs()))
}

fn fur_pelt(x: f32, y: f32) -> f32 {
    // Short pointed tufts in staggered rows, each leaning the same way: fur over a wide patch.
    let (gy, gx) = (y * 2.0 + 2.0, x * 1.5 + 1.5);
    let row = gy.floor() as i32;
    let fx = fract(gx + if row & 1 == 0 { 0.0 } else { 0.5 }) - 0.5;
    let fy = fract(gy);
    leaning_lobe(fx, fy, 0.0, 1.0, 0.0, 0.52, -0.1) * round_win(x, y, 0.7)
}

macro_rules! gens {
    ($($slug:literal, $name:literal, $cat:ident, $words:literal, $about:literal, $f:ident;)*) => {
        &[$(Gen { slug: $slug, name: $name, category: Category::$cat, words: $words, about: $about, value: $f }),*]
    };
}

/// The tips made in code (the seven basic shapes are `Made`, in `shape.rs`). A tip's weight is how much the brush does, so a pore is a dot that Draw raises and Alt digs in.
pub static GENERATED: &[Gen] = gens! {
    "pores", "Pores", Skin, "skin dots holes pits face", "Small round dots, irregularly spaced; hold Alt to dig them in as pores", pores;
    "fineskin", "Fine skin", Skin, "skin noise grain texture detail", "A fine, even grain for skin", fine_skin;
    "wrinkles", "Wrinkles", Skin, "skin lines age creases folds", "Flowing, uneven lines, for age and creased skin", wrinkles;
    "goosebumps", "Goosebumps", Skin, "skin bumps dots pimples", "Small round bumps close together", goosebumps;
    "scar", "Scar", Skin, "skin wound cut stitched line seam", "A raised line with short marks across it, ends fading out", scar;
    "hide", "Hide", Skin, "leather skin cells reptile hide cracked", "Plump cells with fine grooves between: leather and hide", hide;
    "cracks", "Cracks", Stone, "stone broken splits fractures dry earth mud", "A few jagged cracks; hold Alt to cut them in", cracks;
    "roughstone", "Rough stone", Stone, "rock grain noise rough rugged", "Uneven, rugged rock", rough_stone;
    "chipped", "Chipped facets", Stone, "stone flakes facets knapped flint chisel", "Flat facets at different heights, as flint or a chiselled block breaks", chipped;
    "craters", "Craters", Stone, "stone pits moon pocks dents", "Round pits with a raised rim", craters;
    "cobbles", "Cobbles", Stone, "stone paving bricks setts round pebbles", "Rounded stones with low joints between them", cobbles;
    "strata", "Strata", Stone, "stone layers bands sediment cliff", "Wavy layers, as rock lies in a cliff", strata;
    "weave", "Weave", Fabric, "cloth basket plait threads woven", "Threads going over and under, as in a basket", weave;
    "twill", "Twill", Fabric, "cloth diagonal denim jeans ribs", "Diagonal ribs, as denim has", twill;
    "canvas", "Canvas", Fabric, "cloth fine linen sacking crosshatch", "A fine crossing of threads, as linen or canvas", canvas;
    "knit", "Knit", Fabric, "cloth wool jumper sweater stitches v loops", "Rows of little Vs, as knitting makes", knit;
    "stitches", "Stitches", Fabric, "cloth sewing thread seam dashes running", "A row of slanted stitches", stitches;
    "runstitch", "Running stitch", Fabric, "cloth sewing thread dash hand seam laid spaced", "One short thread lying on the cloth; picked, it sets a gap of two radii and lays a row of separate stitches, each turned to follow the stroke", running_stitch;
    "crossstitch", "Cross stitch", Fabric, "cloth sewing thread x embroidery crosses spaced", "One small X of two threads; picked, it lays a row of crosses along the stroke", cross_stitch;
    "blanketstitch", "Blanket stitch", Fabric, "cloth sewing thread edge hem legs loops spaced", "A leg across the edge with the loop along it that joins it to the next, for the edge of a blanket or a felt toy", blanket_stitch;
    "seam", "Seam", Fabric, "cloth sewn join pillow puffed plush padded lips piping", "A round puffed lip either side of a bare channel, level all along the stroke; the Seam brush cuts the channel as well", seam;
    "folds", "Folds", Fabric, "cloth drape curtain wrinkles creases soft", "Three broad soft ridges side by side along the stroke, of different widths, as drapes and sleeves fall", folds;
    "pleats", "Pleats", Fabric, "cloth skirt kilt knife creased folded", "Three pleats side by side along the stroke, all facing one way: a smooth rise and a crisp crease", pleats;
    "gathers", "Gathers", Fabric, "cloth ruffle frill cuff tight fan puckered", "Ridges fanning out from a tight seam on the left, as a gathered cuff or frill hangs", gathers;
    "quilt", "Quilt", Fabric, "cloth padded puffer diamonds cushion", "Padded diamonds with seams between", quilt;
    "corduroy", "Corduroy", Fabric, "cloth ribs wales stripes velvet", "Straight ribs side by side", corduroy;
    "fishscales", "Fish scales", Scales, "fish overlapping arcs mermaid shingle", "Round scales overlapping down the picture", fish_scales;
    "reptile", "Reptile scales", Scales, "lizard snake dragon skin cells hex", "Small, tight scales with sharp joints", reptile_scales;
    "plates", "Plates", Scales, "armour shingles tiles roof overlapping rows", "Rows of overlapping plates, each row offset from the last", plates;
    "feather", "Feather", Scales, "bird wing quill barbs plume", "One feather: a stem with barbs slanting off it", feather;
    "scutes", "Scutes", Scales, "tortoise turtle shell armadillo crocodile plates big", "Big, rounded plates with deep joints", scutes;
    "clump", "Clump", Fur, "fur hair tuft lock chunky stylised creature mane", "One chunky clump of fur: a fat lobe tapering to a point, a smaller one at each side and a crease between", clump;
    "tuft", "Tuft", Fur, "fur hair fan spiky bunch stylised creature", "Five pointed lobes fanned from one root, the middle tallest", tuft;
    "furswirl", "Fur swirl", Fur, "fur hair cowlick whorl curl spiral swirl", "Pointed lobes laid round a middle, as a cowlick lies", fur_swirl;
    "fringe", "Fringe", Fur, "fur hair bangs locks mane edge hanging fringe", "A row of seven pointed locks hanging across the picture, long and short by turns", fur_fringe;
    "locks", "Locks", Fur, "fur hair wavy waves long flowing mane", "Three long locks swaying down the picture", fur_locks;
    "pelt", "Pelt", Fur, "fur hair short coat field pointed patches", "Rows of short pointed tufts leaning one way, over a wide patch", fur_pelt;
    "rivet", "Rivet", Ornament, "metal armour dome bolt round stud", "One domed rivet with a washer round it", rivet;
    "rivetrow", "Rivet row", Ornament, "metal armour bolts studs line three", "Three domed rivets in a line", rivet_row;
    "stud", "Stud", Ornament, "metal spike pyramid point leather", "A small pyramid", stud;
    "beads", "Beads", Ornament, "necklace pearls string jewellery row", "Five beads on a string", beads;
    "spiral", "Spiral", Ornament, "swirl coil whorl curl ammonite", "A spiral ridge winding out from the middle", spiral;
    "rosette", "Rosette", Ornament, "flower petals daisy medallion", "A flower of eight petals with a button in the middle", rosette;
    "rope", "Rope", Ornament, "cord twist braid cable strand", "A twisted cord across the stroke", rope;
    "zigzag", "Zigzag", Ornament, "chevron border trim line wave", "A zigzag line across the picture", zigzag;
    "ripples", "Ripples", Ornament, "rings water waves circles concentric", "Rings spreading from the middle", ripples;
    "woodgrain", "Wood grain", Wood, "timber planks board fibres rings", "Grain running along the stroke, wavy and fine", wood_grain;
    "bark", "Bark", Wood, "tree trunk furrows rough ridges", "Deep furrows with broad, rough ridges between", bark;
    "knot", "Knot", Wood, "wood timber rings eye", "The rings round a knot in a plank", knot;
};

/// The gap (in radii) a tip is made to be laid at, so that picking it lays a row of separate marks: 0 for a tip that is laid continuously. The brush's spacing is set to it when the tip is picked.
pub fn suggested_gap(id: &TipId) -> f32 {
    match id {
        TipId::Gen("runstitch") => 2.0,
        TipId::Gen("crossstitch") => 1.6,
        TipId::Gen("blanketstitch") => 1.8,
        _ => 0.0,
    }
}

/// Whether a tip is a line that runs along the stroke (a seam, folds, pleats) and so is only laid once the stroke has a heading to turn it by: the first dabs, square to the view, would leave a stub across its start.
pub fn lays_along(id: &TipId) -> bool {
    matches!(id, TipId::Gen("seam" | "folds" | "pleats"))
}

// ---- The library ----

/// What an entry is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Tip,
    Stamp,
}

/// Where an entry's picture comes from.
#[derive(Clone, PartialEq, Debug)]
pub enum Source {
    Made(Made),
    Gen(&'static str),
    MadeStamp(MadeStamp),
    File(PathBuf),
}

/// One thing in the library.
#[derive(Clone, Debug)]
pub struct Entry {
    /// Stable between runs: `tip:star`, `tip:cracks`, `file:name.png`, `stamp:dome`, `stampfile:name.bvdm`.
    pub id: String,
    pub name: String,
    pub category: Category,
    pub kind: Kind,
    pub source: Source,
    pub about: String,
    /// Lower case: what a search looks in.
    words: String,
}

impl Entry {
    fn new(id: String, name: &str, category: Category, kind: Kind, source: Source, about: &str, words: &str) -> Entry {
        let words = format!("{} {} {} {}", name, category.name(), words, if kind == Kind::Stamp { "stamp vdm vector displacement" } else { "tip" }).to_lowercase();
        Entry { id, name: name.to_string(), category, kind, source, about: about.to_string(), words }
    }

    /// The tip it is, for a brush to take (none for a stamp).
    pub fn tip_id(&self) -> Option<TipId> {
        match (&self.source, self.kind) {
            (Source::Made(m), _) => Some(TipId::Made(*m)),
            (Source::Gen(g), _) => Some(TipId::Gen(g)),
            (Source::File(p), Kind::Tip) => Some(TipId::File(p.clone())),
            _ => None,
        }
    }

    /// Whether a search finds it: every word typed is in its name, group or the words kept for it (a start of a word counts).
    pub fn matches(&self, query: &str) -> bool {
        // A plural finds its singular ("rivets" finds Rivet), and a word finds a word that starts with it.
        query.to_lowercase().split_whitespace().all(|q| {
            let single = q.strip_suffix("es").filter(|s| s.len() > 2).or(q.strip_suffix('s')).unwrap_or(q);
            [q, single].into_iter().any(|q| self.words.contains(q))
        })
    }

    /// Whether you can change or remove it (made in code is always there).
    pub fn is_yours(&self) -> bool {
        matches!(self.source, Source::File(_))
    }
}

/// What is saved beside the files.
#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct Saved {
    favourites: Vec<String>,
    /// The group of each of your own, by id.
    categories: BTreeMap<String, Category>,
    /// The stamp the Stamp brush lays.
    stamp: Option<String>,
}

pub struct Library {
    dir: Option<PathBuf>,
    pub entries: Vec<Entry>,
    pub favourites: BTreeSet<String>,
    categories: BTreeMap<String, Category>,
    /// The id of the stamp the Stamp brush lays.
    pub stamp: Option<String>,
}

const TIP_EXT: [&str; 4] = ["png", "exr", "tif", "tiff"];

impl Library {
    pub fn load() -> Library {
        Library::in_dir(crate::update::config_dir())
    }

    pub fn in_dir(dir: Option<PathBuf>) -> Library {
        let saved: Saved = dir.as_ref().and_then(|d| std::fs::read(d.join("tips.json")).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let mut lib = Library { dir, entries: Vec::new(), favourites: saved.favourites.into_iter().collect(), categories: saved.categories, stamp: saved.stamp };
        lib.rescan();
        lib
    }

    fn save(&self) {
        let Some(dir) = &self.dir else { return };
        let saved = Saved { favourites: self.favourites.iter().cloned().collect(), categories: self.categories.clone(), stamp: self.stamp.clone() };
        if let Err(e) = crate::io::atomic::write(&dir.join("tips.json"), false, |w| serde_json::to_writer_pretty(w, &saved).map_err(Into::into)) {
            log::warn!("couldn't save the tip library: {e:#}");
        }
    }

    pub fn tips_dir(&self) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join("tips"))
    }

    pub fn stamps_dir(&self) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join("stamps"))
    }

    /// Reads the built-in lists and the folders again.
    pub fn rescan(&mut self) {
        let mut entries = Vec::new();
        for m in Made::ALL {
            entries.push(Entry::new(format!("tip:{}", TipId::Made(m).text()), m.name(), Category::Shapes, Kind::Tip, Source::Made(m), m.about(), ""));
        }
        for g in GENERATED {
            entries.push(Entry::new(format!("tip:{}", g.slug), g.name, g.category, Kind::Tip, Source::Gen(g.slug), g.about, g.words));
        }
        for s in MadeStamp::ALL {
            entries.push(Entry::new(format!("stamp:{}", s.name().to_lowercase().replace(' ', "-")), s.name(), s.category(), Kind::Stamp, Source::MadeStamp(s), s.about(), ""));
        }
        let mut mine: Vec<Entry> = Vec::new();
        for (dir, exts, kind, prefix) in [(self.tips_dir(), &TIP_EXT[..], Kind::Tip, "file"), (self.stamps_dir(), &["bvdm"][..], Kind::Stamp, "stampfile")] {
            let Some(rd) = dir.and_then(|d| std::fs::read_dir(d).ok()) else { continue };
            for e in rd.flatten() {
                let path = e.path();
                let ext = path.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
                if !exts.contains(&ext.as_str()) {
                    continue;
                }
                let file = e.file_name().to_string_lossy().into_owned();
                let id = format!("{prefix}:{file}");
                let name = path.file_stem().map_or_else(|| file.clone(), |s| s.to_string_lossy().into_owned());
                let category = self.categories.get(&id).copied().unwrap_or(Category::Mine);
                mine.push(Entry::new(id, &name, category, kind, Source::File(path), "Yours", "own custom imported"));
            }
        }
        mine.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        entries.extend(mine);
        self.entries = entries;
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// What the library shows: `kind`, in `category` (all of them if none), only favourites if asked, and what `query` finds.
    pub fn shown(&self, kind: Kind, category: Option<Category>, favourites: bool, query: &str) -> Vec<&Entry> {
        self.entries.iter().filter(|e| e.kind == kind && category.is_none_or(|c| e.category == c) && (!favourites || self.favourites.contains(&e.id)) && e.matches(query)).collect()
    }

    pub fn toggle_favourite(&mut self, id: &str) {
        if !self.favourites.remove(id) {
            self.favourites.insert(id.to_string());
        }
        self.save();
    }

    /// Puts one of yours in another group.
    pub fn set_category(&mut self, id: &str, category: Category) {
        if self.get(id).is_some_and(Entry::is_yours) {
            self.categories.insert(id.to_string(), category);
            self.save();
            self.rescan();
        }
    }

    pub fn select_stamp(&mut self, id: Option<String>) {
        self.stamp = id;
        self.save();
    }

    /// The stamp the Stamp brush lays, read from where it is kept.
    pub fn stamp_data(&self, id: &str) -> anyhow::Result<Arc<Vdm>> {
        let e = self.get(id).ok_or_else(|| anyhow::anyhow!("that stamp has gone from the library"))?;
        Ok(Arc::new(match &e.source {
            Source::MadeStamp(s) => Vdm::made(*s),
            Source::File(p) => Vdm::load(p)?,
            _ => anyhow::bail!("that is a tip, not a stamp"),
        }))
    }

    /// Takes your own away (its file, its favourite and its group).
    pub fn remove(&mut self, id: &str) -> anyhow::Result<()> {
        let Some(e) = self.get(id) else { return Ok(()) };
        let Source::File(path) = e.source.clone() else { anyhow::bail!("the ones made in code can't be taken away") };
        std::fs::remove_file(&path)?;
        self.favourites.remove(id);
        self.categories.remove(id);
        if self.stamp.as_deref() == Some(id) {
            self.stamp = None;
        }
        self.save();
        self.rescan();
        Ok(())
    }

    /// Gives one of yours another name (its file is renamed, so it keeps its place and favourite).
    pub fn rename(&mut self, id: &str, name: &str) -> anyhow::Result<String> {
        let name = clean_name(name);
        anyhow::ensure!(!name.is_empty(), "a name needs a letter or a number in it");
        let Some(e) = self.get(id) else { anyhow::bail!("that has gone from the library") };
        let Source::File(path) = e.source.clone() else { anyhow::bail!("the ones made in code can't be renamed") };
        let ext = path.extension().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
        let to = unique_path(path.parent().unwrap_or(Path::new(".")), &name, &ext);
        std::fs::rename(&path, &to)?;
        let (prefix, _) = id.split_once(':').unwrap_or(("file", ""));
        let new_id = format!("{prefix}:{}", to.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default());
        if self.favourites.remove(id) {
            self.favourites.insert(new_id.clone());
        }
        if let Some(c) = self.categories.remove(id) {
            self.categories.insert(new_id.clone(), c);
        }
        if self.stamp.as_deref() == Some(id) {
            self.stamp = Some(new_id.clone());
        }
        self.save();
        self.rescan();
        Ok(new_id)
    }

    /// Keeps a stamp (cut from the model, or read from a file) under `name`, in the stamps folder. Returns its id.
    pub fn add_stamp(&mut self, vdm: &Vdm, name: &str) -> anyhow::Result<String> {
        let dir = self.stamps_dir().ok_or_else(|| anyhow::anyhow!("there's no config folder to keep it in"))?;
        std::fs::create_dir_all(&dir)?;
        let path = unique_path(&dir, &clean_name(name), "bvdm");
        vdm.save(&path)?;
        let id = format!("stampfile:{}", path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default());
        self.rescan();
        Ok(id)
    }

    /// Keeps a tip picture under `name`, in the tips folder, as the 16-bit PNG it is read back from. Returns its id.
    pub fn add_tip(&mut self, stamp: &Stamp, name: &str) -> anyhow::Result<String> {
        let dir = self.tips_dir().ok_or_else(|| anyhow::anyhow!("there's no config folder to keep it in"))?;
        std::fs::create_dir_all(&dir)?;
        let path = unique_path(&dir, &clean_name(name), "png");
        stamp.save_png(&path)?;
        let id = format!("file:{}", path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default());
        self.rescan();
        Ok(id)
    }

    /// A name for the next stamp cut from the model.
    pub fn next_stamp_name(&self) -> String {
        (1..)
            .map(|n| format!("Cut stamp {n}"))
            .find(|n| !self.entries.iter().any(|e| e.kind == Kind::Stamp && e.name == *n))
            .unwrap_or_else(|| "Cut stamp".to_string())
    }
}

/// A file name from what was typed: letters, numbers, spaces and a few marks, no longer than 60.
pub fn clean_name(name: &str) -> String {
    let kept: String = name.chars().filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '(' | ')' | '\'')).collect();
    kept.trim().chars().take(60).collect::<String>().trim().to_string()
}

/// `dir/name.ext`, or with a number after the name if that is taken.
pub fn unique_path(dir: &Path, name: &str, ext: &str) -> PathBuf {
    let name = if name.is_empty() { "Untitled" } else { name };
    let first = dir.join(format!("{name}.{ext}"));
    if !first.exists() {
        return first;
    }
    (2..).map(|n| dir.join(format!("{name} {n}.{ext}"))).find(|p| !p.exists()).unwrap_or(first)
}

/// Reads a picture for the library (a PNG, EXR or TIFF) and keeps it in the tips folder as a 16-bit PNG no bigger than a tip needs to be.
/// For a worker: reading a big picture takes longer than a frame.
pub fn read_tip_file(src: &Path) -> anyhow::Result<(Stamp, String)> {
    let stamp = Stamp::load(src)?;
    let name = src.file_stem().map_or_else(|| "Picture".to_string(), |s| s.to_string_lossy().into_owned());
    Ok((stamp, name))
}

/// Reads a stamp from an EXR or a Barro stamp file. For a worker.
pub fn read_stamp_file(src: &Path) -> anyhow::Result<(Vdm, String)> {
    let vdm = Vdm::load(src)?;
    let name = src.file_stem().map_or_else(|| "Stamp".to_string(), |s| s.to_string_lossy().into_owned());
    Ok((vdm, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("barro-tips-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn there_are_at_least_two_dozen_made_in_code_each_with_its_own_name() {
        assert!(GENERATED.len() >= 24, "{} made", GENERATED.len());
        let mut slugs: Vec<_> = GENERATED.iter().map(|g| g.slug).collect();
        slugs.sort_unstable();
        slugs.dedup();
        assert_eq!(slugs.len(), GENERATED.len(), "two tips share a short name");
        for g in GENERATED {
            assert!(!g.name.is_empty() && !g.about.is_empty() && !g.words.is_empty(), "{} is missing words", g.slug);
            assert!(!Made::ALL.iter().any(|m| m.name().eq_ignore_ascii_case(g.name)), "{} repeats a basic shape's name", g.name);
        }
    }

    #[test]
    fn every_tip_made_in_code_has_something_in_it_nothing_at_its_edge_and_isnt_a_flat_slab() {
        for g in GENERATED {
            let s = g.stamp();
            let mut sum = 0.0;
            let mut top = 0.0f32;
            let mut edge = 0.0f32;
            for j in 0..GEN_SIDE {
                for i in 0..GEN_SIDE {
                    let (u, v) = ((i as f32 + 0.5) / GEN_SIDE as f32 * 2.0 - 1.0, (j as f32 + 0.5) / GEN_SIDE as f32 * 2.0 - 1.0);
                    let w = s.sample(u, v);
                    assert!(w.is_finite() && (0.0..=1.0).contains(&w), "{} gives {w}", g.slug);
                    sum += w;
                    top = top.max(w);
                    if i == 0 || j == 0 || i == GEN_SIDE - 1 || j == GEN_SIDE - 1 {
                        edge = edge.max(w);
                    }
                }
            }
            let mean = sum / (GEN_SIDE * GEN_SIDE) as f32;
            assert!(top > 0.6, "{} never gets above {top}", g.slug);
            assert!(mean > 0.02 && mean < 0.7, "{} covers {mean} of its square", g.slug);
            assert!(edge < 0.08, "{} is {edge} at its edge", g.slug);
        }
    }

    /// How many separate runs of the picture a row of it has, a run being points above `floor`.
    fn runs_along(g: &Gen, y: f32, floor: f32) -> usize {
        let s = g.stamp();
        let mut runs = 0;
        let mut inside = false;
        for i in 0..400 {
            let on = s.sample(i as f32 / 399.0 * 2.0 - 1.0, y) > floor;
            if on && !inside {
                runs += 1;
            }
            inside = on;
        }
        runs
    }

    /// How much of a row of the picture is above `floor`, from 0 to 1.
    fn cover_along(g: &Gen, y: f32, floor: f32) -> f32 {
        let s = g.stamp();
        (0..400).filter(|&i| s.sample(i as f32 / 399.0 * 2.0 - 1.0, y) > floor).count() as f32 / 400.0
    }

    #[test]
    fn fur_tips_taper_to_points_have_creases_between_their_lobes_and_peak_inside() {
        let fur: Vec<&Gen> = GENERATED.iter().filter(|g| g.category == Category::Fur).collect();
        assert!(fur.len() >= 5, "{} fur tips", fur.len());
        for g in &fur {
            let s = g.stamp();
            // The highest point is well inside the picture, not on its edge, and the rim is flat.
            let (mut top, mut at) = (0.0f32, (0.0f32, 0.0f32));
            for j in 0..GEN_SIDE {
                for i in 0..GEN_SIDE {
                    let (u, v) = ((i as f32 + 0.5) / GEN_SIDE as f32 * 2.0 - 1.0, (j as f32 + 0.5) / GEN_SIDE as f32 * 2.0 - 1.0);
                    let w = s.sample(u, v);
                    if w > top {
                        (top, at) = (w, (u, v));
                    }
                }
            }
            assert!(top > 0.8, "{} peaks at {top}", g.slug);
            assert!(at.0.abs() < 0.9 && at.1.abs() < 0.9, "{} peaks at its edge, {at:?}", g.slug);
            for k in 0..=40 {
                let e = k as f32 / 40.0 * 2.0 - 1.0;
                for (u, v) in [(e, -1.0), (e, 1.0), (-1.0, e), (1.0, e)] {
                    assert!(s.sample(u, v) < 0.05, "{} is {} at ({u}, {v})", g.slug, s.sample(u, v));
                }
            }
        }
        // A lobe is wide at its root and narrows to a point: a row near the root covers more than a row near the points.
        for (slug, near_root, near_points) in [("clump", 0.55, -0.55), ("tuft", 0.55, -0.45), ("locks", 0.6, -0.8), ("fringe", -0.55, 0.45)] {
            let g = generated(slug).unwrap();
            let (root, points) = (cover_along(g, near_root, 0.1), cover_along(g, near_points, 0.1));
            assert!(points > 0.0 && points < root * 0.75, "{slug}: {root} across its root and {points} near its points");
        }
        // Lobes are separate near their points, with a crease between: a tuft is five, a fringe seven, a clump three.
        assert!(runs_along(generated("tuft").unwrap(), -0.2, 0.2) >= 5);
        assert!(runs_along(generated("clump").unwrap(), -0.3, 0.2) >= 3);
        assert!(runs_along(generated("fringe").unwrap(), 0.3, 0.2) >= 7);
        assert!(runs_along(generated("locks").unwrap(), -0.3, 0.2) >= 3);
        // And they are found by the words a sculptor would use.
        let lib = Library::in_dir(None);
        for (q, want) in [("mane", "Clump"), ("cowlick", "Fur swirl"), ("bangs", "Fringe"), ("fur", "Pelt")] {
            let found: Vec<&str> = lib.shown(Kind::Tip, Some(Category::Fur), false, q).iter().map(|e| e.name.as_str()).collect();
            assert!(found.contains(&want), "{q:?} found {found:?}, not {want}");
        }
    }

    #[test]
    fn tips_made_in_code_are_the_same_every_time_and_are_found_by_name_or_word() {
        let a = generated("cracks").unwrap().stamp();
        let b = generated("cracks").unwrap().stamp();
        assert_eq!(a.sample(0.1, 0.2), b.sample(0.1, 0.2));
        assert_eq!(TipId::parse("Cracks"), Some(TipId::Gen("cracks")));
        assert_eq!(TipId::parse("wood-grain"), Some(TipId::Gen("woodgrain")));
        assert_eq!(TipId::parse("star"), Some(TipId::Made(Made::Star)));
        let lib = Library::in_dir(None);
        for (q, want) in [("scales", "Fish scales"), ("lizard", "Reptile scales"), ("rivets", "Rivet"), ("stitch", "Stitches"), ("timber", "Wood grain"), ("denim", "Twill"), ("pearl", "Beads"), ("skin pores", "Pores")] {
            let found: Vec<&str> = lib.shown(Kind::Tip, None, false, q).iter().map(|e| e.name.as_str()).collect();
            assert!(found.contains(&want), "{q:?} found {found:?}, not {want}");
        }
    }

    #[test]
    fn every_group_has_something_and_you_can_look_in_one() {
        let lib = Library::in_dir(None);
        for c in Category::ALL.into_iter().filter(|c| *c != Category::Mine) {
            assert!(!lib.shown(Kind::Tip, Some(c), false, "").is_empty() || c == Category::Shapes, "{} is empty", c.name());
        }
        assert!(lib.shown(Kind::Tip, Some(Category::Skin), false, "").iter().all(|e| e.category == Category::Skin));
        assert!(lib.shown(Kind::Stamp, None, false, "").len() >= 5);
        assert!(lib.shown(Kind::Stamp, Some(Category::Fur), false, "").iter().any(|e| e.name == "Fur tuft"));
        assert!(lib.shown(Kind::Tip, None, false, "zzzz").is_empty());
    }

    #[test]
    fn favourites_groups_and_your_own_are_kept_and_come_back() {
        let dir = scratch("keep");
        let mut lib = Library::in_dir(Some(dir.clone()));
        lib.toggle_favourite("tip:cracks");
        let tip = generated("pores").unwrap().stamp();
        let id = lib.add_tip(&tip, "My pores").unwrap();
        assert_eq!(id, "file:My pores.png");
        assert_eq!(lib.get(&id).unwrap().category, Category::Mine);
        lib.set_category(&id, Category::Skin);
        let id2 = lib.add_tip(&tip, "My pores").unwrap();
        assert_eq!(id2, "file:My pores 2.png", "a name that is taken gets a number");
        let stamp_id = lib.add_stamp(&Vdm::made(MadeStamp::Horn), "My horn").unwrap();
        lib.select_stamp(Some(stamp_id.clone()));
        let back = Library::in_dir(Some(dir.clone()));
        assert!(back.favourites.contains("tip:cracks"));
        assert_eq!(back.get(&id).unwrap().category, Category::Skin);
        assert_eq!(back.get(&id2).unwrap().category, Category::Mine);
        assert_eq!(back.stamp.as_deref(), Some(stamp_id.as_str()));
        assert_eq!(back.stamp_data(&stamp_id).unwrap().side, Vdm::made(MadeStamp::Horn).side);
        // The picture it keeps is the one it was given, to a 16-bit step.
        let read = Stamp::load(match &back.get(&id).unwrap().source {
            Source::File(p) => p,
            _ => unreachable!(),
        })
        .unwrap();
        assert!((read.sample(0.1, 0.1) - tip.sample(0.1, 0.1)).abs() < 1e-3);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn yours_can_be_renamed_and_taken_away_and_the_ones_made_in_code_cant() {
        let dir = scratch("own");
        let mut lib = Library::in_dir(Some(dir.clone()));
        let id = lib.add_tip(&generated("rivet").unwrap().stamp(), "Bolt").unwrap();
        lib.toggle_favourite(&id);
        let renamed = lib.rename(&id, "Big bolt").unwrap();
        assert_eq!(renamed, "file:Big bolt.png");
        assert!(lib.favourites.contains(&renamed) && !lib.favourites.contains(&id));
        assert!(lib.rename(&renamed, "///").is_err());
        assert!(lib.rename("tip:cracks", "Fissures").is_err());
        assert!(lib.remove("tip:cracks").is_err());
        lib.remove(&renamed).unwrap();
        assert!(lib.get(&renamed).is_none() && !lib.favourites.contains(&renamed));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_name_is_cleaned_to_something_a_file_can_be_called() {
        assert_eq!(clean_name("  a/b\\c:d*?  "), "abcd");
        assert_eq!(clean_name("Dragon's horn (2)"), "Dragon's horn (2)");
        assert_eq!(clean_name("").len(), 0);
        assert_eq!(clean_name(&"x".repeat(200)).len(), 60);
    }

    #[test]
    fn a_picture_in_each_kind_of_file_is_read_as_a_tip() {
        let dir = scratch("kinds");
        let tip = generated("rivet").unwrap().stamp();
        // A PNG, 16 bits (this crate's own writer).
        let png = dir.join("a.png");
        tip.save_png(&png).unwrap();
        let from_png = Stamp::load(&png).unwrap();
        assert!((from_png.sample(0.0, 0.0) - tip.sample(0.0, 0.0)).abs() < 2e-3);
        // An EXR with the tip in every channel.
        let exr = dir.join("a.exr");
        let side = tip.side;
        exr::prelude::write_rgb_file(&exr, side, side, |x, y| {
            let g = tip.sample((x as f32 + 0.5) / side as f32 * 2.0 - 1.0, (y as f32 + 0.5) / side as f32 * 2.0 - 1.0);
            (g, g, g)
        })
        .unwrap();
        let from_exr = Stamp::load(&exr).unwrap();
        assert!((from_exr.sample(0.0, 0.0) - tip.sample(0.0, 0.0)).abs() < 2e-2, "{} against {}", from_exr.sample(0.0, 0.0), tip.sample(0.0, 0.0));
        // A TIFF, 16 bits.
        let tif = dir.join("a.tif");
        {
            let file = std::io::BufWriter::new(std::fs::File::create(&tif).unwrap());
            let mut enc = tiff::encoder::TiffEncoder::new(file).unwrap();
            let data: Vec<u16> = (0..side * side).map(|k| (tip.sample(((k % side) as f32 + 0.5) / side as f32 * 2.0 - 1.0, ((k / side) as f32 + 0.5) / side as f32 * 2.0 - 1.0) * 65535.0) as u16).collect();
            enc.write_image::<tiff::encoder::colortype::Gray16>(side as u32, side as u32, &data).unwrap();
        }
        let from_tif = Stamp::load(&tif).unwrap();
        assert!((from_tif.sample(0.0, 0.0) - tip.sample(0.0, 0.0)).abs() < 2e-2);
        assert!(Stamp::load(&dir.join("nothing.png")).is_err());
        std::fs::write(dir.join("junk.tif"), b"not a tiff").unwrap();
        assert!(Stamp::load(&dir.join("junk.tif")).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// `BARRO_SHEET=/path/sheet.png cargo test --release contact_sheet -- --ignored`: every tip and stamp on one sheet, to look at.
    #[test]
    #[ignore]
    fn contact_sheet() {
        let Some(path) = std::env::var_os("BARRO_SHEET") else { return };
        let lib = Library::in_dir(None);
        let n = 64usize;
        let cols = 10usize;
        let rows = lib.entries.len().div_ceil(cols);
        let mut img = vec![30u8; cols * n * rows * n];
        for (k, e) in lib.entries.iter().enumerate() {
            let t: Vec<u8> = match &e.source {
                Source::Made(m) => m.stamp().thumb(n),
                Source::Gen(g) => generated(g).unwrap().stamp().thumb(n),
                Source::MadeStamp(s) => Vdm::made(*s).thumb(n),
                Source::File(_) => continue,
            };
            let (cx, cy) = (k % cols * n, k / cols * n);
            for y in 0..n {
                for x in 0..n {
                    img[(cy + y) * cols * n + cx + x] = t[y * n + x];
                }
            }
        }
        let file = std::fs::File::create(path).unwrap();
        let mut enc = png::Encoder::new(file, (cols * n) as u32, (rows * n) as u32);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&img).unwrap();
    }
}
