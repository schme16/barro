//! Ready for the plate: GPU-free, nothing in the window.
//!
//! Each part of a kit is laid on a flat face (its cut face if it has one that can rest on the bed, else its largest flat face that can, else the
//! way that leaves most of it on the bed, or a face you picked), turned about the vertical to the least area the shape has on the plate, and the
//! rectangles are packed onto build plates side by side with spacing between them (max-rects, best short side fit, each part allowed a quarter turn).
//! What doesn't fit goes on another plate. A part that can't fit even an empty plate gets a plate of its own and is flagged.
//!
//! A face **rests** when no point of the part is lower than the face's plane, give or take a little (the bed's tolerance): a cut face with pegs
//! standing out of it doesn't, because the pegs would hold it off the plate.

use std::collections::HashMap;
use std::sync::atomic::Ordering;

use glam::{Affine3A, Quat, Vec2, Vec3};
use rayon::prelude::*;

use crate::remesh::{Ctl, Stop};

/// One part as the layout sees it: its points in its own space and the placement it has in the scene (only its scale is kept).
pub struct Item<'a> {
    pub name: String,
    pub pos: &'a [Vec3],
    pub tris: &'a [[u32; 3]],
    pub sets: &'a [u16],
    pub transform: Affine3A,
    /// A face you picked: the way it faces, in the part's own space. It goes down, whether it rests or not.
    pub pick: Option<Vec3>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rule {
    /// The cut face if the part has one that rests, else its largest that does.
    CutFace,
    Largest,
}

#[derive(Clone, Debug)]
pub struct Options {
    /// The plate's width and depth, in the scene's units.
    pub plate: [f32; 2],
    /// Between parts, and between a part and the plate's edge, in the scene's units.
    pub spacing: f32,
    pub margin: f32,
    /// How near the lowest point a face's plane has to be for it to rest, in the scene's units.
    pub bed: f32,
    pub rule: Rule,
}

#[derive(Clone, Debug)]
pub struct Placed {
    /// Where the part stands in the scene: the placement to give it.
    pub transform: Affine3A,
    pub plate: usize,
    /// What it lies on, in words.
    pub how: String,
    /// How big its footprint is on the plate, and whether it fits a plate at all.
    pub footprint: Vec2,
    pub fits: bool,
}

pub struct Layout {
    pub items: Vec<Placed>,
    pub plates: usize,
    /// The share of each plate its parts' footprints take.
    pub used: Vec<f32>,
    pub ms: f32,
}

/// A flat face: faces that share a normal (to about a degree) and a plane.
#[derive(Clone, Debug)]
pub struct Flat {
    /// The way it faces (out of the part).
    pub normal: Vec3,
    /// Where its plane is along that normal.
    pub offset: f32,
    pub area: f32,
    /// A face set that is this face and nothing else: how a cut shows.
    pub cut: bool,
}

/// The flat faces of a part, the biggest first (only those with at least 0.4 per cent of the area, and the first sixteen).
pub fn flat_faces(pos: &[Vec3], tris: &[[u32; 3]], sets: &[u16], tol: f32) -> Vec<Flat> {
    let per: Vec<(u64, Vec3, f32, Vec3)> = tris
        .par_iter()
        .map(|t| {
            if crate::mesh::is_blank(*t) {
                return (u64::MAX, Vec3::ZERO, 0.0, Vec3::ZERO);
            }
            let [a, b, c] = t.map(|v| pos[v as usize]);
            let n = (b - a).cross(c - a);
            let len = n.length();
            if len < 1e-20 {
                return (u64::MAX, Vec3::ZERO, 0.0, Vec3::ZERO);
            }
            let n = n / len;
            let q = |x: f32| ((x * 40.0).round() as i64 + 64) as u64;
            ((q(n.x) << 16) | (q(n.y) << 8) | q(n.z), n, len * 0.5, (a + b + c) / 3.0)
        })
        .collect();
    let total: f32 = per.par_iter().map(|p| p.2).sum();
    let mut order: Vec<u32> = (0..tris.len() as u32).filter(|&i| per[i as usize].0 != u64::MAX).collect();
    order.par_sort_unstable_by_key(|&i| per[i as usize].0);
    let has_sets = sets.len() == tris.len();
    let mut set_area: HashMap<u16, f32> = HashMap::new();
    if has_sets {
        for (i, p) in per.iter().enumerate() {
            if p.0 != u64::MAX && sets[i] != 0 {
                *set_area.entry(sets[i]).or_default() += p.2;
            }
        }
    }
    let mut out: Vec<Flat> = Vec::new();
    let mut i = 0;
    while i < order.len() {
        let key = per[order[i] as usize].0;
        let mut j = i;
        while j < order.len() && per[order[j] as usize].0 == key {
            j += 1;
        }
        let group = &order[i..j];
        i = j;
        let area: f32 = group.iter().map(|&t| per[t as usize].2).sum();
        if area < total * 0.004 {
            continue;
        }
        let normal = group.iter().map(|&t| per[t as usize].1 * per[t as usize].2).sum::<Vec3>().normalize_or_zero();
        let mut by_plane: Vec<(f32, u32)> = group.iter().map(|&t| (per[t as usize].3.dot(normal), t)).collect();
        by_plane.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut k = 0;
        while k < by_plane.len() {
            let mut e = k + 1;
            while e < by_plane.len() && by_plane[e].0 - by_plane[e - 1].0 <= tol {
                e += 1;
            }
            let run = &by_plane[k..e];
            k = e;
            let a: f32 = run.iter().map(|r| per[r.1 as usize].2).sum();
            if a < total * 0.004 {
                continue;
            }
            let offset = run.iter().map(|r| r.0 * per[r.1 as usize].2).sum::<f32>() / a;
            let cut = has_sets && {
                let mut by_set: HashMap<u16, f32> = HashMap::new();
                for r in run {
                    *by_set.entry(sets[r.1 as usize]).or_default() += per[r.1 as usize].2;
                }
                by_set.iter().any(|(s, sa)| *s != 0 && *sa >= a * 0.9 && set_area[s] <= a * 1.1)
            };
            out.push(Flat { normal, offset, area: a, cut });
        }
    }
    out.sort_by(|a, b| b.area.total_cmp(&a.area));
    out.truncate(16);
    out
}

/// The lowest point along `up`, and how much area faces down and lies on it (within `tol`).
fn on_bed(pos: &[Vec3], tris: &[[u32; 3]], up: Vec3, tol: f32) -> (f32, f32) {
    let low = tris.par_iter().filter(|t| !crate::mesh::is_blank(**t)).map(|t| t.iter().map(|&v| pos[v as usize].dot(up)).fold(f32::MAX, f32::min)).reduce(|| f32::MAX, f32::min);
    let area: f32 = tris
        .par_iter()
        .filter(|t| !crate::mesh::is_blank(**t))
        .map(|t| {
            let [a, b, c] = t.map(|v| pos[v as usize]);
            let n = (b - a).cross(c - a);
            let len = n.length();
            if len > 1e-20 && -n.dot(up) / len > 0.97 && [a, b, c].iter().all(|p| p.dot(up) <= low + tol) { len * 0.5 } else { 0.0 }
        })
        .sum();
    (low, area)
}

/// The way each part goes down, in its own space, and what to say of it.
fn choose_down(it: &Item, o: &Options) -> (Vec3, String, f32) {
    if let Some(n) = it.pick.and_then(|n| n.try_normalize()) {
        let (_, area) = on_bed(it.pos, it.tris, -n, o.bed);
        return (n, "On the face you picked".to_string(), area);
    }
    let flats = flat_faces(it.pos, it.tris, it.sets, o.bed);
    let rests = |f: &Flat| -> Option<f32> {
        let up = -f.normal;
        let (low, area) = on_bed(it.pos, it.tris, up, o.bed);
        // The plane is at height -offset; it rests if nothing is lower.
        (-f.offset <= low + o.bed && area > f.area * 0.5).then_some(area)
    };
    let mut order: Vec<&Flat> = flats.iter().collect();
    if o.rule == Rule::CutFace {
        order.sort_by_key(|f| !f.cut);
    }
    let with_cut = o.rule == Rule::CutFace;
    for f in &order {
        if with_cut && !f.cut && flats.iter().any(|g| g.cut) {
            // The cut faces were all tried first and none rests: the largest that does comes next.
            continue;
        }
        if let Some(area) = rests(f) {
            return (f.normal, if f.cut { "On its cut face".to_string() } else { "On its largest flat face".to_string() }, area);
        }
    }
    if with_cut && flats.iter().any(|g| g.cut) {
        let mut by_area: Vec<&Flat> = flats.iter().filter(|f| !f.cut).collect();
        by_area.sort_by(|a, b| b.area.total_cmp(&a.area));
        for f in by_area {
            if let Some(area) = rests(f) {
                return (f.normal, "On its largest flat face (its cut face has pegs standing out)".to_string(), area);
            }
        }
    }
    // Nothing flat rests: whichever way puts most of it on the bed.
    let mut tries: Vec<Vec3> = flats.iter().map(|f| f.normal).collect();
    for a in [Vec3::X, Vec3::Y, Vec3::Z] {
        tries.push(a);
        tries.push(-a);
    }
    let best = tries.into_iter().map(|n| (on_bed(it.pos, it.tris, -n, o.bed).1, n)).max_by(|a, b| a.0.total_cmp(&b.0)).unwrap_or((0.0, -Vec3::Y));
    (best.1, "Lying the way it rests most on the plate (no flat face rests; supports advised)".to_string(), best.0)
}

/// The points of the part, turned by `q`, as a spread on the plate (x, z), thinned to those that can be on the hull.
fn spread(pos: &[Vec3], tris: &[[u32; 3]], q: Quat, s: f32) -> (Vec<Vec2>, f32) {
    let mut seen = vec![false; pos.len()];
    for t in tris.iter().filter(|t| !crate::mesh::is_blank(**t)) {
        for &v in t {
            seen[v as usize] = true;
        }
    }
    let pts: Vec<Vec3> = pos.par_iter().zip(seen.par_iter()).filter(|(_, s)| **s).map(|(p, _)| q * *p * s).collect();
    let low = pts.par_iter().map(|p| p.y).reduce(|| f32::MAX, f32::min);
    let flat: Vec<Vec2> = pts.iter().map(|p| Vec2::new(p.x, p.z)).collect();
    // The extremes in four directions, in 512 bins each: more than any hull needs, and few enough to hull quickly.
    let mut keep: Vec<Vec2> = Vec::new();
    for dir in [Vec2::new(1.0, 0.0), Vec2::new(0.0, 1.0), Vec2::new(1.0, 1.0).normalize(), Vec2::new(1.0, -1.0).normalize()] {
        let across = Vec2::new(-dir.y, dir.x);
        let (lo, hi) = flat.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.dot(across)), b.max(p.dot(across))));
        let width = (hi - lo).max(1e-9);
        let mut bins: Vec<(f32, f32, Vec2, Vec2)> = vec![(f32::MAX, f32::MIN, Vec2::ZERO, Vec2::ZERO); 512];
        for p in &flat {
            let k = (((p.dot(across) - lo) / width * 511.0) as usize).min(511);
            let d = p.dot(dir);
            if d < bins[k].0 {
                bins[k].0 = d;
                bins[k].2 = *p;
            }
            if d > bins[k].1 {
                bins[k].1 = d;
                bins[k].3 = *p;
            }
        }
        for b in bins.iter().filter(|b| b.0 != f32::MAX) {
            keep.push(b.2);
            keep.push(b.3);
        }
    }
    (hull(keep), low)
}

fn hull(mut pts: Vec<Vec2>) -> Vec<Vec2> {
    pts.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }
    let cross = |o: Vec2, a: Vec2, b: Vec2| (a - o).perp_dot(b - o);
    let mut out: Vec<Vec2> = Vec::new();
    for pass in 0..2 {
        let start = out.len();
        let iter: Box<dyn Iterator<Item = &Vec2>> = if pass == 0 { Box::new(pts.iter()) } else { Box::new(pts.iter().rev()) };
        for p in iter {
            while out.len() >= start + 2 && cross(out[out.len() - 2], out[out.len() - 1], *p) <= 0.0 {
                out.pop();
            }
            out.push(*p);
        }
        out.pop();
    }
    out
}

/// The turn about the vertical (in radians) that makes the hull's box the smallest, and that box as (min corner, size) in the turned frame.
fn tightest(hull: &[Vec2]) -> (f32, Vec2, Vec2) {
    let at = |theta: f32| {
        let (s, c) = theta.sin_cos();
        let (mut lo, mut hi) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
        for p in hull {
            let q = Vec2::new(p.x * c + p.y * s, -p.x * s + p.y * c);
            lo = lo.min(q);
            hi = hi.max(q);
        }
        (lo, hi - lo)
    };
    let mut best = (0.0, Vec2::ZERO, Vec2::splat(f32::MAX));
    // Each edge of the hull lying along the box's side, and the plain turns at half a degree.
    let mut turns: Vec<f32> = hull.iter().enumerate().map(|(i, p)| {
        let d = hull[(i + 1) % hull.len()] - *p;
        d.y.atan2(d.x)
    }).collect();
    turns.extend((0..180).map(|i| (i as f32 * 0.5).to_radians()));
    for t in turns {
        let (lo, size) = at(t);
        if size.x * size.y < best.2.x * best.2.y * 0.9999 {
            best = (t, lo, size);
        }
    }
    best
}

/// A plate's free space, as the max-rects method keeps it.
struct Bin {
    free: Vec<(f32, f32, f32, f32)>,
}

impl Bin {
    fn new(w: f32, d: f32) -> Bin {
        Bin { free: vec![(0.0, 0.0, w, d)] }
    }

    /// The best place for `w` by `d` (the smallest short side left over), and that leftover.
    fn find(&self, w: f32, d: f32) -> Option<((f32, f32), f32)> {
        self.free.iter().filter(|f| f.2 + 1e-4 >= w && f.3 + 1e-4 >= d).map(|f| (((f.0, f.1)), (f.2 - w).min(f.3 - d))).min_by(|a, b| a.1.total_cmp(&b.1))
    }

    fn take(&mut self, x: f32, z: f32, w: f32, d: f32) {
        let mut next = Vec::new();
        for f in self.free.drain(..) {
            if x >= f.0 + f.2 || x + w <= f.0 || z >= f.1 + f.3 || z + d <= f.1 {
                next.push(f);
                continue;
            }
            if x > f.0 {
                next.push((f.0, f.1, x - f.0, f.3));
            }
            if x + w < f.0 + f.2 {
                next.push((x + w, f.1, f.0 + f.2 - x - w, f.3));
            }
            if z > f.1 {
                next.push((f.0, f.1, f.2, z - f.1));
            }
            if z + d < f.1 + f.3 {
                next.push((f.0, z + d, f.2, f.1 + f.3 - z - d));
            }
        }
        // Rectangles inside another are no use.
        let all = next.clone();
        self.free = next.into_iter().enumerate().filter(|(i, a)| !all.iter().enumerate().any(|(j, b)| j != *i && a.0 >= b.0 - 1e-5 && a.1 >= b.1 - 1e-5 && a.0 + a.2 <= b.0 + b.2 + 1e-5 && a.1 + a.3 <= b.1 + b.3 + 1e-5 && (a.2 * a.3 < b.2 * b.3 || (a.2 * a.3 == b.2 * b.3 && j < *i)))).map(|(_, a)| a).collect();
    }
}

struct Prepared {
    s: f32,
    down_turn: Quat,
    how: String,
    /// The turn about the vertical, and the box in that frame: min corner and size; then the same a quarter turn on.
    turn: [(f32, Vec2, Vec2); 2],
    low: f32,
}

/// Lays the parts out: each on a face, then packed on as few plates as it takes.
pub fn lay_out(items: &[Item], o: &Options, ctl: &Ctl) -> Result<Layout, Stop> {
    let started = std::time::Instant::now();
    if items.is_empty() {
        return Err(Stop::Failed("there are no parts to lay out".to_string()));
    }
    let (w, d) = (o.plate[0] - 2.0 * o.margin, o.plate[1] - 2.0 * o.margin);
    if w <= 0.0 || d <= 0.0 {
        return Err(Stop::Failed("the plate is smaller than its margin".to_string()));
    }
    let prepared: Vec<Prepared> = items
        .par_iter()
        .map(|it| {
            let s = it.transform.matrix3.x_axis.length().max(1e-9);
            let (down, how, _) = choose_down(it, o);
            let down_turn = Quat::from_rotation_arc(down, -Vec3::Y);
            let (hull, low) = spread(it.pos, it.tris, down_turn, s);
            let (theta, lo, size) = tightest(&hull);
            // The same box a quarter turn on: its corner and size in the frame turned that much more.
            let (lo2, size2) = {
                let (sn, cs) = (theta + std::f32::consts::FRAC_PI_2).sin_cos();
                let (mut a, mut b) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
                for p in &hull {
                    let q = Vec2::new(p.x * cs + p.y * sn, -p.x * sn + p.y * cs);
                    a = a.min(q);
                    b = b.max(q);
                }
                (a, b - a)
            };
                        Prepared { s, down_turn, how, turn: [(theta, lo, size), (theta + std::f32::consts::FRAC_PI_2, lo2, size2)], low }
        })
        .collect();
    if ctl.cancel.load(Ordering::Relaxed) {
        return Err(Stop::Cancelled);
    }
    (ctl.say)(0.7);
    // Biggest first.
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|&a, &b| {
        let area = |i: usize| prepared[i].turn[0].2.x * prepared[i].turn[0].2.y;
        area(b).total_cmp(&area(a))
    });
    let mut bins: Vec<Bin> = Vec::new();
    // For each part: its plate, its turn (0 or 1) and the corner of its box on that plate.
    let mut seat: Vec<(usize, usize, (f32, f32), bool)> = vec![(0, 0, (0.0, 0.0), true); items.len()];
    let mut used: Vec<f32> = Vec::new();
    let gap = o.spacing;
    for &i in &order {
        let p = &prepared[i];
        let mut put = None;
        'plates: for (b, bin) in bins.iter().enumerate() {
            let mut best: Option<(usize, (f32, f32), f32)> = None;
            for r in 0..2 {
                let size = p.turn[r].2;
                if let Some((at, left)) = bin.find(size.x + gap, size.y + gap) {
                    if best.is_none_or(|b| left < b.2) {
                        best = Some((r, at, left));
                    }
                }
            }
            if let Some((r, at, _)) = best {
                put = Some((b, r, at));
                break 'plates;
            }
        }
        let fits_empty = (0..2).any(|r| p.turn[r].2.x + gap <= w + 1e-4 && p.turn[r].2.y + gap <= d + 1e-4);
        let (b, r, at, fits) = match put {
            Some((b, r, at)) => (b, r, at, true),
            None => {
                bins.push(Bin::new(w, d));
                used.push(0.0);
                let b = bins.len() - 1;
                if fits_empty {
                    let best = (0..2).filter_map(|r| bins[b].find(p.turn[r].2.x + gap, p.turn[r].2.y + gap).map(|(at, left)| (r, at, left))).min_by(|a, b| a.2.total_cmp(&b.2)).unwrap();
                    (b, best.0, best.1, true)
                } else {
                    // Too big for a plate: it has one to itself, from the corner.
                    (b, 0, (0.0, 0.0), false)
                }
            }
        };
        let size = p.turn[r].2;
        if fits {
            bins[b].take(at.0, at.1, size.x + gap, size.y + gap);
        } else {
            bins[b].take(0.0, 0.0, w, d);
        }
        used[b] += size.x * size.y;
        seat[i] = (b, r, at, fits);
    }
    let plates = bins.len();
    // Plates lie side by side along x, a plate's width and a little apart.
    let pitch = o.plate[0] * 1.25;
    let out: Vec<Placed> = (0..items.len())
        .map(|i| {
            let (b, r, at, fits) = seat[i];
            let p = &prepared[i];
            let (theta, lo, size) = p.turn[r];
            let corner = Vec3::new(b as f32 * pitch - o.plate[0] * 0.5 + o.margin + at.0 + gap * 0.5, 0.0, -o.plate[1] * 0.5 + o.margin + at.1 + gap * 0.5);
            // The part's points go: turn down, turn about the vertical, scale, then shift so the box's corner is at `corner` and the lowest is at 0.
            let yaw = Quat::from_rotation_y(theta);
            let shift = Vec3::new(corner.x - lo.x, -p.low, corner.z - lo.y);
            let _ = size;
            Placed { transform: Affine3A::from_scale_rotation_translation(Vec3::splat(p.s), yaw * p.down_turn, shift), plate: b, how: p.how.clone(), footprint: size, fits }
        })
        .collect();
    let used = used.iter().map(|u| u / (w * d)).collect();
    (ctl.say)(1.0);
    Ok(Layout { items: out, plates, used, ms: started.elapsed().as_secs_f32() * 1000.0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::printorient::tests::{cuboid, ctl_run};

    fn box_item(lo: Vec3, hi: Vec3) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        cuboid(lo, hi)
    }

    fn options(w: f32, d: f32) -> Options {
        Options { plate: [w, d], spacing: 2.0, margin: 3.0, bed: 0.1, rule: Rule::CutFace }
    }

    /// The part's points where the layout put them, as a box: (lowest point, min x, min z, max x, max z).
    fn placed_box(pos: &[Vec3], p: &Placed) -> (f32, Vec2, Vec2) {
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for q in pos {
            let w = p.transform.transform_point3(*q);
            lo = lo.min(w);
            hi = hi.max(w);
        }
        (lo.y, Vec2::new(lo.x, lo.z), Vec2::new(hi.x, hi.z))
    }

    #[test]
    fn a_tall_post_lies_down_on_its_largest_face_and_stands_on_the_plate() {
        let (pos, tris) = box_item(Vec3::ZERO, Vec3::new(10.0, 60.0, 20.0));
        let item = Item { name: "post".into(), pos: &pos, tris: &tris, sets: &[], transform: Affine3A::from_scale_rotation_translation(Vec3::ONE, Quat::from_rotation_x(0.7), Vec3::new(5.0, 5.0, 5.0)), pick: None };
        let l = ctl_run(|c| lay_out(&[item], &options(120.0, 120.0), c)).unwrap();
        let (low, lo, hi) = placed_box(&pos, &l.items[0]);
        assert!(low.abs() < 1e-3, "on the plate: {low}");
        // Its biggest face (20 x 60) goes down, so it is 10 high and lies 60 long by 20 across.
        let ext = hi - lo;
        assert!((ext.x.max(ext.y) - 60.0).abs() < 0.1 && (ext.x.min(ext.y) - 20.0).abs() < 0.1, "{ext:?}");
        assert!(l.items[0].how.contains("largest flat face"), "{}", l.items[0].how);
        assert_eq!(l.plates, 1);
    }

    #[test]
    fn parts_pack_with_a_gap_and_spill_on_to_a_second_plate() {
        let shapes: Vec<(Vec<Vec3>, Vec<[u32; 3]>)> = (0..5).map(|_| box_item(Vec3::ZERO, Vec3::new(50.0, 10.0, 50.0))).collect();
        let items: Vec<Item> = shapes.iter().enumerate().map(|(i, s)| Item { name: format!("p{i}"), pos: &s.0, tris: &s.1, sets: &[], transform: Affine3A::IDENTITY, pick: None }).collect();
        // 120 x 120 with a 3 margin holds a 2 x 2 of 50s (each 52 with its gap); the fifth goes to a second plate.
        let l = ctl_run(|c| lay_out(&items, &options(120.0, 120.0), c)).unwrap();
        assert_eq!(l.plates, 2);
        assert_eq!(l.items.iter().filter(|p| p.plate == 0).count(), 4);
        // On one plate nothing overlaps and everything is inside the plate.
        let boxes: Vec<(Vec2, Vec2, usize)> = items.iter().zip(&l.items).map(|(it, p)| {
            let (_, lo, hi) = placed_box(it.pos, p);
            (lo, hi, p.plate)
        }).collect();
        for (i, a) in boxes.iter().enumerate() {
            for b in boxes.iter().skip(i + 1).filter(|b| b.2 == a.2) {
                let apart = a.1.x <= b.0.x - 1.9 || b.1.x <= a.0.x - 1.9 || a.1.y <= b.0.y - 1.9 || b.1.y <= a.0.y - 1.9;
                assert!(apart, "{a:?} and {b:?} touch");
            }
        }
        let pitch = 120.0 * 1.25;
        for (lo, hi, plate) in &boxes {
            let (x0, x1) = (*plate as f32 * pitch - 60.0, *plate as f32 * pitch + 60.0);
            assert!(lo.x >= x0 + 2.9 && hi.x <= x1 - 2.9 && lo.y >= -60.0 + 2.9 && hi.y <= 60.0 - 2.9, "{lo:?} {hi:?} on plate {plate}");
        }
        assert!(l.used[0] > 0.6);
    }

    #[test]
    fn a_part_too_big_for_a_plate_has_its_own_and_says_so() {
        let big = box_item(Vec3::ZERO, Vec3::new(200.0, 10.0, 200.0));
        let small = box_item(Vec3::ZERO, Vec3::new(20.0, 10.0, 20.0));
        let items = [
            Item { name: "big".into(), pos: &big.0, tris: &big.1, sets: &[], transform: Affine3A::IDENTITY, pick: None },
            Item { name: "small".into(), pos: &small.0, tris: &small.1, sets: &[], transform: Affine3A::IDENTITY, pick: None },
        ];
        let l = ctl_run(|c| lay_out(&items, &options(120.0, 120.0), c)).unwrap();
        assert!(!l.items[0].fits && l.items[1].fits);
        assert_eq!(l.plates, 2);
        assert_ne!(l.items[0].plate, l.items[1].plate);
    }

    #[test]
    fn the_cut_face_goes_down_unless_pegs_stand_out_of_it() {
        // A slab 40 x 10 x 40 whose top (y = 10) is a face set of its own, a cut face; the tall block's other faces are unset.
        let (pos, tris) = box_item(Vec3::ZERO, Vec3::new(40.0, 30.0, 40.0));
        // The +x face (26 tris? two) is the cut: find the faces by their normals.
        let sets: Vec<u16> = tris.iter().map(|t| {
            let [a, b, c] = t.map(|v| pos[v as usize]);
            if a.x == 40.0 && b.x == 40.0 && c.x == 40.0 { 1 } else { 0 }
        }).collect();
        assert_eq!(sets.iter().filter(|&&s| s == 1).count(), 2);
        let item = Item { name: "a".into(), pos: &pos, tris: &tris, sets: &sets, transform: Affine3A::IDENTITY, pick: None };
        // The face is 40 x 30 = 1200; the 40 x 40 faces are bigger (1600), but the cut face is chosen.
        let l = ctl_run(|c| lay_out(&[item], &options(200.0, 200.0), c)).unwrap();
        assert!(l.items[0].how.contains("cut face"), "{}", l.items[0].how);
        // With a peg standing out of that face, it can't rest on it, so it lies on its largest flat face.
        let (mut p2, mut t2) = (pos.clone(), tris.clone());
        let (pp, pt) = box_item(Vec3::new(40.0, 10.0, 10.0), Vec3::new(45.0, 20.0, 20.0));
        let base = p2.len() as u32;
        p2.extend(pp);
        t2.extend(pt.iter().map(|t| t.map(|v| v + base)));
        let mut s2 = sets.clone();
        s2.resize(t2.len(), 0);
        let item = Item { name: "a".into(), pos: &p2, tris: &t2, sets: &s2, transform: Affine3A::IDENTITY, pick: None };
        let l = ctl_run(|c| lay_out(&[item], &options(200.0, 200.0), c)).unwrap();
        assert!(l.items[0].how.contains("pegs standing out"), "{}", l.items[0].how);
        // A face you picked goes down whatever.
        let item = Item { name: "a".into(), pos: &pos, tris: &tris, sets: &sets, transform: Affine3A::IDENTITY, pick: Some(Vec3::Y) };
        let l = ctl_run(|c| lay_out(&[item], &options(200.0, 200.0), c)).unwrap();
        assert!(l.items[0].how.contains("picked"));
    }

    /// `cargo test --release plate_timing -- --ignored --nocapture`: the shipped figure at 300 mm and 5.2 million triangles split to fit a 120 x 150 x 120 mm
    /// volume (`BARRO_PLATE_VOL=120x150x120` to change it; keyed, pegs and sockets) and its parts laid out on a 220 x 220 plate.
    #[test]
    #[ignore]
    fn plate_timing() {
        use crate::cutparts::Part;
        use crate::splitfit::{execute, plan, Exec, FitOptions, Model};
        let f = crate::printorient::tests::figure(5_200_000);
        println!("figure: {} triangles", crate::io::group_digits(f.tris.len()));
        let vol: Vec<f32> = std::env::var("BARRO_PLATE_VOL").unwrap_or("120x150x120".into()).split('x').map(|v| v.parse().unwrap()).collect();
        let o = FitOptions { volume: Vec3::new(vol[0], vol[1], vol[2]), turn: false, peg: 5.0, min_len: 40.0, thin: 3.0, avoid_thin: true, avoid_borders: true, small_cuts: true, resolution: 0.5, margin: 3.0, max_parts: 64 };
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let ctl = Ctl { say: &|_| {}, cancel: &cancel };
        let thick = crate::printcheck::wall_thickness(&f.pos, &f.tris, o.thin * 1.5, &|| false).unwrap();
        let pl = plan(&Model { pos: &f.pos, tris: &f.tris, sets: &[], thick: &thick }, &o, &ctl).unwrap();
        let ex = Exec { key: Some(crate::printkey::KeyOptions { radius: 2.5, length: 5.0, count: 2, ..Default::default() }), label: None };
        let done = execute(Part { pos: f.pos.clone(), tris: f.tris.clone(), sets: Vec::new(), ..Part::default() }, &pl, o.volume, o.turn, &ex, &ctl).unwrap();
        let parts: Vec<&Part> = done.parts.iter().collect();
        let items: Vec<Item> = parts.iter().enumerate().map(|(i, p)| Item { name: format!("part {}", i + 1), pos: &p.pos, tris: &p.tris, sets: &p.sets, transform: Affine3A::IDENTITY, pick: None }).collect();
        println!("{} parts: {}", parts.len(), parts.iter().map(|p| crate::io::group_digits(p.tris.len())).collect::<Vec<_>>().join(", "));
        for _ in 0..2 {
            let t = std::time::Instant::now();
            let l = ctl_run(|c| lay_out(&items, &Options { plate: [220.0, 220.0], spacing: 3.0, margin: 5.0, bed: 0.25, rule: Rule::CutFace }, c)).unwrap();
            println!("plate layout of {} parts: {:.0} ms, {} plates, used {:?}", items.len(), t.elapsed().as_secs_f32() * 1000.0, l.plates, l.used.iter().map(|u| format!("{:.0}%", u * 100.0)).collect::<Vec<_>>());
            for (it, p) in items.iter().zip(&l.items) {
                println!("  {}: {} ({:.0} x {:.0}), plate {}", it.name, p.how, p.footprint.x, p.footprint.y, p.plate + 1);
            }
        }
    }
}
