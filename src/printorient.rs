//! How a model stands on the plate, and what that costs it: GPU-free, nothing in the window.
//!
//! **For FDM:** an overhang is a face leaning out past an angle (45 degrees from upright to begin with) that isn't lying on the bed. `overhang` tints
//! each point by its worst face, from pale orange just past the angle to deep red for a flat ceiling, and joins the faces into patches to step to.
//! `search_orientation` tries turns of the model (the six along its axes, the way it stands, a ring of directions all round and its biggest flat
//! faces laid down), scores each on a sample of its faces by the area that needs support plus the share of that which lands on the model itself
//! (a support that rests on the model leaves marks) and shows the best three, which are then measured on every face.
//!
//! **For resin:** the printer builds layer on layer against the screen, so `layers` slices the model into columns and layers (a ray up each column
//! through the tree in `bvh.rs` says where the solid is) and looks at each layer on its own. An **island** is a piece of a layer that sits on nothing
//! in the layer before: it would be printed in mid-air. A **suction cup** is a hollow that is shut all round and underneath but open on the side that
//! faces the screen, so the screen seals it and the part is pulled on as it peels. Up is the way the model grows, away from the plate, as a slicer
//! shows it. The layers are looked at in parallel, each on its own.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};

use glam::Vec3;
use rayon::prelude::*;

use crate::bvh::Bvh;
use crate::printcheck::Place;
use crate::remesh::{Ctl, Stop};

/// The slots the tint uses for these (see `check_tint` in `clay.wgsl`): 201 to 240 an overhang's heat, then one each for islands and cups.
pub const SLOT_OVER: u8 = 201;
pub const OVER_STEPS: u32 = 40;
pub const SLOT_ISLAND: u8 = 245;
pub const SLOT_CUP: u8 = 246;
/// The bits that say which of them are drawn (the same numbers `check_tint` tests, beside the print check's five).
pub const SHOW_OVERHANG: u32 = 32;
pub const SHOW_ISLANDS: u32 = 64;
pub const SHOW_CUPS: u32 = 128;

/// A colour for the panel's swatches that matches the shader's.
pub fn colour_of(slot: u8) -> [u8; 3] {
    match slot {
        SLOT_ISLAND => [140, 242, 38],
        SLOT_CUP => [255, 89, 153],
        s => {
            let t = (s.saturating_sub(SLOT_OVER)) as f32 / (OVER_STEPS - 1) as f32;
            let mix = |a: f32, b: f32| ((a + (b - a) * t) * 255.0) as u8;
            [mix(1.0, 0.8), mix(0.62, 0.0), mix(0.0, 0.35)]
        }
    }
}

fn live(t: &[u32; 3]) -> bool {
    !crate::mesh::is_blank(*t)
}

/// A face's unit normal and its area (zero for a sliver with no direction).
fn face(pos: &[Vec3], t: &[u32; 3]) -> (Vec3, f32) {
    let [a, b, c] = t.map(|v| pos[v as usize]);
    let n = (b - a).cross(c - a);
    let len = n.length();
    if len < 1e-20 { (Vec3::Y, 0.0) } else { (n / len, len * 0.5) }
}

/// The lowest height of any point a face uses, along `up`.
fn lowest(pos: &[Vec3], tris: &[[u32; 3]], up: Vec3) -> f32 {
    tris.par_iter().filter(|t| live(t)).map(|t| t.iter().map(|&v| pos[v as usize].dot(up)).fold(f32::MAX, f32::min)).reduce(|| f32::MAX, f32::min)
}

// ---------------------------------------------------------------------------------------------------------------------------------------
// Overhangs

pub struct Overhang {
    /// A slot for every point: 0 for none, or 201 to 240 by how far past the angle its worst face leans.
    pub tint: Vec<u8>,
    /// The area of the faces past the angle (not counting those on the bed), and of all of them.
    pub area: f32,
    pub total: f32,
    /// The patches, biggest first (at most 2000), and how many there are in all.
    pub places: Vec<Place>,
    pub patches: usize,
    /// The angle it was made for.
    pub angle: f32,
    pub ms: f32,
}

/// The overhangs of `pos` and `tris` standing with `up` up. A face is an overhang when it faces down and its plane leans more than `angle` degrees
/// from upright; one whose points are all within `bed` of the lowest is on the bed, so isn't. Areas and sizes are in the model's units; `to_mm`
/// makes the words millimetres.
pub fn overhang(pos: &[Vec3], tris: &[[u32; 3]], up: Vec3, angle: f32, bed: f32, to_mm: f32) -> Overhang {
    let started = std::time::Instant::now();
    let up = up.normalize_or_zero();
    let thr = angle.clamp(1.0, 85.0).to_radians();
    let s = thr.sin();
    let low = lowest(pos, tris, up);
    // A heat for each face: 0 none, or a slot.
    let heat: Vec<(u8, f32)> = tris
        .par_iter()
        .map(|t| {
            if !live(t) {
                return (0, 0.0);
            }
            let (n, area) = face(pos, t);
            let d = -n.dot(up);
            if area == 0.0 || d <= s {
                return (0, area);
            }
            let top = t.iter().map(|&v| pos[v as usize].dot(up)).fold(f32::MIN, f32::max);
            if top <= low + bed {
                return (0, area);
            }
            let k = ((d.min(1.0).asin() - thr) / (std::f32::consts::FRAC_PI_2 - thr)).clamp(0.0, 1.0);
            (SLOT_OVER + (k * (OVER_STEPS - 1) as f32).round() as u8, area)
        })
        .collect();
    let total: f32 = heat.par_iter().map(|h| h.1).sum();
    let area: f32 = heat.par_iter().filter(|h| h.0 > 0).map(|h| h.1).sum();
    // A point takes its hottest face.
    let atoms: Vec<AtomicU8> = (0..pos.len()).map(|_| AtomicU8::new(0)).collect();
    tris.par_iter().zip(heat.par_iter()).for_each(|(t, h)| {
        if h.0 > 0 {
            for &v in t {
                atoms[v as usize].fetch_max(h.0, Ordering::Relaxed);
            }
        }
    });
    let tint: Vec<u8> = atoms.into_iter().map(|a| a.into_inner()).collect();
    // Patches: the faces past the angle, joined where they share a point.
    let mut parent: Vec<u32> = (0..pos.len() as u32).collect();
    fn find(p: &mut [u32], mut i: u32) -> u32 {
        while p[i as usize] != i {
            p[i as usize] = p[p[i as usize] as usize];
            i = p[i as usize];
        }
        i
    }
    for (t, h) in tris.iter().zip(&heat) {
        if h.0 > 0 {
            let r = find(&mut parent, t[0]);
            for &v in &t[1..] {
                let q = find(&mut parent, v);
                if q != r {
                    parent[q as usize] = r;
                }
            }
        }
    }
    struct Acc {
        area: f32,
        sum: Vec3,
        lo: Vec3,
        hi: Vec3,
        worst: u8,
    }
    let mut patches: HashMap<u32, Acc> = HashMap::new();
    for (t, h) in tris.iter().zip(&heat) {
        if h.0 > 0 {
            let r = find(&mut parent, t[0]);
            let a = patches.entry(r).or_insert(Acc { area: 0.0, sum: Vec3::ZERO, lo: Vec3::splat(f32::MAX), hi: Vec3::splat(f32::MIN), worst: 0 });
            let c = t.iter().map(|&v| pos[v as usize]).sum::<Vec3>() / 3.0;
            a.area += h.1;
            a.sum += c * h.1;
            a.lo = a.lo.min(c);
            a.hi = a.hi.max(c);
            a.worst = a.worst.max(h.0);
        }
    }
    let n_patches = patches.len();
    let mut list: Vec<Acc> = patches.into_values().collect();
    list.sort_by(|a, b| b.area.total_cmp(&a.area));
    list.truncate(2000);
    let sq = to_mm * to_mm;
    let places = list
        .into_iter()
        .map(|a| {
            let lean = thr.to_degrees() + (a.worst - SLOT_OVER) as f32 / (OVER_STEPS - 1) as f32 * (90.0 - thr.to_degrees());
            Place { at: a.sum / a.area.max(1e-20), size: (a.hi - a.lo).length() * 0.5, what: format!("Overhang of {:.0} mm\u{b2}, leaning out up to {:.0} degrees", a.area * sq, lean) }
        })
        .collect();
    Overhang { tint, area, total, places, patches: n_patches, angle, ms: started.elapsed().as_secs_f32() * 1000.0 }
}

// ---------------------------------------------------------------------------------------------------------------------------------------
// A better way up

#[derive(Clone, Debug)]
pub struct Candidate {
    /// The way up, in the model's own space.
    pub up: Vec3,
    /// What needs support, and how much of that lands on the model, as shares of the whole surface.
    pub over: f32,
    pub contact: f32,
    /// How tall it stands.
    pub height: f32,
    pub score: f32,
    pub how: String,
    pub current: bool,
}

pub struct Search {
    /// The best three, best first, and the way it stands now to compare.
    pub best: Vec<Candidate>,
    pub now: Candidate,
    pub tried: usize,
    pub ms: f32,
}

#[derive(Clone, Copy)]
struct Sample {
    n: Vec3,
    c: Vec3,
    area: f32,
    tri: u32,
}

/// A turn of the model about the way it stands, in words: `from` up to `to` up.
fn describe_turn(from: Vec3, to: Vec3) -> String {
    let a = from.dot(to).clamp(-1.0, 1.0).acos().to_degrees();
    if a < 1.0 {
        "As it stands".to_string()
    } else if a > 179.0 {
        "Upside down".to_string()
    } else {
        format!("Turned {a:.0} degrees")
    }
}

/// The directions to try: the model's axes, how it stands now, a ring of 96 all round, and the biggest flat faces laid down.
fn directions(samples: &[Sample], now: Vec3, total: f32) -> Vec<(Vec3, String)> {
    let mut out: Vec<(Vec3, String)> = vec![(now, "As it stands".to_string())];
    for a in [Vec3::X, Vec3::Y, Vec3::Z] {
        out.push((a, String::new()));
        out.push((-a, String::new()));
    }
    let n = 96;
    for i in 0..n {
        let y = 1.0 - 2.0 * (i as f32 + 0.5) / n as f32;
        let r = (1.0 - y * y).sqrt();
        let phi = i as f32 * 2.399_963;
        out.push((Vec3::new(r * phi.cos(), y, r * phi.sin()), String::new()));
    }
    // Faces with the same normal (to about a degree) are one flat face, if they're any size.
    let mut bins: HashMap<(i16, i16, i16), (f32, Vec3)> = HashMap::new();
    for s in samples {
        let k = ((s.n.x * 28.0).round() as i16, (s.n.y * 28.0).round() as i16, (s.n.z * 28.0).round() as i16);
        let e = bins.entry(k).or_insert((0.0, Vec3::ZERO));
        e.0 += s.area;
        e.1 += s.n * s.area;
    }
    let mut flat: Vec<(f32, Vec3)> = bins.into_values().filter(|b| b.0 > total * 0.012).collect();
    flat.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (_, sum) in flat.into_iter().take(8) {
        // The face goes down, so up is the other way.
        out.push((-sum.normalize_or_zero(), "On a flat face".to_string()));
    }
    out
}

/// The share of the area, and of that the share that lands on the model, for one way up (a sample of faces, `low` the lowest point).
fn judge(samples: &[Sample], up: Vec3, s: f32, low: f32, bed: f32) -> (f32, f32) {
    let (mut over, mut on_bed) = (0.0, 0.0);
    for m in samples {
        let h = m.c.dot(up);
        let d = -m.n.dot(up);
        if d > s && h > low + bed {
            over += m.area;
        } else if d > 0.9 && h <= low + bed * 2.0 {
            on_bed += m.area;
        }
    }
    (over, on_bed)
}

/// Looks for the best ways to stand the model: the best three by what needs support and what that rests on, with how it stands now beside them.
/// `up` is the way it stands (in the model's own space). Takes a few hundred thousand of the faces as a sample to try each turn on, and measures
/// the three it keeps on all of them.
pub fn search_orientation(pos: &[Vec3], tris: &[[u32; 3]], now: Vec3, angle: f32, bed: f32, ctl: &Ctl) -> Result<Search, Stop> {
    let started = std::time::Instant::now();
    let thr = angle.clamp(1.0, 85.0).to_radians();
    let s = thr.sin();
    let now = now.normalize_or_zero();
    let stride = (tris.len() / 200_000).max(1);
    let samples: Vec<Sample> = (0..tris.len() / stride)
        .into_par_iter()
        .filter_map(|i| {
            let tri = (i * stride) as u32;
            let t = &tris[tri as usize];
            if !live(t) {
                return None;
            }
            let (n, area) = face(pos, t);
            (area > 0.0).then(|| Sample { n, c: t.iter().map(|&v| pos[v as usize]).sum::<Vec3>() / 3.0, area: area * stride as f32, tri })
        })
        .collect();
    if samples.is_empty() {
        return Err(Stop::Failed("there is nothing to turn".to_string()));
    }
    let total: f32 = samples.iter().map(|m| m.area).sum();
    // The points the faces use.
    let used: Vec<Vec3> = {
        let mut seen = vec![false; pos.len()];
        for t in tris.iter().filter(|t| live(t)) {
            for &v in t {
                seen[v as usize] = true;
            }
        }
        pos.iter().zip(&seen).filter(|(_, s)| **s).map(|(p, _)| *p).collect()
    };
    let lowest_of = |up: Vec3| used.par_iter().map(|p| p.dot(up)).reduce(|| f32::MAX, f32::min);
    let highest_of = |up: Vec3| used.par_iter().map(|p| p.dot(up)).reduce(|| f32::MIN, f32::max);
    let mut dirs = directions(&samples, now, total);
    // One of each: those a degree or two from one before are the same.
    let mut kept: Vec<(Vec3, String)> = Vec::new();
    for (d, name) in dirs.drain(..) {
        let d = d.normalize_or_zero();
        if d != Vec3::ZERO && !kept.iter().any(|(k, _)| k.dot(d) > 0.9998) {
            kept.push((d, name));
        }
    }
    (ctl.say)(0.1);
    let mut coarse: Vec<(f32, usize)> = kept
        .par_iter()
        .enumerate()
        .map(|(i, (d, _))| {
            let low = lowest_of(*d);
            let (over, _) = judge(&samples, *d, s, low, bed);
            (over, i)
        })
        .collect();
    coarse.sort_by(|a, b| a.0.total_cmp(&b.0));
    if ctl.cancel.load(Ordering::Relaxed) {
        return Err(Stop::Cancelled);
    }
    (ctl.say)(0.4);
    // The best dozen (and how it stands now) are looked at again, with rays down from the faces that need support to see what they land on.
    let mut chosen: Vec<usize> = coarse.iter().take(12).map(|c| c.1).collect();
    if !chosen.contains(&0) {
        chosen.push(0);
    }
    let tree = Bvh::build(pos, tris);
    (ctl.say)(0.6);
    let (lo, hi) = tree.bounds();
    let diag = (hi - lo).length().max(1e-6);
    let measure = |i: usize, rays: usize| -> Candidate {
        let (up, name) = (&kept[i].0, &kept[i].1);
        let low = lowest_of(*up);
        let height = highest_of(*up) - low;
        let (over, on_bed) = judge(&samples, *up, s, low, bed);
        let needing: Vec<&Sample> = samples.iter().filter(|m| -m.n.dot(*up) > s && m.c.dot(*up) > low + bed).collect();
        let take = needing.len().min(rays).max(1);
        let step = (needing.len() as f32 / take as f32).max(1.0);
        let (mut hit, mut seen) = (0.0f32, 0.0f32);
        for k in 0..take.min(needing.len()) {
            let m = needing[(k as f32 * step) as usize];
            seen += m.area;
            if let Some(h) = tree.ray(m.c, -*up, f32::MAX, |t| t == m.tri) {
                // Something is under it, and not the bed: the support would stand on the model.
                if h.t > bed * 0.5 && (m.c - *up * h.t).dot(*up) > low + bed {
                    hit += m.area;
                }
            }
        }
        let contact = if seen > 0.0 { over * hit / seen } else { 0.0 };
        let bed_share = (on_bed / total).min(1.0);
        let score = (over + contact) / total + 0.02 * height / diag + 0.1 * (1.0 - (bed_share * 20.0).min(1.0));
        let how = if name.is_empty() { describe_turn(now, *up) } else if name == "As it stands" { name.clone() } else { format!("{name}, {}", describe_turn(now, *up).to_lowercase()) };
        Candidate { up: *up, over: over / total, contact: contact / total, height, score, how, current: i == 0 }
    };
    let mut scored: Vec<Candidate> = chosen.par_iter().map(|&i| measure(i, 3000)).collect();
    if ctl.cancel.load(Ordering::Relaxed) {
        return Err(Stop::Cancelled);
    }
    (ctl.say)(0.85);
    scored.sort_by(|a, b| a.score.total_cmp(&b.score));
    let mut best: Vec<Candidate> = Vec::new();
    for c in scored.iter().filter(|c| !c.current) {
        // Three that differ: not within fifteen degrees of one already kept.
        if best.len() < 3 && !best.iter().any(|b| b.up.dot(c.up) > 0.966) {
            best.push(c.clone());
        }
    }
    let now_c = scored.iter().find(|c| c.current).cloned().unwrap_or_else(|| measure(0, 3000));
    // The three, and how it stands, on every face.
    let exact = |c: &mut Candidate| {
        let o = overhang(pos, tris, c.up, angle, bed, 1.0);
        let share = o.area / o.total.max(1e-20);
        // The contact share keeps its proportion to what needs support.
        let ratio = if c.over > 0.0 { c.contact / c.over } else { 0.0 };
        c.over = share;
        c.contact = share * ratio;
        c.score = c.over + c.contact + 0.02 * c.height / diag;
    };
    let mut now_c = now_c;
    exact(&mut now_c);
    for c in best.iter_mut() {
        exact(c);
    }
    best.sort_by(|a, b| a.score.total_cmp(&b.score));
    // Only what beats the way it stands is worth showing.
    best.retain(|c| c.score < now_c.score);
    (ctl.say)(1.0);
    Ok(Search { best, now: now_c, tried: kept.len(), ms: started.elapsed().as_secs_f32() * 1000.0 })
}

// ---------------------------------------------------------------------------------------------------------------------------------------
// Islands and suction cups

#[derive(Clone, Debug)]
pub struct LayerOptions {
    pub up: Vec3,
    /// The most columns the grid across the model may have, and layers up it; the pitch and the layer grow to keep to them.
    pub pitch: f32,
    pub layer: f32,
    pub max_columns: usize,
    pub max_layers: usize,
    /// The most columns times layers: a model too big for the layer and the grid asked for is looked at in coarser ones in the same proportion (the memory and the time follow this).
    pub max_cells: usize,
    pub to_mm: f32,
}

#[derive(Clone, Debug)]
pub struct Island {
    pub place: Place,
    /// The size of the piece of that layer, in the model's units squared.
    pub area: f32,
    /// How far above the lowest point of the model it starts.
    pub height: f32,
}

#[derive(Clone, Debug)]
pub struct Cup {
    pub place: Place,
    pub area: f32,
    pub depth: f32,
}

pub struct Layers {
    pub islands: Vec<Island>,
    pub cups: Vec<Cup>,
    /// A slot for every point: the islands' starts and the cups' insides.
    pub tint: Vec<u8>,
    /// What was looked at: the grid's pitch, the layer, and how many columns and layers there were.
    pub pitch: f32,
    pub layer: f32,
    pub columns: usize,
    pub layers: usize,
    pub rays_ms: f32,
    pub layers_ms: f32,
    pub ms: f32,
}

/// How many cells of `cells` (a list of cell numbers) are set in the plane `bits`.
fn count_set(cells: &[u32], bits: &[u64]) -> usize {
    cells.iter().filter(|&&c| bits[(c >> 6) as usize] >> (c & 63) & 1 == 1).count()
}

fn is_set(bits: &[u64], c: usize) -> bool {
    bits[c >> 6] >> (c & 63) & 1 == 1
}

/// The cells of the same kind joined to `start`, four ways, by a walk (`seen` is marked, and one flag per cell says which are the kind).
fn flood(start: u32, w: usize, h: usize, is_kind: &dyn Fn(usize) -> bool, seen: &mut [bool], out: &mut Vec<u32>) {
    let mut stack = vec![start];
    seen[start as usize] = true;
    while let Some(c) = stack.pop() {
        out.push(c);
        let (x, y) = (c as usize % w, c as usize / w);
        let mut push = |n: usize| {
            if !seen[n] && is_kind(n) {
                seen[n] = true;
                stack.push(n as u32);
            }
        };
        if x > 0 {
            push(c as usize - 1);
        }
        if x + 1 < w {
            push(c as usize + 1);
        }
        if y > 0 {
            push(c as usize - w);
        }
        if y + 1 < h {
            push(c as usize + w);
        }
    }
}

/// Looks for islands and suction cups with `up` as the way the model grows. The model has to be closed (a ray's crossings are counted).
pub fn layers(pos: &[Vec3], tris: &[[u32; 3]], o: &LayerOptions, ctl: &Ctl) -> Result<Layers, Stop> {
    let started = std::time::Instant::now();
    let up = o.up.normalize_or_zero();
    if up == Vec3::ZERO {
        return Err(Stop::Failed("there is no way up to look along".to_string()));
    }
    let a_axis = up.any_orthonormal_vector();
    let b_axis = up.cross(a_axis);
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    {
        let mut seen = vec![false; pos.len()];
        for t in tris.iter().filter(|t| live(t)) {
            for &v in t {
                seen[v as usize] = true;
            }
        }
        let (l, h) = pos
            .par_iter()
            .zip(seen.par_iter())
            .filter(|(_, s)| **s)
            .map(|(p, _)| {
                let q = Vec3::new(p.dot(a_axis), p.dot(b_axis), p.dot(up));
                (q, q)
            })
            .reduce(|| (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |x, y| (x.0.min(y.0), x.1.max(y.1)));
        lo = lo.min(l);
        hi = hi.max(h);
    }
    if lo.x > hi.x {
        return Err(Stop::Failed("there is nothing to look at".to_string()));
    }
    let ext = hi - lo;
    let mut pitch = o.pitch.max(1e-6);
    let want = (ext.x / pitch + 3.0) * (ext.y / pitch + 3.0);
    if want > o.max_columns as f32 {
        pitch *= (want / o.max_columns as f32).sqrt() * 1.002;
    }
    let mut layer = o.layer.max(1e-6);
    if ext.z / layer > o.max_layers as f32 {
        layer = ext.z / o.max_layers as f32;
    }
    // Too many cells for the budget: the grid and the layer both grow by the same share, so a thin feature isn't lost sooner in one than the other.
    let cells_at = |pitch: f32, layer: f32| ((ext.x / pitch).ceil() as f64 + 3.0) * ((ext.y / pitch).ceil() as f64 + 3.0) * (ext.z / layer).ceil().max(1.0) as f64;
    let want = cells_at(pitch, layer);
    if want > o.max_cells as f64 {
        let grow = (want / o.max_cells as f64).cbrt() as f32;
        (pitch, layer) = (pitch * grow, layer * grow);
        while cells_at(pitch, layer) > o.max_cells as f64 {
            (pitch, layer) = (pitch * 1.01, layer * 1.01);
        }
    }
    let (w, h) = ((ext.x / pitch).ceil() as usize + 3, (ext.y / pitch).ceil() as usize + 3);
    let nz = ((ext.z / layer).ceil() as usize).max(1);
    let cells = w * h;
    let words = cells.div_ceil(64);
    // The grid starts a cell before the model, so its edge is always clear.
    let (a0, b0) = (lo.x - pitch, lo.y - pitch);
    let tree = Bvh::build(pos, tris);
    (ctl.say)(0.1);
    // A ray up each column, from under the model, and the heights of the surface it crosses.
    let base = lo.z - pitch;
    let far = ext.z + pitch * 4.0;
    // How far past a surface the next ray starts: more than the least a point at this height can move (a float's step is a ten-millionth of the number), or on a fine grid
    // the ray found the same surface again, counted it twice, and a closed model read as open.
    let past = (1e-4 * pitch).max((lo.z.abs() + hi.z.abs() + pitch * 4.0) * 6e-7);
    let hits: Vec<Vec<f32>> = (0..cells)
        .into_par_iter()
        .map(|c| {
            let (i, j) = (c % w, c / w);
            let a = a0 + (i as f32 + 0.5 + 0.0137) * pitch;
            let b = b0 + (j as f32 + 0.5 + 0.0291) * pitch;
            let mut origin = a_axis * a + b_axis * b + up * base;
            let mut out = Vec::new();
            while let Some(hit) = tree.ray(origin, up, far, |_| false) {
                let z = base + (origin.dot(up) - base) + hit.t;
                out.push(z);
                origin += up * (hit.t + past);
                if out.len() > 10_000 {
                    break;
                }
            }
            out
        })
        .collect();
    if ctl.cancel.load(Ordering::Relaxed) {
        return Err(Stop::Cancelled);
    }
    // A closed model's rays cross an even number of times.
    let used = hits.iter().filter(|h| !h.is_empty()).count();
    let odd = hits.iter().filter(|h| h.len() % 2 == 1).count();
    if used == 0 || odd * 50 > used {
        return Err(Stop::Failed(format!("the model has to be closed to be looked at this way, and {odd} of {used} columns of it aren't (the print check lists the holes)")));
    }
    let rays_ms = started.elapsed().as_secs_f32() * 1000.0;
    (ctl.say)(0.35);
    // For each layer, which cells are solid and which are void open to the outside of the layer.
    let z_of = |k: usize| lo.z + (k as f32 + 0.5) * layer;
    let solids: Vec<Vec<u64>> = (0..nz)
        .into_par_iter()
        .map(|k| {
            let z = z_of(k);
            let mut solid = vec![0u64; words];
            for (c, hs) in hits.iter().enumerate() {
                if !hs.is_empty() && hs.partition_point(|&x| x < z) % 2 == 1 {
                    solid[c >> 6] |= 1 << (c & 63);
                }
            }
            solid
        })
        .collect();
    // A layer that is the one below it (a wall going straight up) has the same void open to the outside, so that is worked out once for the run of them.
    let same: Vec<bool> = (0..nz).map(|k| k > 0 && solids[k] == solids[k - 1]).collect();
    let mut rep: Vec<usize> = (0..nz).collect();
    for k in 1..nz {
        if same[k] {
            rep[k] = rep[k - 1];
        }
    }
    let firsts: Vec<usize> = (0..nz).filter(|&k| rep[k] == k).collect();
    let opened: Vec<Vec<u64>> = firsts
        .par_iter()
        .map(|&k| {
            let solid = &solids[k];
            // The void joined to the edge of the grid.
            let mut open = vec![0u64; words];
            let mut seen = vec![false; cells];
            let mut stack: Vec<u32> = Vec::new();
            for c in (0..w).chain((cells - w)..cells).chain((0..h).map(|j| j * w)).chain((0..h).map(|j| j * w + w - 1)) {
                if !seen[c] && !is_set(solid, c) {
                    seen[c] = true;
                    stack.push(c as u32);
                }
            }
            while let Some(c) = stack.pop() {
                open[(c >> 6) as usize] |= 1 << (c & 63);
                let (x, y) = (c as usize % w, c as usize / w);
                let mut push = |n: usize| {
                    if !seen[n] && !is_set(solid, n) {
                        seen[n] = true;
                        stack.push(n as u32);
                    }
                };
                if x > 0 {
                    push(c as usize - 1);
                }
                if x + 1 < w {
                    push(c as usize + 1);
                }
                if y > 0 {
                    push(c as usize - w);
                }
                if y + 1 < h {
                    push(c as usize + w);
                }
            }
            open
        })
        .collect();
    let mut slot_of = vec![0usize; nz];
    for (i, &k) in firsts.iter().enumerate() {
        slot_of[k] = i;
    }
    let open_at = |k: usize| -> &Vec<u64> { &opened[slot_of[rep[k]]] };
    if ctl.cancel.load(Ordering::Relaxed) {
        return Err(Stop::Cancelled);
    }
    (ctl.say)(0.65);
    let all_open: Vec<u64> = vec![!0u64; words];
    let none: Vec<u64> = vec![0u64; words];
    let to_point = |ci: f32, cj: f32, z: f32| a_axis * (a0 + ci * pitch) + b_axis * (b0 + cj * pitch) + up * z;
    let sq = o.to_mm * o.to_mm;
    // Each layer on its own: its islands, and its holes that are open on top.
    struct Found {
        islands: Vec<(usize, Vec<u32>)>,
        cups: Vec<(usize, usize, Vec<u32>)>,
    }
    let found: Vec<Found> = (0..nz)
        .into_par_iter()
        .map(|k| {
            let (solid, open) = (&solids[k], open_at(k));
            let mut islands = Vec::new();
            let mut cups = Vec::new();
            // Nothing new stands in a layer that is the one below it, and nothing opens above a void whose layer above is the same as it.
            let (look_islands, look_cups) = (!same[k], k + 1 >= nz || !same[k + 1]);
            if !look_islands && !look_cups {
                return Found { islands, cups };
            }
            let mut seen = vec![false; cells];
            let below: &[u64] = if k > 0 { &solids[k - 1] } else { &none };
            let mut comp: Vec<u32> = Vec::new();
            for c in 0..if look_islands { cells } else { 0 } {
                if seen[c] || !is_set(solid, c) {
                    continue;
                }
                comp.clear();
                flood(c as u32, w, h, &|n| is_set(solid, n), &mut seen, &mut comp);
                // The bed holds the first layer; any other piece that sits on nothing is in mid-air.
                if k > 0 && comp.len() >= 2 && count_set(&comp, below) == 0 {
                    islands.push((k, comp.clone()));
                }
            }
            let above: &[u64] = if k + 1 < nz { open_at(k + 1) } else { &all_open };
            let mut seen = vec![false; cells];
            for c in 0..if look_cups { cells } else { 0 } {
                if seen[c] || is_set(solid, c) || is_set(open, c) {
                    continue;
                }
                comp.clear();
                flood(c as u32, w, h, &|n| !is_set(solid, n) && !is_set(open, n), &mut seen, &mut comp);
                if comp.len() < 4 || count_set(&comp, above) * 2 < comp.len() {
                    continue;
                }
                // Open on top. Down through the layers: a floor closes it, and open void means air gets in underneath.
                let mut floor = None;
                for j in (0..k).rev() {
                    let n = comp.len();
                    if count_set(&comp, &solids[j]) * 2 > n {
                        floor = Some(j);
                        break;
                    }
                    if count_set(&comp, open_at(j)) * 2 > n {
                        break;
                    }
                }
                if let Some(j) = floor.filter(|&j| k - j >= 2) {
                    cups.push((k, j, comp.clone()));
                }
            }
            Found { islands, cups }
        })
        .collect();
    let layers_ms = started.elapsed().as_secs_f32() * 1000.0 - rays_ms;
    (ctl.say)(0.85);
    let mut islands: Vec<Island> = Vec::new();
    let mut cups: Vec<Cup> = Vec::new();
    // For the tint: the cells each covers, and between which heights, by column.
    let mut column: HashMap<u32, Vec<(f32, f32, u8)>> = HashMap::new();
    for f in &found {
        for (k, comp) in &f.islands {
            let area = comp.len() as f32 * pitch * pitch;
            let ci = comp.iter().map(|&n| (n as usize % w) as f32 + 0.5).sum::<f32>() / comp.len() as f32;
            let cj = comp.iter().map(|&n| (n as usize / w) as f32 + 0.5).sum::<f32>() / comp.len() as f32;
            let z0 = lo.z + *k as f32 * layer;
            let height = z0 - lo.z;
            let size = (area / std::f32::consts::PI).sqrt() + pitch;
            islands.push(Island { place: Place { at: to_point(ci, cj, z0), size, what: format!("Island of {:.1} mm\u{b2} starting {:.1} mm up, on nothing", area * sq, height * o.to_mm) }, area, height });
            for &n in comp.iter().take(4000) {
                column.entry(n).or_default().push((z0 - layer, z0 + layer * 2.0 + pitch, SLOT_ISLAND));
            }
        }
        for (k, j, comp) in &f.cups {
            let area = comp.len() as f32 * pitch * pitch;
            let ci = comp.iter().map(|&n| (n as usize % w) as f32 + 0.5).sum::<f32>() / comp.len() as f32;
            let cj = comp.iter().map(|&n| (n as usize / w) as f32 + 0.5).sum::<f32>() / comp.len() as f32;
            let (zf, zt) = (lo.z + (*j + 1) as f32 * layer, lo.z + (*k + 1) as f32 * layer);
            let depth = zt - zf;
            let size = (area / std::f32::consts::PI).sqrt() + pitch;
            cups.push(Cup { place: Place { at: to_point(ci, cj, (zf + zt) * 0.5), size, what: format!("Suction cup {:.1} mm across and {:.1} mm deep, open towards the screen", (area / std::f32::consts::PI).sqrt() * 2.0 * o.to_mm, depth * o.to_mm) }, area, depth });
            // The cells and the ring round them (the wall of the cup is just outside).
            for &n in comp.iter().take(20_000) {
                let (x, y) = (n as usize % w, n as usize / w);
                for (dx, dy) in [(0i32, 0i32), (1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                    if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                        column.entry((ny as usize * w + nx as usize) as u32).or_default().push((zf - layer, zt + layer, SLOT_CUP));
                    }
                }
            }
        }
    }
    islands.sort_by(|a, b| b.area.total_cmp(&a.area));
    cups.sort_by(|a, b| b.area.total_cmp(&a.area));
    islands.truncate(4000);
    cups.truncate(4000);
    let tint: Vec<u8> = if column.is_empty() {
        vec![0; pos.len()]
    } else {
        pos.par_iter()
            .map(|p| {
                let (a, b, z) = (p.dot(a_axis), p.dot(b_axis), p.dot(up));
                let (i, j) = (((a - a0) / pitch).floor(), ((b - b0) / pitch).floor());
                if i < 0.0 || j < 0.0 || i as usize >= w || j as usize >= h {
                    return 0;
                }
                column.get(&((j as usize * w + i as usize) as u32)).and_then(|v| v.iter().filter(|r| z >= r.0 && z <= r.1).map(|r| r.2).max()).unwrap_or(0)
            })
            .collect()
    };
    (ctl.say)(1.0);
    Ok(Layers { islands, cups, tint, pitch, layer, columns: cells, layers: nz, rays_ms, layers_ms, ms: started.elapsed().as_secs_f32() * 1000.0 })
}

// ---------------------------------------------------------------------------------------------------------------------------------------
// Tests

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::cutparts::Part;
    use std::sync::atomic::AtomicBool;

    pub fn cuboid(lo: Vec3, hi: Vec3) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let pos: Vec<Vec3> = (0..8).map(|i| Vec3::new(if i & 1 == 0 { lo.x } else { hi.x }, if i & 2 == 0 { lo.y } else { hi.y }, if i & 4 == 0 { lo.z } else { hi.z })).collect();
        let q = |a: u32, b: u32, c: u32, d: u32| [[a, b, c], [a, c, d]];
        // Outward faces.
        let mut t = Vec::new();
        for f in [q(0, 4, 6, 2), q(1, 3, 7, 5), q(0, 1, 5, 4), q(2, 6, 7, 3), q(0, 2, 3, 1), q(4, 5, 7, 6)] {
            t.extend(f);
        }
        (pos, t)
    }

    pub fn ctl_run<T>(f: impl FnOnce(&Ctl) -> T) -> T {
        let cancel = AtomicBool::new(false);
        f(&Ctl { say: &|_| {}, cancel: &cancel })
    }

    /// The shipped male figure, 300 mm tall, cut into smaller triangles until there are about `want`.
    pub fn figure(want: usize) -> Part {
        let (_, bytes) = crate::starters::ASSETS.iter().find(|(n, _)| *n == "male").unwrap();
        let f = crate::starterfile::decode(bytes).unwrap();
        let (mut pos, mut tris) = (f.pos, f.tris);
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for p in &pos {
            lo = lo.min(*p);
            hi = hi.max(*p);
        }
        let k = 300.0 / (hi.y - lo.y);
        for p in pos.iter_mut() {
            *p = (*p - Vec3::new((lo.x + hi.x) * 0.5, lo.y, (lo.z + hi.z) * 0.5)) * k;
        }
        while tris.len() * 4 <= want * 5 / 4 && tris.len() < want {
            let mut mid: HashMap<(u32, u32), u32> = HashMap::new();
            let mut out: Vec<[u32; 3]> = Vec::with_capacity(tris.len() * 4);
            for &[a, b, c] in tris.iter() {
                let mut m = |u: u32, v: u32, pos: &mut Vec<Vec3>| {
                    *mid.entry((u.min(v), u.max(v))).or_insert_with(|| {
                        pos.push((pos[u as usize] + pos[v as usize]) * 0.5);
                        pos.len() as u32 - 1
                    })
                };
                let (ab, bc, ca) = (m(a, b, &mut pos), m(b, c, &mut pos), m(c, a, &mut pos));
                out.extend([[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]]);
            }
            tris = out;
        }
        Part { pos, tris, ..Part::default() }
    }

    fn join(a: (Vec<Vec3>, Vec<[u32; 3]>), b: (Vec<Vec3>, Vec<[u32; 3]>)) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let (mut pos, mut tris) = a;
        let base = pos.len() as u32;
        pos.extend(b.0);
        tris.extend(b.1.iter().map(|t| t.map(|v| v + base)));
        (pos, tris)
    }

    #[test]
    fn a_ceiling_is_an_overhang_and_a_floor_on_the_bed_and_a_wall_are_not() {
        let (pos, tris) = cuboid(Vec3::ZERO, Vec3::splat(10.0));
        // A box standing on its bottom: its underside is on the bed, its sides are upright.
        let o = overhang(&pos, &tris, Vec3::Y, 45.0, 0.1, 1.0);
        assert_eq!(o.area, 0.0, "nothing hangs");
        assert_eq!(o.patches, 0);
        // A box lifted on a smaller one has a ceiling of its own.
        let (p2, t2) = join(cuboid(Vec3::new(3.0, 0.0, 3.0), Vec3::new(7.0, 5.0, 7.0)), cuboid(Vec3::new(0.0, 5.0, 0.0), Vec3::new(10.0, 10.0, 10.0)));
        let o = overhang(&p2, &t2, Vec3::Y, 45.0, 0.1, 1.0);
        // The top box's underside, less the 4 x 4 the stem holds up (both boxes overlap, so it is the whole 10 x 10 face).
        assert!((o.area - 100.0).abs() < 0.01, "{}", o.area);
        assert_eq!(o.patches, 1);
        assert!(o.tint.iter().any(|&s| s == SLOT_OVER + OVER_STEPS as u8 - 1), "a flat ceiling is the hottest");
        // Turned over, the stem's top and the box's now-flat face are the ones on the bed and in the air.
        let o2 = overhang(&p2, &t2, -Vec3::Y, 45.0, 0.1, 1.0);
        assert!(o2.area > 0.0 && o2.area < 120.0);
    }

    #[test]
    fn the_angle_decides_which_slopes_are_overhangs() {
        // A wedge: a slab with its underside a ramp 30 degrees off horizontal, so 60 from upright.
        let (pos, tris) = {
            let h = 10.0 * 30f32.to_radians().tan();
            let pos = vec![Vec3::new(0.0, 5.0, 0.0), Vec3::new(10.0, 5.0 + h, 0.0), Vec3::new(10.0, 5.0 + h, 10.0), Vec3::new(0.0, 5.0, 10.0), Vec3::new(0.0, 20.0, 0.0), Vec3::new(10.0, 20.0, 0.0), Vec3::new(10.0, 20.0, 10.0), Vec3::new(0.0, 20.0, 10.0)];
            (pos, vec![[0, 1, 2], [0, 2, 3]])
        };
        // The one face leans 60 degrees from upright: past 45, not past 70.
        assert!(overhang(&pos, &tris, Vec3::Y, 45.0, 0.0, 1.0).area > 0.0);
        assert_eq!(overhang(&pos, &tris, Vec3::Y, 70.0, 0.0, 1.0).area, 0.0);
    }

    #[test]
    fn the_search_stands_a_t_on_its_feet_and_keeps_three_different_ways() {
        // A T: a bar across the top of a post. On its feet the bar's underside hangs; upside down, only the post's end and bar face the bed.
        let (pos, tris) = join(cuboid(Vec3::new(8.0, 0.0, 0.0), Vec3::new(12.0, 20.0, 10.0)), cuboid(Vec3::new(0.0, 20.0, 0.0), Vec3::new(20.0, 26.0, 10.0)));
        let s = ctl_run(|c| search_orientation(&pos, &tris, Vec3::Y, 45.0, 0.1, c)).unwrap();
        assert!(s.now.over > 0.1, "standing as it is, the bar hangs: {}", s.now.over);
        assert!(!s.best.is_empty() && s.best.len() <= 3);
        assert!(s.best[0].score < s.now.score, "something beats it: {} against {}", s.best[0].score, s.now.score);
        assert!(s.best[0].over < s.now.over);
        for i in 0..s.best.len() {
            for j in i + 1..s.best.len() {
                assert!(s.best[i].up.dot(s.best[j].up) < 0.97, "three that differ");
            }
        }
    }

    #[test]
    fn a_floating_block_is_an_island_and_a_block_on_the_bed_is_not() {
        // A tall post, and a block hanging in mid-air beside it (not touching).
        let (pos, tris) = join(cuboid(Vec3::ZERO, Vec3::new(10.0, 30.0, 10.0)), cuboid(Vec3::new(20.0, 15.0, 0.0), Vec3::new(30.0, 25.0, 10.0)));
        let o = LayerOptions { up: Vec3::Y, pitch: 0.5, layer: 0.5, max_columns: 40_000, max_layers: 400, max_cells: usize::MAX, to_mm: 1.0 };
        let l = ctl_run(|c| layers(&pos, &tris, &o, c)).unwrap();
        assert_eq!(l.islands.len(), 1, "{:?}", l.islands.iter().map(|i| &i.place.what).collect::<Vec<_>>());
        assert!((l.islands[0].height - 15.0).abs() < 1.0, "{}", l.islands[0].height);
        assert!((l.islands[0].area - 100.0).abs() < 15.0, "{}", l.islands[0].area);
        assert!(l.cups.is_empty());
        assert!(l.tint.iter().any(|&s| s == SLOT_ISLAND));
        // Joined by a bridge it stands on nothing still at its first layer, so it is the same island; on the bed it isn't one.
        let (p2, t2) = cuboid(Vec3::ZERO, Vec3::new(10.0, 30.0, 10.0));
        assert!(ctl_run(|c| layers(&p2, &t2, &o, c)).unwrap().islands.is_empty());
    }

    #[test]
    fn a_thin_floating_slab_is_found_in_layers_as_thin_as_it_and_a_big_model_gets_coarser_ones_in_proportion() {
        // A post and a slab 0.3 thick hanging beside it: thinner than a 0.5 layer can be sure of, plain to a 0.1 one.
        let (pos, tris) = join(cuboid(Vec3::ZERO, Vec3::new(10.0, 30.0, 10.0)), cuboid(Vec3::new(20.0, 15.0, 0.0), Vec3::new(30.0, 15.3, 10.0)));
        let fine = LayerOptions { up: Vec3::Y, pitch: 0.4, layer: 0.1, max_columns: 400_000, max_layers: 4000, max_cells: usize::MAX, to_mm: 1.0 };
        let l = ctl_run(|c| layers(&pos, &tris, &fine, c)).unwrap();
        assert_eq!(l.islands.len(), 1, "the slab is an island: {:?}", l.islands.iter().map(|i| &i.place.what).collect::<Vec<_>>());
        assert!((l.layer - 0.1).abs() < 1e-4 && (l.pitch - 0.4).abs() < 1e-4, "{} {}", l.layer, l.pitch);
        let capped = LayerOptions { max_cells: 200_000, ..fine };
        let c = ctl_run(|c| layers(&pos, &tris, &capped, c)).unwrap();
        assert!(c.columns * c.layers <= 200_000, "{} x {}", c.columns, c.layers);
        assert!(c.layer > 0.1 && c.pitch > 0.4 && (c.layer / 0.1 - c.pitch / 0.4).abs() < 0.05, "both grow by the same share: {} {}", c.layer, c.pitch);
    }

    /// A box with a round-sided pocket cut in the top: a cup open towards the screen. Made as a box and an inner box with its faces turned in.
    fn pocket(open_top: bool) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let (mut pos, mut tris) = cuboid(Vec3::ZERO, Vec3::new(30.0, 20.0, 30.0));
        let top = if open_top { 20.0 } else { 14.0 };
        let (p2, t2) = cuboid(Vec3::new(8.0, 6.0, 8.0), Vec3::new(22.0, top, 22.0));
        let base = pos.len() as u32;
        pos.extend(p2);
        tris.extend(t2.iter().map(|t| [t[0] + base, t[2] + base, t[1] + base]));
        (pos, tris)
    }

    #[test]
    fn a_pocket_open_towards_the_screen_is_a_cup_and_a_shut_one_is_not() {
        let o = LayerOptions { up: Vec3::Y, pitch: 0.5, layer: 0.5, max_columns: 40_000, max_layers: 400, max_cells: usize::MAX, to_mm: 1.0 };
        // The outer box's top is a face; an open pocket needs its top cut away, which this shape does by the inner box reaching it (a thin lid of zero thickness).
        let (pos, tris) = pocket(false);
        let l = ctl_run(|c| layers(&pos, &tris, &o, c)).unwrap();
        assert!(l.cups.is_empty(), "a shut pocket has a lid: {:?}", l.cups.iter().map(|c| &c.place.what).collect::<Vec<_>>());
        // The same pocket seen from the other side up: its open end is now where the lid was, which is still shut. Open it properly by making a cup shape.
        let (pos, tris) = cup_shape();
        let l = ctl_run(|c| layers(&pos, &tris, &o, c)).unwrap();
        assert_eq!(l.cups.len(), 1, "{:?}", l.cups.iter().map(|c| &c.place.what).collect::<Vec<_>>());
        assert!(l.cups[0].depth > 8.0 && l.cups[0].depth < 16.0, "{}", l.cups[0].depth);
        assert!(l.tint.iter().any(|&s| s == SLOT_CUP));
        // The same cup upside down (turned to grow from its rim) has a lid over the hollow now at the bottom: no cup, and no island.
        let flipped = ctl_run(|c| layers(&pos, &tris, &LayerOptions { up: -Vec3::Y, ..o.clone() }, c)).unwrap();
        assert!(flipped.cups.is_empty());
    }

    /// A box with a square tube hollowed from the top, closed beneath: a mug.
    fn cup_shape() -> (Vec<Vec3>, Vec<[u32; 3]>) {
        // Five faces of the outer box (no top), joined by an inner box (no top), with the rim as a ring of four faces between them.
        let (o_lo, o_hi) = (Vec3::ZERO, Vec3::new(30.0, 20.0, 30.0));
        let (i_lo, i_hi) = (Vec3::new(8.0, 6.0, 8.0), Vec3::new(22.0, 20.0, 22.0));
        let mut pos = Vec::new();
        let mut tris: Vec<[u32; 3]> = Vec::new();
        let (op, ot) = cuboid(o_lo, o_hi);
        let (ip, it) = cuboid(i_lo, i_hi);
        // Drop the top faces of both (those whose points are all at the top height) and rebuild the rim from the points.
        let is_top = |p: &[Vec3], t: &[u32; 3], y: f32| t.iter().all(|&v| (p[v as usize].y - y).abs() < 1e-4);
        pos.extend(op.iter().copied());
        tris.extend(ot.iter().filter(|t| !is_top(&op, t, 20.0)).copied());
        let base = pos.len() as u32;
        pos.extend(ip.iter().copied());
        tris.extend(it.iter().filter(|t| !is_top(&ip, t, 20.0)).map(|t| [t[0] + base, t[2] + base, t[1] + base]));
        // The rim: the four top edges of the outer box to the four of the inner, as quads facing up. Corners by index: x bit 1, y bit 2, z bit 4.
        let corner = |x: bool, z: bool| (x as u32) + 2 + (z as u32) * 4;
        let ring = [(false, false), (true, false), (true, true), (false, true)];
        for k in 0..4 {
            let (a, b) = (ring[k], ring[(k + 1) % 4]);
            let (oa, ob) = (corner(a.0, a.1), corner(b.0, b.1));
            let (ia, ib) = (corner(a.0, a.1) + base, corner(b.0, b.1) + base);
            tris.push([oa, ia, ib]);
            tris.push([oa, ib, ob]);
        }
        // Make every face agree about which way is out: the rim's winding is tried both ways and the one that closes the surface is kept.
        for flip in [false, true] {
            let mut t2 = tris.clone();
            if flip {
                let n = t2.len();
                for t in &mut t2[n - 8..] {
                    t.swap(1, 2);
                }
            }
            let mut edges: HashMap<(u32, u32), i32> = HashMap::new();
            for t in &t2 {
                for e in 0..3 {
                    let (a, b) = (t[e], t[(e + 1) % 3]);
                    *edges.entry((a.min(b), a.max(b))).or_insert(0) += if a < b { 1 } else { -1 };
                }
            }
            if edges.values().all(|&v| v == 0) {
                return (pos, t2);
            }
        }
        (pos, tris)
    }

    /// `cargo test --release orient_timing -- --ignored --nocapture`: the shipped figure at 300 mm and 5.2 million triangles: the overhang tint, the
    /// search for a better way up, the islands and cups, each timed.
    #[test]
    #[ignore]
    fn orient_timing() {
        let want: usize = std::env::var("BARRO_FIT_TRIS").ok().and_then(|v| v.parse().ok()).unwrap_or(5_200_000);
        let f = figure(want);
        println!("figure: {} triangles", crate::io::group_digits(f.tris.len()));
        for _ in 0..2 {
            let o = overhang(&f.pos, &f.tris, Vec3::Y, 45.0, 0.25, 1.0);
            println!("overhang tint: {:.0} ms ({} patches, {:.1}% of the surface past 45)", o.ms, o.patches, o.area / o.total * 100.0);
        }
        let t = std::time::Instant::now();
        let s = ctl_run(|c| search_orientation(&f.pos, &f.tris, Vec3::Y, 45.0, 0.25, c)).unwrap();
        println!("orientation search: {:.0} ms, {} tried; now {:.1}% over, {:.1}% on the model", t.elapsed().as_secs_f32() * 1000.0, s.tried, s.now.over * 100.0, s.now.contact * 100.0);
        for c in &s.best {
            println!("  {}: {:.1}% over, {:.1}% on the model, {:.0} tall", c.how, c.over * 100.0, c.contact * 100.0, c.height);
        }
        // The old grain (0.5 mm grid, 0.25 mm layers), then a resin printer's: 0.05 mm layers on a grid a quarter as fine as a layer is thick, as far as the budget allows.
        for (pitch, layer) in [(0.5, 0.25), (0.2, 0.05)] {
            let o = LayerOptions { up: Vec3::Y, pitch, layer, max_columns: 1_000_000, max_layers: 6000, max_cells: 1_200_000_000, to_mm: 1.0 };
            let t = std::time::Instant::now();
            match ctl_run(|c| layers(&f.pos, &f.tris, &o, c)) {
                Ok(l) => println!("islands and cups, asked for {layer} mm layers on a {pitch} mm grid: {:.0} ms (rays {:.0}, layers {:.0}) on {} x {} columns and layers at {:.2} pitch and {:.3} layer: {} islands, {} cups", t.elapsed().as_secs_f32() * 1000.0, l.rays_ms, l.layers_ms, crate::io::group_digits(l.columns), l.layers, l.pitch, l.layer, l.islands.len(), l.cups.len()),
                Err(e) => println!("layers: {e:?}"),
            }
        }
    }
}
