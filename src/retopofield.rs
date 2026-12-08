//! The fields quad retopology steers by (`retopo.rs`): an orientation field and a position field over the model, smoothed on a hierarchy.
//! GPU-free, and run on a worker.
//!
//! This follows Instant Meshes (Jakob et al. 2015). Every point holds a **direction** in its tangent plane that only counts modulo a quarter
//! turn (a 4-RoSy), and a **position**: one node of the square lattice the quads will be cut from, whose rows run along the direction and which
//! is a quad's width apart. Neighbours pull each other: a point takes the neighbours' directions, each turned by the quarter turn that suits it,
//! and the lattice nodes of its neighbours that lie nearest it. Done only between neighbours that would take thousands of sweeps to spread over a
//! model, so the points are paired off into a coarser model, again and again, the fields are solved on the coarsest and each finer level starts from
//! the coarser one's answer (a multigrid).
//!
//! Two things bend the fields to the model:
//!
//! - **Hard constraints** on feature lines (a face set's border, a hole's rim, a crease): the direction runs along the line and the lattice has a
//!   row on it, so edge loops follow it. Where a line turns sharply or ends the lattice has a node exactly on the point.
//! - **A soft prior** from the principal curvature: where the surface bends one way more than the other, the direction leans along the bend.

use glam::Vec3;
use rayon::prelude::*;

use crate::remesh::{Ctl, Stop};

pub const NONE: u32 = u32::MAX;
/// The coarsest level has at most this many points (or the model can't be paired off any more).
const COARSEST: usize = 24;
/// Sweeps of Gauss-Seidel on the coarsest level, where the model's whole shape (and where the defects sit) is decided.
const SWEEPS_COARSEST: usize = 40;
/// Sweeps on every other level.
const SWEEPS: usize = 6;
/// Two points are only paired if their normals are no further apart than this (cosine).
const PAIR_FACING: f32 = 0.2;

/// What a position constraint holds a point to.
pub const FREE: u8 = 0;
pub const LINE: u8 = 1;
pub const POINT: u8 = 2;

/// One level of the hierarchy: the model's points, or points that stand for several of the level below.
pub struct Level {
    pub p: Vec<Vec3>,
    pub n: Vec<Vec3>,
    pub area: Vec<f32>,
    /// The lattice spacing at each point.
    pub scale: Vec<f32>,
    pub start: Vec<u32>,
    pub nbr: Vec<u32>,
    pub w: Vec<f32>,
    /// A direction held to: its length is the share of the point that is held (1 when it is all a feature line).
    pub hard: Vec<Vec3>,
    /// A direction leaned towards: its length is how hard.
    pub soft: Vec<Vec3>,
    /// What the position is held to (`FREE`, `LINE` or `POINT`), the point the line passes through, its direction, and the share held.
    pub kind: Vec<u8>,
    pub cp: Vec<Vec3>,
    pub cd: Vec<Vec3>,
    pub cw: Vec<f32>,
    /// For each point of the level below, the point here that stands for it (empty on level 0).
    pub parent: Vec<u32>,
    pub o: Vec<Vec3>,
    pub q: Vec<Vec3>,
}

impl Level {
    /// A level with its points, normals, areas, links and constraints; the fields are set when it is solved.
    pub fn len(&self) -> usize {
        self.p.len()
    }

    #[inline]
    fn links(&self, i: usize) -> std::ops::Range<usize> {
        self.start[i] as usize..self.start[i + 1] as usize
    }
}

/// `v` (in the plane of normal `from`) turned about the axis the normals share into the plane of `to`.
#[inline]
pub fn rotate_into(v: Vec3, from: Vec3, to: Vec3) -> Vec3 {
    let c = from.dot(to);
    let axis = from.cross(to);
    let s2 = axis.length_squared();
    if s2 < 1e-12 {
        return if c > 0.0 { v } else { v - to * to.dot(v) };
    }
    let s = s2.sqrt();
    let k = axis / s;
    v * c + k.cross(v) * s + k * (k.dot(v) * (1.0 - c))
}

/// The turn of `v` (in the plane of normal `n`) by whole quarter turns that lies nearest `to`.
#[inline]
fn quarter_to(v: Vec3, n: Vec3, to: Vec3) -> Vec3 {
    let b = n.cross(v);
    let (da, db) = (v.dot(to), b.dot(to));
    if da.abs() >= db.abs() { if da >= 0.0 { v } else { -v } } else if db >= 0.0 { b } else { -b }
}

/// A direction in the tangent plane of `n`, the same for the same `i`, whichever way the points are numbered.
fn scatter(i: usize, n: Vec3) -> Vec3 {
    let mut h = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03;
    h ^= h >> 29;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 32;
    let a = (h & 0xFFFF_FFFF) as f32 / 4_294_967_296.0 * std::f32::consts::TAU;
    let any = if n.x.abs() < 0.7 { Vec3::X } else { Vec3::Y };
    let e1 = n.cross(any).normalize_or_zero();
    let e2 = n.cross(e1);
    e1 * a.cos() + e2 * a.sin()
}

/// The next level up: points paired off with the neighbour they face most and are smallest beside. `None` when hardly any could be.
fn coarsen(f: &Level) -> Option<Level> {
    let n = f.len();
    let mut edges: Vec<(f32, u32, u32)> = Vec::with_capacity(f.nbr.len() / 2);
    for i in 0..n {
        for e in f.links(i) {
            let j = f.nbr[e] as usize;
            if j > i {
                let dot = f.n[i].dot(f.n[j]);
                if dot >= PAIR_FACING {
                    edges.push((dot / (f.area[i] + f.area[j]).max(1e-30), i as u32, j as u32));
                }
            }
        }
    }
    edges.par_sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut parent = vec![NONE; n];
    let mut count = 0u32;
    for &(_, i, j) in &edges {
        if parent[i as usize] == NONE && parent[j as usize] == NONE {
            parent[i as usize] = count;
            parent[j as usize] = count;
            count += 1;
        }
    }
    for p in parent.iter_mut().filter(|p| **p == NONE) {
        *p = count;
        count += 1;
    }
    let m = count as usize;
    if m as f64 > 0.93 * n as f64 {
        return None;
    }
    // Who stands for whom.
    let mut kid_start = vec![0u32; m + 1];
    for &p in &parent {
        kid_start[p as usize + 1] += 1;
    }
    for i in 0..m {
        kid_start[i + 1] += kid_start[i];
    }
    let mut fill = kid_start.clone();
    let mut kids = vec![0u32; n];
    for (i, &p) in parent.iter().enumerate() {
        kids[fill[p as usize] as usize] = i as u32;
        fill[p as usize] += 1;
    }
    let kids_of = |c: usize| &kids[kid_start[c] as usize..kid_start[c + 1] as usize];
    let mut c = Level { p: Vec::with_capacity(m), n: Vec::with_capacity(m), area: Vec::with_capacity(m), scale: Vec::with_capacity(m), start: Vec::new(), nbr: Vec::new(), w: Vec::new(), hard: Vec::with_capacity(m), soft: Vec::with_capacity(m), kind: Vec::with_capacity(m), cp: Vec::with_capacity(m), cd: Vec::with_capacity(m), cw: Vec::with_capacity(m), parent: Vec::new(), o: Vec::new(), q: Vec::new() };
    for ci in 0..m {
        let ks = kids_of(ci);
        let area: f32 = ks.iter().map(|&k| f.area[k as usize]).sum();
        let inv = 1.0 / area.max(1e-30);
        let p = ks.iter().map(|&k| f.p[k as usize] * f.area[k as usize]).sum::<Vec3>() * inv;
        let nsum = ks.iter().map(|&k| f.n[k as usize] * f.area[k as usize]).sum::<Vec3>();
        let nrm = if nsum.length_squared() > 1e-12 { nsum.normalize() } else { f.n[ks[0] as usize] };
        let scale = ks.iter().map(|&k| f.scale[k as usize] * f.area[k as usize]).sum::<f32>() * inv;
        // The directions held to and leant towards: each child's turned into this point's plane and to the quarter turn that agrees with the first.
        let merge = |v: &[Vec3]| -> Vec3 {
            let mut acc = Vec3::ZERO;
            let mut first = Vec3::ZERO;
            for &k in ks {
                let k = k as usize;
                if v[k].length_squared() < 1e-12 {
                    continue;
                }
                let mut r = rotate_into(v[k], f.n[k], nrm);
                if first == Vec3::ZERO {
                    first = r;
                } else {
                    r = quarter_to(r, nrm, first);
                }
                acc += r * f.area[k];
            }
            acc * inv
        };
        let hard = merge(&f.hard);
        let soft = merge(&f.soft);
        // The position constraint: held by as much of it as the children hold, to the points and lines they hold it to.
        let mut kind = FREE;
        let (mut wsum, mut cp, mut dsum, mut first) = (0.0f32, Vec3::ZERO, Vec3::ZERO, Vec3::ZERO);
        for &k in ks {
            let k = k as usize;
            if f.kind[k] == FREE {
                continue;
            }
            kind = kind.max(f.kind[k]);
            let w = f.area[k] * f.cw[k];
            wsum += w;
            cp += f.cp[k] * w;
            let mut d = rotate_into(f.cd[k], f.n[k], nrm);
            if first == Vec3::ZERO {
                first = d;
            } else if d.dot(first) < 0.0 {
                d = -d;
            }
            dsum += d * w;
        }
        let (cw, cp, cd) = if kind == FREE { (0.0, p, Vec3::ZERO) } else { (wsum * inv, cp / wsum.max(1e-30), dsum.normalize_or_zero()) };
        c.p.push(p);
        c.n.push(nrm);
        c.area.push(area);
        c.scale.push(scale);
        c.hard.push(hard);
        c.soft.push(soft);
        c.kind.push(if cd == Vec3::ZERO && kind == LINE { FREE } else { kind });
        c.cp.push(cp);
        c.cd.push(cd);
        c.cw.push(cw);
    }
    // The links: each of the finer level's, between the points that stand for its two ends, the weights of those that join the same two added up.
    let mut pairs: Vec<(u64, f32)> = Vec::with_capacity(f.nbr.len());
    for i in 0..n {
        for e in f.links(i) {
            let (a, b) = (parent[i], parent[f.nbr[e] as usize]);
            if a != b {
                pairs.push(((a as u64) << 32 | b as u64, f.w[e]));
            }
        }
    }
    pairs.par_sort_unstable_by_key(|p| p.0);
    c.start = vec![0u32; m + 1];
    let mut at = 0;
    while at < pairs.len() {
        let key = pairs[at].0;
        let mut w = 0.0;
        while at < pairs.len() && pairs[at].0 == key {
            w += pairs[at].1;
            at += 1;
        }
        c.nbr.push((key & 0xFFFF_FFFF) as u32);
        c.w.push(w);
        c.start[(key >> 32) as usize + 1] += 1;
    }
    for i in 0..m {
        c.start[i + 1] += c.start[i];
    }
    c.parent = parent;
    Some(c)
}

/// Gauss-Seidel on the directions of one level: each point takes the weighted mean of its neighbours' (turned into its plane and to the
/// quarter turn nearest its own), leans towards its curvature prior, and is held to its feature line by as much as it is one.
fn smooth_orientation(l: &mut Level, sweeps: usize, ctl: &Ctl) -> Result<(), Stop> {
    let n = l.len();
    for _ in 0..sweeps {
        ctl.check()?;
        for i in 0..n {
            let (oi, ni) = (l.o[i], l.n[i]);
            let mut sum = Vec3::ZERO;
            let mut wsum = 0.0;
            for e in l.links(i) {
                let j = l.nbr[e] as usize;
                let w = l.w[e];
                let a = rotate_into(l.o[j], l.n[j], ni);
                sum += quarter_to(a, ni, oi) * w;
                wsum += w;
            }
            if wsum <= 0.0 {
                continue;
            }
            let mut s = sum / wsum + l.soft[i];
            s -= ni * ni.dot(s);
            let Some(s) = s.try_normalize() else { continue };
            let h = l.hard[i];
            let share = h.length().min(1.0);
            let out = if share > 0.0 {
                let mut hd = h - ni * ni.dot(h);
                hd = hd.normalize_or_zero();
                if hd == Vec3::ZERO { s } else { (s * (1.0 - share) + quarter_to(hd, ni, s) * share).normalize_or_zero() }
            } else {
                s
            };
            if out != Vec3::ZERO {
                l.o[i] = out;
            }
        }
    }
    Ok(())
}

/// Gauss-Seidel on the lattice positions of one level: each point moves to the mean of the nodes of its neighbours' lattices nearest it, kept
/// on its own tangent plane, then pulled to its line or point if it has one.
fn smooth_positions(l: &mut Level, sweeps: usize, ctl: &Ctl) -> Result<(), Stop> {
    let n = l.len();
    for _ in 0..sweeps {
        ctl.check()?;
        for i in 0..n {
            let (pi, ni, qi) = (l.p[i], l.n[i], l.q[i]);
            let mut sum = Vec3::ZERO;
            let mut wsum = 0.0;
            for e in l.links(i) {
                let j = l.nbr[e] as usize;
                let w = l.w[e];
                let mid = (pi + l.p[j]) * 0.5;
                let nj = l.n[j];
                let qi2 = qi + ni * ni.dot(mid - qi);
                let qj2 = l.q[j] + nj * nj.dot(mid - l.q[j]);
                let (oj, sj) = (l.o[j], l.scale[j]);
                let tj = nj.cross(oj);
                let d = qi2 - qj2;
                let node = qj2 + oj * ((d.dot(oj) / sj).round() * sj) + tj * ((d.dot(tj) / sj).round() * sj);
                sum += node * w;
                wsum += w;
            }
            if wsum <= 0.0 {
                continue;
            }
            let mut q = sum / wsum;
            q -= ni * ni.dot(q - pi);
            let kind = l.kind[i];
            if kind != FREE {
                let w = l.cw[i].min(1.0);
                let held = if kind == POINT { l.cp[i] } else { l.cp[i] + l.cd[i] * l.cd[i].dot(q - l.cp[i]) };
                q = q + (held - q) * w;
            }
            l.q[i] = q;
        }
    }
    Ok(())
}

/// The model's fields, solved: the finest level of the hierarchy, with its directions in `o` and its lattice positions in `q`.
/// `level0` has everything but the fields.
pub fn solve(level0: Level, ctl: &Ctl, from: f32, to: f32) -> Result<Level, Stop> {
    let say = |f: f32| (ctl.say)(from + (to - from) * f);
    let mut levels = vec![level0];
    while levels.last().map_or(0, |l| l.len()) > COARSEST {
        ctl.check()?;
        let Some(next) = coarsen(levels.last().unwrap()) else { break };
        levels.push(next);
    }
    say(0.1);
    let top = levels.len() - 1;
    // Directions, from the coarsest down.
    for k in (0..=top).rev() {
        {
            let (fine, coarse) = levels.split_at_mut(k + 1);
            let l = &mut fine[k];
            if k == top {
                l.o = (0..l.len()).map(|i| scatter(i, l.n[i])).collect();
            } else {
                let c = &coarse[0];
                l.o = (0..l.len()).map(|i| {
                    let pi = c.parent[i] as usize;
                    let r = rotate_into(c.o[pi], c.n[pi], l.n[i]);
                    let r = r - l.n[i] * l.n[i].dot(r);
                    r.normalize_or_zero()
                }).collect();
            }
            // A feature line's direction is known from the start.
            for i in 0..l.len() {
                let h = l.hard[i];
                if h.length_squared() > 1e-12 && l.o[i] == Vec3::ZERO {
                    l.o[i] = h.normalize();
                }
                if l.o[i] == Vec3::ZERO {
                    l.o[i] = scatter(i, l.n[i]);
                }
            }
        }
        smooth_orientation(&mut levels[k], if k == top { SWEEPS_COARSEST } else { SWEEPS }, ctl)?;
        say(0.1 + 0.4 * (top - k + 1) as f32 / (top + 1) as f32);
    }
    // Then the lattice, from the coarsest down.
    for k in (0..=top).rev() {
        {
            let (fine, coarse) = levels.split_at_mut(k + 1);
            let l = &mut fine[k];
            if k == top {
                l.q = l.p.clone();
            } else {
                let c = &coarse[0];
                l.q = (0..l.len()).map(|i| {
                    let qp = c.q[c.parent[i] as usize];
                    qp + l.n[i] * l.n[i].dot(l.p[i] - qp)
                }).collect();
            }
        }
        smooth_positions(&mut levels[k], if k == top { SWEEPS_COARSEST } else { SWEEPS }, ctl)?;
        say(0.5 + 0.5 * (top - k + 1) as f32 / (top + 1) as f32);
    }
    Ok(levels.swap_remove(0))
}

/// The lattice node of point `i` nearest `at`, in the lattice of `l`'s point `i` (its row direction and spacing).
#[inline]
pub fn node_near(l: &Level, i: usize, at: Vec3) -> Vec3 {
    let (o, t, s) = (l.o[i], l.n[i].cross(l.o[i]), l.scale[i]);
    let d = at - l.q[i];
    l.q[i] + o * ((d.dot(o) / s).round() * s) + t * ((d.dot(t) / s).round() * s)
}
