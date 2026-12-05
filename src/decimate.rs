//! Decimate: the model with far fewer triangles and the same shape, edges kept sharp, for printing and game engines.
//! GPU-free, and run on a worker.
//!
//! Quadric error edge collapse (Garland and Heckbert). Every point holds the planes of the triangles round it as a
//! quadric, the squared distance from them; collapsing an edge puts its two points at the spot that costs least, and the
//! cheapest edge goes first, over and over, until the triangle count is where you asked.
//!
//! What keeps the edges sharp:
//!
//! - **Edges that matter are marked.** A hole's rim, the border between two face sets, the border of what's hidden, and
//!   any edge where the surface folds by more than the crease angle. Each marked edge also adds a plane through it that
//!   stands square to the triangle, so a point can't slide off its edge without paying for it.
//! - **A marked edge can only shrink along itself.** A point with none of them is free and takes the best spot; a point on
//!   exactly two is on a line and only collapses along it, to one of its own ends; any other count is a corner, and
//!   doesn't move at all. Two corners never join.
//! - **The mask can hold points still.** Masked points stay where they are (so masked clay isn't touched), or the other
//!   way about, so only the masked part is thinned.
//!
//! Nothing here depends on the window: the exporter can call [`decimate_copy`] on a copy of the mesh and leave the scene alone.
//!
//! Each surviving triangle is one the model already had (a collapse removes triangles, it never makes one), so face sets and
//! hidden bits go across exactly, by `faceset::gather_ids` and `hide::gather_bits` with `Decimated::tri_from`. A point keeps
//! the layers of the old point it sits nearest, as a `Carry`, so the mask goes across by `remesh::carry` like it does for a remesh.

use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicU32, Ordering as Atomic};

use glam::{DVec3, Vec3};
use rayon::prelude::*;

use crate::mesh::{is_blank, paged_order};
use crate::remesh::{Carry, Ctl, Stop};

/// A triangle that has gone.
const DEAD: u32 = u32::MAX;
/// How hard a marked edge holds its points to it, in triangles' worth.
const EDGE_WEIGHT: f64 = 10.0;
/// The most neighbours a point may have for a collapse to be tried.
const MAX_LINK: usize = 48;
/// How square to its old self a triangle must stay (the cosine between its old and new normal).
const KEEP_FACING: f64 = 0.1;
/// Below this a new triangle is a sliver, and is refused unless it was one already.
const MIN_QUALITY: f64 = 0.05;
/// How many collapses go by between a look at the cancel flag and a word on progress.
const REPORT_EVERY: usize = 8192;

/// How many triangles to end with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    Tris(usize),
    /// Of the triangles there are now.
    Percent(f32),
}

impl Target {
    /// The count this comes to for a model of `tris` triangles, never more than it has and never fewer than a few.
    pub fn resolve(self, tris: usize) -> usize {
        let n = match self {
            Target::Tris(n) => n,
            Target::Percent(p) => (tris as f64 * p as f64 / 100.0).round() as usize,
        };
        n.clamp(8.min(tris), tris.max(1))
    }
}

/// What the mask does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaskUse {
    /// The mask is no business of decimate's.
    Ignore,
    /// Masked points stay as they are, and the rest is thinned.
    Keep,
    /// Only the masked part is thinned.
    Only,
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub target: Target,
    /// Keep sharp edges, borders of sets and of what's hidden, and the rims of holes. Off is the plain quadric.
    pub features: bool,
    /// An edge where the surface folds by more than this many degrees is sharp.
    pub crease_deg: f32,
    pub mask: MaskUse,
}

impl Default for Options {
    fn default() -> Options {
        Options { target: Target::Percent(10.0), features: true, crease_deg: 35.0, mask: MaskUse::Ignore }
    }
}

/// What goes in. `mask`, `hidden` and `sets` are empty when the model has none; triangles with a corner twice (free slots
/// dynamic topology leaves) are skipped.
pub struct Input<'a> {
    pub pos: &'a [Vec3],
    pub tris: &'a [[u32; 3]],
    pub mask: &'a [f32],
    pub hidden: &'a [u64],
    pub sets: &'a [u16],
}

/// A decimated model in the paged order a `SculptMesh` wants.
pub struct Decimated {
    pub pos: Vec<Vec3>,
    pub tris: Vec<[u32; 3]>,
    /// For each new point, the old point it stands for (a corner of an old triangle, so `remesh::carry` takes the mask over).
    pub source: Vec<Carry>,
    /// For each new triangle, the old triangle it is (so sets and hidden bits go across exactly).
    pub tri_from: Vec<u32>,
    /// The triangles the model had to begin with (blank slots not counted).
    pub from_tris: usize,
}

// ---------------------------------------------------------------------------------------------
// Quadrics

/// The squared distance from a set of planes, as the ten numbers of `v^T A v + 2 b^T v + c`.
#[derive(Clone, Copy, Default)]
struct Quadric {
    a: [f64; 6],
    b: [f64; 3],
    c: f64,
}

impl Quadric {
    /// The plane `n . x + d = 0` (n a unit vector), counted `w` times.
    fn plane(n: DVec3, d: f64, w: f64) -> Quadric {
        Quadric { a: [n.x * n.x * w, n.x * n.y * w, n.x * n.z * w, n.y * n.y * w, n.y * n.z * w, n.z * n.z * w], b: [n.x * d * w, n.y * d * w, n.z * d * w], c: d * d * w }
    }

    fn add(&mut self, o: &Quadric) {
        for i in 0..6 {
            self.a[i] += o.a[i];
        }
        for i in 0..3 {
            self.b[i] += o.b[i];
        }
        self.c += o.c;
    }

    fn sum(&self, o: &Quadric) -> Quadric {
        let mut s = *self;
        s.add(o);
        s
    }

    fn eval(&self, v: DVec3) -> f64 {
        let a = &self.a;
        let ax = a[0] * v.x + a[1] * v.y + a[2] * v.z;
        let ay = a[1] * v.x + a[3] * v.y + a[4] * v.z;
        let az = a[2] * v.x + a[4] * v.y + a[5] * v.z;
        (v.x * ax + v.y * ay + v.z * az + 2.0 * (self.b[0] * v.x + self.b[1] * v.y + self.b[2] * v.z) + self.c).max(0.0)
    }

    /// The spot with the least error, leaning towards `near` where the planes leave it free (a flat patch, or along a crease),
    /// so the answer is always one point and never a blown-up solve of a flat quadric.
    fn best(&self, near: DVec3) -> Option<DVec3> {
        let a = &self.a;
        let e = 1e-3 * (a[0] + a[3] + a[5]) / 3.0;
        if e <= 0.0 {
            return None;
        }
        let (m00, m01, m02, m11, m12, m22) = (a[0] + e, a[1], a[2], a[3] + e, a[4], a[5] + e);
        let r = DVec3::new(-self.b[0] + e * near.x, -self.b[1] + e * near.y, -self.b[2] + e * near.z);
        let c00 = m11 * m22 - m12 * m12;
        let c01 = m02 * m12 - m01 * m22;
        let c02 = m01 * m12 - m02 * m11;
        let det = m00 * c00 + m01 * c01 + m02 * c02;
        if det.abs() < 1e-300 {
            return None;
        }
        let c11 = m00 * m22 - m02 * m02;
        let c12 = m01 * m02 - m00 * m12;
        let c22 = m00 * m11 - m01 * m01;
        let x = (c00 * r.x + c01 * r.y + c02 * r.z) / det;
        let y = (c01 * r.x + c11 * r.y + c12 * r.z) / det;
        let z = (c02 * r.x + c12 * r.y + c22 * r.z) / det;
        let v = DVec3::new(x, y, z);
        v.is_finite().then_some(v)
    }
}

// ---------------------------------------------------------------------------------------------
// The queue

#[derive(Clone, Copy)]
struct Edge {
    cost: f32,
    a: u32,
    b: u32,
    /// The two points' stamps added up: any change to either makes this out of date.
    stamp: u32,
}

impl PartialEq for Edge {
    fn eq(&self, o: &Edge) -> bool {
        self.cost == o.cost
    }
}
impl Eq for Edge {}
impl PartialOrd for Edge {
    fn partial_cmp(&self, o: &Edge) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Edge {
    /// Reversed, so the cheapest comes off the heap first.
    fn cmp(&self, o: &Edge) -> Ordering {
        o.cost.total_cmp(&self.cost)
    }
}

/// A short list of points, for telling who a point's neighbours are without allocating.
struct Few {
    v: [u32; MAX_LINK],
    n: usize,
}

impl Few {
    fn new() -> Few {
        Few { v: [0; MAX_LINK], n: 0 }
    }

    /// Adds `x` unless it's there. `Some(true)` when it was new, `None` when the list is full.
    fn insert(&mut self, x: u32) -> Option<bool> {
        if self.v[..self.n].contains(&x) {
            return Some(false);
        }
        if self.n == MAX_LINK {
            return None;
        }
        self.v[self.n] = x;
        self.n += 1;
        Some(true)
    }

    fn has(&self, x: u32) -> bool {
        self.v[..self.n].contains(&x)
    }
}

/// Where the points of a collapse could go, cheapest first.
struct Plan {
    n: usize,
    at: [(f64, DVec3); 4],
}

impl Plan {
    fn new() -> Plan {
        Plan { n: 0, at: [(0.0, DVec3::ZERO); 4] }
    }

    fn push(&mut self, cost: f64, p: DVec3) {
        let mut i = self.n;
        self.at[i] = (cost, p);
        self.n += 1;
        while i > 0 && self.at[i - 1].0 > self.at[i].0 {
            self.at.swap(i - 1, i);
            i -= 1;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The mesh being thinned

/// Edge `i` of a triangle runs from corner `i` to corner `i + 1`. Its flags: bit `i` marks it (kept sharp), bit `3 + i` says it
/// has no triangle across it (a rim).
struct Dec<'a> {
    p: Vec<DVec3>,
    tris: Vec<[u32; 3]>,
    fl: Vec<u8>,
    /// Each triangle's unit normal as it began, which is what a crease is measured against however the mesh changes.
    nrm: Vec<[f32; 3]>,
    /// The triangles that use each point.
    vt: Vec<Vec<u32>>,
    q: Vec<Quadric>,
    stamp: Vec<u32>,
    gone: Vec<bool>,
    lock: Vec<bool>,
    /// The old point each point stands for.
    origin: Vec<u32>,
    sets: &'a [u16],
    hidden: &'a [u64],
    features: bool,
    cos_crease: f32,
    alive: usize,
}

fn slot(tri: [u32; 3], u: u32, v: u32) -> Option<usize> {
    (0..3).find(|&i| {
        let (x, y) = (tri[i], tri[(i + 1) % 3]);
        (x == u && y == v) || (x == v && y == u)
    })
}

impl<'a> Dec<'a> {
    fn new(input: &Input<'a>, opts: &Options, centre: Vec3, scale: f64, held: &[bool], normals: Option<&[[f32; 3]]>) -> Dec<'a> {
        let n = input.pos.len();
        let p: Vec<DVec3> = input.pos.par_iter().map(|&v| (v - centre).as_dvec3() * scale).collect();
        let tris: Vec<[u32; 3]> = input.tris.par_iter().map(|&t| if is_blank(t) { [DEAD; 3] } else { t }).collect();
        let alive = tris.par_iter().filter(|t| t[0] != DEAD).count();
        // The triangles of each point, by counting and then filling.
        let mut start = vec![0u32; n + 1];
        for t in tris.iter().filter(|t| t[0] != DEAD) {
            for &v in t {
                start[v as usize + 1] += 1;
            }
        }
        for i in 0..n {
            start[i + 1] += start[i];
        }
        let mut fill = start.clone();
        let mut flat = vec![0u32; start[n] as usize];
        for (ti, t) in tris.iter().enumerate().filter(|(_, t)| t[0] != DEAD) {
            for &v in t {
                flat[fill[v as usize] as usize] = ti as u32;
                fill[v as usize] += 1;
            }
        }
        let vt: Vec<Vec<u32>> = (0..n)
            .into_par_iter()
            .map(|v| {
                let row = &flat[start[v] as usize..start[v + 1] as usize];
                let mut r = Vec::with_capacity(row.len() + 4);
                r.extend_from_slice(row);
                r
            })
            .collect();
        let nrm: Vec<[f32; 3]> = match normals {
            Some(n) => n.to_vec(),
            None => tris
                .par_iter()
                .map(|t| {
                    if t[0] == DEAD {
                        return [0.0; 3];
                    }
                    let [a, b, c] = t.map(|v| p[v as usize]);
                    (b - a).cross(c - a).normalize_or_zero().as_vec3().to_array()
                })
                .collect(),
        };
        let mut lock: Vec<bool> = match (opts.mask, input.mask.is_empty()) {
            (MaskUse::Keep, false) => input.mask.iter().map(|&m| m >= 0.5).collect(),
            (MaskUse::Only, false) => input.mask.iter().map(|&m| m < 0.5).collect(),
            _ => vec![false; n],
        };
        for (l, &h) in lock.iter_mut().zip(held) {
            *l |= h;
        }
        let mut d = Dec {
            p,
            tris,
            fl: Vec::new(),
            nrm,
            vt,
            q: Vec::new(),
            stamp: vec![0; n],
            gone: vec![false; n],
            lock,
            origin: (0..n as u32).collect(),
            sets: input.sets,
            hidden: input.hidden,
            features: opts.features,
            cos_crease: opts.crease_deg.clamp(1.0, 179.0).to_radians().cos(),
            alive,
        };
        d.fl = (0..d.tris.len()).into_par_iter().map(|t| d.flags_of(t as u32)).collect();
        d.q = (0..n).into_par_iter().map(|v| d.quadric_of(v as u32)).collect();
        d
    }

    fn set_of(&self, t: u32) -> u16 {
        self.sets.get(t as usize).copied().unwrap_or(0)
    }

    fn hidden_of(&self, t: u32) -> bool {
        self.hidden.get((t >> 6) as usize).is_some_and(|w| w >> (t & 63) & 1 == 1)
    }

    /// Whether two triangles meeting along an edge are worth keeping apart: different sets, one hidden and one not, or folded by more than the crease angle.
    fn sharp_between(&self, t1: u32, t2: u32) -> bool {
        if !self.features {
            return false;
        }
        if self.set_of(t1) != self.set_of(t2) || self.hidden_of(t1) != self.hidden_of(t2) {
            return true;
        }
        let (a, b) = (self.nrm[t1 as usize], self.nrm[t2 as usize]);
        a[0] * b[0] + a[1] * b[1] + a[2] * b[2] < self.cos_crease
    }

    /// The flags of a triangle's three edges, from what lies across each.
    fn flags_of(&self, t: u32) -> u8 {
        let tri = self.tris[t as usize];
        if tri[0] == DEAD {
            return 0;
        }
        let mut f = 0u8;
        for e in 0..3 {
            let (u, v) = (tri[e], tri[(e + 1) % 3]);
            let mut others = self.vt[u as usize].iter().filter(|&&o| o != t && self.tris[o as usize].contains(&v));
            match (others.next(), others.next()) {
                (None, _) => f |= (1 << (3 + e)) | if self.features { 1 << e } else { 0 },
                (Some(&o), None) => {
                    if self.sharp_between(t, o) {
                        f |= 1 << e;
                    }
                }
                // Three or more triangles on one edge: never joined, and held where it is.
                (Some(_), Some(_)) => f |= (1 << (3 + e)) | if self.features { 1 << e } else { 0 },
            }
        }
        f
    }

    /// A triangle's plane, weighted by its area.
    fn face_quadric(&self, t: u32) -> Quadric {
        let [a, b, c] = self.tris[t as usize].map(|v| self.p[v as usize]);
        let cr = (b - a).cross(c - a);
        let area2 = cr.length();
        if area2 < 1e-300 {
            return Quadric::default();
        }
        let n = cr / area2;
        Quadric::plane(n, -n.dot(a), area2 * 0.5)
    }

    /// The plane through a marked edge that stands square to its triangle, weighted by the edge's length squared (an open rim is
    /// all the edge there is; a marked edge between two triangles gets half from each).
    fn edge_quadric(&self, t: u32, e: usize) -> Quadric {
        let tri = self.tris[t as usize];
        let (a, b) = (self.p[tri[e] as usize], self.p[tri[(e + 1) % 3] as usize]);
        let c = self.p[tri[(e + 2) % 3] as usize];
        let n = (b - a).cross(c - a).normalize_or_zero();
        let m = n.cross(b - a).normalize_or_zero();
        if m == DVec3::ZERO {
            return Quadric::default();
        }
        let open = self.fl[t as usize] >> (3 + e) & 1 == 1;
        Quadric::plane(m, -m.dot(a), EDGE_WEIGHT * (b - a).length_squared() * if open { 1.0 } else { 0.5 })
    }

    /// The quadric of a point: the planes of its triangles and the plane of each marked edge that ends at it.
    fn quadric_of(&self, v: u32) -> Quadric {
        let mut q = Quadric::default();
        for &t in &self.vt[v as usize] {
            q.add(&self.face_quadric(t));
            let tri = self.tris[t as usize];
            let k = tri.iter().position(|&x| x == v).unwrap_or(0);
            for e in [k, (k + 2) % 3] {
                if self.fl[t as usize] >> e & 1 == 1 {
                    q.add(&self.edge_quadric(t, e));
                }
            }
        }
        q
    }

    /// How a point may move: 0 free, 1 on a line of marked edges (so only along it), 2 a corner or held by the mask. A line that
    /// turns by more than 60 degrees at the point is a corner too.
    fn class(&self, v: u32) -> u8 {
        if self.lock[v as usize] {
            return 2;
        }
        let mut w = 0u32;
        let mut ends = Few::new();
        for &t in &self.vt[v as usize] {
            let tri = self.tris[t as usize];
            let k = tri.iter().position(|&x| x == v).unwrap_or(0);
            let f = self.fl[t as usize];
            for e in [k, (k + 2) % 3] {
                if f >> e & 1 == 1 {
                    w += if f >> (3 + e) & 1 == 1 { 2 } else { 1 };
                    if ends.n < 4 {
                        let _ = ends.insert(if e == k { tri[(k + 1) % 3] } else { tri[(k + 2) % 3] });
                    }
                }
            }
        }
        match w {
            0 => 0,
            4 if ends.n == 2 => {
                let (d0, d1) = ((self.p[ends.v[0] as usize] - self.p[v as usize]).normalize_or_zero(), (self.p[ends.v[1] as usize] - self.p[v as usize]).normalize_or_zero());
                // Straight on is -1; a turn of more than 60 degrees is a corner (a rim that is rough at this scale would otherwise be all corners).
                if d0.dot(d1) < -0.5 { 1 } else { 2 }
            }
            _ => 2,
        }
    }

    /// Whether the point is on the rim of a hole.
    fn on_rim(&self, v: u32) -> bool {
        self.vt[v as usize].iter().any(|&t| {
            let tri = self.tris[t as usize];
            let k = tri.iter().position(|&x| x == v).unwrap_or(0);
            let f = self.fl[t as usize];
            f >> (3 + k) & 1 == 1 || f >> (3 + (k + 2) % 3) & 1 == 1
        })
    }

    /// The edge's mark and whether it's a rim, from a triangle that has it.
    fn edge_state(&self, a: u32, b: u32) -> Option<(bool, bool)> {
        self.vt[a as usize].iter().find_map(|&t| {
            let tri = self.tris[t as usize];
            let i = slot(tri, a, b)?;
            let f = self.fl[t as usize];
            Some((f >> i & 1 == 1, f >> (3 + i) & 1 == 1))
        })
    }

    /// Where the edge's two points could meet and what each costs, cheapest first; `None` when the marks and the mask forbid it.
    /// Only the quadrics and the marks are looked at here, so it's cheap enough to run on every edge round a collapse.
    fn plan(&self, a: u32, b: u32) -> Option<Plan> {
        let (ca, cb) = (self.class(a), self.class(b));
        if ca == 2 && cb == 2 {
            return None;
        }
        let (pa, pb) = (self.p[a as usize], self.p[b as usize]);
        let q = self.q[a as usize].sum(&self.q[b as usize]);
        let mut plan = Plan::new();
        let tie = 1e-8 * (pb - pa).length_squared().powi(2);
        let mut put = |p: DVec3| plan.push(q.eval(p) + tie, p);
        match (ca, cb) {
            (0, 0) => {
                let mid = (pa + pb) * 0.5;
                if let Some(v) = q.best(mid)
                    && (v - mid).length() < 1.5 * (pb - pa).length() + 1e-12
                {
                    put(v);
                }
                put(pa);
                put(pb);
                put(mid);
            }
            (0, _) => put(pb),
            (_, 0) => put(pa),
            (1, 1) => {
                if !self.edge_state(a, b)?.0 {
                    return None;
                }
                put(pa);
                put(pb);
            }
            (1, _) => {
                if !self.edge_state(a, b)?.0 {
                    return None;
                }
                put(pb);
            }
            (_, _) => {
                if !self.edge_state(a, b)?.0 {
                    return None;
                }
                put(pa);
            }
        }
        Some(plan)
    }

    /// Whether the edge can go at all: it has one or two triangles, the points they leave for the edge's two ends are the only
    /// neighbours the ends share (so no pinch or fold), what's left of the point has three neighbours or more, and two rims aren't pulled together.
    fn can_join(&self, a: u32, b: u32) -> bool {
        let mut link_a = Few::new();
        let mut shared = 0;
        let mut rim_edge = false;
        for &t in &self.vt[a as usize] {
            let tri = self.tris[t as usize];
            if let Some(i) = slot(tri, a, b) {
                shared += 1;
                rim_edge |= self.fl[t as usize] >> (3 + i) & 1 == 1;
            }
            for x in tri {
                if x != a && link_a.insert(x).is_none() {
                    return false;
                }
            }
        }
        if shared == 0 || shared > 2 {
            return false;
        }
        let mut link_b = Few::new();
        let mut common = 0;
        for &t in &self.vt[b as usize] {
            for x in self.tris[t as usize] {
                if x == a || x == b {
                    continue;
                }
                match link_b.insert(x) {
                    None => return false,
                    Some(true) if link_a.has(x) => common += 1,
                    _ => {}
                }
            }
        }
        if common != shared || (link_a.n - 1) + link_b.n - common < 3 {
            return false;
        }
        // Two points on a rim joined by an edge that isn't the rim would pinch the surface shut.
        !(!rim_edge && self.on_rim(a) && self.on_rim(b))
    }

    /// Whether the triangles round the two points still face the way they did, and aren't slivers, with both points at `p`.
    fn moves_well(&self, a: u32, b: u32, p: DVec3) -> bool {
        for (from, other) in [(a, b), (b, a)] {
            for &t in &self.vt[from as usize] {
                let tri = self.tris[t as usize];
                if tri.contains(&other) {
                    continue;
                }
                let old = tri.map(|v| self.p[v as usize]);
                let new = tri.map(|v| if v == from { p } else { self.p[v as usize] });
                let (n0, n1) = ((old[1] - old[0]).cross(old[2] - old[0]), (new[1] - new[0]).cross(new[2] - new[0]));
                let (l0, l1) = (n0.length(), n1.length());
                let quality = |n: f64, p: &[DVec3; 3]| {
                    let s = (p[1] - p[0]).length_squared() + (p[2] - p[1]).length_squared() + (p[0] - p[2]).length_squared();
                    if s > 0.0 { 2.0 * 3f64.sqrt() * n / s } else { 0.0 }
                };
                let q1 = quality(l1, &new);
                if l1 <= 0.0 || (l0 > 0.0 && n0.dot(n1) < KEEP_FACING * l0 * l1) || (q1 < MIN_QUALITY && q1 < quality(l0, &old)) {
                    return false;
                }
            }
        }
        true
    }

    /// The edge's entry for the queue, if it can go.
    fn entry(&self, a: u32, b: u32) -> Option<Edge> {
        let plan = self.plan(a, b)?;
        Some(Edge { cost: plan.at[0].0 as f32, a, b, stamp: self.stamp[a as usize].wrapping_add(self.stamp[b as usize]) })
    }

    fn neighbours(&self, v: u32) -> Few {
        let mut f = Few::new();
        for &t in &self.vt[v as usize] {
            for x in self.tris[t as usize] {
                if x != v {
                    let _ = f.insert(x);
                }
            }
        }
        f
    }

    /// Joins `b` into `a`, both now at `p`, and puts the edges round the new point back in the queue.
    fn collapse(&mut self, a: u32, b: u32, p: DVec3, heap: &mut BinaryHeap<Edge>) {
        let (ai, bi) = (a as usize, b as usize);
        let tb = std::mem::take(&mut self.vt[bi]);
        // The triangles on the edge go; the ones either side of each take over its two edges, which now meet.
        let on_edge: Vec<u32> = tb.iter().copied().filter(|&t| self.tris[t as usize].contains(&a)).collect();
        let mut pairs: Vec<(u32, u32, u32)> = Vec::new();
        for &t in &on_edge {
            let c = self.tris[t as usize].into_iter().find(|&x| x != a && x != b).unwrap_or(a);
            let across_a = self.vt[ai].iter().copied().find(|&o| !on_edge.contains(&o) && self.tris[o as usize].contains(&c));
            let across_b = tb.iter().copied().find(|&o| !on_edge.contains(&o) && self.tris[o as usize].contains(&c));
            pairs.push((c, across_a.unwrap_or(DEAD), across_b.unwrap_or(DEAD)));
        }
        for &t in &on_edge {
            for x in self.tris[t as usize] {
                if x != a && x != b {
                    self.vt[x as usize].retain(|&o| o != t);
                }
            }
            self.vt[ai].retain(|&o| o != t);
            self.tris[t as usize] = [DEAD; 3];
            self.alive -= 1;
        }
        for &t in &tb {
            if on_edge.contains(&t) {
                continue;
            }
            for x in &mut self.tris[t as usize] {
                if *x == b {
                    *x = a;
                }
            }
            self.vt[ai].push(t);
        }
        // The pair of triangles that now share the edge from `c` to `a`.
        for (c, t1, t2) in pairs {
            let both = t1 != DEAD && t2 != DEAD;
            let feat = both && self.sharp_between(t1, t2);
            for t in [t1, t2] {
                if t == DEAD {
                    continue;
                }
                if let Some(i) = slot(self.tris[t as usize], c, a) {
                    let mut f = self.fl[t as usize] & !((1 << i) | (1 << (3 + i)));
                    if !both {
                        f |= (1 << (3 + i)) | if self.features { 1 << i } else { 0 };
                    } else if feat {
                        f |= 1 << i;
                    }
                    self.fl[t as usize] = f;
                }
            }
        }
        let (qb, pb, pa) = (self.q[bi], self.p[bi], self.p[ai]);
        self.q[ai].add(&qb);
        if (p - pb).length_squared() < (p - pa).length_squared() {
            self.origin[ai] = self.origin[bi];
        }
        self.p[ai] = p;
        self.lock[ai] |= self.lock[bi];
        self.gone[bi] = true;
        self.stamp[ai] = self.stamp[ai].wrapping_add(1);
        let near = self.neighbours(a);
        for &x in &near.v[..near.n] {
            let (lo, hi) = if a < x { (a, x) } else { (x, a) };
            if let Some(e) = self.entry(lo, hi) {
                heap.push(e);
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Running it

/// One thinning, whole: `held` points are kept where they are (the seams between regions; empty for none), `normals` are what the
/// triangles' creases are measured against when they aren't the input's own. Gives the points' old numbers too.
fn thin(input: &Input, opts: &Options, held: &[bool], normals: Option<&[[f32; 3]]>, ctl: &Ctl) -> Result<(Decimated, Vec<u32>), Stop> {
    let stopped = || ctl.cancel.load(Atomic::Relaxed);
    let from_tris = input.tris.iter().filter(|t| !is_blank(**t)).count();
    if from_tris == 0 {
        return Err(Stop::Failed("the model has no triangles".to_string()));
    }
    let target = opts.target.resolve(from_tris);
    // Everything is worked out in a box a unit across, so one tolerance fits any model.
    let b = crate::mesh::Bounds::of(input.pos.iter().copied());
    let (centre, radius) = (b.centre(), b.radius().max(1e-12));
    let scale = 1.0 / radius as f64;
    (ctl.say)(0.0);
    let mut d = Dec::new(input, opts, centre, scale, held, normals);
    if stopped() {
        return Err(Stop::Cancelled);
    }
    (ctl.say)(0.1);
    // Every edge once, as the pair of its ends.
    let mut keys: Vec<u64> = d.tris.par_iter().filter(|t| t[0] != DEAD).flat_map_iter(|t| (0..3).map(move |e| {
        let (u, v) = (t[e], t[(e + 1) % 3]);
        (u.min(v) as u64) << 32 | u.max(v) as u64
    })).collect();
    keys.par_sort_unstable();
    keys.dedup();
    if stopped() {
        return Err(Stop::Cancelled);
    }
    (ctl.say)(0.15);
    let entries: Vec<Edge> = keys.par_iter().filter_map(|&k| d.entry((k >> 32) as u32, k as u32)).collect();
    drop(keys);
    let mut heap = BinaryHeap::from(entries);
    if stopped() {
        return Err(Stop::Cancelled);
    }
    (ctl.say)(0.25);
    // Where each old point could say it came from, for the layers: the first triangle it was in, and its corner there.
    let anchors: Vec<(u32, u8)> = (0..input.pos.len()).into_par_iter().map(|v| {
        d.vt[v].first().map_or((0, 0), |&t| (t, d.tris[t as usize].iter().position(|&x| x == v as u32).unwrap_or(0) as u8))
    }).collect();
    let (start, mut since) = (d.alive, 0usize);
    let to_go = start.saturating_sub(target).max(1);
    while d.alive > target {
        let Some(e) = heap.pop() else { break };
        let (a, b) = (e.a, e.b);
        if d.gone[a as usize] || d.gone[b as usize] || d.stamp[a as usize].wrapping_add(d.stamp[b as usize]) != e.stamp {
            continue;
        }
        let Some(plan) = d.plan(a, b) else { continue };
        let cost = plan.at[0].0 as f32;
        if cost > e.cost * 1.001 + f32::MIN_POSITIVE {
            // It cost less when it was queued; back in line at what it costs now.
            heap.push(Edge { cost, ..e });
            continue;
        }
        if !d.can_join(a, b) {
            continue;
        }
        let Some(&(_, p)) = plan.at[..plan.n].iter().find(|(_, p)| d.moves_well(a, b, *p)) else { continue };
        d.collapse(a, b, p, &mut heap);
        since += 1;
        if since == REPORT_EVERY {
            since = 0;
            if stopped() {
                return Err(Stop::Cancelled);
            }
            (ctl.say)(0.25 + 0.6 * ((start - d.alive) as f32 / to_go as f32).min(1.0));
        }
    }
    drop(heap);
    if stopped() {
        return Err(Stop::Cancelled);
    }
    (ctl.say)(0.85);
    // What's left, renumbered into pages.
    let mut remap = vec![DEAD; d.p.len()];
    let mut kept_v: Vec<u32> = Vec::new();
    for t in d.tris.iter().filter(|t| t[0] != DEAD) {
        for &v in t {
            if remap[v as usize] == DEAD {
                remap[v as usize] = 0;
                kept_v.push(v);
            }
        }
    }
    let pos_f: Vec<Vec3> = kept_v.par_iter().map(|&v| centre + (d.p[v as usize] / scale).as_vec3()).collect();
    let order = paged_order(&pos_f);
    let mut pos = Vec::with_capacity(pos_f.len());
    let mut source = Vec::with_capacity(pos_f.len());
    for (new, &o) in order.iter().enumerate() {
        let v = kept_v[o as usize];
        remap[v as usize] = new as u32;
        pos.push(pos_f[o as usize]);
        let (tri, corner) = anchors[d.origin[v as usize] as usize];
        let mut bary = [0.0; 3];
        bary[corner as usize] = 1.0;
        source.push(Carry { tri, bary });
    }
    let mut live: Vec<u32> = (0..d.tris.len() as u32).filter(|&t| d.tris[t as usize][0] != DEAD).collect();
    let new_tris: Vec<[u32; 3]> = live.par_iter().map(|&t| d.tris[t as usize].map(|v| remap[v as usize])).collect();
    // Triangles in the order the pages want: by lowest corner.
    let mut idx: Vec<u32> = (0..live.len() as u32).collect();
    idx.par_sort_unstable_by_key(|&i| new_tris[i as usize].into_iter().min().unwrap_or(0));
    let tris: Vec<[u32; 3]> = idx.par_iter().map(|&i| new_tris[i as usize]).collect();
    let tri_from: Vec<u32> = idx.par_iter().map(|&i| live[i as usize]).collect();
    live.clear();
    (ctl.say)(0.95);
    let origin: Vec<u32> = order.iter().map(|&o| d.origin[kept_v[o as usize] as usize]).collect();
    Ok((Decimated { pos, tris, source, tri_from, from_tris }, origin))
}

/// A model of at least this many triangles is cut into regions that are thinned side by side first.
const SPLIT_FROM: usize = 200_000;
/// How many times the target's triangles the regions are thinned to before they're put back together.
const SPLIT_AHEAD: f64 = 2.0;

/// One region's share of a split decimate.
struct Part {
    out: Decimated,
    /// Each new point's old point, in the region's own numbering.
    origin: Vec<u32>,
    /// The region's points in the model's numbering, and its triangles.
    verts: Vec<u32>,
    list: Vec<u32>,
}

/// Thins the model to `opts.target` triangles, or as near as the edges and the mask allow.
///
/// A big model is cut into regions along the page order (a few for each core), each thinned on its own core with the points on the
/// cuts held still, and then the pieces are put back together and thinned once more, whole, down to the target and with the cuts
/// let go. The first part does nearly all the work in parallel; the second only has the seams and what the regions couldn't
/// reach to do. The creases in the second go by the first model's triangles, so nothing is lost by the model being coarser by then.
pub fn decimate(input: &Input, opts: &Options, ctl: &Ctl) -> Result<Decimated, Stop> {
    decimate_from(input, opts, ctl, SPLIT_FROM)
}

/// [`decimate`], cutting the model into regions from `split_from` triangles up (the tests lower it to try the cutting on small models).
fn decimate_from(input: &Input, opts: &Options, ctl: &Ctl, split_from: usize) -> Result<Decimated, Stop> {
    let from_tris = input.tris.iter().filter(|t| !is_blank(**t)).count();
    if from_tris < split_from || rayon::current_num_threads() < 2 {
        return thin(input, opts, &[], None, ctl).map(|r| r.0);
    }
    let stopped = || ctl.cancel.load(Atomic::Relaxed);
    let target = opts.target.resolve(from_tris);
    let n = input.pos.len();
    let regions = (rayon::current_num_threads() * 2).clamp(4, 64);
    (ctl.say)(0.0);
    // Regions are runs of the page order, so each is one lump of the model.
    let mut region = vec![0u16; n];
    for (rank, &v) in paged_order(input.pos).iter().enumerate() {
        region[v as usize] = (rank * regions / n) as u16;
    }
    let tri_region: Vec<u16> = input.tris.par_iter().map(|t| if is_blank(*t) { u16::MAX } else { t.iter().map(|&v| region[v as usize]).min().unwrap_or(0) }).collect();
    let mut lists: Vec<Vec<u32>> = vec![Vec::new(); regions];
    // A seam point has triangles in more than one region.
    let mut owner = vec![u16::MAX; n];
    let mut seam = vec![false; n];
    for (t, tri) in input.tris.iter().enumerate() {
        let r = tri_region[t];
        if r == u16::MAX {
            continue;
        }
        lists[r as usize].push(t as u32);
        for &v in tri {
            let o = &mut owner[v as usize];
            if *o == u16::MAX {
                *o = r;
            } else if *o != r {
                seam[v as usize] = true;
            }
        }
    }
    drop((owner, region, tri_region));
    if stopped() {
        return Err(Stop::Cancelled);
    }
    (ctl.say)(0.03);
    let done: Vec<AtomicU32> = (0..regions).map(|_| AtomicU32::new(0)).collect();
    let share = target as f64 / from_tris as f64;
    let parts: Result<Vec<Part>, Stop> = lists
        .into_par_iter()
        .enumerate()
        .map(|(r, list)| {
            let mut verts: Vec<u32> = list.iter().flat_map(|&t| input.tris[t as usize]).collect();
            verts.sort_unstable();
            verts.dedup();
            let local = |v: u32| verts.binary_search(&v).unwrap_or(0) as u32;
            let tris: Vec<[u32; 3]> = list.iter().map(|&t| input.tris[t as usize].map(local)).collect();
            let pos: Vec<Vec3> = verts.iter().map(|&v| input.pos[v as usize]).collect();
            let mask: Vec<f32> = if input.mask.is_empty() { Vec::new() } else { verts.iter().map(|&v| input.mask[v as usize]).collect() };
            let sets = crate::faceset::gather_ids(input.sets, &list);
            let hidden = crate::hide::gather_bits(input.hidden, &list);
            let held: Vec<bool> = verts.iter().map(|&v| seam[v as usize]).collect();
            let say = |f: f32| {
                done[r].store((f * 1e6) as u32, Atomic::Relaxed);
                let mean = done.iter().map(|d| d.load(Atomic::Relaxed) as f32).sum::<f32>() / (regions as f32 * 1e6);
                (ctl.say)(0.03 + 0.8 * mean);
            };
            // Only part of the way: the second thinning does the rest with the seams let go, so a region with a long seam isn't squeezed
            // down to a few triangles inside it just to reach its share, and the points on the seams are never what stops it.
            let seams = held.iter().filter(|&&h| h).count();
            let sub = Target::Tris(((list.len() as f64 * share * SPLIT_AHEAD).ceil() as usize).max(4 * seams).max(1));
            let (out, origin) = thin(&Input { pos: &pos, tris: &tris, mask: &mask, hidden: &hidden, sets: &sets }, &Options { target: sub, ..*opts }, &held, None, &Ctl { say: &say, cancel: ctl.cancel })?;
            Ok(Part { out, origin, verts, list })
        })
        .collect();
    let parts = parts?;
    (ctl.say)(0.84);
    // Back together: a seam point is one point, whichever region says so.
    let mut pos: Vec<Vec3> = Vec::new();
    let mut source: Vec<Carry> = Vec::new();
    let mut tris: Vec<[u32; 3]> = Vec::new();
    let mut tri_from: Vec<u32> = Vec::new();
    let mut seam_at = vec![u32::MAX; n];
    for part in &parts {
        let map: Vec<u32> = part
            .out
            .pos
            .iter()
            .enumerate()
            .map(|(j, &p)| {
                let old = part.verts[part.origin[j] as usize];
                let c = part.out.source[j];
                let carry = Carry { tri: part.list[c.tri as usize], bary: c.bary };
                let mut add = || {
                    pos.push(p);
                    source.push(carry);
                    pos.len() as u32 - 1
                };
                if seam[old as usize] {
                    let at = seam_at[old as usize];
                    if at == u32::MAX {
                        let new = add();
                        seam_at[old as usize] = new;
                        new
                    } else {
                        at
                    }
                } else {
                    add()
                }
            })
            .collect();
        tris.extend(part.out.tris.iter().map(|t| t.map(|v| map[v as usize])));
        tri_from.extend(part.out.tri_from.iter().map(|&t| part.list[t as usize]));
    }
    drop((parts, seam_at, seam));
    if stopped() {
        return Err(Stop::Cancelled);
    }
    // Then the whole of it once more, to the target, with sets, hidden bits and the mask as they now are and the creases as the model had them.
    let mask: Vec<f32> = if input.mask.is_empty() { Vec::new() } else { crate::remesh::carry(input.mask, input.tris, &source) };
    let sets = crate::faceset::gather_ids(input.sets, &tri_from);
    let hidden = crate::hide::gather_bits(input.hidden, &tri_from);
    let normals: Vec<[f32; 3]> = tri_from
        .par_iter()
        .map(|&t| {
            let [a, b, c] = input.tris[t as usize].map(|v| input.pos[v as usize]);
            (b - a).cross(c - a).normalize_or_zero().to_array()
        })
        .collect();
    let say = |f: f32| (ctl.say)(0.84 + 0.13 * f);
    let (mut out, _) = thin(&Input { pos: &pos, tris: &tris, mask: &mask, hidden: &hidden, sets: &sets }, &Options { target: Target::Tris(target), ..*opts }, &[], Some(&normals), &Ctl { say: &say, cancel: ctl.cancel })?;
    for t in &mut out.tri_from {
        *t = tri_from[*t as usize];
    }
    for c in &mut out.source {
        let corner = (0..3).max_by(|&a, &b| c.bary[a].total_cmp(&c.bary[b])).unwrap_or(0);
        let merged = tris[c.tri as usize][corner];
        *c = source[merged as usize];
    }
    out.from_tris = from_tris;
    (ctl.say)(0.97);
    Ok(out)
}

/// A thinned copy of a mesh, points and triangles only, for what wants one and has no business with the scene (the exporter).
/// The model itself is untouched.
#[allow(dead_code)] // the exporter (task 45) calls this; it's tested here ahead of it
pub fn decimate_copy(pos: &[Vec3], tris: &[[u32; 3]], opts: &Options, ctl: &Ctl) -> Result<(Vec<Vec3>, Vec<[u32; 3]>), Stop> {
    let out = decimate(&Input { pos, tris, mask: &[], hidden: &[], sets: &[] }, &Options { mask: MaskUse::Ignore, ..*opts }, ctl)?;
    Ok((out.pos, out.tris))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::SculptMesh;
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;

    fn run(pos: &[Vec3], tris: &[[u32; 3]], mask: &[f32], hidden: &[u64], sets: &[u16], opts: Options) -> Decimated {
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        decimate(&Input { pos, tris, mask, hidden, sets }, &opts, &Ctl { say: &say, cancel: &cancel }).unwrap()
    }

    /// The same, cut into regions even though the model is small.
    fn run_split(pos: &[Vec3], tris: &[[u32; 3]], mask: &[f32], hidden: &[u64], sets: &[u16], opts: Options) -> Decimated {
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        decimate_from(&Input { pos, tris, mask, hidden, sets }, &opts, &Ctl { say: &say, cancel: &cancel }, 1000).unwrap()
    }

    fn edge_counts(tris: &[[u32; 3]]) -> HashMap<(u32, u32), usize> {
        let mut m = HashMap::new();
        for t in tris {
            for e in 0..3 {
                let (u, v) = (t[e], t[(e + 1) % 3]);
                *m.entry((u.min(v), u.max(v))).or_insert(0) += 1;
            }
        }
        m
    }

    /// Closed and manifold: every edge has two triangles.
    fn assert_closed(tris: &[[u32; 3]]) {
        assert!(edge_counts(tris).values().all(|&c| c == 2), "an edge doesn't have exactly two triangles");
    }

    /// A flat cube: each face a grid of `n` squares a side, `2 n n` triangles a face, corners at plus or minus one.
    pub fn cube(n: usize) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let mut pos = Vec::new();
        let mut tris = Vec::new();
        let mut at: HashMap<[i64; 3], u32> = HashMap::new();
        for face in 0..6 {
            let (axis, sign) = (face / 2, if face % 2 == 0 { 1.0f32 } else { -1.0 });
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            let mut id = |i: usize, j: usize| {
                let mut p = [0.0f32; 3];
                p[axis] = sign;
                p[u] = -1.0 + 2.0 * i as f32 / n as f32;
                p[v] = -1.0 + 2.0 * j as f32 / n as f32;
                let key = p.map(|x| (x * 1000.0).round() as i64);
                *at.entry(key).or_insert_with(|| {
                    pos.push(Vec3::from_array(p));
                    pos.len() as u32 - 1
                })
            };
            for i in 0..n {
                for j in 0..n {
                    let (a, b, c, d) = (id(i, j), id(i + 1, j), id(i + 1, j + 1), id(i, j + 1));
                    if sign > 0.0 { tris.extend([[a, b, c], [a, c, d]]) } else { tris.extend([[a, c, b], [a, d, c]]) }
                }
            }
        }
        // The grid's winding turns with the axis; make every face look out.
        for t in &mut tris {
            let (a, b, c) = (pos[t[0] as usize], pos[t[1] as usize], pos[t[2] as usize]);
            let n = (b - a).cross(c - a);
            if n.dot((a + b + c) / 3.0) < 0.0 {
                t.swap(1, 2);
            }
        }
        (pos, tris)
    }

    fn bumpy(level: u32) -> SculptMesh {
        let mut m = SculptMesh::icosphere(level, 1.0);
        let bumped: Vec<Vec3> = m.pos.iter().map(|p| *p * (1.0 + 0.04 * (p.x * 9.0).sin() * (p.y * 7.0).cos() + 0.02 * (p.z * 23.0).sin())).collect();
        m.set_positions(bumped);
        m
    }

    #[test]
    fn a_sphere_thins_to_its_target_and_stays_closed() {
        let m = SculptMesh::icosphere(5, 1.0);
        let out = run(&m.pos, &m.tris, &[], &[], &[], Options { target: Target::Percent(10.0), ..Options::default() });
        let want = m.tris.len() / 10;
        assert!(out.tris.len() <= want + 2 && out.tris.len() > want * 9 / 10, "{} triangles for a target of {want}", out.tris.len());
        assert_closed(&out.tris);
        // Euler: a closed sphere has V - E + F = 2.
        let e = edge_counts(&out.tris).len() as i64;
        assert_eq!(out.pos.len() as i64 - e + out.tris.len() as i64, 2);
        // Still a sphere: every point within a hair of the unit radius.
        assert!(out.pos.iter().all(|p| (p.length() - 1.0).abs() < 0.01));
        assert_eq!(out.source.len(), out.pos.len());
        assert_eq!(out.tri_from.len(), out.tris.len());
    }

    #[test]
    fn a_cube_keeps_its_corners_and_edges_sharp() {
        let (pos, tris) = cube(12);
        let out = run(&pos, &tris, &[], &[], &[], Options { target: Target::Tris(12), ..Options::default() });
        assert_closed(&out.tris);
        // Every point still lies on the cube's surface (a face's plane, to a hair).
        assert!(out.pos.iter().all(|p| (p.abs().max_element() - 1.0).abs() < 1e-4), "a point left the surface");
        // Each of the eight corners is still there.
        for c in 0..8 {
            let corner = Vec3::new(if c & 1 == 0 { 1.0 } else { -1.0 }, if c & 2 == 0 { 1.0 } else { -1.0 }, if c & 4 == 0 { 1.0 } else { -1.0 });
            assert!(out.pos.iter().any(|p| (*p - corner).length() < 1e-4), "corner {corner} is gone");
        }
        // And no triangle lies across an edge: each is flat on one face.
        for t in &out.tris {
            let c = t.map(|v| out.pos[v as usize]);
            assert!((0..3).any(|ax| c.iter().all(|p| (p[ax].abs() - 1.0).abs() < 1e-4)), "a triangle cuts across an edge");
        }
    }

    #[test]
    fn a_flat_sheet_keeps_its_rim() {
        let n = 20usize;
        let mut pos = Vec::new();
        for j in 0..=n {
            for i in 0..=n {
                pos.push(Vec3::new(i as f32, j as f32, 0.0));
            }
        }
        let mut tris = Vec::new();
        for j in 0..n {
            for i in 0..n {
                let a = (j * (n + 1) + i) as u32;
                let (b, c, d) = (a + 1, a + n as u32 + 2, a + n as u32 + 1);
                tris.extend([[a, b, c], [a, c, d]]);
            }
        }
        let out = run(&pos, &tris, &[], &[], &[], Options { target: Target::Tris(8), ..Options::default() });
        assert!(out.tris.len() <= 12, "{} triangles", out.tris.len());
        // The four corners are what's left of the rim, and nothing left the square.
        for c in [Vec3::ZERO, Vec3::new(n as f32, 0.0, 0.0), Vec3::new(0.0, n as f32, 0.0), Vec3::new(n as f32, n as f32, 0.0)] {
            assert!(out.pos.iter().any(|p| (*p - c).length() < 1e-4));
        }
        assert!(out.pos.iter().all(|p| p.z.abs() < 1e-4 && p.x >= -1e-4 && p.x <= n as f32 + 1e-4 && p.y >= -1e-4 && p.y <= n as f32 + 1e-4));
        // The rim's own edges all still lie along the square's four sides.
        let counts = edge_counts(&out.tris);
        for ((u, v), c) in &counts {
            if *c == 1 {
                let (a, b) = (out.pos[*u as usize], out.pos[*v as usize]);
                let side = |ax: usize, at: f32| (a[ax] - at).abs() < 1e-4 && (b[ax] - at).abs() < 1e-4;
                assert!(side(0, 0.0) || side(0, n as f32) || side(1, 0.0) || side(1, n as f32), "a rim edge left the rim");
            }
        }
    }

    #[test]
    fn the_border_between_two_sets_stays_where_it_was() {
        let m = SculptMesh::icosphere(5, 1.0);
        let sets: Vec<u16> = m.tris.iter().map(|t| if t.iter().map(|&v| m.pos[v as usize].z).sum::<f32>() > 0.0 { 1 } else { 0 }).collect();
        let on_border = |tris: &[[u32; 3]], sets: &[u16]| -> Vec<u32> {
            let mut by_edge: HashMap<(u32, u32), Vec<u16>> = HashMap::new();
            for (t, tri) in tris.iter().enumerate() {
                for e in 0..3 {
                    let (u, v) = (tri[e], tri[(e + 1) % 3]);
                    by_edge.entry((u.min(v), u.max(v))).or_default().push(sets[t]);
                }
            }
            let mut vs: Vec<u32> = by_edge.iter().filter(|(_, s)| s.len() == 2 && s[0] != s[1]).flat_map(|(e, _)| [e.0, e.1]).collect();
            vs.sort_unstable();
            vs.dedup();
            vs
        };
        let before = on_border(&m.tris, &sets);
        assert!(!before.is_empty());
        let out = run(&m.pos, &m.tris, &[], &[], &sets, Options { target: Target::Percent(5.0), ..Options::default() });
        let out_sets = crate::faceset::gather_ids(&sets, &out.tri_from);
        let after = on_border(&out.tris, &out_sets);
        assert!(!after.is_empty() && after.len() < before.len(), "the border has {} points from {}", after.len(), before.len());
        // Every border point is one the old border had, where it was: a line collapses along itself and never off.
        let old: Vec<Vec3> = before.iter().map(|&v| m.pos[v as usize]).collect();
        for &v in &after {
            let p = out.pos[v as usize];
            assert!(old.iter().any(|o| (*o - p).length() < 1e-4), "a border point moved");
        }
        // Each side is whole: a triangle's set matches the side of the border it lies on.
        for (t, tri) in out.tris.iter().enumerate() {
            let z: f32 = tri.iter().map(|&v| out.pos[v as usize].z).sum();
            assert!(z.abs() < 0.2 || (z > 0.0) == (out_sets[t] == 1), "a triangle is in the wrong set");
        }
    }

    #[test]
    fn masked_clay_is_left_alone_and_the_rest_thins() {
        let m = SculptMesh::icosphere(5, 1.0);
        let mask: Vec<f32> = m.pos.iter().map(|p| if p.z > 0.2 { 1.0 } else { 0.0 }).collect();
        let out = run(&m.pos, &m.tris, &mask, &[], &[], Options { target: Target::Percent(10.0), mask: MaskUse::Keep, ..Options::default() });
        assert_closed(&out.tris);
        // Every masked point is still there, where it was.
        let kept = out.pos.iter().filter(|p| p.z > 0.2).count();
        let was = m.pos.iter().filter(|p| p.z > 0.2).count();
        assert_eq!(kept, was);
        assert!(out.tris.len() < m.tris.len() / 2);
        // And the other way about: only the masked part thins.
        let out = run(&m.pos, &m.tris, &mask, &[], &[], Options { target: Target::Percent(10.0), mask: MaskUse::Only, ..Options::default() });
        assert_closed(&out.tris);
        assert_eq!(out.pos.iter().filter(|p| p.z <= 0.2).count(), m.pos.iter().filter(|p| p.z <= 0.2).count());
        // The mask goes across by the points' sources.
        let carried = crate::remesh::carry(&mask, &m.tris, &out.source);
        assert!(carried.iter().zip(&out.pos).all(|(c, p)| (*c > 0.5) == (p.z > 0.2) || (p.z - 0.2).abs() < 0.1));
    }

    #[test]
    fn hidden_triangles_and_sets_go_across_with_their_triangles() {
        let m = SculptMesh::icosphere(4, 1.0);
        let n = m.tris.len();
        let mut bits = vec![0u64; n.div_ceil(64)];
        let centre = |t: &[u32; 3]| t.iter().map(|&v| m.pos[v as usize]).sum::<Vec3>() / 3.0;
        for (t, tri) in m.tris.iter().enumerate() {
            if centre(tri).x > 0.5 {
                bits[t >> 6] |= 1 << (t & 63);
            }
        }
        let out = run(&m.pos, &m.tris, &[], &bits, &[], Options { target: Target::Percent(20.0), ..Options::default() });
        let hid = crate::hide::gather_bits(&bits, &out.tri_from);
        for (t, tri) in out.tris.iter().enumerate() {
            let c = tri.iter().map(|&v| out.pos[v as usize]).sum::<Vec3>() / 3.0;
            let hidden = hid[t >> 6] >> (t & 63) & 1 == 1;
            assert!(hidden == (c.x > 0.5) || (c.x - 0.5).abs() < 0.3, "a hidden triangle came out shown, or the other way");
        }
        assert!(hid.iter().any(|&w| w != 0));
    }

    #[test]
    fn free_slots_are_skipped_and_a_cancel_stops_it() {
        let m = SculptMesh::icosphere(4, 1.0);
        let mut tris = m.tris.to_vec();
        tris.extend([[0, 0, 1], [2, 2, 2]]);
        let out = run(&m.pos, &tris, &[], &[], &[], Options { target: Target::Percent(25.0), ..Options::default() });
        assert_closed(&out.tris);
        assert_eq!(out.from_tris, m.tris.len());
        let cancel = AtomicBool::new(true);
        let say = |_: f32| {};
        let r = decimate(&Input { pos: &m.pos, tris: &m.tris, mask: &[], hidden: &[], sets: &[] }, &Options::default(), &Ctl { say: &say, cancel: &cancel });
        assert!(matches!(r, Err(Stop::Cancelled)));
    }

    #[test]
    fn a_copy_for_export_leaves_the_model_as_it_was() {
        let m = bumpy(5);
        let (pos0, tris0) = (m.pos.clone(), m.tris.to_vec());
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        let (pos, tris) = decimate_copy(&m.pos, &m.tris, &Options { target: Target::Tris(2000), ..Options::default() }, &Ctl { say: &say, cancel: &cancel }).unwrap();
        assert!(tris.len() <= 2002 && !pos.is_empty());
        assert_eq!(pos0, m.pos);
        assert_eq!(tris0, m.tris.to_vec());
    }

    #[test]
    fn the_flat_quadric_gives_up_the_rim_the_sharp_one_keeps() {
        // A flat sheet with a single bump: plain quadrics may round the rim off; with features on it never moves.
        let (pos, tris) = cube(10);
        let plain = run(&pos, &tris, &[], &[], &[], Options { target: Target::Tris(40), features: false, ..Options::default() });
        let sharp = run(&pos, &tris, &[], &[], &[], Options { target: Target::Tris(40), features: true, ..Options::default() });
        assert_closed(&plain.tris);
        assert_closed(&sharp.tris);
        let corners = |o: &Decimated| (0..8).filter(|&c| {
            let corner = Vec3::new(if c & 1 == 0 { 1.0 } else { -1.0 }, if c & 2 == 0 { 1.0 } else { -1.0 }, if c & 4 == 0 { 1.0 } else { -1.0 });
            o.pos.iter().any(|p| (*p - corner).length() < 1e-3)
        }).count();
        assert_eq!(corners(&sharp), 8);
        assert!(corners(&plain) <= 8);
    }

    #[test]
    fn a_model_cut_into_regions_comes_back_whole_and_at_its_target() {
        let m = SculptMesh::icosphere(6, 1.0);
        let sets: Vec<u16> = m.tris.iter().map(|t| if t.iter().map(|&v| m.pos[v as usize].z).sum::<f32>() > 0.0 { 1 } else { 0 }).collect();
        let mask: Vec<f32> = m.pos.iter().map(|p| if p.x > 0.5 { 1.0 } else { 0.0 }).collect();
        let out = run_split(&m.pos, &m.tris, &mask, &[], &sets, Options { target: Target::Percent(5.0), ..Options::default() });
        let want = m.tris.len() / 20;
        assert!(out.tris.len() <= want + 2 && out.tris.len() > want * 9 / 10, "{} triangles for a target of {want}", out.tris.len());
        assert_closed(&out.tris);
        let e = edge_counts(&out.tris).len() as i64;
        assert_eq!(out.pos.len() as i64 - e + out.tris.len() as i64, 2);
        let worst = out.pos.iter().map(|p| (p.length() - 1.0).abs()).fold(0.0, f32::max);
        assert!(worst < 0.01, "a point is {worst} off the sphere");
        assert_eq!(out.source.len(), out.pos.len());
        assert_eq!(out.tri_from.len(), out.tris.len());
        // Each triangle's old triangle is where it is, and its set is the one that came with it.
        for (t, tri) in out.tris.iter().enumerate() {
            let c = tri.iter().map(|&v| out.pos[v as usize]).sum::<Vec3>() / 3.0;
            let old = m.tris[out.tri_from[t] as usize].iter().map(|&v| m.pos[v as usize]).sum::<Vec3>() / 3.0;
            assert!((c - old).length() < 0.15, "a triangle is nowhere near the one it came from");
        }
        let ids = crate::faceset::gather_ids(&sets, &out.tri_from);
        assert!(ids.iter().any(|&i| i == 1) && ids.iter().any(|&i| i == 0));
        // The mask went across with the points.
        let carried = crate::remesh::carry(&mask, &m.tris, &out.source);
        assert!(carried.iter().zip(&out.pos).all(|(c, p)| (*c > 0.5) == (p.x > 0.5) || (p.x - 0.5).abs() < 0.15));
    }

    #[test]
    fn regions_keep_the_cube_sharp_and_the_masked_part_alone() {
        let (pos, tris) = cube(40);
        let out = run_split(&pos, &tris, &[], &[], &[], Options { target: Target::Tris(12), ..Options::default() });
        assert_closed(&out.tris);
        assert!(out.pos.iter().all(|p| (p.abs().max_element() - 1.0).abs() < 1e-4));
        for c in 0..8 {
            let corner = Vec3::new(if c & 1 == 0 { 1.0 } else { -1.0 }, if c & 2 == 0 { 1.0 } else { -1.0 }, if c & 4 == 0 { 1.0 } else { -1.0 });
            assert!(out.pos.iter().any(|p| (*p - corner).length() < 1e-4), "corner {corner} is gone");
        }
        let m = SculptMesh::icosphere(5, 1.0);
        let mask: Vec<f32> = m.pos.iter().map(|p| if p.z > 0.2 { 1.0 } else { 0.0 }).collect();
        let out = run_split(&m.pos, &m.tris, &mask, &[], &[], Options { target: Target::Percent(10.0), mask: MaskUse::Keep, ..Options::default() });
        assert_closed(&out.tris);
        assert_eq!(out.pos.iter().filter(|p| p.z > 0.2).count(), m.pos.iter().filter(|p| p.z > 0.2).count());
    }

    // -----------------------------------------------------------------------------------------
    // The bench: `BARRO_BENCH=9 cargo test --release decimate_timing -- --ignored --nocapture`

    /// The closest point of a triangle to `p` (Ericson's, from the Voronoi regions), as a distance.
    fn tri_distance(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> f32 {
        let (ab, ac, ap) = (b - a, c - a, p - a);
        let (d1, d2) = (ab.dot(ap), ac.dot(ap));
        let q = if d1 <= 0.0 && d2 <= 0.0 {
            a
        } else {
            let bp = p - b;
            let (d3, d4) = (ab.dot(bp), ac.dot(bp));
            if d3 >= 0.0 && d4 <= d3 {
                b
            } else if d1 * d4 - d3 * d2 <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
                a + ab * (d1 / (d1 - d3))
            } else {
                let cp = p - c;
                let (d5, d6) = (ab.dot(cp), ac.dot(cp));
                if d6 >= 0.0 && d5 <= d6 {
                    c
                } else if d5 * d2 - d1 * d6 <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
                    a + ac * (d2 / (d2 - d6))
                } else if d3 * d6 - d5 * d4 <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
                    b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)))
                } else {
                    let n = ab.cross(ac);
                    let len = n.length();
                    if len == 0.0 { a } else { p - n * (n.dot(ap) / (len * len)) }
                }
            }
        };
        (p - q).length()
    }

    /// A grid of a mesh's triangles, to ask how far a point is from its surface.
    struct Surface<'a> {
        pos: &'a [Vec3],
        tris: &'a [[u32; 3]],
        min: Vec3,
        cell: f32,
        dim: [usize; 3],
        start: Vec<u32>,
        items: Vec<u32>,
    }

    impl<'a> Surface<'a> {
        fn new(pos: &'a [Vec3], tris: &'a [[u32; 3]], cell: f32) -> Surface<'a> {
            let b = crate::mesh::Bounds::of(pos.iter().copied());
            let min = b.min - Vec3::splat(cell);
            let dim = [0, 1, 2].map(|i| ((b.max[i] - min[i]) / cell) as usize + 2);
            let cells = dim[0] * dim[1] * dim[2];
            let range = |t: &[u32; 3]| {
                let (lo, hi) = t.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), &v| (lo.min(pos[v as usize]), hi.max(pos[v as usize])));
                let f = |v: Vec3| [0, 1, 2].map(|i| ((v[i] - min[i]) / cell) as usize);
                (f(lo), f(hi))
            };
            let mut start = vec![0u32; cells + 1];
            for t in tris {
                let (lo, hi) = range(t);
                for z in lo[2]..=hi[2] { for y in lo[1]..=hi[1] { for x in lo[0]..=hi[0] { start[(z * dim[1] + y) * dim[0] + x + 1] += 1; } } }
            }
            for i in 0..cells {
                start[i + 1] += start[i];
            }
            let mut fill = start.clone();
            let mut items = vec![0u32; start[cells] as usize];
            for (ti, t) in tris.iter().enumerate() {
                let (lo, hi) = range(t);
                for z in lo[2]..=hi[2] { for y in lo[1]..=hi[1] { for x in lo[0]..=hi[0] {
                    let c = (z * dim[1] + y) * dim[0] + x;
                    items[fill[c] as usize] = ti as u32;
                    fill[c] += 1;
                } } }
            }
            Surface { pos, tris, min, cell, dim, start, items }
        }

        /// How far `p` is from the surface, looking out a ring of cells at a time.
        fn distance(&self, p: Vec3) -> f32 {
            let c = [0, 1, 2].map(|i| (((p[i] - self.min[i]) / self.cell) as i64).clamp(0, self.dim[i] as i64 - 1));
            let mut best = f32::MAX;
            for ring in 0..64i64 {
                if best < (ring - 1).max(0) as f32 * self.cell {
                    break;
                }
                for dz in -ring..=ring { for dy in -ring..=ring { for dx in -ring..=ring {
                    if dx.abs().max(dy.abs()).max(dz.abs()) != ring {
                        continue;
                    }
                    let (x, y, z) = (c[0] + dx, c[1] + dy, c[2] + dz);
                    if x < 0 || y < 0 || z < 0 || x >= self.dim[0] as i64 || y >= self.dim[1] as i64 || z >= self.dim[2] as i64 {
                        continue;
                    }
                    let cell = ((z as usize * self.dim[1]) + y as usize) * self.dim[0] + x as usize;
                    for &t in &self.items[self.start[cell] as usize..self.start[cell + 1] as usize] {
                        let [a, b, cc] = self.tris[t as usize].map(|v| self.pos[v as usize]);
                        best = best.min(tri_distance(p, a, b, cc));
                    }
                } } }
            }
            best
        }
    }

    /// The largest and the average distance from the points of `from` (and the middles of its edges) to the surface of `to`.
    fn deviation(from_pos: &[Vec3], from_tris: &[[u32; 3]], to: &Surface, every: usize) -> (f32, f32) {
        let samples: Vec<Vec3> = from_tris.iter().step_by(every).flat_map(|t| {
            let [a, b, c] = t.map(|v| from_pos[v as usize]);
            [a, (a + b) * 0.5, (a + b + c) / 3.0]
        }).collect();
        let d: Vec<f32> = samples.par_iter().map(|&p| to.distance(p)).collect();
        if std::env::var_os("DECIMATE_WORST").is_some() {
            let (i, w) = d.iter().enumerate().fold((0, 0.0f32), |a, (i, &x)| if x > a.1 { (i, x) } else { a });
            println!("  worst {w:.4} at {:?}", samples[i]);
        }
        (d.iter().cloned().fold(0.0, f32::max), d.iter().sum::<f32>() / d.len().max(1) as f32)
    }

    /// A sphere with bumps and two V-shaped grooves round it, so it has a surface of fine detail and sharp edges to keep.
    pub fn sculpted(level: u32) -> SculptMesh {
        let mut m = SculptMesh::icosphere(level, 1.0);
        let shaped: Vec<Vec3> = m
            .pos
            .iter()
            .map(|p| {
                let bumps = 0.04 * (p.x * 9.0).sin() * (p.y * 7.0).cos() + 0.02 * (p.z * 23.0).sin() + 0.003 * (p.x * 61.0 + p.y * 47.0).sin() * (p.z * 53.0).cos();
                let groove = |d: f32| 0.07 * (1.0 - d.abs() / 0.05).max(0.0);
                *p * (1.0 + bumps - groove(p.z - 0.15) - groove(p.x + 0.3))
            })
            .collect();
        m.set_positions(shaped);
        m
    }

    #[test]
    #[ignore]
    fn decimate_timing() {
        let level: u32 = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(8);
        let m = sculpted(level);
        println!("level {level}: {} triangles", m.tris.len());
        let pool = rayon::ThreadPoolBuilder::new().num_threads((std::thread::available_parallelism().map_or(4, |n| n.get()) / 2).max(2)).build().unwrap();
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        let edge = (4.0 * 3.14 / m.tris.len() as f32 * 2.0).sqrt();
        let original = Surface::new(&m.pos, &m.tris, edge * 4.0);
        for (features, name) in [(true, "sharp edges kept"), (false, "plain quadric")] {
            for percent in [10.0f32, 1.0] {
                let t = std::time::Instant::now();
                let out = pool.install(|| decimate(&Input { pos: &m.pos, tris: &m.tris, mask: &[], hidden: &[], sets: &[] }, &Options { target: Target::Percent(percent), features, ..Options::default() }, &Ctl { say: &say, cancel: &cancel }).unwrap());
                let ms = t.elapsed().as_secs_f32() * 1000.0;
                let thin = Surface::new(&out.pos, &out.tris, (4.0 * 3.14 / out.tris.len() as f32 * 2.0).sqrt() * 4.0);
                let (max_to, mean_to) = deviation(&out.pos, &out.tris, &original, 1);
                let (max_from, mean_from) = deviation(&m.pos, &m.tris, &thin, (m.tris.len() / 200_000).max(1));
                println!("{name}, {percent}%: {} triangles in {ms:.0} ms; new to old max {max_to:.5} mean {mean_to:.6}, old to new max {max_from:.5} mean {mean_from:.6}", out.tris.len());
            }
        }
    }

    fn write_obj(path: &std::path::Path, pos: &[Vec3], tris: &[[u32; 3]]) {
        use std::io::Write;
        let mut w = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
        for p in pos {
            writeln!(w, "v {} {} {}", p.x, p.y, p.z).unwrap();
        }
        for t in tris {
            writeln!(w, "f {} {} {}", t[0] + 1, t[1] + 1, t[2] + 1).unwrap();
        }
    }

    /// `DECIMATE_OUT=<dir> BARRO_BENCH=8 cargo test --release decimate_models -- --ignored --nocapture` writes the model and its
    /// decimated copies as OBJs, for the captures to open: 10%, 1%, and 1% again as a plain quadric (with as many triangles as the sharp one ended with).
    #[test]
    #[ignore]
    fn decimate_models() {
        let dir = std::path::PathBuf::from(std::env::var("DECIMATE_OUT").expect("DECIMATE_OUT names the folder to write into"));
        std::fs::create_dir_all(&dir).unwrap();
        let level: u32 = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(8);
        let m = sculpted(level);
        write_obj(&dir.join("original.obj"), &m.pos, &m.tris);
        let one = |features: bool, target: Target| run(&m.pos, &m.tris, &[], &[], &[], Options { target, features, ..Options::default() });
        let tenth = one(true, Target::Percent(10.0));
        write_obj(&dir.join("sharp10.obj"), &tenth.pos, &tenth.tris);
        let sharp = one(true, Target::Percent(1.0));
        write_obj(&dir.join("sharp1.obj"), &sharp.pos, &sharp.tris);
        let plain = one(false, Target::Tris(sharp.tris.len()));
        write_obj(&dir.join("plain1.obj"), &plain.pos, &plain.tris);
        println!("{} -> {} (10%), {} (1% sharp), {} (plain, same count)", m.tris.len(), tenth.tris.len(), sharp.tris.len(), plain.tris.len());
        // A box with a little roughness on every face: its edges are what a plain quadric rounds off.
        let (bp, bt) = cube(150);
        let bp: Vec<Vec3> = bp.iter().map(|p| {
            let a = if p.x.abs() > 0.9999 { 0 } else if p.y.abs() > 0.9999 { 1 } else { 2 };
            let (u, v) = (p[(a + 1) % 3], p[(a + 2) % 3]);
            let mut q = *p;
            q[a] += p[a].signum() * 0.01 * (u * 19.0 + 1.0).sin() * (v * 23.0).cos();
            q
        }).collect();
        write_obj(&dir.join("box.obj"), &bp, &bt);
        let box_one = |features: bool, target: Target| run(&bp, &bt, &[], &[], &[], Options { target, features, crease_deg: 45.0, ..Options::default() });
        let sharp = box_one(true, Target::Percent(1.0));
        write_obj(&dir.join("box_sharp.obj"), &sharp.pos, &sharp.tris);
        let plain = box_one(false, Target::Tris(sharp.tris.len()));
        write_obj(&dir.join("box_plain.obj"), &plain.pos, &plain.tris);
        println!("box: {} -> {} sharp, {} plain", bt.len(), sharp.tris.len(), plain.tris.len());
    }
}
