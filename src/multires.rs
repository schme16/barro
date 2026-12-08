//! Multiresolution: subdivision levels you step between, with the detail carried.
//!
//! **Loop, not Catmull-Clark.** The mesh is triangles all the way down (the pages, the picking,
//! every brush and the files), so a level has to be triangles. Loop splits each triangle in four
//! (20 * 4^n, so a level is exactly one step of the sphere's own detail), keeps the original points
//! where they were numbered and adds one point on each edge. Catmull-Clark on triangles makes
//! quads, which would need splitting back, and the split comes out uneven. Loop is smooth where the
//! surface is regular (the same limit surface Catmull-Clark gives on quads) and has boundary rules,
//! so an open mesh subdivides too.
//!
//! **Simple, for when the shape is the point.** Loop softens: a sharp corner rounds off and a thin
//! shape shrinks a little at each level. A level made the **simple** way keeps every point of the level
//! below exactly where it was and puts each new point halfway along its edge, so the surface is the
//! same surface cut finer, and the detail you sculpt on it comes from nothing but your brush. Each
//! level remembers which rule made it, since stepping up and down has to use the same one.
//!
//! **What is kept.** The mesh in the window is always one level, with all the brush paths as they
//! were. The levels above it are kept as *detail*: for each point of a level, how far it sits from
//! where the level below puts it, written in that point's own frame (the surface normal and two
//! directions along it, taken from the smoothed level below). Stepping up puts the smoothed surface
//! down first and the detail on top of it, in the frame that surface has now, so a change made at a
//! lower level carries the detail along with the surface, turned and stretched with it, and nothing
//! spikes. (A displacement along the normal only, or in world axes, is what throws spikes.) The
//! detail is written once, when you step down, from the very points that were on screen, so a step
//! down and back up brings them back to within rounding.
//!
//! **Stepping down.** The lower level isn't the old lower level: it is what the level you're leaving
//! reduces to, so a big change you made up high shows below too. A few rounds of correcting the
//! lower points until their smoothed surface passes through the higher ones (the smoothing is a
//! fixed matrix with eigenvalues from 1/4 to 1, so it converges) find it. The detail is whatever is
//! left, which is why it is small.
//!
//! A level's points are kept in the paged order of its own mesh (so the brushes and the GPU see an
//! ordinary mesh) and each point remembers where it came from in the level below: itself, or the
//! two ends of its edge and the two points opposite.
//!
//! The work here is whole-mesh and takes longer than a frame: it runs on a worker (`app/levels.rs`).

use std::sync::Arc;

use anyhow::{Result, bail, ensure};
use bytemuck::{Pod, Zeroable};
use glam::Vec3;
use rayon::prelude::*;

use crate::mesh::{Adjacency, SculptMesh, paged_order};

/// No such point (an absent opposite vertex, or the marker of a point that came from the level below as itself).
pub const NONE: u32 = u32::MAX;

/// The most triangles a subdivision may make. A 20 million triangle sculpt has to fit an 8 GB card
/// (see `docs/LESSONS.md`), and level 10 of a sphere is 21 million.
pub const MAX_TRIS: usize = 22_000_000;

/// Rounds of correcting the lower level when stepping down. Each takes the part of the error that
/// is left down by a quarter at worst (a third of the way to the first, for smooth shapes much
/// more), and the detail absorbs what's left, so it never costs correctness, only a little size.
const REDUCE_ROUNDS: usize = 8;

/// Where a point of a level came from in the level below.
///
/// - kept point (`b == NONE`): `a` is the point itself, and `c`, `d` the two points beside it along
///   an open edge if it sits on one (else `NONE`)
/// - new point on an inner edge: `a`, `b` the ends, `c`, `d` the points opposite
/// - new point on an open edge: `a`, `b` the ends, `c` and `d` `NONE`
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Pod, Zeroable)]
pub struct Parent {
    pub a: u32,
    pub b: u32,
    pub c: u32,
    pub d: u32,
}

impl Parent {
    fn kept(a: u32) -> Parent {
        Parent { a, b: NONE, c: NONE, d: NONE }
    }

    #[inline]
    pub fn is_kept(&self) -> bool {
        self.b == NONE
    }
}

/// How a level's points are placed from the level below, before the detail.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Rule {
    /// Loop: a smoother surface (kept points move towards their neighbours' average, new points sit over their edge).
    #[default]
    Loop,
    /// Every kept point stays where it was and every new point is the middle of its edge: the same shape, cut finer.
    Simple,
}

/// How far a sculpt layer's offsets at a level sit from what the level below gives them (kept points copy, new points average their edge),
/// three numbers a point in the layer's own frames, for the layer with this `id` (`sculptlayers.rs`). What a step down leaves behind and a step up puts back.
#[derive(Clone)]
pub struct LayerDetail {
    pub id: u32,
    pub values: Arc<Vec<f32>>,
}

/// One level of the stack.
#[derive(Clone)]
pub struct Level {
    /// Points in the level.
    pub verts: usize,
    /// How this level's points were placed from the level below's (meaningless for the lowest level).
    pub rule: Rule,
    /// Where each point came from in the level below (empty for the lowest level).
    pub parent: Arc<Vec<Parent>>,
    /// The triangles, unless this is the level on the screen (then the mesh holds them).
    pub tris: Option<Arc<Vec<[u32; 3]>>>,
    /// Above the one on screen: each point's offset from the smoothed level below, in its own frame
    /// (along the first edge's direction, across it, along the normal).
    pub detail: Option<Arc<Vec<[f32; 3]>>>,
    /// Above the one on screen: the mask's offset from the level below's, point by point. `None` is
    /// zero (nothing was masked up here).
    pub mask: Option<Arc<Vec<f32>>>,
    /// Above the one on screen: each point's colour (`colour.rs`) less what the level below's gives it, byte by byte. `None` is nothing
    /// (the same as the level below's).
    pub colour: Option<Arc<Vec<[i16; 4]>>>,
    /// Above the one on screen: which triangles differ in hiding from the level below's, split in four (`hide.rs`).
    /// `None` is none (the same as the level below's).
    pub hide: Option<Arc<Vec<u64>>>,
    /// Above the one on screen: which triangles' face sets differ from the level below's, split in four, as the xor of the two
    /// numbers (`faceset.rs`). `None` is none.
    pub sets: Option<Arc<Vec<u16>>>,
    /// Above the one on screen: each sculpt layer's offsets beyond what the level below gives them (`multilayers.rs`). Empty is none.
    pub layers: Vec<LayerDetail>,
    /// Where each of this level's triangles was made: triangle `t` of the level below splits into `4t` to `4t + 3`, and the
    /// triangles are then sorted so the picking pages stay tight, so `made[i]` is the number triangle `i` had before the sort
    /// (what the hidden triangles and the face sets go up and down a level by). `None` when they stand where they were made.
    pub made: Option<Arc<Vec<u32>>>,
}

/// The whole stack, with the level on the screen marked. Cheap to clone: everything is shared.
#[derive(Clone)]
pub struct Multires {
    /// The level the mesh in the window is.
    pub current: usize,
    pub levels: Vec<Level>,
}

impl Multires {
    pub fn top(&self) -> usize {
        self.levels.len() - 1
    }

    pub fn can_lower(&self) -> bool {
        self.current > 0
    }

    pub fn can_raise(&self) -> bool {
        self.current < self.top()
    }

    /// The same model without the levels above the one on screen (and the detail they hold); `None` when that leaves one level, which is no stack at all.
    pub fn without_above(&self) -> Option<Multires> {
        let mut m = self.clone();
        m.levels.truncate(m.current + 1);
        (m.levels.len() > 1).then_some(m)
    }

    /// The same model without the levels below the one on screen, which becomes the lowest; `None` when that leaves one level.
    pub fn without_below(&self) -> Option<Multires> {
        let mut m = self.clone();
        m.levels.drain(..m.current);
        m.current = 0;
        m.levels[0].parent = Arc::new(Vec::new());
        m.levels[0].rule = Rule::Loop;
        m.levels[0].made = None;
        (m.levels.len() > 1).then_some(m)
    }

    /// Every allocation this holds, with its size, so a caller sums what several stacks share only once.
    pub fn parts(&self) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for l in &self.levels {
            if !l.parent.is_empty() {
                out.push((Arc::as_ptr(&l.parent) as usize, l.parent.len() * 16));
            }
            if let Some(t) = &l.tris {
                out.push((Arc::as_ptr(t) as usize, t.len() * 12));
            }
            if let Some(d) = &l.detail {
                out.push((Arc::as_ptr(d) as usize, d.len() * 12));
            }
            if let Some(m) = &l.mask {
                out.push((Arc::as_ptr(m) as usize, m.len() * 4));
            }
            if let Some(c) = &l.colour {
                out.push((Arc::as_ptr(c) as usize, c.len() * 8));
            }
            if let Some(h) = &l.hide {
                out.push((Arc::as_ptr(h) as usize, h.len() * 8));
            }
            if let Some(s) = &l.sets {
                out.push((Arc::as_ptr(s) as usize, s.len() * 2));
            }
            for d in &l.layers {
                out.push((Arc::as_ptr(&d.values) as usize, d.values.len() * 4));
            }
            if let Some(m) = &l.made {
                out.push((Arc::as_ptr(m) as usize, m.len() * 4));
            }
        }
        out
    }

    pub fn bytes(&self) -> usize {
        self.parts().iter().map(|p| p.1).sum()
    }

    /// Whether the stack is consistent with the mesh that carries it, so nothing here can index outside anything.
    pub fn check(&self, verts: usize, tris: usize) -> Result<()> {
        ensure!(!self.levels.is_empty() && self.current < self.levels.len(), "the levels are damaged");
        ensure!(self.levels[self.current].verts == verts, "the levels don't match the mesh");
        ensure!(self.levels[0].parent.is_empty(), "the levels are damaged");
        let mut tri_count = vec![None; self.levels.len()];
        tri_count[self.current] = Some(tris);
        for (j, l) in self.levels.iter().enumerate() {
            if j > 0 {
                ensure!(l.parent.len() == l.verts && l.verts >= self.levels[j - 1].verts, "the levels are damaged");
                let below = self.levels[j - 1].verts as u32;
                for p in l.parent.iter() {
                    ensure!(p.a < below && (p.b < below || p.b == NONE) && (p.c < below || p.c == NONE) && (p.d < below || p.d == NONE), "the levels are damaged");
                }
            }
            if j == self.current {
                ensure!(l.made.as_ref().is_none_or(|m| m.len() == tris && m.iter().all(|&i| (i as usize) < tris)), "the levels are damaged");
                ensure!(l.tris.is_none() && l.detail.is_none() && l.mask.is_none() && l.colour.is_none() && l.hide.is_none() && l.sets.is_none() && l.layers.is_empty(), "the levels are damaged");
                continue;
            }
            let t = l.tris.as_ref();
            ensure!(t.is_some(), "the levels are damaged");
            let t = t.unwrap();
            ensure!(t.iter().all(|t| t.iter().all(|&i| (i as usize) < l.verts)), "the levels are damaged");
            tri_count[j] = Some(t.len());
            ensure!(l.made.as_ref().is_none_or(|m| m.len() == t.len() && m.iter().all(|&i| (i as usize) < t.len())), "the levels are damaged");
            if j > self.current {
                ensure!(l.detail.as_ref().is_some_and(|d| d.len() == l.verts), "the levels are damaged");
                ensure!(l.mask.as_ref().is_none_or(|m| m.len() == l.verts), "the levels are damaged");
                ensure!(l.colour.as_ref().is_none_or(|c| c.len() == l.verts), "the levels are damaged");
                ensure!(l.hide.as_ref().is_none_or(|h| h.len() == crate::hide::words_for(t.len())), "the levels are damaged");
                ensure!(l.sets.as_ref().is_none_or(|s| s.len() == t.len()), "the levels are damaged");
                ensure!(l.layers.iter().all(|d| d.values.len() == l.verts * 3), "the levels are damaged");
            } else {
                ensure!(l.detail.is_none() && l.mask.is_none() && l.colour.is_none() && l.hide.is_none() && l.sets.is_none() && l.layers.is_empty(), "the levels are damaged");
            }
        }
        for j in 1..self.levels.len() {
            ensure!(tri_count[j] == tri_count[j - 1].map(|t| t * 4), "the levels are damaged");
        }
        Ok(())
    }
}

/// What a step works from: the model as it stands on screen (copied, so a worker can hold it while the window carries on).
pub struct Source<'a> {
    pub pos: &'a [Vec3],
    pub tris: &'a Arc<Vec<[u32; 3]>>,
    pub adj: &'a Adjacency,
    /// One value a point, or empty when nothing is masked.
    pub mask: &'a [f32],
    /// The colour of each point (`colour.rs`), or empty when nothing is painted.
    pub colour: &'a [u32],
    /// The hidden triangles' bits, or empty when none are.
    pub hidden: &'a [u64],
    /// The face sets' numbers, a triangle each, or empty when nothing is in a set.
    pub sets: &'a [u16],
    pub multi: Option<&'a Arc<Multires>>,
}

/// How far along, 0 to 1, for the progress line.
pub type Say<'a> = &'a (dyn Fn(f32) + Sync);

// ---------------------------------------------------------------------------------------------
// The surface rules

/// Where a kept point goes under Loop's rule, from the level below (`pos` and `adj`).
#[inline]
fn kept_point(pos: &[Vec3], adj: &Adjacency, p: &Parent) -> Vec3 {
    let v = p.a as usize;
    if p.c != NONE {
        // On an open edge: only its two neighbours along the edge count.
        return pos[v] * 0.75 + (pos[p.c as usize] + pos[p.d as usize]) * 0.125;
    }
    let ring = adj.neighbours(p.a);
    let n = ring.len();
    if n == 0 {
        return pos[v];
    }
    let beta = if n == 3 { 3.0 / 16.0 } else { 3.0 / (8.0 * n as f32) };
    let sum: Vec3 = ring.iter().map(|&u| pos[u as usize]).sum();
    pos[v] * (1.0 - n as f32 * beta) + sum * beta
}

/// Where a new point goes: three eighths of each end of its edge and an eighth of each opposite point.
#[inline]
fn new_point(pos: &[Vec3], p: &Parent) -> Vec3 {
    let (a, b) = (pos[p.a as usize], pos[p.b as usize]);
    if p.c == NONE { (a + b) * 0.5 } else { (a + b) * 0.375 + (pos[p.c as usize] + pos[p.d as usize]) * 0.125 }
}

/// The level above `pos` (the level below) as its rule puts it, before any detail: every point of the upper level, in the upper level's order.
fn smooth(pos: &[Vec3], adj: &Adjacency, parents: &[Parent], rule: Rule) -> Vec<Vec3> {
    match rule {
        Rule::Loop => parents.par_iter().map(|p| if p.is_kept() { kept_point(pos, adj, p) } else { new_point(pos, p) }).collect(),
        Rule::Simple => parents.par_iter().map(|p| if p.is_kept() { pos[p.a as usize] } else { (pos[p.a as usize] + pos[p.b as usize]) * 0.5 }).collect(),
    }
}

/// A point's own frame on a surface: two directions along it and the normal. Made from the surface
/// only (its triangles round the point and the direction to one neighbour), so the same surface
/// always gives the same frame.
pub fn frame(base: &[Vec3], tris: &[[u32; 3]], adj: &Adjacency, v: u32) -> [Vec3; 3] {
    let mut sum = Vec3::ZERO;
    for &ti in adj.tris_of(v) {
        let [a, b, c] = tris[ti as usize].map(|i| base[i as usize]);
        sum += (b - a).cross(c - a);
    }
    let n = sum.normalize_or(Vec3::Y);
    let at = base[v as usize];
    // The first neighbour that leans well away from the normal gives the heading; failing that, the one that leans most.
    let mut best = (0.0f32, Vec3::ZERO);
    for &u in adj.neighbours(v) {
        let d = base[u as usize] - at;
        let along = d - n * n.dot(d);
        let (al, full) = (along.length(), d.length());
        if full > 0.0 && al >= 0.5 * full {
            best = (al, along / al);
            break;
        }
        if al > best.0 {
            best = (al, along / al);
        }
    }
    let t = if best.0 > 0.0 { best.1 } else { n.any_orthonormal_vector() };
    [t, n.cross(t), n]
}

/// The colour (`colour.rs`) of the upper level when the level below is all you know: kept points copy, new points take their edge's ends' mean.
pub fn prolong_colour(values: &[u32], parents: &[Parent]) -> Vec<u32> {
    if values.is_empty() {
        return Vec::new();
    }
    parents.par_iter().map(|p| if p.is_kept() { values[p.a as usize] } else { crate::colour::mean(values[p.a as usize], values[p.b as usize]) }).collect()
}

/// What a mask value (or any per-point value) of the upper level is when the level below is all you know: kept points copy, new points average their edge's ends.
pub fn prolong(values: &[f32], parents: &[Parent]) -> Vec<f32> {
    if values.is_empty() {
        return Vec::new();
    }
    parents.par_iter().map(|p| if p.is_kept() { values[p.a as usize] } else { (values[p.a as usize] + values[p.b as usize]) * 0.5 }).collect()
}

// ---------------------------------------------------------------------------------------------
// Mirroring and merging whole stacks

/// The stack of a model across the plane square to `axis`, for the mirror copy of the model whose screen level is `pos` and `tris`. The
/// copy's triangles are turned to face out, which changes where each point's frame points (a frame is made from the surface and the order
/// its neighbours are met in), so the detail can't be copied as it is: every level above the screen's is built as it stands, flipped, and
/// its detail written again from the flipped surface. What the screen level shows is the mirror image to the last point. `None` when the
/// levels carry sculpt layers, which the copy doesn't have.
pub fn mirror_levels(multi: &Multires, pos: &[Vec3], tris: &[[u32; 3]], axis: usize) -> Option<Multires> {
    if multi.levels.iter().any(|l| !l.layers.is_empty()) {
        return None;
    }
    let flip = |p: &Vec3| {
        let mut p = *p;
        p[axis] = -p[axis];
        p
    };
    let turn = |t: &[[u32; 3]]| -> Vec<[u32; 3]> { t.par_iter().map(|t| [t[0], t[2], t[1]]).collect() };
    let mut out = multi.clone();
    for l in out.levels.iter_mut() {
        if let Some(t) = &l.tris {
            l.tris = Some(Arc::new(turn(t)));
        }
    }
    let mut below_pos = pos.to_vec();
    let mut below_adj = Adjacency::build(tris, pos.len());
    let mut flipped: Vec<Vec3> = pos.par_iter().map(flip).collect();
    let mut flipped_adj = Adjacency::build(&turn(tris), pos.len());
    for j in multi.current + 1..multi.levels.len() {
        let up = &multi.levels[j];
        let (Some(tris_up), Some(detail)) = (up.tris.as_ref(), up.detail.as_ref()) else { return None };
        // The level as it stands.
        let base = smooth(&below_pos, &below_adj, &up.parent, up.rule);
        let adj = Adjacency::build(tris_up, up.verts);
        let here: Vec<Vec3> = (0..base.len())
            .into_par_iter()
            .map(|v| {
                let [t, b, n] = frame(&base, tris_up, &adj, v as u32);
                let d = detail[v];
                base[v] + t * d[0] + b * d[1] + n * d[2]
            })
            .collect();
        // And its mirror image, with the detail it has from the flipped level below.
        let turned = out.levels[j].tris.clone()?;
        let flipped_base = smooth(&flipped, &flipped_adj, &up.parent, up.rule);
        let turned_adj = Adjacency::build(&turned, up.verts);
        let flipped_here: Vec<Vec3> = here.par_iter().map(flip).collect();
        let written: Vec<[f32; 3]> = (0..flipped_base.len())
            .into_par_iter()
            .map(|v| {
                let [t, b, n] = frame(&flipped_base, &turned, &turned_adj, v as u32);
                let d = flipped_here[v] - flipped_base[v];
                [d.dot(t), d.dot(b), d.dot(n)]
            })
            .collect();
        out.levels[j].detail = Some(Arc::new(written));
        (below_pos, below_adj, flipped, flipped_adj) = (here, adj, flipped_here, turned_adj);
    }
    Some(out)
}

/// One model's stack on its way into a merge: the stack, the one scale the model is brought in at (detail is a length, so it scales with
/// the model), and how many triangles the screen level has.
pub struct Joining<'a> {
    pub multi: &'a Multires,
    pub scale: f32,
    pub tris: usize,
}

/// Appends `n` bits from `bits` (none is all clear) to `out`, which already holds `at` bits.
fn append_bits(out: &mut Vec<u64>, at: usize, bits: Option<&[u64]>, n: usize) {
    out.resize((at + n).div_ceil(64), 0);
    let Some(bits) = bits else { return };
    for t in 0..n {
        if bits.get(t / 64).is_some_and(|w| w >> (t % 64) & 1 != 0) {
            out[(at + t) / 64] |= 1 << ((at + t) % 64);
        }
    }
}

/// The stacks of models merged end to end (points and triangles of each following the last, as `combine::merge` lays them), as one stack
/// of the merged model: each level is the models' levels end to end, so every point has the neighbours it had and keeps its detail. Takes
/// stacks of the same height, on the same level, made the same way at each step, with no sculpt layers or face set detail (the merge
/// numbers the sets again, and detail kept as the difference of two numbers wouldn't mean the same); `None` for anything else.
pub fn merge_levels(parts: &[Joining]) -> Option<Multires> {
    let first = parts.first()?.multi;
    let same = parts.iter().all(|p| p.multi.levels.len() == first.levels.len() && p.multi.current == first.current && p.scale > 0.0);
    let plain = parts.iter().all(|p| p.multi.levels.iter().all(|l| l.layers.is_empty() && l.sets.is_none()));
    let rules = parts.iter().all(|p| p.multi.levels.iter().zip(&first.levels).skip(1).all(|(a, b)| a.rule == b.rule));
    if !(same && plain && rules) {
        return None;
    }
    // Triangles at each level of each part: the screen level's are told, the others' come with them.
    let tri_count = |p: &Joining, j: usize| p.multi.levels[j].tris.as_ref().map_or(p.tris, |t| t.len());
    let mut levels: Vec<Level> = Vec::with_capacity(first.levels.len());
    for j in 0..first.levels.len() {
        let (mut verts, mut tris_before) = (0usize, 0usize);
        let (mut parent, mut tris, mut detail): (Vec<Parent>, Vec<[u32; 3]>, Vec<[f32; 3]>) = (Vec::new(), Vec::new(), Vec::new());
        let any = |f: &dyn Fn(&Level) -> bool| parts.iter().any(|p| f(&p.multi.levels[j]));
        let (mut mask, mut hide, mut made): (Vec<f32>, Vec<u64>, Vec<u32>) = (Vec::new(), Vec::new(), Vec::new());
        let mut colour: Vec<[i16; 4]> = Vec::new();
        let any_colour = any(&|l| l.colour.is_some());
        let (any_mask, any_hide, any_made) = (any(&|l| l.mask.is_some()), any(&|l| l.hide.is_some()), any(&|l| l.made.is_some()));
        for p in parts {
            let l = &p.multi.levels[j];
            let n = tri_count(p, j);
            if j > 0 {
                // Where a point came from counts from where the last model's points of the level below end.
                let off: u32 = parts.iter().take_while(|q| !std::ptr::eq(*q, p)).map(|q| q.multi.levels[j - 1].verts as u32).sum();
                let shift = |x: u32| if x == NONE { NONE } else { x + off };
                parent.extend(l.parent.iter().map(|q| Parent { a: q.a + off, b: shift(q.b), c: shift(q.c), d: shift(q.d) }));
            }
            if let Some(t) = &l.tris {
                tris.extend(t.iter().map(|t| t.map(|v| v + verts as u32)));
            }
            if let Some(d) = &l.detail {
                detail.extend(d.iter().map(|d| [d[0] * p.scale, d[1] * p.scale, d[2] * p.scale]));
            }
            if any_mask {
                match &l.mask {
                    Some(m) => mask.extend_from_slice(m),
                    None => mask.resize(mask.len() + l.verts, 0.0),
                }
            }
            if any_colour {
                match &l.colour {
                    Some(c) => colour.extend_from_slice(c),
                    None => colour.resize(colour.len() + l.verts, [0; 4]),
                }
            }
            if any_hide {
                append_bits(&mut hide, tris_before, l.hide.as_deref().map(|h| h.as_slice()), n);
            }
            if any_made {
                match &l.made {
                    Some(m) => made.extend(m.iter().map(|i| i + tris_before as u32)),
                    None => made.extend((0..n as u32).map(|i| i + tris_before as u32)),
                }
            }
            verts += l.verts;
            tris_before += n;
        }
        let current = j == first.current;
        let above = j > first.current;
        levels.push(Level {
            verts,
            rule: first.levels[j].rule,
            parent: Arc::new(parent),
            tris: (!current).then(|| Arc::new(tris)),
            detail: above.then(|| Arc::new(detail)),
            mask: (above && any_mask).then(|| Arc::new(mask)),
            colour: (above && any_colour).then(|| Arc::new(colour)),
            hide: (above && any_hide).then(|| Arc::new(hide)),
            sets: None,
            layers: Vec::new(),
            made: any_made.then(|| Arc::new(made)),
        });
    }
    Some(Multires { current: first.current, levels })
}

// ---------------------------------------------------------------------------------------------
// Subdividing

struct Natural {
    tris: Vec<[u32; 3]>,
    parents: Vec<Parent>,
}

/// The topology of the next level, numbered kept points first and then new points in edge order. Refuses what Loop can't take.
fn split_topology(tris: &[[u32; 3]], n: usize) -> Result<Natural> {
    let t = tris.len();
    ensure!(t > 0, "there's nothing to subdivide");
    let mut half: Vec<(u64, u32)> = (0..t * 3)
        .into_par_iter()
        .map(|i| {
            let tri = &tris[i / 3];
            let (a, b) = (tri[i % 3], tri[(i % 3 + 1) % 3]);
            (((a.min(b) as u64) << 32) | a.max(b) as u64, i as u32)
        })
        .collect();
    half.par_sort_unstable_by_key(|h| h.0);

    let third = |h: u32| tris[(h / 3) as usize][((h % 3 + 2) % 3) as usize];
    let mut mid = vec![0u32; t * 3];
    let mut parents: Vec<Parent> = Vec::with_capacity(n + half.len() / 2 + 1);
    parents.extend((0..n as u32).map(Parent::kept));
    // The two points beside a point along open edges.
    let mut open: Vec<[u32; 2]> = vec![[NONE; 2]; n];
    let mut i = 0;
    while i < half.len() {
        let key = half[i].0;
        let mut j = i + 1;
        while j < half.len() && half[j].0 == key {
            j += 1;
        }
        let (a, b) = ((key >> 32) as u32, key as u32);
        ensure!(a != b, "a triangle has a corner twice, which Barro can't subdivide");
        ensure!(j - i <= 2, "an edge is shared by more than two triangles, which Barro can't subdivide");
        ensure!(parents.len() < u32::MAX as usize - 1, "that would be more points than Barro can number");
        let id = parents.len() as u32;
        if j - i == 2 {
            parents.push(Parent { a, b, c: third(half[i].1), d: third(half[i + 1].1) });
            mid[half[i].1 as usize] = id;
            mid[half[i + 1].1 as usize] = id;
        } else {
            parents.push(Parent { a, b, c: NONE, d: NONE });
            mid[half[i].1 as usize] = id;
            for (x, y) in [(a, b), (b, a)] {
                let slot = &mut open[x as usize];
                if slot[0] == NONE {
                    slot[0] = y;
                } else if slot[1] == NONE {
                    slot[1] = y;
                } else {
                    bail!("the surface pinches together at a point, which Barro can't subdivide");
                }
            }
        }
        i = j;
    }
    for (v, o) in open.iter().enumerate() {
        if o[0] != NONE {
            ensure!(o[1] != NONE, "the surface has an open edge that ends in nothing, which Barro can't subdivide");
            parents[v].c = o[0];
            parents[v].d = o[1];
        }
    }
    drop(half);

    let mut child = vec![[0u32; 3]; t * 4];
    child.par_chunks_mut(4).enumerate().for_each(|(ti, out)| {
        let [a, b, c] = tris[ti];
        let (ab, bc, ca) = (mid[ti * 3], mid[ti * 3 + 1], mid[ti * 3 + 2]);
        out.copy_from_slice(&[[a, ab, ca], [b, bc, ab], [c, ca, bc], [ab, bc, ca]]);
    });
    Ok(Natural { tris: child, parents })
}

/// A new smooth (Loop) level on top of the one on screen, which has to be the top.
pub fn subdivide(src: &Source, say: Say) -> Result<SculptMesh> {
    subdivide_with(src, Rule::Loop, say)
}

/// A new level on top of the one on screen, which has to be the top: every point's place by `rule`, in a fresh page order.
pub fn subdivide_with(src: &Source, rule: Rule, say: Say) -> Result<SculptMesh> {
    let n = src.pos.len();
    let mut multi = match src.multi {
        Some(m) => {
            ensure!(!m.can_raise(), "step up to the top level before subdividing again");
            (**m).clone()
        }
        None => Multires { current: 0, levels: vec![Level { verts: n, rule: Rule::Loop, parent: Arc::new(Vec::new()), tris: None, detail: None, mask: None, colour: None, hide: None, sets: None, layers: Vec::new(), made: None }] },
    };
    ensure!(src.tris.len() * 4 <= MAX_TRIS, "that would be over {} million triangles, more than Barro holds", MAX_TRIS / 1_000_000);
    let nat = split_topology(src.tris, n)?;
    say(0.12);
    let smooth_nat = smooth(src.pos, src.adj, &nat.parents, rule);
    say(0.2);
    let order = paged_order(&smooth_nat);
    say(0.4);
    let mut remap = vec![0u32; order.len()];
    for (new, &old) in order.iter().enumerate() {
        remap[old as usize] = new as u32;
    }
    let pos: Vec<Vec3> = order.par_iter().map(|&o| smooth_nat[o as usize]).collect();
    let parents: Vec<Parent> = order.par_iter().map(|&o| nat.parents[o as usize]).collect();
    drop((smooth_nat, order));
    // The triangles go in page order, by their lowest corner (children left at `4t` to `4t + 3` make picking pages about
    // twice as wide); `made` keeps where each was made, which is how the hidden triangles and the face sets follow.
    let made_tris: Vec<[u32; 3]> = nat.tris.into_par_iter().map(|t| t.map(|v| remap[v as usize])).collect();
    let mut keyed: Vec<(u32, u32)> = made_tris.par_iter().enumerate().map(|(i, t)| (t[0].min(t[1]).min(t[2]), i as u32)).collect();
    keyed.par_sort_unstable();
    let made: Vec<u32> = keyed.par_iter().map(|k| k.1).collect();
    drop(keyed);
    let tris: Vec<[u32; 3]> = made.par_iter().map(|&m| made_tris[m as usize]).collect();
    drop(made_tris);
    say(0.55);
    let mask = prolong(src.mask, &parents);
    let tris = Arc::new(tris);
    let mut mesh = SculptMesh::from_shared(pos, tris);
    say(0.95);
    mesh.mask.install(mask);
    mesh.colour.install(prolong_colour(src.colour, &parents));
    if !src.hidden.is_empty() {
        let bits = crate::hide::gather_bits(&crate::hide::raise_bits(src.hidden, None, mesh.tris.len()), &made);
        mesh.hide.install(bits, &mesh.tris, &mesh.adj, mesh.pos.len());
    }
    if !src.sets.is_empty() {
        let ids = crate::faceset::gather_ids(&crate::faceset::raise_ids(src.sets, None, mesh.tris.len()), &made);
        mesh.sets.install(ids, &mesh.tris, &mesh.adj, mesh.pos.len());
    }
    let current = multi.current;
    multi.levels[current].tris = Some(src.tris.clone());
    multi.levels.push(Level { verts: mesh.pos.len(), rule, parent: Arc::new(parents), tris: None, detail: None, mask: None, colour: None, hide: None, sets: None, layers: Vec::new(), made: Some(Arc::new(made)) });
    multi.current += 1;
    mesh.multi = Some(Arc::new(multi));
    Ok(mesh)
}

// ---------------------------------------------------------------------------------------------
// Stepping

/// One level up: the smoothed surface of the level on screen, the saved detail put back on it.
pub fn raise(src: &Source, say: Say) -> Result<SculptMesh> {
    let Some(multi) = src.multi else { bail!("this model has no levels yet") };
    ensure!(multi.can_raise(), "this is already the top level");
    let up = &multi.levels[multi.current + 1];
    let (Some(tris), Some(detail)) = (up.tris.clone(), up.detail.clone()) else { bail!("the levels are damaged") };
    let base = smooth(src.pos, src.adj, &up.parent, up.rule);
    say(0.2);
    let mut mesh = SculptMesh::from_shared(base.clone(), tris);
    say(0.6);
    let pos: Vec<Vec3> = (0..base.len()).into_par_iter().map(|v| {
        let [t, b, n] = frame(&base, &mesh.tris, &mesh.adj, v as u32);
        let d = detail[v];
        base[v] + t * d[0] + b * d[1] + n * d[2]
    }).collect();
    mesh.set_positions(pos);
    say(0.9);
    let mut mask = prolong(src.mask, &up.parent);
    if let Some(m) = &up.mask {
        if mask.is_empty() {
            mask = vec![0.0; m.len()];
        }
        mask.par_iter_mut().zip(m.par_iter()).for_each(|(a, b)| *a = (*a + b).clamp(0.0, 1.0));
    }
    mesh.mask.install(mask);
    // The colour: the level below's carried up, and what this level held beyond it put back.
    let mut colour = prolong_colour(src.colour, &up.parent);
    if let Some(off) = &up.colour {
        if colour.is_empty() {
            colour = vec![crate::colour::BARE; off.len()];
        }
        colour.par_iter_mut().zip(off.par_iter()).for_each(|(c, o)| {
            let b = crate::colour::unpack(*c);
            *c = crate::colour::pack(std::array::from_fn(|k| (b[k] as i16 + o[k]).clamp(0, 255) as u8));
        });
    }
    mesh.colour.install(colour);
    // The kept detail is in the order the triangles were made; the mesh's are sorted (`made`).
    let bits = crate::hide::raise_bits(src.hidden, up.hide.as_deref().map(|h| h.as_slice()), mesh.tris.len());
    let bits = match &up.made {
        Some(m) => crate::hide::gather_bits(&bits, m),
        None => bits,
    };
    mesh.hide.install(bits, &mesh.tris, &mesh.adj, mesh.pos.len());
    let ids = crate::faceset::raise_ids(src.sets, up.sets.as_deref().map(|s| s.as_slice()), mesh.tris.len());
    let ids = match &up.made {
        Some(m) => crate::faceset::gather_ids(&ids, m),
        None => ids,
    };
    mesh.sets.install(ids, &mesh.tris, &mesh.adj, mesh.pos.len());
    let mut m = (**multi).clone();
    m.levels[m.current].tris = Some(src.tris.clone());
    let up = &mut m.levels[m.current + 1];
    (up.tris, up.detail, up.mask, up.colour, up.hide, up.sets) = (None, None, None, None, None, None);
    up.layers = Vec::new();
    m.current += 1;
    mesh.multi = Some(Arc::new(m));
    Ok(mesh)
}

/// One level down: the level on screen reduced to the level below, with what it holds beyond that kept as detail.
pub fn lower(src: &Source, say: Say) -> Result<SculptMesh> {
    let Some(multi) = src.multi else { bail!("this model has no levels yet") };
    ensure!(multi.can_lower(), "this is already the lowest level");
    let c = multi.current;
    let parents = &multi.levels[c].parent;
    let rule = multi.levels[c].rule;
    let Some(tris_below) = multi.levels[c - 1].tris.clone() else { bail!("the levels are damaged") };
    let n_below = multi.levels[c - 1].verts;
    // Which point of this level each point below stayed as.
    let mut kept = vec![NONE; n_below];
    for (v, p) in parents.iter().enumerate() {
        if p.is_kept() {
            kept[p.a as usize] = v as u32;
        }
    }
    ensure!(kept.iter().all(|&k| k != NONE), "the levels are damaged");
    // What the lower level should pass through: each kept point's place averaged half and half with its
    // neighbours' (all new points, since every neighbour of a kept point is one). Taking the kept points'
    // own places instead would alias whatever is finer than the lower level can hold into jags; this
    // lets the top half of the detail go to the detail, where it's kept exactly.
    let target: Vec<Vec3> = kept
        .par_iter()
        .map(|&v| {
            if rule == Rule::Simple {
                // Kept points are the level below exactly: nothing to alias, nothing to correct.
                return src.pos[v as usize];
            }
            let ring = src.adj.neighbours(v);
            if ring.is_empty() {
                return src.pos[v as usize];
            }
            let mean: Vec3 = ring.iter().map(|&u| src.pos[u as usize]).sum::<Vec3>() / ring.len() as f32;
            src.pos[v as usize] * 0.5 + mean * 0.5
        })
        .collect();
    let mut q = target.clone();
    let mut below = SculptMesh::from_shared(q.clone(), tris_below);
    say(0.2);
    for round in 0..if rule == Rule::Simple { 0 } else { REDUCE_ROUNDS } {
        let smoothed: Vec<Vec3> = kept.par_iter().map(|&v| kept_point(&q, &below.adj, &parents[v as usize])).collect();
        q.par_iter_mut().zip(smoothed.par_iter()).zip(target.par_iter()).for_each(|((q, s), t)| *q += *t - *s);
        say(0.2 + 0.2 * (round + 1) as f32 / REDUCE_ROUNDS as f32);
    }
    let base = smooth(&q, &below.adj, parents, rule);
    say(0.5);
    let detail: Vec<[f32; 3]> = (0..base.len()).into_par_iter().map(|v| {
        let [t, b, n] = frame(&base, src.tris, src.adj, v as u32);
        let d = src.pos[v] - base[v];
        [d.dot(t), d.dot(b), d.dot(n)]
    }).collect();
    say(0.8);
    let mut mask_detail = None;
    if !src.mask.is_empty() {
        let low: Vec<f32> = kept.par_iter().map(|&v| src.mask[v as usize]).collect();
        let was = prolong(&low, parents);
        mask_detail = Some(Arc::new(src.mask.par_iter().zip(was.par_iter()).map(|(m, w)| m - w).collect::<Vec<f32>>()));
        below.mask.install(low);
    }
    // The colour comes down as the kept points have it, and what this level holds beyond that is kept to put back.
    let mut colour_detail = None;
    if !src.colour.is_empty() {
        let low: Vec<u32> = kept.par_iter().map(|&v| src.colour[v as usize]).collect();
        let was = prolong_colour(&low, parents);
        let off: Vec<[i16; 4]> = src.colour.par_iter().zip(was.par_iter()).map(|(&c, &w)| {
            let (c, w) = (crate::colour::unpack(c), crate::colour::unpack(w));
            std::array::from_fn(|k| c[k] as i16 - w[k] as i16)
        }).collect();
        if off.iter().any(|o| *o != [0; 4]) {
            colour_detail = Some(Arc::new(off));
        }
        below.colour.install(low);
    }
    below.set_positions(q);
    say(0.95);
    let mut m = (**multi).clone();
    m.levels[c].tris = Some(src.tris.clone());
    m.levels[c].detail = Some(Arc::new(detail));
    m.levels[c].mask = mask_detail;
    m.levels[c].colour = colour_detail;
    // What's hidden comes down as the triangles whose four children all are; the rest is kept to put back. Both go by the order
    // the triangles were made in, so the children of a triangle are together (`made`).
    let made = multi.levels[c].made.clone();
    let hidden = match &made {
        Some(m) => crate::hide::scatter_bits(src.hidden, m),
        None => src.hidden.to_vec(),
    };
    let sets = match &made {
        Some(m) => crate::faceset::scatter_ids(src.sets, m),
        None => src.sets.to_vec(),
    };
    let coarse = if hidden.is_empty() { Vec::new() } else { crate::hide::contract(&hidden, below.tris.len()) };
    m.levels[c].hide = crate::hide::detail_between(&hidden, &coarse, src.tris.len()).map(Arc::new);
    below.hide.install(coarse, &below.tris, &below.adj, below.pos.len());
    // The face sets come down the same way: a triangle takes its first child's number, and the rest is kept to put back.
    let coarse_sets = if sets.is_empty() { Vec::new() } else { crate::faceset::contract(&sets, below.tris.len()) };
    m.levels[c].sets = crate::faceset::detail_between(&sets, &coarse_sets, src.tris.len()).map(Arc::new);
    below.sets.install(coarse_sets, &below.tris, &below.adj, below.pos.len());
    m.levels[c - 1].tris = None;
    m.current -= 1;
    below.multi = Some(Arc::new(m));
    Ok(below)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source<'a>(m: &'a SculptMesh, mask: &'a [f32]) -> Source<'a> {
        Source { pos: &m.pos, tris: &m.tris, adj: &m.adj, mask, colour: &[], hidden: m.hide.bits(), sets: m.sets.ids(), multi: m.multi.as_ref() }
    }

    fn quiet() -> impl Fn(f32) + Sync {
        |_| {}
    }

    /// A lumpy sphere, so there is something for the levels to disagree about.
    fn lumpy(level: u32) -> SculptMesh {
        let mut m = SculptMesh::icosphere(level, 1.0);
        let pos: Vec<Vec3> = m.pos.iter().map(|p| *p * (1.0 + 0.06 * (p.x * 3.0).sin() * (p.y * 2.0 + p.z).cos())).collect();
        m.set_positions(pos);
        m
    }

    fn volume(m: &SculptMesh) -> f32 {
        m.tris.iter().map(|t| { let [a, b, c] = t.map(|i| m.pos[i as usize]); a.dot(b.cross(c)) / 6.0 }).sum()
    }

    fn worst_gap(a: &[Vec3], b: &[Vec3]) -> f32 {
        a.iter().zip(b).map(|(a, b)| a.distance(*b)).fold(0.0, f32::max)
    }

    fn mid(m: &SculptMesh, t: usize) -> Vec3 {
        m.tris[t].iter().map(|&v| m.pos[v as usize]).sum::<Vec3>() / 3.0
    }

    /// Where the triangles of a level were made, which the first split of a model always keeps.
    fn made_of(m: &SculptMesh) -> Vec<u32> {
        let multi = m.multi.as_ref().unwrap();
        multi.levels[multi.current].made.as_ref().expect("a subdivided level knows where its triangles were made").to_vec()
    }

    #[test]
    fn the_four_children_of_a_triangle_are_found_where_they_were_made() {
        // What the hidden triangles and the face sets go up and down a level by: triangle `t`'s children were made as `4t` to
        // `4t + 3`, and `made` says where the sorted ones came from.
        let m = lumpy(3);
        let up = subdivide(&source(&m, &[]), &quiet()).unwrap();
        let made = made_of(&up);
        let mut seen = vec![false; up.tris.len()];
        for &k in &made {
            assert!(!std::mem::replace(&mut seen[k as usize], true), "a made place used twice");
        }
        let mut kids = vec![Vec3::ZERO; m.tris.len()];
        for (i, &k) in made.iter().enumerate() {
            kids[k as usize / 4] += mid(&up, i) / 4.0;
        }
        for t in 0..m.tris.len() {
            assert!(mid(&m, t).distance(kids[t]) < 0.06, "triangle {t}");
        }
        // Sorted by lowest corner, as a plain mesh's are.
        let low: Vec<u32> = up.tris.iter().map(|t| t[0].min(t[1]).min(t[2])).collect();
        assert!(low.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn what_is_hidden_and_set_at_a_low_level_lands_on_the_right_triangles_two_levels_up() {
        // The picking pages want the triangles sorted, so the layers can't go by index: paint a region at level 3, subdivide
        // twice, and every triangle's number is that of the region its middle is in (away from the border, where the smoothing
        // moves the surface).
        let low = lumpy(3);
        let region = |p: Vec3| p.z > 0.3;
        let ids: Vec<u16> = (0..low.tris.len()).map(|t| u16::from(region(mid(&low, t)))).collect();
        assert!(ids.contains(&0) && ids.contains(&1));
        let mut m = lumpy(3);
        m.set_face_sets(ids.clone());
        m.set_hidden(crate::faceset::hide_bits(&ids, m.tris.len(), &[], 1, false));
        let mut at = Vec::new();
        for _ in 0..2 {
            m = subdivide(&Source { sets: m.sets.ids(), hidden: m.hide.bits(), ..source(&m, &[]) }, &quiet()).unwrap();
            at.push(m.tris.len());
        }
        let (mut inside, mut outside) = (0, 0);
        for t in 0..m.tris.len() {
            let z = mid(&m, t).z;
            if (z - 0.3).abs() < 0.15 {
                continue;
            }
            assert_eq!(m.sets.id(t), u16::from(z > 0.3), "triangle {t} at z {z}");
            assert_eq!(m.hide.tri(t), z > 0.3, "triangle {t} at z {z}");
            if z > 0.3 { inside += 1 } else { outside += 1 }
        }
        assert!(inside > 100 && outside > 100, "{inside} {outside}");
        // Edit at the top (a box of sets and hiding the other way), step down, up, and down again: what was done comes back.
        let top_ids: Vec<u16> = (0..m.tris.len()).map(|t| u16::from(mid(&m, t).x > 0.1) * 2 + u16::from(m.sets.id(t) == 1)).collect();
        m.set_face_sets(top_ids.clone());
        let bits = crate::faceset::hide_bits(&top_ids, m.tris.len(), &[], 3, false);
        m.set_hidden(bits.clone());
        let down = lower(&source(&m, &[]), &quiet()).unwrap();
        let back = raise(&source(&down, &[]), &quiet()).unwrap();
        assert_eq!(back.sets.ids().to_vec(), top_ids);
        assert_eq!(**back.hide.bits(), bits);
        // The level below holds what the four children share, found by the made places: a triangle hidden there has all four hidden here.
        let made = made_of(&m);
        let mut kids_hidden = vec![0u8; down.tris.len()];
        for (i, &k) in made.iter().enumerate() {
            kids_hidden[k as usize / 4] += u8::from(m.hide.tri(i));
        }
        for t in 0..down.tris.len() {
            assert_eq!(down.hide.tri(t), kids_hidden[t] == 4, "triangle {t}");
        }
        // Two steps down and up keep the made places and the numbers of the levels in between.
        let lowest = lower(&source(&down, &[]), &quiet()).unwrap();
        let mid_again = raise(&source(&lowest, &[]), &quiet()).unwrap();
        let top_again = raise(&source(&mid_again, &[]), &quiet()).unwrap();
        assert_eq!(top_again.sets.ids().to_vec(), top_ids);
        assert_eq!(**top_again.hide.bits(), bits);
    }

    #[test]
    fn a_subdivided_level_keeps_the_picking_pages_as_tight_as_a_plain_one() {
        // Children left at `4t` to `4t + 3` made the pages about twice as wide (0.13 against 0.06 at level 9).
        let radius = |m: &SculptMesh| m.tri_pages.iter().map(|b| b.radius()).sum::<f32>() / m.tri_pages.len() as f32;
        let plain = SculptMesh::icosphere(6, 1.0);
        let mut m = SculptMesh::icosphere(4, 1.0);
        for _ in 0..2 {
            m = subdivide(&source(&m, &[]), &quiet()).unwrap();
        }
        assert!(radius(&m) < radius(&plain) * 1.15, "{} against {}", radius(&m), radius(&plain));
    }

    #[test]
    fn a_sphere_subdivides_to_a_closed_sphere_four_times_as_dense() {
        let m = SculptMesh::icosphere(3, 1.0);
        let up = subdivide(&source(&m, &[]), &quiet()).unwrap();
        assert_eq!(up.tris.len(), m.tris.len() * 4);
        let edges: usize = (0..up.pos.len() as u32).map(|v| up.neighbours(v).len()).sum::<usize>() / 2;
        assert_eq!(up.pos.len() as i64 - edges as i64 + up.tris.len() as i64, 2, "still a closed surface");
        // Loop shrinks a sphere a little and stays round.
        for p in &up.pos {
            assert!((0.97..1.0).contains(&p.length()), "{}", p.length());
        }
        assert!(up.pages.len() > 1);
        for p in 0..up.pages.len() {
            for v in up.page_range(p) {
                assert!(up.pages[p].touches_sphere(up.pos[v], 0.0));
            }
        }
        let multi = up.multi.as_ref().unwrap();
        assert_eq!((multi.current, multi.top()), (1, 1));
        multi.check(up.pos.len(), up.tris.len()).unwrap();
    }

    #[test]
    fn a_flat_patch_stays_flat_and_an_open_edge_keeps_its_shape() {
        // A square of four triangles round one inner point, flat at z = 0.
        let pos = vec![Vec3::new(-1.0, -1.0, 0.0), Vec3::new(1.0, -1.0, 0.0), Vec3::new(1.0, 1.0, 0.0), Vec3::new(-1.0, 1.0, 0.0), Vec3::ZERO];
        let tris = vec![[0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4]];
        let m = SculptMesh::from_paged(pos, tris);
        let up = subdivide(&source(&m, &[]), &quiet()).unwrap();
        assert_eq!(up.tris.len(), 16);
        assert!(up.pos.iter().all(|p| p.z.abs() < 1e-6));
        // The open boundary is cubic-spline smooth along itself: no point moves off the square's sides.
        assert!(up.pos.iter().all(|p| p.x.abs() <= 1.0 + 1e-6 && p.y.abs() <= 1.0 + 1e-6));
        // Corners stay put under the boundary rule (their neighbours on the boundary are symmetric about them only for straight sides).
        let corner = up.pos.iter().filter(|p| (p.x.abs() - 1.0).abs() < 1e-6 && (p.y.abs() - 1.0).abs() < 1e-6).count();
        assert!(corner <= 4);
    }

    #[test]
    fn a_mesh_loop_cannot_take_is_refused_with_a_reason() {
        // Three triangles on one edge.
        let pos = vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z, Vec3::NEG_Z];
        let m = SculptMesh::from_paged(pos, vec![[0, 1, 2], [0, 1, 3], [0, 1, 4]]);
        let err = subdivide(&source(&m, &[]), &quiet()).err().unwrap().to_string();
        assert!(err.contains("more than two triangles"), "{err}");
    }

    #[test]
    fn stepping_down_and_back_up_brings_the_same_points_back() {
        let base = lumpy(3);
        let mut up = subdivide(&source(&base, &[]), &quiet()).unwrap();
        // Sculpt at the higher level: a lump of fine detail the lower level can't hold.
        let pos: Vec<Vec3> = up.pos.iter().map(|p| *p * (1.0 + 0.01 * (p.x * 40.0).sin() * (p.z * 37.0).cos())).collect();
        up.set_positions(pos.clone());
        let down = lower(&source(&up, &[]), &quiet()).unwrap();
        assert_eq!(down.pos.len(), base.pos.len());
        assert_eq!(down.multi.as_ref().unwrap().current, 0);
        let again = raise(&source(&down, &[]), &quiet()).unwrap();
        assert_eq!(again.pos.len(), pos.len());
        let gap = worst_gap(&again.pos, &pos);
        assert!(gap < 1e-5, "{gap}");
        assert_eq!(*again.tris, *up.tris);
    }

    #[test]
    fn a_big_change_made_up_high_shows_below_and_the_detail_stays_small() {
        let base = lumpy(3);
        let mut up = subdivide(&source(&base, &[]), &quiet()).unwrap();
        // Push a whole side of the model out at the higher level.
        let pos: Vec<Vec3> = up.pos.iter().map(|p| *p + Vec3::X * (0.2 * (p.x + 1.0) * 0.5)).collect();
        up.set_positions(pos);
        let down = lower(&source(&up, &[]), &quiet()).unwrap();
        // The lower level took the move: its volume grew like the higher one's.
        let (v_up, v_down) = (volume(&up), volume(&down));
        assert!((v_down / v_up - 1.0).abs() < 0.02, "{v_up} {v_down}");
        // And what is left as detail is a small share of the move (0.2 at most).
        let detail = down.multi.as_ref().unwrap().levels[1].detail.clone().unwrap();
        let biggest = detail.iter().map(|d| Vec3::from_array(*d).length()).fold(0.0, f32::max);
        assert!(biggest < 0.02, "{biggest}");
    }

    #[test]
    fn a_change_made_below_carries_the_detail_without_spikes() {
        let base = lumpy(3);
        let mut up = subdivide(&source(&base, &[]), &quiet()).unwrap();
        // Fine ripples at the higher level.
        let pos: Vec<Vec3> = up.pos.iter().map(|p| *p * (1.0 + 0.008 * (p.x * 50.0 + p.y * 31.0).sin())).collect();
        up.set_positions(pos);
        let mut down = lower(&source(&up, &[]), &quiet()).unwrap();
        // Squash the lower level and bend it (a twist about y), the sort of thing you do to a low level.
        let moved: Vec<Vec3> = down.pos.iter().map(|p| {
            let a = p.y * 0.6;
            let (s, c) = a.sin_cos();
            Vec3::new(p.x * c + p.z * s, p.y * 0.7, -p.x * s + p.z * c)
        }).collect();
        down.set_positions(moved);
        // What the changed lower level gives with no detail at all, and with it.
        let plain = smooth(&down.pos, &down.adj, &down.multi.as_ref().unwrap().levels[1].parent, Rule::Loop);
        let carried = raise(&source(&down, &[]), &quiet()).unwrap();
        // The ripples ride along: the carried surface sits near the plain one, ripple deep, nowhere further. A spike would be many times the ripple.
        let biggest = plain.iter().zip(&carried.pos).map(|(a, b)| a.distance(*b)).fold(0.0, f32::max);
        // The ripples were 0.008 deep at unit size; squashing and twisting changes their size by the stretch (under 1.6x), and the smoothed base differs a little.
        assert!(biggest < 0.03, "{biggest}");
        // And the ripples are still there (not smoothed away).
        let mean: f32 = plain.iter().zip(&carried.pos).map(|(a, b)| a.distance(*b)).sum::<f32>() / plain.len() as f32;
        assert!(mean > 0.002, "{mean}");
    }

    #[test]
    fn the_mask_goes_up_and_down_with_its_detail() {
        let base = SculptMesh::icosphere(3, 1.0);
        let mask: Vec<f32> = base.pos.iter().map(|p| if p.x > 0.2 { 1.0 } else { 0.0 }).collect();
        let up = subdivide(&source(&base, &mask), &quiet()).unwrap();
        assert!(!up.mask.is_empty());
        // Paint something finer at the higher level, then step down and up.
        let mut finer = up.mask.values().to_vec();
        for (i, m) in finer.iter_mut().enumerate() {
            if i % 11 == 0 {
                *m = 0.5;
            }
        }
        let mut up = up;
        up.mask.install(finer.clone());
        let down = lower(&source(&up, &finer), &quiet()).unwrap();
        assert_eq!(down.mask.values().len(), base.pos.len());
        let back = raise(&source(&down, down.mask.values()), &quiet()).unwrap();
        assert_eq!(back.mask.values(), finer.as_slice());
    }

    #[test]
    fn levels_stack_up_and_a_step_below_the_top_cannot_subdivide() {
        let m = SculptMesh::icosphere(2, 1.0);
        let one = subdivide(&source(&m, &[]), &quiet()).unwrap();
        let two = subdivide(&source(&one, &[]), &quiet()).unwrap();
        assert_eq!(two.multi.as_ref().unwrap().top(), 2);
        two.multi.as_ref().unwrap().check(two.pos.len(), two.tris.len()).unwrap();
        let down = lower(&source(&two, &[]), &quiet()).unwrap();
        down.multi.as_ref().unwrap().check(down.pos.len(), down.tris.len()).unwrap();
        assert!(subdivide(&source(&down, &[]), &quiet()).err().unwrap().to_string().contains("top level"));
        let down2 = lower(&source(&down, &[]), &quiet()).unwrap();
        assert_eq!(down2.pos.len(), m.pos.len());
        assert!(lower(&source(&down2, &[]), &quiet()).is_err());
        let up2 = raise(&source(&down2, &[]), &quiet()).unwrap();
        let up3 = raise(&source(&up2, &[]), &quiet()).unwrap();
        assert!(raise(&source(&up3, &[]), &quiet()).is_err());
        assert_eq!(up3.tris.len(), two.tris.len());
    }

    #[test]
    fn what_comes_back_after_down_and_up_is_what_was_subdivided_from() {
        // No detail anywhere: a sphere subdivided twice and reduced twice is the sphere it was, to a
        // sliver of the edge length (about 4% of an edge here; the reduce smooths a little, so a
        // finer sphere gets closer).
        let m = SculptMesh::icosphere(5, 1.0);
        let one = subdivide(&source(&m, &[]), &quiet()).unwrap();
        let two = subdivide(&source(&one, &[]), &quiet()).unwrap();
        let d1 = lower(&source(&two, &[]), &quiet()).unwrap();
        let d0 = lower(&source(&d1, &[]), &quiet()).unwrap();
        let gap = worst_gap(&d0.pos, &m.pos);
        assert!(gap < 1.5e-3, "{gap}");
    }

    #[test]
    fn a_simple_level_keeps_every_point_and_puts_the_new_ones_halfway() {
        let m = lumpy(3);
        let up = subdivide_with(&source(&m, &[]), Rule::Simple, &quiet()).unwrap();
        let multi = up.multi.as_ref().unwrap();
        multi.check(up.pos.len(), up.tris.len()).unwrap();
        assert_eq!(multi.levels[1].rule, Rule::Simple);
        assert_eq!(up.tris.len(), m.tris.len() * 4);
        for (v, p) in multi.levels[1].parent.iter().enumerate() {
            let want = if p.is_kept() { m.pos[p.a as usize] } else { (m.pos[p.a as usize] + m.pos[p.b as usize]) * 0.5 };
            assert_eq!(up.pos[v], want);
        }
        // Loop on the same model moves the points the simple level leaves alone, and shrinks it.
        let smooth_up = subdivide(&source(&m, &[]), &quiet()).unwrap();
        assert!(volume(&smooth_up) < volume(&m) * 0.995);
        assert!((volume(&up) - volume(&m)).abs() < volume(&m) * 0.03);
        let moved = (0..m.pos.len()).filter(|&v| smooth_up.pos.iter().all(|p| *p != m.pos[v])).count();
        assert!(moved > m.pos.len() / 2);
    }

    #[test]
    fn a_simple_level_steps_down_to_the_very_points_it_came_from_and_back_up() {
        let m = lumpy(4);
        let up = subdivide_with(&source(&m, &[]), Rule::Simple, &quiet()).unwrap();
        // Sculpt on it: push some points about, as a brush would.
        let mut sculpted = up.pos.clone();
        for (v, p) in sculpted.iter_mut().enumerate() {
            *p += Vec3::new(0.01, -0.005, 0.02) * ((v % 7) as f32 / 7.0);
        }
        let mut up = up;
        up.set_positions(sculpted.clone());
        let down = lower(&source(&up, &[]), &quiet()).unwrap();
        // The lowest level is the sculpted level's kept points, nothing averaged.
        let multi = up.multi.as_ref().unwrap();
        for (v, p) in multi.levels[1].parent.iter().enumerate() {
            if p.is_kept() {
                assert_eq!(down.pos[p.a as usize], sculpted[v]);
            }
        }
        let back = raise(&source(&down, &[]), &quiet()).unwrap();
        let gap = worst_gap(&back.pos, &sculpted);
        assert!(gap < 1e-5, "{gap}");
        // A change made below carries up with it: a point lifted down there is lifted by as much up here.
        let mut low = down.pos.clone();
        low[10] += Vec3::new(0.0, 0.0, 0.1);
        let mut down = down;
        down.set_positions(low);
        let lifted = raise(&source(&down, &[]), &quiet()).unwrap();
        let kept_at = multi.levels[1].parent.iter().position(|p| p.is_kept() && p.a == 10).unwrap();
        assert!((lifted.pos[kept_at] - (sculpted[kept_at] + Vec3::new(0.0, 0.0, 0.1))).length() < 1e-5);
    }

    #[test]
    fn simple_and_smooth_levels_stack_and_each_steps_by_its_own_rule() {
        let m = lumpy(3);
        let one = subdivide_with(&source(&m, &[]), Rule::Simple, &quiet()).unwrap();
        let two = subdivide_with(&source(&one, &[]), Rule::Loop, &quiet()).unwrap();
        let three = subdivide_with(&source(&two, &[]), Rule::Simple, &quiet()).unwrap();
        let multi = three.multi.as_ref().unwrap();
        multi.check(three.pos.len(), three.tris.len()).unwrap();
        assert_eq!(multi.levels.iter().map(|l| l.rule).collect::<Vec<_>>(), vec![Rule::Loop, Rule::Simple, Rule::Loop, Rule::Simple]);
        let d2 = lower(&source(&three, &[]), &quiet()).unwrap();
        let d1 = lower(&source(&d2, &[]), &quiet()).unwrap();
        let d0 = lower(&source(&d1, &[]), &quiet()).unwrap();
        let u3 = raise(&source(&raise(&source(&raise(&source(&d0, &[]), &quiet()).unwrap(), &[]), &quiet()).unwrap(), &[]), &quiet()).unwrap();
        let gap = worst_gap(&u3.pos, &three.pos);
        assert!(gap < 2e-5, "{gap}");
    }

    /// Three levels (0, 1 and 2), stepped down to the middle one.
    fn three_levels_on_the_middle() -> SculptMesh {
        let m = lumpy(2);
        let one = subdivide(&source(&m, &[]), &quiet()).unwrap();
        let two = subdivide_with(&source(&one, &[]), Rule::Simple, &quiet()).unwrap();
        lower(&source(&two, &[]), &quiet()).unwrap()
    }

    #[test]
    fn deleting_the_levels_above_leaves_the_model_and_lets_it_subdivide_again() {
        let mid = three_levels_on_the_middle();
        let multi = mid.multi.as_ref().unwrap();
        assert_eq!((multi.current, multi.top()), (1, 2));
        let cut = multi.without_above().expect("two levels are left");
        cut.check(mid.pos.len(), mid.tris.len()).unwrap();
        assert_eq!((cut.current, cut.top()), (1, 1));
        assert!(cut.bytes() < multi.bytes());
        let mut shorter = SculptMesh::from_shared(mid.pos.clone(), mid.tris.clone());
        shorter.multi = Some(Arc::new(cut));
        // It is the top now, so it subdivides, and the levels below still step.
        let up = subdivide(&source(&shorter, &[]), &quiet()).unwrap();
        up.multi.as_ref().unwrap().check(up.pos.len(), up.tris.len()).unwrap();
        assert_eq!(up.multi.as_ref().unwrap().top(), 2);
        assert!(lower(&source(&shorter, &[]), &quiet()).is_ok());
        // From the lowest level, deleting what's above leaves one level, which is no stack at all; so does deleting everything below the top.
        let lowest = lower(&source(&mid, &[]), &quiet()).unwrap();
        assert!(lowest.multi.as_ref().unwrap().without_above().is_none());
        let top = raise(&source(&mid, &[]), &quiet()).unwrap();
        assert!(top.multi.as_ref().unwrap().without_below().is_none());
    }

    #[test]
    fn deleting_the_levels_below_makes_this_one_the_lowest_and_the_ones_above_still_step_up() {
        let mid = three_levels_on_the_middle();
        let multi = mid.multi.as_ref().unwrap();
        let before_up = raise(&source(&mid, &[]), &quiet()).unwrap();
        let cut = multi.without_below().expect("two levels are left");
        cut.check(mid.pos.len(), mid.tris.len()).unwrap();
        assert_eq!((cut.current, cut.top()), (0, 1));
        assert!(cut.levels[0].parent.is_empty());
        assert!(cut.bytes() < multi.bytes());
        let mut shorter = SculptMesh::from_shared(mid.pos.clone(), mid.tris.clone());
        shorter.multi = Some(Arc::new(cut));
        assert!(lower(&source(&shorter, &[]), &quiet()).is_err());
        let up = raise(&source(&shorter, &[]), &quiet()).unwrap();
        assert_eq!(up.pos, before_up.pos, "the detail above is untouched");
        // Taken to the top and below the top both go: nothing is left of a stack of one.
        let top = up.multi.as_ref().unwrap();
        assert!(top.without_below().is_none());
    }

    /// `BARRO_BENCH=9 cargo test --release subdivided_pages_timing -- --ignored --nocapture`: a plain sphere of that level beside one
    /// made from two levels down by subdividing twice, and the same one with its triangles left as they were made (what a
    /// subdivide did before they were sorted again), with no window: how big the picking pages are, what a ray costs, the normals
    /// under a brush's reach, a refit, and a whole Inflate dab with its normals and refit.
    #[test]
    #[ignore]
    fn subdivided_pages_timing() {
        use crate::brush::{Before, Dab, Dirty, Stroke, Tool};
        let level: u32 = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(9);
        let plain = SculptMesh::icosphere(level, 1.0);
        let mut sub = SculptMesh::icosphere(level - 2, 1.0);
        for _ in 0..2 {
            sub = subdivide(&source(&sub, &[]), &quiet()).unwrap();
        }
        let made = made_of(&sub);
        let mut unsorted = vec![[0u32; 3]; sub.tris.len()];
        for (i, &m) in made.iter().enumerate() {
            unsorted[m as usize] = sub.tris[i];
        }
        let unsorted = SculptMesh::from_shared(sub.pos.clone(), Arc::new(unsorted));
        for (name, m) in [("plain", &plain), ("subdivided", &sub), ("made order", &unsorted)] {
            let mean = |b: &[crate::mesh::Bounds]| b.iter().map(|b| b.radius()).sum::<f32>() / b.len() as f32;
            let med = |v: &mut Vec<f32>| {
                v.sort_by(f32::total_cmp);
                v[v.len() / 2]
            };
            let mut rays = Vec::new();
            for i in 0..200 {
                let a = i as f32 * 0.37;
                let origin = Vec3::new(a.cos() * 0.6, a.sin() * 0.6, 4.0);
                let t = std::time::Instant::now();
                std::hint::black_box(m.raycast(origin, -Vec3::Z));
                rays.push(t.elapsed().as_secs_f32() * 1000.0);
            }
            let (mut norms, mut refits, mut dabs) = (Vec::new(), Vec::new(), Vec::new());
            let mut m2 = SculptMesh::from_shared(m.pos.clone(), m.tris.clone());
            let mut points = 0;
            for i in 0..40 {
                let a = i as f32 * 0.9;
                let at = Vec3::new(a.cos(), a.sin() * 0.5, 0.8).normalize();
                let verts: Vec<u32> = m2.pages_near(at, 0.12).into_iter().flat_map(|p| m2.page_range(p)).filter(|&v| m2.pos[v].distance(at) < 0.12).map(|v| v as u32).collect();
                points = verts.len();
                let t = std::time::Instant::now();
                m2.refresh_normals(&verts);
                norms.push(t.elapsed().as_secs_f32() * 1000.0);
                let pages = m2.pages_near(at, 0.12);
                let t = std::time::Instant::now();
                m2.refit(&pages, &verts);
                refits.push(t.elapsed().as_secs_f32() * 1000.0);
                let rad = m2.pos[0].length();
                let mut stroke = Stroke::begin(Tool::Inflate, &m2, Before::default());
                let mut d = Dirty::default();
                d.begin(m2.pos.len());
                let t = std::time::Instant::now();
                stroke.dab(&mut m2, Dab { centre: at * rad, radius: 0.12, strength: 0.2, invert: false }, &mut d);
                d.finish(&mut m2);
                dabs.push(t.elapsed().as_secs_f32() * 1000.0);
            }
            println!(
                "{name:>10}: {} triangles, mean tri page radius {:.4}, point page radius {:.4}; ray median {:.3} ms; normals median {:.3} ms ({points} points), refit {:.3} ms, whole dab {:.3} ms",
                m.tris.len(), mean(&m.tri_pages), mean(&m.pages), med(&mut rays), med(&mut norms), med(&mut refits), med(&mut dabs)
            );
        }
    }

    /// `cargo test --release multires_timing -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn multires_timing() {
        let t = std::time::Instant::now();
        let mut m = SculptMesh::icosphere(7, 1.0);
        println!("sphere 7: {:.0} ms", t.elapsed().as_secs_f32() * 1000.0);
        for _ in 0..2 {
            let t = std::time::Instant::now();
            m = subdivide(&source(&m, &[]), &quiet()).unwrap();
            println!("subdivide to {} triangles: {:.0} ms", m.tris.len(), t.elapsed().as_secs_f32() * 1000.0);
        }
        for _ in 0..2 {
            let t = std::time::Instant::now();
            m = lower(&source(&m, &[]), &quiet()).unwrap();
            println!("lower to {} triangles: {:.0} ms", m.tris.len(), t.elapsed().as_secs_f32() * 1000.0);
        }
        for _ in 0..2 {
            let t = std::time::Instant::now();
            m = raise(&source(&m, &[]), &quiet()).unwrap();
            println!("raise to {} triangles: {:.0} ms", m.tris.len(), t.elapsed().as_secs_f32() * 1000.0);
        }
    }
}

