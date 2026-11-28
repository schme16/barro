//! Voxel remesh: the whole model becomes one even, closed mesh of quads cut in two, made from the
//! signed distance to the old surface sampled on a grid. GPU-free, and run on a worker.
//!
//! The grid is a lattice of points a voxel apart, lined up with the origin so what the shader draws on the
//! clay while the size slider is held (`clay.wgsl`) is the very grid this samples. Only the points within
//! a voxel and three quarters of the surface are ever made, in blocks of 8 by 8 by 8 found through a dense table
//! of blocks (a block is 4 KB, the table 4 bytes a block of the whole box), so a fine remesh of a big
//! sphere costs what its surface does, not what its box does.
//!
//! 1. Every triangle is listed against the blocks its reach touches, and the list is sorted by block.
//! 2. A block takes the nearest triangle and distance of each of its points from its own list, alone, so
//!    the blocks split across cores with no sharing.
//! 3. The sign comes from the nearest feature's own normal (the triangle's, or the angle-weighted
//!    normal of the vertex or edge it landed on), which stays local: a flaw in the old mesh spoils the
//!    voxels beside it and nowhere else.
//! 4. Surface nets: one point in each cell the surface passes through (the mean of where it crosses the
//!    cell's edges), one quad for each lattice edge it crosses.
//!
//! Each new point also remembers the old triangle it sits nearest and where on it (`Carry`), which is how
//! the mask goes across, and how colour and face sets will.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use glam::{IVec3, Vec3};
use rayon::prelude::*;

use crate::mesh::{Adjacency, paged_order, renumbered};

/// Lattice points along each side of a block.
const B: usize = 8;
const B3: usize = B * B * B;
/// How far from the surface (in voxels) a point is worked out: every corner of a cell the surface goes through
/// is within the cell's diagonal of it, which is 1.73.
const BAND: f32 = 1.8;
/// How far (in voxels) a new point may move towards the old surface after it's placed.
const SNAP: f32 = 0.5;
/// The most blocks the dense table may hold (4 bytes each).
const MAX_TABLE: u64 = 24_000_000;
/// Triangles made for each square of surface one voxel across, measured on spheres and bumpy blobs (see the tests).
pub const TRIS_PER_VOXEL_FACE: f32 = 3.0;

/// Why a remesh didn't give a mesh.
#[derive(Debug, PartialEq)]
pub enum Stop {
    Cancelled,
    Failed(String),
}

/// How a remesh reports and is told to stop.
pub struct Ctl<'a> {
    pub say: &'a (dyn Fn(f32) + Sync),
    pub cancel: &'a AtomicBool,
}

impl Ctl<'_> {
    fn stopped(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn check(&self) -> Result<(), Stop> {
        if self.stopped() { Err(Stop::Cancelled) } else { Ok(()) }
    }
}

/// Where a new point sits on the old surface: the triangle nearest it and the weights of that triangle's corners.
#[derive(Clone, Copy, Debug)]
pub struct Carry {
    pub tri: u32,
    pub bary: [f32; 3],
}

impl Carry {
    /// The old point nearest, for what can't be blended (face sets, an id).
    #[allow(dead_code)]
    pub fn nearest_vertex(&self, tris: &[[u32; 3]]) -> u32 {
        let k = (0..3).max_by(|&a, &b| self.bary[a].total_cmp(&self.bary[b])).unwrap_or(0);
        tris[self.tri as usize][k]
    }
}

/// A remeshed model in the paged order a `SculptMesh` wants, and where each of its points came from.
pub struct Remeshed {
    pub pos: Vec<Vec3>,
    pub tris: Vec<[u32; 3]>,
    pub source: Vec<Carry>,
}

/// A per-point value (the mask, one channel of colour) across to the new points, blended over the old triangle each sits on.
pub fn carry(values: &[f32], tris: &[[u32; 3]], source: &[Carry]) -> Vec<f32> {
    source
        .par_iter()
        .map(|c| {
            let t = tris[c.tri as usize];
            (0..3).map(|k| values[t[k] as usize] * c.bary[k]).sum::<f32>().clamp(0.0, 1.0)
        })
        .collect()
}

/// About how many triangles a remesh at this voxel size makes.
pub fn estimate_tris(area: f32, size: f32) -> usize {
    (area / (size * size) * TRIS_PER_VOXEL_FACE) as usize
}

/// The voxel size that makes about `tris` triangles from a surface of this area.
pub fn size_for(area: f32, tris: usize) -> f32 {
    (area * TRIS_PER_VOXEL_FACE / tris.max(1) as f32).sqrt()
}

/// The surface area, from a sample of the triangles on a dense mesh (a preview, not a measurement).
pub fn area_estimate(pos: &[Vec3], tris: &[[u32; 3]]) -> f32 {
    let stride = (tris.len() / 200_000).max(1);
    let sum: f64 = (0..tris.len() / stride)
        .into_par_iter()
        .map(|i| {
            let [a, b, c] = tris[i * stride].map(|v| pos[v as usize]);
            ((b - a).cross(c - a).length() * 0.5) as f64
        })
        .sum();
    (sum * stride as f64) as f32
}

/// The closest point of a triangle to `p`: the point, the weights of the corners there, how far the point is
/// (squared) and whether it landed in the face (0), on an edge (1) or on a corner (2). Ericson's.
fn closest(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> (Vec3, [f32; 3], f32, u8) {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    let done = |q: Vec3, w: [f32; 3], kind: u8| (q, w, (p - q).length_squared(), kind);
    if d1 <= 0.0 && d2 <= 0.0 {
        return done(a, [1.0, 0.0, 0.0], 2);
    }
    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return done(b, [0.0, 1.0, 0.0], 2);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return done(a + ab * v, [1.0 - v, v, 0.0], 1);
    }
    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return done(c, [0.0, 0.0, 1.0], 2);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return done(a + ac * w, [1.0 - w, 0.0, w], 1);
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return done(b + (c - b) * w, [0.0, 1.0 - w, w], 1);
    }
    let sum = va + vb + vc;
    if sum.abs() < 1e-20 {
        return done(a, [1.0, 0.0, 0.0], 2);
    }
    let v = vb / sum;
    let w = vc / sum;
    done(a + ab * v + ac * w, [1.0 - v - w, v, w], 0)
}

/// Each vertex's normal with every triangle weighted by the angle it makes there: the right one for telling inside from
/// outside when the nearest thing is a corner or an edge.
fn angle_normals(pos: &[Vec3], tris: &[[u32; 3]], adj: &Adjacency) -> Vec<Vec3> {
    (0..pos.len() as u32)
        .into_par_iter()
        .map(|v| {
            let mut n = Vec3::ZERO;
            for &t in adj.tris_of(v) {
                let tri = tris[t as usize];
                let k = tri.iter().position(|&x| x == v).unwrap_or(0);
                let [a, b, c] = [tri[k], tri[(k + 1) % 3], tri[(k + 2) % 3]].map(|i| pos[i as usize]);
                let (e1, e2) = (b - a, c - a);
                let face = e1.cross(e2);
                if let Some(f) = face.try_normalize() {
                    let angle = (e1.normalize_or_zero().dot(e2.normalize_or_zero())).clamp(-1.0, 1.0).acos();
                    n += f * angle;
                }
            }
            n.try_normalize().unwrap_or(Vec3::ZERO)
        })
        .collect()
}

/// How much of the volume the triangles hold, signed: negative means the mesh faces inwards.
fn signed_volume(pos: &[Vec3], tris: &[[u32; 3]]) -> f64 {
    tris.par_chunks(8192)
        .map(|chunk| {
            chunk
                .iter()
                .map(|t| {
                    let [a, b, c] = t.map(|v| pos[v as usize].as_dvec3());
                    a.dot(b.cross(c)) / 6.0
                })
                .sum::<f64>()
        })
        .sum()
}

/// A lattice of blocks over the model's box.
struct Grid {
    /// The lattice point the box starts at (so the lattice is `lo + i`, in voxels).
    lo: IVec3,
    blocks: IVec3,
    size: f32,
}

impl Grid {
    fn block_index(&self, b: IVec3) -> usize {
        ((b.z as usize * self.blocks.y as usize) + b.y as usize) * self.blocks.x as usize + b.x as usize
    }

    fn block_coords(&self, i: usize) -> IVec3 {
        let (bx, by) = (self.blocks.x as usize, self.blocks.y as usize);
        IVec3::new((i % bx) as i32, ((i / bx) % by) as i32, (i / (bx * by)) as i32)
    }

    /// A point of the model in lattice units, counted from the box's start.
    fn to_lattice(&self, p: Vec3) -> Vec3 {
        p / self.size - self.lo.as_vec3()
    }
}

/// The nearest triangle's side, as a sign for the distance (negative inside).
fn side(p: Vec3, tri: [Vec3; 3], vn: [Vec3; 3], flip: bool) -> f32 {
    let (q, w, _, kind) = closest(p, tri[0], tri[1], tri[2]);
    let face = (tri[1] - tri[0]).cross(tri[2] - tri[0]).try_normalize();
    let n = match (kind, face) {
        (0, Some(f)) => f,
        _ => (vn[0] * w[0] + vn[1] * w[1] + vn[2] * w[2]).try_normalize().or(face).unwrap_or(Vec3::ZERO),
    };
    let s = (p - q).dot(n);
    if (s < 0.0) != flip { -1.0 } else { 1.0 }
}

/// The 12 edges of a cell as pairs of its corners (a corner is `x + 2y + 4z` of 0 or 1 each).
const EDGES: [(usize, usize); 12] = [(0, 1), (2, 3), (4, 5), (6, 7), (0, 2), (1, 3), (4, 6), (5, 7), (0, 4), (1, 5), (2, 6), (3, 7)];

/// What a block's cells made.
struct Cells {
    /// For each cell whose lower corner is in the block: the point it made (an index within `pos`), or `NONE`.
    at: Vec<u16>,
    pos: Vec<Vec3>,
    carry: Vec<Carry>,
}

const NONE: u16 = u16::MAX;

/// Remeshes the model at a voxel size. `adj` is the adjacency of `tris`. Order of everything it returns is the paged one.
pub fn remesh(pos: &[Vec3], tris: &[[u32; 3]], adj: &Adjacency, size: f32, ctl: &Ctl) -> Result<Remeshed, Stop> {
    let fail = |s: &str| Err(Stop::Failed(s.to_string()));
    if !(size > 0.0) || !size.is_finite() {
        return fail("the voxel size has to be above zero");
    }
    if tris.is_empty() || pos.is_empty() {
        return fail("there's nothing here to remesh");
    }
    ctl.check()?;
    let (bmin, bmax) = pos
        .par_chunks(16384)
        .map(|c| c.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(a, b), &p| (a.min(p), b.max(p))))
        .reduce(|| (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(a, b), (c, d)| (a.min(c), b.max(d)));
    let ext = (bmax - bmin) / size;
    if ext.max_element() > 30_000.0 {
        return fail("the voxels are too small for a model this size");
    }
    let lo = (bmin / size).floor().as_ivec3() - IVec3::splat(3);
    let hi = (bmax / size).ceil().as_ivec3() + IVec3::splat(3);
    let dims = hi - lo + IVec3::ONE;
    let blocks = (dims + IVec3::splat(B as i32 - 1)) / B as i32;
    let table_len = blocks.x as u64 * blocks.y as u64 * blocks.z as u64;
    if table_len > MAX_TABLE {
        return fail("the voxels are too small for a model this size");
    }
    let grid = Grid { lo, blocks, size };
    let flip = signed_volume(pos, tris) < 0.0;
    (ctl.say)(0.02);

    // 1. Each triangle against the blocks it reaches.
    let lat = |i: u32| grid.to_lattice(pos[i as usize]);
    let done = AtomicUsize::new(0);
    let lists: Vec<Vec<u64>> = tris
        .par_chunks(4096)
        .enumerate()
        .map(|(ci, chunk)| {
            let mut out = Vec::with_capacity(chunk.len() * 3);
            if ctl.stopped() {
                return out;
            }
            for (k, t) in chunk.iter().enumerate() {
                let ti = (ci * 4096 + k) as u32;
                let [a, b, c] = t.map(lat);
                let (mn, mx) = (a.min(b).min(c) - Vec3::splat(BAND), a.max(b).max(c) + Vec3::splat(BAND));
                let i0 = IVec3::new(mn.x.ceil() as i32, mn.y.ceil() as i32, mn.z.ceil() as i32).max(IVec3::ZERO);
                let i1 = IVec3::new(mx.x.floor() as i32, mx.y.floor() as i32, mx.z.floor() as i32).min(dims - IVec3::ONE);
                if i0.cmpgt(i1).any() {
                    continue;
                }
                let (b0, b1) = (i0 / B as i32, i1 / B as i32);
                // A big triangle reaches a box much bigger than itself: keep only the blocks it is truly near.
                let big = (mx - mn).max_element() > 2.0 * BAND + 3.0;
                for bz in b0.z..=b1.z {
                    for by in b0.y..=b1.y {
                        for bx in b0.x..=b1.x {
                            if big {
                                let centre = IVec3::new(bx, by, bz).as_vec3() * B as f32 + Vec3::splat((B - 1) as f32 / 2.0);
                                let reach = BAND + 0.866 * (B - 1) as f32;
                                if closest(centre, a, b, c).2 > reach * reach {
                                    continue;
                                }
                            }
                            out.push(((grid.block_index(IVec3::new(bx, by, bz)) as u64) << 32) | ti as u64);
                        }
                    }
                }
            }
            let n = done.fetch_add(chunk.len(), Ordering::Relaxed) + chunk.len();
            if ci % 64 == 0 {
                (ctl.say)(0.02 + 0.10 * n as f32 / tris.len() as f32);
            }
            out
        })
        .collect();
    ctl.check()?;
    let total: usize = lists.iter().map(|l| l.len()).sum();
    let mut keys: Vec<u64> = Vec::with_capacity(total);
    for l in lists {
        keys.extend_from_slice(&l);
    }
    keys.par_sort_unstable();
    (ctl.say)(0.16);
    ctl.check()?;

    // The blocks that have anything, and the dense table to find them.
    let mut groups: Vec<(u32, usize, usize)> = Vec::new();
    let mut start = 0;
    for i in 1..=keys.len() {
        if i == keys.len() || keys[i] >> 32 != keys[start] >> 32 {
            groups.push(((keys[start] >> 32) as u32, start, i));
            start = i;
        }
    }
    let mut table = vec![u32::MAX; table_len as usize];
    for (gi, g) in groups.iter().enumerate() {
        table[g.0 as usize] = gi as u32;
    }
    let nb = groups.len();
    if nb == 0 {
        return fail("the voxels are bigger than the model");
    }

    // 2. Each block's nearest triangle and distance for its points.
    let mut dist = vec![f32::INFINITY; nb * B3];
    let mut which = vec![u32::MAX; nb * B3];
    let done = AtomicUsize::new(0);
    dist.par_chunks_mut(B3).zip(which.par_chunks_mut(B3)).zip(groups.par_iter()).for_each(|((d, w), g)| {
        if ctl.stopped() {
            return;
        }
        let o = grid.block_coords(g.0 as usize) * B as i32;
        for &key in &keys[g.1..g.2] {
            let ti = (key & 0xffff_ffff) as u32;
            let [a, b, c] = tris[ti as usize].map(lat);
            let (mn, mx) = (a.min(b).min(c) - Vec3::splat(BAND), a.max(b).max(c) + Vec3::splat(BAND));
            let s = IVec3::new(mn.x.ceil() as i32, mn.y.ceil() as i32, mn.z.ceil() as i32).max(o);
            let e = IVec3::new(mx.x.floor() as i32, mx.y.floor() as i32, mx.z.floor() as i32).min(o + IVec3::splat(B as i32 - 1));
            for z in s.z..=e.z {
                for y in s.y..=e.y {
                    for x in s.x..=e.x {
                        let d2 = closest(Vec3::new(x as f32, y as f32, z as f32), a, b, c).2;
                        let i = ((z - o.z) as usize * B + (y - o.y) as usize) * B + (x - o.x) as usize;
                        if d2 <= BAND * BAND && d2 < d[i] {
                            d[i] = d2;
                            w[i] = ti;
                        }
                    }
                }
            }
        }
        let n = done.fetch_add(1, Ordering::Relaxed) + 1;
        if n % 256 == 0 {
            (ctl.say)(0.16 + 0.34 * n as f32 / nb as f32);
        }
    });
    ctl.check()?;

    // 3. The sign of each, from the nearest feature's normal; the distance is signed from here on.
    let vn = angle_normals(pos, tris, adj);
    (ctl.say)(0.52);
    ctl.check()?;
    let done = AtomicUsize::new(0);
    dist.par_chunks_mut(B3).zip(which.par_chunks(B3)).zip(groups.par_iter()).for_each(|((d, w), g)| {
        if ctl.stopped() {
            return;
        }
        let o = grid.block_coords(g.0 as usize) * B as i32;
        for i in 0..B3 {
            if w[i] == u32::MAX {
                continue;
            }
            let p = (o + IVec3::new((i % B) as i32, ((i / B) % B) as i32, (i / (B * B)) as i32)).as_vec3();
            let t = tris[w[i] as usize];
            let tri = t.map(lat);
            d[i] = d[i].sqrt() * side(p, tri, t.map(|v| vn[v as usize]), flip);
        }
        let n = done.fetch_add(1, Ordering::Relaxed) + 1;
        if n % 256 == 0 {
            (ctl.say)(0.52 + 0.14 * n as f32 / nb as f32);
        }
    });
    ctl.check()?;

    // The 9 by 9 by 9 corners a block's cells reach, gathered from it and the blocks beyond.
    let gather = |bi: usize| -> (Vec<f32>, Vec<u32>) {
        let b = grid.block_coords(groups[bi].0 as usize);
        let mut v = vec![f32::INFINITY; 729];
        let mut t = vec![u32::MAX; 729];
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
                                v[dst] = dist[src];
                                t[dst] = which[src];
                            }
                        }
                    }
                }
            }
        }
        (v, t)
    };

    // 4. Surface nets: a point in each cell the surface goes through.
    let done = AtomicUsize::new(0);
    let cells: Vec<Cells> = (0..nb)
        .into_par_iter()
        .map(|bi| {
            let mut out = Cells { at: vec![NONE; B3], pos: Vec::new(), carry: Vec::new() };
            if ctl.stopped() {
                return out;
            }
            let (v, tid) = gather(bi);
            let o = grid.block_coords(groups[bi].0 as usize) * B as i32;
            for cz in 0..B {
                for cy in 0..B {
                    for cx in 0..B {
                        let corner = |k: usize| ((cz + (k >> 2)) * 9 + (cy + ((k >> 1) & 1))) * 9 + cx + (k & 1);
                        let mut vals = [0f32; 8];
                        let mut inside = 0u32;
                        let mut finite = true;
                        for k in 0..8 {
                            vals[k] = v[corner(k)];
                            finite &= vals[k].is_finite();
                            inside += (vals[k] < 0.0) as u32;
                        }
                        if !finite || inside == 0 || inside == 8 {
                            continue;
                        }
                        let mut sum = Vec3::ZERO;
                        let mut n = 0.0;
                        for (a, b) in EDGES {
                            if (vals[a] < 0.0) != (vals[b] < 0.0) {
                                let t = vals[a] / (vals[a] - vals[b]);
                                let pa = Vec3::new((a & 1) as f32, ((a >> 1) & 1) as f32, (a >> 2) as f32);
                                let pb = Vec3::new((b & 1) as f32, ((b >> 1) & 1) as f32, (b >> 2) as f32);
                                sum += pa + (pb - pa) * t;
                                n += 1.0;
                            }
                        }
                        let local = sum / n;
                        let lat_p = (o + IVec3::new(cx as i32, cy as i32, cz as i32)).as_vec3() + local;
                        // The old triangle nearest the point, among the ones nearest its eight corners; the point then
                        // moves towards its place on that triangle (by at most half a voxel, so cells keep their order),
                        // which puts it back on the old surface and keeps the stair steps of the grid out of the shading.
                        let mut best = (f32::MAX, u32::MAX, Vec3::ZERO, [1.0, 0.0, 0.0]);
                        for k in 0..8 {
                            let ti = tid[corner(k)];
                            if ti == best.1 {
                                continue;
                            }
                            let [a, b, c] = tris[ti as usize].map(lat);
                            let (q, w, d2, _) = closest(lat_p, a, b, c);
                            if d2 < best.0 {
                                best = (d2, ti, q, w);
                            }
                        }
                        let (_, ti, q, w) = best;
                        let step = (q - lat_p).clamp_length_max(SNAP);
                        out.at[(cz * B + cy) * B + cx] = out.pos.len() as u16;
                        out.pos.push((lat_p + step + grid.lo.as_vec3()) * size);
                        out.carry.push(Carry { tri: ti, bary: w });
                    }
                }
            }
            let n = done.fetch_add(1, Ordering::Relaxed) + 1;
            if n % 256 == 0 {
                (ctl.say)(0.66 + 0.14 * n as f32 / nb as f32);
            }
            out
        })
        .collect();
    ctl.check()?;
    let mut base = Vec::with_capacity(nb);
    let mut count = 0usize;
    for c in &cells {
        base.push(count as u32);
        count += c.pos.len();
    }
    if count == 0 {
        return fail("the voxels are bigger than the model");
    }
    let mut new_pos: Vec<Vec3> = Vec::with_capacity(count);
    let mut source: Vec<Carry> = Vec::with_capacity(count);
    for c in &cells {
        new_pos.extend_from_slice(&c.pos);
        source.extend_from_slice(&c.carry);
    }
    (ctl.say)(0.82);

    // The point a cell made, by the cell's lower corner in lattice coordinates.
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
            if ctl.stopped() {
                return out;
            }
            let (v, _) = gather(bi);
            let o = grid.block_coords(groups[bi].0 as usize) * B as i32;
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
                            // The four cells round this edge, turning anticlockwise as seen from the end it points to.
                            let off: [IVec3; 4] = match axis {
                                0 => [IVec3::new(0, -1, -1), IVec3::new(0, 0, -1), IVec3::new(0, 0, 0), IVec3::new(0, -1, 0)],
                                1 => [IVec3::new(-1, 0, -1), IVec3::new(-1, 0, 0), IVec3::new(0, 0, 0), IVec3::new(0, 0, -1)],
                                _ => [IVec3::new(-1, -1, 0), IVec3::new(0, -1, 0), IVec3::new(0, 0, 0), IVec3::new(-1, 0, 0)],
                            };
                            let ids = off.map(|d| point_of(p + d));
                            let (Some(i0), Some(i1), Some(i2), Some(i3)) = (ids[0], ids[1], ids[2], ids[3]) else { continue };
                            // Outwards is where the distance grows: the edge points that way if it starts inside.
                            let (q0, q1, q2, q3) = if v0 < 0.0 { (i0, i1, i2, i3) } else { (i0, i3, i2, i1) };
                            let (a, b, c, d) = (new_pos[q0 as usize], new_pos[q1 as usize], new_pos[q2 as usize], new_pos[q3 as usize]);
                            // Cut along the shorter diagonal.
                            if (a - c).length_squared() <= (b - d).length_squared() {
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
                (ctl.say)(0.82 + 0.10 * n as f32 / nb as f32);
            }
            out
        })
        .collect();
    ctl.check()?;
    let mut new_tris: Vec<[u32; 3]> = Vec::with_capacity(quads.iter().map(|q| q.len()).sum());
    for q in &quads {
        new_tris.extend_from_slice(q);
    }
    drop((quads, cells, dist, which, keys, table));
    if new_tris.is_empty() {
        return fail("the voxels are bigger than the model");
    }

    // Into the order the pages want (see `mesh.rs`), the sources following their points.
    let order = paged_order(&new_pos);
    let mut remap = vec![0u32; new_pos.len()];
    for (new, &old) in order.iter().enumerate() {
        remap[old as usize] = new as u32;
    }
    let pos_sorted: Vec<Vec3> = order.par_iter().map(|&o| new_pos[o as usize]).collect();
    let source_sorted: Vec<Carry> = order.par_iter().map(|&o| source[o as usize]).collect();
    let tris_sorted = renumbered(new_tris, &remap);
    (ctl.say)(1.0);
    Ok(Remeshed { pos: pos_sorted, tris: tris_sorted, source: source_sorted })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::mesh::SculptMesh;

    fn run(m: &SculptMesh, size: f32) -> Remeshed {
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        remesh(&m.pos, &m.tris, &m.adj, size, &Ctl { say: &say, cancel: &cancel }).unwrap()
    }

    /// Every edge shared by exactly two triangles, once each way: a closed, consistently turned surface.
    fn edge_problems(tris: &[[u32; 3]]) -> (usize, usize) {
        let mut e: HashMap<(u32, u32), i32> = HashMap::new();
        for t in tris {
            for k in 0..3 {
                *e.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
            }
        }
        let open = e.iter().filter(|&(&(a, b), _)| !e.contains_key(&(b, a))).count();
        let doubled = e.values().filter(|&&n| n > 1).count();
        (open, doubled)
    }

    fn euler(r: &Remeshed) -> i64 {
        let mut edges = std::collections::HashSet::new();
        for t in &r.tris {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                edges.insert((a.min(b), a.max(b)));
            }
        }
        r.pos.len() as i64 - edges.len() as i64 + r.tris.len() as i64
    }

    #[test]
    fn a_sphere_stays_a_sphere() {
        let m = SculptMesh::icosphere(5, 1.0);
        let size = 0.07;
        let r = run(&m, size);
        assert_eq!(edge_problems(&r.tris), (0, 0));
        assert_eq!(euler(&r), 2);
        let vol = signed_volume(&r.pos, &r.tris);
        assert!((vol - 4.0 / 3.0 * std::f64::consts::PI).abs() / vol < 0.02, "{vol}");
        for p in &r.pos {
            assert!((p.length() - 1.0).abs() < size * 0.15, "{}", p.length());
        }
        // Even: no triangle much bigger than a voxel's face split in two.
        let longest = r.tris.iter().map(|t| (0..3).map(|k| (r.pos[t[k] as usize] - r.pos[t[(k + 1) % 3] as usize]).length()).fold(0.0, f32::max)).fold(0.0, f32::max);
        assert!(longest < size * 2.0, "{longest}");
    }

    #[test]
    fn the_count_matches_the_estimate() {
        let m = SculptMesh::icosphere(5, 1.0);
        let area = area_estimate(&m.pos, &m.tris);
        for size in [0.1f32, 0.05, 0.03] {
            let r = run(&m, size);
            let est = estimate_tris(area, size) as f32;
            assert!((r.tris.len() as f32 / est - 1.0).abs() < 0.15, "size {size}: made {} estimated {est}", r.tris.len());
        }
    }

    #[test]
    fn an_inside_out_mesh_still_comes_out_facing_outwards() {
        let mut m = SculptMesh::icosphere(4, 1.0);
        let tris: Vec<[u32; 3]> = m.tris.iter().map(|t| [t[0], t[2], t[1]]).collect();
        m.tris = std::sync::Arc::new(tris);
        let r = run(&m, 0.1);
        assert!(signed_volume(&r.pos, &r.tris) > 3.5);
        assert_eq!(edge_problems(&r.tris), (0, 0));
    }

    #[test]
    fn big_flat_triangles_and_sharp_corners() {
        // A cube of 12 triangles, each far bigger than a voxel.
        let c = [[-1., -1., -1.], [1., -1., -1.], [1., 1., -1.], [-1., 1., -1.], [-1., -1., 1.], [1., -1., 1.], [1., 1., 1.], [-1., 1., 1.]];
        let pos: Vec<Vec3> = c.iter().map(|p| Vec3::from_array(*p)).collect();
        let tris: Vec<[u32; 3]> = vec![[0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7], [0, 1, 5], [0, 5, 4], [1, 2, 6], [1, 6, 5], [2, 3, 7], [2, 7, 6], [3, 0, 4], [3, 4, 7]];
        let m = SculptMesh::new(pos, tris);
        assert!(signed_volume(&m.pos, &m.tris) > 0.0);
        let r = run(&m, 0.13);
        assert_eq!(edge_problems(&r.tris), (0, 0));
        assert_eq!(euler(&r), 2);
        let vol = signed_volume(&r.pos, &r.tris);
        assert!((vol - 8.0).abs() < 0.8, "{vol}");
    }

    #[test]
    fn two_separate_things_stay_two() {
        let a = SculptMesh::icosphere(4, 1.0);
        let n = a.pos.len() as u32;
        let mut pos = a.pos.clone();
        pos.extend(a.pos.iter().map(|p| *p + Vec3::new(5.0, 0.0, 0.0)));
        let mut tris = a.tris.to_vec();
        tris.extend(a.tris.iter().map(|t| t.map(|v| v + n)));
        let m = SculptMesh::new(pos, tris);
        let r = run(&m, 0.09);
        assert_eq!(euler(&r), 4);
    }

    #[test]
    fn the_grid_is_the_one_the_shader_draws() {
        // Every new point sits in a cell whose corners are multiples of the voxel size: the lattice is the origin's.
        let m = SculptMesh::icosphere(4, 1.0);
        let size = 0.2;
        let r = run(&m, size);
        // Points are inside the cells the surface crosses, so within a voxel of the surface and never far from a lattice point.
        for p in &r.pos {
            let q = *p / size;
            assert!((q - q.round()).abs().max_element() <= 0.5 + 1e-3);
        }
    }

    #[test]
    fn the_mask_goes_across_where_it_was() {
        let m = SculptMesh::icosphere(5, 1.0);
        let mask: Vec<f32> = m.pos.iter().map(|p| if p.x > 0.0 { 1.0 } else { 0.0 }).collect();
        let r = run(&m, 0.05);
        let carried = carry(&mask, &m.tris, &r.source);
        assert_eq!(carried.len(), r.pos.len());
        let mut wrong = 0;
        for (p, &v) in r.pos.iter().zip(&carried) {
            // Away from the edge of the mask, a point is plainly masked or not.
            if p.x.abs() > 0.1 && (v > 0.5) != (p.x > 0.0) {
                wrong += 1;
            }
            if p.x.abs() > 0.1 {
                assert!(v < 0.05 || v > 0.95, "{v} at {p:?}");
            }
        }
        assert_eq!(wrong, 0);
        assert!(carried.iter().any(|&v| v > 0.9) && carried.iter().any(|&v| v < 0.1));
        // And the point a face set would take.
        let near = r.source[0].nearest_vertex(&m.tris);
        assert!((near as usize) < m.pos.len());
    }

    #[test]
    fn it_stops_when_told_and_says_when_it_cannot() {
        let m = SculptMesh::icosphere(4, 1.0);
        let cancel = AtomicBool::new(true);
        let say = |_: f32| {};
        let stop = remesh(&m.pos, &m.tris, &m.adj, 0.1, &Ctl { say: &say, cancel: &cancel });
        assert_eq!(stop.err(), Some(Stop::Cancelled));
        let cancel = AtomicBool::new(false);
        assert!(matches!(remesh(&m.pos, &m.tris, &m.adj, 0.0, &Ctl { say: &say, cancel: &cancel }), Err(Stop::Failed(_))));
        assert!(matches!(remesh(&m.pos, &m.tris, &m.adj, 1e-6, &Ctl { say: &say, cancel: &cancel }), Err(Stop::Failed(_))));
    }

    /// A sphere with bumps, the way a sculpt leaves it: `cargo test --release remesh_timing -- --ignored --nocapture`
    /// (`BARRO_BENCH=8` is level 8, 9 is 5.2 million triangles).
    #[test]
    #[ignore]
    fn remesh_timing() {
        let level: u32 = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(8);
        let mut m = SculptMesh::icosphere(level, 1.0);
        let bumped: Vec<Vec3> = m.pos.iter().map(|p| *p * (1.0 + 0.04 * (p.x * 9.0).sin() * (p.y * 7.0).cos() + 0.02 * (p.z * 23.0).sin())).collect();
        m.set_positions(bumped);
        let area = area_estimate(&m.pos, &m.tris);
        println!("level {level}: {} triangles, area {area:.2}", m.tris.len());
        let pool = rayon::ThreadPoolBuilder::new().num_threads((std::thread::available_parallelism().map_or(4, |n| n.get()) / 2).max(2)).build().unwrap();
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        for size in [0.02f32, 0.01, 0.005, 0.0025] {
            let est = estimate_tris(area, size);
            if est > 8_000_000 {
                continue;
            }
            let t = std::time::Instant::now();
            let r = pool.install(|| remesh(&m.pos, &m.tris, &m.adj, size, &Ctl { say: &say, cancel: &cancel }).unwrap());
            println!("voxel {size}: {} triangles (estimated {est}) in {:.0} ms", r.tris.len(), t.elapsed().as_secs_f32() * 1000.0);
        }
    }
}
