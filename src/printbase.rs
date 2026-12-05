//! Bases and plinths for miniatures: a round, oval, square or hex base with a bevel, a label on its rim (or underneath), a magnet pocket under it,
//! and the figure either sunk a set depth into it (joined to it with `boolean.rs`, one part) or standing on it with a peg (a socket in the
//! figure's feet, and the base a part of its own). No window, no card.
//!
//! The model is read as it stands: y up, the front (where a rim label goes) towards +z. The base is made to sit under the figure's lowest
//! point, centred on the footprint of its feet. A base is a convex outline, stood up in layers (a small bevel at the foot, a full wall, a bevel at
//! the top) and capped; the label is the stroke font's text wrapped round the wall (`stroketext.rs`); pockets and the peg are the connectors of
//! `connectors.rs`.

use glam::{Vec2, Vec3};

use crate::boolean::{self, Op};
use crate::bvh::Bvh;
use crate::connectors::{self, Shape, Solid, Spec};
use crate::cutparts::{Input, Part};
use crate::printkey::{self, MagnetOptions};
use crate::printlabel::{self, LabelOptions};
use crate::remesh::{Ctl, Stop};
use crate::stroketext;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BaseShape {
    Round,
    Oval,
    Square,
    Hex,
}

impl BaseShape {
    pub const ALL: [BaseShape; 4] = [BaseShape::Round, BaseShape::Oval, BaseShape::Square, BaseShape::Hex];

    pub fn name(self) -> &'static str {
        match self {
            BaseShape::Round => "Round",
            BaseShape::Oval => "Oval",
            BaseShape::Square => "Square",
            BaseShape::Hex => "Hex",
        }
    }

    pub fn tip(self) -> &'static str {
        match self {
            BaseShape::Round => "Across is the size you pick",
            BaseShape::Oval => "The size is the short way across; the long way is that times the stretch",
            BaseShape::Square => "The size is the side, with rounded corners",
            BaseShape::Hex => "The size is across the flats, with a flat at the front",
        }
    }
}

/// The sizes miniature bases come in, in millimetres across.
pub const SIZES_MM: [f32; 6] = [25.0, 28.0, 32.0, 40.0, 50.0, 60.0];

/// A base's shape and size, in the model's units.
#[derive(Clone, Copy, Debug)]
pub struct BaseSpec {
    pub shape: BaseShape,
    /// Across: the diameter, the short way of an oval, the side of a square, the flats of a hex.
    pub width: f32,
    /// How much longer an oval is than it is wide.
    pub stretch: f32,
    /// How thick it is.
    pub height: f32,
    /// How big the slope on the top edge is (and a third of it on the foot).
    pub bevel: f32,
}

/// How the figure stays on its base.
#[derive(Clone, Copy, Debug)]
pub enum Hold {
    /// The figure's feet go this far into the base, joined to it as one part.
    Sunk(f32),
    /// The figure stands on the base with a peg of this radius and length up into each foot (a socket, grown by the clearance, in the figure).
    Peg { radius: f32, length: f32, clearance: f32, count: usize },
}

#[derive(Clone, Debug)]
pub enum LabelAt {
    Rim,
    Underneath,
}

#[derive(Clone, Debug)]
pub struct RimLabel {
    pub text: String,
    pub raised: bool,
    pub depth: f32,
    pub at: LabelAt,
}

#[derive(Clone, Debug)]
pub struct BaseOptions {
    pub spec: BaseSpec,
    pub hold: Hold,
    pub label: Option<RimLabel>,
    pub magnet: Option<MagnetOptions>,
    /// Smallest and biggest letters, and the least room round them (the model's units).
    pub text: LabelOptions,
}

/// What making the base came to, for the line the window says.
#[derive(Clone, Debug, Default)]
pub struct BaseReport {
    pub pegs: usize,
    pub magnets: usize,
    pub label: Option<bool>,
    /// The figure's feet are wider than the base lets them be (they would hang over).
    pub overhang: bool,
    pub why: Vec<String>,
}

pub struct Made {
    /// The figure: with the base joined to it (sunk), or with sockets in its feet (peg).
    pub figure: Part,
    /// The base as a part of its own (peg), or nothing (sunk).
    pub base: Option<Part>,
    pub report: BaseReport,
}

/// The outline of a base, counter-clockwise, in a plane of its own: x across, y towards the front.
pub fn outline(s: &BaseSpec) -> Vec<Vec2> {
    let r = s.width * 0.5;
    const N: usize = 144;
    match s.shape {
        BaseShape::Round => (0..N).map(|i| i as f32 / N as f32 * std::f32::consts::TAU).map(|a| Vec2::new(a.cos(), a.sin()) * r).collect(),
        BaseShape::Oval => (0..N).map(|i| i as f32 / N as f32 * std::f32::consts::TAU).map(|a| Vec2::new(a.cos() * r * s.stretch.max(1.0), a.sin() * r)).collect(),
        BaseShape::Hex => (0..6).map(|i| i as f32 / 6.0 * std::f32::consts::TAU).map(|a| Vec2::new(a.cos(), a.sin()) * r / (std::f32::consts::PI / 6.0).cos()).collect(),
        BaseShape::Square => {
            let c = (s.width * 0.04).min(r * 0.4).max(1e-6);
            let mut out = Vec::new();
            for (k, centre) in [Vec2::new(r - c, r - c), Vec2::new(-(r - c), r - c), Vec2::new(-(r - c), -(r - c)), Vec2::new(r - c, -(r - c))].into_iter().enumerate() {
                for i in 0..=6 {
                    let a = (k as f32 * 90.0 + i as f32 / 6.0 * 90.0).to_radians();
                    out.push(centre + Vec2::new(a.cos(), a.sin()) * c);
                }
            }
            out
        }
    }
}

/// A convex counter-clockwise outline drawn in by `d` all round.
pub fn inset(p: &[Vec2], d: f32) -> Vec<Vec2> {
    let n = p.len();
    (0..n)
        .map(|i| {
            let (a, b, c) = (p[(i + n - 1) % n], p[i], p[(i + 1) % n]);
            let n1 = (b - a).normalize_or_zero().perp();
            let n2 = (c - b).normalize_or_zero().perp();
            // `perp` turns a direction a quarter turn counter-clockwise, which is inwards for a counter-clockwise outline.
            b + (n1 + n2) * (d / (1.0 + n1.dot(n2)).max(0.05))
        })
        .collect()
}

/// Stacked outlines `(z, ring)` (the same number of points each, counter-clockwise, convex) as a closed solid, capped with a fan.
fn layered(rings: &[(f32, Vec<Vec2>)]) -> Solid {
    let n = rings[0].1.len() as u32;
    let mut pos: Vec<Vec3> = Vec::new();
    for (z, r) in rings {
        pos.extend(r.iter().map(|p| Vec3::new(p.x, p.y, *z)));
    }
    let centre = |r: &[Vec2]| r.iter().fold(Vec2::ZERO, |a, p| a + *p) / r.len() as f32;
    let (first, last) = (&rings[0], &rings[rings.len() - 1]);
    let (c0, c1) = (pos.len() as u32, pos.len() as u32 + 1);
    pos.push(centre(&first.1).extend(first.0));
    pos.push(centre(&last.1).extend(last.0));
    let mut tris = Vec::new();
    let top = (rings.len() as u32 - 1) * n;
    for i in 0..n {
        let j = (i + 1) % n;
        tris.push([c0, j, i]);
        tris.push([c1, top + i, top + j]);
    }
    for k in 0..rings.len() as u32 - 1 {
        let (a, b) = (k * n, (k + 1) * n);
        for i in 0..n {
            let j = (i + 1) % n;
            tris.push([a + i, a + j, b + j]);
            tris.push([a + i, b + j, b + i]);
        }
    }
    (pos, tris)
}

/// The base on its own, in the frame it is built in: x across, y to the front, z up from its foot (0) to its top (height).
pub fn base_solid(s: &BaseSpec) -> Solid {
    let ring = outline(s);
    let dim = match s.shape {
        BaseShape::Oval => s.width,
        _ => s.width,
    };
    let bevel = s.bevel.clamp(0.0, (s.height * 0.4).min(dim * 0.2));
    let foot = bevel * 0.3;
    // The flat top and foot are not one fan to the middle but rings, so no triangle of them is a long sliver (a figure joined to the top would
    // cut those into a mess, and they would blend their tint a long way).
    let centre = |r: &[Vec2]| r.iter().fold(Vec2::ZERO, |a, p| a + *p) / r.len() as f32;
    let shrunk = |r: &[Vec2], k: f32| -> Vec<Vec2> {
        let c = centre(r);
        r.iter().map(|p| c + (*p - c) * k).collect()
    };
    let bottom = inset(&ring, foot);
    let mut rings: Vec<(f32, Vec<Vec2>)> = [0.2, 0.4, 0.6, 0.8].iter().map(|&k| (0.0, shrunk(&bottom, k))).collect();
    rings.push((0.0, bottom));
    rings.push((foot, ring.clone()));
    // A few rings up the wall so its triangles are not tall slivers (a label cut into it, and the shading, are the better for it).
    let (lo_wall, hi_wall) = (foot, if bevel > 1e-6 { s.height - bevel } else { s.height });
    for k in 1..4 {
        rings.push((lo_wall + (hi_wall - lo_wall) * k as f32 / 4.0, ring.clone()));
    }
    let top = if bevel > 1e-6 {
        rings.push((s.height - bevel, ring.clone()));
        inset(&ring, bevel)
    } else {
        ring.clone()
    };
    rings.push((s.height, top.clone()));
    for k in [0.8, 0.6, 0.4, 0.2] {
        rings.push((s.height, shrunk(&top, k)));
    }
    layered(&rings)
}

/// The base solid in the model: its foot's middle at `foot`, its front towards +z, up along +y.
fn base_in_world(s: &BaseSpec, foot: Vec3) -> Solid {
    connectors::place(&base_solid(s), foot, Vec3::X, Vec3::Z, Vec3::Y)
}

fn input_of(p: &Part) -> Input<'_> {
    Input { pos: &p.pos, tris: &p.tris, mask: &p.mask, hidden: &p.hidden, sets: &p.sets }
}

fn solid_part(s: Solid) -> Part {
    Part { pos: s.0, tris: s.1, ..Part::default() }
}

fn run(a: &Part, b: Vec<Solid>, op: Op, ctl: &Ctl, from: f32, to: f32) -> Result<Part, Stop> {
    if b.is_empty() {
        return Ok(a.clone());
    }
    let (pos, tris) = connectors::gather(b);
    Ok(boolean::run(&input_of(a), &Input { pos: &pos, tris: &tris, mask: &[], hidden: &[], sets: &[] }, &boolean::Options { op, seam_set: 0 }, &Ctl { say: &|f| (ctl.say)(from + (to - from) * f), cancel: ctl.cancel })?.part)
}

/// Where the figure's feet are: the lowest y, the middle of the box round the points near it, and that box's size across.
pub fn footprint(figure: &Part) -> Option<(f32, Vec2, Vec2)> {
    footprint_of(&figure.pos)
}

/// The same from the points alone (a pass or two over them, a few milliseconds at five million).
pub fn footprint_of(pos: &[Vec3]) -> Option<(f32, Vec2, Vec2)> {
    use rayon::prelude::*;
    let (low, high) = pos.par_iter().map(|p| (p.y, p.y)).reduce(|| (f32::MAX, f32::MIN), |a, b| (a.0.min(b.0), a.1.max(b.1)));
    if !low.is_finite() || high <= low {
        return None;
    }
    let zone = low + (high - low) * 0.04;
    let (a, b) = pos
        .par_iter()
        .filter(|p| p.y <= zone)
        .map(|p| (Vec2::new(p.x, p.z), Vec2::new(p.x, p.z)))
        .reduce(|| (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN)), |a, b| (a.0.min(b.0), a.1.max(b.1)));
    (a.x <= b.x).then_some((low, (a + b) * 0.5, b - a))
}

/// Whether a rectangle `size` across fits inside the base's outline (centred on it).
pub fn fits_on(s: &BaseSpec, size: Vec2) -> bool {
    let ring = outline(s);
    let inner = inset(&ring, s.bevel * 0.5);
    let (hx, hy) = (size.x * 0.5, size.y * 0.5);
    [(hx, hy), (-hx, hy), (-hx, -hy), (hx, -hy)].iter().all(|&(x, y)| {
        let p = Vec2::new(x, y);
        let n = inner.len();
        (0..n).all(|i| {
            let (a, b) = (inner[i], inner[(i + 1) % n]);
            (b - a).perp_dot(p - a) >= -1e-4
        })
    })
}

/// How far the wall of the base is from its middle at the front, and how curved it is there: `(z, radius)` with an infinite radius for a flat one.
fn front_wall(s: &BaseSpec) -> (f32, f32) {
    let r = s.width * 0.5;
    match s.shape {
        BaseShape::Round => (r, r),
        BaseShape::Oval => (r, (r * s.stretch.max(1.0)).powi(2) / r),
        BaseShape::Square | BaseShape::Hex => (r, f32::INFINITY),
    }
}

/// The label's solids on the base's front wall, at the middle of the wall's height. None if the wall is too low or short for the smallest letters.
fn rim_label(s: &BaseSpec, foot: Vec3, l: &RimLabel, o: &LabelOptions) -> Option<Vec<Solid>> {
    let bevel = s.bevel.clamp(0.0, (s.height * 0.4).min(s.width * 0.2));
    let wall = s.height - bevel - bevel * 0.3;
    let probe = stroketext::text(&l.text, 1.0, 0.17)?;
    let aspect = probe.width / probe.height.max(1e-9);
    let (z, radius) = front_wall(s);
    let across = if radius.is_finite() { radius * 1.1 } else { s.width * 0.8 };
    let h = (wall * 0.65).min(o.max_height).min(across / aspect);
    if h < o.min_height * 0.6 {
        return None;
    }
    let stroke = (0.17f32).max(o.stroke_min / h).min(0.3);
    let t = stroketext::text(&l.text, h, stroke)?;
    let mid = foot + Vec3::new(0.0, bevel * 0.3 + (s.height - bevel - bevel * 0.3) * 0.5 + bevel * 0.15, z);
    let depth = l.depth.min(wall * 0.4).max(1e-4);
    let (z0, z1) = if l.raised { (-depth * 0.8, depth) } else { (-depth, depth * 0.5) };
    // Edges no longer than a sixth of the letters' height keep a wrapped letter round.
    Some(stroketext::wrapped_solids(&t, mid, Vec3::Z, Vec3::Y, radius, z0, z1, h * 0.17))
}

/// Peg places under the feet: points near the lowest y where a peg `length` long and `radius` wide, standing straight up from the floor, stays
/// inside the figure (half way up and at its tip, in the middle and all round its width: a leg that slants in, or a foot that is thin, would
/// let a peg out through its side). The first is the nearest the middle of the feet and the rest are as far from the others as they go.
fn peg_sites(figure: &Part, tree: &Bvh, low: f32, centre: Vec2, size: Vec2, length: f32, radius: f32, count: usize) -> Vec<Vec2> {
    let high = figure.pos.iter().map(|p| p.y).fold(f32::MIN, f32::max);
    let start = low - (high - low) * 0.01;
    // Whether a point is inside the figure: a ray up from the floor crosses its skin an odd number of times before it.
    let inside = |p: Vec3| -> bool {
        let (mut at, mut crossings) = (start, 0);
        let eps = (high - low) * 1e-4;
        while at < p.y && crossings < 64 {
            let Some(hit) = tree.ray(Vec3::new(p.x, at, p.z), Vec3::Y, p.y - at, |_| false) else { break };
            crossings += 1;
            at += hit.t + eps;
        }
        crossings % 2 == 1
    };
    let mut found: Vec<Vec2> = Vec::new();
    let steps = 24;
    for i in 0..=steps {
        for j in 0..=steps {
            let p = centre + Vec2::new((i as f32 / steps as f32 - 0.5) * size.x, (j as f32 / steps as f32 - 0.5) * size.y);
            let ok = (0..9).all(|k| {
                let q = if k == 8 { p } else { p + Vec2::new((k as f32 * std::f32::consts::FRAC_PI_4).cos(), (k as f32 * std::f32::consts::FRAC_PI_4).sin()) * radius };
                [0.5, 1.0].iter().all(|f| inside(Vec3::new(q.x, low + length * f, q.y)))
            });
            if ok {
                found.push(p);
            }
        }
    }
    let mut chosen: Vec<Vec2> = Vec::new();
    found.sort_by(|a, b| a.distance(centre).total_cmp(&b.distance(centre)));
    if let Some(first) = found.first().copied() {
        chosen.push(first);
    }
    let apart = radius * 4.0;
    while chosen.len() < count.max(1) {
        let next = found.iter().filter(|p| chosen.iter().all(|q| p.distance(*q) >= apart)).max_by(|a, b| {
            let d = |x: &Vec2| chosen.iter().map(|q| x.distance(*q)).fold(f32::MAX, f32::min);
            d(a).total_cmp(&d(b))
        });
        match next {
            Some(n) => chosen.push(*n),
            None => break,
        }
    }
    chosen
}

/// Gives a figure a base: under its lowest point, centred on its feet. See `Hold` for how it stays on.
pub fn add_base(figure: &Part, o: &BaseOptions, ctl: &Ctl) -> Result<Made, Stop> {
    let fail = |s: &str| Err(Stop::Failed(s.to_string()));
    let Some((low, centre, size)) = footprint(figure) else { return fail("there's no model to put a base under") };
    let s = &o.spec;
    if s.width <= 0.0 || s.height <= 0.0 {
        return fail("the base has no size");
    }
    let sink = match o.hold {
        Hold::Sunk(d) => d.max(0.0),
        Hold::Peg { .. } => 0.0,
    };
    let top = low + sink;
    let foot = Vec3::new(centre.x, top - s.height, centre.y);
    let mut report = BaseReport { overhang: !fits_on(s, size), ..BaseReport::default() };
    let mut base = solid_part(base_in_world(s, foot));
    (ctl.say)(0.05);
    // The pegs and the figure's sockets.
    let mut sockets: Vec<Solid> = Vec::new();
    if let Hold::Peg { radius, length, clearance, count } = o.hold {
        let tree = Bvh::build(&figure.pos, &figure.tris);
        let sites = peg_sites(figure, &tree, low, centre, size, length + clearance, radius + clearance, count);
        if sites.is_empty() {
            return fail("there's no place under the feet where a peg that long and wide stays inside the figure: try a shorter or thinner one");
        }
        let spec = Spec { shape: Shape::Round, radius, length, clearance, turn: 0.0 };
        let mut plugs: Vec<Solid> = Vec::new();
        for p in &sites {
            let at = Vec3::new(p.x, top, p.y);
            plugs.push(connectors::place(&connectors::plug(&spec), at, Vec3::X, Vec3::Z, Vec3::Y));
            sockets.push(connectors::place(&connectors::socket(&spec), at, Vec3::X, Vec3::Z, Vec3::Y));
        }
        report.pegs = plugs.len();
        base = run(&base, plugs, Op::Join, ctl, 0.05, 0.2)?;
    }
    // A magnet pocket under it, before the label so the letters keep clear of it.
    if let Some(m) = o.magnet.as_ref().filter(|m| m.radius > 0.0 && m.thickness > 0.0) {
        match printkey::magnets_underneath(&base, m, &Ctl { say: &|f| (ctl.say)(0.2 + 0.2 * f), cancel: ctl.cancel }) {
            Ok((p, n, dropped)) => {
                base = p;
                report.magnets = n;
                if dropped > 0 {
                    report.why.push(format!("{dropped} magnet pocket places were left out where the base was too thin or too small"));
                }
            }
            Err(Stop::Failed(why)) => report.why.push(format!("no magnet pocket: {why}")),
            Err(e) => return Err(e),
        }
    }
    if let Some(l) = &o.label {
        let done = match l.at {
            LabelAt::Rim => match rim_label(s, foot, l, &o.text) {
                Some(solids) => Some(printlabel::apply(&base, solids, l.raised, &Ctl { say: &|f| (ctl.say)(0.4 + 0.2 * f), cancel: ctl.cancel })?),
                None => None,
            },
            LabelAt::Underneath => {
                let lo = LabelOptions { raised: l.raised, depth: l.depth, ..o.text };
                printlabel::label_underside(&base, &l.text, &lo, &Ctl { say: &|f| (ctl.say)(0.4 + 0.2 * f), cancel: ctl.cancel })?.map(|d| d.part)
            }
        };
        report.label = Some(done.is_some());
        match done {
            Some(p) => base = p,
            None => report.why.push(match l.at {
                LabelAt::Rim => "the rim is too low or too short for the label: try Underneath, a shorter text or a thicker base".to_string(),
                LabelAt::Underneath => "the underside has no room left for the label".to_string(),
            }),
        }
    }
    (ctl.say)(0.6);
    match o.hold {
        Hold::Sunk(_) => {
            let figure_out = boolean::run(&input_of(figure), &input_of(&base), &boolean::Options { op: Op::Join, seam_set: 0 }, &Ctl { say: &|f| (ctl.say)(0.6 + 0.38 * f), cancel: ctl.cancel })?.part;
            Ok(Made { figure: figure_out, base: None, report })
        }
        Hold::Peg { .. } => {
            let figure_out = run(figure, sockets, Op::Subtract, ctl, 0.6, 0.98)?;
            Ok(Made { figure: figure_out, base: Some(base), report })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::splitfit::tests::lathe;
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;

    fn closed(tris: &[[u32; 3]]) -> bool {
        let mut dir: HashMap<(u32, u32), u32> = HashMap::new();
        for t in tris {
            for k in 0..3 {
                *dir.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
            }
        }
        dir.iter().all(|(&(a, b), &n)| n == 1 && dir.contains_key(&(b, a)))
    }

    fn volume(p: &Part) -> f32 {
        connectors::volume(&(p.pos.clone(), p.tris.clone()))
    }

    fn spec(shape: BaseShape) -> BaseSpec {
        BaseSpec { shape, width: 32.0, stretch: 1.7, height: 4.0, bevel: 0.8 }
    }

    /// A little figure: a column 6 across and 40 tall standing at y 0.
    fn figure() -> Part {
        let (pos, tris) = lathe(&[(0.0, 4.0), (10.0, 4.0), (20.0, 3.0), (30.0, 4.0), (40.0, 4.0)], 31);
        Part { pos, tris, ..Part::default() }
    }

    fn opts(shape: BaseShape, hold: Hold) -> BaseOptions {
        BaseOptions { spec: spec(shape), hold, label: None, magnet: None, text: LabelOptions::in_mm(1.0, false, 0.4) }
    }

    #[test]
    fn every_shape_makes_a_closed_base_of_about_the_right_size() {
        for shape in BaseShape::ALL {
            let s = spec(shape);
            let b = solid_part(base_solid(&s));
            assert!(closed(&b.tris), "{shape:?}");
            let v = volume(&b);
            let area = match shape {
                BaseShape::Round => std::f32::consts::PI * 16.0 * 16.0,
                BaseShape::Oval => std::f32::consts::PI * 16.0 * 16.0 * 1.7,
                BaseShape::Square => 32.0 * 32.0 * 0.99,
                BaseShape::Hex => 32.0 * 32.0 * 0.866,
            };
            assert!(v < area * 4.0 && v > area * 4.0 * 0.9, "{shape:?}: {v} against about {}", area * 4.0);
        }
    }

    #[test]
    fn a_sunk_figure_is_one_closed_part_with_the_base_joined_to_it() {
        let f = figure();
        let cancel = AtomicBool::new(false);
        let made = add_base(&f, &opts(BaseShape::Round, Hold::Sunk(1.5)), &Ctl { say: &|_| {}, cancel: &cancel }).unwrap();
        assert!(made.base.is_none() && closed(&made.figure.tris));
        let base = std::f32::consts::PI * 16.0 * 16.0 * 4.0;
        let total = volume(&made.figure);
        // The figure plus the base, less the 1.5 of foot that is inside it (a disc of 4 across, 1.5 thick, and the base's bevel).
        let foot_in = std::f32::consts::PI * 4.0 * 4.0 * 1.5;
        let expected = volume(&f) + base * 0.97 - foot_in;
        assert!((total - expected).abs() < expected * 0.03, "{total} against {expected}");
        // Its lowest point is the base's foot, 4 under the sunk top.
        let low = made.figure.pos.iter().map(|p| p.y).fold(f32::MAX, f32::min);
        assert!((low - (1.5 - 4.0)).abs() < 0.01, "low {low}");
    }

    #[test]
    fn a_pegged_figure_has_sockets_and_the_base_has_pegs_and_both_are_closed() {
        let f = figure();
        let cancel = AtomicBool::new(false);
        let hold = Hold::Peg { radius: 1.5, length: 5.0, clearance: 0.15, count: 1 };
        let made = add_base(&f, &opts(BaseShape::Hex, hold), &Ctl { say: &|_| {}, cancel: &cancel }).unwrap();
        let base = made.base.expect("a base of its own");
        assert!(closed(&made.figure.tris) && closed(&base.tris));
        assert_eq!(made.report.pegs, 1);
        let socket = volume(&f) - volume(&made.figure);
        let expected = std::f32::consts::PI * 1.65 * 1.65 * 5.15;
        assert!((socket - expected).abs() < expected * 0.2, "socket {socket} against {expected}");
        // The peg stands on the base's top, which is the figure's lowest y.
        let top = base.pos.iter().map(|p| p.y).fold(f32::MIN, f32::max);
        assert!((top - 5.0).abs() < 0.2, "peg tip at {top}");
    }

    #[test]
    fn a_label_is_wrapped_round_the_rim_or_goes_underneath_and_a_magnet_pocket_goes_under() {
        let f = figure();
        let cancel = AtomicBool::new(false);
        let ctl = Ctl { say: &|_| {}, cancel: &cancel };
        let plain = add_base(&f, &BaseOptions { label: None, ..opts(BaseShape::Round, Hold::Peg { radius: 1.5, length: 5.0, clearance: 0.15, count: 1 }) }, &ctl).unwrap();
        for at in [LabelAt::Rim, LabelAt::Underneath] {
            let o = BaseOptions { label: Some(RimLabel { text: "ORC 7".into(), raised: false, depth: 0.4, at: at.clone() }), ..opts(BaseShape::Round, Hold::Peg { radius: 1.5, length: 5.0, clearance: 0.15, count: 1 }) };
            let made = add_base(&f, &o, &ctl).unwrap();
            assert_eq!(made.report.label, Some(true), "{at:?}: {:?}", made.report.why);
            let b = made.base.unwrap();
            assert!(closed(&b.tris), "{at:?}");
            assert!(volume(&plain.base.as_ref().unwrap()) - volume(&b) > 0.5, "{at:?}: ink");
        }
        let m = BaseOptions { magnet: Some(MagnetOptions { radius: 2.5, thickness: 2.0, glue: 0.1, count: 1, by_hand: vec![] }), ..opts(BaseShape::Square, Hold::Peg { radius: 1.5, length: 5.0, clearance: 0.15, count: 1 }) };
        let made = add_base(&f, &m, &ctl).unwrap();
        assert_eq!(made.report.magnets, 1, "{:?}", made.report.why);
        assert!(closed(&made.base.unwrap().tris));
    }

    #[test]
    fn feet_wider_than_the_base_are_noticed() {
        let wide = Part { pos: lathe(&[(0.0, 20.0), (10.0, 20.0)], 31).0, tris: lathe(&[(0.0, 20.0), (10.0, 20.0)], 31).1, ..Part::default() };
        let cancel = AtomicBool::new(false);
        let made = add_base(&wide, &opts(BaseShape::Round, Hold::Sunk(1.0)), &Ctl { say: &|_| {}, cancel: &cancel }).unwrap();
        assert!(made.report.overhang);
        let narrow = add_base(&figure(), &opts(BaseShape::Round, Hold::Sunk(1.0)), &Ctl { say: &|_| {}, cancel: &cancel }).unwrap();
        assert!(!narrow.report.overhang);
    }
}
