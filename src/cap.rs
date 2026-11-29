//! Capping a hole: a flat patch of even triangles over the ring of points a cut left open.
//!
//! The ring is laid flat on its own best-fit plane (the direction its area faces, through its middle), cut into triangles by
//! clipping ears, and the triangles are then made as even as they can be by flipping edges until no corner is inside the
//! circle through the three of a neighbour (the Delaunay rule, with the ring's own edges held where they are). That alone
//! gives a cap of the ring's points and nothing else. With an even density it also puts points inside it, in a pattern as
//! far apart as the ring's edges are long, and lets them settle between their neighbours, so the cap's triangles are as
//! big as those round it, which is what a remesh or dynamic topology starts from happily.
//!
//! The ring's points stay where they are; the new ones lie on the plane, so the cap is flat however the ring bends.

use std::collections::{HashMap, HashSet};

use glam::{DVec2, DVec3, Vec3};

use crate::cut::{Polygon, ear_clip};

/// The most points a cap makes inside itself.
const MAX_INNER: usize = 400_000;
/// How many points' worth of work (points times steps) the height solve may do, about a quarter of a second of it on an ordinary machine.
const WORK: usize = 8_000_000;

/// A quick hash for the edge tables (their keys are two small numbers, and a cap makes millions of lookups).
#[derive(Default, Clone, Copy)]
struct Quick(u64);

impl std::hash::Hasher for Quick {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ b as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }

    fn write_u32(&mut self, n: u32) {
        self.0 = (self.0.rotate_left(5) ^ n as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

type Edges = HashMap<(u32, u32), u32, std::hash::BuildHasherDefault<Quick>>;

pub struct Cap {
    /// The new points, numbered from the ring's length on.
    pub extra: Vec<Vec3>,
    /// Triangles over the ring's points (by place in the ring) and the new ones, wound so the cap closes the hole.
    pub tris: Vec<[u32; 3]>,
}

/// The ring's best-fit plane: its middle, and the unit directions along it and across it (so `across = along.0 x along.1`).
/// `None` when the ring has no area.
pub fn plane_of(ring: &[Vec3]) -> Option<(DVec3, DVec3, DVec3, DVec3)> {
    let pts: Vec<DVec3> = ring.iter().map(|p| p.as_dvec3()).collect();
    let n = pts.len();
    if n < 3 {
        return None;
    }
    let centre = pts.iter().copied().sum::<DVec3>() / n as f64;
    let mut normal = DVec3::ZERO;
    for i in 0..n {
        normal += (pts[i] - centre).cross(pts[(i + 1) % n] - centre);
    }
    let len = normal.length();
    if len < 1e-18 {
        return None;
    }
    let normal = normal / len;
    let axis = if normal.x.abs() < 0.9 { DVec3::X } else { DVec3::Y };
    let e1 = (axis - normal * axis.dot(normal)).normalize();
    let e2 = normal.cross(e1);
    Some((centre, e1, e2, normal))
}

/// Caps the ring (in the order its points were found: each edge goes the way the open surface's triangles have it, so the cap
/// goes the other), with `holes` left open in it (rings inside it that go the other way round). The triangles number the points
/// of the ring first, then each hole's in order, then the new ones. `even` fills the inside with points too, `spread` times
/// `edge` apart (the length of the edges round the hole in the model; the ring's own pieces are shorter, since they run across
/// triangles). `chords` are pairs of places (lower first) that the open surface already has an edge between (where it narrows to
/// one triangle's width): a cap edge on one of them would be a fourth face on it, so each is split at its middle.
pub fn cap(outer: &[Vec3], holes: &[&[Vec3]], even: bool, edge: f32, spread: f32, chords: &HashSet<(u32, u32)>) -> Option<Cap> {
    let (centre, e1, e2, normal) = plane_of(outer)?;
    // How far each of the ring's points stands off its best-fit plane: a ring that bends is capped by a surface that follows it.
    let off: Vec<f64> = outer.iter().chain(holes.iter().flat_map(|h| h.iter())).map(|p| (p.as_dvec3() - centre).dot(normal)).collect();
    let mut q: Vec<DVec2> = outer.iter().chain(holes.iter().flat_map(|h| h.iter())).map(|p| {
        let d = p.as_dvec3() - centre;
        DVec2::new(d.dot(e1), d.dot(e2))
    }).collect();
    let n = q.len();
    // Each ring's places in `q`.
    let mut spans: Vec<(usize, usize)> = vec![(0, outer.len())];
    let mut at = outer.len();
    for h in holes {
        spans.push((at, h.len()));
        at += h.len();
    }
    // A hole that touches its ring (or another hole) at a point of the model has that point on top of the other's: a point of the hole there
    // is drawn in a hair towards the hole's middle, so the join between them has a length and no triangle is made of the two alone. Only
    // the flat drawing moves; the triangles still number the ring's own points.
    // The ring's own points too: where it passes through one point twice (the fans there were pulled apart) the second is drawn in a hair.
    let mut taken: HashSet<(u64, u64)> = HashSet::new();
    let turn = (0..outer.len()).map(|i| q[i].perp_dot(q[(i + 1) % outer.len()])).sum::<f64>().signum();
    let size = (0..outer.len()).map(|i| q[i].distance(q[(i + 1) % outer.len()])).fold(0.0, f64::max);
    for i in 0..outer.len() {
        let (prev, next) = (q[(i + outer.len() - 1) % outer.len()], q[(i + 1) % outer.len()]);
        let mut k = 0;
        while taken.contains(&(q[i].x.to_bits(), q[i].y.to_bits())) && k < 8 {
            let (a, b) = ((prev - q[i]).normalize_or_zero(), (next - q[i]).normalize_or_zero());
            // Into the ring: along the middle of the corner if it turns the ring's way, back along it if it turns the other, along the side of a straight one.
            let mut d = a + b;
            let inwards = if a.perp_dot(b) * turn < 0.0 { 1.0 } else { -1.0 };
            d = if d.length_squared() < 1e-12 { DVec2::new(-b.y, b.x) * turn } else { d.normalize() * inwards };
            let step = d * size * 1e-4 * (k + 1) as f64;
            q[i] += step;
            k += 1;
        }
        taken.insert((q[i].x.to_bits(), q[i].y.to_bits()));
    }
    for &(start, len) in &spans[1..] {
        let middle = q[start..start + len].iter().fold(DVec2::ZERO, |a, p| a + *p) / len as f64;
        let size = q[start..start + len].iter().map(|p| p.distance(middle)).fold(0.0, f64::max);
        for i in start..start + len {
            let mut k = 0;
            while taken.contains(&(q[i].x.to_bits(), q[i].y.to_bits())) && k < 8 {
                let step = (middle - q[i]).normalize_or_zero() * size * 1e-4 * (k + 1) as f64;
                q[i] += step;
                k += 1;
            }
            taken.insert((q[i].x.to_bits(), q[i].y.to_bits()));
        }
    }
    let mut ring: Vec<usize> = (0..outer.len()).collect();
    // A hole is joined to the outside by a pair of edges to a point it can see; the right-hand ones first, so none is in the way.
    let mut order: Vec<usize> = (1..spans.len()).collect();
    let right = |s: (usize, usize)| (s.0..s.0 + s.1).map(|i| q[i].x).fold(f64::MIN, f64::max);
    order.sort_by(|&a, &b| right(spans[b]).total_cmp(&right(spans[a])));
    for h in order {
        let hole: Vec<usize> = (spans[h].0..spans[h].0 + spans[h].1).collect();
        bridge(&q, &mut ring, &hole);
    }
    let first = if ring.len() <= 24 { ear_clip(&q, &ring) } else { ear_clip_fast(&q, &ring) };
    if first.is_empty() {
        return None;
    }
    let mut mesh = Flat::new(first);
    mesh.legalise_all(&q);
    if even {
        let edges: f64 = spans.iter().map(|&(s, len)| (0..len).map(|i| q[s + i].distance(q[s + (i + 1) % len])).sum::<f64>()).sum::<f64>();
        let mean = edges / n as f64;
        let area: f64 = spans.iter().map(|&(s, len)| (0..len).map(|i| q[s + i].perp_dot(q[s + (i + 1) % len])).sum::<f64>()).sum::<f64>().abs() * 0.5;
        let mut h = (if edge > 0.0 { edge as f64 } else { mean } * spread as f64).max(1e-12);
        // So many points that it would hold the window up: coarser.
        while area / (h * h * 0.866) > MAX_INNER as f64 {
            h *= 1.5;
        }
        for p in lattice(&q, &spans, h) {
            mesh.insert(&mut q, p);
        }
        for _ in 0..4 {
            mesh.relax(&mut q, n);
        }
    }
    if !chords.is_empty() {
        let mut bad: Vec<(u32, u32)> = mesh.edge.keys().copied().filter(|&(a, b)| a < b && (b as usize) < n && chords.contains(&(a, b)) && mesh.edge.contains_key(&(b, a))).collect();
        bad.sort_unstable();
        for (a, b) in bad {
            mesh.split(&mut q, a, b);
        }
    }
    // The new points lie on the plane to start with; they're then let down or up to where the ring's own heights would hold a stretched skin
    // (each the mean of its neighbours, so no peak or dip the ring doesn't have: a minimal surface to a good enough degree for a cap).
    // BARRO_CAP_FLAT=1 keeps the new points on the plane, as caps were before they followed their ring (for a before and after capture).
    let rise = if std::env::var_os("BARRO_CAP_FLAT").is_some() { vec![0.0; q.len() - n] } else { lift(&mesh.tris, n, &off, q.len() - n) };
    let extra: Vec<Vec3> = q[n..].iter().enumerate().map(|(i, p)| (centre + e1 * p.x + e2 * p.y + normal * rise[i]).as_vec3()).collect();
    // The ring's edges run one way in the open surface, so the cap runs the other.
    let tris = mesh.tris.iter().map(|t| [t[0], t[2], t[1]]).collect();
    Some(Cap { extra, tris })
}

/// How far above the plane the `extra` new points (numbered from `n`, after the ring's) stand: each is the mean of its neighbours' heights,
/// the ring's points being held at `off`. Found by conjugate gradients on the neighbours' graph (uniform weights; the cap's triangles are
/// even), until it has settled or [`WORK`] is spent; a flat ring (every height alike) takes none of it.
fn lift(tris: &[[u32; 3]], n: usize, off: &[f64], extra: usize) -> Vec<f64> {
    let (lo, hi) = off.iter().fold((f64::MAX, f64::MIN), |(l, h), &x| (l.min(x), h.max(x)));
    let mean = off.iter().sum::<f64>() / off.len().max(1) as f64;
    if extra == 0 || hi - lo < 1e-9 {
        return vec![mean; extra];
    }
    let mut near: Vec<Vec<u32>> = vec![Vec::new(); extra];
    for t in tris {
        for k in 0..3 {
            let (a, b) = (t[k] as usize, t[(k + 1) % 3] as usize);
            if a >= n {
                near[a - n].push(b as u32);
            }
            if b >= n {
                near[b - n].push(a as u32);
            }
        }
    }
    for v in &mut near {
        v.sort_unstable();
        v.dedup();
    }
    // A x = b: x_i * (neighbours) - the other new points' heights = the ring's heights next to it.
    let rhs: Vec<f64> = near.iter().map(|v| v.iter().filter(|&&j| (j as usize) < n).map(|&j| off[j as usize]).sum()).collect();
    let apply = |x: &[f64], out: &mut [f64]| {
        for (i, v) in near.iter().enumerate() {
            out[i] = v.len() as f64 * x[i] - v.iter().filter(|&&j| j as usize >= n).map(|&j| x[j as usize - n]).sum::<f64>();
        }
    };
    let mut x = vec![mean; extra];
    let mut ax = vec![0.0; extra];
    apply(&x, &mut ax);
    let mut r: Vec<f64> = rhs.iter().zip(&ax).map(|(b, a)| b - a).collect();
    let mut d = r.clone();
    let mut rr: f64 = r.iter().map(|v| v * v).sum();
    let stop = rr * 1e-10 + 1e-30;
    let mut ad = vec![0.0; extra];
    // A cap on the work, not on the clock: a busy machine gets the same heights as a quiet one, only later. A step is about `extra` points' worth,
    // so this is the 4000 steps a small hole gets, and fewer for a hole so large they would take a quarter of a second or more.
    let steps = (WORK / extra.max(1)).clamp(16, 4000);
    for _ in 0..steps {
        if rr <= stop {
            break;
        }
        apply(&d, &mut ad);
        let dad: f64 = d.iter().zip(&ad).map(|(a, b)| a * b).sum();
        if dad <= 0.0 {
            break;
        }
        let alpha = rr / dad;
        for i in 0..extra {
            x[i] += alpha * d[i];
            r[i] -= alpha * ad[i];
        }
        let next: f64 = r.iter().map(|v| v * v).sum();
        let beta = next / rr;
        for i in 0..extra {
            d[i] = r[i] + beta * d[i];
        }
        rr = next;
    }
    // Held to what the ring itself spans, whatever the iteration left.
    x.iter().map(|v| v.clamp(lo, hi)).collect()
}

/// Joins `hole` (a ring going the other way round) into `ring` by two edges between the hole's right-most point and a point
/// of the ring that sees it, so what's left is one ring to clip (with those two points twice).
fn bridge(q: &[DVec2], ring: &mut Vec<usize>, hole: &[usize]) {
    if hole.len() < 3 {
        return;
    }
    let mi = (0..hole.len()).max_by(|&a, &b| q[hole[a]].x.total_cmp(&q[hole[b]].x)).unwrap();
    let m = q[hole[mi]];
    // The first edge of the ring that the ray from `m` to the right meets.
    let mut best: Option<(f64, usize)> = None;
    for i in 0..ring.len() {
        let (a, b) = (q[ring[i]], q[ring[(i + 1) % ring.len()]]);
        if (a.y > m.y) == (b.y > m.y) || a.y == b.y {
            continue;
        }
        let x = a.x + (m.y - a.y) * (b.x - a.x) / (b.y - a.y);
        if x >= m.x && best.is_none_or(|(bx, _)| x < bx) {
            best = Some((x, if a.x > b.x { i } else { (i + 1) % ring.len() }));
        }
    }
    // The ring's point nearest it if no edge is met; else the end of that edge, or a point in the way that points inwards.
    let mut at = match best {
        Some((_, p)) => p,
        None => (0..ring.len()).min_by(|&a, &b| q[ring[a]].distance_squared(m).total_cmp(&q[ring[b]].distance_squared(m))).unwrap(),
    };
    if let Some((x, _)) = best {
        let (p, hit) = (q[ring[at]], DVec2::new(x, m.y));
        let mut closest = f64::MAX;
        for (k, &v) in ring.iter().enumerate() {
            let c = q[v];
            if k == at || c == p || c.x < m.x {
                continue;
            }
            let side = |a: DVec2, b: DVec2, x: DVec2| (b - a).perp_dot(x - a);
            let flip = if side(m, hit, p) < 0.0 { -1.0 } else { 1.0 };
            if side(m, hit, c) * flip >= 0.0 && side(hit, p, c) * flip >= 0.0 && side(p, m, c) * flip >= 0.0 {
                let angle = (c.y - m.y).abs() / (c.x - m.x).max(1e-300);
                if angle < closest {
                    closest = angle;
                    at = k;
                }
            }
        }
    }
    let mut merged: Vec<usize> = ring[..=at].to_vec();
    for k in 0..=hole.len() {
        merged.push(hole[(mi + k) % hole.len()]);
    }
    merged.extend_from_slice(&ring[at..]);
    *ring = merged;
}

/// Which rings are holes of which. For each ring, the ring it's a hole of: one that goes the other way round (so the surface is
/// on the same side of both), lies on about the same plane, is bigger, and has it inside.
pub fn nest(rings: &[Vec<Vec3>]) -> Vec<Option<usize>> {
    struct Flat2 {
        centre: DVec3,
        normal: DVec3,
        area: f64,
        e1: DVec3,
        e2: DVec3,
        poly: Option<Polygon>,
    }
    let planes: Vec<Option<Flat2>> = rings
        .iter()
        .map(|r| {
            let (centre, e1, e2, normal) = plane_of(r)?;
            let pts: Vec<DVec2> = r.iter().map(|p| DVec2::new((p.as_dvec3() - centre).dot(e1), (p.as_dvec3() - centre).dot(e2))).collect();
            let area = (0..pts.len()).map(|i| pts[i].perp_dot(pts[(i + 1) % pts.len()])).sum::<f64>() * 0.5;
            Some(Flat2 { centre, normal, area, e1, e2, poly: Polygon::new(&pts) })
        })
        .collect();
    (0..rings.len())
        .map(|b| {
            let pb = planes[b].as_ref()?;
            let mut best: Option<(f64, usize)> = None;
            for (a, pa) in planes.iter().enumerate() {
                let Some(pa) = pa else { continue };
                // A hole goes the other way round, but a surface that bends takes its rings round with it: up to a right angle off still counts.
                if a == b || pa.normal.dot(pb.normal) > 0.0 || pa.area <= pb.area || best.is_some_and(|(area, _)| area <= pa.area) {
                    continue;
                }
                let radius = (pa.area / std::f64::consts::PI).sqrt();
                if (pb.centre - pa.centre).dot(pa.normal).abs() > radius {
                    continue;
                }
                // All of it inside, seen along the outer ring's normal (its middle alone would let a ring that only brushes it in).
                let inside = |p: &Vec3| {
                    let d = p.as_dvec3() - pa.centre;
                    pa.poly.as_ref().is_some_and(|poly| poly.contains(DVec2::new(d.dot(pa.e1), d.dot(pa.e2))))
                };
                if rings[b].iter().all(inside) {
                    best = Some((pa.area, a));
                }
            }
            best.map(|(_, a)| a)
        })
        .collect()
}

/// Points of a hex pattern `h` apart that are inside the rings (the first is the outside, the others holes) and further than half of `h` from them.
fn lattice(q: &[DVec2], spans: &[(usize, usize)], h: f64) -> Vec<DVec2> {
    let polys: Vec<Polygon> = spans.iter().filter_map(|&(s, len)| Polygon::new(&q[s..s + len])).collect();
    if polys.len() != spans.len() {
        return Vec::new();
    }
    let n = spans.iter().map(|s| s.1).sum::<usize>().min(q.len());
    let (lo, hi) = q[..spans[0].1].iter().fold((DVec2::splat(f64::MAX), DVec2::splat(f64::MIN)), |(l, u), p| (l.min(*p), u.max(*p)));
    // The ring's points in a grid of cells `h` wide, to keep clear of them.
    let mut cells: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    let key = |p: DVec2| (((p.x - lo.x) / h).floor() as i64, ((p.y - lo.y) / h).floor() as i64);
    for (i, p) in q[..n].iter().enumerate() {
        cells.entry(key(*p)).or_default().push(i);
    }
    let clear = h * 0.55;
    let row_h = h * 0.866_025_4;
    let mut out = Vec::new();
    let mut row = 0usize;
    let mut y = lo.y + row_h * 0.5;
    while y < hi.y {
        let mut xs: Vec<DVec2> = Vec::new();
        let mut x = lo.x + if row % 2 == 0 { h * 0.25 } else { h * 0.75 };
        while x < hi.x {
            let p = DVec2::new(x, y);
            // Inside the outside ring and outside the holes: an odd number of the rings round it.
            if polys.iter().filter(|poly| poly.contains(p)).count() % 2 == 1 {
                let (cx, cy) = key(p);
                let near = (cx - 1..=cx + 1).any(|a| (cy - 1..=cy + 1).any(|b| cells.get(&(a, b)).is_some_and(|v| v.iter().any(|&i| q[i].distance_squared(p) < clear * clear))));
                // Nor near one of the ring's edges, whose middles no point of the ring marks.
                if !near && !polys.iter().any(|poly| near_an_edge(poly, p, clear)) {
                    xs.push(p);
                }
            }
            x += h;
        }
        // Boustrophedon: the walk to the next point is short, which keeps the search for where it lands short.
        if row % 2 == 1 {
            xs.reverse();
        }
        out.extend(xs);
        row += 1;
        y += row_h;
    }
    out
}

fn near_an_edge(poly: &Polygon, p: DVec2, clear: f64) -> bool {
    poly.near_edges(p, clear).any(|(a, b)| {
        let ab = b - a;
        let t = ((p - a).dot(ab) / ab.length_squared().max(1e-300)).clamp(0.0, 1.0);
        (a + ab * t).distance_squared(p) < clear * clear
    })
}

/// A flat triangulation that can be flipped and grown: triangles (counter-clockwise on the plane) and which one has each directed edge.
struct Flat {
    tris: Vec<[u32; 3]>,
    edge: Edges,
    hint: u32,
}

fn orient(a: DVec2, b: DVec2, c: DVec2) -> f64 {
    (b - a).perp_dot(c - a)
}

/// Positive when `d` is inside the circle through `a`, `b` and `c` (counter-clockwise).
fn in_circle(a: DVec2, b: DVec2, c: DVec2, d: DVec2) -> f64 {
    let (a, b, c) = (a - d, b - d, c - d);
    (a.length_squared()) * (b.perp_dot(c)) + b.length_squared() * (c.perp_dot(a)) + c.length_squared() * (a.perp_dot(b))
}

impl Flat {
    fn new(tris: Vec<[usize; 3]>) -> Flat {
        let tris: Vec<[u32; 3]> = tris.iter().map(|t| [t[0] as u32, t[1] as u32, t[2] as u32]).collect();
        let mut edge = Edges::with_capacity_and_hasher(tris.len() * 3, Default::default());
        for (i, t) in tris.iter().enumerate() {
            for k in 0..3 {
                edge.insert((t[k], t[(k + 1) % 3]), i as u32);
            }
        }
        Flat { tris, edge, hint: 0 }
    }

    fn third(&self, t: u32, a: u32, b: u32) -> u32 {
        let v = self.tris[t as usize];
        *v.iter().find(|&&x| x != a && x != b).expect("a triangle has a third corner")
    }

    /// Flips the edge `a`->`b` (with a triangle each side) when the Delaunay rule says so, and goes on to the edges that change.
    fn legalise(&mut self, q: &[DVec2], a: u32, b: u32) {
        let mut stack = vec![(a, b)];
        let mut budget = 20_000_000usize;
        while let Some((a, b)) = stack.pop() {
            budget = budget.saturating_sub(1);
            if budget == 0 {
                return;
            }
            let (Some(&t1), Some(&t2)) = (self.edge.get(&(a, b)), self.edge.get(&(b, a))) else { continue };
            if t1 == t2 {
                continue;
            }
            let (c, d) = (self.third(t1, a, b), self.third(t2, a, b));
            let (pa, pb, pc, pd) = (q[a as usize], q[b as usize], q[c as usize], q[d as usize]);
            // Only where the four make a convex quadrilateral, and the circle says the other diagonal is better.
            if in_circle(pa, pb, pc, pd) <= 1e-12 * (pa - pb).length_squared().max(1e-300) || orient(pc, pa, pd) <= 0.0 || orient(pc, pd, pb) <= 0.0 {
                continue;
            }
            // The other diagonal is already an edge elsewhere (the ring comes close to itself there): flipping would make it twice.
            if self.edge.contains_key(&(c, d)) || self.edge.contains_key(&(d, c)) {
                continue;
            }
            self.tris[t1 as usize] = [c, a, d];
            self.tris[t2 as usize] = [c, d, b];
            self.edge.remove(&(a, b));
            self.edge.remove(&(b, a));
            self.edge.insert((c, a), t1);
            self.edge.insert((a, d), t1);
            self.edge.insert((d, c), t1);
            self.edge.insert((c, d), t2);
            self.edge.insert((d, b), t2);
            self.edge.insert((b, c), t2);
            stack.extend_from_slice(&[(a, d), (d, b), (b, c), (c, a)]);
        }
    }

    fn legalise_all(&mut self, q: &[DVec2]) {
        let mut keys: Vec<(u32, u32)> = self.edge.keys().copied().filter(|&(a, b)| a < b).collect();
        keys.sort_unstable();
        for (a, b) in keys {
            self.legalise(q, a, b);
        }
    }

    /// Finds the triangle `p` is in by walking from the last one used.
    fn locate(&self, q: &[DVec2], p: DVec2) -> Option<u32> {
        let mut t = self.hint.min(self.tris.len() as u32 - 1);
        for _ in 0..self.tris.len() + 8 {
            let v = self.tris[t as usize];
            let mut moved = false;
            for k in 0..3 {
                let (a, b) = (v[k], v[(k + 1) % 3]);
                if orient(q[a as usize], q[b as usize], p) < 0.0 {
                    match self.edge.get(&(b, a)) {
                        Some(&n) => {
                            t = n;
                            moved = true;
                        }
                        // Out through the ring's own edge, or a bridge: look everywhere.
                        None => return self.locate_slowly(q, p),
                    }
                    break;
                }
            }
            if !moved {
                return Some(t);
            }
        }
        self.locate_slowly(q, p)
    }

    fn locate_slowly(&self, q: &[DVec2], p: DVec2) -> Option<u32> {
        self.tris.iter().position(|v| (0..3).all(|k| orient(q[v[k] as usize], q[v[(k + 1) % 3] as usize], p) >= 0.0)).map(|i| i as u32)
    }

    /// Adds `p` as a new point (the next number), splitting the triangle it's in in three. False when it would make a sliver.
    fn insert(&mut self, q: &mut Vec<DVec2>, p: DVec2) -> bool {
        let Some(t) = self.locate(q, p) else { return false };
        let [a, b, c] = self.tris[t as usize];
        let (pa, pb, pc) = (q[a as usize], q[b as usize], q[c as usize]);
        let tiny = 1e-9 * orient(pa, pb, pc).abs();
        if orient(pa, pb, p) <= tiny || orient(pb, pc, p) <= tiny || orient(pc, pa, p) <= tiny {
            return false;
        }
        let n = q.len() as u32;
        q.push(p);
        let (t1, t2) = (self.tris.len() as u32, self.tris.len() as u32 + 1);
        self.tris[t as usize] = [a, b, n];
        self.tris.push([b, c, n]);
        self.tris.push([c, a, n]);
        for (tri, i) in [([a, b, n], t), ([b, c, n], t1), ([c, a, n], t2)] {
            for k in 0..3 {
                self.edge.insert((tri[k], tri[(k + 1) % 3]), i);
            }
        }
        self.hint = t;
        self.legalise(q, a, b);
        self.legalise(q, b, c);
        self.legalise(q, c, a);
        true
    }

    /// Puts a point in the middle of the edge `a`-`b`, joined to the corner beyond each side, without mending the edges after.
    fn split(&mut self, q: &mut Vec<DVec2>, a: u32, b: u32) {
        let (Some(&t1), Some(&t2)) = (self.edge.get(&(a, b)), self.edge.get(&(b, a))) else { return };
        let (c, d) = (self.third(t1, a, b), self.third(t2, a, b));
        let m = q.len() as u32;
        q.push((q[a as usize] + q[b as usize]) * 0.5);
        let (t3, t4) = (self.tris.len() as u32, self.tris.len() as u32 + 1);
        self.edge.remove(&(a, b));
        self.edge.remove(&(b, a));
        let new = [(t1, [a, m, c]), (t3, [m, b, c]), (t2, [b, m, d]), (t4, [m, a, d])];
        self.tris[t1 as usize] = new[0].1;
        self.tris[t2 as usize] = new[2].1;
        self.tris.push(new[1].1);
        self.tris.push(new[3].1);
        for (i, tri) in new {
            for k in 0..3 {
                self.edge.insert((tri[k], tri[(k + 1) % 3]), i);
            }
        }
    }

    /// Moves each inner point (from number `ring` on) to the middle of the points it's joined to, and mends the triangles.
    fn relax(&mut self, q: &mut [DVec2], ring: usize) {
        let mut sum = vec![DVec2::ZERO; q.len()];
        let mut count = vec![0u32; q.len()];
        for t in &self.tris {
            for k in 0..3 {
                let (a, b) = (t[k] as usize, t[(k + 1) % 3] as usize);
                sum[a] += q[b];
                count[a] += 1;
            }
        }
        let mut next = q.to_vec();
        for i in ring..q.len() {
            if count[i] > 0 {
                next[i] = sum[i] / count[i] as f64;
            }
        }
        // A point only moves if every triangle it's in stays the right way round.
        let mut star: Vec<Vec<u32>> = vec![Vec::new(); q.len()];
        for (i, t) in self.tris.iter().enumerate() {
            for &v in t {
                if v as usize >= ring {
                    star[v as usize].push(i as u32);
                }
            }
        }
        for i in ring..q.len() {
            if next[i] == q[i] {
                continue;
            }
            let ok = star[i].iter().all(|&t| {
                let t = self.tris[t as usize];
                let at = |v: u32| if v as usize == i { next[i] } else { q[v as usize] };
                orient(at(t[0]), at(t[1]), at(t[2])) > 0.0
            });
            if ok {
                q[i] = next[i];
            }
        }
        self.legalise_all(q);
    }
}

/// Ear clipping for a long ring: walks round it cutting the first ear it finds, testing each only against the corners that point
/// inwards, so a ring of thousands of points takes moments (the flips afterwards make the pieces even).
pub fn ear_clip_fast(pts: &[DVec2], ring: &[usize]) -> Vec<[usize; 3]> {
    let n = ring.len();
    let mut prev: Vec<usize> = (0..n).map(|i| (i + n - 1) % n).collect();
    let mut next: Vec<usize> = (0..n).map(|i| (i + 1) % n).collect();
    let p = |i: usize| pts[ring[i]];
    let convex = |prev: &[usize], next: &[usize], i: usize| orient(p(prev[i]), p(i), p(next[i])) > 1e-15;
    let mut out = Vec::with_capacity(n.saturating_sub(2));
    let mut left = n;
    let mut at = 0usize;
    let mut since = 0usize;
    let inside = |a: DVec2, b: DVec2, c: DVec2, x: DVec2| orient(a, b, x) >= 0.0 && orient(b, c, x) >= 0.0 && orient(c, a, x) >= 0.0;
    while left > 3 {
        let (a, b, c) = (prev[at], at, next[at]);
        let mut ear = convex(&prev, &next, b);
        if ear {
            // Another corner in it? Only corners that point inwards can be; walk the rest of the ring but skip the convex ones.
            let mut k = next[c];
            while k != a {
                if !convex(&prev, &next, k) && p(k) != p(a) && p(k) != p(b) && p(k) != p(c) && inside(p(a), p(b), p(c), p(k)) {
                    ear = false;
                    break;
                }
                k = next[k];
            }
        }
        if ear {
            out.push([ring[a], ring[b], ring[c]]);
            next[a] = c;
            prev[c] = a;
            left -= 1;
            at = c;
            since = 0;
        } else {
            at = next[at];
            since += 1;
            if since > left + 2 {
                break;
            }
        }
    }
    if left == 3 {
        let (a, b, c) = (at, next[at], next[next[at]]);
        if orient(p(a), p(b), p(c)).abs() > 1e-18 {
            out.push([ring[a], ring[b], ring[c]]);
        }
    } else if left > 3 {
        // No ear anywhere (a ring that folds over itself): a fan, so the ring is still closed.
        let mut k = next[at];
        let start = at;
        let mut rest = vec![start];
        while k != start {
            rest.push(k);
            k = next[k];
        }
        for i in 1..rest.len() - 1 {
            out.push([ring[rest[0]], ring[rest[i]], ring[rest[i + 1]]]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn circle(n: usize, r: f32) -> Vec<Vec3> {
        // Counter-clockwise seen from +z: the normal the ring faces is +z.
        (0..n).map(|i| {
            let a = std::f32::consts::TAU * i as f32 / n as f32;
            Vec3::new(r * a.cos(), r * a.sin(), 0.0)
        }).collect()
    }

    fn area_of(ring: &[Vec3], cap: &Cap) -> (f64, f64) {
        let pos = |i: u32| if (i as usize) < ring.len() { ring[i as usize] } else { cap.extra[i as usize - ring.len()] };
        let (mut area, mut normal_z) = (0.0f64, 0.0f64);
        for t in &cap.tris {
            let n = (pos(t[1]) - pos(t[0])).cross(pos(t[2]) - pos(t[0]));
            area += n.length() as f64 * 0.5;
            normal_z += n.z as f64 * 0.5;
        }
        (area, normal_z)
    }

    #[test]
    fn a_ring_is_capped_with_its_own_area_and_the_far_way_round() {
        let ring = circle(64, 1.0);
        let cap = cap(&ring, &[], false, 0.0, 1.0, &HashSet::new()).unwrap();
        assert_eq!(cap.tris.len(), 62);
        assert!(cap.extra.is_empty());
        let (area, z) = area_of(&ring, &cap);
        // The ring goes counter-clockwise, so its open surface's edges do; the cap's face away from +z.
        assert!((area - std::f64::consts::PI).abs() < 0.05);
        assert!((z + area).abs() < 1e-4, "the cap faces -z, against the way the ring turns");
    }

    #[test]
    fn an_even_cap_has_points_inside_and_triangles_near_the_size_of_the_ring_s() {
        let ring = circle(64, 1.0);
        let cap = cap(&ring, &[], true, 0.0, 1.0, &HashSet::new()).unwrap();
        assert!(cap.extra.len() > 100, "{} inner points", cap.extra.len());
        let (area, _) = area_of(&ring, &cap);
        assert!((area - std::f64::consts::PI).abs() < 0.05, "{area}");
        // Every triangle is a fair one: no sliver, none far bigger than the ring's own edge squared.
        let pos = |i: u32| if (i as usize) < ring.len() { ring[i as usize] } else { cap.extra[i as usize - ring.len()] };
        let edge = std::f32::consts::TAU / 64.0;
        for t in &cap.tris {
            let a = (pos(t[1]) - pos(t[0])).cross(pos(t[2]) - pos(t[0])).length() * 0.5;
            assert!(a > edge * edge * 0.12 && a < edge * edge * 1.6, "triangle of {a} against an edge of {edge}");
        }
    }

    #[test]
    fn a_ring_with_a_wiggle_gets_a_cap_that_stays_between_its_heights() {
        let mut ring = circle(48, 1.0);
        for (i, p) in ring.iter_mut().enumerate() {
            p.z = 0.1 * (i as f32 * 0.5).sin();
        }
        let cap = cap(&ring, &[], true, 0.0, 1.0, &HashSet::new()).unwrap();
        assert!(cap.extra.iter().all(|p| p.z.abs() <= 0.1 + 1e-6), "no peak or dip the ring doesn't have");
    }

    /// A ring bent like a saddle (two opposite sides up, two down): a flat cap would cut through the middle, a minimal surface curves with it.
    #[test]
    fn a_saddle_ring_gets_a_cap_that_curves_with_it() {
        let mut ring = circle(96, 1.0);
        for (i, p) in ring.iter_mut().enumerate() {
            p.z = 0.3 * (2.0 * i as f32 / 96.0 * std::f32::consts::TAU).cos();
        }
        let cap = cap(&ring, &[], true, 0.0, 1.0, &HashSet::new()).unwrap();
        assert!(cap.extra.len() > 100);
        // Harmonic: z = 0.3 r^2 cos 2t (r the distance from the middle), so a point out at r = 0.8 on the x axis stands near 0.19.
        let mut worst = 0.0f32;
        let mut raised = 0;
        for p in &cap.extra {
            let expect = 0.3 * (p.x * p.x - p.y * p.y);
            worst = worst.max((p.z - expect).abs());
            if p.z.abs() > 0.05 {
                raised += 1;
            }
        }
        assert!(raised > cap.extra.len() / 4, "only {raised} of {} points are off the plane", cap.extra.len());
        assert!(worst < 0.04, "the cap is {worst} from the surface z = 0.3 (x^2 - y^2)");
    }

    #[test]
    fn a_hole_ring_that_bends_away_from_its_outer_ring_is_still_its_hole() {
        // An outer ring, and a smaller ring inside it going the other way round and tilted 50 degrees, as on a curved surface.
        let outer = circle(48, 1.0);
        let mut hole = circle(24, 0.4);
        hole.reverse();
        let (s, c) = (50f32.to_radians().sin(), 50f32.to_radians().cos());
        for p in &mut hole {
            let (y, z) = (p.y * c - p.z * s, p.y * s + p.z * c);
            p.y = y;
            p.z = z + 0.1;
        }
        let rings = vec![outer.clone(), hole.clone()];
        assert_eq!(nest(&rings), vec![None, Some(0)]);
        // And the two are capped together, with the hole left open.
        let cap = cap(&outer, &[&hole], true, 0.0, 1.0, &HashSet::new()).unwrap();
        let total = outer.len() + hole.len();
        assert!(cap.tris.iter().all(|t| t.iter().all(|&i| (i as usize) < total + cap.extra.len())));
        assert!(cap.tris.len() > total, "an even cap of a ring and its hole");
    }

    #[test]
    fn a_long_ring_is_capped_without_a_wait() {
        let ring = circle(6000, 1.0);
        let cap = cap(&ring, &[], false, 0.0, 1.0, &HashSet::new()).unwrap();
        assert_eq!(cap.tris.len(), 5998);
    }
}
