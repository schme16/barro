//! Split to fit the printer: given the build volume, cut a model into parts that each fit it, keyed so they go back together, with the cuts kept
//! off thin parts and off the borders of face sets. No window, no card.
//!
//! **The plan** (`plan`) is made on the model as it stands, without cutting it. A region of the model (a box, and the triangles in it) that
//! doesn't fit is cut across its worst axis. How many cuts that axis needs is worked out first (the pieces can't be longer than the volume,
//! less the peg that stands out of each cut face), which leaves a window the next cut can lie in. Each place in the window is scored from the
//! cross section there, all in one pass over the region's triangles: how big the cut face would be (a small face is a small seam, and keys
//! need a face to sit on), how much of its outline runs through thin walls (the print check's wall thickness), and how near it runs to the
//! border of a face set (the head, a painted face). The cheapest place in the window is taken and the two sides are planned the same way,
//! so a figure that is too tall and too wide is cut as many times as it takes.
//!
//! **The cutting** (`execute`) follows the plan on the real triangles: each cut is a split (`cutparts.rs`), keyed (`printkey.rs`: the peg stands
//! on the upper part, so the plan leaves room for it), and each part ends labelled with its number (`printlabel.rs`). A plan is only axes of the
//! model's own, and a plane across the middle of nothing (between two bodies) is a cut with no face, which needs no key.

use std::sync::Mutex;
use std::sync::atomic::Ordering;

use glam::{Vec2, Vec3};
use rayon::prelude::*;

use crate::connectors::Solid;
use crate::cutparts::{self, Fill, Input, Options, Part, What};
use crate::mesh::is_blank;
use crate::printkey::{self, KeyOptions};
use crate::printlabel::{self, LabelOptions};
use crate::remesh::{Ctl, Stop};

/// What the plan looks at: the model, its face sets (a number a triangle, or none) and the wall thickness at each point (or none).
pub struct Model<'a> {
    pub pos: &'a [Vec3],
    pub tris: &'a [[u32; 3]],
    pub sets: &'a [u16],
    pub thick: &'a [f32],
}

/// A box.
#[derive(Clone, Copy, Debug)]
pub struct Aabb {
    pub lo: Vec3,
    pub hi: Vec3,
}

impl Aabb {
    const EVERYWHERE: Aabb = Aabb { lo: Vec3::splat(f32::MIN), hi: Vec3::splat(f32::MAX) };

    pub fn size(&self) -> Vec3 {
        self.hi - self.lo
    }
}

/// How the model is cut up. Lengths are in the model's units.
#[derive(Clone, Debug)]
pub struct FitOptions {
    /// What a part may measure along x (the width), y (the height) and z (the depth).
    pub volume: Vec3,
    /// Whether a part may be printed turned, so its longest side goes along the volume's longest, and so on.
    pub turn: bool,
    /// How far a connector stands out of the face it is on (0 for dowels and magnets).
    pub peg: f32,
    /// A cut whose outline is shorter than this is too small a face to key.
    pub min_len: f32,
    /// Walls thinner than this are thin.
    pub thin: f32,
    pub avoid_thin: bool,
    pub avoid_borders: bool,
    /// Prefer the small cut faces: the narrow places of the model.
    pub small_cuts: bool,
    /// How finely the places for a cut are looked at, and how far from a set's border a cut is kept.
    pub resolution: f32,
    pub margin: f32,
    pub max_parts: usize,
}

/// One cut: the plane (along an axis, at a place) across the region it cuts, and what the score looked at.
#[derive(Clone, Debug)]
pub struct PlanCut {
    pub axis: usize,
    pub at: f32,
    /// The region of the model the plane runs across (a box).
    pub region: Aabb,
    /// The length of the cut face's outline, how much of it is in thin walls (0 to 1), and how near the border of a face set it runs (0 to 1).
    pub len: f32,
    pub thin: f32,
    pub border: f32,
}

#[derive(Clone, Debug)]
pub struct PlanPart {
    pub bounds: Aabb,
    /// Its number, from the bottom up (1 to the number of parts).
    pub number: usize,
}

#[derive(Clone, Copy, Debug)]
pub enum Node {
    Leaf(usize),
    Split { cut: usize, lo: usize, hi: usize },
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub nodes: Vec<Node>,
    pub cuts: Vec<PlanCut>,
    pub parts: Vec<PlanPart>,
    pub ms: f32,
}

impl Plan {
    /// The part (by place in `parts`) that holds a point.
    pub fn part_at(&self, p: Vec3) -> usize {
        let mut at = 0;
        loop {
            match self.nodes[at] {
                Node::Leaf(i) => return i,
                Node::Split { cut, lo, hi } => {
                    let c = &self.cuts[cut];
                    at = if p[c.axis] < c.at { lo } else { hi };
                }
            }
        }
    }
}

/// Whether a box measuring `ext` goes in a volume `vol`, turned or not.
pub fn fits(ext: Vec3, vol: Vec3, turn: bool) -> bool {
    let slack = 1.0 + 1e-4;
    if turn {
        let (mut e, mut v) = (ext.to_array(), vol.to_array());
        e.sort_by(f32::total_cmp);
        v.sort_by(f32::total_cmp);
        (0..3).all(|i| e[i] <= v[i] * slack)
    } else {
        ext.x <= vol.x * slack && ext.y <= vol.y * slack && ext.z <= vol.z * slack
    }
}

/// The axis that overshoots the most, and the length the volume allows along it.
fn worst_axis(ext: Vec3, vol: Vec3, turn: bool) -> (usize, f32) {
    if turn {
        let mut by_ext = [0usize, 1, 2];
        by_ext.sort_by(|&a, &b| ext[b].total_cmp(&ext[a]));
        let mut v = vol.to_array();
        v.sort_by(|a, b| b.total_cmp(a));
        let k = (0..3).max_by(|&a, &b| (ext[by_ext[a]] / v[a]).total_cmp(&(ext[by_ext[b]] / v[b]))).unwrap();
        (by_ext[k], v[k])
    } else {
        let k = (0..3).max_by(|&a, &b| (ext[a] / vol[a]).total_cmp(&(ext[b] / vol[b]))).unwrap();
        (k, vol[k])
    }
}

/// Where in its bin a place is looked at: not the middle, so a model that is mirrored about a whole number is never cut exactly through its seam
/// (a plane through a row of points splits triangles into nothing, and the cross section there reads as empty).
const BIN_AT: f32 = 0.4137;

const LIVE: u8 = 1;
const THIN: u8 = 2;
const BORDER: u8 = 4;

/// A byte a triangle: live, thin (a point of it in a wall thinner than `thin`) and on the border of a face set (a point of it has triangles of another set).
fn flags_of(m: &Model, o: &FitOptions) -> Vec<u8> {
    let mut mixed = vec![false; m.pos.len()];
    if o.avoid_borders && m.sets.len() == m.tris.len() {
        let mut first = vec![u32::MAX; m.pos.len()];
        for (t, tri) in m.tris.iter().enumerate() {
            let s = m.sets[t] as u32;
            for &v in tri {
                let f = &mut first[v as usize];
                if *f == u32::MAX {
                    *f = s;
                } else if *f != s {
                    mixed[v as usize] = true;
                }
            }
        }
    }
    m.tris
        .par_iter()
        .map(|t| {
            if is_blank(*t) {
                return 0;
            }
            let mut f = LIVE;
            if o.avoid_thin && m.thick.len() == m.pos.len() {
                // A point of it in a thin wall is enough: the check tints points, and a ring round a thin place has one or two on it.
                if t.iter().any(|&v| m.thick[v as usize] < o.thin) {
                    f |= THIN;
                }
            }
            if t.iter().any(|&v| mixed[v as usize]) {
                f |= BORDER;
            }
            f
        })
        .collect()
}

fn tri_box(m: &Model, t: u32) -> (Vec3, Vec3) {
    let [a, b, c] = m.tris[t as usize].map(|v| m.pos[v as usize]);
    (a.min(b).min(c), a.max(b).max(c))
}

/// The box round what of the triangles `ids` is inside `region`.
fn bounds_of(m: &Model, ids: &[u32], region: &Aabb) -> Aabb {
    let (lo, hi) = ids
        .par_iter()
        .map(|&t| {
            let (l, h) = tri_box(m, t);
            (l.max(region.lo), h.min(region.hi))
        })
        .reduce(|| (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |a, b| (a.0.min(b.0), a.1.max(b.1)));
    Aabb { lo, hi }
}

/// What the cross sections of a region across one axis come to at each of `nb` places from `lo` to `lo + nb * step`: the length of the cut face's
/// outline, and how much of that is in thin walls and in triangles on a set's border. (The outline, not the area: a region is cut out of the model by
/// planes, so the outline of what's inside it is open where it meets them, and an open outline has no area of its own.)
struct Profile {
    lo: f32,
    len: Vec<f64>,
    thin: Vec<f64>,
    border: Vec<f64>,
}

fn profile(m: &Model, flags: &[u8], ids: &[u32], region: &Aabb, axis: usize, lo: f32, step: f32, nb: usize) -> Profile {
    let (p, q) = ((axis + 1) % 3, (axis + 2) % 3);
    let hi = lo + step * nb as f32;
    let blank = || (vec![0f64; nb], vec![0f64; nb], vec![0f64; nb]);
    let (len, thin, border) = ids
        .par_chunks(8192)
        .fold(blank, |mut acc, chunk| {
            for &t in chunk {
                let [a, b, c] = m.tris[t as usize].map(|v| m.pos[v as usize]);
                let (tmin, tmax) = (a[axis].min(b[axis]).min(c[axis]), a[axis].max(b[axis]).max(c[axis]));
                if tmax < lo || tmin > hi {
                    continue;
                }
                let j0 = (((tmin - lo) / step) - BIN_AT).ceil().max(0.0) as usize;
                let j1 = ((((tmax - lo) / step) - BIN_AT).floor() as isize).min(nb as isize - 1);
                if j1 < j0 as isize {
                    continue;
                }
                let f = flags[t as usize];
                for j in j0..=j1 as usize {
                    let plane = lo + (j as f32 + BIN_AT) * step;
                    let mut pts = [Vec2::ZERO; 2];
                    let mut k = 0;
                    for (u, v) in [(a, b), (b, c), (c, a)] {
                        let (du, dv) = (u[axis] - plane, v[axis] - plane);
                        if (du < 0.0) != (dv < 0.0) {
                            let at = u + (v - u) * (du / (du - dv));
                            if k < 2 {
                                pts[k] = Vec2::new(at[p], at[q]);
                            }
                            k += 1;
                        }
                    }
                    if k != 2 {
                        continue;
                    }
                    let mid = (pts[0] + pts[1]) * 0.5;
                    if mid.x < region.lo[p] || mid.x > region.hi[p] || mid.y < region.lo[q] || mid.y > region.hi[q] {
                        continue;
                    }
                    let l = pts[0].distance(pts[1]) as f64;
                    acc.0[j] += l;
                    if f & THIN != 0 {
                        acc.1[j] += l;
                    }
                    if f & BORDER != 0 {
                        acc.2[j] += l;
                    }
                }
            }
            acc
        })
        .reduce(blank, |mut a, b| {
            for i in 0..nb {
                a.0[i] += b.0[i];
                a.1[i] += b.1[i];
                a.2[i] += b.2[i];
            }
            a
        });
    Profile { lo, len, thin, border }
}

/// Plans the cuts that bring every part of `m` inside the volume. Nothing is cut: see `execute`.
pub fn plan(m: &Model, o: &FitOptions, ctl: &Ctl) -> Result<Plan, Stop> {
    let t0 = std::time::Instant::now();
    let fail = |s: String| Err(Stop::Failed(s));
    let flags = flags_of(m, o);
    let all: Vec<u32> = (0..m.tris.len() as u32).into_par_iter().filter(|&t| flags[t as usize] & LIVE != 0).collect();
    if all.is_empty() {
        return fail("there is no model to split".into());
    }
    let mut nodes = vec![Node::Leaf(usize::MAX)];
    let mut cuts: Vec<PlanCut> = Vec::new();
    let mut parts: Vec<PlanPart> = Vec::new();
    // Regions still to look at: the node they fill, their triangles, the box they are cut to, and on which axes a peg already stands out of their low face.
    let mut work: Vec<(usize, Vec<u32>, Aabb, [bool; 3])> = vec![(0, all, Aabb::EVERYWHERE, [false; 3])];
    let mut seen = 0usize;
    while let Some((node, ids, region, peg)) = work.pop() {
        if ctl.cancel.load(Ordering::Relaxed) {
            return Err(Stop::Cancelled);
        }
        seen += 1;
        (ctl.say)((seen as f32 / (seen + work.len() + 1) as f32).min(0.95));
        let tight = bounds_of(m, &ids, &region);
        let mut ext = tight.size();
        for i in 0..3 {
            if peg[i] {
                ext[i] += o.peg;
            }
        }
        if fits(ext, o.volume, o.turn) {
            nodes[node] = Node::Leaf(parts.len());
            parts.push(PlanPart { bounds: tight, number: 0 });
            continue;
        }
        let (axis, limit) = worst_axis(ext, o.volume, o.turn);
        let pl = o.peg;
        let old = if peg[axis] { pl } else { 0.0 };
        if limit <= pl * 1.2 {
            return fail(format!("the build volume is too small for connectors that stand {:.1} out of the face", pl));
        }
        let (a, b) = (tight.lo[axis], tight.hi[axis]);
        let mut k = 2usize;
        while (b - a) + (k - 1) as f32 * pl + old > k as f32 * limit * (1.0 + 1e-5) {
            k += 1;
            if k > o.max_parts {
                break;
            }
        }
        if parts.len() + work.len() + k > o.max_parts {
            return fail(format!("it would take more than {} parts: the build volume is small for this model", o.max_parts));
        }
        // Where the next cut may lie: the piece below it fits, and what's above it can still be cut into the rest.
        let (cmin0, cmax0) = (b - (k - 1) as f32 * (limit - pl), a + limit - old);
        let guard = 0.12 * limit;
        let (mut cmin, mut cmax) = (cmin0.max(a + guard), cmax0.min(b - guard));
        if cmin > cmax {
            (cmin, cmax) = (cmin0, cmax0);
        }
        if cmin > cmax {
            let mid = (cmin + cmax) * 0.5;
            (cmin, cmax) = (mid, mid);
        }
        let mgn = o.margin.max(0.0);
        let (plo, phi) = (cmin - mgn, cmax + mgn);
        let nb = (((phi - plo) / o.resolution.max(1e-9)).ceil() as usize).clamp(1, 600);
        let step = ((phi - plo) / nb as f32).max(1e-9);
        let pr = profile(m, &flags, &ids, &region, axis, plo, step, nb);
        let len_ref = pr.len.iter().copied().fold(0.0f64, f64::max).max(1e-12);
        let mbins = (mgn / step).ceil() as usize;
        let ideal = a + (b - a) / k as f32;
        let mut best: Option<(f32, usize)> = None;
        for j in 0..nb {
            let c = pr.lo + (j as f32 + BIN_AT) * step;
            if c < cmin - 1e-6 || c > cmax + 1e-6 {
                continue;
            }
            let len = pr.len[j];
            let thin = if pr.len[j] > 0.0 { pr.thin[j] / pr.len[j] } else { 0.0 };
            let near = (j.saturating_sub(mbins)..=(j + mbins).min(nb - 1)).map(|i| if pr.len[i] > 0.0 { pr.border[i] / pr.len[i] } else { 0.0 }).fold(0.0f64, f64::max);
            let mut cost = if o.small_cuts { len / len_ref } else { 0.0 };
            if o.avoid_thin {
                cost += 3.0 * thin;
            }
            if o.avoid_borders {
                cost += 1.5 * near;
            }
            if o.min_len > 0.0 && len > 0.0 && (len as f32) < o.min_len {
                cost += 4.0;
            }
            cost += 0.25 * ((c - ideal).abs() / limit) as f64;
            if best.is_none_or(|(bc, _)| (cost as f32) < bc) {
                best = Some((cost as f32, j));
            }
        }
        let (at, len, thin, border) = match best {
            Some((_, j)) => {
                let near = (j.saturating_sub(mbins)..=(j + mbins).min(nb - 1)).map(|i| if pr.len[i] > 0.0 { pr.border[i] / pr.len[i] } else { 0.0 }).fold(0.0f64, f64::max);
                (pr.lo + (j as f32 + BIN_AT) * step, pr.len[j] as f32, if pr.len[j] > 0.0 { (pr.thin[j] / pr.len[j]) as f32 } else { 0.0 }, near as f32)
            }
            None => ((cmin + cmax) * 0.5, 0.0, 0.0, 0.0),
        };
        let at = at.clamp(a + (b - a) * 1e-3, b - (b - a) * 1e-3);
        let lo_ids: Vec<u32> = ids.par_iter().copied().filter(|&t| tri_box(m, t).0[axis] < at).collect();
        let hi_ids: Vec<u32> = ids.par_iter().copied().filter(|&t| tri_box(m, t).1[axis] > at).collect();
        let (mut lo_region, mut hi_region) = (region, region);
        lo_region.hi[axis] = at;
        hi_region.lo[axis] = at;
        let mut hi_peg = peg;
        hi_peg[axis] = true;
        let cut = cuts.len();
        cuts.push(PlanCut { axis, at, region: tight, len, thin, border });
        let (lo_node, hi_node) = (nodes.len(), nodes.len() + 1);
        nodes.push(Node::Leaf(usize::MAX));
        nodes.push(Node::Leaf(usize::MAX));
        nodes[node] = Node::Split { cut, lo: lo_node, hi: hi_node };
        work.push((hi_node, hi_ids, hi_region, hi_peg));
        work.push((lo_node, lo_ids, lo_region, peg));
    }
    // Numbered from the bottom up (the model's y), then front to back and left to right.
    let mut order: Vec<usize> = (0..parts.len()).collect();
    let key = |i: usize| {
        let c = (parts[i].bounds.lo + parts[i].bounds.hi) * 0.5;
        (c.y, c.z, c.x)
    };
    order.sort_by(|&a, &b| {
        let (ka, kb) = (key(a), key(b));
        ka.0.total_cmp(&kb.0).then(ka.1.total_cmp(&kb.1)).then(ka.2.total_cmp(&kb.2))
    });
    for (n, &i) in order.iter().enumerate() {
        parts[i].number = n + 1;
    }
    Ok(Plan { nodes, cuts, parts, ms: t0.elapsed().as_secs_f32() * 1000.0 })
}

/// How the parts are made: keyed, and labelled.
#[derive(Clone, Debug)]
pub struct Exec {
    /// The connectors for each cut (the pegs stand on the upper part, whatever the options say).
    pub key: Option<KeyOptions>,
    pub label: Option<LabelSpec>,
}

#[derive(Clone, Debug)]
pub struct LabelSpec {
    pub opts: LabelOptions,
    pub prefix: String,
    /// "3/7" rather than "3".
    pub of_total: bool,
}

/// What cutting did, for the line the window says.
#[derive(Clone, Copy, Debug, Default)]
pub struct ExecReport {
    pub cuts: usize,
    pub pegs: usize,
    pub dowels: usize,
    pub magnets: usize,
    /// Cuts that got no connector (no room, or nothing to key across a gap).
    pub unkeyed: usize,
    pub labelled: usize,
    pub unlabelled: usize,
    /// Parts that came out over the volume (after the pegs stood out).
    pub over: usize,
}

pub struct Executed {
    /// The parts, number 1 first.
    pub parts: Vec<Part>,
    /// The dowels of every cut, lying side by side beside the model.
    pub dowels: Option<Part>,
    pub report: ExecReport,
}

fn input_of(p: &Part) -> Input<'_> {
    Input { pos: &p.pos, tris: &p.tris, mask: &p.mask, hidden: &p.hidden, sets: &p.sets }
}

struct Run<'a> {
    plan: &'a Plan,
    ex: &'a Exec,
    ctl: &'a Ctl<'a>,
    total: usize,
    done: Mutex<usize>,
    leaves: Mutex<Vec<(usize, Part)>>,
    dowels: Mutex<Vec<Solid>>,
    report: Mutex<ExecReport>,
}

impl Run<'_> {
    fn step(&self) -> usize {
        *self.done.lock().unwrap()
    }

    fn tick(&self) {
        let mut d = self.done.lock().unwrap();
        *d += 1;
        (self.ctl.say)((*d as f32 / self.total as f32).min(0.98));
    }

    fn walk(&self, part: Part, node: usize, caps: Vec<u16>) -> Result<(), Stop> {
        if self.ctl.cancel.load(Ordering::Relaxed) {
            return Err(Stop::Cancelled);
        }
        match self.plan.nodes[node] {
            Node::Leaf(i) => {
                let mut part = part;
                let number = self.plan.parts[i].number;
                if let Some(l) = &self.ex.label {
                    let text = printlabel::part_text(&l.prefix, number, self.plan.parts.len(), l.of_total);
                    let from = self.step();
                    let say = |f: f32| (self.ctl.say)(((from as f32 + f) / self.total as f32).min(0.98));
                    let ctl = Ctl { say: &say, cancel: self.ctl.cancel };
                    match printlabel::label_caps(&part, &caps, &text, &l.opts, &ctl)? {
                        Some(done) => {
                            part = done.part;
                            self.report.lock().unwrap().labelled += 1;
                        }
                        None => self.report.lock().unwrap().unlabelled += 1,
                    }
                }
                self.tick();
                self.leaves.lock().unwrap().push((i, part));
                Ok(())
            }
            Node::Split { cut, lo, hi } => {
                let c = &self.plan.cuts[cut];
                let mut normal = Vec3::ZERO;
                normal[c.axis] = 1.0;
                let (mut a, mut b) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
                for p in &part.pos {
                    a = a.min(*p);
                    b = b.max(*p);
                }
                let mut point = (a + b) * 0.5;
                point[c.axis] = c.at;
                let reach = (b - a).length() * 0.75 + 1e-3;
                let vol = printkey::plane_volume(point, normal, reach).ok_or_else(|| Stop::Failed("a cut has no direction".to_string()))?;
                let top = part.sets.iter().copied().max().unwrap_or(0);
                let cap_set = if top < u16::MAX { top + 1 } else { 0 };
                let opts = Options { what: What::Split, remove_inside: true, fill: Fill::Even, spread: 1.0, cap_set, visible_only: false, cap_open: false };
                let from = self.step();
                let say = |f: f32| (self.ctl.say)(((from as f32 + f * 0.5) / self.total as f32).min(0.98));
                let ctl = Ctl { say: &say, cancel: self.ctl.cancel };
                let mut out = cutparts::run(&input_of(&part), &[vol], &opts, &ctl)?;
                drop(part);
                {
                    self.report.lock().unwrap().cuts += 1;
                }
                if let Some(k) = &self.ex.key {
                    let say2 = |f: f32| (self.ctl.say)(((from as f32 + 0.5 + f * 0.5) / self.total as f32).min(0.98));
                    let ctl2 = Ctl { say: &say2, cancel: self.ctl.cancel };
                    let k = KeyOptions { pegs_on_piece: false, ..k.clone() };
                    match printkey::key_split(&out, &k, cap_set, &ctl2) {
                        Ok(keyed) => {
                            let mut r = self.report.lock().unwrap();
                            r.pegs += keyed.report.pegs;
                            r.dowels += keyed.report.dowels;
                            r.magnets += keyed.report.magnets;
                            if keyed.report.unkeyed > 0 {
                                r.unkeyed += 1;
                            }
                            drop(r);
                            self.dowels.lock().unwrap().extend(keyed.dowel_solids);
                            out = keyed.out;
                        }
                        Err(Stop::Failed(_)) => self.report.lock().unwrap().unkeyed += 1,
                        Err(e) => return Err(e),
                    }
                }
                self.tick();
                let mut caps = caps;
                if cap_set != 0 {
                    caps.push(cap_set);
                }
                let piece = out.piece.take().ok_or_else(|| Stop::Failed("a cut gave no piece".to_string()))?;
                self.walk(out.main, hi, caps.clone())?;
                self.walk(piece, lo, caps)
            }
        }
    }
}

/// Cuts `input` as the plan says: each cut a keyed split, each part labelled, the parts numbered (number 1 first), the dowels of all the cuts
/// laid together beside the model. `volume` and `turn` are what the plan was made for, to count the parts that came out over.
pub fn execute(input: Part, plan: &Plan, volume: Vec3, turn: bool, ex: &Exec, ctl: &Ctl) -> Result<Executed, Stop> {
    let run = Run {
        plan,
        ex,
        ctl,
        total: (plan.cuts.len() + plan.parts.len()).max(1),
        done: Mutex::new(0),
        leaves: Mutex::new(Vec::new()),
        dowels: Mutex::new(Vec::new()),
        report: Mutex::new(ExecReport::default()),
    };
    run.walk(input, 0, Vec::new())?;
    let mut leaves = run.leaves.into_inner().unwrap();
    leaves.sort_by_key(|(i, _)| plan.parts[*i].number);
    let mut report = run.report.into_inner().unwrap();
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for (_, p) in &leaves {
        let (mut a, mut b) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for v in &p.pos {
            a = a.min(*v);
            b = b.max(*v);
        }
        lo = lo.min(a);
        hi = hi.max(b);
        if !fits(b - a, volume, turn) {
            report.over += 1;
        }
    }
    let dowels = printkey::lay_dowels(&run.dowels.into_inner().unwrap(), lo, hi);
    Ok(Executed { parts: leaves.into_iter().map(|(_, p)| p).collect(), dowels, report })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;

    /// A closed surface of revolution about y: `rings` are (y, radius), `n` points round each; a flat cap at each end.
    pub(crate) fn lathe(rings: &[(f32, f32)], n: usize) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let mut pos = Vec::new();
        for &(y, r) in rings {
            for i in 0..n {
                let a = i as f32 / n as f32 * std::f32::consts::TAU;
                pos.push(Vec3::new(a.cos() * r, y, a.sin() * r));
            }
        }
        let mut tris = Vec::new();
        let n = n as u32;
        for k in 0..rings.len() as u32 - 1 {
            for i in 0..n {
                let j = (i + 1) % n;
                let (a, b) = (k * n, (k + 1) * n);
                tris.push([a + i, b + i, b + j]);
                tris.push([a + i, b + j, a + j]);
            }
        }
        let (c0, c1) = (pos.len() as u32, pos.len() as u32 + 1);
        pos.push(Vec3::new(0.0, rings[0].0, 0.0));
        pos.push(Vec3::new(0.0, rings[rings.len() - 1].0, 0.0));
        let top = (rings.len() as u32 - 1) * n;
        for i in 0..n {
            let j = (i + 1) % n;
            tris.push([c0, i, j]);
            tris.push([c1, top + j, top + i]);
        }
        (pos, tris)
    }

    fn volume(pos: &[Vec3], tris: &[[u32; 3]]) -> f32 {
        tris.iter().map(|t| pos[t[0] as usize].dot(pos[t[1] as usize].cross(pos[t[2] as usize])) / 6.0).sum()
    }

    fn closed(tris: &[[u32; 3]]) -> bool {
        let mut dir: HashMap<(u32, u32), u32> = HashMap::new();
        for t in tris {
            for k in 0..3 {
                *dir.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
            }
        }
        dir.iter().all(|(&(a, b), &n)| n == 1 && dir.contains_key(&(b, a)))
    }

    /// A head and a body on a thin neck: 25 up the body, 10 of neck, 25 of head.
    fn dumbbell() -> (Vec<Vec3>, Vec<[u32; 3]>) {
        lathe(&[(0.0, 14.0), (24.0, 14.0), (25.0, 2.0), (30.0, 2.3), (35.0, 2.0), (36.0, 14.0), (60.0, 14.0)], 31)
    }

    fn opts(volume: Vec3) -> FitOptions {
        FitOptions { volume, turn: false, peg: 0.0, min_len: 0.0, thin: 6.0, avoid_thin: true, avoid_borders: true, small_cuts: true, resolution: 0.5, margin: 2.0, max_parts: 64 }
    }

    fn plan_of(pos: &[Vec3], tris: &[[u32; 3]], sets: &[u16], o: &FitOptions) -> Result<Plan, Stop> {
        let cancel = AtomicBool::new(false);
        let thick = crate::printcheck::wall_thickness(pos, tris, o.thin * 1.5, &|| false).unwrap();
        plan(&Model { pos, tris, sets, thick: &thick }, o, &Ctl { say: &|_| {}, cancel: &cancel })
    }

    #[test]
    fn a_model_that_fits_is_one_part() {
        let (pos, tris) = dumbbell();
        let p = plan_of(&pos, &tris, &[], &opts(Vec3::new(40.0, 80.0, 40.0))).unwrap();
        assert_eq!((p.parts.len(), p.cuts.len()), (1, 0));
        assert_eq!(p.parts[0].number, 1);
    }

    #[test]
    fn the_cut_goes_through_the_narrow_neck_when_thin_parts_do_not_matter() {
        let (pos, tris) = dumbbell();
        let mut o = opts(Vec3::new(40.0, 40.0, 40.0));
        o.avoid_thin = false;
        let p = plan_of(&pos, &tris, &[], &o).unwrap();
        assert_eq!(p.parts.len(), 2);
        let c = &p.cuts[0];
        assert_eq!(c.axis, 1);
        assert!(c.at > 24.9 && c.at < 36.1, "cut at {}", c.at);
        assert!(c.len < 30.0, "{}", c.len);
    }

    #[test]
    fn the_cut_keeps_off_the_thin_neck_when_asked() {
        let (pos, tris) = dumbbell();
        let p = plan_of(&pos, &tris, &[], &opts(Vec3::new(40.0, 40.0, 40.0))).unwrap();
        assert_eq!(p.parts.len(), 2);
        let c = &p.cuts[0];
        assert!(c.at < 25.0 || c.at > 35.0, "cut at {} is through the neck", c.at);
        assert!(c.thin < 0.1, "{}", c.thin);
        // Each part fits.
        for part in &p.parts {
            assert!(fits(part.bounds.size(), Vec3::new(40.0, 40.0, 40.0), false), "{:?}", part.bounds);
        }
        // The lower part is number 1.
        let lower = p.part_at(Vec3::new(0.0, 5.0, 0.0));
        assert_eq!(p.parts[lower].number, 1);
    }

    #[test]
    fn the_cut_keeps_away_from_the_border_of_a_face_set() {
        // A plain column 60 tall; the border of a set at 28 (a bit under the middle), which a cut at the ideal place (30) would be near.
        let rings: Vec<(f32, f32)> = (0..=30).map(|i| (i as f32 * 2.0, 10.0)).collect();
        let (pos, tris) = lathe(&rings, 32);
        let sets: Vec<u16> = tris.iter().map(|t| if (pos[t[0] as usize].y + pos[t[1] as usize].y + pos[t[2] as usize].y) / 3.0 < 28.0 { 1 } else { 2 }).collect();
        let mut o = opts(Vec3::new(40.0, 40.0, 40.0));
        o.avoid_borders = false;
        let near = plan_of(&pos, &tris, &sets, &o).unwrap().cuts[0].at;
        o.avoid_borders = true;
        let away = plan_of(&pos, &tris, &sets, &o).unwrap().cuts[0].at;
        assert!((near - 30.0).abs() < 1.5, "without: {near}");
        assert!((away - 28.0).abs() > 2.0, "with: {away}");
    }

    #[test]
    fn a_long_model_is_cut_in_as_many_as_it_takes_and_pegs_are_allowed_for() {
        let (pos, tris) = lathe(&[(0.0, 8.0), (50.0, 8.0), (100.0, 8.0), (150.0, 8.0), (200.0, 8.0)], 24);
        let mut o = opts(Vec3::new(60.0, 60.0, 60.0));
        o.peg = 5.0;
        let p = plan_of(&pos, &tris, &[], &o).unwrap();
        // 200 long, 60 volume less 5 for a peg on all but the first: 3 parts would be 60 + 55 + 55 = 170, so four.
        assert_eq!(p.parts.len(), 4, "{:?}", p.cuts.iter().map(|c| c.at).collect::<Vec<_>>());
        let mut ys: Vec<f32> = p.cuts.iter().map(|c| c.at).collect();
        ys.sort_by(f32::total_cmp);
        let mut edges = vec![0.0];
        edges.extend(ys.iter().copied());
        edges.push(200.0);
        for (i, w) in edges.windows(2).enumerate() {
            let len = w[1] - w[0] + if i > 0 { 5.0 } else { 0.0 };
            assert!(len <= 60.0 + 1e-3, "part {i} is {len}");
        }
        // A volume the connectors alone fill is refused.
        o.volume = Vec3::splat(5.0);
        assert!(plan_of(&pos, &tris, &[], &o).is_err());
    }

    #[test]
    fn turning_a_part_lets_it_use_the_volumes_long_side() {
        let (pos, tris) = lathe(&[(0.0, 10.0), (100.0, 10.0)], 24);
        // 20 x 100 x 20 into 110 x 30 x 30: no cut when it may be turned, and a cut when it must stand as it is.
        let mut o = opts(Vec3::new(110.0, 30.0, 30.0));
        o.turn = true;
        assert_eq!(plan_of(&pos, &tris, &[], &o).unwrap().parts.len(), 1);
        o.turn = false;
        assert_eq!(plan_of(&pos, &tris, &[], &o).unwrap().parts.len(), 4);
    }

    #[test]
    fn cutting_follows_the_plan_into_closed_numbered_labelled_keyed_parts() {
        let (pos, tris) = lathe(&[(0.0, 14.0), (50.0, 14.0), (100.0, 14.0)], 40);
        let whole = volume(&pos, &tris);
        let o = opts(Vec3::new(50.0, 70.0, 50.0));
        let plan = plan_of(&pos, &tris, &[], &o).unwrap();
        assert_eq!(plan.parts.len(), 2);
        let ex = Exec {
            key: Some(KeyOptions { radius: 2.0, length: 5.0, count: 2, ..KeyOptions::default() }),
            label: Some(LabelSpec { opts: LabelOptions::in_mm(1.0, false, 0.5), prefix: String::new(), of_total: false }),
        };
        let cancel = AtomicBool::new(false);
        let done = execute(Part { pos: pos.clone(), tris: tris.clone(), ..Part::default() }, &plan, o.volume, o.turn, &ex, &Ctl { say: &|_| {}, cancel: &cancel }).unwrap();
        assert_eq!(done.parts.len(), 2);
        assert_eq!((done.report.cuts, done.report.pegs, done.report.unkeyed, done.report.labelled), (1, 2, 0, 2));
        for p in &done.parts {
            assert!(closed(&p.tris));
        }
        // Number 1 is the lower part; together they hold about the model's volume (pegs and sockets balance, the numbers are small).
        let ys: Vec<f32> = done.parts.iter().map(|p| p.pos.iter().map(|v| v.y).sum::<f32>() / p.pos.len() as f32).collect();
        assert!(ys[0] < ys[1]);
        let total: f32 = done.parts.iter().map(|p| volume(&p.pos, &p.tris)).sum();
        assert!((total - whole).abs() < whole * 0.02, "{total} against {whole}");
    }

    #[test]
    fn a_painted_model_split_to_fit_gives_each_part_a_painting_of_its_own_and_one_undo_has_the_whole() {
        use crate::mesh::SculptMesh;
        use std::sync::Arc;
        use crate::skinundo_tests::{painted, undo_brings_the_painting_back};
        // A painted ball with maps of a size a real painting has, cut into slices.
        let m = painted(4);
        let old = Arc::new(crate::skin::Skin::baked([vec![128u8; 2048 * 2048 * 4], vec![128u8; 2048 * 2048 * 4], vec![128u8; 2048 * 2048 * 4]], 2048, (*m.skin().unwrap().uv).clone(), m.tris.clone()).unwrap());
        let (pos, tris): (Vec<Vec3>, Vec<[u32; 3]>) = (m.pos.iter().map(|p| *p * 20.0).collect(), m.tris.to_vec());
        let o = opts(Vec3::new(45.0, 2.2, 45.0));
        let plan = plan_of(&pos, &tris, &[], &o).unwrap();
        assert!(plan.parts.len() >= 16, "{} parts", plan.parts.len());
        let ex = Exec { key: None, label: None };
        let cancel = AtomicBool::new(false);
        let ctl = Ctl { say: &|_| {}, cancel: &cancel };
        let done = execute(Part { pos: pos.clone(), tris: tris.clone(), ..Part::default() }, &plan, o.volume, o.turn, &ex, &ctl).unwrap();
        let baker = crate::rebake::Rebaker::new(&old, &pos, &tris).unwrap();
        let mut parts: Vec<SculptMesh> = done.parts.into_iter().map(|p| SculptMesh::from_shared(p.pos, Arc::new(p.tris))).collect();
        for part in parts.iter_mut() {
            crate::skincarry::bake_piece(&baker, part, &ctl).unwrap();
            let skin = part.skin().expect("every part is painted");
            assert_eq!(skin.uv.len(), part.tris.len() * 3);
            assert!(skin.side >= 512 && skin.side <= old.side, "side {}", skin.side);
            assert!(Arc::ptr_eq(&skin.tris, &part.tris));
        }
        assert!(parts.iter().any(|p| p.skin().unwrap().side < old.side), "a slice that is a small share of the model needs less than the whole of the maps");
        assert!(parts.iter().map(|p| p.skin().unwrap().side).min().unwrap() <= old.side / 2, "a thin slice's map is at most half the side");
        // The model in hand is the first part: one undo has the whole model and its painting, which the step kept on its own side.
        let mut whole = SculptMesh::from_shared(m.pos.iter().map(|p| *p * 20.0).collect(), m.tris.clone());
        whole.skin = Some(Arc::new(old.relaid((*old.uv).clone(), Vec::new(), whole.tris.clone())));
        let first = parts.remove(0);
        undo_brings_the_painting_back(whole, first);
    }

    /// Cuts every triangle into four at its edges' middles, `times` times (the shape stays, and a triangle's set goes to its pieces).
    fn subdivided(pos: &mut Vec<Vec3>, tris: &mut Vec<[u32; 3]>, sets: &mut Vec<u16>, times: usize) {
        for _ in 0..times {
            let mut mid: HashMap<(u32, u32), u32> = HashMap::new();
            let mut out: Vec<[u32; 3]> = Vec::with_capacity(tris.len() * 4);
            let mut out_sets: Vec<u16> = Vec::with_capacity(tris.len() * 4);
            for (t, &[a, b, c]) in tris.iter().enumerate() {
                let mut m = |u: u32, v: u32, pos: &mut Vec<Vec3>| *mid.entry((u.min(v), u.max(v))).or_insert_with(|| {
                    pos.push((pos[u as usize] + pos[v as usize]) * 0.5);
                    pos.len() as u32 - 1
                });
                let (ab, bc, ca) = (m(a, b, pos), m(b, c, pos), m(c, a, pos));
                out.extend([[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]]);
                out_sets.extend([sets[t]; 4]);
            }
            *tris = out;
            *sets = out_sets;
        }
    }

    /// `cargo test --release split_fit_timing -- --ignored --nocapture`: the shipped male figure, 300 mm tall, cut at 4 times subdivision's worth of
    /// triangles (5.5 million) into a 120 x 120 x 150 mm volume with connectors and labels: how long the plan and the cutting take, and how many parts.
    #[test]
    #[ignore]
    fn split_fit_timing() {
        let (_, bytes) = crate::starters::ASSETS.iter().find(|(n, _)| *n == "male").unwrap();
        let f = crate::starterfile::decode(bytes).unwrap();
        let (mut pos, mut tris, mut sets) = (f.pos, f.tris, f.sets);
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for p in &pos {
            lo = lo.min(*p);
            hi = hi.max(*p);
        }
        let k = 300.0 / (hi.y - lo.y);
        for p in pos.iter_mut() {
            *p = (*p - Vec3::new((lo.x + hi.x) * 0.5, lo.y, (lo.z + hi.z) * 0.5)) * k;
        }
        let want: usize = std::env::var("BARRO_FIT_TRIS").ok().and_then(|v| v.parse().ok()).unwrap_or(5_200_000);
        while tris.len() * 4 <= want * 5 / 4 && tris.len() < want {
            subdivided(&mut pos, &mut tris, &mut sets, 1);
        }
        println!("figure: {} triangles, {:.0} x {:.0} x {:.0} mm", tris.len(), (hi.x - lo.x) * k, (hi.y - lo.y) * k, (hi.z - lo.z) * k);
        let o = FitOptions { volume: Vec3::new(120.0, 150.0, 120.0), turn: false, peg: 5.0, min_len: 40.0, thin: 3.0, avoid_thin: true, avoid_borders: true, small_cuts: true, resolution: 0.5, margin: 3.0, max_parts: 64 };
        let cancel = AtomicBool::new(false);
        let ctl = Ctl { say: &|_| {}, cancel: &cancel };
        let t = std::time::Instant::now();
        let thick = crate::printcheck::wall_thickness(&pos, &tris, o.thin * 1.5, &|| false).unwrap();
        let walls = t.elapsed().as_secs_f32() * 1000.0;
        let plan = plan(&Model { pos: &pos, tris: &tris, sets: &sets, thick: &thick }, &o, &ctl).unwrap();
        println!("walls {walls:.0} ms, plan {:.0} ms: {} parts, {} cuts", plan.ms, plan.parts.len(), plan.cuts.len());
        for c in &plan.cuts {
            println!("  cut {} at {:.1}: outline {:.0} mm, thin {:.0}%, border {:.0}%", "xyz".chars().nth(c.axis).unwrap(), c.at, c.len, c.thin * 100.0, c.border * 100.0);
        }
        let ex = Exec {
            key: Some(KeyOptions { radius: 2.5, length: 5.0, count: 2, ..KeyOptions::default() }),
            label: Some(LabelSpec { opts: LabelOptions::in_mm(1.0, false, 0.5), prefix: String::new(), of_total: false }),
        };
        let t = std::time::Instant::now();
        let done = execute(Part { pos, tris, sets, ..Part::default() }, &plan, o.volume, o.turn, &ex, &ctl).unwrap();
        println!("cut, keyed and labelled in {:.0} ms: {:?}", t.elapsed().as_secs_f32() * 1000.0, done.report);
        for (i, p) in done.parts.iter().enumerate() {
            let (mut a, mut b) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
            for v in &p.pos {
                a = a.min(*v);
                b = b.max(*v);
            }
            println!("  part {}: {} triangles, {:.0} x {:.0} x {:.0} mm, closed {}", i + 1, p.tris.len(), b.x - a.x, b.y - a.y, b.z - a.z, closed(&p.tris));
        }
    }
}
