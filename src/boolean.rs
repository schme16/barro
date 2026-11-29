//! Booleans between two models: join, subtract and intersect, made exactly from the triangles, with no voxels in it.
//!
//! The second model is nudged a hair first (grown by about three parts in a hundred thousand, and shifted by a third of that, a
//! different way each try), so that no face of one lies flat on a face of the other and no point of one sits on the other's surface.
//! Two cubes sharing a face, or a box cut flush with a side of another, are the usual case in blocking out, and with them pushed apart
//! by a hair every question below has one honest answer. Growing, rather than only shifting, is what keeps a flush cut open: the cutter's
//! face lands just outside the model's, not just inside it, where it would leave a skin a hair thick.
//!
//! 1. Both models go on a grid of whole numbers (2^26 steps across their joint box, finer than a float), and every test below is exact
//!    on it (`i128`), so none of it is a matter of rounding.
//! 2. Pairs of triangles, one from each, whose boxes meet are found through a tree (`Tree`), and each pair is told apart: do they cross,
//!    and where. Where one triangle's edge goes through the other triangle is a **point**, named by the edge (its two ends in number order)
//!    and the triangle it goes through, so the two triangles that share the edge find the very same point, and so do all the pairs it is in.
//!    A crossing pair has exactly two such points, which are the ends of the **seam** segment between them.
//! 3. Each triangle with seam segments in it is split along them (`boolcdt.rs`), the points on its sides in order, the other points
//!    inside. The two triangles that share a side have the same points on it, so the pieces fit.
//! 4. The pieces are joined into **regions** (across every edge that isn't the seam), and each region is told inside or outside the
//!    other model by the winding number (`winding.rs`) at its biggest piece. A region never has to be told from the seam's two sides.
//! 5. Join keeps what is outside the other model, subtract keeps the first's outside and the second's inside turned inside out, and
//!    intersect keeps what is inside. The seam's own triangles go in a face set of their own.
//!
//! The result is checked closed (each edge used once each way) when the two models were, and a try that isn't is made again nudged
//! another way. What the models carry goes with the pieces: the mask by the point (a point the seam makes takes what lies between
//! the two ends of the edge), face sets and hidden triangles by the triangle each piece was cut from.

use std::sync::atomic::{AtomicBool, Ordering};

use glam::{Affine3A, DVec3, Vec3};
use rayon::prelude::*;

use crate::boolcdt::{self, Spec};
use crate::cutparts::{Input, Part};
use crate::remesh::{Ctl, Stop};
use crate::winding::Winding;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    Join,
    Subtract,
    Intersect,
}

impl Op {
    pub const ALL: [Op; 3] = [Op::Join, Op::Subtract, Op::Intersect];

    pub fn name(self) -> &'static str {
        match self {
            Op::Join => "Join",
            Op::Subtract => "Subtract",
            Op::Intersect => "Intersect",
        }
    }

    pub fn tip(self) -> &'static str {
        match self {
            Op::Join => "Both as one: what's inside either",
            Op::Subtract => "The first with the second taken out of it",
            Op::Intersect => "Only where both are: what's inside the two",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub op: Op,
    /// The face set the seam's triangles are put in (0: none).
    pub seam_set: u16,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Report {
    /// Pairs of triangles that cross.
    pub pairs: usize,
    /// Triangles split along the seam, in the first and in the second.
    pub split_a: usize,
    pub split_b: usize,
    /// Triangles the seam gives, on the side that stays.
    pub seam_tris: usize,
    /// Tries it took.
    pub tries: usize,
}

pub struct Output {
    pub part: Part,
    pub report: Report,
    /// The seam: the ends of each of its segments.
    pub seam: Vec<[Vec3; 2]>,
}

/// The second model in the first's own space, ready for `run`: its points moved through `m`, and its triangles turned over when the move
/// mirrors it (a negative scale turns a model inside out).
pub fn into_frame(pos: &[Vec3], tris: &[[u32; 3]], m: Affine3A) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let moved: Vec<Vec3> = pos.par_iter().map(|p| m.transform_point3(*p)).collect();
    let mirrored = m.matrix3.determinant() < 0.0;
    let tris = if mirrored { tris.par_iter().map(|t| [t[0], t[2], t[1]]).collect() } else { tris.to_vec() };
    (moved, tris)
}

// -- the grid -------------------------------------------------------------------------------------------------------------------------

type I3 = [i64; 3];

const STEPS: f64 = (1u64 << 26) as f64;

fn sub(a: I3, b: I3) -> [i128; 3] {
    [(a[0] - b[0]) as i128, (a[1] - b[1]) as i128, (a[2] - b[2]) as i128]
}

fn cross(a: [i128; 3], b: [i128; 3]) -> [i128; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: [i128; 3], b: [i128; 3]) -> i128 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Which side of the plane through a, b and c the point d is on: 1, -1, or 0 when it is on it.
fn o3(a: I3, b: I3, c: I3, d: I3) -> i32 {
    dot(sub(a, d), cross(sub(b, d), sub(c, d))).signum() as i32
}

/// One model on the grid.
struct Side {
    /// 0 for the first model, 1 for the second.
    id: u8,
    pos: Vec<Vec3>,
    tris: Vec<[u32; 3]>,
    q: Vec<I3>,
    /// Triangles with three different corners (the rest are blank slots).
    live: Vec<bool>,
}

struct Grid {
    centre: DVec3,
    step: f64,
}

impl Grid {
    fn of(a: &[Vec3], b: &[Vec3]) -> Grid {
        let (mut lo, mut hi) = (DVec3::splat(f64::MAX), DVec3::splat(f64::MIN));
        for p in a.iter().chain(b) {
            if p.is_finite() {
                lo = lo.min(p.as_dvec3());
                hi = hi.max(p.as_dvec3());
            }
        }
        let half = ((hi - lo).max_element() * 0.5).max(1e-9) * 1.000001;
        Grid { centre: (lo + hi) * 0.5, step: half / STEPS }
    }

    fn q(&self, p: Vec3) -> I3 {
        let r = (p.as_dvec3() - self.centre) / self.step;
        let c = |x: f64| if x.is_finite() { x.round().clamp(-STEPS - 4.0, STEPS + 4.0) as i64 } else { 0 };
        [c(r.x), c(r.y), c(r.z)]
    }

    fn world(&self, p: [f64; 3]) -> Vec3 {
        (self.centre + DVec3::from_array(p) * self.step).as_vec3()
    }
}

impl Side {
    fn new(id: u8, pos: Vec<Vec3>, tris: Vec<[u32; 3]>, grid: &Grid) -> Side {
        let q: Vec<I3> = pos.par_iter().map(|p| grid.q(*p)).collect();
        let live = tris.par_iter().map(|t| t[0] != t[1] && t[1] != t[2] && t[0] != t[2] && t.iter().all(|&v| (v as usize) < pos.len())).collect();
        Side { id, pos, tris, q, live }
    }

    fn corners(&self, t: usize) -> [I3; 3] {
        self.tris[t].map(|v| self.q[v as usize])
    }

    fn bbox(&self, t: usize) -> (I3, I3) {
        let c = self.corners(t);
        ([c[0][0].min(c[1][0]).min(c[2][0]), c[0][1].min(c[1][1]).min(c[2][1]), c[0][2].min(c[1][2]).min(c[2][2])], [c[0][0].max(c[1][0]).max(c[2][0]), c[0][1].max(c[1][1]).max(c[2][1]), c[0][2].max(c[1][2]).max(c[2][2])])
    }
}

// -- the tree of boxes ------------------------------------------------------------------------------------------------------------------

struct Node {
    lo: I3,
    hi: I3,
    /// A branch: the two children. A leaf: `kids[0]` is the first of its triangles in `order` and `kids[1]` how many.
    kids: [u32; 2],
    leaf: bool,
}

struct Tree {
    nodes: Vec<Node>,
    order: Vec<u32>,
}

impl Tree {
    fn build(boxes: &[(I3, I3)], mut ids: Vec<u32>) -> Tree {
        let mut nodes = Vec::with_capacity(ids.len() / 2 + 1);
        let n = ids.len();
        if n > 0 {
            Tree::split(&mut nodes, boxes, &mut ids, 0, n);
        }
        Tree { nodes, order: ids }
    }

    fn split(nodes: &mut Vec<Node>, boxes: &[(I3, I3)], ids: &mut [u32], from: usize, to: usize) -> u32 {
        let (mut lo, mut hi) = ([i64::MAX; 3], [i64::MIN; 3]);
        for &i in &ids[from..to] {
            let b = boxes[i as usize];
            for k in 0..3 {
                lo[k] = lo[k].min(b.0[k]);
                hi[k] = hi[k].max(b.1[k]);
            }
        }
        let at = nodes.len() as u32;
        if to - from <= 4 {
            nodes.push(Node { lo, hi, kids: [from as u32, (to - from) as u32], leaf: true });
            return at;
        }
        nodes.push(Node { lo, hi, kids: [0, 0], leaf: false });
        let axis = (0..3).max_by_key(|&k| hi[k] - lo[k]).unwrap_or(0);
        let mid = (from + to) / 2;
        ids[from..to].select_nth_unstable_by_key(mid - from, |&i| {
            let b = boxes[i as usize];
            b.0[axis] + b.1[axis]
        });
        let l = Tree::split(nodes, boxes, ids, from, mid);
        let r = Tree::split(nodes, boxes, ids, mid, to);
        nodes[at as usize].kids = [l, r];
        at
    }

    /// Calls `f` with each triangle whose box meets this one.
    fn query(&self, boxes: &[(I3, I3)], lo: I3, hi: I3, mut f: impl FnMut(u32)) {
        if self.nodes.is_empty() {
            return;
        }
        let meets = |a: I3, b: I3| (0..3).all(|k| a[k] <= hi[k] && b[k] >= lo[k]);
        let mut stack = [0u32; 96];
        let mut top = 1;
        while top > 0 {
            top -= 1;
            let n = &self.nodes[stack[top] as usize];
            if !meets(n.lo, n.hi) {
                continue;
            }
            if n.leaf {
                for &i in &self.order[n.kids[0] as usize..(n.kids[0] + n.kids[1]) as usize] {
                    let b = boxes[i as usize];
                    if meets(b.0, b.1) {
                        f(i);
                    }
                }
            } else if top + 2 <= stack.len() {
                stack[top] = n.kids[0];
                stack[top + 1] = n.kids[1];
                top += 2;
            }
        }
    }
}

// -- the seam's points --------------------------------------------------------------------------------------------------------------

/// A point the seam passes through: an edge of one model (its two ends in number order) through a triangle of the other.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Key {
    /// The model the edge belongs to.
    side: u8,
    u: u32,
    w: u32,
    /// The triangle of the other model.
    tri: u32,
}

struct Cross {
    p: [f64; 3],
    /// How far along the edge from its lower end, from 0 to 1.
    t: f64,
}

/// Two triangles of the two models: whether they cross, and if they do, the two ends of where.
/// Err when two points that ought to be apart are the same, or the count isn't two: the models aren't in general position.
fn pair(a: &Side, ai: usize, b: &Side, bi: usize) -> Result<Option<[Key; 2]>, ()> {
    let (qa, qb) = (a.corners(ai), b.corners(bi));
    let mut sa = [0i32; 3];
    for i in 0..3 {
        sa[i] = o3(qb[0], qb[1], qb[2], qa[i]);
        if sa[i] == 0 {
            return Err(());
        }
    }
    if sa[0] == sa[1] && sa[1] == sa[2] {
        return Ok(None);
    }
    let mut sb = [0i32; 3];
    for j in 0..3 {
        sb[j] = o3(qa[0], qa[1], qa[2], qb[j]);
        if sb[j] == 0 {
            return Err(());
        }
    }
    if sb[0] == sb[1] && sb[1] == sb[2] {
        return Ok(None);
    }
    let mut found: [Option<Key>; 4] = [None; 4];
    let mut n = 0;
    // The edges of one triangle through the other.
    for (me, mine, mq, oq, owner) in [(a, ai, qa, qb, sa), (b, bi, qb, qa, sb)] {
        let ids = me.tris[mine];
        for i in 0..3 {
            let j = (i + 1) % 3;
            if owner[i] == owner[j] {
                continue;
            }
            let (lo, hi) = if ids[i] < ids[j] { (i, j) } else { (j, i) };
            let s: [i32; 3] = std::array::from_fn(|k| o3(mq[lo], mq[hi], oq[k], oq[(k + 1) % 3]));
            if s.contains(&0) {
                return Err(());
            }
            if s[0] == s[1] && s[1] == s[2] {
                if n == 4 {
                    return Err(());
                }
                found[n] = Some(Key { side: me.id, u: ids[lo], w: ids[hi], tri: if me.id == a.id { bi as u32 } else { ai as u32 } });
                n += 1;
            }
        }
    }
    match n {
        0 => Ok(None),
        2 => Ok(Some([found[0].expect("two"), found[1].expect("two")])),
        _ => Err(()),
    }
}

/// Where an edge of one model goes through a triangle of the other, on the grid (as exactly as a float says it).
fn crossing(key: Key, sides: &[Side; 2]) -> Cross {
    let (me, other) = (&sides[key.side as usize], &sides[1 - key.side as usize]);
    let (u, w) = (me.q[key.u as usize], me.q[key.w as usize]);
    let [b0, b1, b2] = other.corners(key.tri as usize);
    let n = cross(sub(b1, b0), sub(b2, b0));
    let num = dot(n, sub(b0, u));
    let den = dot(n, sub(w, u));
    let t = if den == 0 { 0.5 } else { (num as f64 / den as f64).clamp(0.0, 1.0) };
    let p = [0, 1, 2].map(|k| u[k] as f64 + t * (w[k] - u[k]) as f64);
    Cross { p, t }
}

// -- one try ----------------------------------------------------------------------------------------------------------------------------


/// A piece of a split triangle.
struct Piece {
    v: [u32; 3],
    seam: bool,
    /// Which region of its triangle this is (0 is the first, which takes the triangle's own node number).
    region: u32,
}

/// A triangle split along the seam.
struct Split {
    tri: u32,
    pieces: Vec<Piece>,
    regions: u32,
    /// Each piece of an original edge this triangle borders: (the edge's ends in number order, which piece counting from the lower end, the region).
    edges: Vec<(u64, u16, u32)>,
}

/// Where each kind of point starts in the whole's numbering: the first model's points from 0, then the second's, then the seam's.
#[derive(Clone, Copy)]
struct Nums {
    second: u32,
    seam: u32,
}

fn rand(seed: &mut u64) -> f64 {
    *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    ((*seed >> 33) as f64 / (1u64 << 31) as f64) * 2.0 - 1.0
}

/// The second model nudged: grown a little about its middle and shifted a third of that.
fn nudged(pos: &[Vec3], tries: usize) -> Vec<Vec3> {
    let (mut lo, mut hi) = (DVec3::splat(f64::MAX), DVec3::splat(f64::MIN));
    for p in pos.iter().filter(|p| p.is_finite()) {
        lo = lo.min(p.as_dvec3());
        hi = hi.max(p.as_dvec3());
    }
    let centre = (lo + hi) * 0.5;
    let grow = 3.0e-5 * (1.0 + tries as f64 * 0.37);
    let reach = (hi - lo).max_element().max(1e-9) * 0.5;
    let mut seed = 0x9e3779b97f4a7c15u64 ^ (tries as u64 + 1).wrapping_mul(0x2545f4914f6cdd1d);
    let shift = DVec3::new(rand(&mut seed), rand(&mut seed), rand(&mut seed)) * (grow * 0.3 * reach);
    pos.par_iter().map(|p| (centre + (p.as_dvec3() - centre) * (1.0 + grow) + shift).as_vec3()).collect()
}

/// Whether every edge is used once each way.
fn closed(tris: &[[u32; 3]]) -> bool {
    let mut e: Vec<u64> = tris.par_iter().flat_map_iter(|t| (0..3).map(move |i| ((t[i] as u64) << 32) | t[(i + 1) % 3] as u64)).collect();
    e.par_sort_unstable();
    if e.windows(2).any(|w| w[0] == w[1]) {
        return false;
    }
    e.par_iter().all(|&k| e.binary_search(&((k << 32) | (k >> 32))).is_ok())
}

fn signed_volume(pos: &[Vec3], tris: &[[u32; 3]]) -> f64 {
    tris.par_iter().map(|t| pos[t[0] as usize].as_dvec3().dot(pos[t[1] as usize].as_dvec3().cross(pos[t[2] as usize].as_dvec3())) / 6.0).sum()
}

struct Stage {
    pairs: Vec<(u32, u32, Key, Key)>,
    keys: Vec<Key>,
    cross: Vec<Cross>,
}

/// Why a try stopped: the models weren't in general position (try again, nudged another way), or it was stopped for good.
enum Halt {
    Retry,
    Stop(Stop),
}

/// Finds where the two models' surfaces cross: every pair of triangles that do, and the points they cross at.
fn intersect(sides: &[Side; 2], ctl: &Ctl) -> Result<Stage, Halt> {
    let live = |s: &Side| -> Vec<u32> { (0..s.tris.len() as u32).into_par_iter().filter(|&t| s.live[t as usize]).collect() };
    let (la, lb) = (live(&sides[0]), live(&sides[1]));
    let boxes = |s: &Side| -> Vec<(I3, I3)> { (0..s.tris.len()).into_par_iter().map(|t| if s.live[t] { s.bbox(t) } else { ([0; 3], [-1; 3]) }).collect() };
    let (ba, bb) = (boxes(&sides[0]), boxes(&sides[1]));
    // The box of each model, to leave out what can't meet the other.
    let whole = |ids: &[u32], b: &[(I3, I3)]| -> (I3, I3) {
        ids.par_iter().map(|&i| b[i as usize]).reduce(|| ([i64::MAX; 3], [i64::MIN; 3]), |x, y| ([x.0[0].min(y.0[0]), x.0[1].min(y.0[1]), x.0[2].min(y.0[2])], [x.1[0].max(y.1[0]), x.1[1].max(y.1[1]), x.1[2].max(y.1[2])]))
    };
    let (wa, wb) = (whole(&la, &ba), whole(&lb, &bb));
    let meets = |x: &(I3, I3), lo: I3, hi: I3| (0..3).all(|k| x.0[k] <= hi[k] && x.1[k] >= lo[k]);
    let ca: Vec<u32> = la.par_iter().copied().filter(|&i| meets(&ba[i as usize], wb.0, wb.1)).collect();
    let cb: Vec<u32> = lb.par_iter().copied().filter(|&i| meets(&bb[i as usize], wa.0, wa.1)).collect();
    if ctl.cancel.load(Ordering::Relaxed) {
        return Err(Halt::Stop(Stop::Cancelled));
    }
    // The tree goes over the fewer, and the others look in it.
    let a_is_tree = ca.len() <= cb.len();
    let (tree_boxes, query_boxes, query_ids) = if a_is_tree { (&ba, &bb, &cb) } else { (&bb, &ba, &ca) };
    let tree = Tree::build(tree_boxes, if a_is_tree { ca.clone() } else { cb.clone() });
    (ctl.say)(0.1);
    let bad = AtomicBool::new(false);
    let chunks: Vec<Vec<(u32, u32, Key, Key)>> = query_ids
        .par_chunks(2048)
        .map(|chunk| {
            let mut out = Vec::new();
            if bad.load(Ordering::Relaxed) || ctl.cancel.load(Ordering::Relaxed) {
                return out;
            }
            for &qi in chunk {
                let (lo, hi) = query_boxes[qi as usize];
                tree.query(tree_boxes, lo, hi, |ti| {
                    let (ai, bi) = if a_is_tree { (ti, qi) } else { (qi, ti) };
                    match pair(&sides[0], ai as usize, &sides[1], bi as usize) {
                        Ok(Some([k1, k2])) => out.push((ai, bi, k1, k2)),
                        Ok(None) => {}
                        Err(()) => bad.store(true, Ordering::Relaxed),
                    }
                });
            }
            out
        })
        .collect();
    if ctl.cancel.load(Ordering::Relaxed) {
        return Err(Halt::Stop(Stop::Cancelled));
    }
    if bad.load(Ordering::Relaxed) {
        log::debug!("boolean: a pair of triangles wasn't in general position");
        return Err(Halt::Retry);
    }
    let pairs: Vec<(u32, u32, Key, Key)> = chunks.into_iter().flatten().collect();
    let mut keys: Vec<Key> = pairs.iter().flat_map(|p| [p.2, p.3]).collect();
    keys.par_sort_unstable();
    keys.dedup();
    let cross: Vec<Cross> = keys.par_iter().map(|&k| crossing(k, sides)).collect();
    Ok(Stage { pairs, keys, cross })
}

/// The ends of the seam's segments, in the first model's space, for a preview of where the models meet.
pub fn seam_of(a: &Input, b_pos: &[Vec3], b_tris: &[[u32; 3]], ctl: &Ctl) -> Result<Vec<[Vec3; 2]>, Stop> {
    let bp = nudged(b_pos, 0);
    let grid = Grid::of(a.pos, &bp);
    let sides = [Side::new(0, a.pos.to_vec(), a.tris.to_vec(), &grid), Side::new(1, bp, b_tris.to_vec(), &grid)];
    match intersect(&sides, ctl) {
        Ok(stage) => Ok(seam_ends(&stage, &grid)),
        Err(Halt::Stop(stop)) => Err(stop),
        Err(Halt::Retry) => Err(Stop::Failed("the surfaces meet in a way that can't be followed".into())),
    }
}

fn seam_ends(stage: &Stage, grid: &Grid) -> Vec<[Vec3; 2]> {
    let at = |k: &Key| grid.world(stage.cross[stage.keys.binary_search(k).expect("a key")].p);
    stage.pairs.par_iter().map(|p| [at(&p.2), at(&p.3)]).collect()
}

/// The side of a triangle (from corner k to corner k + 1) whose ends are these, if it has one.
fn side_of(v: [u32; 3], u: u32, w: u32) -> Option<usize> {
    (0..3).find(|&k| {
        let (a, b) = (v[k], v[(k + 1) % 3]);
        (a == u && b == w) || (a == w && b == u)
    })
}

/// Splits each triangle that has seam segments in it. `segs` is (triangle, point, point), sorted by triangle.
fn split_all(side: &Side, segs: &[(u32, u32, u32)], stage: &Stage, nums: Nums) -> Result<Vec<Split>, ()> {
    let mut groups: Vec<(usize, usize)> = Vec::new();
    let mut start = 0;
    for i in 1..=segs.len() {
        if i == segs.len() || segs[i].0 != segs[start].0 {
            groups.push((start, i));
            start = i;
        }
    }
    let bad = AtomicBool::new(false);
    let out: Vec<Option<Split>> = groups
        .par_iter()
        .map(|&(from, to)| {
            if bad.load(Ordering::Relaxed) {
                return None;
            }
            let r = split_one(side, &segs[from..to], stage, nums);
            if r.is_none() {
                bad.store(true, Ordering::Relaxed);
            }
            r
        })
        .collect();
    if bad.load(Ordering::Relaxed) {
        return Err(());
    }
    Ok(out.into_iter().flatten().collect())
}

fn split_one(side: &Side, segs: &[(u32, u32, u32)], stage: &Stage, nums: Nums) -> Option<Split> {
    let t = segs[0].0 as usize;
    let v = side.tris[t];
    let q = side.corners(t);
    // The triangle flattened: drop the axis its normal leans along most, keeping the way round.
    let n = cross(sub(q[1], q[0]), sub(q[2], q[0]));
    let axis = (0..3).max_by_key(|&k| n[k].abs())?;
    if n[axis] == 0 {
        return None;
    }
    let (ua, va) = ((axis + 1) % 3, (axis + 2) % 3);
    let flat = |p: [f64; 3]| {
        let r = p.map(|x| x.round() as i64);
        if n[axis] > 0 { [r[ua], r[va]] } else { [r[va], r[ua]] }
    };
    let mut pts = vec![flat(q[0].map(|x| x as f64)), flat(q[1].map(|x| x as f64)), flat(q[2].map(|x| x as f64))];
    let mut on: Vec<u8> = vec![0b101, 0b011, 0b110];
    let mut ids: Vec<u32> = segs.iter().flat_map(|s| [s.1, s.2]).collect();
    ids.sort_unstable();
    ids.dedup();
    let mut chains: [Vec<(f64, u32)>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let mut inner: Vec<u32> = Vec::new();
    for &id in &ids {
        let k = stage.keys[id as usize];
        if k.side == side.id {
            let s = side_of(v, k.u, k.w)?;
            // Along the side from its first corner: from the low end of the edge if the side goes that way, else from the high end.
            let along = if v[s] == k.u { stage.cross[id as usize].t } else { 1.0 - stage.cross[id as usize].t };
            chains[s].push((along, id));
        } else {
            inner.push(id);
        }
    }
    let mut local: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    let mut order: Vec<u32> = Vec::new();
    let mut rings: [Vec<u32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for s in 0..3 {
        chains[s].sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut ring = vec![s as u32];
        for &(_, id) in &chains[s] {
            let at = pts.len() as u32;
            pts.push(flat(stage.cross[id as usize].p));
            on.push(1 << s);
            local.insert(id, at);
            order.push(id);
            ring.push(at);
        }
        ring.push(((s + 1) % 3) as u32);
        rings[s] = ring;
    }
    for &id in &inner {
        let at = pts.len() as u32;
        pts.push(flat(stage.cross[id as usize].p));
        on.push(0);
        local.insert(id, at);
        order.push(id);
    }
    // Two points that came out as one on the grid can't be told apart.
    let mut seen = std::collections::HashSet::new();
    if !pts.iter().all(|p| seen.insert(*p)) {
        return None;
    }
    let spec = Spec { pts, on, rings, segs: segs.iter().map(|s| [local[&s.1], local[&s.2]]).collect() };
    let Some(cut) = boolcdt::split(&spec) else {
        log::debug!("boolean: split failed: pts {:?} on {:?} rings {:?} segs {:?}", spec.pts, spec.on, spec.rings, spec.segs);
        return None;
    };
    let first = if side.id == 0 { 0 } else { nums.second };
    let global = |l: u32| -> u32 { if l < 3 { first + v[l as usize] } else { nums.seam + order[l as usize - 3] } };
    let pieces = cut.tris.iter().enumerate().map(|(i, tv)| Piece { v: [global(tv[0]), global(tv[1]), global(tv[2])], seam: cut.seam[i], region: cut.region[i] }).collect();
    let mut edges = Vec::new();
    for &(s, at, region) in &cut.boundary {
        let (a, b) = (v[s as usize], v[(s as usize + 1) % 3]);
        let count = spec.rings[s as usize].len() as u16 - 1;
        let (lo, hi, piece) = if a < b { (a, b, at) } else { (b, a, count - 1 - at) };
        edges.push((((lo as u64) << 32) | hi as u64, piece, region));
    }
    Some(Split { tri: t as u32, pieces, regions: cut.regions, edges })
}

fn find(parent: &mut [u32], mut x: u32) -> u32 {
    while parent[x as usize] != x {
        parent[x as usize] = parent[parent[x as usize] as usize];
        x = parent[x as usize];
    }
    x
}

/// One go at it with the second model as given (already nudged).
fn attempt(a: &Input, a_tris: &[[u32; 3]], b: &Input, b_pos: Vec<Vec3>, b_tris: &[[u32; 3]], opts: &Options, ctl: &Ctl, check: bool, tries: usize) -> Result<Output, Halt> {
    let grid = Grid::of(a.pos, &b_pos);
    let sides = [Side::new(0, a.pos.to_vec(), a_tris.to_vec(), &grid), Side::new(1, b_pos, b_tris.to_vec(), &grid)];
    let stage = intersect(&sides, ctl)?;
    (ctl.say)(0.3);
    let (na, nb) = (sides[0].pos.len() as u32, sides[1].pos.len() as u32);
    let nums = Nums { second: na, seam: na + nb };
    let (nta, ntb) = (sides[0].tris.len() as u32, sides[1].tris.len() as u32);
    let id_of = |k: &Key| stage.keys.binary_search(k).expect("a key") as u32;
    let mut sa: Vec<(u32, u32, u32)> = stage.pairs.par_iter().map(|p| (p.0, id_of(&p.2), id_of(&p.3))).collect();
    let mut sb: Vec<(u32, u32, u32)> = stage.pairs.par_iter().map(|p| (p.1, id_of(&p.2), id_of(&p.3))).collect();
    sa.par_sort_unstable();
    sb.par_sort_unstable();
    let retry = |why: &'static str| move |_| {
        log::debug!("boolean: {why}");
        Halt::Retry
    };
    let splits = [split_all(&sides[0], &sa, &stage, nums).map_err(retry("a triangle of the first wouldn't split"))?, split_all(&sides[1], &sb, &stage, nums).map_err(retry("a triangle of the second wouldn't split"))?];
    drop((sa, sb));
    if ctl.cancel.load(Ordering::Relaxed) {
        return Err(Halt::Stop(Stop::Cancelled));
    }
    (ctl.say)(0.5);
    let report = Report { pairs: stage.pairs.len(), split_a: splits[0].len(), split_b: splits[1].len(), seam_tris: 0, tries: tries + 1 };

    // The places the seam's points are, as the output wants them.
    let cpos: Vec<Vec3> = stage.cross.par_iter().map(|c| grid.world(c.p)).collect();
    let point = |g: u32| -> Vec3 {
        if g < na {
            sides[0].pos[g as usize]
        } else if g < nums.seam {
            sides[1].pos[(g - na) as usize]
        } else {
            cpos[(g - nums.seam) as usize]
        }
    };

    // Regions: a node for each triangle, then more for the triangles the seam divides in more than one.
    let node_base = [0u32, nta];
    let mut extra = nta + ntb;
    let mut extra_at: [Vec<u32>; 2] = [Vec::new(), Vec::new()];
    for s in 0..2 {
        for sp in &splits[s] {
            extra_at[s].push(extra);
            extra += sp.regions.saturating_sub(1);
        }
    }
    let node = |s: usize, k: usize, region: u32| -> u32 { if region == 0 { node_base[s] + splits[s][k].tri } else { extra_at[s][k] + region - 1 } };
    let nodes = extra as usize;
    let mut parent: Vec<u32> = (0..nodes as u32).collect();
    for s in 0..2 {
        let side = &sides[s];
        let mut split_of = vec![u32::MAX; side.tris.len()];
        for (k, sp) in splits[s].iter().enumerate() {
            split_of[sp.tri as usize] = k as u32;
        }
        // Every piece of every edge, with the region that borders it, from each of its two triangles.
        let mut rec: Vec<(u64, u16, u32)> = (0..side.tris.len())
            .into_par_iter()
            .flat_map_iter(|t| {
                let mut out: Vec<(u64, u16, u32)> = Vec::new();
                if side.live[t] && split_of[t] == u32::MAX {
                    let v = side.tris[t];
                    for k in 0..3 {
                        let (x, y) = (v[k], v[(k + 1) % 3]);
                        out.push((((x.min(y) as u64) << 32) | x.max(y) as u64, 0, node_base[s] + t as u32));
                    }
                }
                out
            })
            .collect();
        for (k, sp) in splits[s].iter().enumerate() {
            rec.extend(sp.edges.iter().map(|&(e, piece, region)| (e, piece, node(s, k, region))));
        }
        rec.par_sort_unstable_by_key(|r| (r.0, r.1));
        for w in rec.windows(2) {
            if w[0].0 == w[1].0 && w[0].1 == w[1].1 {
                let (x, y) = (find(&mut parent, w[0].2), find(&mut parent, w[1].2));
                if x != y {
                    parent[x as usize] = y;
                }
            }
        }
        // Pieces of one triangle that touch across no seam are one node already (they share a region), so nothing more joins here.
    }
    (ctl.say)(0.6);
    let roots: Vec<u32> = (0..nodes as u32).map(|n| find(&mut parent, n)).collect();

    // Each region's biggest piece, to ask the other model whether it is inside.
    let mut best: Vec<(f32, Vec3, u8)> = vec![(-1.0, Vec3::ZERO, 0); nodes];
    let mut consider = |n: u32, s: u8, v: [u32; 3]| {
        let p = v.map(&point);
        let area = (p[1] - p[0]).cross(p[2] - p[0]).length();
        let r = roots[n as usize] as usize;
        if area > best[r].0 {
            best[r] = (area, (p[0] + p[1] + p[2]) / 3.0, s);
        }
    };
    for s in 0..2 {
        let side = &sides[s];
        let mut is_split = vec![false; side.tris.len()];
        for sp in &splits[s] {
            is_split[sp.tri as usize] = true;
        }
        let first = if s == 0 { 0 } else { nums.second };
        for (t, v) in side.tris.iter().enumerate() {
            if side.live[t] && !is_split[t] {
                consider(node_base[s] + t as u32, s as u8, v.map(|x| first + x));
            }
        }
        for (k, sp) in splits[s].iter().enumerate() {
            for pc in &sp.pieces {
                consider(node(s, k, pc.region), s as u8, pc.v);
            }
        }
    }
    let live_tris = |s: &Side| -> Vec<[u32; 3]> { s.tris.iter().zip(&s.live).filter(|(_, l)| **l).map(|(t, _)| *t).collect() };
    let (wa, wb) = rayon::join(|| Winding::new(&sides[0].pos, &live_tris(&sides[0])), || Winding::new(&sides[1].pos, &live_tris(&sides[1])));
    // Whether each region (by its root) is inside the other model.
    let inside: Vec<bool> = best.par_iter().map(|&(area, c, s)| area >= 0.0 && (if s == 0 { &wb } else { &wa }).at(c).abs() > 0.5).collect();
    if ctl.cancel.load(Ordering::Relaxed) {
        return Err(Halt::Stop(Stop::Cancelled));
    }
    (ctl.say)(0.75);

    // What stays: (join: the outsides; subtract: the first's outside and the second's inside turned over; intersect: the insides).
    let keeps = |s: usize, inside: bool| -> (bool, bool) {
        match (opts.op, s) {
            (Op::Join, _) => (!inside, false),
            (Op::Subtract, 0) => (!inside, false),
            (Op::Subtract, _) => (inside, true),
            (Op::Intersect, _) => (inside, false),
        }
    };
    // (corners, which model, which triangle, on the seam)
    let mut out: Vec<([u32; 3], u8, u32, bool)> = Vec::new();
    for s in 0..2 {
        let side = &sides[s];
        let mut is_split = vec![false; side.tris.len()];
        for sp in &splits[s] {
            is_split[sp.tri as usize] = true;
        }
        let first = if s == 0 { 0 } else { nums.second };
        for (t, v) in side.tris.iter().enumerate() {
            if side.live[t] && !is_split[t] {
                let (keep, flip) = keeps(s, inside[roots[(node_base[s] + t as u32) as usize] as usize]);
                if keep {
                    let v = v.map(|x| first + x);
                    out.push((if flip { [v[0], v[2], v[1]] } else { v }, s as u8, t as u32, false));
                }
            }
        }
        for (k, sp) in splits[s].iter().enumerate() {
            for pc in &sp.pieces {
                let (keep, flip) = keeps(s, inside[roots[node(s, k, pc.region) as usize] as usize]);
                if keep {
                    out.push((if flip { [pc.v[0], pc.v[2], pc.v[1]] } else { pc.v }, s as u8, sp.tri, pc.seam));
                }
            }
        }
    }
    drop((roots, best, inside, splits));
    if out.is_empty() {
        return Err(Halt::Stop(Stop::Failed("nothing is left of it".into())));
    }
    // The points used, in the order they were numbered, and the new numbers.
    let total = nums.seam as usize + stage.keys.len();
    let mut used = vec![false; total];
    for t in &out {
        for &v in &t.0 {
            used[v as usize] = true;
        }
    }
    let mut remap = vec![u32::MAX; total];
    let mut from: Vec<u32> = Vec::new();
    for (g, &u) in used.iter().enumerate() {
        if u {
            remap[g] = from.len() as u32;
            from.push(g as u32);
        }
    }
    let pos0: Vec<Vec3> = from.par_iter().map(|&g| point(g)).collect();
    // The mask goes by the point; a point the seam makes takes what lies between the two ends of its edge.
    let mask0: Vec<f32> = if a.mask.is_empty() && b.mask.is_empty() {
        Vec::new()
    } else {
        let m = |s: usize, v: u32| -> f32 {
            let list = if s == 0 { a.mask } else { b.mask };
            list.get(v as usize).copied().unwrap_or(0.0)
        };
        from.par_iter()
            .map(|&g| {
                if g < na {
                    m(0, g)
                } else if g < nums.seam {
                    m(1, g - na)
                } else {
                    let i = (g - nums.seam) as usize;
                    let (k, t) = (stage.keys[i], stage.cross[i].t as f32);
                    m(k.side as usize, k.u) * (1.0 - t) + m(k.side as usize, k.w) * t
                }
            })
            .collect()
    };
    let tris0: Vec<[u32; 3]> = out.par_iter().map(|t| t.0.map(|v| remap[v as usize])).collect();
    // Into page order, the points and then the triangles by lowest corner (as every model in Barro is held).
    let order = crate::mesh::paged_order(&pos0);
    let mut renum = vec![0u32; pos0.len()];
    for (new, &old) in order.iter().enumerate() {
        renum[old as usize] = new as u32;
    }
    let pos: Vec<Vec3> = order.par_iter().map(|&o| pos0[o as usize]).collect();
    let mask: Vec<f32> = if mask0.is_empty() { Vec::new() } else { order.par_iter().map(|&o| mask0[o as usize]).collect() };
    let mut rank: Vec<u32> = (0..tris0.len() as u32).collect();
    let low = |t: &[u32; 3]| renum[t[0] as usize].min(renum[t[1] as usize]).min(renum[t[2] as usize]);
    rank.par_sort_unstable_by_key(|&i| low(&tris0[i as usize]));
    let tris: Vec<[u32; 3]> = rank.par_iter().map(|&i| tris0[i as usize].map(|v| renum[v as usize])).collect();
    // Per triangle: the face sets (the second's after the first's, the seam's own), and the hidden bits.
    let top_a = a.sets.iter().copied().max().unwrap_or(0);
    let set_of = |i: usize| -> u16 {
        let (_, s, t, seam) = out[i];
        if seam && opts.seam_set != 0 {
            return opts.seam_set;
        }
        let list = if s == 0 { a.sets } else { b.sets };
        let n = list.get(t as usize).copied().unwrap_or(0);
        if s == 1 && n != 0 { n.saturating_add(top_a) } else { n }
    };
    let mut sets: Vec<u16> = rank.par_iter().map(|&i| set_of(i as usize)).collect();
    if sets.iter().all(|&s| s == 0) {
        sets.clear();
    }
    let was_hidden = |s: u8, t: u32| -> bool {
        let list = if s == 0 { a.hidden } else { b.hidden };
        list.get(t as usize >> 6).is_some_and(|w| w >> (t & 63) & 1 == 1)
    };
    let mut hidden: Vec<u64> = Vec::new();
    if !a.hidden.is_empty() || !b.hidden.is_empty() {
        hidden.resize(crate::hide::words_for(tris.len()), 0);
        for (k, &i) in rank.iter().enumerate() {
            let (_, s, t, _) = out[i as usize];
            if was_hidden(s, t) {
                hidden[k >> 6] |= 1 << (k & 63);
            }
        }
        if hidden.iter().all(|&w| w == 0) {
            hidden.clear();
        }
    }
    let seam_tris = out.iter().filter(|t| t.3).count();
    drop(out);
    if check && !closed(&tris) {
        log::debug!("boolean: the result isn't closed");
        return Err(Halt::Retry);
    }
    (ctl.say)(0.95);
    let seam = seam_ends(&stage, &grid);
    Ok(Output { part: Part { pos, tris, mask, hidden, sets }, report: Report { seam_tris, ..report }, seam })
}

/// Joins, subtracts or intersects the two models. `b` is already in `a`'s space (see `into_frame`).
pub fn run(a: &Input, b: &Input, opts: &Options, ctl: &Ctl) -> Result<Output, Stop> {
    // Both facing outwards, whatever way round they came.
    let a_tris: Vec<[u32; 3]> = if signed_volume(a.pos, a.tris) < 0.0 { a.tris.iter().map(|t| [t[0], t[2], t[1]]).collect() } else { a.tris.to_vec() };
    let b_tris: Vec<[u32; 3]> = if signed_volume(b.pos, b.tris) < 0.0 { b.tris.iter().map(|t| [t[0], t[2], t[1]]).collect() } else { b.tris.to_vec() };
    let live = |t: &&[u32; 3]| t[0] != t[1] && t[1] != t[2] && t[0] != t[2];
    let whole = closed(&a_tris.iter().filter(live).copied().collect::<Vec<_>>()) && closed(&b_tris.iter().filter(live).copied().collect::<Vec<_>>());
    if a.tris.len() < 4 || b.tris.len() < 4 {
        return Err(Stop::Failed("there's too little of the model".into()));
    }
    for tries in 0..4 {
        match attempt(a, &a_tris, b, nudged(b.pos, tries), &b_tris, opts, ctl, whole, tries) {
            Ok(out) => return Ok(out),
            Err(Halt::Stop(s)) => return Err(s),
            Err(Halt::Retry) => continue,
        }
    }
    Err(Stop::Failed("the two surfaces meet in a way that can't be joined exactly; moving one a little or using a blend may do it".into()))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use super::*;
    use crate::mesh::SculptMesh;

    /// A box of n by n squares on each face, the corners shared, facing outwards.
    fn cuboid(h: Vec3, n: usize, at: Vec3) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let mut pos: Vec<Vec3> = Vec::new();
        let mut index: std::collections::HashMap<[i64; 3], u32> = std::collections::HashMap::new();
        let mut tris = Vec::new();
        let mut put = |p: Vec3, pos: &mut Vec<Vec3>| -> u32 {
            let k = [(p.x * 1e4).round() as i64, (p.y * 1e4).round() as i64, (p.z * 1e4).round() as i64];
            *index.entry(k).or_insert_with(|| {
                pos.push(p + at);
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
                            p[axis] = sign * h[axis];
                            p[u] = -h[u] + 2.0 * h[u] * (a as f32) / n as f32;
                            p[v] = -h[v] + 2.0 * h[v] * (b as f32) / n as f32;
                            Vec3::from_array(p)
                        };
                        let q = [put(corner(i, j), &mut pos), put(corner(i + 1, j), &mut pos), put(corner(i + 1, j + 1), &mut pos), put(corner(i, j + 1), &mut pos)];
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

    fn sphere(level: u32, r: f32, at: Vec3) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let m = SculptMesh::icosphere(level, r);
        (m.pos.iter().map(|p| *p + at).collect(), m.tris.to_vec())
    }

    fn go(a: &(Vec<Vec3>, Vec<[u32; 3]>), b: &(Vec<Vec3>, Vec<[u32; 3]>), op: Op) -> Result<Output, Stop> {
        let _ = env_logger::builder().is_test(true).try_init();
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        let ia = Input { pos: &a.0, tris: &a.1, mask: &[], hidden: &[], sets: &[] };
        let ib = Input { pos: &b.0, tris: &b.1, mask: &[], hidden: &[], sets: &[] };
        run(&ia, &ib, &Options { op, seam_set: 7 }, &Ctl { say: &say, cancel: &cancel })
    }

    fn volume(p: &Part) -> f64 {
        signed_volume(&p.pos, &p.tris)
    }

    #[test]
    fn two_overlapping_spheres_join_subtract_and_intersect_closed_and_by_volume() {
        let a = sphere(4, 1.0, Vec3::ZERO);
        let b = sphere(4, 1.0, Vec3::new(1.0, 0.2, 0.1));
        let (va, vb) = (signed_volume(&a.0, &a.1), signed_volume(&b.0, &b.1));
        let join = go(&a, &b, Op::Join).unwrap();
        let sub = go(&a, &b, Op::Subtract).unwrap();
        let int = go(&a, &b, Op::Intersect).unwrap();
        for (name, o) in [("join", &join), ("subtract", &sub), ("intersect", &int)] {
            assert!(closed(&o.part.tris), "{name} isn't closed");
            assert!(o.report.pairs > 20, "{name}: {} crossing pairs", o.report.pairs);
        }
        let (vj, vs, vi) = (volume(&join.part), volume(&sub.part), volume(&int.part));
        assert!((vj + vi - (va + vb)).abs() < 0.01 * va, "join {vj} + intersect {vi} against {}", va + vb);
        assert!((vs - (va - vi)).abs() < 0.01 * va, "subtract {vs} against {}", va - vi);
        assert!(vi > 0.2 * va && vi < 0.8 * va);
        assert!(join.part.sets.iter().filter(|&&s| s == 7).count() == join.report.seam_tris && join.report.seam_tris > 20, "the seam has a face set of its own");
    }

    #[test]
    fn a_box_cut_flush_with_the_side_of_another_leaves_a_pocket_and_no_skin() {
        // The cutter's top is level with the block's top, and its sides line up with the block's grid.
        let a = cuboid(Vec3::new(1.0, 1.0, 1.0), 4, Vec3::ZERO);
        let b = cuboid(Vec3::new(0.5, 0.5, 0.5), 2, Vec3::new(0.0, 0.0, 0.5));
        let o = go(&a, &b, Op::Subtract).unwrap();
        assert!(closed(&o.part.tris));
        let va = 8.0;
        let pocket = 1.0 * 1.0 * 0.5 * 2.0 * 0.0 + 1.0 * 1.0 * 1.0;
        let _ = pocket;
        // The pocket is 1 wide, 1 long and 1 deep: the cutter's lower half only; its upper half sticks out of the block.
        let got = volume(&o.part);
        assert!((got - (va - 1.0)).abs() < 0.01, "volume {got}, wanted {}", va - 1.0);
    }

    #[test]
    fn boxes_that_touch_face_to_face_join_into_one_closed_piece() {
        let a = cuboid(Vec3::splat(1.0), 3, Vec3::ZERO);
        let b = cuboid(Vec3::splat(1.0), 3, Vec3::new(2.0, 0.0, 0.0));
        let o = go(&a, &b, Op::Join).unwrap();
        assert!(closed(&o.part.tris));
        assert!((volume(&o.part) - 16.0).abs() < 0.01, "{}", volume(&o.part));
    }

    #[test]
    fn a_small_ball_through_a_big_flat_face_leaves_a_loop_inside_the_face() {
        let a = cuboid(Vec3::new(2.0, 2.0, 0.5), 1, Vec3::ZERO);
        let b = sphere(3, 0.4, Vec3::new(0.3, 0.2, 0.45));
        let join = go(&a, &b, Op::Join).unwrap();
        let sub = go(&a, &b, Op::Subtract).unwrap();
        assert!(closed(&join.part.tris) && closed(&sub.part.tris));
        let (va, vb) = (signed_volume(&a.0, &a.1), signed_volume(&b.0, &b.1));
        assert!(volume(&join.part) > va && volume(&join.part) < va + vb);
        assert!(volume(&sub.part) < va && volume(&sub.part) > va - vb);
    }

    #[test]
    fn models_that_do_not_meet_and_one_inside_the_other_are_told_apart() {
        let a = sphere(3, 1.0, Vec3::ZERO);
        let far = sphere(3, 0.5, Vec3::new(5.0, 0.0, 0.0));
        let inner = sphere(3, 0.4, Vec3::ZERO);
        let va = signed_volume(&a.0, &a.1);
        let j = go(&a, &far, Op::Join).unwrap();
        assert!(closed(&j.part.tris) && j.report.pairs == 0);
        assert!(volume(&j.part) > va, "both stay");
        let jin = go(&a, &inner, Op::Join).unwrap();
        assert!((volume(&jin.part) - va).abs() < 1e-3, "the inner one is swallowed");
        let s = go(&a, &inner, Op::Subtract).unwrap();
        assert!(closed(&s.part.tris), "a hollow ball: two shells");
        assert!(volume(&s.part) < va * 0.95);
        let i = go(&a, &far, Op::Intersect);
        assert!(i.is_err(), "nothing in common");
    }

    #[test]
    fn the_mask_sets_and_hidden_bits_go_with_the_pieces() {
        let a = sphere(3, 1.0, Vec3::ZERO);
        let b = sphere(3, 1.0, Vec3::new(1.0, 0.0, 0.0));
        let mask_a: Vec<f32> = a.0.iter().map(|p| if p.y > 0.0 { 1.0 } else { 0.0 }).collect();
        let sets_a: Vec<u16> = a.1.iter().map(|_| 2).collect();
        let sets_b: Vec<u16> = b.1.iter().map(|_| 1).collect();
        let hidden_b: Vec<u64> = vec![u64::MAX; crate::hide::words_for(b.1.len())];
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        let ia = Input { pos: &a.0, tris: &a.1, mask: &mask_a, hidden: &[], sets: &sets_a };
        let ib = Input { pos: &b.0, tris: &b.1, mask: &[], hidden: &hidden_b, sets: &sets_b };
        let o = run(&ia, &ib, &Options { op: Op::Join, seam_set: 9 }, &Ctl { say: &say, cancel: &cancel }).unwrap();
        let p = &o.part;
        assert_eq!(p.mask.len(), p.pos.len());
        assert!(p.mask.iter().any(|&m| m == 1.0) && p.mask.iter().any(|&m| m == 0.0));
        assert!(p.mask.iter().all(|m| (0.0..=1.0).contains(m)));
        // The first's face sets stay 2, the second's 1 moves up past them, the seam is 9.
        assert!(p.sets.contains(&2) && p.sets.contains(&3) && p.sets.contains(&9) && !p.sets.contains(&1));
        let hidden = (0..p.tris.len()).filter(|&t| p.hidden[t >> 6] >> (t & 63) & 1 == 1).count();
        let from_b = p.sets.iter().filter(|&&s| s == 3).count();
        assert!(hidden >= from_b && hidden <= from_b + o.report.seam_tris, "hidden {hidden}, from the second {from_b}");
    }

    #[test]
    fn a_moved_and_mirrored_model_joins_in_the_first_ones_space() {
        let a = sphere(3, 1.0, Vec3::ZERO);
        let b = sphere(3, 1.0, Vec3::ZERO);
        let m = Affine3A::from_scale_rotation_translation(Vec3::new(-1.0, 1.0, 1.0), glam::Quat::IDENTITY, Vec3::new(1.2, 0.0, 0.0));
        let (pos, tris) = into_frame(&b.0, &b.1, m);
        assert!(signed_volume(&pos, &tris) > 0.0, "turned over so it faces out again");
        let o = go(&a, &(pos, tris), Op::Join).unwrap();
        assert!(closed(&o.part.tris));
    }

    /// Boxes and balls dropped on one another every which way, many of them lined up on the same grid so their faces, edges and corners meet:
    /// every result is closed, and the volumes agree (join + intersect = both, subtract = the first less what both hold).
    #[test]
    fn many_placements_including_flush_and_corner_to_corner_ones_all_close_and_agree() {
        let mut seed = 12345u64;
        let mut pick = |n: u32| -> f32 { (((rand(&mut seed) * 0.5 + 0.5) * n as f64) as u32).min(n - 1) as f32 };
        let mut fails = Vec::new();
        let mut overlapping = 0;
        for case in 0..80 {
            let n = 1 + pick(3) as usize;
            let a = cuboid(Vec3::new(1.0 + pick(2) * 0.5, 1.0, 1.0 + pick(2) * 0.5), n, Vec3::ZERO);
            // On the half-unit grid, so faces are flush and corners meet, for the first forty; anywhere for the rest.
            let step = if case < 40 { 0.5 } else { 0.37 };
            let at = Vec3::new((pick(7) - 3.0) * step, (pick(7) - 3.0) * step, (pick(7) - 3.0) * step);
            let b = match case % 3 {
                0 => cuboid(Vec3::new(0.5 + pick(3) * 0.5, 0.5 + pick(3) * 0.5, 0.5 + pick(3) * 0.5), 1 + pick(2) as usize, at),
                1 => sphere(2 + pick(2) as u32, 0.5 + pick(3) * 0.5, at),
                _ => {
                    let c = cuboid(Vec3::splat(0.7), 2, Vec3::ZERO);
                    let rot = glam::Quat::from_euler(glam::EulerRot::XYZ, 0.3 + pick(4) * 0.4, 0.5, 0.2 + pick(3) * 0.3);
                    (c.0.iter().map(|p| rot * *p + at).collect(), c.1)
                }
            };
            let (va, vb) = (signed_volume(&a.0, &a.1), signed_volume(&b.0, &b.1));
            let mut v = [0.0f64; 3];
            let mut failed = false;
            for (k, op) in Op::ALL.iter().enumerate() {
                match go(&a, &b, *op) {
                    Ok(o) => {
                        if !closed(&o.part.tris) {
                            fails.push(format!("case {case} {op:?}: not closed"));
                            failed = true;
                        }
                        v[k] = volume(&o.part);
                    }
                    // Nothing in common, or nothing left, is an answer.
                    Err(Stop::Failed(w)) if w.contains("nothing is left") => v[k] = 0.0,
                    Err(e) => {
                        fails.push(format!("case {case} {op:?}: {e:?}"));
                        failed = true;
                    }
                }
            }
            overlapping += (v[2] > 0.0) as usize;
            if !failed {
                let tol = 0.003 * (va + vb);
                if (v[0] + v[2] - (va + vb)).abs() > tol || (v[1] - (va - v[2])).abs() > tol {
                    fails.push(format!("case {case}: join {} subtract {} intersect {} of {va} and {vb}", v[0], v[1], v[2]));
                }
            }
        }
        assert!(overlapping > 40, "only {overlapping} of the placements overlapped");
        assert!(fails.is_empty(), "{} of 80 went wrong:\n{}", fails.len(), fails.join("\n"));
    }

    #[test]
    fn blank_slots_unused_points_and_a_model_turned_inside_out_are_all_taken_in_their_stride() {
        // What dynamic topology leaves: triangles with a corner twice, and a point nothing uses (even one that isn't a number).
        let mut a = sphere(3, 1.0, Vec3::ZERO);
        a.1.push([0, 0, 1]);
        a.1.push([5, 5, 5]);
        a.0.push(Vec3::splat(f32::NAN));
        let mut b = sphere(3, 1.0, Vec3::new(1.0, 0.0, 0.0));
        // The second came in facing inwards.
        for t in &mut b.1 {
            t.swap(1, 2);
        }
        let (va, vb) = (4.0 / 3.0 * std::f64::consts::PI, 4.0 / 3.0 * std::f64::consts::PI);
        let join = go(&a, &b, Op::Join).unwrap();
        assert!(closed(&join.part.tris));
        assert!(volume(&join.part) > va && volume(&join.part) < va + vb);
        assert!(join.part.tris.iter().all(|t| t[0] != t[1] && t[1] != t[2]));
        assert!(join.part.pos.iter().all(|p| p.is_finite()));
    }

    /// A rough timing: `cargo test --release boolean_timing -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn boolean_timing() {
        for level in [6u32, 7, 8] {
            let a = sphere(level, 1.0, Vec3::ZERO);
            let b = sphere(level, 1.0, Vec3::new(0.9, 0.1, 0.05));
            for op in Op::ALL {
                let t = std::time::Instant::now();
                let o = go(&a, &b, op).unwrap();
                println!("level {level} ({} tris each): {} {:.0} ms, {} pairs, {} out", a.1.len(), op.name(), t.elapsed().as_secs_f32() * 1000.0, o.report.pairs, o.part.tris.len());
            }
        }
    }
}
