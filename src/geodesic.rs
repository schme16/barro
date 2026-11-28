//! Reach along the surface. A brush that measures its radius through the air pulls the next finger
//! when two are close, or the lower lip when you work the upper one. Here the radius is walked
//! along the mesh from the dab, edge by edge, and only what the walk reaches within the radius is
//! in play.
//!
//! The walk is a bounded fast march (a Dijkstra that cuts across each triangle) over the mesh. It never leaves the ball the brush
//! would reach through the air (a path along the surface is never shorter than the air), so it
//! costs about a quarter of a microsecond for each vertex in the ball, whatever the model's size, and is
//! skipped altogether where the surface under the brush can't double back on itself (see `OPEN_DOT`).

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::{Mutex, MutexGuard};

use glam::Vec3;

use crate::mesh::{SculptMesh, par_collect, DAB_PAR};

/// The walk's distances run a little long over a surface (a few per cent on a regular mesh, more on a
/// ragged one). They're divided by this before they stand for reach, so a flat patch reaches just as
/// far as the air does and only a surface that has to go round something reaches less.
pub const STRETCH: f32 = 1.03;

/// How far `c` is from the start by a straight line across the triangle (`c`, `a`, `b`), the front
/// having reached `a` at `da` and `b` at `db` (the update of the fast marching method). `None`
/// when the line doesn't come down inside the triangle, where the way along an edge is the shortest.
fn across(c: Vec3, a: Vec3, da: f32, b: Vec3, db: f32) -> Option<f32> {
    // la is the side from c to b, lb the side from c to a, lc the edge between them.
    let (la, lb, lc) = (c.distance(b), c.distance(a), a.distance(b));
    if la < 1e-9 || lb < 1e-9 {
        return None;
    }
    let u = db - da;
    let cos = ((la * la + lb * lb - lc * lc) / (2.0 * la * lb)).clamp(-1.0, 1.0);
    let sin2 = 1.0 - cos * cos;
    let qa = la * la + lb * lb - 2.0 * la * lb * cos;
    let qb = 2.0 * lb * u * (la * cos - lb);
    let qc = lb * lb * (u * u - la * la * sin2);
    let disc = qb * qb - 4.0 * qa * qc;
    if qa < 1e-12 || disc < 0.0 {
        return None;
    }
    let t = (-qb + disc.sqrt()) / (2.0 * qa);
    // The line has to come down between a and b (the update's own test), and arrive from the right side.
    let foot = lb * (t - u) / t;
    if t <= u || t <= 0.0 || foot <= la * cos || (cos > 1e-6 && foot >= la / cos) {
        return None;
    }
    Some(t + da)
}

/// How far a vertex's normal may turn from the dab's own, among the vertices in the brush's ball,
/// before the surface might double back on itself (the dot of the normals: 0.25 is about 75 degrees).
/// A ball whose surface faces within that of one way is a single sheet seen from above, with no
/// overhang, wall or underside, so there's no second sheet or finger beside the first (a gap between
/// two would have its walls facing across it), and reaching through the air and along the surface
/// are the same. The walk is skipped there.
const OPEN_DOT: f32 = 0.25;

/// What a walk keeps between one dab and the next, so none of it is allocated or cleared per dab:
/// a distance for each vertex of the mesh, good while its stamp is the walk's own number. A stroke
/// holds one (and drops it with the stroke), made on its first walk.
#[derive(Default)]
pub struct Scratch {
    dist: Vec<f32>,
    stamp: Vec<u32>,
    walk: u32,
}

impl Scratch {
    fn begin(&mut self, n: usize) {
        if self.dist.len() != n {
            self.dist = vec![0.0; n];
            self.stamp = vec![0; n];
            self.walk = 0;
        }
        self.walk = self.walk.wrapping_add(1);
        if self.walk == 0 {
            self.stamp.fill(0);
            self.walk = 1;
        }
    }

    #[inline]
    fn get(&self, v: u32) -> Option<f32> {
        (self.stamp[v as usize] == self.walk).then(|| self.dist[v as usize])
    }

    #[inline]
    fn set(&mut self, v: u32, d: f32) {
        self.stamp[v as usize] = self.walk;
        self.dist[v as usize] = d;
    }
}

/// The vertices a walk from one point reached, with how far along the surface each is.
pub enum Reach<'a> {
    /// Nothing within the radius.
    Nothing,
    /// The surface in the ball faces about one way throughout, so what the air reaches the surface does.
    Open,
    Walked { scratch: MutexGuard<'a, Scratch> },
}

impl<'a> Reach<'a> {
    /// Walks from `centre` over `mesh`, to as far as `radius` through the air (`pages` are the
    /// pages that reach holds). Nothing is reached when no vertex lies within `radius`.
    pub fn walk(mesh: &SculptMesh, pages: &[usize], centre: Vec3, radius: f32, scratch: &'a Mutex<Scratch>) -> Reach<'a> {
        Reach::walk_unless(mesh, pages, centre, radius, scratch, OPEN_DOT)
    }

    /// The same, with the turn that counts as open ground chosen (above 1 is never open, which the timing wants).
    fn walk_unless(mesh: &SculptMesh, pages: &[usize], centre: Vec3, radius: f32, scratch: &'a Mutex<Scratch>, open_dot: f32) -> Reach<'a> {
        // The vertex nearest the point stands in for the point: the walk starts from it and its
        // ring, each as far as it is from the point itself.
        let near = par_collect(pages, DAB_PAR, |&p| mesh.page_range(p).map(|v| (mesh.pos[v].distance_squared(centre), v as u32)).fold((f32::MAX, 0u32), |a, b| if b.0 < a.0 { b } else { a }));
        let (best, start) = near.into_iter().fold((f32::MAX, 0u32), |a, b| if b.0 < a.0 { b } else { a });
        if best >= radius * radius {
            return Reach::Nothing;
        }
        // The common case first: a ball of surface that faces one way, which needs no walk.
        let facing = mesh.nrm[start as usize];
        let turned = par_collect(pages, DAB_PAR, |&p| mesh.page_range(p).any(|v| mesh.pos[v].distance_squared(centre) < radius * radius && mesh.nrm[v].dot(facing) < open_dot));
        if !turned.into_iter().any(|t| t) {
            return Reach::Open;
        }
        let mut scratch = scratch.lock().unwrap_or_else(|e| e.into_inner());
        scratch.begin(mesh.pos.len());
        let limit = radius * STRETCH;
        let mut heap = BinaryHeap::new();
        let seed = |v: u32, scratch: &mut Scratch, heap: &mut BinaryHeap<Reverse<(u32, u32)>>| {
            let d = mesh.pos[v as usize].distance(centre);
            if d < radius && scratch.get(v).is_none_or(|old| d < old) {
                scratch.set(v, d);
                heap.push(Reverse((d.to_bits(), v)));
            }
        };
        seed(start, &mut scratch, &mut heap);
        for &n in mesh.neighbours(start) {
            seed(n, &mut scratch, &mut heap);
        }
        while let Some(Reverse((bits, v))) = heap.pop() {
            let g = f32::from_bits(bits);
            // A longer way to a vertex already settled by a shorter one is dropped here.
            if scratch.get(v).is_some_and(|best| g > best) {
                continue;
            }
            // Each triangle round the vertex is a chance to cut across it: the front is taken to be
            // flat over the triangle, which is what keeps the distance within a few per cent of the
            // true one where walking edge by edge would be a sixth too long.
            let at = mesh.pos[v as usize];
            for &t in mesh.tris_of(v) {
                let tri = mesh.tris[t as usize];
                let k = tri.iter().position(|&x| x == v).unwrap_or(0);
                for (a, b) in [(tri[(k + 1) % 3], tri[(k + 2) % 3]), (tri[(k + 2) % 3], tri[(k + 1) % 3])] {
                    // `a` is the vertex to reach, from `v` and, when it has been reached, `b`.
                    // Nothing round a triangle comes out shorter than the vertex it came from, so one already no
                    // further than this is done with.
                    let known = scratch.get(a);
                    if known.is_some_and(|old| old <= g) {
                        continue;
                    }
                    let to = mesh.pos[a as usize];
                    if to.distance_squared(centre) >= radius * radius {
                        continue;
                    }
                    let along_edge = g + at.distance(to);
                    let next = match scratch.get(b) {
                        Some(gb) => across(to, at, g, mesh.pos[b as usize], gb).map_or(along_edge, |c| c.min(along_edge)),
                        None => along_edge,
                    };
                    if next >= limit {
                        continue;
                    }
                    if known.is_none_or(|old| next < old) {
                        scratch.set(a, next);
                        heap.push(Reverse((next.to_bits(), a)));
                    }
                }
            }
        }
        Reach::Walked { scratch }
    }

    /// How far vertex `v` is from the walk's start along the surface, if the walk reached it.
    /// (A vertex that was only ever named as a candidate and never settled can't be told apart
    /// from one that was, but every candidate within the limit is settled before the walk ends.)
    #[inline]
    fn along(&self, v: usize, through_air: f32) -> Option<f32> {
        match self {
            Reach::Nothing => None,
            Reach::Open => Some(through_air),
            Reach::Walked { scratch } => scratch.get(v as u32),
        }
    }

    /// The distance the brush's falloff is measured by for vertex `v`, `through_air` being its distance
    /// from the dab through the air: never less than that, and more when the surface has to go round
    /// to get there. `None` when the surface doesn't reach it within the radius at all.
    #[inline]
    pub fn reach_of(&self, v: usize, through_air: f32) -> Option<f32> {
        match self {
            Reach::Open => Some(through_air),
            _ => self.along(v, through_air).map(|g| through_air.max(g / STRETCH)),
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        match self {
            Reach::Walked { scratch } => scratch.stamp.iter().filter(|&&s| s == scratch.walk).count(),
            _ => 0,
        }
    }
}

/// Small meshes the tests (here and the brushes') share.
#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;

    /// A sheet of `n` by `n` quads, `step` apart, at height `z`, with its triangles' indices from `base`.
    pub fn sheet(pos: &mut Vec<Vec3>, tris: &mut Vec<[u32; 3]>, n: u32, step: f32, z: f32, x0: f32) {
        let base = pos.len() as u32;
        for j in 0..=n {
            for i in 0..=n {
                pos.push(Vec3::new(x0 + i as f32 * step, j as f32 * step, z));
            }
        }
        let at = |i: u32, j: u32| base + j * (n + 1) + i;
        for j in 0..n {
            for i in 0..n {
                tris.push([at(i, j), at(i + 1, j), at(i + 1, j + 1)]);
                tris.push([at(i, j), at(i + 1, j + 1), at(i, j + 1)]);
            }
        }
    }

    /// A flat sheet of `n` by `n` quads.
    pub fn flat(n: u32, step: f32) -> SculptMesh {
        let (mut pos, mut tris) = (Vec::new(), Vec::new());
        sheet(&mut pos, &mut tris, n, step, 0.0, 0.0);
        SculptMesh::new(pos, tris)
    }

    /// Two sheets one `gap` apart, joined only along their far edge: a page folded back on itself.
    pub fn folded(n: u32, step: f32, gap: f32) -> SculptMesh {
        folded_at(n, step, gap, 0.0)
    }

    /// The same, with its left edge at `x0` (centred on the X plane, a mirror copy lands on the same shape).
    pub fn folded_at(n: u32, step: f32, gap: f32, x0: f32) -> SculptMesh {
        let (mut pos, mut tris) = (Vec::new(), Vec::new());
        sheet(&mut pos, &mut tris, n, step, 0.0, x0);
        sheet(&mut pos, &mut tris, n, step, gap, x0);
        // Folded back on itself the page shows its two faces to each other, so the upper sheet faces down.
        let half = tris.len() / 2;
        for t in &mut tris[half..] {
            t.swap(1, 2);
        }
        // The fold: the far row of one is stitched to the far row of the other.
        let (lower, upper) = (0, (n + 1) * (n + 1));
        for i in 0..n {
            let a = lower + n * (n + 1) + i;
            let b = upper + n * (n + 1) + i;
            tris.push([a, a + 1, b]);
            tris.push([a + 1, b + 1, b]);
        }
        SculptMesh::new(pos, tris)
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;

    #[test]
    fn a_flat_sheet_reaches_as_far_as_the_air_does() {
        let m = flat(20, 0.1);
        let centre = Vec3::new(1.0, 1.0, 0.0);
        let r = 0.5;
        let pages = m.pages_near(centre, r);
        let scratch = Mutex::default();
        let reach = Reach::walk(&m, &pages, centre, r, &scratch);
        let air = (0..m.pos.len()).filter(|&v| m.pos[v].distance(centre) < r).count();
        let walked = (0..m.pos.len()).filter(|&v| reach.reach_of(v, m.pos[v].distance(centre)).is_some_and(|d| d < r)).count();
        assert!(walked as f32 > air as f32 * 0.96 && walked <= air, "{walked} of {air}");
    }

    #[test]
    fn a_fold_is_not_reached_through_the_gap() {
        let m = folded(20, 0.1, 0.15);
        let top = (0..m.pos.len()).find(|&v| m.pos[v].distance(Vec3::new(0.5, 0.5, 0.15)) < 1e-4).unwrap();
        let under = (0..m.pos.len()).find(|&v| m.pos[v].distance(Vec3::new(0.5, 0.5, 0.0)) < 1e-4).unwrap();
        let centre = m.pos[top];
        let pages = m.pages_near(centre, 0.4);
        let scratch = Mutex::default();
        let reach = Reach::walk(&m, &pages, centre, 0.4, &scratch);
        assert!(reach.reach_of(top, 0.0).is_some());
        assert!(reach.reach_of(under, 0.15).is_none(), "the sheet below is 0.15 away through the air but a long way round");
        // Through the air it would have been in.
        assert!(m.pos[under].distance(centre) < 0.4);
    }

    #[test]
    fn a_wider_brush_still_stays_on_its_own_sheet() {
        // The fold is 2 away along the surface; a radius of 1 never gets round it, however close the sheets.
        let m = folded(20, 0.1, 0.15);
        let centre = Vec3::new(0.5, 0.5, 0.15);
        let r = 1.0;
        let pages = m.pages_near(centre, r);
        let scratch = Mutex::default();
        let reach = Reach::walk(&m, &pages, centre, r, &scratch);
        assert!((0..m.pos.len()).all(|v| reach.reach_of(v, 0.0).is_none() || m.pos[v].z > 0.1), "reached the sheet below");
        assert!(reach.len() > 100);
    }

    #[test]
    fn nothing_is_reached_from_the_air() {
        let m = SculptMesh::icosphere(3, 1.0);
        let centre = Vec3::new(0.0, 0.0, 3.0);
        let scratch = Mutex::default();
        let reach = Reach::walk(&m, &m.pages_near(centre, 0.2), centre, 0.2, &scratch);
        assert_eq!(reach.len(), 0);
    }

    /// `cargo test --release walk_timing -- --ignored --nocapture`: what one walk costs on a bumpy ball
    /// (level from `BARRO_BENCH`, default 9), at a few radii.
    #[test]
    #[ignore]
    fn walk_timing() {
        let level = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(9);
        let mut m = SculptMesh::icosphere(level, 1.0);
        for p in m.pos.iter_mut() {
            let q = *p * 9.0;
            *p *= 1.0 + 0.03 * (q.x.sin() * q.y.cos() + q.z.sin());
        }
        let all: Vec<u32> = (0..m.pos.len() as u32).collect();
        m.refresh_normals(&all);
        m.refit(&(0..m.pages.len()).collect::<Vec<_>>(), &all);
        for r in [0.05, 0.1, 0.2, 0.3] {
            let centre = Vec3::new(0.0, 0.0, 1.0);
            let pages = m.pages_near(centre, r);
            let scratch = Mutex::default();
            let mut times = Vec::new();
            let mut n = 0;
            let mut inside = 0;
            for _ in 0..9 {
                let started = std::time::Instant::now();
                let reach = Reach::walk_unless(&m, &pages, centre, r, &scratch, 2.0);
                times.push(started.elapsed().as_secs_f32() * 1000.0);
                n = reach.len();
                inside = (0..m.pos.len()).filter(|&v| m.pos[v].distance(centre) < r).count();
            }
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            println!("level {level} radius {r}: {n} reached of {inside} in the ball, walk {:.2} ms (median of 9)", times[4]);
        }
    }
}
