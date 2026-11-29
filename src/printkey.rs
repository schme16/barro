//! Cut and key: splitting a print into parts along a plane, and pegs and sockets so the parts go back together. No window, no card.
//!
//! A split is the cut of `cut.rs` and `cutparts.rs` (the part that stays and the piece that comes off, a flat cap over each hole). The keys
//! go on the cap: the biggest flat face the cut left is laid out on a small grid, the grid is told how far each cell is from the face's edge,
//! and pegs go where that is greatest (and spaced apart), so a peg is never near the rim. Each peg is a prism joined onto the part that
//! stays, and the matching socket is the same prism grown by the clearance, taken out of the piece (`boolean.rs`, exact through the
//! triangles). A peg is round, or keyed: a round one with a flat side, so it only goes in one way.
//!
//! Everything is in the model's own units; the window turns millimetres to those.

use std::collections::HashMap;

use glam::{DVec2, Mat4, Vec2, Vec3};

use crate::boolean::{self, Op};
use crate::bvh::Bvh;
use crate::cut::{Polygon, Volume, half_plane_polygon};
use crate::cutparts::{Input, Output, Part};
use crate::remesh::{Ctl, Stop};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Shape {
    #[default]
    Round,
    /// A round peg with a flat side: it goes in one way.
    Keyed,
}

impl Shape {
    pub const ALL: [Shape; 2] = [Shape::Round, Shape::Keyed];

    pub fn name(self) -> &'static str {
        match self {
            Shape::Round => "Round",
            Shape::Keyed => "Keyed",
        }
    }
}

/// How the keys are made. Lengths are in the model's units.
#[derive(Clone, Debug)]
pub struct KeyOptions {
    pub shape: Shape,
    pub radius: f32,
    pub length: f32,
    /// How much bigger the socket is than the peg all round, and how much deeper.
    pub clearance: f32,
    /// How many pegs to place by themselves (when there are no hand-placed ones).
    pub count: usize,
    /// Pegs placed by hand (points on the plane of the cut, or near it: they are put on it).
    pub by_hand: Vec<Vec3>,
    /// The pegs go on the piece that comes off, and the sockets in the part that stays (otherwise the other way round).
    pub pegs_on_piece: bool,
}

/// What the keying did, for the line the window says.
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyReport {
    pub pegs: usize,
    /// Places asked for by hand that weren't on the face or too near its edge.
    pub dropped: usize,
    /// Pegs made shorter because the part behind was thin.
    pub shortened: usize,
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

/// The biggest cap of `part`: its triangles in face set `cap_set`, joined across edges, the one with the most area.
pub fn biggest_cap(part: &Part, cap_set: u16) -> Option<Face> {
    if cap_set == 0 || part.sets.len() != part.tris.len() {
        return None;
    }
    let caps: Vec<u32> = (0..part.tris.len() as u32).filter(|&t| part.sets[t as usize] == cap_set).collect();
    if caps.is_empty() {
        return None;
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
    let (tris, normal_sum, area) = groups.into_values().max_by(|a, b| a.2.total_cmp(&b.2))?;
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

    /// Up to `count` places that are at least `room` from the edge and `apart` from each other, deepest in first.
    pub fn sites(&self, room: f32, apart: f32, count: usize) -> Vec<Vec2> {
        let mut depth = self.depth.clone();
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

/// A peg's outline in the plane, going round counter-clockwise: round, or round with a flat side.
pub fn profile(shape: Shape, radius: f32) -> Vec<Vec2> {
    const SIDES: usize = 24;
    let ring: Vec<Vec2> = (0..SIDES).map(|i| (i as f32 / SIDES as f32 * std::f32::consts::TAU)).map(|a| Vec2::new(a.cos(), a.sin()) * radius).collect();
    match shape {
        Shape::Round => ring,
        // The flat is cut off at 0.55 of the radius on the +x side.
        Shape::Keyed => {
            let flat = radius * 0.55;
            let mut out = Vec::new();
            for i in 0..SIDES {
                let (a, b) = (ring[i], ring[(i + 1) % SIDES]);
                let (ia, ib) = (a.x <= flat, b.x <= flat);
                if ia {
                    out.push(a);
                }
                if ia != ib {
                    let t = (flat - a.x) / (b.x - a.x);
                    out.push(a + (b - a) * t);
                }
            }
            out
        }
    }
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

/// Joins prisms into one mesh (they don't touch).
fn gather(parts: Vec<(Vec<Vec3>, Vec<[u32; 3]>)>) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let (mut pos, mut tris) = (Vec::new(), Vec::new());
    for (p, t) in parts {
        let base = pos.len() as u32;
        pos.extend(p);
        tris.extend(t.iter().map(|t| t.map(|v| v + base)));
    }
    (pos, tris)
}

fn input_of(p: &Part) -> Input<'_> {
    Input { pos: &p.pos, tris: &p.tris, mask: &p.mask, hidden: &p.hidden, sets: &p.sets }
}

/// Where the pegs go on the biggest cap of the part that stays: by hand where there are places, otherwise by themselves.
pub fn peg_sites(part: &Part, face: &Face, o: &KeyOptions) -> (Vec<Vec3>, usize) {
    let raster = Raster::of(part, face);
    let to2 = |p: Vec3| Vec2::new((p - face.origin).dot(face.u), (p - face.origin).dot(face.v));
    // Room round a peg: its radius, the clearance, and a margin so the wall that is left isn't a thread.
    let room = o.radius + o.clearance + o.radius * 0.6;
    let (sites2, dropped): (Vec<Vec2>, usize) = if o.by_hand.is_empty() {
        (raster.sites(room, o.radius * 4.0, o.count.max(1)), 0)
    } else {
        let kept: Vec<Vec2> = o.by_hand.iter().map(|&p| to2(p)).filter(|&p| raster.depth_at(p) >= o.radius + o.clearance).collect();
        let dropped = o.by_hand.len() - kept.len();
        (kept, dropped)
    };
    (sites2.into_iter().map(|p| face.origin + face.u * p.x + face.v * p.y).collect(), dropped)
}

/// Puts pegs and sockets on a split. `out.main` is the part that stays and `out.piece` the one that came off; their caps are in face set
/// `cap_set`. The pegs are joined to one and the sockets taken out of the other. With no piece, no cap or no room, it says why.
pub fn key_split(out: &Output, o: &KeyOptions, cap_set: u16, ctl: &Ctl) -> Result<(Output, KeyReport), Stop> {
    let fail = |s: &str| Err(Stop::Failed(s.to_string()));
    let Some(piece) = out.piece.as_ref() else { return fail("only a split has a piece to key") };
    let main = &out.main;
    // The face the two meet on: the biggest cap, on whichever part carries it (the same place on both).
    let Some(face) = biggest_cap(main, cap_set) else { return fail("the cut left no flat face to put pegs on") };
    (ctl.say)(0.66);
    let (sites, dropped) = peg_sites(main, &face, o);
    if sites.is_empty() {
        return fail(if dropped > 0 { "none of the places you chose is on the cut face, away from its edge" } else { "the cut face is too small, or too narrow, for a peg of this size" });
    }
    // Behind the face, in the piece, how far is it to the piece's other side? A peg is no longer than 70 per cent of that.
    let piece_tree = Bvh::build(&piece.pos, &piece.tris);
    let main_tree = Bvh::build(&main.pos, &main.tris);
    let (peg_part, key_part): (&Part, &Part) = if o.pegs_on_piece { (piece, main) } else { (main, piece) };
    // Pegs grow from the peg part's cap towards the other part: along the main cap's normal when they stand on the main part, the other way when on the piece.
    let toward = if o.pegs_on_piece { -face.normal } else { face.normal };
    let (u, v) = (face.u, face.v);
    let outline = profile(o.shape, o.radius);
    let socket_outline = profile(o.shape, o.radius + o.clearance);
    let mut report = KeyReport { dropped, ..KeyReport::default() };
    let (mut pegs, mut sockets) = (Vec::new(), Vec::new());
    // The two parts' own room along `toward` from the cap: the key part is where the peg goes into.
    let room_tree = if o.pegs_on_piece { &main_tree } else { &piece_tree };
    for s in &sites {
        let space = room_tree.ray(*s + toward * (o.radius * 0.05), toward, f32::MAX, |_| false).map_or(f32::MAX, |h| h.t);
        let mut length = o.length;
        if space < (o.length + o.clearance) / 0.7 {
            length = (space * 0.7 - o.clearance).max(0.0);
            report.shortened += 1;
        }
        if length < o.radius * 0.5 {
            report.dropped += 1;
            continue;
        }
        let embed = o.radius * 0.5;
        // A basis along `toward` (right handed: u x v = toward).
        let (bu, bv) = if toward.dot(face.normal) > 0.0 { (u, v) } else { (v, u) };
        pegs.push(prism(&outline, *s, toward, bu, bv, -embed, length));
        sockets.push(prism(&socket_outline, *s, toward, bu, bv, -embed, length + o.clearance));
        report.pegs += 1;
    }
    if report.pegs == 0 {
        return fail("the part behind the cut face is too thin for pegs");
    }
    let (ppos, ptris) = gather(pegs);
    let (spos, stris) = gather(sockets);
    (ctl.say)(0.7);
    let joined = boolean::run(&input_of(peg_part), &Input { pos: &ppos, tris: &ptris, mask: &[], hidden: &[], sets: &[] }, &boolean::Options { op: Op::Join, seam_set: 0 }, &Ctl { say: &|f| (ctl.say)(0.7 + f * 0.12), cancel: ctl.cancel })?.part;
    (ctl.say)(0.82);
    let cut = boolean::run(&input_of(key_part), &Input { pos: &spos, tris: &stris, mask: &[], hidden: &[], sets: &[] }, &boolean::Options { op: Op::Subtract, seam_set: 0 }, &Ctl { say: &|f| (ctl.say)(0.82 + f * 0.12), cancel: ctl.cancel })?.part;
    let (main, piece) = if o.pegs_on_piece { (cut, joined) } else { (joined, cut) };
    Ok((Output { main, piece: Some(piece), report: out.report }, report))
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
        let o = KeyOptions { shape: Shape::Round, radius: 2.0, length: 5.0, clearance: 0.15, count: 2, by_hand: vec![], pegs_on_piece: false };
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
            let o = KeyOptions { shape, radius: 2.0, length: 5.0, clearance: 0.2, count: 2, by_hand: vec![], pegs_on_piece: on_piece };
            let (keyed, report) = key_split(&out, &o, 5, &ctl).unwrap();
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
}
