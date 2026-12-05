//! A tree of boxes over a model's triangles, for asking "what does this ray hit", "what is nearest this point" and "which triangles
//! lie in this box" without looking at every triangle. Built on a worker from the points and triangles as they stand (a copy of the
//! positions is not needed: it borrows them), never in the sculpting loop.
//!
//! Each node holds its box and either two children (the left is the next node, the right is named) or a few triangles. The split is at
//! the middle of the longest side of the box of the triangles' centres, so a tree of five million triangles builds in a second or two
//! across the cores, and the same tree answers all three questions.

use glam::Vec3;
use rayon::prelude::*;

/// Most triangles in a leaf.
const LEAF: usize = 4;
/// Below this many triangles a subtree is built on the thread that holds it.
const SPLIT_ACROSS: usize = 32_768;

#[derive(Clone, Copy)]
struct Node {
    lo: Vec3,
    hi: Vec3,
    /// A leaf: the first of its triangles in `order`. A branch: the right child (the left is the node after this one).
    at: u32,
    /// A leaf: how many triangles. A branch: 0.
    count: u32,
}

pub struct Bvh<'a> {
    pos: &'a [Vec3],
    tris: &'a [[u32; 3]],
    nodes: Vec<Node>,
    order: Vec<u32>,
}

/// What a ray hit.
#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub t: f32,
    pub tri: u32,
}

/// What a nearest-point question found.
#[derive(Clone, Copy, Debug)]
pub struct Near {
    pub dist2: f32,
    pub tri: u32,
    pub point: Vec3,
}

impl<'a> Bvh<'a> {
    /// A tree over the triangles that are not blank (the empty slots dynamic topology leaves). `pos` and `tris` are borrowed for the life of the tree.
    pub fn build(pos: &'a [Vec3], tris: &'a [[u32; 3]]) -> Bvh<'a> {
        let live: Vec<u32> = (0..tris.len() as u32).into_par_iter().filter(|&t| !crate::mesh::is_blank(tris[t as usize])).collect();
        let boxes: Vec<(Vec3, Vec3)> = tris
            .par_iter()
            .map(|t| {
                let [a, b, c] = t.map(|v| pos.get(v as usize).copied().unwrap_or(Vec3::ZERO));
                (a.min(b).min(c), a.max(b).max(c))
            })
            .collect();
        let mut order = live;
        let n = order.len();
        let nodes = if n == 0 { Vec::new() } else { build_range(&mut order, &boxes) };
        Bvh { pos, tris, nodes, order }
    }

    /// The box round everything in the tree.
    pub fn bounds(&self) -> (Vec3, Vec3) {
        self.nodes.first().map_or((Vec3::ZERO, Vec3::ZERO), |n| (n.lo, n.hi))
    }

    fn corners(&self, t: u32) -> [Vec3; 3] {
        self.tris[t as usize].map(|v| self.pos[v as usize])
    }

    /// The nearest triangle the ray crosses between 0 and `far`, skipping any `skip` says no to. Both faces count.
    pub fn ray(&self, origin: Vec3, dir: Vec3, far: f32, skip: impl Fn(u32) -> bool) -> Option<Hit> {
        if self.nodes.is_empty() {
            return None;
        }
        let inv = Vec3::new(1.0 / nonzero(dir.x), 1.0 / nonzero(dir.y), 1.0 / nonzero(dir.z));
        let mut best = far;
        let mut found: Option<Hit> = None;
        let mut stack = [0u32; 128];
        let mut top = 1;
        while top > 0 {
            top -= 1;
            let i = stack[top] as usize;
            let n = &self.nodes[i];
            match entry(n.lo, n.hi, origin, inv, best) {
                None => continue,
                Some(_) => {}
            }
            if n.count > 0 {
                for &t in &self.order[n.at as usize..(n.at + n.count) as usize] {
                    if skip(t) {
                        continue;
                    }
                    let [a, b, c] = self.corners(t);
                    if let Some(h) = moller(origin, dir, a, b, c)
                        && h < best
                    {
                        best = h;
                        found = Some(Hit { t: h, tri: t });
                    }
                }
            } else if top + 2 <= stack.len() {
                // The nearer child last, so it is looked at first.
                let (l, r) = (i + 1, n.at as usize);
                let (el, er) = (entry(self.nodes[l].lo, self.nodes[l].hi, origin, inv, best), entry(self.nodes[r].lo, self.nodes[r].hi, origin, inv, best));
                match (el, er) {
                    (Some(a), Some(b)) => {
                        let (first, second) = if a <= b { (l, r) } else { (r, l) };
                        stack[top] = second as u32;
                        stack[top + 1] = first as u32;
                        top += 2;
                    }
                    (Some(_), None) => {
                        stack[top] = l as u32;
                        top += 1;
                    }
                    (None, Some(_)) => {
                        stack[top] = r as u32;
                        top += 1;
                    }
                    (None, None) => {}
                }
            }
        }
        found
    }

    /// The nearest point of the surface within `reach` of `p`, skipping any triangle `skip` says no to.
    pub fn nearest(&self, p: Vec3, reach: f32, skip: impl Fn(u32) -> bool) -> Option<Near> {
        if self.nodes.is_empty() {
            return None;
        }
        let mut best = reach * reach;
        let mut found: Option<Near> = None;
        let mut stack = [0u32; 128];
        let mut top = 1;
        while top > 0 {
            top -= 1;
            let i = stack[top] as usize;
            let n = &self.nodes[i];
            if box_dist2(n.lo, n.hi, p) > best {
                continue;
            }
            if n.count > 0 {
                for &t in &self.order[n.at as usize..(n.at + n.count) as usize] {
                    if skip(t) {
                        continue;
                    }
                    let [a, b, c] = self.corners(t);
                    let (q, _, d2, _) = crate::remesh::closest(p, a, b, c);
                    if d2 <= best {
                        best = d2;
                        found = Some(Near { dist2: d2, tri: t, point: q });
                    }
                }
            } else if top + 2 <= stack.len() {
                let (l, r) = (i + 1, n.at as usize);
                let (dl, dr) = (box_dist2(self.nodes[l].lo, self.nodes[l].hi, p), box_dist2(self.nodes[r].lo, self.nodes[r].hi, p));
                let (first, second) = if dl <= dr { (l, r) } else { (r, l) };
                stack[top] = second as u32;
                stack[top + 1] = first as u32;
                top += 2;
            }
        }
        found
    }

    /// Calls `f` with every triangle whose box meets the box `lo`..`hi`.
    pub fn overlapping(&self, lo: Vec3, hi: Vec3, mut f: impl FnMut(u32)) {
        if self.nodes.is_empty() {
            return;
        }
        let mut stack = [0u32; 128];
        let mut top = 1;
        while top > 0 {
            top -= 1;
            let i = stack[top] as usize;
            let n = &self.nodes[i];
            if n.lo.cmpgt(hi).any() || n.hi.cmplt(lo).any() {
                continue;
            }
            if n.count > 0 {
                for &t in &self.order[n.at as usize..(n.at + n.count) as usize] {
                    let [a, b, c] = self.corners(t);
                    let (tl, th) = (a.min(b).min(c), a.max(b).max(c));
                    if !(tl.cmpgt(hi).any() || th.cmplt(lo).any()) {
                        f(t);
                    }
                }
            } else if top + 2 <= stack.len() {
                stack[top] = n.at;
                stack[top + 1] = i as u32 + 1;
                top += 2;
            }
        }
    }
}

fn nonzero(x: f32) -> f32 {
    if x.abs() < 1e-30 { 1e-30_f32.copysign(x) } else { x }
}

/// Where the ray enters the box (0 if it starts inside), or `None` if it misses or the box is further than `far`.
#[inline]
fn entry(lo: Vec3, hi: Vec3, origin: Vec3, inv: Vec3, far: f32) -> Option<f32> {
    let t1 = (lo - origin) * inv;
    let t2 = (hi - origin) * inv;
    let (tn, tf) = (t1.min(t2), t1.max(t2));
    let near = tn.max_element().max(0.0);
    let out = tf.min_element().min(far);
    (near <= out).then_some(near)
}

#[inline]
fn box_dist2(lo: Vec3, hi: Vec3, p: Vec3) -> f32 {
    let d = (lo - p).max(p - hi).max(Vec3::ZERO);
    d.length_squared()
}

/// Where the ray meets the triangle, as how far along it (Moller and Trumbore), if it does ahead of the origin.
#[inline]
pub fn moller(origin: Vec3, dir: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let e1 = b - a;
    let e2 = c - a;
    let p = dir.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-14 {
        return None;
    }
    let inv = 1.0 / det;
    let s = origin - a;
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = dir.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv;
    (t > 0.0).then_some(t)
}

/// Builds the nodes of `ids` (root first, children after, the right child named by its place in this list).
fn build_range(ids: &mut [u32], boxes: &[(Vec3, Vec3)]) -> Vec<Node> {
    let n = ids.len();
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    let (mut clo, mut chi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for &i in ids.iter() {
        let b = boxes[i as usize];
        lo = lo.min(b.0);
        hi = hi.max(b.1);
        let c = (b.0 + b.1) * 0.5;
        clo = clo.min(c);
        chi = chi.max(c);
    }
    if n <= LEAF {
        return vec![Node { lo, hi, at: 0, count: n as u32 }];
    }
    let side = chi - clo;
    let axis = if side.x >= side.y && side.x >= side.z { 0 } else if side.y >= side.z { 1 } else { 2 };
    let mid = n / 2;
    ids.select_nth_unstable_by(mid, |&a, &b| {
        let (ba, bb) = (boxes[a as usize], boxes[b as usize]);
        (ba.0[axis] + ba.1[axis]).total_cmp(&(bb.0[axis] + bb.1[axis]))
    });
    let (left, right) = ids.split_at_mut(mid);
    let (l, r) = if n >= SPLIT_ACROSS { rayon::join(|| build_range(left, boxes), || build_range(right, boxes)) } else { (build_range(left, boxes), build_range(right, boxes)) };
    // This node, then the left's, then the right's: every number inside a subtree is shifted by where the subtree now starts, and a leaf's
    // triangles by where its ids start in `order` (the left's ids are the first `mid`).
    let mut nodes = Vec::with_capacity(1 + l.len() + r.len());
    nodes.push(Node { lo, hi, at: 1 + l.len() as u32, count: 0 });
    let shift = |nodes: &mut Vec<Node>, sub: Vec<Node>, node_by: u32, ids_by: u32| {
        for mut s in sub {
            if s.count > 0 {
                s.at += ids_by;
            } else {
                s.at += node_by;
            }
            nodes.push(s);
        }
    };
    shift(&mut nodes, l, 1, 0);
    let right_at = nodes.len() as u32;
    shift(&mut nodes, r, right_at, mid as u32);
    nodes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cube from (0,0,0) to (2,2,2), outward facing.
    fn cube() -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let pos: Vec<Vec3> = (0..8).map(|i| Vec3::new((i & 1) as f32 * 2.0, (i >> 1 & 1) as f32 * 2.0, (i >> 2 & 1) as f32 * 2.0)).collect();
        let quads = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        let mut tris = Vec::new();
        for q in quads {
            tris.push([q[0], q[1], q[2]]);
            tris.push([q[0], q[2], q[3]]);
        }
        (pos, tris)
    }

    /// A lumpy sphere of about `n` triangles, deterministic.
    pub fn blob(level: u32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let m = crate::mesh::SculptMesh::icosphere(level, 10.0);
        let pos: Vec<Vec3> = m.pos.iter().enumerate().map(|(i, p)| *p * (1.0 + 0.05 * ((i as f32) * 0.37).sin())).collect();
        (pos, m.tris.to_vec())
    }

    #[test]
    fn a_ray_finds_the_near_wall_and_the_far_one_when_the_near_is_skipped() {
        let (pos, tris) = cube();
        let b = Bvh::build(&pos, &tris);
        let h = b.ray(Vec3::new(1.0, 1.0, -5.0), Vec3::Z, f32::MAX, |_| false).unwrap();
        assert!((h.t - 5.0).abs() < 1e-5);
        // From the inside the far wall is hit, 1 away.
        let h = b.ray(Vec3::new(1.0, 0.9, 1.0), Vec3::Y, f32::MAX, |_| false).unwrap();
        assert!((h.t - 1.1).abs() < 1e-5);
        assert!(b.ray(Vec3::new(9.0, 9.0, 9.0), Vec3::X, f32::MAX, |_| false).is_none());
    }

    #[test]
    fn the_tree_agrees_with_looking_at_every_triangle() {
        let (pos, tris) = blob(3);
        let b = Bvh::build(&pos, &tris);
        for k in 0..60 {
            let a = k as f32 * 0.7;
            let origin = Vec3::new(a.cos() * 30.0, (a * 1.3).sin() * 20.0, a.sin() * 30.0);
            let dir = (Vec3::new(0.3 * a.sin(), 0.2, 0.1 * a.cos()) - origin).normalize();
            let brute = tris.iter().enumerate().filter_map(|(i, t)| moller(origin, dir, pos[t[0] as usize], pos[t[1] as usize], pos[t[2] as usize]).map(|h| (h, i))).min_by(|a, c| a.0.total_cmp(&c.0));
            let fast = b.ray(origin, dir, f32::MAX, |_| false);
            assert_eq!(brute.map(|x| x.0), fast.map(|h| h.t), "ray {k}");
            // The nearest point agrees too.
            let q = origin * 0.5;
            let bn = tris.iter().map(|t| crate::remesh::closest(q, pos[t[0] as usize], pos[t[1] as usize], pos[t[2] as usize]).2).fold(f32::MAX, f32::min);
            let fn_ = b.nearest(q, 1e6, |_| false).unwrap();
            assert!((bn - fn_.dist2).abs() < 1e-3, "{bn} {}", fn_.dist2);
        }
    }

    #[test]
    fn the_box_question_lists_every_triangle_that_meets_it_and_no_other() {
        let (pos, tris) = blob(2);
        let b = Bvh::build(&pos, &tris);
        let (lo, hi) = (Vec3::new(-2.0, 5.0, -3.0), Vec3::new(4.0, 12.0, 3.0));
        let mut got = Vec::new();
        b.overlapping(lo, hi, |t| got.push(t));
        got.sort_unstable();
        let want: Vec<u32> = (0..tris.len() as u32)
            .filter(|&t| {
                let c = tris[t as usize].map(|v| pos[v as usize]);
                let (tl, th) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
                !(tl.cmpgt(hi).any() || th.cmplt(lo).any())
            })
            .collect();
        assert_eq!(got, want);
        assert!(!want.is_empty());
    }
}

#[cfg(test)]
pub use tests::blob;
