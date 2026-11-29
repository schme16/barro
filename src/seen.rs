//! What the camera can see of the model, for a box or lasso: a grid of the nearest depth in each
//! cell of the outline's bounds, from the triangles themselves.
//!
//! The mask's box used to take the nearest *point* in each cell and allow a few cells of slack, so
//! a thin sheet in front of the clay (an eyelid, a cloth, a shell) only held back what sat within
//! the slack behind it, and clay further back, seen through the gaps between the sheet's points,
//! leaked in. Now every triangle that isn't hidden is laid onto the grid (both faces: the view
//! draws both), so a sheet covers the cells it covers, and the allowance for how much nearer
//! the front may be is what the slope of the surface itself explains across one cell: a few
//! hundredths of an edge when the surface faces the camera, more as it turns edge on.

use std::sync::atomic::{AtomicU32, Ordering};

use glam::{Vec2, Vec3};
use rayon::prelude::*;

use crate::maskops::{Eye, Shape, Sight, mean_edge};
use crate::mesh::SculptMesh;

/// The steepest a surface is taken to lean from face-on when allowing for its slope (tangent of the angle).
const MAX_LEAN: f32 = 8.0;

pub struct Seen {
    sight: Sight,
    lo: Vec2,
    hi: Vec2,
    cell: f32,
    cols: usize,
    /// The nearest view depth in each cell, `f32::MAX` where nothing is.
    nearest: Vec<f32>,
    edge: f32,
}

impl Seen {
    /// The grid for what `shape` covers of the view. None when the outline is off the view altogether.
    pub fn build(mesh: &SculptMesh, shape: &Shape, sight: &Sight) -> Option<Seen> {
        let hidden = mesh.hide.any();
        let (lo, hi) = shape.bounds();
        Seen::over(&mesh.pos, &mesh.tris, lo, hi, sight, mean_edge(mesh), &|t| hidden && mesh.hide.tri(t), &|v| hidden && mesh.hide.vert(v))
    }

    /// The same for a plain list of points and triangles (the cut's, whose points the camera sees through the matrices of `sight`),
    /// over the screen box `lo` to `hi`. `edge` is about how long the triangles' edges are; hidden triangles and points don't count as in front.
    pub fn over(pos: &[Vec3], tris: &[[u32; 3]], lo: Vec2, hi: Vec2, sight: &Sight, edge: f32, hidden_tri: &(dyn Fn(usize) -> bool + Sync), hidden_vert: &(dyn Fn(usize) -> bool + Sync)) -> Option<Seen> {
        // Cells about as wide as the points are far apart, so each holds one or more of them.
        let cell = (edge / sight.world_per_point.max(1e-9)).clamp(2.0, 10.0);
        let (lo, hi) = (lo.max(sight.origin), hi.min(sight.origin + sight.size));
        if lo.x >= hi.x || lo.y >= hi.y {
            return None;
        }
        let cols = ((hi.x - lo.x) / cell).ceil() as usize + 1;
        let rows = ((hi.y - lo.y) / cell).ceil() as usize + 1;
        let grid: Vec<AtomicU32> = (0..cols * rows).map(|_| AtomicU32::new(f32::MAX.to_bits())).collect();
        let at = |s: Vec2| -> Option<usize> { (s.cmpge(lo).all() && s.cmple(hi).all()).then(|| ((s.y - lo.y) / cell) as usize * cols + ((s.x - lo.x) / cell) as usize) };
        // Depths are positive, so their bits sort as integers and an atomic min finds the nearest.
        let put = |c: usize, depth: f32| {
            grid[c].fetch_min(depth.to_bits(), Ordering::Relaxed);
        };
        (0..pos.len()).into_par_iter().for_each(|v| {
            if hidden_vert(v) {
                return;
            }
            if let Some((s, depth)) = sight.project(pos[v])
                && let Some(c) = at(s)
            {
                put(c, depth);
            }
        });
        // The triangles bigger than a cell cover cells no point sits in.
        let half = cell * 0.5;
        (0..tris.len()).into_par_iter().for_each(|t| {
            if hidden_tri(t) {
                return;
            }
            let [a, b, c] = tris[t];
            let (Some((sa, da)), Some((sb, db)), Some((sc, dc))) = (sight.project(pos[a as usize]), sight.project(pos[b as usize]), sight.project(pos[c as usize])) else { return };
            let (tl, br) = (sa.min(sb).min(sc), sa.max(sb).max(sc));
            if br.x < lo.x || br.y < lo.y || tl.x > hi.x || tl.y > hi.y {
                return;
            }
            // Only the ones that span a cell centre need laying down.
            let (c0, c1) = (((tl.max(lo) - lo - Vec2::splat(half)) / cell).ceil().max(Vec2::ZERO), ((br.min(hi) - lo - Vec2::splat(half)) / cell).floor());
            if c1.x < c0.x || c1.y < c0.y {
                return;
            }
            let area = (sb - sa).perp_dot(sc - sa);
            if area.abs() < 1e-9 {
                return;
            }
            for cy in c0.y as usize..=c1.y as usize {
                for cx in c0.x as usize..=c1.x as usize {
                    let p = lo + Vec2::new(cx as f32 + 0.5, cy as f32 + 0.5) * cell;
                    let w0 = (sb - p).perp_dot(sc - p) / area;
                    let w1 = (sc - p).perp_dot(sa - p) / area;
                    let w2 = 1.0 - w0 - w1;
                    if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0
                        && let Some(cell_at) = at(p)
                    {
                        put(cell_at, w0 * da + w1 * db + w2 * dc);
                    }
                }
            }
        });
        let nearest = grid.into_iter().map(|a| f32::from_bits(a.into_inner())).collect();
        Some(Seen { sight: *sight, lo, hi, cell, cols, nearest, edge })
    }

    /// Whether a point of the surface with this normal is inside the outline and nothing is in front of it.
    pub fn sees(&self, shape: &Shape, p: Vec3, normal: Vec3) -> bool {
        let Some((s, depth)) = self.sight.project(p) else { return false };
        self.sees_at(shape, s, depth, p, normal)
    }

    /// Whether nothing is in front of a point of the surface with this normal, wherever it is on the screen (the outline is the caller's business).
    pub fn visible(&self, p: Vec3, normal: Vec3) -> bool {
        let Some((s, depth)) = self.sight.project(p) else { return false };
        if !(s.cmpge(self.lo).all() && s.cmple(self.hi).all()) {
            return false;
        }
        let c = ((s.y - self.lo.y) / self.cell) as usize * self.cols + ((s.x - self.lo.x) / self.cell) as usize;
        self.nearest.get(c).is_some_and(|&front| depth <= front + self.allowance(p, normal))
    }

    /// The same, for a point already projected to `s` at view depth `depth`.
    pub fn sees_at(&self, shape: &Shape, s: Vec2, depth: f32, p: Vec3, normal: Vec3) -> bool {
        if !(s.cmpge(self.lo).all() && s.cmple(self.hi).all()) || !shape.contains(s) {
            return false;
        }
        let c = ((s.y - self.lo.y) / self.cell) as usize * self.cols + ((s.x - self.lo.x) / self.cell) as usize;
        let Some(&front) = self.nearest.get(c) else { return false };
        depth <= front + self.allowance(p, normal)
    }

    /// How much nearer the front of a cell may be than a point of the surface in it and still be that surface:
    /// its slope across the cell, and a little over an edge.
    fn allowance(&self, p: Vec3, normal: Vec3) -> f32 {
        let along = match self.sight.eye {
            Eye::Point(e) => (p - e).normalize_or_zero(),
            Eye::Along(d) => d,
        };
        let facing = normal.dot(along).abs().max(1e-3);
        let lean = ((1.0 - facing * facing).max(0.0).sqrt() / facing).min(MAX_LEAN);
        1.5 * self.cell * self.sight.world_per_point * lean + self.edge * 0.15
    }
}
