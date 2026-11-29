//! A smooth blend between two models: join, subtract or intersect through their signed distances, so the seam melts into a fillet.
//!
//! This is the voxel remesh (`remesh.rs`) with two surfaces in it. Each model has its own signed distance on the same lattice, only
//! within reach of its own surface (the blend's width further out than the remesh's own band, so the other's field is exact wherever
//! the two meet), and the two are put together with a smooth minimum or maximum:
//!
//! - join: `smin(a, b)`; subtract: `smax(a, -b)`; intersect: `smax(a, b)`.
//! - `smin(a, b)` is the smaller of the two, less `h * h * k / 4` where `h = max(k - |a - b|, 0) / k`, so it is exactly the smaller one
//!   wherever they differ by `k` or more, and a smooth bridge where they are closer. With `k` at nothing it is a plain voxel boolean.
//!
//! A point that one model's reach doesn't hold still needs that model's sign (is it inside the other?). A block that holds none of the
//! model's triangles gets the winding number once, in its middle; a point in a block that does is asked separately.
//!
//! The surface points are placed as the remesh places them (one in each cell the surface passes through, a quad for each lattice edge it
//! crosses), but they are only drawn back towards the old surfaces where the two are further apart than the blend's width: inside the
//! fillet there is no old surface to go back to, and drawing the points towards the nearest would flatten it.
//!
//! Each new point remembers the old triangle it sits nearest, counting the first model's triangles and then the second's, so the mask,
//! face sets and hidden triangles go across as they do for a remesh.

use std::sync::atomic::{AtomicUsize, Ordering};

use glam::{IVec3, Vec3};
use rayon::prelude::*;

use crate::boolean::Op;
use crate::mesh::{Adjacency, paged_order, renumbered};
use crate::remesh::{B, B3, BAND, Carry, Ctl, EDGES, Grid, MAX_TABLE, Remeshed, SNAP, Stop, angle_normals, closest, critical, has_far_flips, repair_field, side, sign_by_winding, signed_volume};
use crate::bvh::Bvh;
use crate::winding::Winding;

const NONE: u16 = u16::MAX;
/// The top bit of a nearest-triangle number says it's the second model's, the next that the point is in the blend's width.
const SECOND: u32 = 1 << 31;
const ZONE: u32 = 1 << 30;
const NO_TRI: u32 = u32::MAX;
/// The widest blend, in voxels. Every point within reach of the seam looks at every triangle within the blend's width, so the work grows with its square.
pub const MAX_BLEND: f32 = 32.0;
/// How far out (in blend widths) the second distance is asked for: the surface sits within a quarter of the width of one of the two, and the other is
/// within the width of that.
const REACH: f32 = 1.25;
/// The most lattice points a blend holds (a width of a few dozen voxels on big models wants more than this; it says so and asks for bigger voxels).
const MAX_POINTS: u64 = 100_000_000;

/// What a blend makes: the mesh, and for each of its points whether it is in the fillet (within the blend's width of both surfaces), which is what the seam's face set is made of.
pub struct Blended {
    pub mesh: Remeshed,
    pub fillet: Vec<bool>,
}

pub struct Model<'a> {
    pub pos: &'a [Vec3],
    pub tris: &'a [[u32; 3]],
    pub adj: &'a Adjacency,
}

/// The two models as one list of points and triangles (the second's numbers moved up), which is what the carried layers are made against.
pub fn combined(a: &Model, b: &Model) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let mut pos = a.pos.to_vec();
    pos.extend_from_slice(b.pos);
    let off = a.pos.len() as u32;
    let mut tris = a.tris.to_vec();
    tris.extend(b.tris.iter().map(|t| t.map(|v| v + off)));
    (pos, tris)
}

/// The smaller of two distances, smoothly: with `k` at nothing, the plain minimum.
pub fn smin(a: f32, b: f32, k: f32) -> f32 {
    if k <= 0.0 {
        return a.min(b);
    }
    let h = (k - (a - b).abs()).max(0.0) / k;
    a.min(b) - h * h * k * 0.25
}

fn combine(op: Op, a: f32, b: f32, k: f32) -> f32 {
    match op {
        Op::Join => smin(a, b, k),
        Op::Subtract => -smin(-a, b, k),
        Op::Intersect => -smin(-a, -b, k),
    }
}

/// What one model gives a block: its triangles listed against the blocks they reach, sorted by block.
fn list(m: &Model, grid: &Grid, dims: IVec3, ctl: &Ctl) -> Vec<u64> {
    let lat = |i: u32| grid.to_lattice(m.pos[i as usize]);
    let lists: Vec<Vec<u64>> = m
        .tris
        .par_chunks(4096)
        .enumerate()
        .map(|(ci, chunk)| {
            let mut out = Vec::with_capacity(chunk.len() * 3);
            if ctl.cancel.load(Ordering::Relaxed) {
                return out;
            }
            for (k, t) in chunk.iter().enumerate() {
                let ti = (ci * 4096 + k) as u32;
                if t[0] == t[1] || t[1] == t[2] || t[0] == t[2] {
                    continue;
                }
                let band = BAND;
                let [a, b, c] = t.map(lat);
                let (mn, mx) = (a.min(b).min(c) - Vec3::splat(band), a.max(b).max(c) + Vec3::splat(band));
                let i0 = IVec3::new(mn.x.ceil() as i32, mn.y.ceil() as i32, mn.z.ceil() as i32).max(IVec3::ZERO);
                let i1 = IVec3::new(mx.x.floor() as i32, mx.y.floor() as i32, mx.z.floor() as i32).min(dims - IVec3::ONE);
                if i0.cmpgt(i1).any() {
                    continue;
                }
                let (b0, b1) = (i0 / B as i32, i1 / B as i32);
                let big = (mx - mn).max_element() > 2.0 * band + 3.0;
                for bz in b0.z..=b1.z {
                    for by in b0.y..=b1.y {
                        for bx in b0.x..=b1.x {
                            if big {
                                let centre = IVec3::new(bx, by, bz).as_vec3() * B as f32 + Vec3::splat((B - 1) as f32 / 2.0);
                                let reach = band + 0.866 * (B - 1) as f32;
                                if closest(centre, a, b, c).2 > reach * reach {
                                    continue;
                                }
                            }
                            out.push(((grid.block_index(IVec3::new(bx, by, bz)) as u64) << 32) | ti as u64);
                        }
                    }
                }
            }
            out
        })
        .collect();
    let mut keys: Vec<u64> = Vec::with_capacity(lists.iter().map(|l| l.len()).sum());
    for l in lists {
        keys.extend_from_slice(&l);
    }
    keys.par_sort_unstable();
    keys
}

/// One model's distance (squared, then signed in lattice units) and nearest triangle for every lattice point of every block, or infinity.
struct Field {
    dist: Vec<f32>,
    which: Vec<u32>,
}

#[allow(clippy::too_many_arguments)]
fn field(m: &Model, grid: &Grid, vn: &[Vec3], keys: &[u64], ranges: &[(usize, usize)], groups: &[u32], flip: bool, ctl: &Ctl, done: &AtomicUsize, total: usize, from: f32, span: f32) -> Field {
    let nb = groups.len();
    let mut dist = vec![f32::INFINITY; nb * B3];
    let mut which = vec![u32::MAX; nb * B3];
    let lat = |i: u32| grid.to_lattice(m.pos[i as usize]);
    dist.par_chunks_mut(B3).zip(which.par_chunks_mut(B3)).zip(groups.par_iter().zip(ranges.par_iter())).for_each(|((d, w), (g, r))| {
        if ctl.cancel.load(Ordering::Relaxed) {
            return;
        }
        let o = grid.block_coords(*g as usize) * B as i32;
        for &key in &keys[r.0..r.1] {
            let ti = (key & 0xffff_ffff) as u32;
            let band = BAND;
            let [a, b, c] = m.tris[ti as usize].map(lat);
            let (mn, mx) = (a.min(b).min(c) - Vec3::splat(band), a.max(b).max(c) + Vec3::splat(band));
            let s = IVec3::new(mn.x.ceil() as i32, mn.y.ceil() as i32, mn.z.ceil() as i32).max(o);
            let e = IVec3::new(mx.x.floor() as i32, mx.y.floor() as i32, mx.z.floor() as i32).min(o + IVec3::splat(B as i32 - 1));
            for z in s.z..=e.z {
                for y in s.y..=e.y {
                    for x in s.x..=e.x {
                        let d2 = closest(Vec3::new(x as f32, y as f32, z as f32), a, b, c).2;
                        let i = ((z - o.z) as usize * B + (y - o.y) as usize) * B + (x - o.x) as usize;
                        if d2 <= band * band && d2 < d[i] {
                            d[i] = d2;
                            w[i] = ti;
                        }
                    }
                }
            }
        }
        let n = done.fetch_add(1, Ordering::Relaxed) + 1;
        if n % 256 == 0 {
            (ctl.say)(from + span * 0.5 * n as f32 / total as f32);
        }
    });
    // The sign, from the nearest feature's own normal.
    dist.par_chunks_mut(B3).zip(which.par_chunks(B3)).zip(groups.par_iter()).for_each(|((d, w), g)| {
        let o = grid.block_coords(*g as usize) * B as i32;
        for i in 0..B3 {
            if w[i] == u32::MAX {
                continue;
            }
            let p = (o + IVec3::new((i % B) as i32, ((i / B) % B) as i32, (i / (B * B)) as i32)).as_vec3();
            let t = m.tris[w[i] as usize];
            let tri = t.map(lat);
            d[i] = d[i].sqrt() * side(p, tri, t.map(|v| vn[v as usize]), flip);
        }
    });
    Field { dist, which }
}


/// The blocks within `r` blocks (a box, not a ball: it only ever errs wide) of any block `near` marks.
fn dilated(near: &[bool], blocks: IVec3, r: i32) -> Vec<bool> {
    let (bx, by, bz) = (blocks.x as usize, blocks.y as usize, blocks.z as usize);
    let mut cur = near.to_vec();
    for axis in 0..3 {
        let (len, stride) = match axis {
            0 => (bx, 1),
            1 => (by, bx),
            _ => (bz, bx * by),
        };
        let mut next = vec![false; cur.len()];
        for i in 0..cur.len() {
            if !cur[i] {
                continue;
            }
            let at = (i / stride) % len;
            for d in -r..=r {
                let to = at as i32 + d;
                if to >= 0 && (to as usize) < len {
                    next[(i as isize + d as isize * stride as isize) as usize] = true;
                }
            }
        }
        cur = next;
    }
    cur
}

/// Blends two models at a voxel size, with the blend `radius` wide (in the same units as the points; nothing for a plain voxel boolean).
pub fn blend(a: &Model, b: &Model, op: Op, radius: f32, size: f32, ctl: &Ctl) -> Result<Blended, Stop> {
    let fail = |s: &str| Err(Stop::Failed(s.to_string()));
    if !(size > 0.0) || !size.is_finite() {
        return fail("the voxel size has to be above zero");
    }
    if a.tris.is_empty() || b.tris.is_empty() {
        return fail("there's nothing here to blend");
    }
    let t0 = std::time::Instant::now();
    let lap = |what: &str| log::debug!("blend: {what} at {:.0} ms", t0.elapsed().as_secs_f32() * 1000.0);
    let k = (radius / size).clamp(0.0, MAX_BLEND);
    let band = BAND + k;
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for p in a.pos.iter().chain(b.pos) {
        if p.is_finite() {
            lo = lo.min(*p);
            hi = hi.max(*p);
        }
    }
    if (hi - lo).max_element() / size > 30_000.0 {
        return fail("the voxels are too small for models this size");
    }
    let pad = IVec3::splat(band.ceil() as i32 + 1);
    let glo = (lo / size).floor().as_ivec3() - pad;
    let ghi = (hi / size).ceil().as_ivec3() + pad;
    let dims = ghi - glo + IVec3::ONE;
    let blocks = (dims + IVec3::splat(B as i32 - 1)) / B as i32;
    let table_len = blocks.x as u64 * blocks.y as u64 * blocks.z as u64;
    if table_len > MAX_TABLE {
        return fail("the voxels are too small for models this size");
    }
    let grid = Grid { lo: glo, blocks, size };
    (ctl.say)(0.02);
    let flips = [signed_volume(a.pos, a.tris) < 0.0, signed_volume(b.pos, b.tris) < 0.0];

    // The triangles of each against the blocks they reach.
    let keys = [list(a, &grid, dims, ctl), list(b, &grid, dims, ctl)];
    if ctl.cancel.load(Ordering::Relaxed) {
        return Err(Stop::Cancelled);
    }
    (ctl.say)(0.1);
    lap("lists");
    // A wide blend needs both distances out where the two melt, well past the narrow band either triangle list reaches. Those points (the blocks
    // within reach of both surfaces) are asked of a tree of boxes one at a time, so the work follows the seam's length and not the number of
    // triangles in the width of the blend (the list's own way of doing it grew with the square of the width).
    let mut zoned = vec![false; table_len as usize];
    let mut zone_blocks = 0usize;
    if k >= 0.5 {
        let near = |keys: &[u64]| {
            let mut n = vec![false; table_len as usize];
            for key in keys {
                n[(key >> 32) as usize] = true;
            }
            n
        };
        // The surface of the blend is within a quarter of the width of one of the two, and the other is within the width of that.
        let blocks_within = |d: f32| ((d + BAND + 1.5 + B as f32) / B as f32).ceil() as i32;
        let (rs, rl) = (blocks_within(0.25 * k), blocks_within(REACH * k));
        let (na, nb) = (near(&keys[0]), near(&keys[1]));
        let (sa, sb) = (dilated(&na, blocks, rs), dilated(&nb, blocks, rs));
        let (la, lb) = (dilated(&na, blocks, rl), dilated(&nb, blocks, rl));
        for i in 0..zoned.len() {
            zoned[i] = (sa[i] && lb[i]) || (sb[i] && la[i]);
            zone_blocks += zoned[i] as usize;
        }
    }
    let mut groups: Vec<u32> = keys.iter().flat_map(|k| k.iter().map(|&x| (x >> 32) as u32)).collect();
    if zone_blocks > 0 {
        groups.extend(zoned.iter().enumerate().filter(|(_, z)| **z).map(|(i, _)| i as u32));
    }
    groups.par_sort_unstable();
    groups.dedup();
    let nb = groups.len();
    if nb == 0 {
        return fail("the voxels are bigger than the models");
    }
    if nb as u64 * B3 as u64 > MAX_POINTS {
        return fail("the voxels are too small for a blend this wide");
    }
    let mut table = vec![u32::MAX; table_len as usize];
    for (gi, g) in groups.iter().enumerate() {
        table[*g as usize] = gi as u32;
    }
    let zoned: Vec<bool> = groups.iter().map(|g| zoned[*g as usize]).collect();
    // Each model's run of its list for each block.
    let ranges: Vec<Vec<(usize, usize)>> = keys
        .iter()
        .map(|k| {
            let mut r = vec![(0usize, 0usize); nb];
            let mut start = 0;
            for i in 1..=k.len() {
                if i == k.len() || k[i] >> 32 != k[start] >> 32 {
                    r[table[(k[start] >> 32) as usize] as usize] = (start, i);
                    start = i;
                }
            }
            r
        })
        .collect();
    let done = AtomicUsize::new(0);
    let (vn_a, vn_b) = rayon::join(|| angle_normals(a.pos, a.tris, a.adj), || angle_normals(b.pos, b.tris, b.adj));
    let fa = field(a, &grid, &vn_a, &keys[0], &ranges[0], &groups, flips[0], ctl, &done, nb * 2, 0.1, 0.35);
    let fb = field(b, &grid, &vn_b, &keys[1], &ranges[1], &groups, flips[1], ctl, &done, nb * 2, 0.275, 0.35);
    if ctl.cancel.load(Ordering::Relaxed) {
        return Err(Stop::Cancelled);
    }
    (ctl.say)(0.45);
    lap("fields");
    drop(keys);

    // Put the two together. In a block both surfaces reach, a distance the narrow band missed is asked of the tree of boxes; a point still
    // out of reach (or in any other block) gets its side from the winding number.
    // (Built before the loop and not inside it: a tree built by whichever core asks first would hold the others up while it uses them.)
    lap("fields done, trees next");
    let (wa_tree, wb_tree) = rayon::join(|| Winding::new(a.pos, a.tris), || Winding::new(b.pos, b.tris));
    let wind = [wa_tree, wb_tree];
    // A scan that crosses itself flips the nearest triangle's side between neighbours far from any surface (and a quad then loses a cell), so
    // its field is signed again by its own winding number, as the remesh does.
    let (mut fa, mut fb) = (fa, fb);
    let mut crossing = [false; 2];
    for (s, f) in [(0, &mut fa), (1, &mut fb)] {
        let m = if s == 0 { a } else { b };
        if crate::remesh::rim_triangles(m.adj, m.tris, m.pos.len()).is_empty() && has_far_flips(&f.dist, &groups, &table, &grid) {
            sign_by_winding(&mut f.dist, &groups, &table, &grid, &wind[s]);
            crossing[s] = true;
        }
    }
    let boxes = (zone_blocks > 0).then(|| {
        let (ta, tb) = rayon::join(|| Bvh::build(a.pos, a.tris), || Bvh::build(b.pos, b.tris));
        [ta, tb]
    });
    lap("trees");
    let inside = |s: usize, p: Vec3| -> bool { wind[s].at((p + grid.lo.as_vec3()) * size).abs() > 0.5 };
    let models = [a, b];
    let vns = [&vn_a, &vn_b];
    let close = 0.25 * k + BAND + 1.5;
    let mut val = vec![f32::INFINITY; nb * B3];
    let mut tid = vec![NO_TRI; nb * B3];
    let Field { dist: da, which: wa } = fa;
    let Field { dist: db, which: wb } = fb;
    val.par_chunks_mut(B3).zip(tid.par_chunks_mut(B3)).enumerate().for_each(|(gi, (v, t))| {
        if ctl.cancel.load(Ordering::Relaxed) {
            return;
        }
        let base = gi * B3;
        let o = grid.block_coords(groups[gi] as usize) * B as i32;
        let has = [ranges[0][gi].1 > ranges[0][gi].0, ranges[1][gi].1 > ranges[1][gi].0];
        // The sign of a model across a block it has no triangle in, from the middle of the block.
        let block_sign: [std::cell::OnceCell<f32>; 2] = [std::cell::OnceCell::new(), std::cell::OnceCell::new()];
        for i in 0..B3 {
            let mut d = [da[base + i], db[base + i]];
            let mut near = [wa[base + i], wb[base + i]];
            let p = (o + IVec3::new((i % B) as i32, ((i / B) % B) as i32, (i / (B * B)) as i32)).as_vec3();
            // A distance the narrow band missed is asked of the tree of boxes: first within what the surface can be of one of the two, and then,
            // for the other, within the width of the blend of that one. Where neither is near there's no surface to make, and the point is left.
            let trees = if zoned[gi] { boxes.as_ref() } else { None };
            let ask = |s: usize, reach: f32, d: &mut [f32; 2], near: &mut [u32; 2]| {
                let Some(trees) = trees else { return };
                let Some(hit) = trees[s].nearest((p + grid.lo.as_vec3()) * size, reach * size, |_| false) else { return };
                // The distance and side the way the narrow band gives them, from the triangle the tree found.
                let tri = models[s].tris[hit.tri as usize].map(|v| grid.to_lattice(models[s].pos[v as usize]));
                let vn = models[s].tris[hit.tri as usize].map(|v| vns[s][v as usize]);
                // (Out of the narrow band the number is sure, so a scan that crosses itself is signed by it here too.)
                d[s] = closest(p, tri[0], tri[1], tri[2]).2.sqrt() * if crossing[s] { if inside(s, p) { -1.0 } else { 1.0 } } else { side(p, tri, vn, flips[s]) };
                near[s] = hit.tri;
            };
            if trees.is_some() {
                for s in 0..2 {
                    if !d[s].is_finite() {
                        ask(s, close, &mut d, &mut near);
                    }
                }
            }
            if !d[0].is_finite() && !d[1].is_finite() {
                continue;
            }
            let nearest = d[0].abs().min(d[1].abs());
            if trees.is_some() && nearest + k + 1.0 > close {
                for s in 0..2 {
                    if !d[s].is_finite() {
                        ask(s, nearest + k + 1.0, &mut d, &mut near);
                    }
                }
            }
            let first = d[0].is_finite() && (!d[1].is_finite() || d[0].abs() <= d[1].abs());
            let both = d[0].is_finite() && d[1].is_finite();
            // Out of reach, a model is as far as the blend can tell (it melts nothing from there), on the side the winding number says.
            let nearest = d[0].abs().min(d[1].abs());
            for s in 0..2 {
                if d[s].is_finite() {
                    continue;
                }
                let sign = if has[s] {
                    if inside(s, p) { -1.0 } else { 1.0 }
                } else {
                    *block_sign[s].get_or_init(|| if inside(s, (o + IVec3::splat(B as i32 / 2)).as_vec3()) { -1.0 } else { 1.0 })
                };
                d[s] = sign * (nearest + k + 1.0);
            }
            v[i] = combine(op, d[0], d[1], k);
            // Where the two are within the blend's width of each other (the subtract's second is the other way in), the point is in the fillet.
            let apart = if op == Op::Subtract { d[0] + d[1] } else { d[0] - d[1] };
            let zone = both && apart.abs() < k + 1.0;
            t[i] = near[if first { 0 } else { 1 }] | if first { 0 } else { SECOND } | if zone { ZONE } else { 0 };
        }
    });
    drop((da, db, wa, wb));
    lap("combined");
    ctl.check()?;
    (ctl.say)(0.6);

    // The 9 by 9 by 9 corners a block's cells reach.
    let gather = |bi: usize, val: &[f32], tid: &[u32]| -> (Vec<f32>, Vec<u32>) {
        let b = grid.block_coords(groups[bi] as usize);
        let mut v = vec![f32::INFINITY; 729];
        let mut t = vec![NO_TRI; 729];
        for dz in 0..2i32 {
            for dy in 0..2i32 {
                for dx in 0..2i32 {
                    let nbk = b + IVec3::new(dx, dy, dz);
                    if nbk.cmpge(blocks).any() {
                        continue;
                    }
                    let n = table[grid.block_index(nbk)];
                    if n == u32::MAX {
                        continue;
                    }
                    let n = n as usize * B3;
                    let (rx, ry, rz) = (if dx == 0 { 0..B } else { B..B + 1 }, if dy == 0 { 0..B } else { B..B + 1 }, if dz == 0 { 0..B } else { B..B + 1 });
                    for lz in rz {
                        for ly in ry.clone() {
                            for lx in rx.clone() {
                                let src = n + (((lz - dz as usize * B) * B + (ly - dy as usize * B)) * B + (lx - dx as usize * B));
                                let dst = (lz * 9 + ly) * 9 + lx;
                                v[dst] = val[src];
                                t[dst] = tid[src];
                            }
                        }
                    }
                }
            }
        }
        (v, t)
    };

    // Surface nets: a point in each cell the surface goes through.
    struct Cells {
        at: Vec<u16>,
        pos: Vec<Vec3>,
        carry: Vec<Carry>,
        fillet: Vec<bool>,
    }
    let off = a.tris.len() as u32;
    let lat_of = |side: bool, v: u32| grid.to_lattice(if side { b.pos[v as usize] } else { a.pos[v as usize] });
    let tri_of = |t: u32| -> (bool, u32) { (t & SECOND != 0, t & !(SECOND | ZONE)) };
    let done = AtomicUsize::new(0);
    // A block's points, and the cells in it that two sheets of surface go through, or that have a corner the field never reached (see `repair_field`).
    let make_cells = |bi: usize, val: &[f32], tid: &[u32]| -> (Cells, Vec<IVec3>) {
        let mut out = Cells { at: vec![NONE; B3], pos: Vec::new(), carry: Vec::new(), fillet: Vec::new() };
        let mut pinched: Vec<IVec3> = Vec::new();
        if ctl.cancel.load(Ordering::Relaxed) {
            return (out, pinched);
        }
        let (v, tids) = gather(bi, val, tid);
        let o = grid.block_coords(groups[bi] as usize) * B as i32;
        for cz in 0..B {
            for cy in 0..B {
                for cx in 0..B {
                    let corner = |k: usize| ((cz + (k >> 2)) * 9 + (cy + ((k >> 1) & 1))) * 9 + cx + (k & 1);
                    let mut vals = [0f32; 8];
                    let mut inside_n = 0u32;
                    let mut finite = true;
                    for k in 0..8 {
                        vals[k] = v[corner(k)];
                        finite &= vals[k].is_finite();
                        inside_n += (vals[k] < 0.0) as u32;
                    }
                    if !finite {
                        let reached = vals.iter().filter(|v| v.is_finite()).count() as u32;
                        let inside_reached = vals.iter().filter(|v| v.is_finite() && **v < 0.0).count() as u32;
                        if inside_reached > 0 && inside_reached < reached {
                            pinched.push(o + IVec3::new(cx as i32, cy as i32, cz as i32));
                        }
                        continue;
                    }
                    if inside_n == 0 || inside_n == 8 {
                        continue;
                    }
                    if critical((0..8).fold(0usize, |m, k| m | ((vals[k] < 0.0) as usize) << k)) {
                        pinched.push(o + IVec3::new(cx as i32, cy as i32, cz as i32));
                    }
                    let mut sum = Vec3::ZERO;
                    let mut n = 0.0;
                    for (p, q) in EDGES {
                        if (vals[p] < 0.0) != (vals[q] < 0.0) {
                            let t = vals[p] / (vals[p] - vals[q]);
                            let pa = Vec3::new((p & 1) as f32, ((p >> 1) & 1) as f32, (p >> 2) as f32);
                            let pb = Vec3::new((q & 1) as f32, ((q >> 1) & 1) as f32, (q >> 2) as f32);
                            sum += pa + (pb - pa) * t;
                            n += 1.0;
                        }
                    }
                    let lat_p = (o + IVec3::new(cx as i32, cy as i32, cz as i32)).as_vec3() + sum / n;
                    // The old triangle nearest the point among the ones nearest its corners (of either model).
                    let mut best = (f32::MAX, NO_TRI, Vec3::ZERO, [1.0, 0.0, 0.0], false);
                    let mut zone = false;
                    for k in 0..8 {
                        let tt = tids[corner(k)];
                        if tt == NO_TRI {
                            continue;
                        }
                        zone |= tt & ZONE != 0;
                        let (second, ti) = tri_of(tt);
                        let key = ti | if second { SECOND } else { 0 };
                        if key == best.1 {
                            continue;
                        }
                        let tri = if second { b.tris[ti as usize] } else { a.tris[ti as usize] };
                        let [p0, p1, p2] = tri.map(|v| lat_of(second, v));
                        let (q, w, d2, _) = closest(lat_p, p0, p1, p2);
                        if d2 < best.0 {
                            best = (d2, key, q, w, second);
                        }
                    }
                    if best.1 == NO_TRI {
                        continue;
                    }
                    let (d2, key, q, w, second) = best;
                    // Inside the blend's width there is no old surface to draw the point back to, and out of it a point further than a voxel and a half is a hole's cap.
                    let step = if zone || d2 > 2.25 { Vec3::ZERO } else { (q - lat_p).clamp_length_max(SNAP) };
                    out.at[(cz * B + cy) * B + cx] = out.pos.len() as u16;
                    out.pos.push((lat_p + step + grid.lo.as_vec3()) * size);
                    out.carry.push(Carry { tri: (key & !SECOND) + if second { off } else { 0 }, bary: w });
                    out.fillet.push(zone);
                }
            }
        }
        let n = done.fetch_add(1, Ordering::Relaxed) + 1;
        if n % 256 == 0 {
            (ctl.say)(0.6 + 0.2 * n as f32 / nb as f32);
        }
        (out, pinched)
    };
    let (mut cells, pinched): (Vec<Cells>, Vec<Vec<IVec3>>) = (0..nb).into_par_iter().map(|bi| make_cells(bi, &val, &tid)).unzip();
    ctl.check()?;
    // Where two sheets touch the field is turned so they join (as in the remesh), and the blocks that changed are made again.
    let pinched: Vec<IVec3> = pinched.into_iter().flatten().collect();
    if !pinched.is_empty() {
        let closed = [a, b].iter().all(|m| crate::remesh::rim_triangles(m.adj, m.tris, m.pos.len()).is_empty());
        let again = repair_field(&mut val, &table, &grid, dims, nb, pinched, closed);
        let fresh: Vec<(usize, Cells)> = again.par_iter().map(|&bi| (bi, make_cells(bi, &val, &tid).0)).collect();
        for (bi, c) in fresh {
            cells[bi] = c;
        }
        ctl.check()?;
    }
    lap("cells");
    let mut base = Vec::with_capacity(nb);
    let mut count = 0usize;
    for c in &cells {
        base.push(count as u32);
        count += c.pos.len();
    }
    if count == 0 {
        return fail("nothing is left of it at this voxel size");
    }
    let mut new_pos: Vec<Vec3> = Vec::with_capacity(count);
    let mut source: Vec<Carry> = Vec::with_capacity(count);
    let mut fillet: Vec<bool> = Vec::with_capacity(count);
    for c in &cells {
        new_pos.extend_from_slice(&c.pos);
        source.extend_from_slice(&c.carry);
        fillet.extend_from_slice(&c.fillet);
    }
    (ctl.say)(0.82);

    let point_of = |c: IVec3| -> Option<u32> {
        if c.cmplt(IVec3::ZERO).any() || c.cmpge(dims).any() {
            return None;
        }
        let bi = table[grid.block_index(c / B as i32)];
        if bi == u32::MAX {
            return None;
        }
        let l = c % B as i32;
        let at = cells[bi as usize].at[((l.z as usize * B) + l.y as usize) * B + l.x as usize];
        (at != NONE).then(|| base[bi as usize] + at as u32)
    };
    let done = AtomicUsize::new(0);
    let quads: Vec<Vec<[u32; 3]>> = (0..nb)
        .into_par_iter()
        .map(|bi| {
            let mut out: Vec<[u32; 3]> = Vec::new();
            if ctl.cancel.load(Ordering::Relaxed) {
                return out;
            }
            let (v, _) = gather(bi, &val, &tid);
            let o = grid.block_coords(groups[bi] as usize) * B as i32;
            for z in 0..B {
                for y in 0..B {
                    for x in 0..B {
                        let v0 = v[(z * 9 + y) * 9 + x];
                        if !v0.is_finite() {
                            continue;
                        }
                        let p = o + IVec3::new(x as i32, y as i32, z as i32);
                        for axis in 0..3 {
                            let v1 = v[match axis {
                                0 => (z * 9 + y) * 9 + x + 1,
                                1 => (z * 9 + y + 1) * 9 + x,
                                _ => ((z + 1) * 9 + y) * 9 + x,
                            }];
                            if !v1.is_finite() || (v0 < 0.0) == (v1 < 0.0) {
                                continue;
                            }
                            let off: [IVec3; 4] = match axis {
                                0 => [IVec3::new(0, -1, -1), IVec3::new(0, 0, -1), IVec3::new(0, 0, 0), IVec3::new(0, -1, 0)],
                                1 => [IVec3::new(-1, 0, -1), IVec3::new(-1, 0, 0), IVec3::new(0, 0, 0), IVec3::new(0, 0, -1)],
                                _ => [IVec3::new(-1, -1, 0), IVec3::new(0, -1, 0), IVec3::new(0, 0, 0), IVec3::new(-1, 0, 0)],
                            };
                            let ids = off.map(|d| point_of(p + d));
                            let (Some(i0), Some(i1), Some(i2), Some(i3)) = (ids[0], ids[1], ids[2], ids[3]) else { continue };
                            let (q0, q1, q2, q3) = if v0 < 0.0 { (i0, i1, i2, i3) } else { (i0, i3, i2, i1) };
                            let (pa, pb, pc, pd) = (new_pos[q0 as usize], new_pos[q1 as usize], new_pos[q2 as usize], new_pos[q3 as usize]);
                            if (pa - pc).length_squared() <= (pb - pd).length_squared() {
                                out.push([q0, q1, q2]);
                                out.push([q0, q2, q3]);
                            } else {
                                out.push([q0, q1, q3]);
                                out.push([q1, q2, q3]);
                            }
                        }
                    }
                }
            }
            let n = done.fetch_add(1, Ordering::Relaxed) + 1;
            if n % 256 == 0 {
                (ctl.say)(0.82 + 0.1 * n as f32 / nb as f32);
            }
            out
        })
        .collect();
    ctl.check()?;
    lap("quads");
    let mut new_tris: Vec<[u32; 3]> = Vec::with_capacity(quads.iter().map(|q| q.len()).sum());
    for q in &quads {
        new_tris.extend_from_slice(q);
    }
    drop((quads, cells, val, tid, table));
    if new_tris.is_empty() {
        return fail("nothing is left of it at this voxel size");
    }
    let order = paged_order(&new_pos);
    let mut remap = vec![0u32; new_pos.len()];
    for (new, &old) in order.iter().enumerate() {
        remap[old as usize] = new as u32;
    }
    let pos_sorted: Vec<Vec3> = order.par_iter().map(|&o| new_pos[o as usize]).collect();
    let source_sorted: Vec<Carry> = order.par_iter().map(|&o| source[o as usize]).collect();
    let fillet_sorted: Vec<bool> = order.par_iter().map(|&o| fillet[o as usize]).collect();
    let tris_sorted = renumbered(new_tris, &remap);
    (ctl.say)(1.0);
    lap("done");
    Ok(Blended { mesh: Remeshed { pos: pos_sorted, tris: tris_sorted, source: source_sorted }, fillet: fillet_sorted })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use super::*;
    use crate::mesh::SculptMesh;

    #[test]
    fn the_smooth_minimum_is_the_minimum_until_the_two_come_within_the_width() {
        assert_eq!(smin(1.0, 3.0, 0.5), 1.0);
        assert_eq!(smin(1.0, 3.0, 0.0), 1.0);
        assert!((smin(1.0, 1.0, 1.0) - 0.75).abs() < 1e-6, "a quarter of the width under both");
        assert!(smin(1.0, 1.2, 1.0) < 1.0);
        // Smooth where it meets the minimum: no step at the width's edge.
        assert!((smin(1.0, 2.0 - 1e-4, 1.0) - 1.0).abs() < 1e-6);
    }

    fn two(shift: Vec3) -> (SculptMesh, SculptMesh) {
        let a = SculptMesh::icosphere(4, 1.0);
        let mut b = SculptMesh::icosphere(4, 1.0);
        let moved: Vec<Vec3> = b.pos.iter().map(|p| *p + shift).collect();
        b.set_positions(moved);
        (a, b)
    }

    fn run(op: Op, radius: f32, size: f32) -> Remeshed {
        let (a, b) = two(Vec3::new(1.2, 0.0, 0.0));
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        blend(&Model { pos: &a.pos, tris: &a.tris, adj: &a.adj }, &Model { pos: &b.pos, tris: &b.tris, adj: &b.adj }, op, radius, size, &Ctl { say: &say, cancel: &cancel }).expect("blends").mesh
    }

    fn closed(tris: &[[u32; 3]]) -> bool {
        let mut e: std::collections::HashMap<(u32, u32), u32> = std::collections::HashMap::new();
        for t in tris {
            for i in 0..3 {
                *e.entry((t[i], t[(i + 1) % 3])).or_default() += 1;
            }
        }
        e.iter().all(|(&(a, b), &n)| n == 1 && e.get(&(b, a)) == Some(&1))
    }

    #[test]
    fn a_blended_join_is_one_closed_surface_and_a_bigger_radius_fills_the_crease() {
        let sharp = run(Op::Join, 0.0, 0.05);
        let soft = run(Op::Join, 0.4, 0.05);
        assert!(closed(&sharp.tris) && closed(&soft.tris));
        let (vs, vf) = (signed_volume(&sharp.pos, &sharp.tris), signed_volume(&soft.pos, &soft.tris));
        // The fillet adds clay in the crease between the two balls, and takes none from them.
        assert!(vf > vs * 1.002, "{vf} against {vs}");
        // The two balls, joined: more than one ball, less than two.
        let ball = 4.0 / 3.0 * std::f64::consts::PI;
        assert!(vs > ball * 1.2 && vs < ball * 2.0, "{vs}");
    }

    #[test]
    fn a_blend_wider_than_eight_voxels_is_still_one_closed_surface_and_marks_its_fillet() {
        let (a, b) = two(Vec3::new(1.2, 0.0, 0.0));
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        let go = |op: Op, radius: f32| blend(&Model { pos: &a.pos, tris: &a.tris, adj: &a.adj }, &Model { pos: &b.pos, tris: &b.tris, adj: &b.adj }, op, radius, 0.05, &Ctl { say: &say, cancel: &cancel }).expect("blends");
        // 4, 16 and 24 voxels: each fills the crease more than the last.
        let vols: Vec<f64> = [0.2f32, 0.8, 1.2].iter().map(|&r| {
            let out = go(Op::Join, r);
            assert!(closed(&out.mesh.tris), "radius {r}");
            signed_volume(&out.mesh.pos, &out.mesh.tris)
        }).collect();
        assert!(vols[0] < vols[1] && vols[1] < vols[2], "{vols:?}");
        for op in [Op::Subtract, Op::Intersect] {
            assert!(closed(&go(op, 0.8).mesh.tris), "{op:?}");
        }
        // The fillet is the part about the crease between them (the two balls meet at x = 0.6): some of the points, and none far from it.
        let out = go(Op::Join, 0.3);
        let marked: Vec<usize> = (0..out.fillet.len()).filter(|&i| out.fillet[i]).collect();
        assert!(!marked.is_empty() && marked.len() * 2 < out.fillet.len(), "{} of {}", marked.len(), out.fillet.len());
        let far = marked.iter().map(|&i| (out.mesh.pos[i].x - 0.6).abs()).fold(0.0f32, f32::max);
        assert!(far < 0.5, "a marked point {far} from the crease");
        let seam = out.mesh.tris.iter().filter(|t| t.iter().all(|&v| out.fillet[v as usize])).count();
        assert!(seam > 100, "{seam} seam triangles");
    }

    #[test]
    fn subtract_and_intersect_blend_to_closed_surfaces_of_the_right_size() {
        let ball = 4.0 / 3.0 * std::f64::consts::PI;
        let sub = run(Op::Subtract, 0.2, 0.05);
        let int = run(Op::Intersect, 0.2, 0.05);
        assert!(closed(&sub.tris) && closed(&int.tris));
        let (vs, vi) = (signed_volume(&sub.pos, &sub.tris), signed_volume(&int.pos, &int.tris));
        assert!(vi > 0.05 * ball && vi < 0.5 * ball, "intersect {vi}");
        assert!(vs > 0.5 * ball && vs < ball, "subtract {vs}");
        assert!((vs + vi - ball).abs() < 0.12 * ball, "{vs} + {vi} against {ball}");
    }

    #[test]
    fn finer_models_and_every_core_blend_too() {
        // Two level 6 balls at a fine voxel: a block with only one model's triangles in it needs the other's sign from every core at once.
        let a = SculptMesh::icosphere(6, 1.0);
        let mut b = SculptMesh::icosphere(6, 1.0);
        b.set_positions(b.pos.iter().map(|p| *p + Vec3::new(1.1, 0.1, 0.0)).collect());
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        for op in Op::ALL {
            let out = blend(&Model { pos: &a.pos, tris: &a.tris, adj: &a.adj }, &Model { pos: &b.pos, tris: &b.tris, adj: &b.adj }, op, 0.15, 0.025, &Ctl { say: &say, cancel: &cancel }).expect("blends").mesh;
            assert!(closed(&out.tris), "{op:?}");
            assert!(out.tris.len() > 20_000);
        }
    }

    /// The scans touch themselves, so a blend of one against a copy of itself moved a little has sheets through one cell: still one closed,
    /// manifold surface (every edge once each way) at each voxel size, whichever way the two are put together.
    #[test]
    fn scans_blended_against_themselves_stay_closed_and_manifold() {
        use crate::starters::{Figure, build};
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        for f in [Figure::Head, Figure::Hand, Figure::Male, Figure::MaleStylised, Figure::FemaleStylised, Figure::Child] {
            let a = build(f);
            let (lo, hi) = a.pos.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(l, h), &p| (l.min(p), h.max(p)));
            let longest = (hi - lo).max_element();
            let mut b = build(f);
            b.set_positions(b.pos.iter().map(|p| *p + Vec3::new(0.13, 0.04, 0.07) * longest * 0.3).collect());
            // The stylised figures and the child cross themselves: they go finer, where the sign used to flip far from the surface.
            let crossing = matches!(f, Figure::MaleStylised | Figure::FemaleStylised | Figure::Child);
            for cells in [48.0, 83.0, 140.0, if crossing { 260.0 } else { 200.0 }] {
                for op in Op::ALL {
                    let out = blend(&Model { pos: &a.pos, tris: &a.tris, adj: &a.adj }, &Model { pos: &b.pos, tris: &b.tris, adj: &b.adj }, op, longest * 0.02, longest / cells, &Ctl { say: &say, cancel: &cancel }).expect("blends").mesh;
                    assert!(closed(&out.tris), "{} {op:?} at {cells} voxels along", f.name());
                }
            }
        }
    }

    /// `RUST_LOG=barro=debug cargo test --release blend_timing -- --ignored --nocapture`: the blend alone, with each stage's time.
    #[test]
    #[ignore]
    fn blend_timing() {
        let _ = env_logger::builder().is_test(true).try_init();
        for level in [7u32, 8] {
            let a = SculptMesh::icosphere(level, 1.0);
            let mut b = SculptMesh::icosphere(level, 1.0);
            b.set_positions(b.pos.iter().map(|p| *p + Vec3::new(1.0, 0.15, 0.1)).collect());
            let area = crate::remesh::area_estimate(&a.pos, &a.tris) * 2.0;
            let size = crate::remesh::size_for(area, a.tris.len().clamp(50_000, 1_000_000));
            for radius in [0.0f32, 0.5, 2.0, 8.0, 16.0, 32.0] {
                let radius = radius * size;
                let cancel = AtomicBool::new(false);
                let say = |_: f32| {};
                let t = std::time::Instant::now();
                let out = blend(&Model { pos: &a.pos, tris: &a.tris, adj: &a.adj }, &Model { pos: &b.pos, tris: &b.tris, adj: &b.adj }, Op::Subtract, radius, size, &Ctl { say: &say, cancel: &cancel }).expect("blends").mesh;
                println!("level {level} ({} tris each), voxel {size:.4}, radius {radius}: {:.0} ms, {} triangles", a.tris.len(), t.elapsed().as_secs_f32() * 1000.0, out.tris.len());
            }
        }
    }
}
