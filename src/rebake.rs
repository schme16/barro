//! Keeping a painting through a remesh, a decimate or a cut: new UVs for the new triangles, then every texel of the new maps asks the old surface what it was.
//!
//! A painted model's maps are laid on the triangles it was made for (`skin.rs`), so anything that makes new triangles leaves them nothing to sit on.
//! Baking lays them on again, in three steps, all on a worker:
//!
//! 1. **Unwrap.** The new triangles are grouped into charts (a chart is a patch that faces about one way, grown across shared edges while the triangles
//!    stay within about 45 degrees of the chart's own direction), each chart is flattened along that direction, and the charts are packed side by side
//!    into one square with a gap round each, at one size for the whole model so the texels stay the same size everywhere. A chart never grows across a
//!    **seam** (`Seams`: the border between two face sets, and any edges the caller names), which is how the game export (`baking.rs`) gets UVs that cut
//!    where the artist's parts do.
//! 2. **Cover.** Each triangle claims the texels its flat shape covers, and then the texels just outside it (a few, the gutter), so a map that is
//!    filtered or shrunk never pulls in the empty space between charts.
//! 3. **Bake.** Each claimed texel works out where it sits on the new surface, finds the nearest point of the old surface (`bvh.rs`), reads the old maps
//!    there (through the old UVs, at the mip level that matches the new texel size), and writes the new maps. A tangent space normal is turned through
//!    the world: out of the old triangle's frame and into the new one's, the frames the card builds from the UVs (`fs_paint` in `clay.wgsl`).
//!
//! The new painting is one material, whatever the old one had: each texel took its material from the old triangle it landed on.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use glam::{Vec2, Vec3};
use rayon::prelude::*;

use crate::bvh::Bvh;
use crate::mesh::is_blank;
use crate::remesh::{Ctl, Stop};
use crate::skin::Skin;

/// A chart keeps taking in triangles while they face within this (the cosine of about 45 degrees) of its direction so far.
const COS_AXIS: f32 = 0.7;
/// And within this (about 70 degrees) of the triangle it began with, so it can't drift round a curve.
const COS_SEED: f32 = 0.34;
/// How many texels past a triangle's edge it still claims.
const GUTTER: f32 = 3.0;
/// The empty texels round every chart in the packing: the gutter and one more.
const PAD: u32 = 4;
/// The smallest and biggest side a re-baked painting is made at.
const SIDE: (u32, u32) = (512, 4096);

/// Area weighted normals of the points.
pub fn vertex_normals(pos: &[Vec3], tris: &[[u32; 3]]) -> Vec<Vec3> {
    let mut n = vec![Vec3::ZERO; pos.len()];
    for t in tris.iter().filter(|t| !is_blank(**t)) {
        let [a, b, c] = t.map(|v| pos[v as usize]);
        let f = (b - a).cross(c - a);
        for &v in t {
            n[v as usize] += f;
        }
    }
    n.iter_mut().for_each(|v| *v = v.normalize_or(Vec3::Z));
    n
}

trait OrZ {
    fn normalize_or(self, fallback: Vec3) -> Vec3;
}

impl OrZ for Vec3 {
    fn normalize_or(self, fallback: Vec3) -> Vec3 {
        let l = self.length();
        if l > 1e-20 { self / l } else { fallback }
    }
}

/// Which chart each triangle is in (`u32::MAX` for a blank slot) and each chart's direction.
struct Charts {
    of: Vec<u32>,
    axes: Vec<Vec3>,
}

/// Where a chart must stop even though the surface goes on: the borders of face sets, and edges named one by one. Neither costs anything when empty.
#[derive(Default)]
pub struct Seams<'a> {
    /// The face set of each triangle, or empty for none: two triangles in different sets are not joined.
    pub sets: &'a [u16],
    /// Edges as their two points' numbers, the lower first: a triangle is not joined to its neighbour across one of these.
    pub edges: Option<&'a std::collections::HashSet<(u32, u32)>>,
}

impl Seams<'_> {
    /// Whether the edge between points `a` and `b`, shared by triangles `x` and `y`, is a seam.
    fn cuts(&self, x: usize, y: usize, a: u32, b: u32) -> bool {
        (!self.sets.is_empty() && self.sets[x] != self.sets[y]) || self.edges.is_some_and(|e| e.contains(&(a.min(b), a.max(b))))
    }
}

fn charts(pos: &[Vec3], tris: &[[u32; 3]], seams: &Seams, ctl: &Ctl) -> Result<Charts, Stop> {
    let n = tris.len();
    let face: Vec<(Vec3, f32)> = tris
        .par_iter()
        .map(|t| {
            if is_blank(*t) {
                return (Vec3::Z, 0.0);
            }
            let [a, b, c] = t.map(|v| pos[v as usize]);
            let f = (b - a).cross(c - a);
            (f.normalize_or(Vec3::Z), f.length() * 0.5)
        })
        .collect();
    // Which triangle is across each edge: the edges sorted by their two points, so the two sides of one sit next to each other.
    let mut edges: Vec<(u64, u32)> = (0..n as u32)
        .into_par_iter()
        .filter(|&t| !is_blank(tris[t as usize]))
        .flat_map_iter(|t| {
            let tri = tris[t as usize];
            (0..3u32).map(move |k| {
                let (a, b) = (tri[k as usize], tri[(k as usize + 1) % 3]);
                (((a.min(b) as u64) << 32) | a.max(b) as u64, t * 3 + k)
            })
        })
        .collect();
    edges.par_sort_unstable();
    ctl.check()?;
    let mut nbr = vec![u32::MAX; n * 3];
    for pair in edges.windows(2) {
        if pair[0].0 == pair[1].0 {
            let (x, y) = (pair[0].1, pair[1].1);
            if nbr[x as usize] == u32::MAX && nbr[y as usize] == u32::MAX && !seams.cuts((x / 3) as usize, (y / 3) as usize, (pair[0].0 >> 32) as u32, pair[0].0 as u32) {
                nbr[x as usize] = y / 3;
                nbr[y as usize] = x / 3;
            }
        }
    }
    drop(edges);
    let mut of = vec![u32::MAX; n];
    let mut axes = Vec::new();
    grow(&face, &nbr, 0..n, |t| !is_blank(tris[t]), (COS_AXIS, COS_SEED), &mut of, &mut axes);
    ctl.check()?;
    // A chart that crosses over itself can't be laid flat (a fan of triangles round a rough point can turn more than a full turn in the flat even though
    // every one faces about the same way): it is grown again with tighter limits until it doesn't, and in the end triangle by triangle.
    let mut bad = folded_charts(pos, tris, &of, &axes);
    for &limits in &REGROW {
        if bad.is_empty() {
            break;
        }
        let before = of.clone();
        let mut fresh = Vec::new();
        for &c in &bad {
            let members: Vec<usize> = (0..n).filter(|&t| before[t] == c).collect();
            members.iter().for_each(|&t| of[t] = u32::MAX);
            let first = axes.len();
            grow(&face, &nbr, members.iter().copied(), |t| before[t] == c, limits, &mut of, &mut axes);
            fresh.extend(first as u32..axes.len() as u32);
        }
        ctl.check()?;
        bad = folded_charts(pos, tris, &of, &axes).into_iter().filter(|c| fresh.contains(c)).collect();
    }
    for &c in &bad {
        let members: Vec<usize> = (0..n).filter(|&t| of[t] == c).collect();
        for (k, &t) in members.iter().enumerate() {
            if k > 0 {
                of[t] = axes.len() as u32;
                axes.push(face[t].0);
            } else {
                axes[c as usize] = face[t].0;
            }
        }
    }
    // The charts that are left, numbered from nothing.
    let mut dense = vec![u32::MAX; axes.len()];
    let mut kept = Vec::new();
    for o in of.iter_mut().filter(|o| **o != u32::MAX) {
        if dense[*o as usize] == u32::MAX {
            dense[*o as usize] = kept.len() as u32;
            kept.push(axes[*o as usize]);
        }
        *o = dense[*o as usize];
    }
    Ok(Charts { of, axes: kept })
}

/// How far a chart is let grow, as (cosine to its direction so far, cosine to its first triangle), and the tighter limits a chart that folds is grown again at.
const REGROW: [(f32, f32); 3] = [(0.9, 0.75), (0.97, 0.9), (0.995, 0.97)];

/// Grows charts from the `seeds` in order across the edges `nbr` joins, over the triangles `inside` says yes to that no chart has yet, appending each chart's direction to `axes`.
fn grow(face: &[(Vec3, f32)], nbr: &[u32], seeds: impl Iterator<Item = usize>, inside: impl Fn(usize) -> bool, limits: (f32, f32), of: &mut [u32], axes: &mut Vec<Vec3>) {
    let mut queue = VecDeque::new();
    for seed in seeds {
        if of[seed] != u32::MAX || !inside(seed) {
            continue;
        }
        let id = axes.len() as u32;
        let (seed_n, mut axis) = (face[seed].0, face[seed].0);
        let mut sum = face[seed].0 * face[seed].1.max(1e-20);
        of[seed] = id;
        queue.push_back(seed);
        while let Some(t) = queue.pop_front() {
            for k in 0..3 {
                let nb = nbr[t * 3 + k];
                if nb == u32::MAX || of[nb as usize] != u32::MAX || !inside(nb as usize) {
                    continue;
                }
                let f = face[nb as usize];
                if f.0.dot(axis) >= limits.0 && f.0.dot(seed_n) >= limits.1 {
                    of[nb as usize] = id;
                    sum += f.0 * f.1.max(1e-20);
                    axis = sum.normalize_or(axis);
                    queue.push_back(nb as usize);
                }
            }
        }
        axes.push(axis);
    }
}

/// Where a chart of this direction is flattened to: u across and v down, as an artist sees the surface from outside.
fn basis_of(axis: Vec3) -> (Vec3, Vec3) {
    let reference = if axis.x.abs() < 0.8 { Vec3::X } else { Vec3::Y };
    let u = reference.cross(axis).normalize_or(Vec3::X);
    (u, u.cross(axis))
}

/// The charts whose flat triangles cross over each other.
fn folded_charts(pos: &[Vec3], tris: &[[u32; 3]], of: &[u32], axes: &[Vec3]) -> Vec<u32> {
    // The triangles of each chart together: sorted by chart.
    let mut order: Vec<u32> = (0..tris.len() as u32).filter(|&t| of[t as usize] != u32::MAX).collect();
    order.par_sort_unstable_by_key(|&t| of[t as usize]);
    let mut runs = Vec::new();
    let mut at = 0;
    while at < order.len() {
        let c = of[order[at] as usize];
        let end = at + order[at..].partition_point(|&t| of[t as usize] == c);
        runs.push((c, at, end));
        at = end;
    }
    runs.par_iter()
        .filter(|&&(c, a, b)| {
            let (u, v) = basis_of(axes[c as usize]);
            let flat: Vec<[Vec2; 3]> = order[a..b].iter().map(|&t| tris[t as usize].map(|i| { let p = pos[i as usize]; Vec2::new(p.dot(u), p.dot(v)) })).collect();
            crosses(&flat)
        })
        .map(|r| r.0)
        .collect()
}

/// Whether any two of the flat triangles overlap (touching along an edge or at a point is fine).
fn crosses(flat: &[[Vec2; 3]]) -> bool {
    let n = flat.len();
    if n < 2 {
        return false;
    }
    let boxes: Vec<(Vec2, Vec2)> = flat.iter().map(|t| (t[0].min(t[1]).min(t[2]), t[0].max(t[1]).max(t[2]))).collect();
    let (lo, hi) = boxes.iter().fold((Vec2::splat(f32::MAX), Vec2::splat(f32::MIN)), |(l, h), b| (l.min(b.0), h.max(b.1)));
    let extent = (hi - lo).max_element().max(1e-12);
    let eps = extent * 1e-5;
    // A grid of cells about as wide as a triangle, no more than four cells a triangle.
    let mean = boxes.iter().map(|b| (b.1 - b.0).max_element()).sum::<f32>() / n as f32;
    let cell = mean.max(extent / ((4 * n + 16) as f32).sqrt()).max(1e-12);
    let (gx, gy) = (((hi.x - lo.x) / cell) as usize + 1, ((hi.y - lo.y) / cell) as usize + 1);
    let mut grid: Vec<Vec<u32>> = vec![Vec::new(); gx * gy];
    for (i, b) in boxes.iter().enumerate() {
        let (a, z) = (((b.0 - lo) / cell).as_uvec2(), ((b.1 - lo) / cell).as_uvec2());
        for y in a.y as usize..=(z.y as usize).min(gy - 1) {
            for x in a.x as usize..=(z.x as usize).min(gx - 1) {
                grid[y * gx + x].push(i as u32);
            }
        }
    }
    grid.iter().any(|cell| {
        cell.iter().enumerate().any(|(k, &i)| {
            cell[k + 1..].iter().any(|&j| {
                let (a, b) = (&boxes[i as usize], &boxes[j as usize]);
                a.0.x < b.1.x - eps && b.0.x < a.1.x - eps && a.0.y < b.1.y - eps && b.0.y < a.1.y - eps && overlap(&flat[i as usize], &flat[j as usize], eps)
            })
        })
    })
}

/// Whether two flat triangles share some area: no edge of either has the other wholly on its far side.
fn overlap(a: &[Vec2; 3], b: &[Vec2; 3], eps: f32) -> bool {
    for t in [a, b] {
        for k in 0..3 {
            let e = t[(k + 1) % 3] - t[k];
            let len = e.length();
            if len < 1e-20 {
                continue;
            }
            let axis = Vec2::new(-e.y, e.x) / len;
            let range = |q: &[Vec2; 3]| q.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| (lo.min(p.dot(axis)), hi.max(p.dot(axis))));
            let ((a_lo, a_hi), (b_lo, b_hi)) = (range(a), range(b));
            if a_hi <= b_lo + eps || b_hi <= a_lo + eps {
                return false;
            }
        }
    }
    true
}

/// Places boxes (in texels, padding included, tallest first) in rows across a square of `side`: where each went, or `None` if they don't fit.
fn shelves(sizes: &[(u32, u32)], order: &[u32], side: u32) -> Option<Vec<(u32, u32)>> {
    let mut at = vec![(0, 0); sizes.len()];
    let (mut x, mut y, mut row) = (0u32, 0u32, 0u32);
    for &i in order {
        let (w, h) = sizes[i as usize];
        if w > side {
            return None;
        }
        if x + w > side {
            (x, y, row) = (0, y + row, 0);
        }
        if y + h > side {
            return None;
        }
        at[i as usize] = (x, y);
        x += w;
        row = row.max(h);
    }
    Some(at)
}

/// What the unwrap made.
pub struct Unwrapped {
    /// Three UVs for each triangle, in the picture's way up (v counts down from the top, as a glTF has it), as the surface looks from outside. A blank slot has (0, 0) three times.
    pub uv: Vec<[f32; 2]>,
    /// How many charts the surface was cut into.
    pub charts: usize,
    /// Which chart each triangle is in (`u32::MAX` for a blank slot).
    pub chart: Vec<u32>,
}

/// The angles each chart is tried at when it is turned to the tightest box (in tenths of a right angle: a box has the same shape every quarter turn).
const TURNS: usize = 9;

/// Lays the new triangles flat in `side` by `side` (a unit square of UVs): three UVs a triangle, every chart at one scale and turned to its tightest box.
/// This is the one unwrap Barro has: a re-bake uses it, and so does **Send to Umber** for a model that has no UVs.
pub fn unwrap(pos: &[Vec3], tris: &[[u32; 3]], side: u32, ctl: &Ctl) -> Result<Unwrapped, Stop> {
    unwrap_seamed(pos, tris, side, &Seams::default(), ctl)
}

/// [`unwrap`], with charts that stop at the seams: the game export's UVs.
pub fn unwrap_seamed(pos: &[Vec3], tris: &[[u32; 3]], side: u32, seams: &Seams, ctl: &Ctl) -> Result<Unwrapped, Stop> {
    let ch = charts(pos, tris, seams, ctl)?;
    let count = ch.axes.len();
    // Each chart looked at from outside with u to the right and v down the picture, as an artist sees it (a mirrored map reads wrong in any other program).
    let basis: Vec<(Vec3, Vec3)> = ch.axes.iter().map(|&a| basis_of(a)).collect();
    let mut flat = vec![[0.0f32; 2]; tris.len() * 3];
    flat.par_chunks_mut(3).enumerate().for_each(|(t, out)| {
        let c = ch.of[t];
        if c == u32::MAX {
            return;
        }
        let (u, v) = basis[c as usize];
        for (k, q) in out.iter_mut().enumerate() {
            let p = pos[tris[t][k] as usize];
            *q = [p.dot(u), p.dot(v)];
        }
    });
    ctl.check()?;
    // Turned to the tightest box: each of a few angles measures every chart's box, and a chart takes the angle that leaves the least empty space.
    let turns: Vec<(f32, f32)> = (0..TURNS).map(|i| (i as f32 * 90.0 / TURNS as f32).to_radians().sin_cos()).collect();
    let boxes: Vec<(Vec<Vec2>, Vec<Vec2>)> = turns
        .par_iter()
        .map(|&(s, c)| {
            let mut lo = vec![Vec2::splat(f32::MAX); count];
            let mut hi = vec![Vec2::splat(f32::MIN); count];
            for (t, corners) in flat.chunks(3).enumerate() {
                let k = ch.of[t];
                if k == u32::MAX {
                    continue;
                }
                for q in corners {
                    let r = Vec2::new(q[0] * c - q[1] * s, q[0] * s + q[1] * c);
                    lo[k as usize] = lo[k as usize].min(r);
                    hi[k as usize] = hi[k as usize].max(r);
                }
            }
            (lo, hi)
        })
        .collect();
    let turn: Vec<usize> = (0..count)
        .map(|k| {
            let area = |i: usize| {
                let d = boxes[i].1[k] - boxes[i].0[k];
                d.x * d.y
            };
            (0..TURNS).fold(0, |best, i| if area(i) < area(best) * 0.999 { i } else { best })
        })
        .collect();
    let lo: Vec<Vec2> = (0..count).map(|k| boxes[turn[k]].0[k]).collect();
    let hi: Vec<Vec2> = (0..count).map(|k| boxes[turn[k]].1[k]).collect();
    drop(boxes);
    flat.par_chunks_mut(3).enumerate().for_each(|(t, corners)| {
        let k = ch.of[t];
        if k == u32::MAX {
            return;
        }
        let (s, c) = turns[turn[k as usize]];
        for q in corners {
            *q = [q[0] * c - q[1] * s, q[0] * s + q[1] * c];
        }
    });
    ctl.check()?;
    // The biggest scale (texels to a unit of the model) at which every chart fits.
    let dims: Vec<Vec2> = (0..count).map(|c| hi[c] - lo[c]).collect();
    let widest = dims.iter().map(|d| d.x.max(d.y)).fold(1e-12, f32::max);
    let mut order: Vec<u32> = (0..count as u32).collect();
    order.sort_unstable_by(|&a, &b| dims[b as usize].y.total_cmp(&dims[a as usize].y));
    let boxes = |s: f32| -> Vec<(u32, u32)> { dims.iter().map(|d| ((d.x * s).ceil() as u32 + 2 * PAD, (d.y * s).ceil() as u32 + 2 * PAD)).collect() };
    let (mut good, mut bad) = (0.0f32, (side - 2 * PAD) as f32 / widest);
    // The widest chart alone sets the ceiling; the search comes down from it.
    let mut best = None;
    if let Some(at) = shelves(&boxes(bad), &order, side) {
        good = bad;
        best = Some(at);
    } else {
        bad *= 1.0001;
        for _ in 0..28 {
            let mid = (good + bad) * 0.5;
            match shelves(&boxes(mid), &order, side) {
                Some(at) => {
                    good = mid;
                    best = Some(at);
                }
                None => bad = mid,
            }
        }
    }
    ctl.check()?;
    let at = best.ok_or_else(|| Stop::Failed("the charts of the new surface don't fit on a map".to_string()))?;
    let scale = good;
    let inv = 1.0 / side as f32;
    flat.par_chunks_mut(3).enumerate().for_each(|(t, corners)| {
        let c = ch.of[t];
        if c == u32::MAX {
            return;
        }
        let (c, (x, y)) = (c as usize, at[c as usize]);
        for q in corners {
            q[0] = ((q[0] - lo[c].x) * scale + (x + PAD) as f32) * inv;
            q[1] = ((q[1] - lo[c].y) * scale + (y + PAD) as f32) * inv;
        }
    });
    Ok(Unwrapped { uv: flat, charts: count, chart: ch.of })
}

/// Texels between the point and the triangle (zero inside it).
fn distance(p: Vec2, q: [Vec2; 3]) -> f32 {
    let area = (q[1] - q[0]).perp_dot(q[2] - q[0]);
    let s = area.signum();
    let inside = (0..3).all(|i| (q[(i + 1) % 3] - q[i]).perp_dot(p - q[i]) * s >= 0.0);
    if inside {
        return 0.0;
    }
    (0..3)
        .map(|i| {
            let (a, b) = (q[i], q[(i + 1) % 3]);
            let ab = b - a;
            let t = ((p - a).dot(ab) / ab.length_squared().max(1e-20)).clamp(0.0, 1.0);
            (p - (a + ab * t)).length()
        })
        .fold(f32::MAX, f32::min)
}

/// Which triangle (plus one) claims each texel: the texels a triangle covers first, then the gutter round it for texels nothing covers.
fn cover(uv: &[[f32; 2]], tris: &[[u32; 3]], side: u32) -> Vec<AtomicU32> {
    let ids: Vec<AtomicU32> = (0..(side as usize) * (side as usize)).into_par_iter().map(|_| AtomicU32::new(0)).collect();
    let corners = |t: usize| -> [Vec2; 3] { std::array::from_fn(|k| Vec2::from(uv[t * 3 + k]) * side as f32) };
    for pass in 0..2 {
        let reach = if pass == 0 { 0.0 } else { GUTTER };
        (0..tris.len()).into_par_iter().for_each(|t| {
            if is_blank(tris[t]) {
                return;
            }
            let q = corners(t);
            let lo = q[0].min(q[1]).min(q[2]) - Vec2::splat(reach);
            let hi = q[0].max(q[1]).max(q[2]) + Vec2::splat(reach);
            let (x0, y0) = ((lo.x.floor().max(0.0)) as u32, (lo.y.floor().max(0.0)) as u32);
            let (x1, y1) = ((hi.x.ceil() as u32).min(side - 1), (hi.y.ceil() as u32).min(side - 1));
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let slot = &ids[y as usize * side as usize + x as usize];
                    let c = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                    if pass == 0 {
                        if distance(c, q) == 0.0 {
                            slot.store(t as u32 + 1, Ordering::Relaxed);
                        }
                    } else if slot.load(Ordering::Relaxed) == 0 && distance(c, q) <= reach {
                        let _ = slot.compare_exchange(0, t as u32 + 1, Ordering::Relaxed, Ordering::Relaxed);
                    }
                }
            }
        });
    }
    ids
}

/// The weights of a point of a flat triangle, pulled back inside it when the point sits in the gutter.
fn weights(p: Vec2, q: [Vec2; 3]) -> [f32; 3] {
    let area = (q[1] - q[0]).perp_dot(q[2] - q[0]);
    if area.abs() < 1e-12 {
        return [1.0 / 3.0; 3];
    }
    let w = [(q[2] - q[1]).perp_dot(p - q[1]) / area, (q[0] - q[2]).perp_dot(p - q[2]) / area, (q[1] - q[0]).perp_dot(p - q[0]) / area];
    let c = w.map(|x| x.max(0.0));
    let s = c[0] + c[1] + c[2];
    if s < 1e-12 { [1.0 / 3.0; 3] } else { c.map(|x| x / s) }
}

/// The way the first UV runs across a triangle, in the model (what `fs_paint` works out from the screen's derivatives).
fn tangent(p: [Vec3; 3], uv: [Vec2; 3]) -> Option<Vec3> {
    let (e1, e2, d1, d2) = (p[1] - p[0], p[2] - p[0], uv[1] - uv[0], uv[2] - uv[0]);
    let det = d1.x * d2.y - d2.x * d1.y;
    (det.abs() > 1e-14).then(|| (e1 * d2.y - e2 * d1.y) / det)
}

/// A tangent and bitangent for a normal, as the card builds them.
fn frame(n: Vec3, t: Vec3) -> Option<(Vec3, Vec3)> {
    let t = t - n * n.dot(t);
    (t.length_squared() > 1e-20).then(|| {
        let t = t.normalize();
        (t, n.cross(t))
    })
}

/// The painting being read: the old triangles in a tree, with what a read needs of them.
pub struct Rebaker<'a> {
    old: &'a Skin,
    pos: &'a [Vec3],
    tris: &'a [[u32; 3]],
    bvh: Bvh<'a>,
    nrm: Vec<Vec3>,
    reach: f32,
    /// What the old painting's UVs cover for each unit of the old surface's area, for the mip level a read is made at.
    texels_per_area: f32,
}

impl<'a> Rebaker<'a> {
    /// `tris` are the triangles the skin was made for, in the skin's order.
    pub fn new(old: &'a Skin, pos: &'a [Vec3], tris: &'a [[u32; 3]]) -> Result<Rebaker<'a>, Stop> {
        if old.uv.len() != tris.len() * 3 {
            return Err(Stop::Failed("the painting doesn't match the model's triangles".to_string()));
        }
        let bvh = Bvh::build(pos, tris);
        let (lo, hi) = bvh.bounds();
        let (flat, area) = tris
            .par_iter()
            .enumerate()
            .map(|(t, tri)| {
                if is_blank(*tri) {
                    return (0.0f64, 0.0f64);
                }
                let [a, b, c] = tri.map(|v| pos[v as usize]);
                let q: [Vec2; 3] = std::array::from_fn(|k| Vec2::from(old.uv[t * 3 + k]));
                (((q[1] - q[0]).perp_dot(q[2] - q[0]).abs() * 0.5) as f64, ((b - a).cross(c - a).length() * 0.5) as f64)
            })
            .reduce(|| (0.0, 0.0), |x, y| (x.0 + y.0, x.1 + y.1));
        let texels_per_area = if area > 0.0 { (flat * (old.side as f64).powi(2) / area) as f32 } else { 1.0 };
        Ok(Rebaker { old, pos, tris, bvh, nrm: vertex_normals(pos, tris), reach: (hi - lo).length() * 4.0 + 1.0, texels_per_area })
    }

    /// The map side a part of the model needs to come out as sharp as the old painting was: the surface it has (cut faces, pegs and all) at the old texel density, with
    /// room for the packing (about half is lost between charts), taken up to a power of two and never over the old side. A part that is most of the model gets the old side.
    pub fn side_for(&self, pos: &[Vec3], tris: &[[u32; 3]]) -> u32 {
        let area: f64 = tris
            .par_iter()
            .map(|tri| if is_blank(*tri) { 0.0 } else { let [a, b, c] = tri.map(|v| pos[v as usize]); ((b - a).cross(c - a).length() * 0.5) as f64 })
            .sum();
        let need = (area * self.texels_per_area as f64 * 2.0).max(0.0).sqrt();
        (need.ceil() as u32).next_power_of_two().clamp(SIDE.0, self.old.side.clamp(SIDE.0, SIDE.1))
    }

    /// Makes the painting for the model `pos` and `tris` (the triangles of a mesh, which the skin is then made for). `ctl.say` hears 0 to 1.
    pub fn bake(&self, pos: &[Vec3], tris: &Arc<Vec<[u32; 3]>>, ctl: &Ctl) -> Result<Skin, Stop> {
        self.bake_at(pos, tris, self.old.side, ctl)
    }

    /// The same at a map of `side` (as sharp as the old ones when it is theirs; a piece that is a small part of the model needs less).
    pub fn bake_at(&self, pos: &[Vec3], tris: &Arc<Vec<[u32; 3]>>, side: u32, ctl: &Ctl) -> Result<Skin, Stop> {
        let side = side.clamp(SIDE.0, SIDE.1);
        (ctl.say)(0.02);
        let uv = unwrap(pos, tris, side, ctl)?.uv;
        (ctl.say)(0.1);
        let ids = cover(&uv, tris, side);
        ctl.check()?;
        (ctl.say)(0.2);
        let nrm = vertex_normals(pos, tris);
        // How much smaller the new texels are than the old ones: the old maps are read at the mip level that makes theirs about as big.
        let (flat, area) = tris
            .par_iter()
            .enumerate()
            .map(|(t, tri)| {
                if is_blank(*tri) {
                    return (0.0f64, 0.0f64);
                }
                let [a, b, c] = tri.map(|v| pos[v as usize]);
                let q: [Vec2; 3] = std::array::from_fn(|k| Vec2::from(uv[t * 3 + k]));
                (((q[1] - q[0]).perp_dot(q[2] - q[0]).abs() * 0.5) as f64, ((b - a).cross(c - a).length() * 0.5) as f64)
            })
            .reduce(|| (0.0, 0.0), |x, y| (x.0 + y.0, x.1 + y.1));
        let new_per_area = if area > 0.0 { (flat * (side as f64).powi(2) / area) as f32 } else { 1.0 };
        let ratio = (self.texels_per_area / new_per_area.max(1e-12)).sqrt();
        let level = (ratio.max(1.0).log2().floor() as u32).min(self.old.levels - 1);
        let reads: [Vec<(usize, u32)>; 3] = std::array::from_fn(|_| (0..self.old.layers).map(|l| {
            let (range, s) = self.old.at(level, l);
            (range.start, s)
        }).collect());
        let n = (side as usize) * (side as usize) * 4;
        let (mut base, mut orm, mut normal) = (vec![0u8; n], vec![0u8; n], vec![0u8; n]);
        let done = AtomicU32::new(0);
        let row = side as usize * 4;
        base.par_chunks_mut(row).zip(orm.par_chunks_mut(row)).zip(normal.par_chunks_mut(row)).enumerate().try_for_each(|(y, ((b, o), nm))| {
            ctl.check()?;
            for x in 0..side as usize {
                let id = ids[y * side as usize + x].load(Ordering::Relaxed);
                let px = x * 4..x * 4 + 4;
                if id == 0 {
                    b[px.clone()].copy_from_slice(&[128, 128, 128, 255]);
                    o[px.clone()].copy_from_slice(&[255, 255, 0, 255]);
                    nm[px].copy_from_slice(&[128, 128, 255, 255]);
                    continue;
                }
                let t = id as usize - 1;
                let tri = tris[t];
                let q: [Vec2; 3] = std::array::from_fn(|k| Vec2::from(uv[t * 3 + k]) * side as f32);
                let w = weights(Vec2::new(x as f32 + 0.5, y as f32 + 0.5), q);
                let corners = tri.map(|v| pos[v as usize]);
                let p = corners[0] * w[0] + corners[1] * w[1] + corners[2] * w[2];
                let n_new = (nrm[tri[0] as usize] * w[0] + nrm[tri[1] as usize] * w[1] + nrm[tri[2] as usize] * w[2]).normalize_or(Vec3::Z);
                let Some(near) = self.bvh.nearest(p, self.reach, |_| false) else {
                    b[px.clone()].copy_from_slice(&[128, 128, 128, 255]);
                    o[px.clone()].copy_from_slice(&[255, 255, 0, 255]);
                    nm[px].copy_from_slice(&[128, 128, 255, 255]);
                    continue;
                };
                let ot = near.tri as usize;
                let oc = self.tris[ot].map(|v| self.pos[v as usize]);
                let ow = crate::remesh::closest(p, oc[0], oc[1], oc[2]).1;
                let ouv: [Vec2; 3] = std::array::from_fn(|k| Vec2::from(self.old.uv[ot * 3 + k]));
                let at = ouv[0] * ow[0] + ouv[1] * ow[1] + ouv[2] * ow[2];
                let layer = self.old.material_of(ot).min(self.old.layers - 1) as usize;
                let read = |map: usize| -> [f32; 4] {
                    let (start, s) = reads[map][layer];
                    bilinear(&self.old.maps[map][start..start + (s * s * 4) as usize], s, at)
                };
                let c = read(0);
                let r = read(1);
                let m = read(2);
                // The normal: out of the old triangle's frame, through the world, into the new one's.
                let mut ts = Vec3::new(m[0] / 255.0 * 2.0 - 1.0, m[1] / 255.0 * 2.0 - 1.0, m[2] / 255.0 * 2.0 - 1.0).normalize_or(Vec3::Z);
                let n_old = (self.nrm[self.tris[ot][0] as usize] * ow[0] + self.nrm[self.tris[ot][1] as usize] * ow[1] + self.nrm[self.tris[ot][2] as usize] * ow[2]).normalize_or(Vec3::Z);
                let new_uv: [Vec2; 3] = std::array::from_fn(|k| Vec2::from(uv[t * 3 + k]));
                if let (Some(to), Some(tn)) = (tangent(oc, ouv).and_then(|t| frame(n_old, t)), tangent(corners, new_uv).and_then(|t| frame(n_new, t))) {
                    let world = to.0 * ts.x + to.1 * ts.y + n_old * ts.z;
                    ts = Vec3::new(world.dot(tn.0), world.dot(tn.1), world.dot(n_new)).normalize_or(Vec3::Z);
                }
                let byte = |x: f32| (x + 0.5).clamp(0.0, 255.0) as u8;
                b[px.clone()].copy_from_slice(&[byte(c[0]), byte(c[1]), byte(c[2]), byte(c[3])]);
                o[px.clone()].copy_from_slice(&[byte(r[0]), byte(r[1]), byte(r[2]), 255]);
                nm[px].copy_from_slice(&[byte((ts.x * 0.5 + 0.5) * 255.0), byte((ts.y * 0.5 + 0.5) * 255.0), byte((ts.z * 0.5 + 0.5) * 255.0), 255]);
            }
            let rows = done.fetch_add(1, Ordering::Relaxed) + 1;
            if rows % 64 == 0 {
                (ctl.say)(0.2 + 0.7 * rows as f32 / side as f32);
            }
            Ok::<(), Stop>(())
        })?;
        (ctl.say)(0.9);
        drop(ids);
        let skin = Skin::baked([base, orm, normal], side, uv, tris.clone()).map_err(|e| Stop::Failed(format!("{e:#}")))?;
        (ctl.say)(1.0);
        Ok(skin)
    }
}

/// Lays the old painting on the new `mesh` (the worker's last step of a remesh, a decimate or a cut): its skin is made, from `from` to `to` of the progress.
/// `old_pos` and `old_tris` are the model the painting was made for.
pub fn keep(old: &Skin, old_pos: &[Vec3], old_tris: &[[u32; 3]], mesh: &mut crate::mesh::SculptMesh, cancel: &std::sync::atomic::AtomicBool, say: &(dyn Fn(f32) + Sync), from: f32, to: f32) -> Result<(), Stop> {
    let scaled = |f: f32| say(from + (to - from) * f);
    let ctl = Ctl { say: &scaled, cancel };
    let baker = Rebaker::new(old, old_pos, old_tris)?;
    mesh.skin = Some(Arc::new(baker.bake(&mesh.pos, &mesh.tris, &ctl)?));
    Ok(())
}

/// A map read at `uv` (wrapping, as a repeating map does), the four nearest texels blended.
fn bilinear(map: &[u8], side: u32, uv: Vec2) -> [f32; 4] {
    let s = side as f32;
    let (fx, fy) = (uv.x.rem_euclid(1.0) * s - 0.5, uv.y.rem_euclid(1.0) * s - 0.5);
    let (x0, y0) = (fx.floor(), fy.floor());
    let (tx, ty) = (fx - x0, fy - y0);
    let wrap = |v: f32| (v as i64).rem_euclid(side as i64) as usize;
    let (xa, xb, ya, yb) = (wrap(x0), wrap(x0 + 1.0), wrap(y0), wrap(y0 + 1.0));
    let at = |x: usize, y: usize, c: usize| map[(y * side as usize + x) * 4 + c] as f32;
    std::array::from_fn(|c| {
        let top = at(xa, ya, c) * (1.0 - tx) + at(xb, ya, c) * tx;
        let bottom = at(xa, yb, c) * (1.0 - tx) + at(xb, yb, c) * tx;
        top * (1.0 - ty) + bottom * ty
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::SculptMesh;
    use crate::skinundo_tests::painted;
    use std::sync::atomic::AtomicBool;

    fn quiet() -> (impl Fn(f32) + Sync, AtomicBool) {
        (|_: f32| {}, AtomicBool::new(false))
    }

    /// The area of a triangle in the flat map, in texels squared.
    fn flat_area(uv: &[[f32; 2]], t: usize, side: u32) -> f32 {
        let q: [Vec2; 3] = std::array::from_fn(|k| Vec2::from(uv[t * 3 + k]) * side as f32);
        (q[1] - q[0]).perp_dot(q[2] - q[0]).abs() * 0.5
    }

    #[test]
    fn the_unwrap_keeps_every_triangle_inside_the_map_and_off_every_other() {
        let m = SculptMesh::icosphere(4, 1.0);
        let (say, cancel) = quiet();
        let side = 1024;
        let uv = unwrap(&m.pos, &m.tris, side, &Ctl { say: &say, cancel: &cancel }).unwrap().uv;
        assert!(uv.iter().all(|q| q[0] >= 0.0 && q[0] <= 1.0 && q[1] >= 0.0 && q[1] <= 1.0), "a corner is off the map");
        // No texel is covered by the middle of two triangles: the charts don't overlap.
        let ids = cover(&uv, &m.tris, side);
        let mut covered = 0usize;
        for t in 0..m.tris.len() {
            let q: [Vec2; 3] = std::array::from_fn(|k| Vec2::from(uv[t * 3 + k]) * side as f32);
            let c = (q[0] + q[1] + q[2]) / 3.0;
            let got = ids[c.y as usize * side as usize + c.x as usize].load(Ordering::Relaxed);
            assert!(got != 0, "a triangle's own middle isn't covered");
            covered += (got as usize == t + 1) as usize;
        }
        assert!(covered * 10 > m.tris.len() * 9, "a triangle's middle should be its own: {covered} of {}", m.tris.len());
        // The packing uses a fair share of the map: texels a triangle covers, over all of them.
        let used: f32 = (0..m.tris.len()).map(|t| flat_area(&uv, t, side)).sum();
        assert!(used > (side * side) as f32 * 0.2, "only {:.0}% of the map is used", used / (side * side) as f32 * 100.0);
        // The texels of one size everywhere on a sphere: no triangle is much smaller or bigger than its neighbours in the flat.
        let areas: Vec<f32> = (0..m.tris.len()).map(|t| flat_area(&uv, t, side)).collect();
        let mean = used / areas.len() as f32;
        assert!(areas.iter().all(|&a| a > mean * 0.05 && a < mean * 4.0));
    }

    /// The area of a triangle's UVs, signed in the picture's own way up (v counts down, so a triangle seen from outside that goes round anticlockwise is positive).
    fn uv_area(uv: &[[f32; 2]]) -> f32 {
        let (a, b, c) = (Vec2::from(uv[0]), Vec2::from(uv[1]), Vec2::from(uv[2]));
        -0.5 * (b - a).perp_dot(c - a)
    }

    #[test]
    fn a_ball_unwraps_into_charts_that_never_fold_over_or_mirror() {
        let m = SculptMesh::icosphere(3, 1.0);
        let (say, cancel) = quiet();
        let got = unwrap(&m.pos, &m.tris, 2048, &Ctl { say: &say, cancel: &cancel }).unwrap();
        assert_eq!(got.uv.len(), m.tris.len() * 3);
        assert!(got.charts >= 4 && got.charts < 120, "{} charts", got.charts);
        // Every triangle faces the way its UVs wind: an outward triangle goes round the same way in the picture as it does seen from outside, so a map isn't mirrored.
        for (t, tri) in m.tris.iter().enumerate() {
            let [a, b, c] = tri.map(|i| m.pos[i as usize]);
            assert!(uv_area(&got.uv[t * 3..t * 3 + 3]) * (b - a).cross(c - a).dot(a + b + c).signum() > 0.0, "triangle {t} is mirrored or folded");
        }
    }

    /// Texels per unit of surface are alike on every chart: a triangle of the same size has the same area in the picture wherever it is.
    #[test]
    fn every_chart_has_the_same_scale() {
        // Two flat squares facing away from each other, one twice the size of the other: the picture's area is as the surface's.
        let pos = vec![
            Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 0.0, 0.0), Vec3::new(1.0, 1.0, 0.0), Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, 0.0, 5.0), Vec3::new(2.0, 0.0, 5.0), Vec3::new(2.0, 2.0, 5.0), Vec3::new(0.0, 2.0, 5.0),
        ];
        let tris = vec![[0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7]];
        let (say, cancel) = quiet();
        let got = unwrap(&pos, &tris, 1024, &Ctl { say: &say, cancel: &cancel }).unwrap();
        assert_eq!(got.charts, 2);
        let small = uv_area(&got.uv[0..3]).abs() + uv_area(&got.uv[3..6]).abs();
        let big = uv_area(&got.uv[6..9]).abs() + uv_area(&got.uv[9..12]).abs();
        assert!((big / small - 4.0).abs() < 0.05, "areas {small} and {big}");
    }

    /// A chart is turned to its tightest box: a square tilted a third of the way round takes up no more of the map than one that sits square.
    #[test]
    fn a_tilted_chart_is_turned_to_a_tight_box() {
        let (c, s) = (0.5f32.cos(), 0.5f32.sin());
        let at = |x: f32, y: f32| Vec3::new(x * c - y * s, x * s + y * c, 0.0);
        let pos = vec![at(0.0, 0.0), at(4.0, 0.0), at(4.0, 1.0), at(0.0, 1.0)];
        let tris = vec![[0, 1, 2], [0, 2, 3]];
        let (say, cancel) = quiet();
        let got = unwrap(&pos, &tris, 1024, &Ctl { say: &say, cancel: &cancel }).unwrap();
        let (lo, hi) = got.uv.iter().fold((Vec2::splat(f32::MAX), Vec2::splat(f32::MIN)), |(lo, hi), q| (lo.min(Vec2::from(*q)), hi.max(Vec2::from(*q))));
        let box_area = (hi.x - lo.x) * (hi.y - lo.y);
        let used = uv_area(&got.uv[0..3]).abs() + uv_area(&got.uv[3..6]).abs();
        assert!(used / box_area > 0.9, "the chart fills {:.0}% of its box", used / box_area * 100.0);
    }

    #[test]
    fn blank_slots_and_nothing_at_all_are_fine() {
        let pos = vec![Vec3::ZERO, Vec3::X, Vec3::Y];
        let (say, cancel) = quiet();
        let ctl = Ctl { say: &say, cancel: &cancel };
        let got = unwrap(&pos, &[[0, 1, 2], [1, 1, 1]], 512, &ctl).unwrap();
        assert_eq!(&got.uv[3..], &[[0.0; 2]; 3]);
        assert_eq!(unwrap(&[], &[], 512, &ctl).unwrap().uv.len(), 0);
    }

    /// A model of every kind of surface the maps are read from: the colour of a re-baked point is the colour of the old surface under it.
    #[test]
    fn a_baked_sphere_reads_the_old_colours_where_the_new_points_sit() {
        let old = painted(4);
        let skin = old.skin().unwrap().clone();
        let (say, cancel) = quiet();
        let ctl = Ctl { say: &say, cancel: &cancel };
        // A coarser and a finer sphere, the same shape.
        for level in [2u32, 5] {
            let new = SculptMesh::icosphere(level, 1.0);
            let rb = Rebaker::new(&skin, &old.pos, &old.tris).unwrap();
            let baked = rb.bake(&new.pos, &new.tris, &ctl).unwrap();
            assert_eq!(baked.uv.len(), new.tris.len() * 3);
            assert!(baked.side >= 512);
            // The centre of each new triangle: the old surface's colour there, by the old UVs, against what the new map holds at the new UVs.
            let mut worst = 0.0f32;
            let step = (new.tris.len() / 200).max(1);
            for t in (0..new.tris.len()).step_by(step) {
                let tri = new.tris[t];
                let c = (new.pos[tri[0] as usize] + new.pos[tri[1] as usize] + new.pos[tri[2] as usize]) / 3.0;
                let near = rb.bvh.nearest(c, 10.0, |_| false).unwrap();
                let ot = near.tri as usize;
                let oc = old.tris[ot].map(|v| old.pos[v as usize]);
                let w = crate::remesh::closest(c, oc[0], oc[1], oc[2]).1;
                let ouv: Vec2 = (0..3).map(|k| Vec2::from(skin.uv[ot * 3 + k]) * w[k]).sum();
                let want = bilinear(&skin.maps[0][..(skin.side * skin.side * 4) as usize], skin.side, ouv);
                let nuv: Vec2 = (0..3).map(|k| Vec2::from(baked.uv[t * 3 + k]) / 3.0).sum();
                let got = bilinear(&baked.maps[0][..(baked.side * baked.side * 4) as usize], baked.side, nuv);
                worst = worst.max((0..3).map(|k| (want[k] - got[k]).abs()).fold(0.0, f32::max));
            }
            // The gradient changes by 255 over the 32 texel picture; a few texels of slack for the centre not being the nearest point exactly.
            assert!(worst < 40.0, "level {level}: the colours are off by up to {worst}");
        }
    }

    #[test]
    fn a_flat_normal_map_stays_flat_on_the_new_surface() {
        let old = painted(3);
        let skin = old.skin().unwrap().clone();
        let (say, cancel) = quiet();
        let new = SculptMesh::icosphere(4, 1.0);
        let baked = Rebaker::new(&skin, &old.pos, &old.tris).unwrap().bake(&new.pos, &new.tris, &Ctl { say: &say, cancel: &cancel }).unwrap();
        let normal = &baked.maps[2][..(baked.side * baked.side * 4) as usize];
        let flat = normal.chunks_exact(4).filter(|p| (p[0] as i32 - 128).abs() < 24 && (p[1] as i32 - 128).abs() < 24 && p[2] > 230).count();
        assert!(flat * 10 > normal.len() / 4 * 8, "most of the normal map should still be flat: {flat} of {}", normal.len() / 4);
    }

    /// A normal map that leans one way over the whole of the old model still leans the same way in the world after the bake, though the new
    /// triangles' UVs run another way across the surface (so the tangent space it is read in turned).
    #[test]
    fn a_tilted_normal_map_points_the_same_way_in_the_world_after_a_bake() {
        let old = crate::skinundo_tests::painted_with(5, Some([200, 128, 220]));
        let skin = old.skin().unwrap().clone();
        let (say, cancel) = quiet();
        let new = SculptMesh::icosphere(3, 1.0);
        let rb = Rebaker::new(&skin, &old.pos, &old.tris).unwrap();
        let baked = rb.bake(&new.pos, &new.tris, &Ctl { say: &say, cancel: &cancel }).unwrap();
        let (old_nrm, new_nrm) = (vertex_normals(&old.pos, &old.tris), vertex_normals(&new.pos, &new.tris));
        let (mut tested, mut worst) = (0, 1.0f32);
        for t in 0..new.tris.len() {
            let tri = new.tris[t];
            let corners = tri.map(|v| new.pos[v as usize]);
            let c = (corners[0] + corners[1] + corners[2]) / 3.0;
            // The front of the sphere, where the old UVs (a plain projection) don't fold.
            if c.z < 0.5 {
                continue;
            }
            let n_new = (new_nrm[tri[0] as usize] + new_nrm[tri[1] as usize] + new_nrm[tri[2] as usize]).normalize();
            let uv: [Vec2; 3] = std::array::from_fn(|k| Vec2::from(baked.uv[t * 3 + k]));
            let Some((tn, bn)) = tangent(corners, uv).and_then(|tt| frame(n_new, tt)) else { continue };
            let at: Vec2 = (uv[0] + uv[1] + uv[2]) / 3.0;
            let m = bilinear(&baked.maps[2][..(baked.side * baked.side * 4) as usize], baked.side, at);
            let ts = Vec3::new(m[0] / 255.0 * 2.0 - 1.0, m[1] / 255.0 * 2.0 - 1.0, m[2] / 255.0 * 2.0 - 1.0);
            let got = tn * ts.x + bn * ts.y + n_new * ts.z;
            // What the old model says there.
            let near = rb.bvh.nearest(c, 10.0, |_| false).unwrap();
            let ot = near.tri as usize;
            let oc = old.tris[ot].map(|v| old.pos[v as usize]);
            let w = crate::remesh::closest(c, oc[0], oc[1], oc[2]).1;
            let ouv: [Vec2; 3] = std::array::from_fn(|k| Vec2::from(skin.uv[ot * 3 + k]));
            let n_old = (old_nrm[old.tris[ot][0] as usize] * w[0] + old_nrm[old.tris[ot][1] as usize] * w[1] + old_nrm[old.tris[ot][2] as usize] * w[2]).normalize();
            let Some((to, bo)) = tangent(oc, ouv).and_then(|tt| frame(n_old, tt)) else { continue };
            let ots = Vec3::new(200.0 / 255.0 * 2.0 - 1.0, 128.0 / 255.0 * 2.0 - 1.0, 220.0 / 255.0 * 2.0 - 1.0).normalize();
            let want = to * ots.x + bo * ots.y + n_old * ots.z;
            worst = worst.min(got.normalize().dot(want.normalize()));
            tested += 1;
        }
        assert!(tested > 20, "only {tested} triangles were checked");
        assert!(worst > 0.97, "a normal came out {:.1} degrees from where it should", worst.acos().to_degrees());
    }

    #[test]
    fn a_baked_skin_saves_and_opens_as_the_same_maps() {
        let old = painted(3);
        let skin = old.skin().unwrap().clone();
        let (say, cancel) = quiet();
        let new = SculptMesh::icosphere(3, 1.0);
        let baked = Rebaker::new(&skin, &old.pos, &old.tris).unwrap().bake(&new.pos, &new.tris, &Ctl { say: &say, cancel: &cancel }).unwrap();
        let again = Skin::build(&baked.painting(), new.tris.clone()).unwrap();
        assert_eq!(again.side, baked.side);
        assert_eq!(again.maps[0], baked.maps[0]);
        assert_eq!(again.maps[1], baked.maps[1]);
        assert_eq!(again.maps[2], baked.maps[2]);
    }

    #[test]
    fn a_stopped_bake_stops() {
        let old = painted(3);
        let skin = old.skin().unwrap().clone();
        let (say, cancel) = quiet();
        cancel.store(true, Ordering::Relaxed);
        let new = SculptMesh::icosphere(3, 1.0);
        let r = Rebaker::new(&skin, &old.pos, &old.tris).unwrap().bake(&new.pos, &new.tris, &Ctl { say: &say, cancel: &cancel });
        assert!(matches!(r, Err(Stop::Cancelled)));
    }
}
