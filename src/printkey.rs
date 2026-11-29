//! Cut and key: splitting a print into parts along a plane, and pegs and sockets so the parts go back together. No window, no card.
//!
//! A split is the cut of `cut.rs` and `cutparts.rs` (the part that stays and the piece that comes off, a flat cap over each hole). The keys
//! go on the cap: the biggest flat face the cut left is laid out on a small grid, the grid is told how far each cell is from the face's edge,
//! and pegs go where that is greatest (and spaced apart), so a peg is never near the rim. Each peg is a prism joined onto the part that
//! stays, and the matching socket is the same prism grown by the clearance, taken out of the piece (`boolean.rs`, exact through the
//! triangles). The shapes (round, keyed, square, hex, triangle, frustum, snap-fit, dovetail and puzzle slides) and dowels are `connectors.rs`;
//! magnet pockets are sunk into both faces at the same place, and into the underside of a base.
//!
//! Everything is in the model's own units; the window turns millimetres to those.

use std::collections::HashMap;

use glam::{DVec2, Mat4, Vec2, Vec3};

use crate::boolean::{self, Op};
use crate::bvh::Bvh;
use crate::connectors::{self, Solid, Spec};
use crate::cut::{Polygon, Volume, half_plane_polygon};
use crate::cutparts::{Input, Output, Part};
use crate::remesh::{Ctl, Stop};

pub use crate::connectors::Shape;

/// How the keys are made. Lengths are in the model's units.
#[derive(Clone, Debug)]
pub struct KeyOptions {
    pub shape: Shape,
    /// Half the size: see `connectors.rs` for what that is for each shape.
    pub radius: f32,
    /// How deep the connector goes into the other part.
    pub length: f32,
    /// How much bigger the socket is than the peg all round, and how much deeper.
    pub clearance: f32,
    /// How many pegs to place by themselves (when there are no hand-placed ones).
    pub count: usize,
    /// Pegs placed by hand (points on the plane of the cut, or near it: they are put on it).
    pub by_hand: Vec<Vec3>,
    /// The pegs go on the piece that comes off, and the sockets in the part that stays (otherwise the other way round).
    pub pegs_on_piece: bool,
    /// Whether there are pegs at all (off, a split is only given its magnets).
    pub pegs: bool,
    /// How far the connector is turned, in radians (a slide, the way it runs along the face).
    pub turn: f32,
    /// A dowel is a part of its own, with a hole for it in both sides, not a peg on one.
    pub dowel: bool,
    pub magnet: Option<MagnetOptions>,
}

impl Default for KeyOptions {
    fn default() -> KeyOptions {
        KeyOptions { shape: Shape::Round, radius: 2.0, length: 5.0, clearance: 0.15, count: 2, by_hand: Vec::new(), pegs_on_piece: false, pegs: true, turn: 0.0, dowel: false, magnet: None }
    }
}

/// A magnet to sink into both faces of a split (or the underside of a base): a cylinder, and room round it for glue.
#[derive(Clone, Debug)]
pub struct MagnetOptions {
    pub radius: f32,
    pub thickness: f32,
    /// How much wider the pocket is than the magnet on every side, and how much deeper.
    pub glue: f32,
    pub count: usize,
    pub by_hand: Vec<Vec3>,
}

impl MagnetOptions {
    /// The pocket's radius and depth.
    pub fn pocket(&self) -> (f32, f32) {
        (self.radius + self.glue, self.thickness + self.glue)
    }
}

/// What the keying did, for the line the window says.
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyReport {
    pub pegs: usize,
    /// Of those, how many are dowels (each is a hole in both parts, and a piece of a part of its own).
    pub dowels: usize,
    pub magnets: usize,
    /// Places asked for by hand that weren't on the face or too near its edge.
    pub dropped: usize,
    /// Pegs made shorter because the part behind was thin.
    pub shortened: usize,
    /// How many faces the cut left (a cut across a few limbs leaves one on each), and how many of those got no connector or pocket.
    pub faces: usize,
    pub unkeyed: usize,
}

/// What `key_split` gives back: the two parts, how it went, and the dowels (laid side by side beside the model) if there are any.
pub struct Keyed {
    pub out: Output,
    pub report: KeyReport,
    pub dowels: Option<Part>,
    /// The dowels as they are made (stood on their axes at the origin), for a caller that lays out the dowels of several cuts together.
    pub dowel_solids: Vec<Solid>,
}

/// The cut as a volume for `cutparts::run`: everything on the side of the plane away from `normal` is the inside (what a split takes off),
/// and `reach` is how far from `point` the model goes at most.
pub fn plane_volume(point: Vec3, normal: Vec3, reach: f32) -> Option<Volume> {
    let n = normal.try_normalize()?;
    let d = n.any_orthonormal_vector();
    let reach = reach.max(1e-6);
    let eye = point - d * 2.0 * reach;
    let view = Mat4::look_to_rh(eye, d, n);
    let proj = Mat4::orthographic_rh(-reach, reach, -reach, reach, 0.1 * reach, 4.0 * reach);
    let size = 1000.0;
    // The line across the middle of the view: the plane seen edge on. The half plane below it is the -n side.
    let poly: Polygon = half_plane_polygon(DVec2::new(0.0, size as f64 * 0.5), DVec2::new(size as f64, size as f64 * 0.5), size as f64 * 12.0)?;
    Some(Volume::new(view, proj * view, Mat4::IDENTITY, Vec2::ZERO, Vec2::splat(size), poly))
}

/// A flat patch of the cut: the triangles of one cap, the plane they lie in (a point on it, the way it faces out of the part) and its
/// basis along the plane.
pub struct Face {
    pub tris: Vec<u32>,
    pub origin: Vec3,
    pub normal: Vec3,
    pub u: Vec3,
    pub v: Vec3,
    pub area: f32,
}

/// Every cap of `part` (its triangles in the face sets `cap_sets`, joined across edges), the biggest first.
pub fn cap_faces_in(part: &Part, cap_sets: &[u16]) -> Vec<Face> {
    if part.sets.len() != part.tris.len() || cap_sets.iter().all(|&s| s == 0) {
        return Vec::new();
    }
    let caps: Vec<u32> = (0..part.tris.len() as u32).filter(|&t| cap_sets.contains(&part.sets[t as usize])).collect();
    face_groups(part, caps)
}

/// The caps in face set `cap_set`, the biggest first.
pub fn cap_faces(part: &Part, cap_set: u16) -> Vec<Face> {
    cap_faces_in(part, &[cap_set])
}

/// The biggest cap of `part`: its triangles in face set `cap_set`, joined across edges, the one with the most area.
#[allow(dead_code)]
pub fn biggest_cap(part: &Part, cap_set: u16) -> Option<Face> {
    if cap_set == 0 || part.sets.len() != part.tris.len() {
        return None;
    }
    let caps: Vec<u32> = (0..part.tris.len() as u32).filter(|&t| part.sets[t as usize] == cap_set).collect();
    biggest_group(part, caps)
}

/// The biggest of the faces (joined across edges) that `tris` of `part` make up, by area.
fn biggest_group(part: &Part, caps: Vec<u32>) -> Option<Face> {
    face_groups(part, caps).into_iter().next()
}

/// The faces (joined across edges) that `tris` of `part` make up, biggest first.
fn face_groups(part: &Part, caps: Vec<u32>) -> Vec<Face> {
    if caps.is_empty() {
        return Vec::new();
    }
    let mut parent: Vec<u32> = (0..caps.len() as u32).collect();
    fn find(p: &mut [u32], mut i: u32) -> u32 {
        while p[i as usize] != i {
            p[i as usize] = p[p[i as usize] as usize];
            i = p[i as usize];
        }
        i
    }
    let mut seen: HashMap<(u32, u32), u32> = HashMap::new();
    for (k, &t) in caps.iter().enumerate() {
        let tri = part.tris[t as usize];
        for e in 0..3 {
            let (a, b) = (tri[e], tri[(e + 1) % 3]);
            let key = (a.min(b), a.max(b));
            if let Some(&o) = seen.get(&key) {
                let (x, y) = (find(&mut parent, o), find(&mut parent, k as u32));
                if x != y {
                    parent[x as usize] = y;
                }
            } else {
                seen.insert(key, k as u32);
            }
        }
    }
    let area_of = |t: u32| {
        let [a, b, c] = part.tris[t as usize].map(|v| part.pos[v as usize]);
        (b - a).cross(c - a)
    };
    let mut groups: HashMap<u32, (Vec<u32>, Vec3, f32)> = HashMap::new();
    for (k, &t) in caps.iter().enumerate() {
        let root = find(&mut parent, k as u32);
        let g = groups.entry(root).or_insert((Vec::new(), Vec3::ZERO, 0.0));
        let f = area_of(t);
        g.0.push(t);
        g.1 += f;
        g.2 += f.length() * 0.5;
    }
    let mut groups: Vec<(Vec<u32>, Vec3, f32)> = groups.into_values().collect();
    groups.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0[0].cmp(&b.0[0])));
    groups
        .into_iter()
        .filter_map(|(tris, normal_sum, area)| {
            let normal = normal_sum.try_normalize()?;
            // The middle of the face, weighted by area, is on its plane.
            let mut origin = Vec3::ZERO;
            let mut w = 0.0;
            for &t in &tris {
                let [a, b, c] = part.tris[t as usize].map(|v| part.pos[v as usize]);
                let s = (b - a).cross(c - a).length();
                origin += (a + b + c) / 3.0 * s;
                w += s;
            }
            let origin = origin / w.max(1e-30);
            let u = normal.any_orthonormal_vector();
            let v = normal.cross(u);
            Some(Face { tris, origin, normal, u, v, area })
        })
        .collect()
}

/// The face on a grid: which cells it covers, and how far each is from its edge.
pub struct Raster {
    w: usize,
    h: usize,
    cell: f32,
    lo: Vec2,
    /// Distance from the edge of the face, in the plane's units, or 0 outside.
    pub depth: Vec<f32>,
}

impl Raster {
    pub fn of(part: &Part, face: &Face) -> Raster {
        let to2 = |p: Vec3| Vec2::new((p - face.origin).dot(face.u), (p - face.origin).dot(face.v));
        let (mut lo, mut hi) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
        let tri2: Vec<[Vec2; 3]> = face
            .tris
            .iter()
            .map(|&t| {
                let q = part.tris[t as usize].map(|v| to2(part.pos[v as usize]));
                for p in q {
                    lo = lo.min(p);
                    hi = hi.max(p);
                }
                q
            })
            .collect();
        let extent = (hi - lo).max_element().max(1e-9);
        let cell = extent / 192.0;
        let pad = 2.0 * cell;
        lo -= Vec2::splat(pad);
        let (w, h) = (((hi.x - lo.x + pad) / cell).ceil() as usize + 1, ((hi.y - lo.y + pad) / cell).ceil() as usize + 1);
        let mut inside = vec![false; w * h];
        for q in &tri2 {
            let (tl, th) = (q[0].min(q[1]).min(q[2]), q[0].max(q[1]).max(q[2]));
            let (x0, x1) = (((tl.x - lo.x) / cell).floor().max(0.0) as usize, (((th.x - lo.x) / cell).ceil() as usize).min(w - 1));
            let (y0, y1) = (((tl.y - lo.y) / cell).floor().max(0.0) as usize, (((th.y - lo.y) / cell).ceil() as usize).min(h - 1));
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let p = lo + Vec2::new(x as f32 + 0.5, y as f32 + 0.5) * cell;
                    if in_triangle(p, q) {
                        inside[y * w + x] = true;
                    }
                }
            }
        }
        // How far each cell is from the nearest cell that isn't in the face, in two sweeps (3-4 chamfer, near enough Euclidean).
        let big = 1e9f32;
        let mut d: Vec<f32> = inside.iter().map(|&i| if i { big } else { 0.0 }).collect();
        let at = |x: isize, y: isize, d: &[f32]| if x < 0 || y < 0 || x >= w as isize || y >= h as isize { 0.0 } else { d[y as usize * w + x as usize] };
        for y in 0..h as isize {
            for x in 0..w as isize {
                let i = y as usize * w + x as usize;
                if d[i] == 0.0 {
                    continue;
                }
                let m = (at(x - 1, y, &d) + 1.0).min(at(x, y - 1, &d) + 1.0).min(at(x - 1, y - 1, &d) + 1.4142).min(at(x + 1, y - 1, &d) + 1.4142);
                d[i] = d[i].min(m);
            }
        }
        for y in (0..h as isize).rev() {
            for x in (0..w as isize).rev() {
                let i = y as usize * w + x as usize;
                if d[i] == 0.0 {
                    continue;
                }
                let m = (at(x + 1, y, &d) + 1.0).min(at(x, y + 1, &d) + 1.0).min(at(x + 1, y + 1, &d) + 1.4142).min(at(x - 1, y + 1, &d) + 1.4142);
                d[i] = d[i].min(m);
            }
        }
        let depth = d.iter().map(|&c| if c == 0.0 { 0.0 } else { (c - 0.5) * cell }).collect();
        Raster { w, h, cell, lo, depth }
    }

    fn index_of(&self, p: Vec2) -> Option<usize> {
        let (x, y) = (((p.x - self.lo.x) / self.cell).floor(), ((p.y - self.lo.y) / self.cell).floor());
        (x >= 0.0 && y >= 0.0 && (x as usize) < self.w && (y as usize) < self.h).then(|| y as usize * self.w + x as usize)
    }

    /// How far from the face's edge a place is (0 off the face).
    pub fn depth_at(&self, p: Vec2) -> f32 {
        self.index_of(p).map_or(0.0, |i| self.depth[i])
    }

    /// The tallest rectangle `aspect` wide for each unit of height, turned by `angle` (radians, about the face's own axes), that fits on the face
    /// with `margin` to spare from its edge and from anything cut out of it: its middle and its height, if one of at least `hmin` fits (none
    /// taller than `hmax` is looked for). The deepest places are tried first, so a label sits in the middle of the face.
    pub fn fit_rect(&self, aspect: f32, angle: f32, margin: f32, hmin: f32, hmax: f32) -> Option<(Vec2, f32)> {
        let (s, c) = angle.sin_cos();
        let (right, up) = (Vec2::new(c, s), Vec2::new(-s, c));
        let step = (self.cell * 1.5).max(margin * 0.8).max(1e-6);
        let mut centres: Vec<(f32, Vec2)> = Vec::new();
        for y in (0..self.h).step_by(2) {
            for x in (0..self.w).step_by(2) {
                let d = self.depth[y * self.w + x];
                if d >= margin {
                    centres.push((d, self.lo + Vec2::new(x as f32 + 0.5, y as f32 + 0.5) * self.cell));
                }
            }
        }
        centres.sort_by(|a, b| b.0.total_cmp(&a.0));
        let fits = |h: f32| -> Option<Vec2> {
            let (w, hh) = (h * aspect, h);
            let (nx, ny) = (((w / step).ceil() as usize + 1).max(2), ((hh / step).ceil() as usize + 1).max(2));
            let offsets: Vec<Vec2> = (0..nx).flat_map(|i| (0..ny).map(move |j| Vec2::new((i as f32 / (nx - 1) as f32 - 0.5) * w, (j as f32 / (ny - 1) as f32 - 0.5) * hh))).collect();
            centres.iter().find(|(_, p)| offsets.iter().all(|o| self.depth_at(*p + right * o.x + up * o.y) >= margin)).map(|(_, p)| *p)
        };
        fits(hmin)?;
        let (mut lo, mut hi) = (hmin, hmax.max(hmin));
        if let Some(p) = fits(hi) {
            return Some((p, hi));
        }
        let mut best = fits(lo).map(|p| (p, lo))?;
        for _ in 0..12 {
            let mid = (lo + hi) * 0.5;
            match fits(mid) {
                Some(p) => {
                    best = (p, mid);
                    lo = mid;
                }
                None => hi = mid,
            }
        }
        Some(best)
    }

    /// Up to `count` places that are at least `room` from the edge and `apart` from each other, deepest in first.
    pub fn sites(&self, room: f32, apart: f32, count: usize) -> Vec<Vec2> {
        self.sites_clear(room, apart, count, &[])
    }

    /// The same, and at least `apart` from each of `taken` too.
    pub fn sites_clear(&self, room: f32, apart: f32, count: usize, taken: &[Vec2]) -> Vec<Vec2> {
        let mut depth = self.depth.clone();
        if !taken.is_empty() {
            for (j, d) in depth.iter_mut().enumerate() {
                let q = self.lo + Vec2::new((j % self.w) as f32 + 0.5, (j / self.w) as f32 + 0.5) * self.cell;
                if taken.iter().any(|t| q.distance(*t) < apart) {
                    *d = 0.0;
                }
            }
        }
        let mut out = Vec::new();
        while out.len() < count {
            let Some((i, &best)) = depth.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)) else { break };
            if best < room {
                break;
            }
            let p = self.lo + Vec2::new((i % self.w) as f32 + 0.5, (i / self.w) as f32 + 0.5) * self.cell;
            out.push(p);
            for (j, d) in depth.iter_mut().enumerate() {
                let q = self.lo + Vec2::new((j % self.w) as f32 + 0.5, (j / self.w) as f32 + 0.5) * self.cell;
                if q.distance(p) < apart {
                    *d = 0.0;
                }
            }
        }
        out
    }
}

fn in_triangle(p: Vec2, q: &[Vec2; 3]) -> bool {
    let s = |a: Vec2, b: Vec2| (b - a).perp_dot(p - a);
    let (d0, d1, d2) = (s(q[0], q[1]), s(q[1], q[2]), s(q[2], q[0]));
    (d0 >= 0.0 && d1 >= 0.0 && d2 >= 0.0) || (d0 <= 0.0 && d1 <= 0.0 && d2 <= 0.0)
}

/// A peg's outline in the plane, going round counter-clockwise (see `connectors::outline`).
pub fn profile(shape: Shape, radius: f32) -> Vec<Vec2> {
    connectors::outline(shape, radius, 0.0)
}

/// A closed prism: `outline` (in the basis `u`, `v`) from `from` to `to` along `axis` (= u x v) from `origin`, outward facing.
pub fn prism(outline: &[Vec2], origin: Vec3, axis: Vec3, u: Vec3, v: Vec3, from: f32, to: f32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let n = outline.len() as u32;
    let mut pos: Vec<Vec3> = outline.iter().map(|p| origin + u * p.x + v * p.y + axis * from).collect();
    pos.extend(outline.iter().map(|p| origin + u * p.x + v * p.y + axis * to));
    let mut tris = Vec::new();
    // The outline is a convex one (round or round with a flat), so a fan from its first point covers it.
    for i in 1..n - 1 {
        tris.push([0, i + 1, i]);
        tris.push([n, n + i, n + i + 1]);
    }
    for i in 0..n {
        let j = (i + 1) % n;
        tris.push([i, j, n + j]);
        tris.push([i, n + j, n + i]);
    }
    let volume: f32 = tris.iter().map(|t| pos[t[0] as usize].dot(pos[t[1] as usize].cross(pos[t[2] as usize])) / 6.0).sum();
    if volume < 0.0 {
        for t in &mut tris {
            t.swap(1, 2);
        }
    }
    (pos, tris)
}

fn input_of(p: &Part) -> Input<'_> {
    Input { pos: &p.pos, tris: &p.tris, mask: &p.mask, hidden: &p.hidden, sets: &p.sets }
}

/// Sites on the face: by hand where there are places, otherwise by themselves `count` of them at least `room` from the edge and `apart` from
/// each other and from `taken`. Also how many by hand were dropped.
fn sites_on(raster: &Raster, face: &Face, room: f32, apart: f32, count: usize, by_hand: &[Vec3], taken: &[Vec2]) -> (Vec<Vec2>, usize) {
    let to2 = |p: Vec3| Vec2::new((p - face.origin).dot(face.u), (p - face.origin).dot(face.v));
    if by_hand.is_empty() {
        (raster.sites_clear(room, apart, count.max(1), taken), 0)
    } else {
        let kept: Vec<Vec2> = by_hand.iter().map(|&p| to2(p)).filter(|&p| raster.depth_at(p) >= room * 0.8).collect();
        let dropped = by_hand.len() - kept.len();
        (kept, dropped)
    }
}

pub fn lift(face: &Face, p: Vec2) -> Vec3 {
    face.origin + face.u * p.x + face.v * p.y
}

/// How much room a connector needs round its middle: its reach, the clearance, and a margin so the wall that is left isn't a thread.
fn room_for(o: &KeyOptions) -> f32 {
    o.shape.reach() * (o.radius + o.clearance) + o.radius * 0.6
}

/// Where the pegs go on the biggest cap of the part that stays: by hand where there are places, otherwise by themselves.
pub fn peg_sites(part: &Part, face: &Face, o: &KeyOptions) -> (Vec<Vec3>, usize) {
    let raster = Raster::of(part, face);
    let (sites2, dropped) = sites_on(&raster, face, room_for(o), o.radius * 4.0, o.count, &o.by_hand, &[]);
    (sites2.into_iter().map(|p| lift(face, p)).collect(), dropped)
}

/// How far a ray from `from` goes along `dir` before it leaves the model (nothing in the way is as far as can be).
pub fn space_along(tree: &Bvh, from: Vec3, dir: Vec3, step: f32) -> f32 {
    tree.ray(from + dir * step, dir, f32::MAX, |_| false).map_or(f32::MAX, |h| h.t)
}

/// How far a slide can run along the face from `at` in the direction `dir` before it is nearer the edge than `room`: and how far to the rim.
fn run_along(raster: &Raster, at: Vec2, dir: Vec2, room: f32, step: f32) -> (f32, f32) {
    let mut safe = 0.0f32;
    let mut t = 0.0f32;
    while t < step * 4000.0 {
        let d = raster.depth_at(at + dir * t);
        if d <= 0.0 {
            break;
        }
        if d >= room {
            safe = t;
        }
        t += step;
    }
    (safe, t)
}

/// A snap-fit peg with a slit down its middle from the tip (across the ridge, stopping short of the face), so the two halves squeeze together
/// as the ridge goes past the socket's lip and spring back into its groove. The slit is a fifth of the width and runs the way the peg is turned.
pub fn snap_plug(s: &Spec) -> Solid {
    let plain = connectors::plug(s);
    if s.shape != Shape::Snap || s.length < s.radius * 0.8 {
        return plain;
    }
    let (w, reach) = (s.radius * 0.2, s.radius * 2.0);
    let (z0, z1) = (s.length * 0.2, s.length + s.radius);
    let cutter = connectors::cuboid(Vec3::new(-w * 0.5, -reach, z0), Vec3::new(w * 0.5, reach, z1));
    let (sin, cos) = s.turn.sin_cos();
    let pos: Vec<Vec3> = cutter.0.iter().map(|p| Vec3::new(p.x * cos - p.y * sin, p.x * sin + p.y * cos, p.z)).collect();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let ctl = Ctl { say: &|_| {}, cancel: &cancel };
    match boolean::run(&Input { pos: &plain.0, tris: &plain.1, mask: &[], hidden: &[], sets: &[] }, &Input { pos: &pos, tris: &cutter.1, mask: &[], hidden: &[], sets: &[] }, &boolean::Options { op: Op::Subtract, seam_set: 0 }, &ctl) {
        Ok(r) if !r.part.tris.is_empty() => (r.part.pos, r.part.tris),
        _ => plain,
    }
}

/// The dowels laid on their sides in a grid beside the model, ready for a plate: their axes along x, each resting on the model's lowest y, in rows
/// along z a little off the model's `hi.x` side. `lo` and `hi` are the corners of everything they sit beside.
pub fn lay_dowels(dowels: &[Solid], lo: Vec3, hi: Vec3) -> Option<Part> {
    if dowels.is_empty() {
        return None;
    }
    // Each on its side: its length along x, its first axis along z.
    let flat: Vec<Solid> = dowels.iter().map(|d| connectors::place(d, Vec3::ZERO, Vec3::Z, Vec3::Y, Vec3::X)).collect();
    let size = |s: &Solid| {
        let (mut a, mut b) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for p in &s.0 {
            a = a.min(*p);
            b = b.max(*p);
        }
        (a, b)
    };
    let pitch = flat.iter().map(|s| size(s)).map(|(a, b)| b.z - a.z).fold(0.0, f32::max);
    let long = flat.iter().map(|s| size(s)).map(|(a, b)| b.x - a.x).fold(0.0, f32::max);
    let gap = pitch * 0.6 + 1e-3;
    let per_row = 6usize;
    let mut placed = Vec::new();
    for (i, s) in flat.iter().enumerate() {
        let (a, _) = size(s);
        let (row, col) = (i % per_row, i / per_row);
        let to = Vec3::new(hi.x + gap * 2.0 + col as f32 * (long + gap) - a.x, lo.y - a.y, lo.z + row as f32 * (pitch + gap) - a.z);
        placed.push((s.0.iter().map(|p| *p + to).collect::<Vec<Vec3>>(), s.1.clone()));
    }
    let (pos, tris) = connectors::gather(placed);
    Some(Part { pos, tris, mask: Vec::new(), hidden: Vec::new(), sets: Vec::new() })
}

/// Puts connectors, dowels and magnet pockets on a split. `out.main` is the part that stays and `out.piece` the one that came off; their caps
/// are in face set `cap_set`. The pegs are joined to one and the sockets taken out of the other; a dowel is a hole in each and a part of its own;
/// a magnet pocket is a hole in each at the same place. A cut across several limbs leaves a face on each, and each is keyed (the places picked by
/// hand are for the biggest). With no piece, no cap or no room, it says why.
pub fn key_split(out: &Output, o: &KeyOptions, cap_set: u16, ctl: &Ctl) -> Result<Keyed, Stop> {
    let fail = |s: &str| Err(Stop::Failed(s.to_string()));
    let Some(piece) = out.piece.as_ref() else { return fail("only a split has a piece to key") };
    let main = &out.main;
    // The faces the two meet on: the caps, biggest first, on whichever part carries them (the same places on both).
    let mut faces = cap_faces(main, cap_set);
    if faces.is_empty() {
        return fail("the cut left no flat face to put pegs on");
    }
    let biggest = faces[0].area;
    faces.retain(|f| f.area >= biggest * 0.03);
    faces.truncate(8);
    (ctl.say)(0.66);
    let mut report = KeyReport::default();
    // Behind the face, in each part, how far is it to the part's other side? A connector is no longer than 70 per cent of that.
    let piece_tree = Bvh::build(&piece.pos, &piece.tris);
    let main_tree = Bvh::build(&main.pos, &main.tris);
    // The dowel holes and the pockets are the same in both parts; the plugs are joined to one and the sockets taken from the other.
    let (peg_part, key_part): (&Part, &Part) = if o.pegs_on_piece { (piece, main) } else { (main, piece) };
    let room_tree = if o.pegs_on_piece { &main_tree } else { &piece_tree };
    let radius = o.radius;
    let (mut plugs, mut sockets): (Vec<Solid>, Vec<Solid>) = (Vec::new(), Vec::new());
    let (mut holes_main, mut holes_piece, mut dowels): (Vec<Solid>, Vec<Solid>, Vec<Solid>) = (Vec::new(), Vec::new(), Vec::new());
    let dowel = o.dowel && o.shape.can_dowel();
    let mut dropped_total = 0;
    for (fi, face) in faces.iter().enumerate() {
        // Places picked by hand are for the first face only; with some, the others are left alone.
        if fi > 0 && (!o.by_hand.is_empty() || o.magnet.as_ref().is_some_and(|m| !m.by_hand.is_empty())) {
            break;
        }
        let raster = Raster::of(main, face);
        let mut taken: Vec<Vec2> = Vec::new();
        let (sites, dropped) = if o.pegs { sites_on(&raster, face, room_for(o), o.radius * 4.0, o.count, &o.by_hand, &[]) } else { (Vec::new(), 0) };
        dropped_total += dropped;
        report.dropped += if fi == 0 { dropped } else { 0 };
        taken.extend(sites.iter().copied());
        let n = face.normal;
        // Pegs grow from the peg part's cap towards the other part: along the main cap's normal when they stand on the main part, the other way when on the piece.
        let toward = if o.pegs_on_piece { -n } else { n };
        let (u, v) = (face.u, face.v);
        let (pegs_before, magnets_before) = (report.pegs, report.magnets);
        for s2 in &sites {
            let at3 = lift(face, *s2);
            let s = &at3;
            let (mut spec, mut length) = (Spec { shape: o.shape, radius, length: o.length, clearance: o.clearance, turn: o.turn }, o.length);
            // The two parts' own room along the way the connector goes (a dowel goes into both).
            let space = if dowel { space_along(&main_tree, *s, -n, radius * 0.05).min(space_along(&piece_tree, *s, n, radius * 0.05)) } else { space_along(room_tree, *s, toward, radius * 0.05) };
            if space < (o.length + o.clearance) / 0.7 {
                length = (space * 0.7 - o.clearance).max(0.0);
                report.shortened += 1;
            }
            if length < radius * 0.5 {
                report.dropped += 1;
                continue;
            }
            spec.length = length;
            if o.shape.slide() {
                // A rail along the face, as far as it can go either way from here; its groove goes on out through the rim, so the part slides on.
                let d = u * o.turn.cos() + v * o.turn.sin();
                let d2 = Vec2::new(o.turn.cos(), o.turn.sin());
                let need = radius * 1.2 + o.clearance + radius * 0.3;
                let step = (radius * 0.2).max(1e-6);
                let (back_safe, _) = run_along(&raster, *s2, -d2, need, step);
                let (front_safe, front_rim) = run_along(&raster, *s2, d2, need, step);
                if back_safe + front_safe < radius * 2.5 {
                    report.dropped += 1;
                    continue;
                }
                let across = toward.cross(d);
                plugs.push(connectors::place(&connectors::rail(&spec, back_safe, front_safe), *s, across, toward, d));
                sockets.push(connectors::place(&connectors::groove(&spec, back_safe, front_rim + radius * 2.0), *s, across, toward, d));
            } else if dowel {
                // A hole in each part, and the dowel between: along the face's normal, centred on the cut.
                holes_main.push(connectors::place(&connectors::socket(&spec), *s, u, v, -n));
                holes_piece.push(connectors::place(&connectors::socket(&spec), *s, u, v, n));
                dowels.push(connectors::dowel(&spec));
                report.dowels += 1;
            } else {
                plugs.push(connectors::place(&snap_plug(&spec), *s, u, v, toward));
                sockets.push(connectors::place(&connectors::socket(&spec), *s, u, v, toward));
            }
            report.pegs += 1;
        }
        if let Some(m) = o.magnet.as_ref().filter(|m| m.radius > 0.0 && m.thickness > 0.0) {
            let (pr, depth) = m.pocket();
            let room = pr * 1.6;
            let (sites, dropped) = sites_on(&raster, face, room, pr * 4.0, m.count, if fi == 0 { &m.by_hand } else { &[] }, &taken);
            report.dropped += if fi == 0 { dropped } else { 0 };
            for s in sites {
                let at = lift(face, s);
                let space = space_along(&main_tree, at, -n, pr * 0.05).min(space_along(&piece_tree, at, n, pr * 0.05));
                if space < depth / 0.7 {
                    report.dropped += 1;
                    continue;
                }
                let pocket = connectors::hole(Shape::Round, pr, depth, 0.0);
                holes_main.push(connectors::place(&pocket, at, u, v, -n));
                holes_piece.push(connectors::place(&pocket, at, u, v, n));
                report.magnets += 1;
            }
        }
        report.faces += 1;
        if report.pegs == pegs_before && report.magnets == magnets_before {
            report.unkeyed += 1;
        }
    }
    if o.pegs && report.pegs == 0 {
        return fail("the part behind the cut face is too thin for pegs");
    }
    if report.pegs == 0 && report.magnets == 0 {
        return fail(if dropped_total > 0 { "none of the places you chose is on the cut face, away from its edge" } else { "the cut face is too small, or too narrow, for these" });
    }
    // Peg part: plugs joined, then its own holes taken out; key part: sockets and holes taken out.
    let (peg_holes, mut key_holes) = if o.pegs_on_piece { (holes_piece, holes_main) } else { (holes_main, holes_piece) };
    key_holes.extend(sockets);
    let part_of = |base: &Part, join: Vec<Solid>, cut: Vec<Solid>, from: f32| -> Result<Part, Stop> {
        let mut now: Option<Part> = None;
        if !join.is_empty() {
            let (jp, jt) = connectors::gather(join);
            now = Some(boolean::run(&input_of(base), &Input { pos: &jp, tris: &jt, mask: &[], hidden: &[], sets: &[] }, &boolean::Options { op: Op::Join, seam_set: 0 }, &Ctl { say: &|f| (ctl.say)(from + f * 0.12), cancel: ctl.cancel })?.part);
        }
        if !cut.is_empty() {
            let (cp, ct) = connectors::gather(cut);
            let input = match &now {
                Some(p) => input_of(p),
                None => input_of(base),
            };
            now = Some(boolean::run(&input, &Input { pos: &cp, tris: &ct, mask: &[], hidden: &[], sets: &[] }, &boolean::Options { op: Op::Subtract, seam_set: 0 }, &Ctl { say: &|f| (ctl.say)(from + 0.12 + f * 0.12), cancel: ctl.cancel })?.part);
        }
        Ok(now.unwrap_or_else(|| base.clone()))
    };
    (ctl.say)(0.7);
    let peg_done = part_of(peg_part, plugs, peg_holes, 0.7)?;
    let key_done = part_of(key_part, Vec::new(), key_holes, 0.82)?;
    let (main_out, piece_out) = if o.pegs_on_piece { (key_done, peg_done) } else { (peg_done, key_done) };
    // The dowels lie on their sides in a row beside the model, ready for a plate.
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for p in main.pos.iter().chain(piece.pos.iter()) {
        lo = lo.min(*p);
        hi = hi.max(*p);
    }
    let dowel_part = lay_dowels(&dowels, lo, hi);
    Ok(Keyed { out: Output { main: main_out, piece: Some(piece_out), report: out.report }, report, dowels: dowel_part, dowel_solids: dowels })
}

/// The part's underside: its flattest face looking down (within eight degrees, near the lowest point), as a face to put things on.
pub fn underside(part: &Part) -> Option<Face> {
    let low = part.pos.iter().map(|p| p.y).fold(f32::MAX, f32::min);
    let high = part.pos.iter().map(|p| p.y).fold(f32::MIN, f32::max);
    let near = (high - low) * 0.03;
    let tris: Vec<u32> = (0..part.tris.len() as u32)
        .filter(|&t| {
            let [a, b, c] = part.tris[t as usize].map(|v| part.pos[v as usize]);
            let n = (b - a).cross(c - a).normalize_or_zero();
            n.y < -0.99 && (a.y + b.y + c.y) / 3.0 < low + near
        })
        .collect();
    biggest_group(part, tris)
}

/// Sinks magnet pockets into the underside of `part`: one for each place found on the flat of it that is away from its edge (or the ones
/// chosen by hand). How many went in, and how many places were dropped.
pub fn magnets_underneath(part: &Part, m: &MagnetOptions, ctl: &Ctl) -> Result<(Part, usize, usize), Stop> {
    let fail = |s: &str| Err(Stop::Failed(s.to_string()));
    let Some(face) = underside(part) else { return fail("the model has no flat underside to sink magnets into") };
    let raster = Raster::of(part, &face);
    let (pr, depth) = m.pocket();
    let (sites, dropped) = sites_on(&raster, &face, pr * 1.6, pr * 4.0, m.count, &m.by_hand, &[]);
    let tree = Bvh::build(&part.pos, &part.tris);
    let (u, v, n) = (face.u, face.v, face.normal);
    let mut holes: Vec<Solid> = Vec::new();
    let pocket = connectors::hole(Shape::Round, pr, depth, 0.0);
    let mut short = 0;
    for s in sites {
        let at = lift(&face, s);
        // Into the model, which is up from the underside (against the way the face looks).
        if space_along(&tree, at, -n, pr * 0.05) < depth / 0.7 {
            short += 1;
            continue;
        }
        holes.push(connectors::place(&pocket, at, u, v, -n));
    }
    if holes.is_empty() {
        return fail(if dropped + short > 0 { "no place on the underside is wide and deep enough for a magnet that size" } else { "the underside is too small for a magnet that size" });
    }
    let count = holes.len();
    let (cp, ct) = connectors::gather(holes);
    (ctl.say)(0.5);
    let out = boolean::run(&input_of(part), &Input { pos: &cp, tris: &ct, mask: &[], hidden: &[], sets: &[] }, &boolean::Options { op: Op::Subtract, seam_set: 0 }, &Ctl { say: &|f| (ctl.say)(0.5 + f * 0.45), cancel: ctl.cancel })?;
    Ok((out.part, count, dropped + short))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cutparts::{self, Fill, Options, What};
    use std::sync::atomic::AtomicBool;

    /// A closed box `size` wide, centred on the origin, as a mesh.
    fn slab(size: Vec3) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let h = size * 0.5;
        let pos: Vec<Vec3> = (0..8).map(|i| Vec3::new(if i & 1 == 0 { -h.x } else { h.x }, if i >> 1 & 1 == 0 { -h.y } else { h.y }, if i >> 2 & 1 == 0 { -h.z } else { h.z })).collect();
        let quads = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        let mut tris = Vec::new();
        for q in quads {
            tris.push([q[0], q[1], q[2]]);
            tris.push([q[0], q[2], q[3]]);
        }
        (pos, tris)
    }

    fn split(pos: &[Vec3], tris: &[[u32; 3]], point: Vec3, normal: Vec3) -> Output {
        let vol = plane_volume(point, normal, 30.0).unwrap();
        let opts = Options { what: What::Split, remove_inside: true, fill: Fill::Even, spread: 1.0, cap_set: 5, visible_only: false, cap_open: false };
        let cancel = AtomicBool::new(false);
        cutparts::run(&Input { pos, tris, mask: &[], hidden: &[], sets: &[] }, &[vol], &opts, &Ctl { say: &|_| {}, cancel: &cancel }).unwrap()
    }

    /// Every edge is used once each way.
    fn closed(tris: &[[u32; 3]]) -> Result<(), String> {
        let mut dir: HashMap<(u32, u32), u32> = HashMap::new();
        for t in tris {
            for k in 0..3 {
                *dir.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
            }
        }
        for (&(a, b), &n) in &dir {
            if n != 1 || !dir.contains_key(&(b, a)) {
                return Err(format!("edge {a}->{b} used {n} times, back {}", dir.get(&(b, a)).copied().unwrap_or(0)));
            }
        }
        Ok(())
    }

    fn volume(p: &Part) -> f32 {
        p.tris.iter().map(|t| p.pos[t[0] as usize].dot(p.pos[t[1] as usize].cross(p.pos[t[2] as usize])) / 6.0).sum()
    }

    #[test]
    fn a_plane_splits_a_box_into_two_closed_parts_on_the_two_sides() {
        let (pos, tris) = slab(Vec3::new(40.0, 40.0, 40.0));
        let out = split(&pos, &tris, Vec3::new(0.0, 5.0, 0.0), Vec3::Y);
        let (main, piece) = (&out.main, out.piece.as_ref().unwrap());
        // The part on the way the normal points stays, and what is on the other side comes off.
        assert!(main.pos.iter().all(|p| p.y >= 5.0 - 5e-3), "main reaches {}", main.pos.iter().map(|p| p.y).fold(f32::MAX, f32::min));
        assert!(piece.pos.iter().all(|p| p.y <= 5.0 + 5e-3));
        assert!((volume(main) - 40.0 * 40.0 * 15.0).abs() < 20.0 && (volume(piece) - 40.0 * 40.0 * 25.0).abs() < 20.0);
        let face = biggest_cap(main, 5).unwrap();
        assert!(face.normal.dot(-Vec3::Y) > 0.99, "the cap faces out of the part that stays, down: {}", face.normal);
        assert!((face.area - 1600.0).abs() < 1.0);
    }

    #[test]
    fn pegs_go_well_away_from_the_edge_of_the_face_and_apart() {
        let (pos, tris) = slab(Vec3::new(40.0, 40.0, 40.0));
        let out = split(&pos, &tris, Vec3::ZERO, Vec3::Y);
        let face = biggest_cap(&out.main, 5).unwrap();
        let o = KeyOptions { shape: Shape::Round, radius: 2.0, length: 5.0, clearance: 0.15, count: 2, ..KeyOptions::default() };
        let (sites, dropped) = peg_sites(&out.main, &face, &o);
        assert_eq!((sites.len(), dropped), (2, 0));
        for s in &sites {
            // On the plane, at least a peg and a margin from every side of the 40 wide face.
            assert!(s.y.abs() < 5e-3);
            assert!(s.x.abs() <= 20.0 - 3.0 && s.z.abs() <= 20.0 - 3.0, "{s}");
        }
        assert!(sites[0].distance(sites[1]) >= 8.0 - 0.5);
        // By hand: a place on the face is kept, one off it or at its edge is dropped.
        let hand = KeyOptions { by_hand: vec![Vec3::new(3.0, 0.0, 3.0), Vec3::new(50.0, 0.0, 0.0), Vec3::new(19.5, 0.0, 0.0)], ..o };
        let (sites, dropped) = peg_sites(&out.main, &face, &hand);
        assert_eq!((sites.len(), dropped), (1, 2));
    }

    #[test]
    fn a_keyed_split_joins_the_pegs_to_one_part_and_takes_the_sockets_from_the_other() {
        let (pos, tris) = slab(Vec3::new(40.0, 40.0, 40.0));
        for (on_piece, shape) in [(false, Shape::Round), (true, Shape::Round), (false, Shape::Keyed), (true, Shape::Keyed)] {
            let out = split(&pos, &tris, Vec3::ZERO, Vec3::Y);
            let (v_main, v_piece) = (volume(&out.main), volume(out.piece.as_ref().unwrap()));
            let cancel = AtomicBool::new(false);
            let ctl = Ctl { say: &|_| {}, cancel: &cancel };
            let o = KeyOptions { shape, radius: 2.0, length: 5.0, clearance: 0.2, count: 2, pegs_on_piece: on_piece, ..KeyOptions::default() };
            let keyed = key_split(&out, &o, 5, &ctl).unwrap();
            let (report, keyed) = (keyed.report, keyed.out);
            assert_eq!((report.pegs, report.dropped), (2, 0));
            let (main, piece) = (&keyed.main, keyed.piece.as_ref().unwrap());
            // The peg adds what stands out of the face (the part inside it was already there), and the socket takes away its size grown by
            // the clearance from the other part. A keyed peg has a flat, so a little under a round one's.
            let flat = if shape == Shape::Keyed { 0.9 } else { 1.0 };
            let peg = std::f32::consts::PI * 4.0 * 5.0 * 2.0 * flat;
            let socket = std::f32::consts::PI * 2.2 * 2.2 * 5.2 * 2.0 * flat;
            let (grown, cut) = if on_piece { (volume(piece) - v_piece, v_main - volume(main)) } else { (volume(main) - v_main, v_piece - volume(piece)) };
            assert!((grown - peg).abs() < peg * 0.12, "{on_piece} {shape:?}: peg {grown} against {peg}");
            assert!((cut - socket).abs() < socket * 0.12, "{on_piece} {shape:?}: socket {cut} against {socket}");
            for p in [main, piece] {
                closed(&p.tris).unwrap();
            }
        }
    }

    #[test]
    fn a_keyed_profile_has_a_flat_and_is_convex() {
        let round = profile(Shape::Round, 2.0);
        let keyed = profile(Shape::Keyed, 2.0);
        assert_eq!(round.len(), 24);
        assert!(keyed.iter().all(|p| p.x <= 2.0 * 0.55 + 1e-4));
        assert!(keyed.len() < round.len() + 2 && keyed.len() > 12);
        // The pegs' prism is closed and faces out.
        let (pos, tris) = prism(&keyed, Vec3::ZERO, Vec3::Z, Vec3::X, Vec3::Y, -1.0, 4.0);
        closed(&tris).unwrap();
        assert!(pos.iter().map(|p| p.z).fold(f32::MIN, f32::max) == 4.0);
        let vol: f32 = tris.iter().map(|t| pos[t[0] as usize].dot(pos[t[1] as usize].cross(pos[t[2] as usize])) / 6.0).sum();
        assert!(vol > 0.0);
    }

    fn keyed(shape: Shape, tweak: impl Fn(&mut KeyOptions)) -> (Output, Keyed) {
        let (pos, tris) = slab(Vec3::new(40.0, 40.0, 40.0));
        let out = split(&pos, &tris, Vec3::ZERO, Vec3::Y);
        let cancel = AtomicBool::new(false);
        let ctl = Ctl { say: &|_| {}, cancel: &cancel };
        let mut o = KeyOptions { shape, radius: 2.0, length: 5.0, clearance: 0.2, count: 2, ..KeyOptions::default() };
        tweak(&mut o);
        let k = key_split(&out, &o, 5, &ctl).unwrap_or_else(|e| panic!("{shape:?}: {e:?}"));
        (out, k)
    }

    #[test]
    fn every_peg_shape_keys_a_split_into_two_closed_parts_with_what_it_adds_and_takes() {
        for shape in [Shape::Round, Shape::Keyed, Shape::Square, Shape::Hex, Shape::Triangle, Shape::Frustum, Shape::Snap] {
            for on_piece in [false, true] {
                let (out, k) = keyed(shape, |o| o.pegs_on_piece = on_piece);
                assert_eq!(k.report.pegs, 2, "{shape:?}");
                let (main, piece) = (&k.out.main, k.out.piece.as_ref().unwrap());
                closed(&main.tris).unwrap_or_else(|e| panic!("{shape:?} main: {e}"));
                closed(&piece.tris).unwrap_or_else(|e| panic!("{shape:?} piece: {e}"));
                let (m0, p0) = (volume(&out.main), volume(out.piece.as_ref().unwrap()));
                let (grown, cut) = if on_piece { (volume(piece) - p0, m0 - volume(main)) } else { (volume(main) - m0, p0 - volume(piece)) };
                assert!(grown > 20.0 && cut > grown, "{shape:?} on_piece {on_piece}: pegs add {grown}, sockets take {cut}");
            }
        }
    }

    #[test]
    fn a_turn_turns_a_square_peg_in_its_socket() {
        let (_, plain) = keyed(Shape::Square, |_| {});
        let (_, turned) = keyed(Shape::Square, |o| o.turn = std::f32::consts::FRAC_PI_4);
        // The pegs stand on the part that stays and reach the other way (down, to -5): how far across the place they stand their corners go.
        let across = |k: &Keyed| k.out.main.pos.iter().filter(|p| p.y < -0.5).map(|p| p.x.abs().max(p.z.abs())).fold(0.0f32, f32::max);
        assert!(across(&turned) > across(&plain) + 0.5, "turned {} against {}", across(&turned), across(&plain));
        closed(&turned.out.main.tris).unwrap();
        closed(&turned.out.piece.as_ref().unwrap().tris).unwrap();
    }

    #[test]
    fn a_dowel_is_a_hole_in_both_parts_and_a_part_of_its_own() {
        for shape in [Shape::Round, Shape::Square, Shape::Hex, Shape::Triangle] {
            let (out, k) = keyed(shape, |o| o.dowel = true);
            let (main, piece) = (&k.out.main, k.out.piece.as_ref().unwrap());
            assert_eq!((k.report.pegs, k.report.dowels), (2, 2), "{shape:?}");
            closed(&main.tris).unwrap_or_else(|e| panic!("{shape:?} main: {e}"));
            closed(&piece.tris).unwrap_or_else(|e| panic!("{shape:?} piece: {e}"));
            let (dm, dp) = (volume(&out.main) - volume(main), volume(out.piece.as_ref().unwrap()) - volume(piece));
            assert!(dm > 10.0 && (dm - dp).abs() < dm * 0.05, "{shape:?}: holes of {dm} and {dp}");
            let dowels = k.dowels.as_ref().expect("dowels");
            closed(&dowels.tris).unwrap_or_else(|e| panic!("{shape:?} dowels: {e}"));
            // Two dowels, each as long as both holes less a clearance at each end, a little under what the holes take (they are looser).
            let v = volume(&Part { pos: dowels.pos.clone(), tris: dowels.tris.clone(), ..Part::default() });
            assert!(v > 0.0 && v < dm * 2.0 && v > dm * 0.8, "{shape:?}: dowels {v}, holes {dm} + {dp}");
        }
    }

    #[test]
    fn a_slide_keys_with_a_rail_one_way_and_a_groove_the_other() {
        for shape in [Shape::Dovetail, Shape::Puzzle] {
            let (out, k) = keyed(shape, |o| {
                o.count = 1;
                o.radius = 3.0;
            });
            assert_eq!(k.report.pegs, 1, "{shape:?}");
            let (main, piece) = (&k.out.main, k.out.piece.as_ref().unwrap());
            closed(&main.tris).unwrap_or_else(|e| panic!("{shape:?} main: {e}"));
            closed(&piece.tris).unwrap_or_else(|e| panic!("{shape:?} piece: {e}"));
            let (grown, cut) = (volume(main) - volume(&out.main), volume(&out.piece.as_ref().unwrap()) - volume(piece));
            assert!(grown > 30.0 && cut > grown, "{shape:?}: rail {grown}, groove {cut}");
        }
    }

    #[test]
    fn magnet_pockets_are_sunk_into_both_faces_at_the_same_place_clear_of_the_pegs() {
        let (out, k) = keyed(Shape::Round, |o| o.magnet = Some(MagnetOptions { radius: 3.0, thickness: 3.0, glue: 0.1, count: 2, by_hand: vec![] }));
        assert_eq!((k.report.pegs, k.report.magnets), (2, 2));
        let (main, piece) = (&k.out.main, k.out.piece.as_ref().unwrap());
        closed(&main.tris).unwrap();
        closed(&piece.tris).unwrap();
        // Each part loses its pockets: two cylinders of 3.1 across and 3.1 deep, and the part with the sockets loses those too.
        let pocket = std::f32::consts::PI * 3.1 * 3.1 * 3.1;
        let (v_main, v_piece) = (volume(&out.main) - volume(main), volume(out.piece.as_ref().unwrap()) - volume(piece));
        // The pegs are on main, so main's volume change is the pockets less the pegs, and the piece's is pockets and sockets.
        assert!(v_piece > pocket * 2.0 * 0.9, "the piece loses its pockets and sockets: {v_piece}");
        assert!(v_main < v_piece);
        // The pockets sit at the same place on both: the points that make them are the same across the two.
        let rim = |p: &Part| p.pos.iter().filter(|q| (q.x * q.x + q.z * q.z).sqrt() > 0.0 && q.y.abs() > 2.9 && q.y.abs() < 3.2).count();
        assert!(rim(main) > 0 && rim(piece) > 0);
        // Only magnets: no pegs.
        let (_, only) = keyed(Shape::Round, |o| {
            o.pegs = false;
            o.magnet = Some(MagnetOptions { radius: 2.5, thickness: 2.0, glue: 0.1, count: 1, by_hand: vec![] });
        });
        assert_eq!((only.report.pegs, only.report.magnets), (0, 1));
    }

    #[test]
    fn magnets_go_into_the_underside_of_a_base() {
        let (pos, tris) = slab(Vec3::new(40.0, 20.0, 40.0));
        let part = Part { pos: pos.clone(), tris: tris.clone(), ..Part::default() };
        let cancel = AtomicBool::new(false);
        let ctl = Ctl { say: &|_| {}, cancel: &cancel };
        let m = MagnetOptions { radius: 3.0, thickness: 2.0, glue: 0.1, count: 2, by_hand: vec![] };
        let (done, count, dropped) = magnets_underneath(&part, &m, &ctl).unwrap();
        assert_eq!((count, dropped), (2, 0));
        closed(&done.tris).unwrap();
        let taken = volume(&part) - volume(&Part { pos: done.pos.clone(), tris: done.tris.clone(), ..Part::default() });
        let pocket = std::f32::consts::PI * 3.1 * 3.1 * 2.1;
        assert!((taken - pocket * 2.0).abs() < pocket * 2.0 * 0.12, "took {taken} for two pockets of {pocket}");
        // The pockets are in the bottom: nothing of them reaches the top.
        assert!(done.pos.iter().filter(|p| p.y > 0.0 && (p.x * p.x + p.z * p.z) < 35.0 * 35.0).count() >= 4);
    }

    #[test]
    fn a_snap_fit_has_a_slit_to_flex_that_a_plain_peg_has_not() {
        let spec = Spec { shape: Shape::Snap, radius: 2.0, length: 6.0, clearance: 0.15, turn: 0.0 };
        let (plain, slit) = (connectors::plug(&spec), snap_plug(&spec));
        closed(&slit.1).unwrap();
        // A fifth of the width, 4 across, from a fifth of the way up to past the tip: about 0.4 x 4.4 x 4.8 less than the plain peg (the ridge is wider).
        let less = connectors::volume(&plain) - connectors::volume(&slit);
        assert!(less > 3.0 && less < 12.0, "the slit takes {less}");
        // Seen from the tip the two halves are apart: nothing of the peg lies on the slit's middle plane near the tip.
        let near_tip = slit.0.iter().filter(|p| p.z > 5.0 && p.x.abs() < 0.05).count();
        assert_eq!(near_tip, 0);
        // And a plug of another shape is as it was.
        let round = Spec { shape: Shape::Round, ..spec };
        assert_eq!(snap_plug(&round).1.len(), connectors::plug(&round).1.len());
    }

    #[test]
    fn a_cut_across_two_limbs_keys_the_face_on_each() {
        let (a, b) = (connectors::cuboid(Vec3::new(-20.0, -10.0, -5.0), Vec3::new(-8.0, 10.0, 5.0)), connectors::cuboid(Vec3::new(8.0, -10.0, -5.0), Vec3::new(20.0, 10.0, 5.0)));
        let (pos, tris) = connectors::gather(vec![a, b]);
        let out = split(&pos, &tris, Vec3::ZERO, Vec3::Y);
        let cancel = AtomicBool::new(false);
        let o = KeyOptions { radius: 1.5, length: 4.0, count: 1, ..KeyOptions::default() };
        let k = key_split(&out, &o, 5, &Ctl { say: &|_| {}, cancel: &cancel }).unwrap();
        assert_eq!((k.report.faces, k.report.pegs, k.report.unkeyed), (2, 2, 0));
        closed(&k.out.main.tris).unwrap();
        closed(&k.out.piece.as_ref().unwrap().tris).unwrap();
    }

    #[test]
    fn dowels_lie_on_their_sides_on_the_floor_beside_the_model() {
        let (_, k) = keyed(Shape::Round, |o| o.dowel = true);
        let d = k.dowels.as_ref().unwrap();
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for p in &d.pos {
            lo = lo.min(*p);
            hi = hi.max(*p);
        }
        // The slab the tests cut is 40 wide, y from -20: the dowels rest on that floor, beside it on the +x side, and are 2 x 5 long on x.
        assert!((lo.y + 20.0).abs() < 0.01, "floor {}", lo.y);
        assert!(lo.x > 20.0, "beside the model at {}", lo.x);
        assert!(hi.x - lo.x > 9.0 && hi.x - lo.x < 12.5, "{} long", hi.x - lo.x);
        assert!(hi.y - lo.y < 4.3 && hi.y - lo.y > 3.5, "{} thick", hi.y - lo.y);
        closed(&d.tris).unwrap();
        assert_eq!(k.dowel_solids.len(), 2);
    }
}
