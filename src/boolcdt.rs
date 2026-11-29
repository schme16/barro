//! One triangle split along the lines another model's surface cuts through it, for the booleans (`boolean.rs`).
//!
//! The triangle's corners, the points the other surface makes on its three sides (in order along each), the points it makes inside,
//! and the segments between them come in on a whole-number grid, flattened to the triangle's own plane. Out comes a triangulation of the
//! triangle that has every one of those segments as an edge: the points go in first (a side's points by cutting the side in two, an inside
//! point by splitting the triangle that holds it), then each segment that isn't an edge yet is made one by turning the edges it crosses
//! (Sloan's way), and last every edge that is free to turn is turned until no corner is inside the circle through a neighbour's three, which
//! is what keeps the pieces from coming out as slivers. Every test is on whole numbers, so none of it is a matter of rounding.
//!
//! A side's points are cut out of a straight line by rounding, so on the grid they are a whisker off it: a test among three points of the
//! same side says "in a line" without measuring, which keeps a turn from ever joining two points of one side across a triangle that
//! would have no area.
//!
//! Alongside the triangles come the regions the segments divide the triangle into (the triangles that join across an edge that isn't a
//! segment), and which region each piece of the three sides borders, so the regions of neighbouring triangles can be joined up.

use std::collections::HashSet;

pub type P2 = [i64; 2];

/// What a triangle is split by.
pub struct Spec {
    /// Corners first (three, anticlockwise), then the points on the sides, then the points inside.
    pub pts: Vec<P2>,
    /// For each point, the sides it is on: bit k for the side from corner k to corner k + 1 (a corner is on two).
    pub on: Vec<u8>,
    /// Each side as the points along it, from its first corner to its second, the corners included.
    pub rings: [Vec<u32>; 3],
    /// Segments between points, by number.
    pub segs: Vec<[u32; 2]>,
}

pub struct Split {
    /// Anticlockwise, by point number.
    pub tris: Vec<[u32; 3]>,
    /// Whether the triangle has a segment for an edge.
    pub seam: Vec<bool>,
    pub region: Vec<u32>,
    pub regions: u32,
    /// Each piece of a side, as (side, which piece along it, the region it borders).
    pub boundary: Vec<(u8, u16, u32)>,
}

struct T {
    v: [u32; 3],
    /// The triangle across the edge opposite each corner, or -1.
    n: [i32; 3],
}

struct Cdt<'a> {
    spec: &'a Spec,
    t: Vec<T>,
    fixed: HashSet<(u32, u32)>,
}

fn key(a: u32, b: u32) -> (u32, u32) {
    (a.min(b), a.max(b))
}

impl<'a> Cdt<'a> {
    fn orient(&self, a: u32, b: u32, c: u32) -> i32 {
        let s = &self.spec.on;
        if s[a as usize] & s[b as usize] & s[c as usize] != 0 {
            return 0;
        }
        let (pa, pb, pc) = (self.spec.pts[a as usize], self.spec.pts[b as usize], self.spec.pts[c as usize]);
        let d = (pb[0] - pa[0]) as i128 * (pc[1] - pa[1]) as i128 - (pb[1] - pa[1]) as i128 * (pc[0] - pa[0]) as i128;
        d.signum() as i32
    }

    /// Positive when `d` is inside the circle through `a`, `b` and `c` (anticlockwise).
    fn incircle(&self, a: u32, b: u32, c: u32, d: u32) -> i32 {
        let p = |i: u32| self.spec.pts[i as usize];
        let (pa, pb, pc, pd) = (p(a), p(b), p(c), p(d));
        let f = |q: P2| ((q[0] - pd[0]) as i128, (q[1] - pd[1]) as i128);
        let (ax, ay) = f(pa);
        let (bx, by) = f(pb);
        let (cx, cy) = f(pc);
        let (al, bl, cl) = (ax * ax + ay * ay, bx * bx + by * by, cx * cx + cy * cy);
        let det = ax * (by * cl - bl * cy) - ay * (bx * cl - bl * cx) + al * (bx * cy - by * cx);
        det.signum() as i32
    }

    fn slot(&self, t: usize, a: u32, b: u32) -> Option<usize> {
        // The corner opposite the edge a to b, where the triangle goes a then b.
        let v = self.t[t].v;
        (0..3).find(|&i| v[(i + 1) % 3] == a && v[(i + 2) % 3] == b)
    }

    /// Tells the triangle across the edge (a, b), going that way in `t`, that its neighbour there is now `to`.
    fn relink(&mut self, across: i32, a: u32, b: u32, to: i32) {
        if across < 0 {
            return;
        }
        if let Some(s) = self.slot(across as usize, b, a) {
            self.t[across as usize].n[s] = to;
        }
    }

    /// Cuts the border edge a to b in two at point p.
    fn cut_border(&mut self, a: u32, b: u32, p: u32) -> Option<()> {
        let (t, i) = (0..self.t.len()).find_map(|t| self.slot(t, a, b).filter(|&i| self.t[t].n[i] < 0).map(|i| (t, i)))?;
        let (j, k) = ((i + 1) % 3, (i + 2) % 3);
        let (xi, xj, xk) = (self.t[t].v[i], self.t[t].v[j], self.t[t].v[k]);
        let (nj, nk) = (self.t[t].n[j], self.t[t].n[k]);
        let u = self.t.len() as i32;
        self.t[t] = T { v: [xi, xj, p], n: [-1, u, nk] };
        self.t.push(T { v: [xi, p, xk], n: [-1, nj, t as i32] });
        self.relink(nj, xk, xi, u);
        Some(())
    }

    /// Splits the triangle that holds the point in three.
    fn insert(&mut self, p: u32) -> Option<()> {
        // The triangle the point is most inside of (a point a whisker out of its triangle goes to the one it is nearest).
        let mut best = (i32::MIN, 0usize);
        for t in 0..self.t.len() {
            let v = self.t[t].v;
            let worst = (0..3).map(|i| self.orient(v[i], v[(i + 1) % 3], p)).min().unwrap_or(-1);
            if worst > best.0 {
                best = (worst, t);
            }
        }
        let t = best.1;
        // A point exactly on an edge two triangles share cuts that edge, and the four pieces have area.
        if best.0 == 0 {
            let v = self.t[t].v;
            if let Some(s) = (0..3).map(|k| (k + 2) % 3).find(|&s| self.orient(v[(s + 1) % 3], v[(s + 2) % 3], p) == 0 && self.t[t].n[s] >= 0) {
                return self.cut_edge(t, s, p);
            }
        }
        let [x0, x1, x2] = self.t[t].v;
        let n = self.t[t].n;
        let (b, c) = (self.t.len() as i32, self.t.len() as i32 + 1);
        self.t[t] = T { v: [x0, x1, p], n: [b, c, n[2]] };
        self.t.push(T { v: [x1, x2, p], n: [c, t as i32, n[0]] });
        self.t.push(T { v: [x2, x0, p], n: [t as i32, b, n[1]] });
        self.relink(n[0], x1, x2, b);
        self.relink(n[1], x2, x0, c);
        Some(())
    }

    /// Cuts the edge opposite corner `s` of `t`, which another triangle shares, in two at `p`.
    fn cut_edge(&mut self, t: usize, s: usize, p: u32) -> Option<()> {
        let (j, k) = ((s + 1) % 3, (s + 2) % 3);
        let (xs, a, b) = (self.t[t].v[s], self.t[t].v[j], self.t[t].v[k]);
        let u = self.t[t].n[s] as usize;
        let m = self.slot(u, b, a)?;
        let y = self.t[u].v[m];
        let (t_a, t_b) = (self.t[t].n[k], self.t[t].n[j]);
        // u is [y, b, a] from m on: the edge (y, b) is opposite a, and (a, y) opposite b.
        let (u_yb, u_ay) = (self.t[u].n[(m + 2) % 3], self.t[u].n[(m + 1) % 3]);
        let (t2, u2) = (self.t.len() as i32, self.t.len() as i32 + 1);
        let (ti, ui) = (t as i32, u as i32);
        self.t[t] = T { v: [xs, a, p], n: [u2, t2, t_a] };
        self.t.push(T { v: [xs, p, b], n: [ui, t_b, ti] });
        self.t[u] = T { v: [y, b, p], n: [t2, u2, u_yb] };
        self.t.push(T { v: [y, p, a], n: [ti, u_ay, ui] });
        self.relink(t_b, b, xs, t2);
        self.relink(u_ay, a, y, u2);
        Some(())
    }

    /// Whether the edge opposite corner `i` of `t` can be turned, and the four points of the pair: (x_i, x_j, y, x_k) round the quad.
    fn quad(&self, t: usize, i: usize) -> Option<(usize, u32, u32, u32, u32)> {
        let u = self.t[t].n[i];
        if u < 0 {
            return None;
        }
        let u = u as usize;
        let (j, k) = ((i + 1) % 3, (i + 2) % 3);
        let (xi, xj, xk) = (self.t[t].v[i], self.t[t].v[j], self.t[t].v[k]);
        let m = self.slot(u, xk, xj)?;
        let y = self.t[u].v[m];
        // Strictly convex: both ends of the new edge are on opposite sides of the old one, and the old ends of the new one.
        let convex = self.orient(xi, xj, y) > 0 && self.orient(xi, y, xk) > 0;
        convex.then_some((u, xi, xj, y, xk))
    }

    fn turn(&mut self, t: usize, i: usize) -> Option<()> {
        let (u, xi, xj, y, xk) = self.quad(t, i)?;
        let (j, k) = ((i + 1) % 3, (i + 2) % 3);
        let m = self.slot(u, xk, xj)?;
        let (nt_j, nt_k) = (self.t[t].n[j], self.t[t].n[k]);
        let (nu_a, nu_b) = (self.t[u].n[(m + 1) % 3], self.t[u].n[(m + 2) % 3]);
        // T = [xi, xj, y] stays in t's place; U = [xi, y, xk] in u's.
        self.t[t] = T { v: [xi, xj, y], n: [nu_a, u as i32, nt_k] };
        self.t[u] = T { v: [xi, y, xk], n: [nu_b, nt_j, t as i32] };
        self.relink(nt_j, xk, xi, u as i32);
        self.relink(nu_a, xj, y, t as i32);
        Some(())
    }

    fn edge_between(&self, a: u32, b: u32) -> bool {
        (0..self.t.len()).any(|t| self.slot(t, a, b).is_some() || self.slot(t, b, a).is_some())
    }

    /// The edges (as point pairs, the first to the right of p to q and the second to the left) a segment from p to q passes through.
    fn crossed(&self, p: u32, q: u32) -> Option<Vec<(u32, u32)>> {
        // The triangle at p that the segment leaves through.
        let mut cur = None;
        for t in 0..self.t.len() {
            let v = self.t[t].v;
            let Some(i) = (0..3).find(|&i| v[i] == p) else { continue };
            let (b, c) = (v[(i + 1) % 3], v[(i + 2) % 3]);
            if self.orient(p, b, q) > 0 && self.orient(p, q, c) > 0 {
                cur = Some((t, (b, c)));
                break;
            }
        }
        let (mut t, (mut r, mut l)) = cur?;
        let mut out = Vec::new();
        for _ in 0..self.t.len() + 8 {
            // r is on the right of p to q and l on the left; the edge between them is the next one crossed.
            out.push((r, l));
            let s = self.slot(t, r, l).or_else(|| self.slot(t, l, r))?;
            let u = self.t[t].n[s];
            if u < 0 {
                return None;
            }
            let u = u as usize;
            let y = *self.t[u].v.iter().find(|&&x| x != r && x != l)?;
            if y == q {
                return Some(out);
            }
            match self.orient(p, q, y) {
                0 => return None,
                s if s > 0 => l = y,
                _ => r = y,
            }
            t = u;
        }
        None
    }

    /// Makes the segment p to q an edge.
    fn force(&mut self, p: u32, q: u32) -> Option<()> {
        if self.edge_between(p, q) {
            self.fixed.insert(key(p, q));
            return Some(());
        }
        let mut queue: Vec<(u32, u32)> = self.crossed(p, q)?;
        let mut guard = queue.len() * 40 + 200;
        let mut at = 0;
        while at < queue.len() {
            guard = guard.checked_sub(1)?;
            let (a, b) = queue[at];
            at += 1;
            // Find the pair and turn it, when it can be.
            let found = (0..self.t.len()).find_map(|t| self.slot(t, a, b).or_else(|| self.slot(t, b, a)).map(|i| (t, i)));
            let Some((t, i)) = found else { continue };
            match self.quad(t, i) {
                Some((_, xi, _, y, _)) => {
                    self.turn(t, i)?;
                    // The new edge, if it still crosses the segment, is waited on again.
                    let (s1, s2) = (self.orient(p, q, xi), self.orient(p, q, y));
                    if s1 * s2 < 0 && xi != p && xi != q && y != p && y != q && self.orient(xi, y, p) * self.orient(xi, y, q) < 0 {
                        queue.push((xi, y));
                    }
                }
                None => queue.push((a, b)),
            }
        }
        if !self.edge_between(p, q) {
            return None;
        }
        self.fixed.insert(key(p, q));
        Some(())
    }

    /// Turns every free edge whose neighbour's corner is inside the circle through the three on this side, till none is.
    fn tidy(&mut self) {
        for _ in 0..8 {
            let mut changed = false;
            for t in 0..self.t.len() {
                for i in 0..3 {
                    let Some((u, xi, xj, y, xk)) = self.quad(t, i) else { continue };
                    if u < t || self.fixed.contains(&key(xj, xk)) {
                        continue;
                    }
                    if self.incircle(xi, xj, xk, y) > 0 && self.turn(t, i).is_some() {
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }
}

/// Splits the triangle, or gives up (`None`) when the segments are crossed or double back, which a pair of surfaces in general position never does.
pub fn split(spec: &Spec) -> Option<Split> {
    let mut c = Cdt { spec, t: vec![T { v: [0, 1, 2], n: [-1, -1, -1] }], fixed: HashSet::new() };
    // The points on each side, by cutting the side that is left.
    for k in 0..3 {
        let ring = &spec.rings[k];
        for w in 1..ring.len().saturating_sub(1) {
            c.cut_border(ring[w - 1], ring[ring.len() - 1], ring[w])?;
        }
    }
    let inner_from = spec.on.iter().rposition(|&o| o != 0).map_or(3, |i| i + 1);
    for p in inner_from..spec.pts.len() {
        c.insert(p as u32)?;
    }
    for s in &spec.segs {
        c.force(s[0], s[1])?;
    }
    c.tidy();
    // Regions: the triangles that join across an edge that isn't a segment.
    let n = c.t.len();
    let mut region = vec![u32::MAX; n];
    let mut regions = 0u32;
    for s in 0..n {
        if region[s] != u32::MAX {
            continue;
        }
        let mut stack = vec![s];
        region[s] = regions;
        while let Some(t) = stack.pop() {
            for i in 0..3 {
                let u = c.t[t].n[i];
                if u < 0 || region[u as usize] != u32::MAX {
                    continue;
                }
                let v = c.t[t].v;
                if c.fixed.contains(&key(v[(i + 1) % 3], v[(i + 2) % 3])) {
                    continue;
                }
                region[u as usize] = regions;
                stack.push(u as usize);
            }
        }
        regions += 1;
    }
    let mut pieces = std::collections::HashMap::new();
    for (k, ring) in spec.rings.iter().enumerate() {
        for i in 0..ring.len() - 1 {
            pieces.insert((ring[i], ring[i + 1]), (k as u8, i as u16));
        }
    }
    let mut boundary = Vec::new();
    for t in 0..n {
        for i in 0..3 {
            if c.t[t].n[i] < 0 {
                let v = c.t[t].v;
                let (k, at) = *pieces.get(&(v[(i + 1) % 3], v[(i + 2) % 3]))?;
                boundary.push((k, at, region[t]));
            }
        }
    }
    let seam = (0..n)
        .map(|t| {
            let v = c.t[t].v;
            (0..3).any(|i| c.fixed.contains(&key(v[i], v[(i + 1) % 3])))
        })
        .collect();
    Some(Split { tris: c.t.iter().map(|t| t.v).collect(), seam, region, regions, boundary })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area2(p: &[P2], t: [u32; 3]) -> i128 {
        let (a, b, c) = (p[t[0] as usize], p[t[1] as usize], p[t[2] as usize]);
        (b[0] - a[0]) as i128 * (c[1] - a[1]) as i128 - (b[1] - a[1]) as i128 * (c[0] - a[0]) as i128
    }

    /// A triangle with a point on each side and a segment between two of them.
    fn through() -> Spec {
        let pts = vec![[0, 0], [1000, 0], [0, 1000], [500, 0], [500, 500], [0, 500]];
        let on = vec![0b101, 0b011, 0b110, 0b001, 0b010, 0b100];
        Spec { pts, on, rings: [vec![0, 3, 1], vec![1, 4, 2], vec![2, 5, 0]], segs: vec![[3, 5]] }
    }

    #[test]
    fn a_segment_across_a_corner_makes_two_regions_and_every_piece_has_area() {
        let s = through();
        let out = split(&s).expect("splits");
        assert_eq!(out.regions, 2);
        assert!(out.tris.iter().all(|&t| area2(&s.pts, t) > 0), "every triangle is anticlockwise and has area");
        let total: i128 = out.tris.iter().map(|&t| area2(&s.pts, t)).sum();
        assert_eq!(total, 1000 * 1000);
        assert!(out.tris.iter().zip(&out.seam).any(|(_, &s)| s));
        // Six pieces of side in all, and the corner's region is the small one.
        assert_eq!(out.boundary.len(), 6);
    }

    #[test]
    fn a_loop_inside_a_triangle_leaves_a_region_inside_it() {
        // A small square ring of four points in the middle of a big triangle.
        let mut pts = vec![[0, 0], [10000, 0], [0, 10000]];
        pts.extend([[2000, 2000], [3000, 2000], [3000, 3000], [2000, 3000]]);
        let on = vec![0b101, 0b011, 0b110, 0, 0, 0, 0];
        let s = Spec { pts, on, rings: [vec![0, 1], vec![1, 2], vec![2, 0]], segs: vec![[3, 4], [4, 5], [5, 6], [6, 3]] };
        let out = split(&s).expect("splits");
        assert_eq!(out.regions, 2, "the outside and the inside of the ring");
        assert!(out.tris.iter().all(|&t| area2(&s.pts, t) > 0));
        let total: i128 = out.tris.iter().map(|&t| area2(&s.pts, t)).sum();
        assert_eq!(total, 10000 * 10000);
        let inside: i128 = out.tris.iter().zip(&out.region).filter(|(t, r)| t.iter().all(|&v| v >= 3) && **r == out.region[out.tris.iter().position(|q| q.iter().all(|&v| v >= 3)).unwrap()]).map(|(&t, _)| area2(&s.pts, t)).sum();
        assert_eq!(inside, 1000 * 1000 * 2);
    }

    #[test]
    fn a_long_zigzag_of_segments_through_many_points_is_kept() {
        let mut pts = vec![[0, 0], [100000, 0], [0, 100000], [50000, 0], [0, 50000]];
        let mut segs = Vec::new();
        let mut last = 3u32;
        for k in 0..20 {
            let x = 10000 + (k % 5) * 1500;
            let y = 3000 + k * 2000;
            pts.push([x, y]);
            segs.push([last, pts.len() as u32 - 1]);
            last = pts.len() as u32 - 1;
        }
        segs.push([last, 4]);
        let mut on = vec![0b101, 0b011, 0b110, 0b001, 0b100];
        on.resize(pts.len(), 0);
        let s = Spec { pts, on, rings: [vec![0, 3, 1], vec![1, 2], vec![2, 4, 0]], segs: segs.clone() };
        let out = split(&s).expect("splits");
        assert_eq!(out.regions, 2);
        assert!(out.tris.iter().all(|&t| area2(&s.pts, t) > 0));
        let edges: HashSet<(u32, u32)> = out.tris.iter().flat_map(|t| (0..3).map(move |i| key(t[i], t[(i + 1) % 3]))).collect();
        for sg in &segs {
            assert!(edges.contains(&key(sg[0], sg[1])), "{sg:?} is an edge");
        }
    }
}
