//! What a dab's weight is made of: how it fades from the middle to the rim (the **falloff**, one for
//! each brush, with a few shapes to start from and a curve you can drag, the same editor as the pen's
//! pressure curves) and, for the brushes that stamp, a **tip**, a greyscale picture laid on the clay
//! in the dab's own frame and turned with the stroke's heading or the pen's lean.
//!
//! Nothing here touches the mesh or the card. The stroke gets a copy of its brush's `Shape` as it
//! begins, so a slider moved mid-stroke never changes a stroke already under way.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::pencurve::Curve;

/// A shape to start a falloff from. Each is a weight from 1 at the middle (`t` 0) to 0 at the rim (`t` 1).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Profile {
    /// Eases off at both ends, the way every brush did before there was a choice.
    Smooth,
    /// A dome: stays strong a long way out, then drops away at the rim.
    Sphere,
    /// A straight run down.
    Linear,
    /// A peak: strong only at the very middle.
    Sharp,
    /// Full strength nearly to the rim, then a short drop, for an even stamp.
    Flat,
    /// A hard circle: full strength right out to the rim, with only a sliver of a blend so the edge doesn't step.
    Hard,
}

impl Profile {
    pub const ALL: [Profile; 6] = [Profile::Smooth, Profile::Hard, Profile::Sphere, Profile::Linear, Profile::Sharp, Profile::Flat];

    pub fn name(self) -> &'static str {
        match self {
            Profile::Smooth => "Soft circle",
            Profile::Hard => "Hard circle",
            Profile::Sphere => "Sphere",
            Profile::Linear => "Linear",
            Profile::Sharp => "Sharp",
            Profile::Flat => "Flat",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Profile::Smooth => "A soft circle: eases off at the middle and the rim, for soft, forgiving strokes (the usual)",
            Profile::Hard => "A hard circle: full strength right out to the rim, for crisp-walled craters, holes and discs",
            Profile::Sphere => "A dome: strong a long way out, then it drops at the rim, for fuller, rounder dabs",
            Profile::Linear => "A straight run from the middle to the rim",
            Profile::Sharp => "Strong only at the very middle, for points and fine lines",
            Profile::Flat => "Full strength almost to the rim and then a short drop, for an even, plateau-like dab",
        }
    }

    /// The weight `t` (0 at the middle, 1 at the rim) of the way out.
    pub fn at(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Profile::Smooth => {
                let s = 1.0 - t * t;
                s * s
            }
            Profile::Sphere => (1.0 - t * t).sqrt(),
            Profile::Linear => 1.0 - t,
            Profile::Sharp => (1.0 - t) * (1.0 - t),
            Profile::Flat => {
                let x = ((t - 0.7) / 0.3).clamp(0.0, 1.0);
                1.0 - x * x * (3.0 - 2.0 * x)
            }
            Profile::Hard => {
                let x = ((t - 0.88) / 0.12).clamp(0.0, 1.0);
                1.0 - x * x * (3.0 - 2.0 * x)
            }
        }
    }

    /// The profile as an editable curve: nine points, a gap of an eighth between them.
    pub fn curve(self) -> Curve {
        Curve { points: (0..=8).map(|i| [i as f32 / 8.0, self.at(i as f32 / 8.0)]).collect() }
    }

    /// The profile this curve is, if it is one.
    pub fn of_curve(c: &Curve) -> Option<Profile> {
        Profile::ALL.into_iter().find(|p| p.curve() == *c)
    }
}

/// How many steps the table for a dragged curve has.
const TABLE: usize = 64;

/// How a brush fades from the middle of a dab to its rim. A shape from the list is worked out as it is
/// (so the usual one is exactly what it always was); a curve you've bent is read from a table of 65 values.
#[derive(Clone, Debug)]
pub struct Falloff {
    pub curve: Curve,
    profile: Option<Profile>,
    table: [f32; TABLE + 1],
    /// How far the weight is drawn towards a sphere's (a round bowl or dome), 0 to 1: set for a stroke from its brush's Round (`Shape::weighing`).
    round: f32,
    /// How much of the weight a grainy noise takes away, 0 to 1: set for a stroke from its brush's Rough (`Shape::weighing`).
    pub rough: f32,
    /// How far a coarser noise pulls the dab's rim in, 0 to 1, so its outline is ragged: set for a stroke from its brush's Edge (`Shape::weighing`).
    pub edge: f32,
}

impl Default for Falloff {
    fn default() -> Self {
        Falloff::of(Profile::Smooth)
    }
}

impl PartialEq for Falloff {
    fn eq(&self, other: &Falloff) -> bool {
        self.curve == other.curve
    }
}

impl Falloff {
    pub fn of(p: Profile) -> Falloff {
        Falloff::new(p.curve())
    }

    /// A falloff from a curve (put right first, so a curve from a file can't break it).
    pub fn new(curve: Curve) -> Falloff {
        let mut curve = curve.fixed();
        if curve.points.len() < 2 {
            curve = Profile::Smooth.curve();
        }
        let mut table = [0.0; TABLE + 1];
        for (i, v) in table.iter_mut().enumerate() {
            *v = curve.apply(i as f32 / TABLE as f32);
        }
        Falloff { profile: Profile::of_curve(&curve), curve, table, round: 0.0, rough: 0.0, edge: 0.0 }
    }

    /// The shape it is, if it is one of the list.
    pub fn profile(&self) -> Option<Profile> {
        self.profile
    }

    /// The weight `t` (0 at the middle, 1 at the rim) of the way out.
    #[inline]
    pub fn at(&self, t: f32) -> f32 {
        let w = match self.profile {
            Some(p) => p.at(t),
            None => {
                let x = t.clamp(0.0, 1.0) * TABLE as f32;
                let i = (x as usize).min(TABLE - 1);
                let f = x - i as f32;
                self.table[i] + (self.table[i + 1] - self.table[i]) * f
            }
        };
        if self.round > 0.0 { w + (Profile::Sphere.at(t) - w) * self.round } else { w }
    }

    /// What the rough takes off the weight at `pos` for a dab `radius` across: 1 with no rough, down to `1 - rough` where the grain is highest.
    #[inline]
    pub fn grain(&self, pos: glam::Vec3, radius: f32) -> f32 {
        if self.rough > 0.0 { 1.0 - self.rough * grain(pos / (radius * GRAIN)) } else { 1.0 }
    }

    /// How far out `t` reads once Edge has pulled the rim in at `pos`: never nearer the middle, and at full Edge the rim comes in by up to `EDGE_PULL`
    /// of the radius, so the outline wanders inside the ring and never past it (the search stays the ring's).
    #[inline]
    pub fn ragged(&self, t: f32, pos: glam::Vec3, radius: f32) -> f32 {
        if self.edge > 0.0 { t / (1.0 - self.edge * EDGE_PULL * grain(pos / (radius * EDGE_GRAIN) + EDGE_SHIFT)) } else { t }
    }

    /// The weight of a round dab at `t` of the way out, at `pos`: the falloff with the rim made ragged by Edge and broken up by Rough.
    #[inline]
    pub fn weight(&self, t: f32, pos: glam::Vec3, radius: f32) -> f32 {
        self.at(self.ragged(t, pos, radius)) * self.grain(pos, radius)
    }

    /// How far out (0 to 1) the weight has dropped to `level`, for the ring's inner lines. A curve that never gets that low gives 1.
    pub fn reach(&self, level: f32) -> f32 {
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        if self.at(0.0) < level {
            return 0.0;
        }
        for _ in 0..16 {
            let mid = (lo + hi) * 0.5;
            if self.at(mid) >= level { lo = mid } else { hi = mid }
        }
        lo
    }
}

/// The tips made in code, and so always there.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Made {
    Square,
    Diamond,
    Ring,
    Star,
    Cross,
    Stripes,
    Grain,
}

impl Made {
    pub const ALL: [Made; 7] = [Made::Square, Made::Diamond, Made::Ring, Made::Star, Made::Cross, Made::Stripes, Made::Grain];

    pub fn name(self) -> &'static str {
        match self {
            Made::Square => "Soft square",
            Made::Diamond => "Diamond",
            Made::Ring => "Ring",
            Made::Star => "Star",
            Made::Cross => "Cross",
            Made::Stripes => "Stripes",
            Made::Grain => "Grain",
        }
    }

    /// What it leaves on the clay.
    pub fn about(self) -> &'static str {
        match self {
            Made::Square => "A square with soft edges: even strips, like Clay buildup's tip",
            Made::Diamond => "A soft diamond",
            Made::Ring => "A raised ring with a dip in the middle",
            Made::Star => "A five-pointed star",
            Made::Cross => "Two crossing bars",
            Made::Stripes => "Ridges across the stroke, for scales, ribs and cloth folds",
            Made::Grain => "Rough, broken-up clay for skin, stone and bark",
        }
    }

    /// The tip's own picture, `SIDE` points each way, 0 to 1.
    fn value(self, x: f32, y: f32) -> f32 {
        let ease = |t: f32, from: f32| {
            let x = ((t - from) / (1.0 - from)).clamp(0.0, 1.0);
            1.0 - x * x * (3.0 - 2.0 * x)
        };
        let d = (x * x + y * y).sqrt();
        match self {
            Made::Square => ease(x.abs().max(y.abs()) / 0.92, 0.65),
            Made::Diamond => ease((x.abs() + y.abs()) / 1.0, 0.6),
            Made::Ring => ease((d - 0.62).abs() / 0.34, 0.2),
            Made::Star => {
                let a = y.atan2(x);
                let spike = (0.5 + 0.5 * (5.0 * a).cos()).powf(1.4);
                let reach = 0.34 + 0.62 * spike;
                ease(d / reach, 0.7)
            }
            Made::Cross => {
                let bar = |along: f32, across: f32| ease(across.abs() / 0.24, 0.5) * ease(along.abs() / 0.95, 0.75);
                bar(x, y).max(bar(y, x))
            }
            Made::Stripes => {
                let band = 0.5 + 0.5 * (x * std::f32::consts::PI * 3.0).cos();
                band * ease(x.abs().max(y.abs()) / 0.92, 0.7)
            }
            Made::Grain => {
                let n = 0.55 * noise(x * 5.0, y * 5.0, 11) + 0.3 * noise(x * 11.0, y * 11.0, 29) + 0.15 * noise(x * 23.0, y * 23.0, 71);
                ease(d / 0.96, 0.45) * ((n - 0.3) * 2.6).clamp(0.0, 1.0)
            }
        }
    }

    pub fn stamp(self) -> Stamp {
        let side = MADE_SIDE;
        let mut data = Vec::with_capacity(side * side);
        for j in 0..side {
            for i in 0..side {
                let (x, y) = ((i as f32 + 0.5) / side as f32 * 2.0 - 1.0, (j as f32 + 0.5) / side as f32 * 2.0 - 1.0);
                data.push(self.value(x, y).clamp(0.0, 1.0));
            }
        }
        Stamp { side, data }
    }
}

/// How many points across a tip made in code is.
const MADE_SIDE: usize = 64;

/// A hash of a lattice point, 0..1, the same on every machine.
pub(crate) fn lattice(i: i32, j: i32, seed: u32) -> f32 {
    let mut h = (i as u32).wrapping_mul(0x9E37_79B1) ^ (j as u32).wrapping_mul(0x85EB_CA6B) ^ seed.wrapping_mul(0xC2B2_AE35);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    (h & 0xFFFF) as f32 / 65535.0
}

/// Smooth value noise.
pub(crate) fn noise(x: f32, y: f32, seed: u32) -> f32 {
    let (i, j) = (x.floor(), y.floor());
    let (fx, fy) = (x - i, y - j);
    let (sx, sy) = (fx * fx * (3.0 - 2.0 * fx), fy * fy * (3.0 - 2.0 * fy));
    let (i, j) = (i as i32, j as i32);
    let a = lattice(i, j, seed) + (lattice(i + 1, j, seed) - lattice(i, j, seed)) * sx;
    let b = lattice(i, j + 1, seed) + (lattice(i + 1, j + 1, seed) - lattice(i, j + 1, seed)) * sx;
    a + (b - a) * sy
}

/// The biggest side a loaded picture is kept at: the dab reads it a few times a vertex, so a smaller one stays in the cache.
pub const MAX_SIDE: usize = 256;

/// A tip's picture: a square of weights, 0 (leaves the clay alone) to 1 (full strength).
#[derive(Debug)]
pub struct Stamp {
    pub side: usize,
    data: Vec<f32>,
}

impl Stamp {
    /// The weights, a row after another (for the card, which samples the same picture: see `gpubrush.rs`).
    pub fn weights(&self) -> &[f32] {
        &self.data
    }

    /// The weight at `(u, v)`, each -1 to 1 across the tip (0 outside it). Bilinear, so a small picture doesn't show its pixels.
    #[inline]
    pub fn sample(&self, u: f32, v: f32) -> f32 {
        if u.abs() >= 1.0 || v.abs() >= 1.0 {
            return 0.0;
        }
        let n = self.side as f32;
        let (x, y) = ((u + 1.0) * 0.5 * n - 0.5, (v + 1.0) * 0.5 * n - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let at = |i: f32, j: f32| {
            let (i, j) = (i as i32, j as i32);
            if i < 0 || j < 0 || i >= self.side as i32 || j >= self.side as i32 { 0.0 } else { self.data[j as usize * self.side + i as usize] }
        };
        let top = at(x0, y0) + (at(x0 + 1.0, y0) - at(x0, y0)) * fx;
        let bottom = at(x0, y0 + 1.0) + (at(x0 + 1.0, y0 + 1.0) - at(x0, y0 + 1.0)) * fx;
        top + (bottom - top) * fy
    }

    /// A small copy for the ring to show: 40 points each way, 0 to 255.
    pub fn preview(&self) -> [u8; PREVIEW * PREVIEW] {
        let mut out = [0u8; PREVIEW * PREVIEW];
        for j in 0..PREVIEW {
            for i in 0..PREVIEW {
                let (u, v) = ((i as f32 + 0.5) / PREVIEW as f32 * 2.0 - 1.0, (j as f32 + 0.5) / PREVIEW as f32 * 2.0 - 1.0);
                out[j * PREVIEW + i] = (self.sample(u, v) * 255.0).round() as u8;
            }
        }
        out
    }

    /// A picture of 8-bit grey values, `w` by `h` (any shape; it's centred in a square), as a tip.
    #[cfg(test)]
    pub(crate) fn from_grey(w: usize, h: usize, grey: &[u8]) -> Stamp {
        Stamp::from_unit(w, h, &grey.iter().map(|&g| g as f32 / 255.0).collect::<Vec<f32>>())
    }

    /// A picture of grey values 0 to 1, `w` by `h` (any shape; it's centred in a square, and cut down to `MAX_SIDE`), as a tip.
    pub(crate) fn from_unit(w: usize, h: usize, grey: &[f32]) -> Stamp {
        let side = w.max(h);
        let mut square = vec![0.0f32; side * side];
        let (ox, oy) = ((side - w) / 2, (side - h) / 2);
        for y in 0..h {
            for x in 0..w {
                square[(y + oy) * side + x + ox] = grey[y * w + x].clamp(0.0, 1.0);
            }
        }
        if side <= MAX_SIDE {
            return Stamp { side, data: square };
        }
        // Boxes of whole pixels averaged, to the nearest size at or under the limit.
        let to = MAX_SIDE;
        let mut data = vec![0.0f32; to * to];
        for j in 0..to {
            let (y0, y1) = (j * side / to, ((j + 1) * side / to).max(j * side / to + 1));
            for i in 0..to {
                let (x0, x1) = (i * side / to, ((i + 1) * side / to).max(i * side / to + 1));
                let mut sum = 0.0;
                for y in y0..y1 {
                    for x in x0..x1 {
                        sum += square[y * side + x];
                    }
                }
                data[j * to + i] = sum / ((y1 - y0) * (x1 - x0)) as f32;
            }
        }
        Stamp { side: to, data }
    }

    /// Reads a picture as a tip: a PNG, an EXR or a TIFF (by its ending). Grey values (a colour picture by its brightness, one with
    /// transparency by its brightness times its opacity); 16-bit and float pictures keep their steps until they are cut down to size.
    pub fn load(path: &Path) -> anyhow::Result<Stamp> {
        let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let (w, h, grey) = match ext.as_str() {
            "exr" => crate::vdm::read_exr_grey(path)?,
            "tif" | "tiff" => read_tiff(path)?,
            _ => read_png(path)?,
        };
        anyhow::ensure!(w > 0 && h > 0 && w <= 8192 && h <= 8192, "the picture is {w} by {h}; a tip can be at most 8192 across");
        anyhow::ensure!(grey.len() == w * h, "the picture's size doesn't add up");
        Ok(Stamp::from_unit(w, h, &grey))
    }

    /// A grey picture of the tip for the library's thumbnails, `n` by `n`, 0 to 255.
    pub fn thumb(&self, n: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(n * n);
        for j in 0..n {
            for i in 0..n {
                let (u, v) = ((i as f32 + 0.5) / n as f32 * 2.0 - 1.0, (j as f32 + 0.5) / n as f32 * 2.0 - 1.0);
                out.push((self.sample(u, v) * 255.0).round() as u8);
            }
        }
        out
    }

    /// Writes the tip as a 16-bit greyscale PNG, so the library keeps its steps.
    pub fn save_png(&self, path: &Path) -> anyhow::Result<()> {
        let side = self.side as u32;
        let mut bytes = Vec::with_capacity(self.data.len() * 2);
        for &g in &self.data {
            bytes.extend_from_slice(&((g.clamp(0.0, 1.0) * 65535.0).round() as u16).to_be_bytes());
        }
        crate::io::atomic::write(path, false, |w| {
            let mut enc = png::Encoder::new(w, side, side);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Sixteen);
            let mut writer = enc.write_header()?;
            writer.write_image_data(&bytes)?;
            writer.finish()?;
            Ok(())
        })
    }
}

/// A PNG as grey values 0 to 1.
fn read_png(path: &Path) -> anyhow::Result<(usize, usize, Vec<f32>)> {
    use anyhow::Context;
    let file = std::fs::File::open(path).with_context(|| format!("couldn't open {}", path.display()))?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info().context("that isn't a PNG picture")?;
    let info = reader.info();
    let (w, h) = (info.width as usize, info.height as usize);
    anyhow::ensure!(w > 0 && h > 0 && w <= 8192 && h <= 8192, "the picture is {w} by {h}; a tip can be at most 8192 across");
    let mut buf = vec![0u8; reader.output_buffer_size().context("the picture is too big")?];
    let frame = reader.next_frame(&mut buf).context("couldn't read the picture")?;
    let (colour, bytes) = (frame.color_type, &buf[..frame.buffer_size()]);
    let wide = frame.bit_depth == png::BitDepth::Sixteen;
    let channels = colour.samples();
    let step = if wide { 2 } else { 1 };
    let sample = |p: &[u8], c: usize| if wide { u16::from_be_bytes([p[c * 2], p[c * 2 + 1]]) as f32 / 65535.0 } else { p[c] as f32 / 255.0 };
    let grey: Vec<f32> = bytes
        .chunks_exact(channels * step)
        .map(|p| match colour {
            png::ColorType::Grayscale => sample(p, 0),
            png::ColorType::GrayscaleAlpha => sample(p, 0) * sample(p, 1),
            png::ColorType::Rgb | png::ColorType::Indexed => brightness(sample(p, 0), sample(p, 1), sample(p, 2)),
            png::ColorType::Rgba => brightness(sample(p, 0), sample(p, 1), sample(p, 2)) * sample(p, 3),
        })
        .collect();
    Ok((w, h, grey))
}

/// How bright a colour is: green counts most.
fn brightness(r: f32, g: f32, b: f32) -> f32 {
    r * (54.0 / 256.0) + g * (183.0 / 256.0) + b * (19.0 / 256.0)
}

/// A TIFF as grey values 0 to 1 (8 or 16 bits, or float; a colour picture by its brightness, one with transparency times its opacity).
fn read_tiff(path: &Path) -> anyhow::Result<(usize, usize, Vec<f32>)> {
    use anyhow::Context;
    use tiff::decoder::{Decoder, DecodingResult};
    use tiff::ColorType;
    let file = std::fs::File::open(path).with_context(|| format!("couldn't open {}", path.display()))?;
    let mut decoder = Decoder::new(std::io::BufReader::new(file)).context("that isn't a TIFF picture")?;
    let (w, h) = decoder.dimensions().context("couldn't read the picture's size")?;
    let (w, h) = (w as usize, h as usize);
    anyhow::ensure!(w > 0 && h > 0 && w <= 8192 && h <= 8192, "the picture is {w} by {h}; a tip can be at most 8192 across");
    let channels = match decoder.colortype().context("couldn't read the picture's kind")? {
        ColorType::Gray(_) => 1,
        ColorType::GrayA(_) => 2,
        ColorType::RGB(_) => 3,
        ColorType::RGBA(_) => 4,
        _ => anyhow::bail!("that TIFF's colours aren't greyscale or RGB"),
    };
    let samples: Vec<f32> = match decoder.read_image().context("couldn't read the picture")? {
        DecodingResult::U8(v) => v.into_iter().map(|b| b as f32 / 255.0).collect(),
        DecodingResult::U16(v) => v.into_iter().map(|b| b as f32 / 65535.0).collect(),
        DecodingResult::F32(v) => v,
        DecodingResult::F64(v) => v.into_iter().map(|b| b as f32).collect(),
        _ => anyhow::bail!("that TIFF's numbers aren't 8 or 16 bits or floats"),
    };
    anyhow::ensure!(samples.len() >= w * h * channels, "the picture's size doesn't add up");
    let grey = samples
        .chunks_exact(channels)
        .take(w * h)
        .map(|p| match channels {
            1 => p[0],
            2 => p[0] * p[1],
            3 => brightness(p[0], p[1], p[2]),
            _ => brightness(p[0], p[1], p[2]) * p[3],
        })
        .collect();
    Ok((w, h, grey))
}

/// How many points across the ring's preview of a tip is.
pub const PREVIEW: usize = 40;

/// Which way a tip is turned.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub enum Spin {
    /// With the stroke's heading, or with the pen's lean when it leans (until there's a heading, square to the view).
    #[default]
    Stroke,
    /// Always square to the view as the stroke began.
    View,
}

impl Spin {
    pub fn name(self) -> &'static str {
        match self {
            Spin::Stroke => "Turn with the stroke",
            Spin::View => "Stay square to the view",
        }
    }
}

/// Which tip a brush stamps: one of the first seven made in code, one of the library's made in code (`tips::GENERATED`, by its short name), or a picture from a file.
#[derive(Clone, PartialEq, Debug)]
pub enum TipId {
    Made(Made),
    Gen(&'static str),
    File(PathBuf),
}

impl TipId {
    pub fn name(&self) -> String {
        match self {
            TipId::Made(m) => m.name().to_string(),
            TipId::Gen(slug) => crate::tips::generated(slug).map_or_else(|| slug.to_string(), |g| g.name.to_string()),
            TipId::File(p) => p.file_stem().map_or_else(|| "Picture".to_string(), |s| s.to_string_lossy().into_owned()),
        }
    }

    /// How it's written in a file or an environment variable.
    pub fn text(&self) -> String {
        match self {
            TipId::Made(m) => m.name().to_lowercase().replace(' ', "-"),
            TipId::Gen(slug) => slug.to_string(),
            TipId::File(p) => p.to_string_lossy().into_owned(),
        }
    }

    /// The tip a name or path picks (`star`, `soft-square`, `/home/me/stamp.png`).
    pub fn parse(text: &str) -> Option<TipId> {
        let squash = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
        if let Some(m) = Made::ALL.into_iter().find(|m| squash(m.name()) == squash(text)) {
            return Some(TipId::Made(m));
        }
        if let Some(g) = crate::tips::GENERATED.iter().find(|g| g.slug == squash(text) || squash(g.name) == squash(text)) {
            return Some(TipId::Gen(g.slug));
        }
        (!text.is_empty() && Path::new(text).extension().is_some()).then(|| TipId::File(PathBuf::from(text)))
    }
}

/// A tip in use: what it's called and its picture.
#[derive(Clone, Debug)]
pub struct Tip {
    pub id: TipId,
    pub stamp: Arc<Stamp>,
}

/// The same tip is the same picture, so a tip is told by its name.
impl PartialEq for Tip {
    fn eq(&self, other: &Tip) -> bool {
        self.id == other.id
    }
}

impl Tip {
    pub fn made(m: Made) -> Tip {
        Tip { id: TipId::Made(m), stamp: Arc::new(m.stamp()) }
    }

    pub fn load(id: TipId) -> anyhow::Result<Tip> {
        let stamp = match &id {
            TipId::Made(m) => m.stamp(),
            TipId::Gen(slug) => crate::tips::generated(slug).ok_or_else(|| anyhow::anyhow!("there's no tip called {slug}"))?.stamp(),
            TipId::File(p) => Stamp::load(p)?,
        };
        Ok(Tip { id, stamp: Arc::new(stamp) })
    }
}

/// Everything about how one brush weighs a dab, kept per brush and copied into each stroke.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shape {
    pub falloff: Falloff,
    pub tip: Option<Tip>,
    pub spin: Spin,
    /// Snake hook only: how much the hook narrows as it is pulled, 0 (not at all) to 1 (to a point), so a pulled tuft or horn comes to a tip.
    pub taper: f32,
    /// How far apart the dabs are laid along the stroke, in radii (0: the usual, `USUAL_GAP`). A tip laid at a wide gap comes out as a row of separate marks,
    /// each turned to the stroke: stitches, rivets, beads.
    pub spacing: f32,
    /// The brush works the other way round without Alt held: Draw, Clay and the like dig in instead of building up, Inflate shrinks, Crease raises.
    /// Alt flips it back for the stroke.
    pub dig: bool,
    /// How far the falloff is drawn towards a round bowl (or dome), 0 to 1: a hard circle with some Round digs a crater with a rounder floor.
    pub round: f32,
    /// How much a grainy noise breaks up the dab, 0 to 1: rough crater floors and ragged rims, rock, bark.
    pub rough: f32,
    /// How ragged the dab's outline is, 0 to 1: the rim pulled in, more in some places than others, for a crater or a chip that isn't a perfect circle.
    pub edge: f32,
}

/// How far apart dabs are laid along a stroke as Barro comes, in radii. A brush with no spacing of its own lays them this far apart.
pub const USUAL_GAP: f32 = 0.15;

/// The widest a spacing goes, in radii.
pub const WIDEST_GAP: f32 = 4.0;

impl Shape {
    /// The gap between dabs, in radii: the brush's own, or the usual.
    pub fn gap(&self) -> f32 {
        if self.spacing > USUAL_GAP { self.spacing.min(WIDEST_GAP) } else { USUAL_GAP }
    }

    /// How much harder a dab presses for the gap it is laid at (1 at the usual gap and anywhere narrower than 0.6 radii). A mark laid every two radii has
    /// none of its neighbours overlapping it to build it up, so it presses about three times as hard and stands up as a stitch, not a dimple.
    pub fn gain(&self) -> f32 {
        (self.gap() / USUAL_GAP * 0.25).max(1.0)
    }

    /// The falloff a stroke weighs with: the brush's, with its Round and Rough.
    pub fn weighing(&self) -> Falloff {
        let mut f = self.falloff.clone();
        f.round = self.round.clamp(0.0, 1.0);
        f.rough = self.rough.clamp(0.0, 1.0);
        f.edge = self.edge.clamp(0.0, 1.0);
        f
    }

    /// The stroke's stamp, if it has one.
    pub fn stamp(&self) -> Option<&Stamp> {
        self.tip.as_ref().map(|t| &*t.stamp)
    }
}

/// The rough's grain, in radii: a dab is about six grains across. `brush.wgsl` has these three as numbers of its own.
pub const GRAIN: f32 = 0.18;

/// Edge's wander, in radii: coarser than the grain, so the rim has a few bays and points rather than a fringe.
pub const EDGE_GRAIN: f32 = 0.4;

/// How far in, as a share of the radius, full Edge pulls the rim where its noise is highest.
pub const EDGE_PULL: f32 = 0.45;

/// Edge reads the noise somewhere else than Rough does, so the two don't line up.
const EDGE_SHIFT: glam::Vec3 = glam::Vec3::new(41.3, -23.9, 7.7);

/// A hash of a lattice point, 0 to 1. `brush.wgsl` has the same, bit for bit, so the card and the processor lay the same grain.
fn grain_lattice(x: i32, y: i32, z: i32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343) ^ (y as u32).wrapping_mul(0xd816_3841) ^ (z as u32).wrapping_mul(0xcb1a_b31f);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297a_2d39);
    h ^= h >> 15;
    (h & 0x00ff_ffff) as f32 / 16_777_215.0
}

/// Smooth value noise at `p` (in grains), 0 to 1.
fn grain_value(p: glam::Vec3) -> f32 {
    let c = p.floor();
    let f = p - c;
    let u = f * f * (glam::Vec3::splat(3.0) - 2.0 * f);
    let (x, y, z) = (c.x as i32, c.y as i32, c.z as i32);
    let l = |a: i32, b: i32, e: i32| grain_lattice(x + a, y + b, z + e);
    let x00 = l(0, 0, 0) + (l(1, 0, 0) - l(0, 0, 0)) * u.x;
    let x10 = l(0, 1, 0) + (l(1, 1, 0) - l(0, 1, 0)) * u.x;
    let x01 = l(0, 0, 1) + (l(1, 0, 1) - l(0, 0, 1)) * u.x;
    let x11 = l(0, 1, 1) + (l(1, 1, 1) - l(0, 1, 1)) * u.x;
    let y0 = x00 + (x10 - x00) * u.y;
    let y1 = x01 + (x11 - x01) * u.y;
    y0 + (y1 - y0) * u.z
}

/// The rough's grain at `p` (in grains), 0 to 1: a coarse noise and a finer one over it.
pub fn grain(p: glam::Vec3) -> f32 {
    0.65 * grain_value(p) + 0.35 * grain_value(p * 2.03 + glam::Vec3::new(17.1, 5.3, 9.7))
}

/// How far past the radius a tip's corners reach (a square half a side `r` has its corners at the root of two), so the search takes them in.
pub const TIP_REACH: f32 = 1.415;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_usual_falloff_is_what_it_always_was() {
        let f = Falloff::default();
        for i in 0..=20 {
            let t = i as f32 / 20.0;
            let s = 1.0 - t * t;
            assert_eq!(f.at(t), s * s);
        }
        assert_eq!(f.profile(), Some(Profile::Smooth));
    }

    #[test]
    fn every_shape_is_one_in_the_middle_nothing_at_the_rim_and_never_rises() {
        for p in Profile::ALL {
            assert!((p.at(0.0) - 1.0).abs() < 1e-6 && p.at(1.0).abs() < 1e-6, "{p:?}");
            let c = p.curve();
            let mut last = 1.0;
            for i in 0..=100 {
                let y = Falloff::new(c.clone()).at(i as f32 / 100.0);
                assert!(y <= last + 1e-4, "{p:?} rises at {i}");
                last = y;
            }
            assert_eq!(Profile::of_curve(&c), Some(p));
        }
    }

    #[test]
    fn the_shapes_differ_the_way_their_names_say() {
        let at = |p: Profile| p.at(0.5);
        assert!(at(Profile::Sphere) > at(Profile::Smooth) && at(Profile::Smooth) > at(Profile::Linear) && at(Profile::Linear) > at(Profile::Sharp));
        assert!(Profile::Flat.at(0.6) > 0.99);
    }

    #[test]
    fn a_dragged_curve_is_read_from_its_table() {
        let mut c = Profile::Linear.curve();
        c.move_to(4, 0.5, 0.9);
        let f = Falloff::new(c.clone());
        assert_eq!(f.profile(), None);
        for i in 0..=40 {
            let t = i as f32 / 40.0;
            assert!((f.at(t) - c.apply(t)).abs() < 0.01, "{t}");
        }
        assert!(f.at(0.5) > 0.85);
    }

    #[test]
    fn a_ring_line_sits_where_the_weight_has_dropped_to_its_level() {
        for p in Profile::ALL {
            let f = Falloff::of(p);
            let t = f.reach(0.5);
            assert!((f.at(t) - 0.5).abs() < 0.01, "{p:?}: {t}");
        }
        // The usual shape is half strength at 0.541 of the radius, which the ring has always drawn.
        assert!((Falloff::default().reach(0.5) - crate::surfring::HALF).abs() < 0.002);
    }

    #[test]
    fn every_made_tip_has_a_middle_and_leaves_its_edge_alone() {
        for m in Made::ALL {
            let s = m.stamp();
            assert!(s.sample(0.0, 0.0) >= 0.0);
            let total: f32 = s.data.iter().sum();
            assert!(total > 50.0, "{m:?} is nearly empty ({total})");
            assert_eq!(s.sample(1.2, 0.0), 0.0);
            assert!(s.sample(0.999, 0.999) < 0.05, "{m:?} reaches the corner");
            assert!(s.data.iter().all(|v| (0.0..=1.0).contains(v)));
        }
        assert!(Made::Square.stamp().sample(0.0, 0.0) > 0.99);
        assert!(Made::Ring.stamp().sample(0.0, 0.0) < 0.5 && Made::Ring.stamp().sample(0.62, 0.0) > 0.9);
    }

    #[test]
    fn a_tip_is_the_same_every_time_it_is_made() {
        for m in Made::ALL {
            assert_eq!(m.stamp().data, m.stamp().data);
        }
    }

    #[test]
    fn sampling_is_smooth_between_points_and_zero_outside() {
        let s = Stamp::from_grey(2, 2, &[0, 255, 0, 255]);
        assert!(s.sample(-0.5, 0.0) < 0.05 && s.sample(0.5, 0.0) > 0.95);
        assert!((s.sample(0.0, 0.0) - 0.5).abs() < 0.01);
        assert_eq!(s.sample(1.0, 0.0), 0.0);
        assert_eq!(s.sample(0.0, -1.5), 0.0);
    }

    #[test]
    fn a_wide_picture_is_centred_in_a_square_and_a_big_one_is_cut_down() {
        let s = Stamp::from_grey(4, 2, &[255; 8]);
        assert_eq!(s.side, 4);
        assert!(s.sample(0.0, 0.0) > 0.99 && s.sample(0.0, 0.9) < 0.01);
        let big = Stamp::from_grey(1024, 1024, &vec![200; 1024 * 1024]);
        assert_eq!(big.side, MAX_SIDE);
        assert!((big.sample(0.1, 0.1) - 200.0 / 255.0).abs() < 0.01);
    }

    #[test]
    fn a_png_is_read_as_grey_and_a_bad_one_says_so() {
        let dir = std::env::temp_dir().join(format!("barro-stamp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("two.png");
        {
            let file = std::fs::File::create(&path).unwrap();
            let mut enc = png::Encoder::new(file, 2, 1);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().unwrap().write_image_data(&[0, 255]).unwrap();
        }
        let s = Stamp::load(&path).unwrap();
        assert_eq!(s.side, 2);
        assert!(s.sample(-0.5, -0.5) < 0.1 && s.sample(0.5, -0.5) > 0.9);
        let bad = dir.join("bad.png");
        std::fs::write(&bad, b"not a picture").unwrap();
        assert!(Stamp::load(&bad).is_err());
        assert!(Stamp::load(&dir.join("missing.png")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_tip_is_found_by_its_name_or_its_path() {
        assert_eq!(TipId::parse("star"), Some(TipId::Made(Made::Star)));
        assert_eq!(TipId::parse("Soft-Square"), Some(TipId::Made(Made::Square)));
        assert_eq!(TipId::parse("/tmp/x.png"), Some(TipId::File(PathBuf::from("/tmp/x.png"))));
        assert_eq!(TipId::parse("nonsense"), None);
        for m in Made::ALL {
            assert_eq!(TipId::parse(&TipId::Made(m).text()), Some(TipId::Made(m)));
        }
    }
}
