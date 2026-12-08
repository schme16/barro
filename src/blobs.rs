//! Blobs: a blockout of balls and capsules whose surfaces melt into each other, made live in the Blobs shape's popover (`primitives.rs`,
//! `app/primitives.rs`) and turned into one mesh by Make it clay. GPU-free, and made on a worker like any shape.
//!
//! Each ball (a capsule when its two ends differ) has the signed distance to its own surface, and the whole blob is the smooth minimum of
//! them (`blend::smin`, the same one a blend of two models uses): exactly the nearest surface where the shapes are further apart than the
//! blend, and a fillet that fills the neck where they are closer. With the blend at nothing it is a plain union. That field is sampled on a
//! lattice a voxel apart, lined up with the origin, and meshed by the surface nets `hollow.rs` already has (one point in each cell the
//! surface goes through, one quad across each lattice edge it crosses). The points are then drawn onto the true surface by a step or two
//! along the field's slope, so the stair steps of the lattice stay out of the shading and a ball is as round as its radius says.
//!
//! The mesh is closed and faces out. A neck or a ball thinner than a voxel can't be drawn by a lattice, so the voxel is never more than half
//! the smallest radius.

use glam::{IVec3, Vec3};
use rayon::prelude::*;

use crate::blend::smin;

/// The most balls a blob holds.
pub const MAX_BALLS: usize = 12;
/// The fewest cells along the blob's longest side.
pub const MIN_DETAIL: u32 = 12;
/// The finest the voxel may be, whatever the smallest ball: this many to the longest side.
const FINEST: f32 = 200.0;

/// A ball, or a capsule when its two ends differ: the radius round the line from `a` to `b`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Ball {
    pub a: Vec3,
    pub b: Vec3,
    pub radius: f32,
}

impl Ball {
    pub fn ball(at: Vec3, radius: f32) -> Ball {
        Ball { a: at, b: at, radius }
    }

    pub fn is_capsule(&self) -> bool {
        self.a != self.b
    }

    /// The signed distance to its surface: negative inside.
    pub fn distance(&self, p: Vec3) -> f32 {
        let ba = self.b - self.a;
        let len2 = ba.length_squared();
        let h = if len2 > 1e-12 { ((p - self.a).dot(ba) / len2).clamp(0.0, 1.0) } else { 0.0 };
        (p - self.a - ba * h).length() - self.radius
    }
}

/// The balls and how far they melt into each other. The slots past `count` are kept so that taking a ball away and putting one back finds
/// what was there.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Blobs {
    pub balls: [Ball; MAX_BALLS],
    pub count: usize,
    /// The ball the sliders are on.
    pub picked: usize,
    /// How wide the fillet between two surfaces is: a neck is filled where their gap is less than this.
    pub blend: f32,
}

impl Default for Blobs {
    /// Two round blobs with a bridge between them, and a limb.
    fn default() -> Blobs {
        let mut balls = [Ball::ball(Vec3::ZERO, 0.5); MAX_BALLS];
        balls[0] = Ball::ball(Vec3::new(-0.7, 0.0, 0.0), 0.7);
        balls[1] = Ball::ball(Vec3::new(0.8, 0.1, 0.0), 0.5);
        balls[2] = Ball { a: Vec3::new(0.0, 0.5, 0.0), b: Vec3::new(0.0, 1.5, 0.3), radius: 0.3 };
        Blobs { balls, count: 3, picked: 0, blend: 0.5 }
    }
}

impl Blobs {
    /// The same numbers brought inside what a blob can be.
    pub fn fitted(mut self) -> Blobs {
        self.count = self.count.clamp(1, MAX_BALLS);
        self.picked = self.picked.min(self.count - 1);
        self.blend = if self.blend.is_finite() { self.blend.clamp(0.0, 20.0) } else { 0.0 };
        for b in &mut self.balls {
            b.radius = if b.radius.is_finite() { b.radius.clamp(0.02, 100.0) } else { 0.5 };
        }
        self
    }

    /// The balls that count.
    pub fn list(&self) -> &[Ball] {
        &self.balls[..self.count.clamp(1, MAX_BALLS)]
    }

    /// Another ball beside the one picked, which is then the one picked. Does nothing when the blob is full.
    pub fn add(&mut self) {
        if self.count >= MAX_BALLS {
            return;
        }
        let from = self.balls[self.picked.min(self.count - 1)];
        let r = from.radius;
        let at = (from.a + from.b) * 0.5 + Vec3::new(r * 1.4, r * 0.4, 0.0);
        self.balls[self.count] = Ball::ball(at, r * 0.8);
        self.picked = self.count;
        self.count += 1;
    }

    /// The ball picked is taken away, unless it is the last.
    pub fn remove(&mut self) {
        if self.count <= 1 {
            return;
        }
        let at = self.picked.min(self.count - 1);
        self.balls[at..self.count].rotate_left(1);
        self.count -= 1;
        self.picked = at.min(self.count - 1);
    }

    /// The signed distance to the blob's surface: negative inside.
    pub fn distance(&self, p: Vec3) -> f32 {
        let k = self.blend;
        self.list().iter().map(|b| b.distance(p)).reduce(|a, d| smin(a, d, k)).expect("a blob has a ball")
    }

    /// The smallest box round every ball and capsule, as they are (the fillet adds to it).
    pub fn bounds(&self) -> (Vec3, Vec3) {
        self.list().iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), b| {
            let r = Vec3::splat(b.radius);
            (lo.min(b.a.min(b.b) - r), hi.max(b.a.max(b.b) + r))
        })
    }

    /// How far the blob reaches from the origin the opposite way to the unit direction `n`: how far from a surface the origin has to be for the blob
    /// to stand on it, the fillet's rise included.
    pub fn support(&self, n: Vec3) -> f32 {
        let down = self.list().iter().map(|b| b.radius - b.a.dot(n).min(b.b.dot(n))).fold(f32::MIN, f32::max);
        (down + self.blend * 0.25).max(0.02)
    }

    /// The voxel the blob is meshed at for `detail` cells along its longest side.
    fn voxel(&self, detail: u32) -> f32 {
        let (lo, hi) = self.bounds();
        let longest = (hi - lo).max_element().max(1e-3);
        let thinnest = self.list().iter().map(|b| b.radius).fold(f32::MAX, f32::min);
        (longest / detail.max(MIN_DETAIL) as f32).min(thinnest * 0.5).max(longest / FINEST)
    }

    /// The surface as points and triangles, closed and facing out, with about `detail` cells along its longest side.
    pub fn mesh(&self, detail: u32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let s = self.fitted();
        let h = s.voxel(detail);
        let (lo, hi) = s.bounds();
        // The fillet pushes the surface out by a quarter of the blend at most; two voxels more keep the surface off the edge of the lattice.
        let margin = Vec3::splat(s.blend * 0.25 + 2.5 * h);
        let first = ((lo - margin) / h).floor().as_ivec3();
        let last = ((hi + margin) / h).ceil().as_ivec3();
        let dims = (last - first + IVec3::ONE).as_uvec3();
        let (nx, ny, nz) = (dims.x as usize, dims.y as usize, dims.z as usize);
        let origin = first.as_vec3() * h;
        let mut field = vec![0.0f32; nx * ny * nz];
        field.par_chunks_mut(nx * ny).enumerate().for_each(|(k, slab)| {
            for j in 0..ny {
                for i in 0..nx {
                    // Never exactly zero, so no lattice point sits on the surface.
                    let d = s.distance(origin + Vec3::new(i as f32, j as f32, k as f32) * h);
                    slab[j * nx + i] = if d == 0.0 { 1e-7 } else { d };
                }
            }
        });
        make_composed(&mut field, [nx, ny, nz]);
        let (mut pos, tris) = crate::hollow::surface_nets(&field, [nx, ny, nz], origin, h);
        drop(field);
        pos.par_iter_mut().for_each(|p| *p = s.settled(*p, h));
        (pos, tris)
    }

    /// A point on the surface the lattice found, moved onto the true one: two steps along the field's slope, each at most half a voxel.
    fn settled(&self, mut p: Vec3, h: f32) -> Vec3 {
        let e = h * 0.25;
        for _ in 0..2 {
            let d = self.distance(p);
            let g = Vec3::new(
                self.distance(p + Vec3::X * e) - self.distance(p - Vec3::X * e),
                self.distance(p + Vec3::Y * e) - self.distance(p - Vec3::Y * e),
                self.distance(p + Vec3::Z * e) - self.distance(p - Vec3::Z * e),
            ) / (2.0 * e);
            let len2 = g.length_squared();
            if len2 < 1e-8 {
                break;
            }
            p -= (g * (d / len2)).clamp_length_max(h * 0.5);
        }
        p
    }
}

/// Puts the field right where one point to a cell can't draw it as one sheet: two sheets of surface that pass through the same cell (a gap between two
/// balls narrower than a voxel or two, or a crease that closes up) would pinch into a doubled edge. As in the remesh (`remesh::critical`), the outside
/// corner of such a cell nearest the surface is turned inside, so the two sheets join there; the surface bulges across it by less than a voxel. Only outside
/// corners turn in, so it ends.
fn make_composed(field: &mut [f32], dims: [usize; 3]) {
    let [nx, ny, nz] = dims;
    let corner = |c: [usize; 3], k: usize| ((c[2] + (k >> 2 & 1)) * ny + c[1] + (k >> 1 & 1)) * nx + c[0] + (k & 1);
    let config = |field: &[f32], c: [usize; 3]| (0..8).fold(0usize, |m, k| m | ((field[corner(c, k)] < 0.0) as usize) << k);
    let mut stack: Vec<[usize; 3]> = (0..nz - 1)
        .into_par_iter()
        .flat_map_iter(|k| {
            let field = &*field;
            (0..ny - 1).flat_map(move |j| (0..nx - 1).map(move |i| [i, j, k]))
                .filter(move |&c| {
                    let cfg = config(field, c);
                    cfg != 0 && cfg != 255 && crate::remesh::critical(cfg)
                })
        })
        .collect();
    while let Some(c) = stack.pop() {
        let cfg = config(field, c);
        if cfg == 0 || cfg == 255 || !crate::remesh::critical(cfg) {
            continue;
        }
        let k = (0..8).filter(|&k| cfg >> k & 1 == 0).min_by(|&a, &b| field[corner(c, a)].total_cmp(&field[corner(c, b)])).expect("a critical cell has an outside corner");
        let at = corner(c, k);
        field[at] = -field[at].max(1e-4);
        // Every cell that shares the corner may have become critical.
        let p = [c[0] + (k & 1), c[1] + (k >> 1 & 1), c[2] + (k >> 2 & 1)];
        for d in 0..8 {
            let q = [p[0].wrapping_sub(d & 1), p[1].wrapping_sub(d >> 1 & 1), p[2].wrapping_sub(d >> 2 & 1)];
            if q[0] < nx - 1 && q[1] < ny - 1 && q[2] < nz - 1 {
                stack.push(q);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn volume(pos: &[Vec3], tris: &[[u32; 3]]) -> f64 {
        tris.iter().map(|t| pos[t[0] as usize].as_dvec3().dot(pos[t[1] as usize].as_dvec3().cross(pos[t[2] as usize].as_dvec3())) / 6.0).sum()
    }

    /// Every edge used by two triangles, once each way, with no point nobody uses and the winding outwards.
    fn assert_closed(pos: &[Vec3], tris: &[[u32; 3]], what: &str) {
        let mut m: HashMap<(u32, u32), (u32, u32)> = HashMap::new();
        for t in tris {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                let e = m.entry((a.min(b), a.max(b))).or_default();
                if a < b { e.0 += 1 } else { e.1 += 1 }
            }
        }
        for (e, n) in m {
            assert_eq!(n, (1, 1), "{what}: edge {e:?} is not shared by two triangles that run opposite ways");
        }
        assert!(volume(pos, tris) > 0.0, "{what}: wound inside out");
        assert!(tris.iter().all(|t| t[0] != t[1] && t[1] != t[2] && t[0] != t[2]), "{what}: a triangle with a corner twice");
        let mut used = vec![false; pos.len()];
        tris.iter().flatten().for_each(|&i| used[i as usize] = true);
        assert!(used.iter().all(|u| *u), "{what}: a point nobody uses");
    }

    fn two_balls(gap_centres: f32, blend: f32) -> Blobs {
        let mut balls = [Ball::ball(Vec3::ZERO, 1.0); MAX_BALLS];
        balls[0] = Ball::ball(Vec3::new(-gap_centres * 0.5, 0.0, 0.0), 1.0);
        balls[1] = Ball::ball(Vec3::new(gap_centres * 0.5, 0.0, 0.0), 1.0);
        Blobs { balls, count: 2, picked: 0, blend }
    }

    /// The volume of two balls of radius `r` whose centres are `d` apart: the two, less the lens they share.
    fn union_volume(r: f64, d: f64) -> f64 {
        let ball = 4.0 / 3.0 * std::f64::consts::PI * r.powi(3);
        let lens = if d >= 2.0 * r { 0.0 } else { std::f64::consts::PI * (4.0 * r + d) * (2.0 * r - d).powi(2) / 12.0 };
        2.0 * ball - lens
    }

    #[test]
    fn two_balls_with_no_blend_come_to_the_volume_of_their_union() {
        for (d, name) in [(3.0, "apart"), (1.2, "overlapping"), (0.4, "mostly one")] {
            let b = two_balls(d, 0.0);
            let (pos, tris) = b.mesh(64);
            assert_closed(&pos, &tris, name);
            let (got, want) = (volume(&pos, &tris), union_volume(1.0, d as f64));
            assert!((got / want - 1.0).abs() < 0.03, "{name}: {got} against {want}");
        }
    }

    #[test]
    fn a_blend_fills_the_neck_between_two_balls_and_leaves_them_alone_without_one() {
        // Surfaces 0.4 apart at the middle: a plain union leaves a gap there, a blend of 1 fills it.
        let apart = two_balls(2.4, 0.0);
        let melted = two_balls(2.4, 1.0);
        assert!(apart.distance(Vec3::ZERO) > 0.0, "a gap with no blend");
        assert!(melted.distance(Vec3::ZERO) < 0.0, "the neck is filled with a blend");
        // The mesh agrees: the melted one has more volume than the two balls, and the plain one is two pieces.
        let (pos, tris) = melted.mesh(64);
        assert_closed(&pos, &tris, "melted");
        let (pos2, tris2) = apart.mesh(64);
        assert_closed(&pos2, &tris2, "apart");
        assert!(volume(&pos, &tris) > volume(&pos2, &tris2) + 0.1, "no fillet in the mesh: {} against {}", volume(&pos, &tris), volume(&pos2, &tris2));
        // Nothing of the plain pair crosses the middle plane; the melted one has points there.
        assert!(pos2.iter().all(|p| p.x.abs() > 0.15), "a plain pair has no skin at the middle");
        assert!(pos.iter().any(|p| p.x.abs() < 0.01), "the neck has skin at the middle");
        // Far from every other ball the fillet changes nothing: the surface stays where the ball's own is.
        let far = two_balls(8.0, 1.0);
        assert!((far.distance(Vec3::new(-4.0 - 1.0, 0.0, 0.0))).abs() < 1e-5);
        // Far enough apart that no fillet reaches, it is still two separate closed pieces; the volume is two balls'.
        let (pos3, tris3) = far.mesh(64);
        assert_closed(&pos3, &tris3, "far");
        let want = union_volume(1.0, 8.0);
        assert!((volume(&pos3, &tris3) / want - 1.0).abs() < 0.04);
    }

    #[test]
    fn a_blend_only_ever_adds() {
        let (lo, hi) = (two_balls(2.4, 0.0), two_balls(2.4, 0.8));
        for p in [Vec3::ZERO, Vec3::new(0.3, 0.4, 0.1), Vec3::new(1.9, 0.0, 0.0), Vec3::new(0.0, 1.3, 0.0), Vec3::new(5.0, 5.0, 5.0)] {
            assert!(hi.distance(p) <= lo.distance(p) + 1e-6, "{p:?}");
        }
    }

    #[test]
    fn a_capsule_has_its_length_and_radius() {
        let r = 0.4;
        let mut balls = [Ball::ball(Vec3::ZERO, r); MAX_BALLS];
        balls[0] = Ball { a: Vec3::new(0.0, -1.0, 0.0), b: Vec3::new(0.0, 1.5, 0.0), radius: r };
        let b = Blobs { balls, count: 1, picked: 0, blend: 0.0 };
        assert!(b.list()[0].is_capsule());
        let (pos, tris) = b.mesh(80);
        assert_closed(&pos, &tris, "capsule");
        // The tips are a radius past the ends of the axis, and every point is a radius from the axis.
        let (top, bottom) = pos.iter().fold((f32::MIN, f32::MAX), |(t, b), p| (t.max(p.y), b.min(p.y)));
        assert!((top - 1.9).abs() < 0.02 && (bottom + 1.4).abs() < 0.02, "tips at {bottom} and {top}");
        for p in &pos {
            let on_axis = Vec3::new(0.0, p.y.clamp(-1.0, 1.5), 0.0);
            assert!((p.distance(on_axis) - r).abs() < 0.01, "{p:?} is {} from the axis", p.distance(on_axis));
        }
        let want = std::f64::consts::PI * (r as f64).powi(2) * 2.5 + 4.0 / 3.0 * std::f64::consts::PI * (r as f64).powi(3);
        assert!((volume(&pos, &tris) / want - 1.0).abs() < 0.03);
    }

    #[test]
    fn the_default_blob_and_odd_ones_are_closed_skins() {
        let (pos, tris) = Blobs::default().mesh(56);
        assert_closed(&pos, &tris, "default");
        for detail in [MIN_DETAIL, 20, 33, 96] {
            for blend in [0.0, 0.2, 0.7, 1.5] {
                let b = Blobs { blend, ..Blobs::default() };
                let (pos, tris) = b.mesh(detail);
                assert_closed(&pos, &tris, &format!("default at detail {detail} blend {blend}"));
            }
        }
        // A tiny ball beside a big one, and balls sitting exactly on one another or on the lattice.
        let mut b = Blobs::default();
        b.balls[3] = Ball::ball(Vec3::new(0.1, -0.7, 0.2), 0.06);
        b.count = 4;
        let (pos, tris) = b.mesh(40);
        assert_closed(&pos, &tris, "tiny ball");
        let mut same = Blobs::default();
        same.balls[1] = same.balls[0];
        same.blend = 0.3;
        let (pos, tris) = same.mesh(40);
        assert_closed(&pos, &tris, "balls on one another");
        let mut grid = two_balls(2.0, 0.0);
        grid.balls[0].a = Vec3::ZERO;
        grid.balls[0].b = Vec3::ZERO;
        grid.balls[1] = Ball::ball(Vec3::new(1.0, 0.0, 0.0), 1.0);
        let (pos, tris) = grid.mesh(32);
        assert_closed(&pos, &tris, "on the lattice");
    }

    #[test]
    fn random_blobs_are_closed_skins() {
        // A small deterministic generator: balls and capsules thrown about, close, far, thin and thick, at any blend and detail.
        let mut seed = 0x2545_f491_u32;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32
        };
        for case in 0..60 {
            let count = 1 + (next() * 7.0) as usize;
            let mut b = Blobs { count, blend: next() * 1.5, ..Blobs::default() };
            for i in 0..count {
                let a = Vec3::new(next() - 0.5, next() - 0.5, next() - 0.5) * 3.0;
                let end = if next() < 0.4 { a + Vec3::new(next() - 0.5, next() - 0.5, next() - 0.5) * 2.0 } else { a };
                b.balls[i] = Ball { a, b: end, radius: 0.1 + next() * 0.8 };
            }
            let detail = MIN_DETAIL + (next() * 70.0) as u32;
            let (pos, tris) = b.mesh(detail);
            assert_closed(&pos, &tris, &format!("random blob {case} ({count} balls, blend {:.2}, detail {detail})", b.blend));
        }
    }

    #[test]
    fn the_points_lie_on_the_surface_and_the_triangles_are_even() {
        let b = Blobs::default();
        let (pos, tris) = b.mesh(64);
        let h = b.voxel(64);
        let worst = pos.iter().map(|p| b.distance(*p).abs()).fold(0.0, f32::max);
        assert!(worst < h * 0.05, "a point is {worst} off the surface for a voxel of {h}");
        let longest = tris.iter().flat_map(|t| (0..3).map(move |k| (t[k], t[(k + 1) % 3]))).map(|(a, c)| pos[a as usize].distance(pos[c as usize])).fold(0.0, f32::max);
        assert!(longest < h * 2.5, "the longest edge is {longest} for a voxel of {h}");
    }

    #[test]
    fn adding_and_removing_balls_keeps_the_rest() {
        let mut b = Blobs::default();
        let (first, second) = (b.balls[0], b.balls[1]);
        b.add();
        assert_eq!((b.count, b.picked), (4, 3));
        b.picked = 0;
        b.remove();
        assert_eq!((b.count, b.picked), (3, 0));
        assert_eq!(b.balls[0], second);
        assert!(b.balls[..3].iter().all(|x| *x != first));
        // The last ball can't be taken, and a full blob takes no more.
        let mut one = Blobs { count: 1, ..Blobs::default() };
        one.remove();
        assert_eq!(one.count, 1);
        let mut full = Blobs { count: MAX_BALLS, ..Blobs::default() };
        full.add();
        assert_eq!(full.count, MAX_BALLS);
    }

    #[test]
    fn a_blob_stands_on_a_surface_by_how_far_it_reaches_that_way() {
        let b = two_balls(3.0, 0.0);
        assert!((b.support(Vec3::Y) - 1.0).abs() < 1e-5);
        assert!((b.support(Vec3::X) - 2.5).abs() < 1e-5, "{}", b.support(Vec3::X));
    }

    /// `cargo test --release blobs_timing -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn blobs_timing() {
        use std::time::Instant;
        for (name, blobs) in [("default blob", Blobs::default()), ("twelve balls", {
            let mut b = Blobs::default();
            for _ in 3..MAX_BALLS {
                b.add();
            }
            b
        })] {
            for detail in [56, 96, 160] {
                let _ = blobs.mesh(detail);
                let t = Instant::now();
                let runs = 5;
                let mut n = 0;
                for _ in 0..runs {
                    n = blobs.mesh(detail).1.len();
                }
                println!("{name} at detail {detail}: {:.2} ms, {n} triangles", t.elapsed().as_secs_f64() * 1000.0 / runs as f64);
            }
        }
    }
}
