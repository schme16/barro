//! Cutting a model along a shape drawn on the screen: a lasso, a box or a line, taken straight through the model along the way
//! you look. The cut is made against the triangles themselves, not a grid or voxels: wherever the outline's edge passes through a
//! triangle the triangle is split along it, and the pieces on either side are told apart.
//!
//! How it stays watertight. The outline becomes a polygon on the screen (a line becomes a half plane cut to a polygon too). Every
//! model point is projected and is inside or outside it. A triangle with all three points on one side, and no outline edge
//! across it, is left alone and goes with its points. The rest (a few thousand in a model of millions) are cut: each of their
//! three edges is crossed by the outline edges in a few places, and a crossing is one new point, found once per mesh edge from the
//! edge's two points in index order, so the two triangles that share the edge find the very same point (to the last bit).
//! Inside a triangle the outline's pieces and the triangle's own sides make a small planar graph; its faces are told inside
//! from outside by walking across the outline's pieces from a corner whose side is known (so the answer can't disagree with
//! the crossings, however near a corner the outline passes), then each face is triangulated by clipping ears. Faces keep the
//! winding of the triangle they came from.
//!
//! Two things keep a flat view from tripping it. The camera is turned by a hair (a few hundredths of a point on the screen) so a
//! face seen exactly edge on, as the sides of a cube are from the front, still has a width to cut; and an outline that sits
//! wholly inside one triangle (a hole drawn in the middle of a big flat face) first splits that triangle in three round a
//! point inside the outline, so the outline crosses something.
//!
//! A symmetry copy is another pass with the outline mirrored, over the result of the first. Nothing in here touches the GPU.

use std::collections::HashMap;

use glam::{DMat4, DVec2, Vec2, Vec3};
use rayon::prelude::*;

use crate::maskops::{Eye, Sight};
use crate::mesh::is_blank;
use crate::seen::Seen;

/// Nearer the camera than this a point isn't projected, and a triangle with one is left alone.
const W_MIN: f64 = 1e-6;

/// Marks a vertex number that stands for one of the outline's corners until all of them are numbered.
const CORNER: u32 = 1 << 31;

// ---------------------------------------------------------------------------------------------
// The outline

/// The outline on the screen, closed, with the places it crosses itself already made into corners (so every piece of it
/// has the inside on one side and the outside on the other), and a grid and rows to find its pieces fast.
pub struct Polygon {
    pub pts: Vec<DVec2>,
    /// Which corner each point is: the two visits to a place the outline crosses itself are one corner.
    pub node: Vec<u32>,
    lo: DVec2,
    hi: DVec2,
    rows: Vec<Vec<u32>>,
    grid: Vec<Vec<u32>>,
    side: usize,
}

/// Where segment `a`-`b` crosses `p`-`q`, as how far along each (the first strictly inside, the second including its start).
fn seg_hit(a: DVec2, b: DVec2, p: DVec2, q: DVec2) -> Option<(f64, f64)> {
    let r = b - a;
    let e = q - p;
    let d = r.perp_dot(e);
    if d == 0.0 {
        return None;
    }
    let ap = p - a;
    let u = ap.perp_dot(e) / d;
    let s = ap.perp_dot(r) / d;
    (u > 0.0 && u < 1.0 && s >= 0.0 && s < 1.0).then_some((u, s))
}

impl Polygon {
    /// The polygon through `raw` (closed by itself). `None` when there's no area to it.
    pub fn new(raw: &[DVec2]) -> Option<Polygon> {
        let mut p: Vec<DVec2> = Vec::with_capacity(raw.len());
        for &q in raw {
            if p.last().is_none_or(|l| l.distance_squared(q) > 1e-12) {
                p.push(q);
            }
        }
        while p.len() > 1 && p[0].distance_squared(p[p.len() - 1]) <= 1e-12 {
            p.pop();
        }
        if p.len() < 3 {
            return None;
        }
        let n = p.len();
        // Where it crosses itself, a corner is made on both pieces.
        let mut extra: Vec<Vec<(f64, DVec2, u32)>> = vec![Vec::new(); n];
        let mut next_node = n as u32;
        for i in 0..n {
            let (a, b) = (p[i], p[(i + 1) % n]);
            let (alo, ahi) = (a.min(b), a.max(b));
            for j in i + 2..n {
                if i == 0 && j == n - 1 {
                    continue;
                }
                let (c, d) = (p[j], p[(j + 1) % n]);
                if c.x.min(d.x) > ahi.x || c.x.max(d.x) < alo.x || c.y.min(d.y) > ahi.y || c.y.max(d.y) < alo.y {
                    continue;
                }
                let r = b - a;
                let e = d - c;
                let den = r.perp_dot(e);
                if den == 0.0 {
                    continue;
                }
                let u = (c - a).perp_dot(e) / den;
                let s = (c - a).perp_dot(r) / den;
                if u > 1e-12 && u < 1.0 - 1e-12 && s > 1e-12 && s < 1.0 - 1e-12 {
                    let x = a + r * u;
                    extra[i].push((u, x, next_node));
                    extra[j].push((s, x, next_node));
                    next_node += 1;
                }
            }
        }
        let mut pts = Vec::with_capacity(n + 2 * (next_node as usize - n));
        let mut node = Vec::with_capacity(pts.capacity());
        for i in 0..n {
            pts.push(p[i]);
            node.push(i as u32);
            let mut e = std::mem::take(&mut extra[i]);
            e.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (_, x, id) in e {
                pts.push(x);
                node.push(id);
            }
        }
        Some(Polygon::index(pts, node))
    }

    fn index(pts: Vec<DVec2>, node: Vec<u32>) -> Polygon {
        let n = pts.len();
        let (lo, hi) = pts.iter().fold((DVec2::splat(f64::MAX), DVec2::splat(f64::MIN)), |(l, h), p| (l.min(*p), h.max(*p)));
        let side = ((n as f64).sqrt() * 2.0).clamp(4.0, 128.0) as usize;
        let mut poly = Polygon { pts, node, lo, hi, rows: Vec::new(), grid: Vec::new(), side };
        poly.rows = vec![Vec::new(); side];
        poly.grid = vec![Vec::new(); side * side];
        let size = (hi - lo).max(DVec2::splat(1e-9));
        let (cw, ch) = (size.x / side as f64, size.y / side as f64);
        let cell = |v: f64, lo: f64, w: f64| (((v - lo) / w).floor() as isize).clamp(0, side as isize - 1) as usize;
        for i in 0..n {
            let (a, b) = (poly.pts[i], poly.pts[(i + 1) % n]);
            let (r0, r1) = (cell(a.y.min(b.y), lo.y, ch), cell(a.y.max(b.y), lo.y, ch));
            for r in r0..=r1 {
                poly.rows[r].push(i as u32);
                // The part of the piece in this row of cells, and so the columns it crosses.
                let (y0, y1) = (lo.y + r as f64 * ch, lo.y + (r + 1) as f64 * ch);
                let (ya, yb) = (a.y.min(b.y).max(y0), a.y.max(b.y).min(y1));
                let (xa, xb) = if (b.y - a.y).abs() < 1e-12 {
                    (a.x.min(b.x), a.x.max(b.x))
                } else {
                    let at = |y: f64| a.x + (y - a.y) * (b.x - a.x) / (b.y - a.y);
                    (at(ya).min(at(yb)), at(ya).max(at(yb)))
                };
                let (c0, c1) = (cell(xa - cw * 1e-6, lo.x, cw), cell(xb + cw * 1e-6, lo.x, cw));
                for c in c0..=c1 {
                    let g = &mut poly.grid[r * side + c];
                    if g.last() != Some(&(i as u32)) {
                        g.push(i as u32);
                    }
                }
            }
        }
        poly
    }

    /// The piece of the outline from corner `i` to the next.
    #[inline]
    pub fn edge(&self, i: usize) -> (DVec2, DVec2) {
        (self.pts[i], self.pts[(i + 1) % self.pts.len()])
    }

    /// Whether `p` is inside (even-odd, like the mask's lasso).
    pub fn contains(&self, p: DVec2) -> bool {
        if p.cmplt(self.lo).any() || p.cmpgt(self.hi).any() {
            return false;
        }
        let size = (self.hi.y - self.lo.y).max(1e-9);
        let r = (((p.y - self.lo.y) / size * self.side as f64) as usize).min(self.side - 1);
        let mut inside = false;
        for &i in &self.rows[r] {
            let (a, b) = self.edge(i as usize);
            if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
                inside = !inside;
            }
        }
        inside
    }

    fn cells(&self, lo: DVec2, hi: DVec2) -> Option<(usize, usize, usize, usize)> {
        if hi.x < self.lo.x || hi.y < self.lo.y || lo.x > self.hi.x || lo.y > self.hi.y {
            return None;
        }
        let size = (self.hi - self.lo).max(DVec2::splat(1e-9));
        let s = self.side as f64;
        let c = |v: f64, lo: f64, w: f64| (((v - lo) / w * s).floor() as isize).clamp(0, self.side as isize - 1) as usize;
        Some((c(lo.x, self.lo.x, size.x), c(hi.x, self.lo.x, size.x), c(lo.y, self.lo.y, size.y), c(hi.y, self.lo.y, size.y)))
    }

    /// Whether any piece of the outline is near this box on the screen.
    fn anything_in(&self, lo: DVec2, hi: DVec2) -> bool {
        let Some((c0, c1, r0, r1)) = self.cells(lo, hi) else { return false };
        (r0..=r1).any(|r| (c0..=c1).any(|c| !self.grid[r * self.side + c].is_empty()))
    }

    /// The pieces of the outline within `r` of a point, as their two ends.
    pub fn near_edges(&self, p: DVec2, r: f64) -> impl Iterator<Item = (DVec2, DVec2)> + '_ {
        let mut v = Vec::new();
        self.near(p - DVec2::splat(r), p + DVec2::splat(r), &mut v);
        v.into_iter().map(move |i| self.edge(i as usize))
    }

    /// The pieces of the outline that may be in this box on the screen, each once.
    fn near(&self, lo: DVec2, hi: DVec2, out: &mut Vec<u32>) {
        out.clear();
        let Some((c0, c1, r0, r1)) = self.cells(lo, hi) else { return };
        for r in r0..=r1 {
            for c in c0..=c1 {
                out.extend_from_slice(&self.grid[r * self.side + c]);
            }
        }
        out.sort_unstable();
        out.dedup();
    }

    /// A point surely inside: the middle of an ear of the outline that has nothing in it.
    pub fn inside_point(&self) -> DVec2 {
        let n = self.pts.len();
        for i in 0..n {
            let (a, b, c) = (self.pts[(i + n - 1) % n], self.pts[i], self.pts[(i + 1) % n]);
            let m = (a + b + c) / 3.0;
            if self.contains(m) {
                return m;
            }
        }
        (self.lo + self.hi) * 0.5
    }
}

/// A box on the screen as a polygon.
pub fn box_polygon(a: DVec2, b: DVec2) -> Option<Polygon> {
    let (lo, hi) = (a.min(b), a.max(b));
    Polygon::new(&[lo, DVec2::new(hi.x, lo.y), hi, DVec2::new(lo.x, hi.y)])
}

/// The half plane on the right of the line from `a` to `b` (looking along it with the screen's y down), cut to a box well
/// outside the view (`reach` points from `a`, so it covers whatever of the model is in front of the camera).
pub fn half_plane_polygon(a: DVec2, b: DVec2, reach: f64) -> Option<Polygon> {
    let d = (b - a).normalize_or_zero();
    if d == DVec2::ZERO {
        return None;
    }
    // On a screen with y down, the right of the way you're going is `d` turned a quarter clockwise on the page: (-dy, dx).
    let n = DVec2::new(-d.y, d.x);
    Polygon::new(&[a - d * reach, b + d * reach, b + d * reach + n * reach, a - d * reach + n * reach])
}

// ---------------------------------------------------------------------------------------------
// The way of looking

/// One cutting volume: the outline, taken through the model along the camera's way.
pub struct Volume {
    /// World to clip space, with the camera turned by a hair about its own eye (see the top of this file).
    pub clip: DMat4,
    /// The view's top-left corner and size on the screen, in points.
    pub origin: DVec2,
    pub size: DVec2,
    pub poly: Polygon,
    /// What the camera sees through the model's own matrix, for cutting only what shows (`Work::cut` with `only_seen`): the matrices
    /// that take a point of the mesh to view space and to the screen, where the eye is in the mesh's units, and how the lens scales.
    view: glam::Mat4,
    view_proj: glam::Mat4,
    eye: Eye,
    /// Half the height of the view in world units at depth 1 (a perspective lens) or in all (an orthographic one), over the view's height in points.
    wpp_per_depth: f32,
    ortho: bool,
}

impl Volume {
    /// `view` and `view_proj` as the camera has them, `model` taking a point of the mesh to the world (the model's own
    /// transform, and for a symmetry copy the copy's undoing), and `poly` in screen points.
    pub fn new(view: glam::Mat4, view_proj: glam::Mat4, model: glam::Mat4, origin: glam::Vec2, size: glam::Vec2, poly: Polygon) -> Volume {
        let (v, vp) = (view.as_dmat4(), view_proj.as_dmat4());
        let proj = vp * v.inverse();
        let turn = DMat4::from_rotation_x(3.1e-5) * DMat4::from_rotation_y(2.3e-5);
        let (to_view, to_screen) = (view * model, view_proj * model);
        let (eye_at, ahead) = (view.inverse().w_axis.truncate(), -view.inverse().z_axis.truncate());
        let back = model.inverse();
        let lens = (view_proj * view.inverse()).to_cols_array_2d();
        let ortho = lens[2][3].abs() < 1e-6;
        let eye = if ortho { Eye::Along(back.transform_vector3(ahead).normalize_or_zero()) } else { Eye::Point(back.transform_point3(eye_at)) };
        let wpp_per_depth = 2.0 / (lens[1][1].abs().max(1e-9) * size.y.max(1.0));
        Volume { clip: proj * turn * v * model.as_dmat4(), origin: origin.as_dvec2(), size: size.as_dvec2(), poly, view: to_view, view_proj: to_screen, eye, wpp_per_depth, ortho }
    }

    /// What the camera sees, as `Seen` wants it, with the lens scale worked out at the depth of `centre` (the model's middle).
    fn sight(&self, centre: Vec3) -> Sight {
        let depth = -(self.view * centre.extend(1.0)).z;
        let world_per_point = if self.ortho { self.wpp_per_depth } else { self.wpp_per_depth * depth.max(1e-6) };
        Sight { view: self.view, view_proj: self.view_proj, eye: self.eye, origin: Vec2::new(self.origin.x as f32, self.origin.y as f32), size: Vec2::new(self.size.x as f32, self.size.y as f32), world_per_point }
    }

    /// The screen point and the depth (clip w) of a point of the mesh, when it's in front of the camera.
    #[inline]
    pub(crate) fn project(&self, p: Vec3) -> [f64; 3] {
        let c = self.clip * p.as_dvec3().extend(1.0);
        if c.w <= W_MIN {
            return [0.0, 0.0, -1.0];
        }
        [self.origin.x + (c.x / c.w + 1.0) * 0.5 * self.size.x, self.origin.y + (1.0 - c.y / c.w) * 0.5 * self.size.y, c.w]
    }
}

// ---------------------------------------------------------------------------------------------
// The work

/// A mesh being cut: the points (the ones the cut made at the end), the triangles with where each came from and which side of
/// the outline it's on.
pub struct Work {
    pub pos: Vec<Vec3>,
    /// A value a point, or empty.
    pub mask: Vec<f32>,
    pub tris: Vec<[u32; 3]>,
    /// The triangle of the model each triangle came from.
    pub parent: Vec<u32>,
    /// Inside the outline (of any of the passes).
    pub inside: Vec<bool>,
    /// The first point a cut made.
    pub first_new: u32,
}

#[derive(Clone, Copy, Debug)]
struct Crossing {
    /// Which piece of the outline.
    pe: u32,
    /// How far along the edge, in the mesh's own space (corrected for the view's perspective).
    t: f64,
    /// How far along the outline's piece.
    s: f64,
}

struct Cand {
    t: u32,
    /// The crossings of each of the triangle's three edges, each from the lower point number to the higher.
    e: [Vec<Crossing>; 3],
}

struct Corner {
    pos: Vec3,
    mask: f32,
}

struct Local {
    tris: Vec<([u32; 3], bool)>,
    corners: Vec<Corner>,
}

/// What a pass found, for the bench and the tests.
#[derive(Clone, Copy, Default, Debug)]
pub struct Stats {
    pub cut: usize,
    pub made: usize,
    pub points: usize,
    /// Triangles the silhouette tidying gave back (see `cutspecks.rs`).
    pub specks: usize,
}

impl Work {
    /// The model as a list to cut. Empty slots dynamic topology left are dropped.
    pub fn new(pos: &[Vec3], tris: &[[u32; 3]], mask: &[f32]) -> Work {
        let mut parent = Vec::with_capacity(tris.len());
        let mut kept = Vec::with_capacity(tris.len());
        for (i, t) in tris.iter().enumerate() {
            if !is_blank(*t) {
                kept.push(*t);
                parent.push(i as u32);
            }
        }
        let n = kept.len();
        Work { pos: pos.to_vec(), mask: mask.to_vec(), tris: kept, parent, inside: vec![false; n], first_new: pos.len() as u32 }
    }

    /// Cuts every triangle the outline passes through, and tells the triangles inside it from those outside. `say` hears how
    /// far along it is (0 to 1) and returns whether to stop.
    pub fn cut(&mut self, vol: &Volume, only_seen: bool, say: &dyn Fn(f32) -> bool) -> Option<Stats> {
        let poly = &vol.poly;
        let mut stats = Stats::default();
        let mut scr: Vec<[f64; 3]> = self.pos.par_iter().map(|p| vol.project(*p)).collect();
        let mut cls: Vec<bool> = scr.par_iter().map(|s| s[2] > 0.0 && poly.contains(DVec2::new(s[0], s[1]))).collect();
        if say(0.1) {
            return None;
        }

        // An outline that's all inside one triangle: that triangle is split in three round a point inside it first.
        let fan = {
            let (lo, hi) = (poly.lo, poly.hi);
            let tris = &self.tris;
            let inside = &self.inside;
            let scr = &scr;
            let found: Vec<u32> = (0..tris.len() as u32)
                .into_par_iter()
                .filter(|&t| {
                    let t = t as usize;
                    if inside[t] {
                        return false;
                    }
                    let s = tris[t].map(|v| scr[v as usize]);
                    if s.iter().any(|p| p[2] <= 0.0) {
                        return false;
                    }
                    let (tl, br) = (DVec2::new(s[0][0].min(s[1][0]).min(s[2][0]), s[0][1].min(s[1][1]).min(s[2][1])), DVec2::new(s[0][0].max(s[1][0]).max(s[2][0]), s[0][1].max(s[1][1]).max(s[2][1])));
                    if tl.x > lo.x || tl.y > lo.y || br.x < hi.x || br.y < hi.y {
                        return false;
                    }
                    poly.pts.iter().all(|p| bary(&s, *p).is_some())
                })
                .collect();
            found
        };
        if !fan.is_empty() {
            let p = poly.inside_point();
            for t in fan {
                let t = t as usize;
                let tri = self.tris[t];
                let s = tri.map(|v| scr[v as usize]);
                let Some(l) = bary(&s, p) else { continue };
                // Perspective-correct weights of the corners.
                let m = [l[0] / s[0][2], l[1] / s[1][2], l[2] / s[2][2]];
                let sum = m[0] + m[1] + m[2];
                let w = [m[0] / sum, m[1] / sum, m[2] / sum];
                let pos = (self.pos[tri[0] as usize].as_dvec3() * w[0] + self.pos[tri[1] as usize].as_dvec3() * w[1] + self.pos[tri[2] as usize].as_dvec3() * w[2]).as_vec3();
                let apex = self.pos.len() as u32;
                self.pos.push(pos);
                if !self.mask.is_empty() {
                    let v = self.mask[tri[0] as usize] as f64 * w[0] + self.mask[tri[1] as usize] as f64 * w[1] + self.mask[tri[2] as usize] as f64 * w[2];
                    self.mask.push(v as f32);
                }
                scr.push([p.x, p.y, w[0] * s[0][2] + w[1] * s[1][2] + w[2] * s[2][2]]);
                cls.push(true);
                let (a, b, c) = (tri[0], tri[1], tri[2]);
                self.tris[t] = [a, b, apex];
                for tri in [[b, c, apex], [c, a, apex]] {
                    self.tris.push(tri);
                    self.parent.push(self.parent[t]);
                    self.inside.push(self.inside[t]);
                }
                stats.points += 1;
            }
        }

        // Which triangles the outline's pieces reach, and where each edge of them is crossed.
        let cands: Vec<Cand> = {
            let (tris, scr, cls) = (&self.tris, &scr, &cls);
            (0..tris.len())
                .into_par_iter()
                .map_init(Vec::new, |near, t| {
                    let tri = tris[t];
                    let s = tri.map(|v| scr[v as usize]);
                    if s.iter().any(|p| p[2] <= 0.0) {
                        return None;
                    }
                    let c = tri.map(|v| cls[v as usize]);
                    let mixed = c[0] != c[1] || c[1] != c[2];
                    let (tl, br) = (DVec2::new(s[0][0].min(s[1][0]).min(s[2][0]), s[0][1].min(s[1][1]).min(s[2][1])), DVec2::new(s[0][0].max(s[1][0]).max(s[2][0]), s[0][1].max(s[1][1]).max(s[2][1])));
                    if !mixed && !poly.anything_in(tl, br) {
                        return None;
                    }
                    let mut e: [Vec<Crossing>; 3] = [Vec::new(), Vec::new(), Vec::new()];
                    let mut any = false;
                    for k in 0..3 {
                        let (x, y) = (tri[k], tri[(k + 1) % 3]);
                        e[k] = crossings(poly, scr, x.min(y), x.max(y), near);
                        any |= !e[k].is_empty();
                    }
                    (mixed || any).then_some(Cand { t: t as u32, e })
                })
                .flatten()
                .collect()
        };
        if say(0.3) {
            return None;
        }
        stats.cut = cands.len();

        // One new point for each place an edge is crossed, numbered in order of the edge's points and the piece of the outline.
        let mut keys: Vec<(u32, u32, u32, f64)> = Vec::new();
        for c in &cands {
            let tri = self.tris[c.t as usize];
            for k in 0..3 {
                let (x, y) = (tri[k], tri[(k + 1) % 3]);
                for cr in &c.e[k] {
                    keys.push((x.min(y), x.max(y), cr.pe, cr.t));
                }
            }
        }
        keys.par_sort_unstable_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
        keys.dedup_by(|a, b| (a.0, a.1, a.2) == (b.0, b.1, b.2));
        let base = self.pos.len() as u32;
        {
            let pos = &self.pos;
            let mask = &self.mask;
            let made: Vec<(Vec3, f32)> = keys
                .par_iter()
                .map(|&(lo, hi, _, t)| {
                    let (a, b) = (pos[lo as usize].as_dvec3(), pos[hi as usize].as_dvec3());
                    let m = if mask.is_empty() { 0.0 } else { (mask[lo as usize] as f64 + (mask[hi as usize] as f64 - mask[lo as usize] as f64) * t) as f32 };
                    ((a + (b - a) * t).as_vec3(), m)
                })
                .collect();
            for (p, m) in made {
                self.pos.push(p);
                if !self.mask.is_empty() {
                    self.mask.push(m);
                }
            }
        }
        stats.points += keys.len();
        if say(0.45) {
            return None;
        }

        // The pieces each cut triangle comes to.
        let locals: Vec<Local> = {
            let ctx = Ctx { vol, tris: &self.tris, pos: &self.pos, mask: &self.mask, scr: &scr, cls: &cls, keys: &keys, base };
            cands.par_iter().map(|c| ctx.local(c)).collect()
        };
        if say(0.8) {
            return None;
        }

        // The outline's corners inside each triangle become points too (one for each triangle it's in, since the outline goes
        // through the whole model: a corner is in a front face and in a back one).
        let corner_base = self.pos.len() as u32;
        let mut offsets = Vec::with_capacity(locals.len());
        for l in &locals {
            offsets.push(self.pos.len() as u32);
            for c in &l.corners {
                self.pos.push(c.pos);
                if !self.mask.is_empty() {
                    self.mask.push(c.mask);
                }
            }
        }
        stats.points += self.pos.len() - corner_base as usize;
        let resolve = |at: u32, v: u32| -> u32 { if v & CORNER == 0 { v } else { at + (v & !CORNER) } };

        // Out go the cut triangles, in come their pieces; the rest are inside if all their points are.
        let mut gone = vec![false; self.tris.len()];
        for c in &cands {
            gone[c.t as usize] = true;
        }
        let total = self.tris.len() - cands.len() + locals.iter().map(|l| l.tris.len()).sum::<usize>();
        let mut tris = Vec::with_capacity(total);
        let mut parent = Vec::with_capacity(total);
        // What this pass takes in (`taken`), and what was already in from the passes before it (`before`).
        let mut taken = Vec::with_capacity(total);
        let mut before = Vec::with_capacity(total);
        for t in 0..self.tris.len() {
            if gone[t] {
                continue;
            }
            let tri = self.tris[t];
            tris.push(tri);
            parent.push(self.parent[t]);
            taken.push(tri.iter().all(|&v| cls[v as usize]));
            before.push(self.inside[t]);
        }
        for ((c, l), at) in cands.iter().zip(&locals).zip(&offsets) {
            let (p, was) = (self.parent[c.t as usize], self.inside[c.t as usize]);
            for (tri, side) in &l.tris {
                tris.push(tri.map(|v| resolve(*at, v)));
                parent.push(p);
                taken.push(*side);
                before.push(was);
            }
        }
        stats.made = locals.iter().map(|l| l.tris.len()).sum();
        // Only what shows: the outline went through the whole model, but a triangle with something in front of it from the camera stays
        // out of what's taken, so the back of the model (and a fold behind a fold) is left as it was. Triangles the outline's line
        // went through there are cut along it all the same (a crack between the two would be worse), and stay on the side they were.
        if only_seen && taken.iter().any(|&t| t) {
            let centre = self.pos.iter().fold(Vec3::ZERO, |s, p| s + *p) / self.pos.len().max(1) as f32;
            let sight = vol.sight(centre);
            let edge = mean_edge_of(&self.pos, &tris);
            let seen = Seen::over(&self.pos, &tris, Vec2::new(poly.lo.x as f32, poly.lo.y as f32), Vec2::new(poly.hi.x as f32, poly.hi.y as f32), &sight, edge, &|_| false, &|_| false);
            if let Some(seen) = seen {
                let pos = &self.pos;
                let raw = taken.clone();
                let keep: Vec<bool> = (0..tris.len())
                    .into_par_iter()
                    .map(|t| {
                        if !taken[t] || before[t] {
                            return taken[t];
                        }
                        let [a, b, c] = tris[t].map(|v| pos[v as usize]);
                        let n = (b - a).cross(c - a).normalize_or_zero();
                        seen.visible((a + b + c) / 3.0, n)
                    })
                    .collect();
                taken = keep;
                // The silhouette flips the camera's answer triangle by triangle; the patches it picks out that are smaller than a speck go back.
                let screen = |v: u32| {
                    let p = vol.project(pos[v as usize]);
                    [p[0] as f32, p[1] as f32]
                };
                let tidied = crate::cutspecks::tidy(&tris, &raw, &before, &mut taken, pos.len(), &screen);
                stats.specks = tidied.dropped + tidied.filled;
            } else {
                taken.iter_mut().for_each(|t| *t = false);
            }
        }
        let inside: Vec<bool> = taken.iter().zip(&before).map(|(&t, &b)| t || b).collect();
        self.tris = tris;
        self.parent = parent;
        self.inside = inside;
        say(1.0);
        Some(stats)
    }
}

/// About how long the edges of a list of triangles are, from a spread of them.
fn mean_edge_of(pos: &[Vec3], tris: &[[u32; 3]]) -> f32 {
    let step = (tris.len() / 4096).max(1);
    let (sum, n) = tris.iter().step_by(step).fold((0.0f64, 0u32), |(s, n), t| {
        let p = t.map(|v| pos[v as usize]);
        (s + ((p[0] - p[1]).length() + (p[1] - p[2]).length() + (p[2] - p[0]).length()) as f64 / 3.0, n + 1)
    });
    if n == 0 { 1.0 } else { (sum / n as f64) as f32 }
}

/// The weights of the three corners (in the order given) of a point inside the triangle on the screen, when it's strictly inside.
fn bary(s: &[[f64; 3]; 3], p: DVec2) -> Option<[f64; 3]> {
    let (a, b, c) = (DVec2::new(s[0][0], s[0][1]), DVec2::new(s[1][0], s[1][1]), DVec2::new(s[2][0], s[2][1]));
    let d = (b - a).perp_dot(c - a);
    if d.abs() < 1e-18 {
        return None;
    }
    let l1 = (p - a).perp_dot(c - a) / d;
    let l2 = (b - a).perp_dot(p - a) / d;
    let l0 = 1.0 - l1 - l2;
    (l0 > 1e-9 && l1 > 1e-9 && l2 > 1e-9).then_some([l0, l1, l2])
}

/// Where the outline crosses the mesh edge from point `lo` to point `hi` (lo < hi), nearest `lo` first.
fn crossings(poly: &Polygon, scr: &[[f64; 3]], lo: u32, hi: u32, near: &mut Vec<u32>) -> Vec<Crossing> {
    let (a, b) = (scr[lo as usize], scr[hi as usize]);
    let (sa, sb) = (DVec2::new(a[0], a[1]), DVec2::new(b[0], b[1]));
    let (bl, bh) = (sa.min(sb), sa.max(sb));
    if !poly.anything_in(bl, bh) {
        return Vec::new();
    }
    poly.near(bl, bh, near);
    let mut out: Vec<Crossing> = Vec::new();
    for &pe in near.iter() {
        let (p, q) = poly.edge(pe as usize);
        if let Some((u, s)) = seg_hit(sa, sb, p, q) {
            // The same fraction of the way along the screen line is further along the edge where it's nearer the camera.
            let t = u * a[2] / (u * a[2] + (1.0 - u) * b[2]);
            out.push(Crossing { pe, t, s });
        }
    }
    out.sort_by(|x, y| x.t.total_cmp(&y.t).then(x.pe.cmp(&y.pe)));
    out
}

struct Ctx<'a> {
    vol: &'a Volume,
    tris: &'a [[u32; 3]],
    pos: &'a [Vec3],
    mask: &'a [f32],
    scr: &'a [[f64; 3]],
    cls: &'a [bool],
    keys: &'a [(u32, u32, u32, f64)],
    base: u32,
}

/// A node of the planar graph inside one triangle, with its place in the triangle's own corner coordinates
/// (A at 0,0, B at 1,0, C at 0,1) and the number of the point it is.
struct Node {
    at: DVec2,
    id: u32,
}

impl Ctx<'_> {
    fn local(&self, c: &Cand) -> Local {
        let poly = &self.vol.poly;
        let tri = self.tris[c.t as usize];
        let s = tri.map(|v| self.scr[v as usize]);
        let mut nodes: Vec<Node> = vec![Node { at: DVec2::new(0.0, 0.0), id: tri[0] }, Node { at: DVec2::new(1.0, 0.0), id: tri[1] }, Node { at: DVec2::new(0.0, 1.0), id: tri[2] }];
        // Round the triangle: A, what crosses AB, B, what crosses BC, C, what crosses CA.
        let mut ring: Vec<usize> = vec![0];
        // Where each piece of the outline meets the triangle's sides: (piece, how far along it, node).
        let mut meets: Vec<(u32, f64, usize)> = Vec::new();
        for k in 0..3 {
            let (x, y) = (tri[k], tri[(k + 1) % 3]);
            let flipped = x > y;
            let list: Vec<&Crossing> = if flipped { c.e[k].iter().rev().collect() } else { c.e[k].iter().collect() };
            for cr in list {
                let t = if flipped { 1.0 - cr.t } else { cr.t };
                let at = match k {
                    0 => DVec2::new(t, 0.0),
                    1 => DVec2::new(1.0 - t, t),
                    _ => DVec2::new(0.0, 1.0 - t),
                };
                let at_key = self.keys.binary_search_by(|q| (q.0, q.1, q.2).cmp(&(x.min(y), x.max(y), cr.pe))).expect("a crossing was numbered");
                let ni = nodes.len();
                nodes.push(Node { at, id: self.base + at_key as u32 });
                ring.push(ni);
                meets.push((cr.pe, cr.s, ni));
            }
            if k < 2 {
                ring.push(k + 1);
            }
        }

        // The outline's corners inside the triangle.
        let (tl, br) = (DVec2::new(s[0][0].min(s[1][0]).min(s[2][0]), s[0][1].min(s[1][1]).min(s[2][1])), DVec2::new(s[0][0].max(s[1][0]).max(s[2][0]), s[0][1].max(s[1][1]).max(s[2][1])));
        let mut near = Vec::new();
        poly.near(tl, br, &mut near);
        let n = poly.pts.len();
        let mut corner_at: HashMap<u32, usize> = HashMap::new();
        let mut out_corners: Vec<Corner> = Vec::new();
        let mut seen: HashMap<usize, bool> = HashMap::new();
        for &pe in &near {
            for vi in [pe as usize, (pe as usize + 1) % n] {
                if seen.contains_key(&vi) {
                    continue;
                }
                let p = poly.pts[vi];
                let found = bary(&s, p);
                seen.insert(vi, found.is_some());
                let Some(l) = found else { continue };
                let node = poly.node[vi];
                if corner_at.contains_key(&node) {
                    continue;
                }
                let m = [l[0] / s[0][2], l[1] / s[1][2], l[2] / s[2][2]];
                let sum = m[0] + m[1] + m[2];
                let w = [m[0] / sum, m[1] / sum, m[2] / sum];
                let pos = (self.pos[tri[0] as usize].as_dvec3() * w[0] + self.pos[tri[1] as usize].as_dvec3() * w[1] + self.pos[tri[2] as usize].as_dvec3() * w[2]).as_vec3();
                let mask = if self.mask.is_empty() { 0.0 } else { (self.mask[tri[0] as usize] as f64 * w[0] + self.mask[tri[1] as usize] as f64 * w[1] + self.mask[tri[2] as usize] as f64 * w[2]) as f32 };
                let ni = nodes.len();
                nodes.push(Node { at: DVec2::new(w[1], w[2]), id: CORNER | out_corners.len() as u32 });
                corner_at.insert(node, ni);
                out_corners.push(Corner { pos, mask });
            }
        }

        // The pieces of the outline inside the triangle, as edges of the graph.
        let mut edges: Vec<(usize, usize, bool)> = Vec::new();
        for i in 0..ring.len() {
            edges.push((ring[i], ring[(i + 1) % ring.len()], false));
        }
        let mut pieces: Vec<u32> = meets.iter().map(|m| m.0).collect();
        for (&vi, &yes) in &seen {
            if yes {
                pieces.push(vi as u32);
                pieces.push(((vi + n - 1) % n) as u32);
            }
        }
        pieces.sort_unstable();
        pieces.dedup();
        let mut have: std::collections::HashSet<(usize, usize)> = std::collections::HashSet::new();
        for pe in pieces {
            let start_in = seen.get(&(pe as usize)).copied().unwrap_or(false);
            let end_in = seen.get(&((pe as usize + 1) % n)).copied().unwrap_or(false);
            // (how far along, node, a crossing of the triangle's side)
            let mut ev: Vec<(f64, usize, bool)> = Vec::new();
            if start_in {
                ev.push((-1.0, corner_at[&poly.node[pe as usize]], false));
            }
            for m in meets.iter().filter(|m| m.0 == pe) {
                ev.push((m.1, m.2, true));
            }
            if end_in {
                ev.push((2.0, corner_at[&poly.node[(pe as usize + 1) % n]], false));
            }
            ev.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut inside = start_in;
            for k in 0..ev.len().saturating_sub(1) {
                if ev[k].2 {
                    inside = !inside;
                }
                let (x, y) = (ev[k].1, ev[k + 1].1);
                if inside && x != y && have.insert((x.min(y), x.max(y))) {
                    edges.push((x, y, true));
                }
            }
        }

        // The faces of the graph.
        let m = nodes.len();
        let mut out: Vec<Vec<usize>> = vec![Vec::new(); m];
        for (k, e) in edges.iter().enumerate() {
            out[e.0].push(2 * k);
            out[e.1].push(2 * k + 1);
        }
        let head = |h: usize| if h & 1 == 0 { edges[h / 2].1 } else { edges[h / 2].0 };
        let tail = |h: usize| if h & 1 == 0 { edges[h / 2].0 } else { edges[h / 2].1 };
        for (v, list) in out.iter_mut().enumerate() {
            list.sort_by(|&a, &b| {
                let (da, db) = (nodes[head(a)].at - nodes[v].at, nodes[head(b)].at - nodes[v].at);
                da.y.atan2(da.x).total_cmp(&db.y.atan2(db.x))
            });
        }
        let mut face_of = vec![usize::MAX; edges.len() * 2];
        let mut faces: Vec<Vec<usize>> = Vec::new();
        for h0 in 0..edges.len() * 2 {
            if face_of[h0] != usize::MAX {
                continue;
            }
            let mut cycle = Vec::new();
            let mut h = h0;
            let mut guard = 0;
            loop {
                face_of[h] = faces.len();
                cycle.push(tail(h));
                // The next piece round the face: at the head, the one just clockwise of the way back.
                let list = &out[head(h)];
                let k = list.iter().position(|&x| x == (h ^ 1)).unwrap_or(0);
                h = list[(k + list.len() - 1) % list.len()];
                guard += 1;
                if h == h0 || guard > m * 4 + 16 {
                    break;
                }
            }
            let area: f64 = (0..cycle.len()).map(|i| nodes[cycle[i]].at.perp_dot(nodes[cycle[(i + 1) % cycle.len()]].at)).sum::<f64>() * 0.5;
            if area > 0.0 {
                faces.push(cycle);
            } else {
                // The outside of the triangle: not a face.
                let mut h = h0;
                loop {
                    face_of[h] = usize::MAX - 1;
                    let list = &out[head(h)];
                    let k = list.iter().position(|&x| x == (h ^ 1)).unwrap_or(0);
                    h = list[(k + list.len() - 1) % list.len()];
                    if h == h0 {
                        break;
                    }
                }
            }
        }

        #[cfg(test)]
        if std::env::var_os("CUT_DEBUG").is_some() {
            eprintln!("tri {:?}\n nodes {:?}\n edges {:?}\n faces {:?}", tri, nodes.iter().map(|n| (n.at, n.id)).collect::<Vec<_>>(), edges, faces);
        }
        // Which side each face is on: that of corner A for the one it's in, and across each piece of the outline the other side.
        let mut side: Vec<Option<bool>> = vec![None; faces.len()];
        let a_inside = self.cls[tri[0] as usize];
        let first = out[0].iter().map(|&h| face_of[h]).find(|&f| f < faces.len());
        let mut stack = Vec::new();
        if let Some(f) = first {
            side[f] = Some(a_inside);
            stack.push(f);
        }
        let mut chain_of: Vec<Vec<(usize, usize)>> = vec![Vec::new(); faces.len()];
        for (k, e) in edges.iter().enumerate() {
            if e.2 {
                let (f1, f2) = (face_of[2 * k], face_of[2 * k + 1]);
                if f1 < faces.len() && f2 < faces.len() {
                    chain_of[f1].push((f2, k));
                    chain_of[f2].push((f1, k));
                }
            }
        }
        while let Some(f) = stack.pop() {
            let me = side[f].unwrap();
            for &(g, _) in &chain_of[f] {
                if side[g].is_none() {
                    side[g] = Some(!me);
                    stack.push(g);
                }
            }
        }
        // Anything not reached (a face cut off by a bridge of nothing) goes with a corner's side.
        let flat: Vec<DVec2> = nodes.iter().map(|n| n.at).collect();
        let mut tris_out: Vec<([u32; 3], bool)> = Vec::new();
        for (f, cycle) in faces.iter().enumerate() {
            let class = side[f].unwrap_or(a_inside);
            let eared = ear_clip(&flat, cycle);
            #[cfg(test)]
            {
                let want: f64 = (0..cycle.len()).map(|i| flat[cycle[i]].perp_dot(flat[cycle[(i + 1) % cycle.len()]])).sum::<f64>() * 0.5;
                let got: f64 = eared.iter().map(|t| (flat[t[1]] - flat[t[0]]).perp_dot(flat[t[2]] - flat[t[0]]) * 0.5).sum();
                if (want - got).abs() > 1e-9 {
                    eprintln!("face {cycle:?} wants {want} got {got}: {:?}", cycle.iter().map(|&i| flat[i]).collect::<Vec<_>>());
                }
            }
            for t in eared {
                tris_out.push(([nodes[t[0]].id, nodes[t[1]].id, nodes[t[2]].id], class));
            }
        }
        Local { tris: tris_out, corners: out_corners }
    }
}

/// Triangulates a counter-clockwise polygon (a ring of indices into `pts`) by cutting ears, taking at each step the ear with the
/// widest narrowest angle so the pieces come out as even as the ring allows.
pub fn ear_clip(pts: &[DVec2], ring: &[usize]) -> Vec<[usize; 3]> {
    let mut r: Vec<usize> = ring.to_vec();
    let mut out = Vec::with_capacity(r.len().saturating_sub(2));
    let cross = |a: usize, b: usize, c: usize| (pts[b] - pts[a]).perp_dot(pts[c] - pts[b]);
    let quality = |a: usize, b: usize, c: usize| {
        let (ab, bc, ca) = ((pts[b] - pts[a]).length_squared(), (pts[c] - pts[b]).length_squared(), (pts[a] - pts[c]).length_squared());
        let area = cross(a, b, c).abs();
        area / (ab + bc + ca).max(1e-300)
    };
    let in_triangle = |p: DVec2, a: usize, b: usize, c: usize| {
        let d = |u: DVec2, v: DVec2| (v - u).perp_dot(p - u);
        d(pts[a], pts[b]) >= 0.0 && d(pts[b], pts[c]) >= 0.0 && d(pts[c], pts[a]) >= 0.0
    };
    for strict in [true, false] {
        while r.len() > 3 {
            let n = r.len();
            let mut best: Option<(usize, f64)> = None;
            for i in 0..n {
                let (a, b, c) = (r[(i + n - 1) % n], r[i], r[(i + 1) % n]);
                let cr = cross(a, b, c);
                if if strict { cr <= 1e-15 } else { cr < 0.0 } {
                    continue;
                }
                let blocked = r.iter().any(|&k| {
                    k != a && k != b && k != c && pts[k] != pts[a] && pts[k] != pts[b] && pts[k] != pts[c] && in_triangle(pts[k], a, b, c)
                });
                if blocked {
                    continue;
                }
                let q = quality(a, b, c);
                if best.is_none_or(|(_, bq)| q > bq) {
                    best = Some((i, q));
                }
            }
            let Some((i, _)) = best else { break };
            let n = r.len();
            out.push([r[(i + n - 1) % n], r[i], r[(i + 1) % n]]);
            r.remove(i);
        }
        if r.len() <= 3 {
            break;
        }
    }
    // What no ear could be cut from (a polygon pinched to nothing): a fan, so every point is still joined.
    while r.len() > 3 {
        out.push([r[0], r[1], r[2]]);
        r.remove(1);
    }
    if r.len() == 3 {
        out.push([r[0], r[1], r[2]]);
    }
    out.retain(|t| cross(t[0], t[1], t[2]).abs() > 1e-18);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::SculptMesh;
    use glam::{Mat4, Vec2};
    use std::collections::HashMap;

    pub fn view(ortho: bool) -> (Mat4, Mat4) {
        let v = Mat4::from_translation(Vec3::new(0.0, 0.0, -5.0));
        let p = if ortho { Mat4::orthographic_rh(-2.0, 2.0, -2.0, 2.0, 0.1, 20.0) } else { Mat4::perspective_rh(0.6, 1.0, 0.1, 20.0) };
        (v, p * v)
    }

    pub fn volume(ortho: bool, poly: Polygon) -> Volume {
        let (v, vp) = view(ortho);
        Volume::new(v, vp, Mat4::IDENTITY, Vec2::ZERO, Vec2::new(400.0, 400.0), poly)
    }

    pub fn area(pos: &[Vec3], tris: &[[u32; 3]]) -> f64 {
        tris.iter().map(|t| ((pos[t[1] as usize] - pos[t[0] as usize]).cross(pos[t[2] as usize] - pos[t[0] as usize]).length() * 0.5) as f64).sum()
    }

    /// Every edge is used once each way: closed, consistently wound, nothing pinched.
    pub fn closed(tris: &[[u32; 3]]) -> Result<(), String> {
        let mut dir: HashMap<(u32, u32), u32> = HashMap::new();
        for t in tris {
            for k in 0..3 {
                *dir.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
            }
        }
        for (&(a, b), &n) in &dir {
            if n != 1 {
                return Err(format!("edge {a}->{b} used {n} times"));
            }
            if dir.get(&(b, a)) != Some(&1) {
                return Err(format!("edge {a}->{b} has no partner"));
            }
        }
        Ok(())
    }

    fn lasso(points: &[(f64, f64)]) -> Polygon {
        Polygon::new(&points.iter().map(|p| DVec2::new(p.0, p.1)).collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn a_polygon_that_crosses_itself_gets_a_corner_where_it_does() {
        // A bow tie.
        let p = lasso(&[(0.0, 0.0), (10.0, 10.0), (10.0, 0.0), (0.0, 10.0)]);
        assert_eq!(p.pts.len(), 6);
        let crossings = p.node.iter().filter(|&&n| n >= 4).count();
        assert_eq!(crossings, 2, "the crossing is two visits to one corner");
        assert!(p.contains(DVec2::new(1.0, 5.0)) && p.contains(DVec2::new(9.0, 5.0)));
        assert!(!p.contains(DVec2::new(5.0, 1.0)) && !p.contains(DVec2::new(5.0, 9.0)));
    }

    #[test]
    fn a_cut_keeps_every_bit_of_surface_and_stays_closed() {
        for ortho in [true, false] {
            let m = SculptMesh::icosphere(3, 1.0);
            let before = area(&m.pos, &m.tris);
            for shape in [
                vec![(100.0, 120.0), (300.0, 100.0), (310.0, 280.0), (120.0, 300.0)],
                vec![(50.0, 200.0), (200.0, 60.0), (350.0, 200.0), (200.0, 340.0), (200.0, 200.0)],
                vec![(120.0, 120.0), (280.0, 280.0), (280.0, 120.0), (120.0, 280.0)],
                vec![(190.0, 190.0), (230.0, 195.0), (200.0, 230.0)],
            ] {
                let mut w = Work::new(&m.pos, &m.tris, &[]);
                let stats = w.cut(&volume(ortho, lasso(&shape)), false, &|_| false).unwrap();
                assert!(stats.cut > 0);
                let all = area(&w.pos, &w.tris);
                assert!((all - before).abs() < before * 1e-4, "area {all} against {before}");
                closed(&w.tris).unwrap_or_else(|e| panic!("ortho {ortho}, {shape:?}: {e}"));
                let inside: Vec<[u32; 3]> = w.tris.iter().zip(&w.inside).filter(|(_, i)| **i).map(|(t, _)| *t).collect();
                assert!(!inside.is_empty() && inside.len() < w.tris.len());
            }
        }
    }

    #[test]
    fn a_half_plane_cuts_a_sphere_in_two_along_the_line() {
        let m = SculptMesh::icosphere(4, 1.0);
        let mut w = Work::new(&m.pos, &m.tris, &[]);
        // The right of a line going down the middle of the view (screen y down, so right of "down" is -x... whichever: half the sphere).
        let poly = half_plane_polygon(DVec2::new(200.0, 0.0), DVec2::new(200.0, 400.0), 4000.0).unwrap();
        w.cut(&volume(true, poly), false, &|_| false).unwrap();
        closed(&w.tris).unwrap();
        let inside: f64 = w.tris.iter().zip(&w.inside).filter(|(_, i)| **i).map(|(t, _)| area(&w.pos, std::slice::from_ref(t))).sum();
        let all = area(&w.pos, &w.tris);
        assert!((inside / all - 0.5).abs() < 0.01, "half of it is on one side, not {}", inside / all);
        // Every new point is on the plane.
        for p in &w.pos[w.first_new as usize..] {
            assert!(p.x.abs() < 1e-3, "{p:?}");
        }
    }

    #[test]
    fn undoing_a_cut_brings_the_painting_back() {
        let old = crate::skinundo_tests::painted(4);
        let mut w = Work::new(&old.pos, &old.tris, &[]);
        let poly = half_plane_polygon(DVec2::new(200.0, 0.0), DVec2::new(200.0, 400.0), 4000.0).unwrap();
        w.cut(&volume(true, poly), false, &|_| false).unwrap();
        let new = SculptMesh::from_shared(w.pos.clone(), std::sync::Arc::new(w.tris.clone()));
        crate::skinundo_tests::undo_brings_the_painting_back(old, new);
    }

    #[test]
    fn a_view_straight_along_a_flat_face_still_cuts_it() {
        // A cube seen square on, so four of its faces are edge on to the camera.
        let (pos, tris) = cube(1.0, 1);
        let mut w = Work::new(&pos, &tris, &[]);
        let poly = lasso(&[(150.0, 100.0), (260.0, 130.0), (250.0, 300.0), (130.0, 260.0)]);
        w.cut(&volume(true, poly), false, &|_| false).unwrap();
        closed(&w.tris).unwrap();
        assert!((area(&w.pos, &w.tris) - 24.0).abs() < 1e-3);
    }

    #[test]
    fn an_outline_inside_one_triangle_makes_a_hole_of_it() {
        let (pos, tris) = cube(1.0, 1);
        let mut w = Work::new(&pos, &tris, &[]);
        let poly = lasso(&[(190.0, 190.0), (215.0, 195.0), (205.0, 215.0)]);
        w.cut(&volume(true, poly), false, &|_| false).unwrap();
        closed(&w.tris).unwrap();
        assert!(w.inside.iter().any(|i| *i) && w.inside.iter().any(|i| !*i));
        assert!((area(&w.pos, &w.tris) - 24.0).abs() < 1e-3);
    }

    #[test]
    fn an_outline_wholly_inside_one_triangle_makes_a_hole_of_it() {
        let (pos, tris) = cube(1.0, 1);
        for ortho in [true, false] {
            let mut w = Work::new(&pos, &tris, &[]);
            // The square is about 150 to 250 on the screen; this is well off its diagonal.
            let poly = lasso(&[(160.0, 232.0), (176.0, 236.0), (166.0, 246.0)]);
            let stats = w.cut(&volume(ortho, poly), false, &|_| false).unwrap();
            assert!(stats.points >= 2, "the triangles it's in are split");
            closed(&w.tris).unwrap();
            assert!(w.inside.iter().any(|i| *i) && w.inside.iter().any(|i| !*i));
            assert!((area(&w.pos, &w.tris) - 24.0).abs() < 1e-3);
        }
    }

    /// A small deterministic run of numbers.
    fn rng(seed: &mut u64) -> f64 {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((*seed >> 33) as f64) / (1u64 << 31) as f64
    }

    #[test]
    fn a_hundred_random_outlines_leave_the_sphere_closed_with_its_area() {
        let mut seed = 7u64;
        let sphere = SculptMesh::icosphere(3, 1.0);
        let (cpos, ctris) = cube(1.0, 3);
        for round in 0..400 {
            let n = 3 + (rng(&mut seed) * 9.0) as usize;
            let pts: Vec<(f64, f64)> = (0..n).map(|_| (60.0 + rng(&mut seed) * 280.0, 60.0 + rng(&mut seed) * 280.0)).collect();
            if Polygon::new(&pts.iter().map(|p| DVec2::new(p.0, p.1)).collect::<Vec<_>>()).is_none() {
                continue;
            }
            let ortho = round % 2 == 0;
            for (pos, tris, want) in [(&sphere.pos, &**sphere.tris, area(&sphere.pos, &sphere.tris)), (&cpos, &ctris[..], 24.0)] {
                let mut w = Work::new(pos, tris, &[]);
                let poly = Polygon::new(&pts.iter().map(|p| DVec2::new(p.0, p.1)).collect::<Vec<_>>()).unwrap();
                w.cut(&volume(ortho, poly), false, &|_| false).unwrap();
                let got = area(&w.pos, &w.tris);
                assert!((got - want).abs() < want * 1e-4, "round {round}: area {got} against {want}, {pts:?}");
                closed(&w.tris).unwrap_or_else(|e| panic!("round {round}, ortho {ortho}: {e}, {pts:?}"));
                // Each piece is on the side of the outline that its middle is.
                let probe = volume(ortho, Polygon::new(&pts.iter().map(|p| DVec2::new(p.0, p.1)).collect::<Vec<_>>()).unwrap());
                let mut wrong = 0;
                for (t, side) in w.tris.iter().zip(&w.inside) {
                    let mid = (w.pos[t[0] as usize] + w.pos[t[1] as usize] + w.pos[t[2] as usize]) / 3.0;
                    let s = probe.project(mid);
                    if s[2] > 0.0 && probe.poly.contains(DVec2::new(s[0], s[1])) != *side {
                        wrong += 1;
                    }
                }
                assert!(wrong <= 2, "round {round}: {wrong} of {} pieces on the wrong side, {pts:?}", w.tris.len());
            }
        }
    }

    pub fn cube(h: f32, n: usize) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        // Each face a grid of n x n squares of two triangles, the corners shared with the next face.
        let mut pos: Vec<Vec3> = Vec::new();
        let mut index: HashMap<[i64; 3], u32> = HashMap::new();
        let mut tris = Vec::new();
        let mut at = |p: Vec3, pos: &mut Vec<Vec3>| -> u32 {
            let k = [(p.x * 1e4).round() as i64, (p.y * 1e4).round() as i64, (p.z * 1e4).round() as i64];
            *index.entry(k).or_insert_with(|| {
                pos.push(p);
                pos.len() as u32 - 1
            })
        };
        for axis in 0..3 {
            for sign in [-1.0f32, 1.0] {
                let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                for i in 0..n {
                    for j in 0..n {
                        let corner = |a: usize, b: usize| {
                            let mut p = [0.0f32; 3];
                            p[axis] = sign * h;
                            p[u] = -h + 2.0 * h * (a as f32) / n as f32;
                            p[v] = -h + 2.0 * h * (b as f32) / n as f32;
                            Vec3::from_array(p)
                        };
                        let q = [at(corner(i, j), &mut pos), at(corner(i + 1, j), &mut pos), at(corner(i + 1, j + 1), &mut pos), at(corner(i, j + 1), &mut pos)];
                        // Wound so the normal points out: u x v is along +axis.
                        if sign > 0.0 {
                            tris.push([q[0], q[1], q[2]]);
                            tris.push([q[0], q[2], q[3]]);
                        } else {
                            tris.push([q[0], q[2], q[1]]);
                            tris.push([q[0], q[3], q[2]]);
                        }
                    }
                }
            }
        }
        (pos, tris)
    }
}
