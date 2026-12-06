//! Trace: an outline drawn round something (a picture laid on a view, most often) made into a slab of clay. The outline is a closed curve
//! in a plane; inside it the plane is filled with even triangles (`cap.rs`), and each point inside is lifted off the plane and dropped below
//! it by the same height, so the top and the bottom meet at the outline. The height rises from nothing at the outline to the whole thickness
//! a little way in, along a quarter of an ellipse, so the edge is round and the middle flat; a wide rounding makes the whole of it a pillow.
//! Puff blends that towards the outline blown up like a balloon (`inflate`): the height is the square root of a membrane pushed up evenly
//! and held down at the outline, so a circle becomes a ball and every part of a shape is as round as it is wide, a body fat and its legs
//! thin, with no crease along the middle as a rounding wider than the shape leaves. Straight (`prism`), for cutting all the way through a
//! model, it is the outline pushed straight up and down, flat on top and underneath, its sides in rows of even triangles.
//! GPU-free. The slab is built in the plane z = 0, the outline's `x` and `y` as they are, and the caller moves it where it belongs.

use std::collections::{HashMap, HashSet};

use glam::{Vec2, Vec3};
use rayon::prelude::*;

use crate::curve::{self, CurvePt};
use crate::rings::Solid;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Params {
    /// How thick the slab is, top to bottom.
    pub thickness: f32,
    /// How far in from the outline the edge rounds over before the top is flat. Wider than the slab reaches in, it is a pillow.
    pub round: f32,
    /// How many points go round the outline; the triangles inside are as big as the pieces of it.
    pub detail: u32,
    /// From 0 (the slab as `round` makes it) to 1 (blown up like a balloon, as thick as `thickness` at its fullest).
    pub puff: f32,
    /// Straight up and down sides and a flat top and bottom, `round` and `puff` aside: what cuts all the way through a model. The sides are
    /// rows of triangles about as tall as the outline's pieces are long, so what a Boolean keeps of them is even rather than long slivers.
    pub straight: bool,
}

impl Default for Params {
    fn default() -> Params {
        Params { thickness: 0.2, round: 0.1, detail: 256, puff: 0.0, straight: false }
    }
}

/// The most triangles a trace is let to ask for.
pub const MAX_TRIS: usize = 4_000_000;

/// Whether the segments `a`-`b` and `c`-`d` cross (touching at an end doesn't count).
fn crosses(a: Vec2, b: Vec2, c: Vec2, d: Vec2) -> bool {
    let side = |p: Vec2, q: Vec2, r: Vec2| (q - p).perp_dot(r - p);
    let (d1, d2, d3, d4) = (side(c, d, a), side(c, d, b), side(a, b, c), side(a, b, d));
    ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0)) && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
}

/// Whether a closed outline crosses itself anywhere. Each piece is only tried against those whose boxes it overlaps, sorted along x.
pub fn crosses_itself(ring: &[Vec2]) -> bool {
    let n = ring.len();
    let mut spans: Vec<(f32, f32, usize)> = (0..n).map(|i| {
        let (a, b) = (ring[i], ring[(i + 1) % n]);
        (a.x.min(b.x), a.x.max(b.x), i)
    }).collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (k, &(_, hi, i)) in spans.iter().enumerate() {
        for &(lo2, _, j) in &spans[k + 1..] {
            if lo2 > hi {
                break;
            }
            // Pieces that share an end can't cross.
            if (i + 1) % n == j || (j + 1) % n == i || i == j {
                continue;
            }
            if crosses(ring[i], ring[(i + 1) % n], ring[j], ring[(j + 1) % n]) {
                return true;
            }
        }
    }
    false
}

/// Twice the signed area of a closed outline: positive when it goes round anticlockwise.
fn area2(ring: &[Vec2]) -> f32 {
    (0..ring.len()).map(|i| ring[i].perp_dot(ring[(i + 1) % ring.len()])).sum()
}

/// How far `p` is from the nearest piece of the outline.
fn distance(ring: &[Vec2], p: Vec2) -> f32 {
    let n = ring.len();
    let mut best = f32::MAX;
    for i in 0..n {
        let (a, b) = (ring[i], ring[(i + 1) % n]);
        let ab = b - a;
        let t = ((p - a).dot(ab) / ab.length_squared().max(1e-30)).clamp(0.0, 1.0);
        best = best.min((a + ab * t - p).length_squared());
    }
    best.sqrt()
}

/// The slab's height above the plane at `d` in from the outline: a quarter of an ellipse `w` wide and `half` high, then flat.
fn height(d: f32, w: f32, half: f32) -> f32 {
    let t = 1.0 - (d / w.max(1e-12)).min(1.0);
    half * (1.0 - t * t).max(0.0).sqrt()
}

/// Splits every edge that joins two points of the outline that aren't next to each other on it (a chord) at its middle, so every triangle
/// has a point inside: the top and the bottom share only the outline, and no edge has more than the two faces it should.
fn split_chords(pts: &mut Vec<Vec2>, tris: &mut Vec<[u32; 3]>, ring: usize) {
    let outline_edge = |a: u32, b: u32| {
        let (a, b) = (a as usize, b as usize);
        a < ring && b < ring && ((a + 1) % ring == b || (b + 1) % ring == a)
    };
    loop {
        let mut chords: HashSet<(u32, u32)> = HashSet::new();
        for t in tris.iter() {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                if (a as usize) < ring && (b as usize) < ring && !outline_edge(a, b) {
                    chords.insert((a.min(b), a.max(b)));
                }
            }
        }
        if chords.is_empty() {
            return;
        }
        let mut mid: HashMap<(u32, u32), u32> = HashMap::new();
        for &(a, b) in &chords {
            pts.push((pts[a as usize] + pts[b as usize]) * 0.5);
            mid.insert((a, b), pts.len() as u32 - 1);
        }
        let mut out = Vec::with_capacity(tris.len() + chords.len() * 2);
        for t in tris.iter() {
            // A triangle with one of them is cut in two from the middle of it to the corner across; with more than one, the first goes now
            // and the rest on the next pass.
            let cut = (0..3).find_map(|k| mid.get(&(t[k].min(t[(k + 1) % 3]), t[k].max(t[(k + 1) % 3]))).map(|&m| (k, m)));
            match cut {
                Some((k, m)) => {
                    let (a, b, c) = (t[k], t[(k + 1) % 3], t[(k + 2) % 3]);
                    out.push([a, m, c]);
                    out.push([m, b, c]);
                }
                None => out.push(*t),
            }
        }
        *tris = out;
    }
}

/// The height of the outline blown up like a balloon at each point inside, as a share of its fullest. The membrane `u` is held at nothing
/// on the outline and pushed up evenly inside (its Laplacian -4, so a circle of radius r gives r^2 less the distance from the middle
/// squared), and the height is its square root: a circle makes a ball. Solved over the cap's own triangles with the cotangent weights
/// (a weight under nothing, from a blunt triangle, is taken as nothing so the membrane can't dip), by conjugate gradients from a guess
/// made of the distance in. `pts[..n]` are the outline's points, held at nothing; `d` is each inside point's distance in.
fn inflate(pts: &[Vec2], tris: &[[u32; 3]], n: usize, d: &[f32]) -> Vec<f32> {
    let m = pts.len() - n;
    if m == 0 {
        return Vec::new();
    }
    // The weights, each edge between two inside points once, and each inside point's own (the sum of its edges', the outline's too)
    // and its share of the area.
    let mut w: HashMap<(u32, u32), f32> = HashMap::with_capacity(tris.len() * 2);
    let mut diag = vec![0.0f32; m];
    let mut area = vec![0.0f32; m];
    for t in tris {
        let q = [pts[t[0] as usize], pts[t[1] as usize], pts[t[2] as usize]];
        let a2 = (q[1] - q[0]).perp_dot(q[2] - q[0]).abs();
        if !(a2 > 0.0) {
            continue;
        }
        for k in 0..3 {
            // The edge across from corner k, and the cotangent of the angle at k.
            let (i, j) = (t[(k + 1) % 3], t[(k + 2) % 3]);
            let (u, v) = (q[(k + 1) % 3] - q[k], q[(k + 2) % 3] - q[k]);
            let c = 0.5 * u.dot(v) / a2;
            for &x in &[i, j] {
                if x as usize >= n {
                    diag[x as usize - n] += c;
                }
            }
            if i as usize >= n && j as usize >= n {
                *w.entry((i.min(j), i.max(j))).or_insert(0.0) += c;
            }
            if t[k] as usize >= n {
                area[t[k] as usize - n] += a2 / 6.0;
            }
        }
    }
    // Negative weights dropped, from the edge and from the points' own.
    let mut adj: Vec<Vec<(u32, f32)>> = vec![Vec::new(); m];
    for (&(i, j), &c) in &w {
        if c < 0.0 {
            diag[i as usize - n] -= c;
            diag[j as usize - n] -= c;
        } else {
            adj[i as usize - n].push((j - n as u32, c));
            adj[j as usize - n].push((i - n as u32, c));
        }
    }
    for x in diag.iter_mut() {
        *x = x.max(1e-12);
    }
    let mul = |x: &[f32], out: &mut [f32]| {
        out.par_iter_mut().enumerate().for_each(|(i, o)| *o = diag[i] * x[i] - adj[i].iter().map(|&(j, c)| c * x[j as usize]).sum::<f32>());
    };
    let dot = |a: &[f32], b: &[f32]| a.par_iter().zip(b).map(|(x, y)| *x as f64 * *y as f64).sum::<f64>();
    let b: Vec<f32> = area.iter().map(|a| 4.0 * a).collect();
    // A guess: a circle's membrane, d (2 D - d) with D the deepest point's distance in.
    let deep = d.iter().copied().fold(0.0f32, f32::max);
    let mut x: Vec<f32> = d.iter().map(|&d| d * (2.0 * deep - d)).collect();
    let mut r = vec![0.0f32; m];
    mul(&x, &mut r);
    r.iter_mut().zip(&b).for_each(|(r, b)| *r = b - *r);
    let mut z: Vec<f32> = r.iter().zip(&diag).map(|(r, d)| r / d).collect();
    let mut pdir = z.clone();
    let mut ap = vec![0.0f32; m];
    let mut rz = dot(&r, &z);
    let stop = dot(&b, &b) * 1e-10;
    for _ in 0..4 * m.max(64) {
        if dot(&r, &r) <= stop {
            break;
        }
        mul(&pdir, &mut ap);
        let alpha = (rz / dot(&pdir, &ap).max(1e-300)) as f32;
        x.par_iter_mut().zip(&pdir).for_each(|(x, p)| *x += alpha * p);
        r.par_iter_mut().zip(&ap).for_each(|(r, a)| *r -= alpha * a);
        z.par_iter_mut().zip(r.par_iter().zip(&diag)).for_each(|(z, (r, d))| *z = r / d);
        let rz2 = dot(&r, &z);
        let beta = (rz2 / rz.max(1e-300)) as f32;
        rz = rz2;
        pdir.par_iter_mut().zip(&z).for_each(|(p, z)| *p = z + beta * *p);
    }
    let h: Vec<f32> = x.iter().map(|u| u.max(0.0).sqrt()).collect();
    let top = h.iter().copied().fold(0.0f32, f32::max).max(1e-12);
    h.iter().map(|h| h / top).collect()
}

/// The slab for the closed outline through `outline` (its points' `x` and `y`; `z` is ignored), or why there isn't one.
pub fn build(outline: &[CurvePt], p: &Params) -> Result<Solid, String> {
    if outline.len() < 3 {
        return Err("An outline needs three points".into());
    }
    let flat: Vec<CurvePt> = outline.iter().map(|c| CurvePt { p: Vec3::new(c.p.x, c.p.y, 0.0), ..*c }).collect();
    let around = curve::length(&flat, true);
    if !(around > 0.0) {
        return Err("The outline has no size".into());
    }
    let step = around / p.detail.max(12) as f32;
    let mut ring: Vec<Vec2> = curve::sample_loop(&flat, step).iter().map(|s| Vec2::new(s.p.x, s.p.y)).collect();
    // Points that fell on top of one another (a corner sampled twice) are one.
    ring.dedup_by(|a, b| a.distance(*b) < step * 1e-3);
    while ring.len() > 3 && ring[0].distance(ring[ring.len() - 1]) < step * 1e-3 {
        ring.pop();
    }
    if ring.len() < 3 {
        return Err("The outline has no size".into());
    }
    if crosses_itself(&ring) {
        return Err("The outline crosses itself: move a point so it goes round without crossing".into());
    }
    let a2 = area2(&ring);
    if a2.abs() < step * step {
        return Err("The outline has no area inside it".into());
    }
    // About two triangles a point inside, on top and again underneath.
    let inside = a2.abs() * 0.5 / (0.433 * step * step);
    if inside * 4.0 > MAX_TRIS as f32 {
        return Err("That would be too many triangles: lower the detail".into());
    }
    // Anticlockwise, so the top faces +z.
    if a2 < 0.0 {
        ring.reverse();
    }
    let n = ring.len();
    let ring3: Vec<Vec3> = ring.iter().map(|q| Vec3::new(q.x, q.y, 0.0)).collect();
    let cap = crate::cap::cap(&ring3, &[], true, step, 1.0, &HashSet::new()).ok_or_else(|| "Couldn't fill the outline".to_string())?;
    let mut pts: Vec<Vec2> = ring.clone();
    pts.extend(cap.extra.iter().map(|q| Vec2::new(q.x, q.y)));
    let mut tris = cap.tris;
    split_chords(&mut pts, &mut tris, n);
    // The cap's triangles face whichever way it chose: the top's face +z.
    let up: f32 = tris.iter().map(|t| (pts[t[1] as usize] - pts[t[0] as usize]).perp_dot(pts[t[2] as usize] - pts[t[0] as usize])).sum();
    if up < 0.0 {
        for t in &mut tris {
            t.swap(1, 2);
        }
    }
    if p.straight {
        if inside * 2.0 + (n * 2) as f32 * (p.thickness / step).ceil() > MAX_TRIS as f32 {
            return Err("That would be too many triangles: lower the detail".into());
        }
        return Ok(prism(ring3, &pts, &tris, step, p.thickness));
    }
    let half = p.thickness * 0.5;
    let dist: Vec<f32> = pts[n..].par_iter().map(|&q| distance(&ring, q)).collect();
    let mut heights: Vec<f32> = dist.iter().map(|&d| height(d, p.round, half)).collect();
    let puff = p.puff.clamp(0.0, 1.0);
    if puff > 0.0 {
        let full = inflate(&pts, &tris, n, &dist);
        heights.iter_mut().zip(&full).for_each(|(h, f)| *h += (f * half - *h) * puff);
    }
    let inner = pts.len() - n;
    let mut s = Solid { pos: Vec::with_capacity(n + inner * 2), tris: Vec::with_capacity(tris.len() * 2) };
    s.pos.extend(ring3);
    s.pos.extend(pts[n..].iter().zip(&heights).map(|(q, &h)| Vec3::new(q.x, q.y, h)));
    s.pos.extend(pts[n..].iter().zip(&heights).map(|(q, &h)| Vec3::new(q.x, q.y, -h)));
    // Underneath, a point inside is the one above it, `inner` further on; the outline is shared.
    let below = |v: u32| if (v as usize) < n { v } else { v + inner as u32 };
    s.tris.extend(tris.iter().copied());
    s.tris.extend(tris.iter().map(|t| [below(t[0]), below(t[2]), below(t[1])]));
    Ok(s)
}

/// The straight-sided slab: the outline `ring` (anticlockwise) at the top and at the bottom, the filled outline (`pts`, `tris`, the ring
/// first, facing +z) flat on both, and between them rows of quads as near square as `step` allows.
fn prism(ring: Vec<Vec3>, pts: &[Vec2], tris: &[[u32; 3]], step: f32, thickness: f32) -> Solid {
    let n = ring.len();
    let half = thickness * 0.5;
    let rows = ((thickness / step).ceil() as usize).max(1);
    let inner = pts.len() - n;
    let mut s = Solid { pos: Vec::with_capacity(n * (rows + 1) + inner * 2), tris: Vec::with_capacity(tris.len() * 2 + n * rows * 2) };
    // Level k of the ring is points k n onwards, from the top (k = 0) down; then the inside points on top, then underneath.
    for k in 0..=rows {
        let z = half - thickness * k as f32 / rows as f32;
        s.pos.extend(ring.iter().map(|q| Vec3::new(q.x, q.y, z)));
    }
    let (top, bottom) = ((n * (rows + 1)) as u32, (n * (rows + 1) + inner) as u32);
    s.pos.extend(pts[n..].iter().map(|q| Vec3::new(q.x, q.y, half)));
    s.pos.extend(pts[n..].iter().map(|q| Vec3::new(q.x, q.y, -half)));
    let up = |v: u32| if (v as usize) < n { v } else { v - n as u32 + top };
    let down = |v: u32| if (v as usize) < n { v + (n * rows) as u32 } else { v - n as u32 + bottom };
    s.tris.extend(tris.iter().map(|t| [up(t[0]), up(t[1]), up(t[2])]));
    s.tris.extend(tris.iter().map(|t| [down(t[0]), down(t[2]), down(t[1])]));
    // Going round anticlockwise, outside is on the right: each quad from the level above (a) to the one below (b) faces out.
    for k in 0..rows {
        for i in 0..n {
            let j = (i + 1) % n;
            let (ai, aj, bi, bj) = ((k * n + i) as u32, (k * n + j) as u32, ((k + 1) * n + i) as u32, ((k + 1) * n + j) as u32);
            s.tris.push([bi, bj, aj]);
            s.tris.push([bi, aj, ai]);
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rings::is_closed;

    fn outline(pts: &[(f32, f32)]) -> Vec<CurvePt> {
        pts.iter().map(|&(x, y)| CurvePt { sharp: true, ..CurvePt::at(Vec3::new(x, y, 0.0), 0.0) }).collect()
    }

    /// A C shape, which a lathe couldn't make: a square with a bite out of its right side.
    fn c_shape() -> Vec<CurvePt> {
        outline(&[(0.0, 0.0), (2.0, 0.0), (2.0, 0.6), (0.8, 0.6), (0.8, 1.4), (2.0, 1.4), (2.0, 2.0), (0.0, 2.0)])
    }

    #[test]
    fn a_traced_outline_is_a_closed_slab_as_thick_as_asked_that_faces_out() {
        for pts in [c_shape(), c_shape().into_iter().rev().collect()] {
            let s = build(&pts, &Params { thickness: 0.3, round: 0.1, detail: 200, puff: 0.0, straight: false }).unwrap();
            assert!(is_closed(&s.tris), "every edge has two faces, one each way");
            assert!(s.volume() > 0.0, "it faces out");
            let (lo, hi) = (s.pos.iter().map(|p| p.z).fold(f32::MAX, f32::min), s.pos.iter().map(|p| p.z).fold(f32::MIN, f32::max));
            assert!((hi - 0.15).abs() < 1e-3 && (lo + 0.15).abs() < 1e-3, "{lo} to {hi}");
            // About its area times its thickness, a little less for the rounded edge.
            let full = (4.0 - 1.2 * 0.8) * 0.3;
            assert!(s.volume() < full as f64 && s.volume() > full as f64 * 0.85, "{} against {full}", s.volume());
            // Nothing inside the bite.
            assert!(!s.pos.iter().any(|p| p.x > 0.85 && p.y > 0.65 && p.y < 1.35));
        }
    }

    #[test]
    fn rounding_wider_than_the_slab_makes_a_pillow() {
        let square = outline(&[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]);
        let crisp = build(&square, &Params { thickness: 0.2, round: 0.02, detail: 160, puff: 0.0, straight: false }).unwrap();
        let pillow = build(&square, &Params { thickness: 0.2, round: 0.5, detail: 160, puff: 0.0, straight: false }).unwrap();
        assert!(is_closed(&pillow.tris));
        assert!(pillow.volume() < crisp.volume() * 0.8, "{} against {}", pillow.volume(), crisp.volume());
        // The pillow is only its whole thickness in the very middle.
        let near_top = |s: &Solid| s.pos.iter().filter(|p| p.z > 0.099).count() as f32 / s.pos.len() as f32;
        assert!(near_top(&pillow) < 0.05 && near_top(&crisp) > 0.3, "{} {}", near_top(&pillow), near_top(&crisp));
    }

    #[test]
    fn a_circle_puffed_all_the_way_is_a_ball() {
        let circle: Vec<CurvePt> = (0..64).map(|i| {
            let a = i as f32 / 64.0 * std::f32::consts::TAU;
            CurvePt::at(Vec3::new(a.cos(), a.sin(), 0.0), 0.0)
        }).collect();
        let s = build(&circle, &Params { thickness: 2.0, round: 0.1, detail: 256, puff: 1.0, straight: false }).unwrap();
        assert!(is_closed(&s.tris));
        // Every point a radius from the middle, give or take the sampling.
        let worst = s.pos.iter().map(|p| (p.length() - 1.0).abs()).fold(0.0f32, f32::max);
        assert!(worst < 0.03, "worst {worst}");
        let ball = 4.0 / 3.0 * std::f64::consts::PI;
        assert!((s.volume() / ball - 1.0).abs() < 0.02, "{} against {ball}", s.volume());
    }

    #[test]
    fn puff_makes_each_part_as_round_as_it_is_wide_without_a_crease() {
        // The C: its back 0.8 wide, its arms 0.6. Puffed, the arms stand lower than the back, and no point stands proud of its neighbours
        // (a rounding wider than the shape leaves a ridge along the middle; a membrane can't).
        let s = build(&c_shape(), &Params { thickness: 0.8, round: 2.0, detail: 300, puff: 1.0, straight: false }).unwrap();
        assert!(is_closed(&s.tris));
        let top = |x0: f32, x1: f32, y0: f32, y1: f32| s.pos.iter().filter(|p| p.x > x0 && p.x < x1 && p.y > y0 && p.y < y1).map(|p| p.z).fold(0.0f32, f32::max);
        let (back, arm) = (top(0.0, 0.8, 0.6, 1.4), top(1.0, 2.0, 0.0, 0.6));
        assert!(arm < back * 0.9 && arm > back * 0.5, "arm {arm} back {back}");
        // A crease shows as a sharp turn in the slope across the middle of the back, along y = 1 (the rounding's ridge turns it by about
        // 0.5 between neighbouring points; the membrane's curve, by under 0.2).
        let mid: Vec<Vec3> = {
            let mut m: Vec<Vec3> = s.pos.iter().filter(|p| p.z > 0.0 && (p.y - 1.0).abs() < 0.02 && p.x > 0.2 && p.x < 0.6).copied().collect();
            m.sort_by(|a, b| a.x.total_cmp(&b.x));
            m
        };
        let slopes: Vec<f32> = mid.windows(2).filter(|w| w[1].x - w[0].x > 0.01).map(|w| (w[1].z - w[0].z) / (w[1].x - w[0].x)).collect();
        let jump = slopes.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(slopes.len() > 4 && jump < 0.3, "slope jump {jump} over {} slopes", slopes.len());
    }

    #[test]
    #[ignore]
    fn puff_timing() {
        let circle: Vec<CurvePt> = (0..64).map(|i| {
            let a = i as f32 / 64.0 * std::f32::consts::TAU;
            CurvePt::at(Vec3::new(a.cos(), a.sin(), 0.0), 0.0)
        }).collect();
        for detail in [256, 512, 1024] {
            for puff in [0.0, 1.0] {
                let t = std::time::Instant::now();
                let s = build(&circle, &Params { thickness: 2.0, round: 0.1, detail, puff, straight: false }).unwrap();
                println!("detail {detail} puff {puff}: {} triangles in {:.1} ms", s.tris.len(), t.elapsed().as_secs_f64() * 1e3);
            }
        }
    }

    #[test]
    fn the_triangles_are_even_and_as_big_as_the_outlines_pieces() {
        let s = build(&c_shape(), &Params { thickness: 0.3, round: 0.1, detail: 300, puff: 0.0, straight: false }).unwrap();
        let step = 9.6 / 300.0;
        let mut lens: Vec<f32> = s.tris.iter().flat_map(|t| (0..3).map(move |k| (t[k], t[(k + 1) % 3]))).map(|(a, b)| {
            let (a, b) = (s.pos[a as usize], s.pos[b as usize]);
            Vec2::new(a.x - b.x, a.y - b.y).length()
        }).collect();
        lens.sort_by(f32::total_cmp);
        let median = lens[lens.len() / 2];
        assert!(median > step * 0.7 && median < step * 1.5, "{median} against {step}");
    }

    #[test]
    fn an_outline_that_crosses_itself_or_has_no_inside_says_so() {
        let bow = outline(&[(0.0, 0.0), (1.0, 1.0), (1.0, 0.0), (0.0, 1.0)]);
        assert!(build(&bow, &Params::default()).unwrap_err().contains("crosses itself"));
        let line = outline(&[(0.0, 0.0), (1.0, 0.0), (2.0, 0.0)]);
        assert!(build(&line, &Params::default()).is_err());
        assert!(build(&outline(&[(0.0, 0.0), (1.0, 0.0)]), &Params::default()).is_err());
    }

    #[test]
    fn a_smooth_traced_outline_builds_too() {
        // Points round a wobbly loop, smooth (not corners), as a pen leaves them.
        let pts: Vec<CurvePt> = (0..40).map(|i| {
            let a = std::f32::consts::TAU * i as f32 / 40.0;
            let r = 1.0 + 0.3 * (a * 3.0).sin();
            CurvePt::at(Vec3::new(r * a.cos(), r * a.sin(), 0.0), 0.0)
        }).collect();
        let s = build(&pts, &Params { thickness: 0.2, round: 0.15, detail: 400, puff: 0.0, straight: false }).unwrap();
        assert!(is_closed(&s.tris) && s.volume() > 0.0);
    }

    #[test]
    fn a_straight_slab_is_the_outline_pushed_up_and_down_in_even_triangles() {
        for pts in [c_shape(), c_shape().into_iter().rev().collect()] {
            let s = build(&pts, &Params { thickness: 3.0, round: 0.1, detail: 200, puff: 1.0, straight: true }).unwrap();
            assert!(is_closed(&s.tris), "every edge has two faces, one each way");
            let full = (4.0 - 1.2 * 0.8) * 3.0;
            assert!((s.volume() - full as f64).abs() < full as f64 * 0.01, "{} against {full}", s.volume());
            assert!(s.pos.iter().all(|p| (p.z.abs() - 1.5).abs() < 1e-4 || p.x.abs() < 1e-4 || p.y.abs() < 1e-4 || (p.x - 2.0).abs() < 1e-4 || (p.y - 2.0).abs() < 1e-4 || (p.x - 0.8).abs() < 1e-4 || (p.y - 0.6).abs() < 1e-4 || (p.y - 1.4).abs() < 1e-4), "flat on top and underneath, the sides straight up and down");
            // No edge much longer than a piece of the outline (about 9.6 / 200 round the C).
            let longest = s.tris.iter().map(|t| (0..3).map(|e| s.pos[t[e] as usize].distance(s.pos[t[(e + 1) % 3] as usize])).fold(0.0, f32::max)).fold(0.0, f32::max);
            assert!(longest < 0.1, "an edge {longest} long");
        }
    }
}
