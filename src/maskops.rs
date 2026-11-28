//! Whole-mesh mask operations: invert, blur, sharpen, grow, shrink, mask by cavity or peaks, and
//! box and lasso selections.
//!
//! On a dense model one pass over every vertex is a few milliseconds and a soft blur is hundreds
//! of passes, so nothing here runs inside one frame. An operation is a `Job` that works on its own
//! copy of the mask, a pass or a ring at a time, and `step` stops when its time is spent; the app
//! calls it again next frame. The mask on screen changes once, when the job is done, and only the
//! vertices that changed are sent to the GPU and kept for undo.
//!
//! Distances (how far to grow, how wide to blur) are in world units and become rings of vertices
//! through the mesh's own edge length, so the same setting feels the same on 20 thousand
//! triangles and on five million.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use glam::{Mat4, Vec2, Vec3};
use rayon::prelude::*;

use crate::mesh::SculptMesh;

/// How far the camera is from what it looks at: a point for perspective, a direction for
/// orthographic.
#[derive(Clone, Copy, Debug)]
pub enum Eye {
    Point(Vec3),
    Along(Vec3),
}

impl Eye {
    /// Whether a surface point with this normal faces the camera.
    fn faces(self, p: Vec3, n: Vec3) -> bool {
        match self {
            Eye::Point(e) => n.dot(e - p) > 0.0,
            Eye::Along(d) => n.dot(d) < 0.0,
        }
    }
}

/// What the camera sees, as a selection needs it.
#[derive(Clone, Copy, Debug)]
pub struct Sight {
    pub view: Mat4,
    pub view_proj: Mat4,
    pub eye: Eye,
    /// The view's top-left corner and size on screen, in points.
    pub origin: Vec2,
    pub size: Vec2,
    /// World units per point at the model's middle, for how thick an occluder must be.
    pub world_per_point: f32,
}

impl Sight {
    /// Screen point and view depth of a world point, if it's in front of the camera.
    fn project(&self, p: Vec3) -> Option<(Vec2, f32)> {
        let clip = self.view_proj * p.extend(1.0);
        if clip.w <= 1e-6 {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        let s = self.origin + Vec2::new((ndc.x + 1.0) * 0.5 * self.size.x, (1.0 - ndc.y) * 0.5 * self.size.y);
        let depth = -(self.view * p.extend(1.0)).z;
        Some((s, depth))
    }
}

/// The outline of a selection on screen.
#[derive(Clone, Debug)]
pub enum Shape {
    Box(Vec2, Vec2),
    Lasso(Vec<Vec2>),
}

impl Shape {
    fn bounds(&self) -> (Vec2, Vec2) {
        match self {
            Shape::Box(a, b) => (a.min(*b), a.max(*b)),
            Shape::Lasso(pts) => pts.iter().fold((Vec2::splat(f32::MAX), Vec2::splat(f32::MIN)), |(lo, hi), p| (lo.min(*p), hi.max(*p))),
        }
    }

    fn contains(&self, p: Vec2) -> bool {
        match self {
            Shape::Box(a, b) => p.cmpge(a.min(*b)).all() && p.cmple(a.max(*b)).all(),
            Shape::Lasso(pts) => {
                // Even-odd: a ray to the right crosses the outline an odd number of times inside.
                let mut inside = false;
                let mut j = pts.len().wrapping_sub(1);
                for i in 0..pts.len() {
                    let (a, b) = (pts[i], pts[j]);
                    if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
                        inside = !inside;
                    }
                    j = i;
                }
                inside
            }
        }
    }
}

#[derive(Clone, Debug)]
pub enum Op {
    Invert,
    /// Evens the mask out over its neighbours, this many times.
    Blur { passes: u32 },
    /// Pushes values apart, so soft edges firm up: each pass doubles the contrast.
    Sharpen { passes: u32 },
    Grow { rings: u32 },
    Shrink { rings: u32 },
    /// Masks the hollows (or, with `peaks`, the ridges) of the surface.
    Cavity { peaks: bool },
    /// Masks (or, with `remove`, frees) what the outline covers of the visible surface.
    Select { shape: Shape, sight: Sight, remove: bool },
}

impl Op {
    pub fn name(&self) -> &'static str {
        match self {
            Op::Invert => "Invert",
            Op::Blur { .. } => "Blur",
            Op::Sharpen { .. } => "Sharpen",
            Op::Grow { .. } => "Grow",
            Op::Shrink { .. } => "Shrink",
            Op::Cavity { peaks: false } => "Cavity",
            Op::Cavity { peaks: true } => "Peaks",
            Op::Select { shape: Shape::Box(..), .. } => "Box",
            Op::Select { shape: Shape::Lasso(_), .. } => "Lasso",
        }
    }
}

/// The mesh's usual edge length, from a sample of its vertices.
pub fn mean_edge(mesh: &SculptMesh) -> f32 {
    let n = mesh.pos.len();
    let step = (n / 2048).max(1);
    let (sum, count) = (0..n).step_by(step).fold((0.0f32, 0u32), |(s, c), v| {
        let ns = mesh.neighbours(v as u32);
        let d: f32 = ns.iter().map(|&o| mesh.pos[o as usize].distance(mesh.pos[v])).sum();
        (s + d, c + ns.len() as u32)
    });
    if count == 0 { 1.0 } else { sum / count as f32 }
}

/// How many rings of vertices reach `distance` from a vertex.
pub fn rings_for(distance: f32, edge: f32) -> u32 {
    ((distance / edge.max(1e-9)).round() as u32).clamp(1, 256)
}

/// How many blur passes spread a mask edge over `distance`: each pass smears about an edge
/// length's square, so the count grows with the square of the rings.
pub fn blur_passes_for(distance: f32, edge: f32) -> u32 {
    let rings = distance / edge.max(1e-9);
    ((rings * rings * 1.2).ceil() as u32).clamp(1, 400)
}

/// An operation under way, on its own copy of the mask.
pub struct Job {
    op: Op,
    /// The mask as the job is making it.
    work: Vec<f32>,
    scratch: Vec<f32>,
    /// Units of work done and in all, for the progress line.
    done: u32,
    total: u32,
    /// Grow and shrink: the vertices at the edge of what's spread so far, with their values.
    frontier: Vec<(u32, f32)>,
    queued: Vec<bool>,
}

impl Job {
    /// Starts an operation on the mask `values` (empty when nothing was ever masked) of a mesh of
    /// `n` vertices.
    pub fn start(op: Op, values: &[f32], n: usize) -> Job {
        let work = if values.len() == n { values.to_vec() } else { vec![0.0; n] };
        let total = match &op {
            Op::Invert | Op::Cavity { .. } | Op::Select { .. } => 1,
            Op::Blur { passes } => *passes,
            Op::Sharpen { passes } => *passes,
            // One unit to find the edge, one per ring, one to put the values back.
            Op::Grow { rings } | Op::Shrink { rings } => rings + 2,
        };
        Job { op, work, scratch: Vec::new(), done: 0, total: total.max(1), frontier: Vec::new(), queued: Vec::new() }
    }

    pub fn op(&self) -> &Op {
        &self.op
    }

    pub fn progress(&self) -> f32 {
        self.done as f32 / self.total as f32
    }

    /// Works until done or `budget` is spent; true when finished.
    pub fn step(&mut self, mesh: &SculptMesh, budget: Duration) -> bool {
        let started = Instant::now();
        while self.done < self.total {
            self.unit(mesh);
            self.done += 1;
            if started.elapsed() >= budget {
                break;
            }
        }
        self.done >= self.total
    }

    fn unit(&mut self, mesh: &SculptMesh) {
        match self.op.clone() {
            Op::Invert => self.work.par_iter_mut().for_each(|m| *m = 1.0 - *m),
            Op::Sharpen { .. } => self.work.par_iter_mut().for_each(|m| *m = ((*m - 0.5) * 2.0 + 0.5).clamp(0.0, 1.0)),
            Op::Blur { .. } => self.blur_pass(mesh),
            Op::Grow { .. } => self.spread_unit(mesh, false),
            Op::Shrink { .. } => self.spread_unit(mesh, true),
            Op::Cavity { peaks } => self.cavity(mesh, peaks),
            Op::Select { shape, sight, remove } => self.select(mesh, &shape, &sight, remove),
        }
    }

    /// Each vertex takes the average of itself and its neighbours.
    fn blur_pass(&mut self, mesh: &SculptMesh) {
        self.scratch.resize(self.work.len(), 0.0);
        let work = &self.work;
        self.scratch.par_iter_mut().enumerate().for_each(|(v, out)| {
            let ns = mesh.neighbours(v as u32);
            let sum: f32 = ns.iter().map(|&n| work[n as usize]).sum();
            *out = (work[v] + sum) / (1 + ns.len()) as f32;
        });
        std::mem::swap(&mut self.work, &mut self.scratch);
    }

    /// Unit 0 finds the edge of the mask, the units after it each spread it one ring, the last
    /// puts shrink's flipped values right way round again.
    fn spread_unit(&mut self, mesh: &SculptMesh, erode: bool) {
        if self.done == 0 {
            // Erode is dilate on the opposite mask.
            if erode {
                self.work.par_iter_mut().for_each(|m| *m = 1.0 - *m);
            }
            let work = &self.work;
            self.frontier = (0..work.len() as u32)
                .into_par_iter()
                .filter(|&v| work[v as usize] > 0.0 && mesh.neighbours(v).iter().any(|&n| work[n as usize] < work[v as usize]))
                .map(|v| (v, work[v as usize]))
                .collect();
            self.queued = vec![false; work.len()];
        } else if self.done + 1 < self.total {
            let mut next: Vec<(u32, f32)> = Vec::with_capacity(self.frontier.len());
            for &(v, value) in &self.frontier {
                for &n in mesh.neighbours(v) {
                    if self.work[n as usize] < value {
                        self.work[n as usize] = value;
                        if !std::mem::replace(&mut self.queued[n as usize], true) {
                            next.push((n, 0.0));
                        }
                    }
                }
            }
            for item in &mut next {
                item.1 = self.work[item.0 as usize];
                self.queued[item.0 as usize] = false;
            }
            self.frontier = next;
        } else {
            if erode {
                self.work.par_iter_mut().for_each(|m| *m = 1.0 - *m);
            }
            self.frontier = Vec::new();
            self.queued = Vec::new();
        }
    }

    /// How far each vertex sits below (cavity) or above (peaks) the middle of its neighbours,
    /// against the model's size: a ball reads as -1 and a flat as 0, so a bowl reads positive.
    fn cavity(&mut self, mesh: &SculptMesh, peaks: bool) {
        let size = curvature_size(mesh);
        let work = &mut self.work;
        work.par_iter_mut().enumerate().for_each(|(v, m)| {
            if !mesh.neighbours(v as u32).is_empty() {
                *m = m.max(cavity_value(mesh, v as u32, size, peaks));
            }
        });
    }

    fn select(&mut self, mesh: &SculptMesh, shape: &Shape, sight: &Sight, remove: bool) {
        let n = mesh.pos.len();
        let edge = mean_edge(mesh);
        // Cells about as wide as the vertices are far apart, so each holds one or more of them.
        let cell = (edge / sight.world_per_point.max(1e-9)).clamp(2.0, 10.0);
        let (lo, hi) = shape.bounds();
        let (lo, hi) = (lo.max(sight.origin), hi.min(sight.origin + sight.size));
        if lo.x >= hi.x || lo.y >= hi.y {
            return;
        }
        let cols = ((hi.x - lo.x) / cell).ceil() as usize + 1;
        let rows = ((hi.y - lo.y) / cell).ceil() as usize + 1;
        // The nearest front-facing depth in each cell, as bits (positive floats sort as integers).
        let nearest: Vec<AtomicU32> = (0..cols * rows).map(|_| AtomicU32::new(f32::MAX.to_bits())).collect();
        let cell_of = |s: Vec2| -> Option<usize> {
            (s.cmpge(lo).all() && s.cmple(hi).all()).then(|| ((s.y - lo.y) / cell) as usize * cols + ((s.x - lo.x) / cell) as usize)
        };
        (0..n).into_par_iter().for_each(|v| {
            let p = mesh.pos[v];
            if !sight.eye.faces(p, mesh.nrm[v]) {
                return;
            }
            if let Some((s, depth)) = sight.project(p)
                && let Some(c) = cell_of(s)
            {
                nearest[c].fetch_min(depth.to_bits(), Ordering::Relaxed);
            }
        });
        // How much nearer than the front a vertex may be and still count as on it: the slope of a
        // surface seen at a glancing angle across a cell, and a little over an edge.
        let slack = cell * sight.world_per_point * 3.0 + edge * 2.0;
        let value = if remove { 0.0 } else { 1.0 };
        let nearest = &nearest;
        self.work.par_iter_mut().enumerate().for_each(|(v, m)| {
            let p = mesh.pos[v];
            if !sight.eye.faces(p, mesh.nrm[v]) {
                return;
            }
            let Some((s, depth)) = sight.project(p) else { return };
            let Some(c) = cell_of(s) else { return };
            if shape.contains(s) && depth <= f32::from_bits(nearest[c].load(Ordering::Relaxed)) + slack {
                *m = value;
            }
        });
    }

    /// The finished mask, and which vertices differ from `before` (empty when it was never made),
    /// with the values they had: what undo needs.
    pub fn finish(self, before: &[f32]) -> (Vec<f32>, Vec<u32>, Vec<f32>) {
        let (verts, old) = diff(before, &self.work);
        (self.work, verts, old)
    }
}

/// The vertices where `now` differs from `before` (empty means all zero), and their old values.
pub fn diff(before: &[f32], now: &[f32]) -> (Vec<u32>, Vec<f32>) {
    let old = |v: usize| before.get(v).copied().unwrap_or(0.0);
    let verts: Vec<u32> = (0..now.len() as u32).into_par_iter().filter(|&v| now[v as usize] != old(v as usize)).collect();
    let values = verts.iter().map(|&v| old(v as usize)).collect();
    (verts, values)
}

/// The size the curvature measure is against: half the longest side of the model's box, which is
/// a ball's own radius (the box's half diagonal would read a plain ball as gently ridged).
pub fn curvature_size(mesh: &SculptMesh) -> f32 {
    let b = mesh.bounds();
    ((b.max - b.min).max_element() * 0.5).max(1e-6)
}

/// How hollow (or, with `peaks`, how ridged) the surface is at vertex `v`, 0..1: how far it sits
/// below (above) the middle of its neighbours, against the model's `size`. A ball of the model's
/// size reads as -1 and a flat as 0, so a bowl reads positive and "peaks" means more curved than a
/// ball. The Masking menu's by-cavity and by-peaks and the cavity and peaks auto-masks share it.
#[inline]
pub fn cavity_value(mesh: &SculptMesh, v: u32, size: f32, peaks: bool) -> f32 {
    let ns = mesh.neighbours(v);
    if ns.is_empty() {
        return 0.0;
    }
    let p = mesh.pos[v as usize];
    let avg = ns.iter().map(|&n| mesh.pos[n as usize]).sum::<Vec3>() / ns.len() as f32;
    let reach = ns.iter().map(|&n| mesh.pos[n as usize].distance(p)).sum::<f32>() / ns.len() as f32;
    let bend = 2.0 * (avg - p).dot(mesh.nrm[v as usize]) / (reach * reach).max(1e-12) * size.max(1e-6);
    let x = if peaks { -bend - 1.0 } else { bend };
    smoothstep(0.3, 1.8, x)
}

pub(crate) fn smoothstep(lo: f32, hi: f32, x: f32) -> f32 {
    let t = ((x - lo) / (hi - lo)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(op: Op, mesh: &SculptMesh, values: &[f32]) -> Vec<f32> {
        let mut job = Job::start(op, values, mesh.pos.len());
        while !job.step(mesh, Duration::from_millis(5)) {}
        job.finish(values).0
    }

    /// 1 on the +Z cap of a sphere, 0 elsewhere.
    fn cap(mesh: &SculptMesh, height: f32) -> Vec<f32> {
        mesh.pos.iter().map(|p| if p.z > height { 1.0 } else { 0.0 }).collect()
    }

    fn count(v: &[f32]) -> usize {
        v.iter().filter(|&&m| m > 0.5).count()
    }

    #[test]
    fn invert_flips_every_value_and_twice_is_nothing() {
        let m = SculptMesh::icosphere(3, 1.0);
        let start = cap(&m, 0.5);
        let once = run(Op::Invert, &m, &start);
        assert_eq!(count(&once) + count(&start), m.pos.len());
        assert_eq!(run(Op::Invert, &m, &once), start);
        // From nothing, invert masks the lot.
        assert_eq!(count(&run(Op::Invert, &m, &[])), m.pos.len());
    }

    #[test]
    fn grow_widens_by_the_rings_asked_and_shrink_undoes_it() {
        let m = SculptMesh::icosphere(5, 1.0);
        let start = cap(&m, 0.8);
        let one = run(Op::Grow { rings: 1 }, &m, &start);
        let three = run(Op::Grow { rings: 3 }, &m, &start);
        assert!(count(&start) < count(&one) && count(&one) < count(&three));
        // Every vertex the first ring added touches one that was already masked.
        for v in 0..m.pos.len() {
            if one[v] > 0.5 && start[v] < 0.5 {
                assert!(m.neighbours(v as u32).iter().any(|&n| start[n as usize] > 0.5));
            }
        }
        // Three rings out is further than one, but no vertex jumps past the third ring.
        for v in 0..m.pos.len() {
            if three[v] > 0.5 && start[v] < 0.5 {
                let mut ring = vec![v as u32];
                let mut seen = vec![v as u32];
                let mut found = false;
                for _ in 0..3 {
                    ring = ring.iter().flat_map(|&r| m.neighbours(r).iter().copied()).filter(|n| !seen.contains(n)).collect();
                    seen.extend(&ring);
                    if ring.iter().any(|&r| start[r as usize] > 0.5) {
                        found = true;
                        break;
                    }
                }
                assert!(found, "vertex {v} is more than three rings from the mask");
            }
        }
        let back = run(Op::Shrink { rings: 3 }, &m, &three);
        // Back to about where it began: no smaller than the start, and not much bigger.
        assert!(count(&back) >= count(&start) && count(&back) < count(&one), "{} {} {}", count(&start), count(&back), count(&one));
    }

    #[test]
    fn shrink_eats_a_mask_from_its_edge_and_a_full_mask_stays_full() {
        let m = SculptMesh::icosphere(5, 1.0);
        let start = cap(&m, 0.8);
        let less = run(Op::Shrink { rings: 2 }, &m, &start);
        assert!(count(&less) < count(&start) && count(&less) > 0);
        assert!(less.iter().zip(&start).all(|(l, s)| l <= s));
        let all = vec![1.0; m.pos.len()];
        assert_eq!(count(&run(Op::Shrink { rings: 5 }, &m, &all)), m.pos.len());
        assert_eq!(count(&run(Op::Grow { rings: 5 }, &m, &vec![0.0; m.pos.len()])), 0);
    }

    #[test]
    fn blur_softens_the_edge_and_keeps_the_middle() {
        let m = SculptMesh::icosphere(5, 1.0);
        let start = cap(&m, 0.6);
        let soft = run(Op::Blur { passes: 6 }, &m, &start);
        let between = soft.iter().filter(|&&v| v > 0.05 && v < 0.95).count();
        assert!(between > 20, "{between}");
        assert!(soft.iter().all(|&v| (0.0..=1.0).contains(&v)));
        // The deep middle of the cap is still fully masked, the far side untouched.
        let top = m.pos.iter().position(|p| p.z > 0.99).unwrap();
        assert!(soft[top] > 0.99);
        let bottom = m.pos.iter().position(|p| p.z < -0.99).unwrap();
        assert_eq!(soft[bottom], 0.0);
    }

    #[test]
    fn sharpen_firms_a_soft_edge_up() {
        let m = SculptMesh::icosphere(5, 1.0);
        let soft = run(Op::Blur { passes: 8 }, &m, &cap(&m, 0.6));
        let firm = run(Op::Sharpen { passes: 2 }, &m, &soft);
        let between = |v: &[f32]| v.iter().filter(|&&x| x > 0.05 && x < 0.95).count();
        assert!(between(&firm) < between(&soft) / 2, "{} {}", between(&firm), between(&soft));
    }

    #[test]
    fn cavity_masks_a_dent_and_not_a_plain_sphere() {
        let mut m = SculptMesh::icosphere(6, 1.0);
        assert_eq!(count(&run(Op::Cavity { peaks: false }, &m, &[])), 0);
        // Push a smooth round dent into the +Z cap.
        let dent: Vec<f32> = m.pos.iter().map(|p| (-(p.distance(Vec3::Z) / 0.25).powi(2)).exp()).collect();
        for (p, d) in m.pos.iter_mut().zip(&dent) {
            *p *= 1.0 - 0.3 * d;
        }
        let all: Vec<u32> = (0..m.pos.len() as u32).collect();
        m.refresh_normals(&all);
        let hollow = run(Op::Cavity { peaks: false }, &m, &[]);
        let at_dent: f32 = dent.iter().zip(&hollow).filter(|(d, _)| **d > 0.7).map(|(_, &h)| h).sum::<f32>();
        let far: f32 = m.pos.iter().zip(&hollow).filter(|(p, _)| p.z < 0.0).map(|(_, &h)| h).sum::<f32>();
        assert!(at_dent > 5.0, "{at_dent}");
        assert_eq!(far, 0.0);
        // The rim of the dent is a ridge, so peaks finds something there, and little in the bowl.
        let ridge = run(Op::Cavity { peaks: true }, &m, &[]);
        assert!(count(&ridge) > 0);
        let in_bowl = dent.iter().zip(&ridge).filter(|(d, _)| **d > 0.7).map(|(_, &r)| r).sum::<f32>();
        assert!(in_bowl < at_dent / 4.0, "{in_bowl} {at_dent}");
        // Adding to a mask keeps what was there.
        let both = run(Op::Cavity { peaks: false }, &m, &cap(&m, 0.0).iter().map(|c| c * 0.5).collect::<Vec<_>>());
        assert!(both.iter().zip(&hollow).all(|(b, h)| b >= h));
    }

    fn front_sight(size: f32) -> Sight {
        // Looking down -Z from z = 4, a unit of world is about 200 points on a 1000-point view.
        let view = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO, Vec3::Y);
        let proj = Mat4::perspective_rh(35f32.to_radians(), 1.0, 0.1, 50.0);
        Sight { view, view_proj: proj * view, eye: Eye::Point(Vec3::new(0.0, 0.0, 4.0)), origin: Vec2::ZERO, size: Vec2::splat(size), world_per_point: 4.0 * (17.5f32.to_radians()).tan() * 2.0 / size }
    }

    #[test]
    fn a_box_masks_the_visible_front_only() {
        let m = SculptMesh::icosphere(6, 1.0);
        let sight = front_sight(1000.0);
        // A box round the middle of the view.
        let shape = Shape::Box(Vec2::new(300.0, 300.0), Vec2::new(700.0, 700.0));
        let got = run(Op::Select { shape, sight, remove: false }, &m, &[]);
        let masked: Vec<usize> = (0..m.pos.len()).filter(|&v| got[v] > 0.5).collect();
        assert!(masked.len() > 50);
        // Everything masked is on the near half and inside the box; nothing behind is.
        assert!(masked.iter().all(|&v| m.pos[v].z > 0.0));
        assert!(masked.iter().all(|&v| {
            let (s, _) = sight.project(m.pos[v]).unwrap();
            s.x > 299.0 && s.x < 701.0 && s.y > 299.0 && s.y < 701.0
        }));
        // And every near-half vertex inside the box was caught.
        let missed = (0..m.pos.len()).filter(|&v| {
            let (s, _) = sight.project(m.pos[v]).unwrap();
            m.pos[v].z > 0.05 && s.x > 301.0 && s.x < 699.0 && s.y > 301.0 && s.y < 699.0 && got[v] < 0.5
        });
        assert_eq!(missed.count(), 0);
        // Removing frees them again.
        let freed = run(Op::Select { shape: Shape::Box(Vec2::new(300.0, 300.0), Vec2::new(700.0, 700.0)), sight, remove: true }, &m, &got);
        assert_eq!(count(&freed), 0);
    }

    #[test]
    fn a_lasso_follows_its_outline() {
        let m = SculptMesh::icosphere(6, 1.0);
        let sight = front_sight(1000.0);
        // A triangle on the left of the view.
        let tri = vec![Vec2::new(300.0, 300.0), Vec2::new(500.0, 500.0), Vec2::new(300.0, 700.0)];
        let got = run(Op::Select { shape: Shape::Lasso(tri.clone()), sight, remove: false }, &m, &[]);
        assert!(count(&got) > 20);
        for v in 0..m.pos.len() {
            if got[v] > 0.5 {
                let (s, _) = sight.project(m.pos[v]).unwrap();
                assert!(Shape::Lasso(tri.clone()).contains(s));
            }
        }
        // Nothing from the right half of the view.
        assert!((0..m.pos.len()).all(|v| got[v] < 0.5 || m.pos[v].x < 0.0));
    }

    #[test]
    fn a_selection_stops_at_what_is_in_front() {
        // Two spheres behind one another: a box over both only catches the near one.
        let near = SculptMesh::icosphere(5, 0.5);
        let far = SculptMesh::icosphere(5, 1.0);
        let mut pos = near.pos.clone();
        pos.extend(far.pos.iter().map(|p| *p - Vec3::Z * 2.0));
        let mut tris = (*near.tris).clone();
        let base = near.pos.len() as u32;
        tris.extend(far.tris.iter().map(|t| [t[0] + base, t[1] + base, t[2] + base]));
        let m = SculptMesh::new(pos, tris);
        let sight = front_sight(1000.0);
        let got = run(Op::Select { shape: Shape::Box(Vec2::new(400.0, 400.0), Vec2::new(600.0, 600.0)), sight, remove: false }, &m, &[]);
        let near_hit = (0..m.pos.len()).filter(|&v| got[v] > 0.5 && m.pos[v].z > -0.9).count();
        let far_hit = (0..m.pos.len()).filter(|&v| got[v] > 0.5 && m.pos[v].z < -0.9).count();
        assert!(near_hit > 20, "{near_hit}");
        assert_eq!(far_hit, 0);
    }

    #[test]
    fn a_job_that_runs_out_of_time_carries_on_next_frame() {
        let m = SculptMesh::icosphere(5, 1.0);
        let mut job = Job::start(Op::Blur { passes: 40 }, &cap(&m, 0.6), m.pos.len());
        assert!(!job.step(&m, Duration::ZERO));
        assert!(job.progress() > 0.0 && job.progress() < 1.0);
        while !job.step(&m, Duration::ZERO) {}
        assert_eq!(job.progress(), 1.0);
    }

    #[test]
    fn what_changed_is_listed_with_its_old_values() {
        let (verts, old) = diff(&[0.0, 0.5, 1.0, 0.0], &[0.0, 1.0, 1.0, 0.25]);
        assert_eq!((verts, old), (vec![1, 3], vec![0.5, 0.0]));
        // A mask never made counts as all zero.
        let (verts, old) = diff(&[], &[0.0, 1.0]);
        assert_eq!((verts, old), (vec![1], vec![0.0]));
    }

    #[test]
    fn distances_become_rings_and_passes() {
        assert_eq!(rings_for(0.1, 0.01), 10);
        assert_eq!(rings_for(0.0001, 0.01), 1);
        assert!(blur_passes_for(0.1, 0.01) > blur_passes_for(0.05, 0.01));
        let m = SculptMesh::icosphere(5, 1.0);
        let e = mean_edge(&m);
        assert!(e > 0.03 && e < 0.1, "{e}");
    }

    /// Times each operation on a mesh of `BARRO_BENCH` (default 9, 5.2 million triangles):
    /// `cargo test --release timing -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn timing_on_a_dense_mesh() {
        let level = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(9);
        let m = SculptMesh::icosphere(level, 1.0);
        let n = m.pos.len();
        let edge = mean_edge(&m);
        let start = cap(&m, 0.6);
        let time = |name: &str, op: Op| {
            let t = Instant::now();
            let mut job = Job::start(op, &start, n);
            let mut frames = 1;
            let mut longest = Duration::ZERO;
            loop {
                let f = Instant::now();
                let done = job.step(&m, Duration::from_millis(6));
                longest = longest.max(f.elapsed());
                if done {
                    break;
                }
                frames += 1;
            }
            let (_, verts, _) = job.finish(&start);
            println!("{name:>8}: {:>7.1} ms in all, {frames} frames, longest {:.1} ms, {} vertices changed", t.elapsed().as_secs_f32() * 1000.0, longest.as_secs_f32() * 1000.0, verts.len());
        };
        println!("{n} vertices, edge {edge:.5}");
        let distance = 0.08;
        time("invert", Op::Invert);
        time("sharpen", Op::Sharpen { passes: 1 });
        time("grow", Op::Grow { rings: rings_for(distance, edge) });
        time("shrink", Op::Shrink { rings: rings_for(distance, edge) });
        time("blur", Op::Blur { passes: blur_passes_for(distance, edge) });
        time("cavity", Op::Cavity { peaks: false });
        let sight = front_sight(1000.0);
        time("box", Op::Select { shape: Shape::Box(Vec2::new(200.0, 200.0), Vec2::new(800.0, 800.0)), sight, remove: false });
    }
}
