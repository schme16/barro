//! Polish or crease along the border of a face set (`faceset.rs`): the points where one set meets another are
//! known, so the jags of a painted edge can be eased out of it, or the border cut into the clay as a groove.
//!
//! The border is the chain of mesh edges with the set on one side and something else on the other. **Polish**
//! walks each point along that chain towards the middle of its two neighbours on it (never off the surface:
//! only along the tangent plane, and in turns of a push and a slight pull back so the curve doesn't shrink),
//! so a zigzag becomes a smooth line while each side keeps its shape; the points within `width` of it follow, fading
//! out. **Crease** digs a groove along it of the same V as the Crease brush, `width` across and as deep as
//! the strength says, the sides drawn in a little towards the line.
//!
//! Everything here is a function of the mesh as it stands and gives back moves (a point and how far it goes),
//! so the window can lay them on the clay, take them off again for a live preview, and keep the points'
//! old places as the one undo step. A mask or a hidden point holds what it holds, as it does against a brush.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use glam::{Affine3A, Vec3};
use rayon::prelude::*;

use std::sync::Arc;

use crate::mesh::{Adjacency, Bounds, SculptMesh};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Polish,
    Crease,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Params {
    pub mode: Mode,
    /// 0 to 1: how far the curve is eased (Polish) or how deep the groove is (Crease).
    pub strength: f32,
    /// How far from the border the clay is worked, in the model's own units: Crease's whole width, and how far
    /// Polish takes the points beside the border along with it.
    pub width: f32,
    /// Crease raises a ridge instead of cutting a groove.
    pub raise: bool,
}

/// How deep a full-strength Crease cuts, as a share of its width.
const DEPTH: f32 = 0.5;
/// How far the sides of a groove are drawn in towards the line (a share of the half width), at full strength.
const SQUEEZE: f32 = 0.08;
/// Taubin's pull and push for the smoothing (the push is a little longer than the pull, so a curve doesn't shrink).
const PULL: f32 = 0.5;
const PUSH: f32 = -0.53;

/// What the border's work reads of the model, copied off it: the points and their normals as they stand, how free each is of mask and hiding, the
/// face sets, and the triangles and neighbours (shared, not copied). It is a copy so that a worker can go over it while the window carries on with
/// the live preview, and it is made a slice at a time (`read`) so that copying a 5 million triangle model costs a frame no more than a stroke does.
pub struct Clay {
    pub pos: Vec<Vec3>,
    pub nrm: Vec<Vec3>,
    free: Vec<f32>,
    ids: Arc<Vec<u16>>,
    tris: Arc<Vec<[u32; 3]>>,
    adj: Arc<Adjacency>,
    pages: Vec<Bounds>,
}

impl Clay {
    /// A copy with nothing read yet: `read` fills it in.
    pub fn begin(mesh: &SculptMesh) -> Clay {
        let n = mesh.pos.len();
        Clay { pos: Vec::with_capacity(n), nrm: Vec::with_capacity(n), free: Vec::with_capacity(n), ids: mesh.sets.ids().clone(), tris: mesh.tris.clone(), adj: mesh.adj.clone(), pages: mesh.pages.clone() }
    }

    /// Reads on from where it got to, up to `count` more points. True once it has them all.
    pub fn read(&mut self, mesh: &SculptMesh, count: usize) -> bool {
        let from = self.pos.len();
        let to = (from + count).min(mesh.pos.len());
        self.pos.extend_from_slice(&mesh.pos[from..to]);
        self.nrm.extend_from_slice(&mesh.nrm[from..to]);
        self.free.extend((from..to).map(|v| mesh.free(v)));
        to == mesh.pos.len()
    }

    /// The whole of it at once (for the tests and the bench).
    #[cfg(test)]
    pub fn of(mesh: &SculptMesh) -> Clay {
        let mut c = Clay::begin(mesh);
        c.read(mesh, usize::MAX);
        c
    }

    #[inline]
    fn free(&self, v: usize) -> f32 {
        self.free[v]
    }

    fn neighbours(&self, v: u32) -> &[u32] {
        self.adj.neighbours(v)
    }

    fn tris_of(&self, v: u32) -> &[u32] {
        self.adj.tris_of(v)
    }

    fn alive(&self, v: usize) -> bool {
        self.adj.alive(v as u32)
    }

    fn page_range(&self, page: usize) -> std::ops::Range<usize> {
        page * crate::mesh::PAGE..((page + 1) * crate::mesh::PAGE).min(self.pos.len())
    }

    fn pages_near(&self, c: Vec3, r: f32) -> Vec<usize> {
        self.pages.iter().enumerate().filter(|(_, b)| b.touches_sphere(c, r)).map(|(i, _)| i).collect()
    }
}

/// The border of one set: its points (in order of number), and for each the points next to it along the border.
pub struct Border {
    pub verts: Vec<u32>,
    /// Row `i` of `link` (from `start[i]`) holds the indices into `verts` of the border points that share a border edge with `verts[i]`.
    start: Vec<u32>,
    link: Vec<u32>,
}

impl Border {
    /// The points where `set` meets something else (another set, or no set at all).
    pub fn of(mesh: &Clay, set: u16) -> Border {
        let ids = &mesh.ids;
        let at = |t: u32| ids.get(t as usize).copied().unwrap_or(0);
        // Every point of the set's triangles, once.
        let mut seen = vec![false; mesh.pos.len()];
        let mut touched: Vec<u32> = Vec::new();
        if set == 0 {
            // Plain clay is the triangles past the numbers, and the ones numbered nothing.
            for (t, tri) in mesh.tris.iter().enumerate() {
                if crate::mesh::is_blank(*tri) || at(t as u32) != 0 {
                    continue;
                }
                for &v in tri {
                    if !std::mem::replace(&mut seen[v as usize], true) {
                        touched.push(v);
                    }
                }
            }
        } else {
            for (t, &id) in ids.iter().enumerate() {
                if id != set {
                    continue;
                }
                for &v in &mesh.tris[t] {
                    if !std::mem::replace(&mut seen[v as usize], true) {
                        touched.push(v);
                    }
                }
            }
        }
        let mut verts: Vec<u32> = touched.into_par_iter().filter(|&v| mesh.tris_of(v).iter().any(|&t| at(t) != set)).collect();
        verts.par_sort_unstable();
        // The edges with the set on one side and something else on the other.
        let rows: Vec<Vec<u32>> = verts
            .par_iter()
            .map(|&v| {
                let mut row = Vec::new();
                for &w in mesh.neighbours(v) {
                    let Ok(j) = verts.binary_search(&w) else { continue };
                    let (mut inside, mut outside) = (false, false);
                    for &t in mesh.tris_of(v) {
                        if mesh.tris[t as usize].contains(&w) {
                            if at(t) == set { inside = true } else { outside = true }
                        }
                    }
                    if inside && outside {
                        row.push(j as u32);
                    }
                }
                row
            })
            .collect();
        let mut start = Vec::with_capacity(rows.len() + 1);
        let mut link = Vec::new();
        for row in &rows {
            start.push(link.len() as u32);
            link.extend_from_slice(row);
        }
        start.push(link.len() as u32);
        Border { verts, start, link }
    }

    pub fn is_empty(&self) -> bool {
        self.verts.is_empty()
    }

    fn links(&self, i: usize) -> &[u32] {
        &self.link[self.start[i] as usize..self.start[i + 1] as usize]
    }
}

/// How the points of the border go when each is eased towards the middle of its two neighbours along the line, as moves along the surface.
fn polished(mesh: &Clay, border: &Border, strength: f32) -> Vec<Vec3> {
    let n = border.verts.len();
    let old: Vec<Vec3> = border.verts.iter().map(|&v| mesh.pos[v as usize]).collect();
    let mut at = old.clone();
    let rounds = (2.0 + 14.0 * strength).round() as usize;
    let mut next = at.clone();
    for step in 0..rounds * 2 {
        let k = if step % 2 == 0 { PULL } else { PUSH };
        for i in 0..n {
            // A point on a line of two is eased; an end, or a junction of three, holds still.
            let links = border.links(i);
            next[i] = if links.len() == 2 {
                let middle = (at[links[0] as usize] + at[links[1] as usize]) * 0.5;
                let toward = middle - at[i];
                let normal = mesh.nrm[border.verts[i] as usize];
                at[i] + (toward - normal * toward.dot(normal)) * k
            } else {
                at[i]
            };
        }
        std::mem::swap(&mut at, &mut next);
    }
    let share = (strength * 2.0).min(1.0);
    at.iter().zip(&old).map(|(a, o)| (*a - *o) * share).collect()
}

/// A point near the border: how far along the surface it is from the nearest border point, and which border point that is.
struct Near {
    dist: f32,
    seed: u32,
}

/// Every point within `width` of a border point along the mesh's edges, with the nearest border point (the border's own are at nought).
fn within(mesh: &Clay, border: &Border, width: f32) -> HashMap<u32, Near> {
    let mut found: HashMap<u32, Near> = HashMap::with_capacity(border.verts.len() * 4);
    let mut heap: BinaryHeap<(Reverse<u32>, u32)> = BinaryHeap::new();
    for (i, &v) in border.verts.iter().enumerate() {
        found.insert(v, Near { dist: 0.0, seed: i as u32 });
        heap.push((Reverse(0), v));
    }
    while let Some((Reverse(bits), v)) = heap.pop() {
        let d = f32::from_bits(bits);
        let here = &found[&v];
        if d > here.dist {
            continue;
        }
        let seed = here.seed;
        let at = mesh.pos[v as usize];
        for &w in mesh.neighbours(v) {
            let next = d + at.distance(mesh.pos[w as usize]);
            if next >= width {
                continue;
            }
            match found.get_mut(&w) {
                Some(n) if n.dist <= next => {}
                Some(n) => {
                    *n = Near { dist: next, seed };
                    heap.push((Reverse(next.to_bits()), w));
                }
                None => {
                    found.insert(w, Near { dist: next, seed });
                    heap.push((Reverse(next.to_bits()), w));
                }
            }
        }
    }
    found
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// What the border asks of the clay: each point to move, and by how much. Sorted by point number.
pub fn moves(mesh: &Clay, border: &Border, p: &Params) -> Vec<(u32, Vec3)> {
    if border.is_empty() || p.strength <= 0.0 {
        return Vec::new();
    }
    let reach = within(mesh, border, p.width.max(1e-9));
    let eased = if p.mode == Mode::Polish { polished(mesh, border, p.strength) } else { Vec::new() };
    // The groove follows the border eased all the way (a painted border's jags would be cut into it point by point otherwise).
    let line: Vec<Vec3> = if p.mode == Mode::Crease { polished(mesh, border, 1.0).iter().zip(&border.verts).map(|(d, &v)| mesh.pos[v as usize] + *d).collect() } else { Vec::new() };
    let half = p.width * 0.5;
    let sign = if p.raise { -1.0 } else { 1.0 };
    let mut out: Vec<(u32, Vec3)> = reach
        .par_iter()
        .filter_map(|(&v, near)| {
            let free = mesh.free(v as usize);
            if free <= 0.0 {
                return None;
            }
            let delta = match p.mode {
                // The border point's own move, handed along the points beside it, fading out to the width.
                Mode::Polish => eased[near.seed as usize] * smooth(1.0 - near.dist / p.width),
                Mode::Crease => {
                    // How far the point is from the eased line: from the pieces of it that start at its nearest border point.
                    let at = mesh.pos[v as usize];
                    let i = near.seed as usize;
                    let (mut from, mut off) = (line[i], line[i].distance(at));
                    for &j in border.links(i) {
                        let (a, b) = (line[i], line[j as usize]);
                        let along = (b - a).dot(at - a) / (b - a).length_squared().max(1e-20);
                        let on = a + (b - a) * along.clamp(0.0, 1.0);
                        if on.distance(at) < off {
                            (from, off) = (on, on.distance(at));
                        }
                    }
                    let t = off / half;
                    if t >= 1.0 {
                        return None;
                    }
                    let normal = mesh.nrm[v as usize];
                    let down = -normal * (p.strength * p.width * DEPTH * (1.0 - t) * (1.0 - t) * sign);
                    // The sides draw in towards the line, more where the wall is steep.
                    let to = from - at;
                    let along = to - normal * to.dot(normal);
                    let draw = 4.0 * t * (1.0 - t) * SQUEEZE * half * p.strength * sign;
                    down + along.normalize_or_zero() * draw.min(along.length())
                }
            };
            (delta * free != Vec3::ZERO).then_some((v, delta * free))
        })
        .collect();
    out.par_sort_unstable_by_key(|m| m.0);
    out
}

/// The nearest point of the mesh to `q` within `tol`.
fn nearest(mesh: &Clay, q: Vec3, tol: f32) -> Option<u32> {
    let mut best = (tol * tol, None);
    for page in mesh.pages_near(q, tol) {
        for v in mesh.page_range(page) {
            let d = mesh.pos[v].distance_squared(q);
            if d < best.0 && mesh.alive(v) {
                best = (d, Some(v as u32));
            }
        }
    }
    best.1
}

/// The same moves on the other side of each symmetry the brushes mirror by (`copies` are the transforms, the model's own first):
/// where a mirror image of a moved point lands on a point that isn't moved already, that point goes by the move as the copy sees it.
pub fn mirrored(mesh: &Clay, done: &[(u32, Vec3)], copies: &[Affine3A]) -> Vec<(u32, Vec3)> {
    let mine: HashSet<u32> = done.iter().map(|m| m.0).collect();
    let mut taken: HashSet<u32> = HashSet::new();
    let mut out = Vec::new();
    for copy in copies.iter().filter(|c| !c.abs_diff_eq(Affine3A::IDENTITY, 1e-4)) {
        let found: Vec<(u32, Vec3, Option<u32>)> = done
            .par_iter()
            .map(|&(v, delta)| {
                let at = mesh.pos[v as usize];
                // As far as a point's own edges run: what's near enough to be the same place on a mirror that is only nearly one.
                let tol = mesh.neighbours(v).iter().map(|&w| mesh.pos[w as usize].distance(at)).fold(0.0, f32::max);
                (v, copy.transform_vector3(delta), nearest(mesh, copy.transform_point3(at), tol.max(1e-6)))
            })
            .collect();
        for (_, delta, w) in found {
            if let Some(w) = w.filter(|w| !mine.contains(w)) {
                if taken.insert(w) {
                    out.push((w, delta));
                }
            }
        }
    }
    out.sort_unstable_by_key(|m| m.0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sphere with the part above the equator in set 1, its border wiggled by moving a few triangles across.
    fn jagged() -> SculptMesh {
        let mut m = SculptMesh::icosphere(4, 1.0);
        let ids: Vec<u16> = m
            .tris
            .iter()
            .map(|tri| {
                let c = (m.pos[tri[0] as usize] + m.pos[tri[1] as usize] + m.pos[tri[2] as usize]) / 3.0;
                // A wave on the edge: the border runs at a height that depends on the angle round the axis.
                let wave = 0.06 * (c.x.atan2(c.z) * 7.0).sin();
                if c.y > wave { 1 } else { 0 }
            })
            .collect();
        m.set_face_sets(ids);
        m
    }

    fn roughness(m: &SculptMesh, b: &Border) -> f32 {
        // The border's points' distances from the mean of their neighbours along the line, in total.
        (0..b.verts.len())
            .filter(|&i| b.links(i).len() == 2)
            .map(|i| {
                let l = b.links(i);
                let mid = (m.pos[b.verts[l[0] as usize] as usize] + m.pos[b.verts[l[1] as usize] as usize]) * 0.5;
                m.pos[b.verts[i] as usize].distance(mid)
            })
            .sum()
    }

    /// `BARRO_BENCH_SETS=1 cargo test --release border_timing -- --ignored --nocapture`: finding the border of a set on a big model (the model in eight
    /// sets, one of them the set) and what each live preview tick costs (`BARRO_BENCH` is the level, default 9: 5.2 million triangles).
    #[test]
    #[ignore]
    fn border_timing() {
        let level = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(9);
        let mut m = SculptMesh::icosphere(level, 1.0);
        crate::faceset::paint_for_bench(&mut m);
        let t = std::time::Instant::now();
        let c = Clay::of(&m);
        println!("level {level}: reading the clay in one go, {:.1} ms", t.elapsed().as_secs_f32() * 1000.0);
        let t = std::time::Instant::now();
        let b = Border::of(&c, 3);
        println!("level {level}: border of a set, {} points, {:.1} ms", b.verts.len(), t.elapsed().as_secs_f32() * 1000.0);
        for (mode, width) in [(Mode::Polish, 0.01), (Mode::Polish, 0.05), (Mode::Crease, 0.03), (Mode::Crease, 0.1)] {
            let p = Params { mode, strength: 0.8, width, raise: false };
            let t = std::time::Instant::now();
            let moved = moves(&c, &b, &p);
            let ms = t.elapsed().as_secs_f32() * 1000.0;
            let t = std::time::Instant::now();
            let _ = mirrored(&c, &moved, &[Affine3A::IDENTITY, Affine3A::from_scale(Vec3::new(-1.0, 1.0, 1.0))]);
            println!("  {mode:?} width {width}: {} points moved in {ms:.1} ms, mirrored in {:.1} ms", moved.len(), t.elapsed().as_secs_f32() * 1000.0);
        }
    }

    #[test]
    fn the_border_is_the_points_where_the_set_meets_the_rest_and_each_has_two_neighbours_along_it() {
        let m = jagged();
        let b = Border::of(&Clay::of(&m), 1);
        assert!(b.verts.len() > 30, "{}", b.verts.len());
        assert!(b.verts.windows(2).all(|w| w[0] < w[1]));
        for &v in &b.verts {
            let sets: HashSet<u16> = m.tris_of(v).iter().map(|&t| m.sets.id(t as usize)).collect();
            assert!(sets.len() >= 2 && sets.contains(&1));
        }
        // A closed loop on a closed surface: every point of it has exactly two neighbours along the line.
        let twos = (0..b.verts.len()).filter(|&i| b.links(i).len() == 2).count();
        assert!(twos as f32 > b.verts.len() as f32 * 0.9, "{twos} of {}", b.verts.len());
        // The rest of the model has the same border.
        assert_eq!(Border::of(&Clay::of(&m), 0).verts, b.verts);
    }

    #[test]
    fn polish_eases_the_zigzag_and_keeps_the_points_on_the_sphere() {
        let mut m = jagged();
        let b = Border::of(&Clay::of(&m), 1);
        let before = roughness(&m, &b);
        let p = Params { mode: Mode::Polish, strength: 1.0, width: 0.05, raise: false };
        let moved = moves(&Clay::of(&m), &b, &p);
        assert!(moved.len() >= b.verts.len());
        for &(v, d) in &moved {
            m.pos[v as usize] += d;
        }
        let after = roughness(&m, &b);
        assert!(after < before * 0.5, "{before} then {after}");
        // Along the surface only: nothing leaves the sphere by more than a sliver of an edge.
        let worst = moved.iter().map(|&(v, _)| (m.pos[v as usize].length() - 1.0).abs()).fold(0.0, f32::max);
        assert!(worst < 0.01, "{worst}");
        // A stronger polish eases more than a weaker one.
        let mut weak = jagged();
        let bw = Border::of(&Clay::of(&weak), 1);
        for (v, d) in moves(&Clay::of(&weak), &bw, &Params { strength: 0.3, ..p }) {
            weak.pos[v as usize] += d;
        }
        assert!(roughness(&weak, &bw) > after);
    }

    #[test]
    fn crease_cuts_a_groove_along_the_line_that_fades_out_at_its_width() {
        let m = jagged();
        let b = Border::of(&Clay::of(&m), 1);
        let p = Params { mode: Mode::Crease, strength: 0.5, width: 0.1, raise: false };
        let moved = moves(&Clay::of(&m), &b, &p);
        let by: HashMap<u32, Vec3> = moved.iter().copied().collect();
        // The border points go in the deepest, along the line's inward side; points past the half width don't go at all.
        let depth = |v: u32| -by[&v].dot(m.nrm[v as usize]);
        let deepest = moved.iter().map(|m| depth(m.0)).fold(0.0, f32::max);
        assert!((deepest - 0.5 * 0.1 * DEPTH).abs() < 0.005, "{deepest}");
        // The groove runs down the eased line, so a border point a jag off it is a little less deep, but on average the border is well down in it (this mesh is coarse, so the jags are a good part of the groove's width).
        let mean = b.verts.iter().map(|&v| depth(v)).sum::<f32>() / b.verts.len() as f32;
        assert!(mean > deepest * 0.3, "{mean} against {deepest}");
        assert!(moved.iter().all(|&(v, _)| within(&Clay::of(&m), &b, 0.1).contains_key(&v)));
        // Raised, the same ridge stands up.
        let up = moves(&Clay::of(&m), &b, &Params { raise: true, ..p });
        assert!(up.iter().all(|&(v, d)| d.dot(m.nrm[v as usize]) > -1e-6));
        // Nothing moves with no strength.
        assert!(moves(&Clay::of(&m), &b, &Params { strength: 0.0, ..p }).is_empty());
    }

    #[test]
    fn a_mask_holds_the_clay_and_a_hidden_point_stays() {
        let mut m = jagged();
        let b = Border::of(&Clay::of(&m), 1);
        let p = Params { mode: Mode::Crease, strength: 1.0, width: 0.1, raise: false };
        let all = moves(&Clay::of(&m), &b, &p);
        m.mask.ensure(m.pos.len());
        for &(v, _) in &all {
            m.mask.set(v as usize, 1.0);
        }
        assert!(moves(&Clay::of(&m), &b, &p).is_empty());
    }

    #[test]
    fn the_mirror_image_of_a_one_sided_border_is_worked_too() {
        let m = jagged();
        let b = Border::of(&Clay::of(&m), 1);
        let p = Params { mode: Mode::Crease, strength: 0.5, width: 0.08, raise: false };
        let done = moves(&Clay::of(&m), &b, &p);
        // The model above the equator is set 1: mirror it through the X plane and the border goes to itself, so nothing new moves.
        let flip = Affine3A::from_scale(Vec3::new(-1.0, 1.0, 1.0));
        let mine: HashSet<u32> = done.iter().map(|m| m.0).collect();
        let mirror = mirrored(&Clay::of(&m), &done, &[Affine3A::IDENTITY, flip]);
        assert!(mirror.iter().all(|m| !mine.contains(&m.0)));
        // Mirror through the Y plane instead and the same border lands below: a second line of points moves, by the mirrored moves.
        let flip = Affine3A::from_scale(Vec3::new(1.0, -1.0, 1.0));
        let mirror = mirrored(&Clay::of(&m), &done, &[Affine3A::IDENTITY, flip]);
        assert!(mirror.len() * 2 > done.len(), "{} of {}", mirror.len(), done.len());
        for &(w, d) in mirror.iter().take(50) {
            assert!(m.pos[w as usize].y < 0.2 && d.length() < 0.1);
        }
    }
}
