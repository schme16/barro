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
//!    voxels beside it and nowhere else. A mesh with holes in it (an import that isn't watertight) gets its
//!    sign from the winding number instead (`winding.rs`), which fades through a hole and so gives no
//!    seam there, and the field reaches further from the surface on such a mesh so a hole up to about seven voxels across closes; a wider one stays open.
//! 4. Surface nets: one point in each cell the surface passes through (the mean of where it crosses the
//!    cell's edges), one quad for each lattice edge it crosses. One point per cell only draws a manifold where no cell has two
//!    sheets through it, and a scan that touches itself (toes, lips, lids) has some, so the field is first made right where it is not
//!    (`repair_field`): at a cell with two sheets one corner is turned inside so they join, and where the nearest-normal sign flips between
//!    two neighbours far from any surface (a scan that crosses itself) the corners the field never reached are filled in so the quads there have their cells.
//!    Left alone that mean rounds every edge and corner off to about a voxel (a cube's corner comes out up to 0.9 voxel in). With
//!    `sharp` set each point is instead the one nearest all the planes of the old surface at the cell (a plane is the old triangles that reach
//!    the cell's box, the ones facing alike counted as one, `cell_bins`, `cell_planes`, `qef_point`): the least
//!    squares point of dual contouring, solved by an eigen decomposition that drops any direction with under a tenth of the biggest
//!    eigenvalue, so a flat or gently bent patch has one direction of planes and keeps the mean while a crease (two directions) or a
//!    corner (three) is found. It may go up to half a voxel outside the cell (a crease that runs just beside a cell is the point of that
//!    cell, or the next one's is a face's and the triangle between them cuts across the crease; quads join cells, not places, so the
//!    mesh stays closed and manifold), and a cell that is the cap of a hole (no old triangle within a voxel and a half) keeps the mean.
//!    Two closed objects merged into one mesh without a boolean each carry their skin on inside the other, and that skin is no part of the
//!    union's surface, so before step 1 the skin that lies inside another shell (`bury`: the winding number just off its outer side) is left out
//!    of the lists, and a triangle that crosses the crease is not snapped to a place on it that is buried. A mesh with one shell never builds the tree.
//!    Rounded, a crease (the two balls' seam) came out a sawtooth: no point sits on it, the points beside it snap to one side or the other, and the
//!    triangles bridging it stand off the clay unevenly (0.1 of a voxel by the root mean square, 0.3 at worst, and up to a voxel and a half along the
//!    surface). Any cell whose corners' distances change slope across it (`bends`: about 15 degrees of bend) marks its block, and the blocks round those
//!    are made again with the fit above (`make_cells` with `fit`), which notes each crease it finds (`Crease`: where it is, which way it runs, how far
//!    its two planes bend, a valley or an edge; the planes' second eigenvalue a tenth to three tenths of the first, 40 to 60 degrees, ramps the fillet in).
//!    The crease's own cells keep their mean, snapped to the old surface like any other: put on the crease, as they once were (held 0.4 of a voxel off it
//!    along the bisector), the cells either side of it landed on the one line in pairs, which made the fillet no wider than the gap between two points (a
//!    hard line in the shading, with a row of slivers along it, 140 thin triangles beside the balls' seam at 0.04) and the rows beside it at lattice-dependent
//!    distances from it (spikes and flat facets a voxel long, folded edges). Instead, once the quads' points are known (before the quads are made), the
//!    points within `RELAX_REACH` of a crease are moved over their own plane towards the middle of their neighbours (`RELAX_ROUNDS` times, and put back on the
//!    plane, so the rows beside the crease are spaced evenly across it and along it), and then carried onto a circle of `CREASE_RADIUS` (one voxel) tangent to
//!    both planes (`fillet_profile`): a point at a distance `d` from the crease goes to the arc by how far along it that distance is, the arc's whole length
//!    to the middle of it at the crease, so the fillet is the same circle all the way round (0.4 of a voxel deep for a right angle, less for a bend of less)
//!    and meets the clay without a kink wherever the lattice put the rows. A point that would turn a triangle over by it goes back to where the cell put it.
//!    A corner (three directions in a cell) is one cell's and not a row's, so it is held 0.4 of a voxel in along the bisector as before (a cube's corners come
//!    out 0.4 of a voxel in, even, where the mean left them up to 0.9; its edges, now the mean's points carried onto the arc, 0.4 to 0.7). A smooth surface
//!    has no such cell and costs what it did.
//!
//!    Where two shells meet (a crease whose cell has old triangles of more than one shell: `Crease::seam`) a fillet a voxel wide is still only a row or two of
//!    points across, so it follows the lattice, a bump about every voxel along the seam (the surface's normal strays 2.4 degrees from its running mean there).
//!    Once the quads are made, the points within three voxels of such a crease are smoothed over the triangles' edges, twelve rounds, weighted by a smooth step
//!    of the distance to the crease (`blend_seam`): the fillet is about three voxels wide, the normal strays 1.0 degree, and the corner is cut 0.8 of a voxel
//!    deep at the seam of two balls (0.43 before). A sculpted valley, a cube's edge or a mesh of one shell has no such crease and is as it was.
//!
//!    The points of a sharp crease (a fit with two directions or three) lie on one line, so a quad round a lattice edge the crease crosses has
//!    four points on it and no area, and which way its halves face is the noise in the last digits; the card draws a half facing away as a grey back
//!    face. Each such point is moved `CREASE_SPREAD` (0.02) of the way to its cell's middle at the last, at most 0.017 of a voxel off the crease, which
//!    makes the four a parallelogram the way the lattice has them.
//!
//!    Each quad is cut in two along its shorter diagonal, unless that leaves a half a sliver or folds the quad (`cut_through`), which a quad with three or
//!    four points along a crease has all the time with `sharp` set: then the other, or the cut that keeps both halves facing the way the old surface did.
//!
//! Each new point also remembers the old triangle it sits nearest and where on it (`Carry`), which is how
//! the mask goes across, and how colour and face sets will.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use glam::{IVec3, Vec3};
use rayon::prelude::*;

use crate::mesh::{Adjacency, paged_order, renumbered};
use crate::winding::Winding;

/// Lattice points along each side of a block.
pub(crate) const B: usize = 8;
pub(crate) const B3: usize = B * B * B;
/// How far from the surface (in voxels) a point is worked out: every corner of a cell the surface goes through
/// is within the cell's diagonal of it, which is 1.73.
pub(crate) const BAND: f32 = 1.8;
/// The same for a mesh with holes, where the field has to reach across them to close them: a cell the hole's cap passes
/// through has all its corners within this of the rim, so a hole closes up to about seven voxels across.
const BAND_OPEN: f32 = 4.0;
/// How far (in voxels) a new point may move towards the old surface after it's placed.
pub(crate) const SNAP: f32 = 0.5;
/// Sharp points: an eigenvalue of the planes' quadric under this fraction of the biggest is dropped (dual contouring's 0.1), so a
/// surface bent by less than about 40 degrees across a cell keeps its mean and only a real crease or corner moves the point.
const SHARP_CUT: f32 = 0.1;
/// Sharp points: the most planes (one for each direction the old surface faces in a cell) a cell's point is fitted to.
const SHARP_PLANES: usize = 8;
/// Sharp points: two triangles whose normals are within this cosine (15 degrees) of each other are one plane in a cell's fit.
const SHARP_SAME: f32 = 0.966;
/// Sharp points: how far (in voxels) outside its cell a point may go. Half a voxel: a crease that runs beside a cell, not through it, is up to
/// that far from the cell's box, and a point held inside the box (as it was, at none) is a face's, so the triangle to the next cell's crease
/// point cuts a dent across the edge (0.3 to 0.45 of a voxel on a cube turned off the lattice; at a quarter voxel still 0.05 to 0.2). The
/// quads join cells, not places, so the mesh is as closed and manifold as ever.
const SHARP_REACH: f32 = 0.5;
/// Rounded points: a cell whose corners' distances change slope across it by more than this (a component of the field's unit gradient, so about
/// 15 degrees of bend) is looked at for a crease; a sphere of 5 voxels' radius is under it and a gentle fold of the surface passes.
const CREASE_SLOPE: f32 = 0.25;
/// Rounded points: the radius (in voxels) of the fillet a crease is rounded to. A circle of one voxel's radius in the corner of two planes a right angle
/// apart is 0.41 of a voxel deep at the crease (`R * (1 / cos(a / 2) - 1)` for a bend of `a`), and in two
/// planes bent less it is shallower and starts nearer (`R * tan(a / 2)` from the crease), so it is the same circle all the way round a crease whose bend
/// changes and the surface beside it meets it without a kink (`fillet_profile`). Two voxels is smoother but takes the surface 0.8 of a voxel off at a
/// right angle and folds a few strips of the balls' seam (11 folded edges at 0.04, against none).
const CREASE_RADIUS: f32 = 1.0;
/// Rounded points: how far (in voxels) from a crease a point is moved over its plane to even out the rows beside it, in `RELAX_ROUNDS` rounds each
/// going `RELAX_STEP` of the way to the middle of its neighbours. More rounds trade the strips along the seam (fewer folded edges, a little more sawtooth)
/// for thin triangles; none leaves 12 folded edges at 0.04.
const RELAX_REACH: f32 = 2.5;
const RELAX_ROUNDS: usize = 3;
const RELAX_STEP: f32 = 0.5;
/// Points on a crease: the share of the way to the middle of their cell they are moved at the last (see where `make_cells` places a point), 0.017
/// of a voxel off the crease at most, which gives a quad round a lattice edge the crease crosses some area, facing the right way. 0.03 and over
/// leaves the cube's edges (0.01 of a voxel off on average, which `sharp_keeps_the_edges_of_turned_shapes_straight` holds under); 0.06 leaves no
/// face turned away at all, and 0.05 of a voxel is the most the balls' crease may be off.
const CREASE_SPREAD: f32 = 0.02;
/// The most blocks the dense table may hold (4 bytes each).
pub(crate) const MAX_TABLE: u64 = 24_000_000;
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

    pub(crate) fn check(&self) -> Result<(), Stop> {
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
    #[allow(dead_code)] // face sets arrive with `carry_nearest`, which is built and tested ahead of them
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

/// The mask across to the new points, blended over the old triangle each sits on and kept between 0 and 1.
pub fn carry(values: &[f32], tris: &[[u32; 3]], source: &[Carry]) -> Vec<f32> {
    let mut out = carry_blend(values, 1, tris, source);
    out.par_iter_mut().for_each(|v| *v = v.clamp(0.0, 1.0));
    out
}

/// Any per-point layer of numbers that blends (colour is `stride` 3 or 4, a mask or a weight 1) across to the new points: each
/// takes the old triangle's three corners weighted by where it sits. Not clamped, so the caller keeps it to whatever range it has.
pub fn carry_blend(values: &[f32], stride: usize, tris: &[[u32; 3]], source: &[Carry]) -> Vec<f32> {
    assert!(stride > 0 && values.len() % stride == 0, "a layer of {} numbers doesn't split into points of {stride}", values.len());
    let mut out = vec![0.0f32; source.len() * stride];
    out.par_chunks_mut(stride).zip(source.par_iter()).for_each(|(o, c)| {
        let t = tris[c.tri as usize];
        for (j, o) in o.iter_mut().enumerate() {
            *o = (0..3).map(|k| values[t[k] as usize * stride + j] * c.bary[k]).sum::<f32>();
        }
    });
    out
}

/// Any per-point layer that can't blend (face sets, an id, a flag) across to the new points: each takes the value of the old
/// point nearest where it sits, so an id is never made up from two.
#[allow(dead_code)] // no face-set layer to carry yet; built and tested ahead of it
pub fn carry_nearest<T: Copy + Send + Sync>(values: &[T], tris: &[[u32; 3]], source: &[Carry]) -> Vec<T> {
    source.par_iter().map(|c| values[c.nearest_vertex(tris) as usize]).collect()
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
pub(crate) fn closest(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> (Vec3, [f32; 3], f32, u8) {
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
pub(crate) fn angle_normals(pos: &[Vec3], tris: &[[u32; 3]], adj: &Adjacency) -> Vec<Vec3> {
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
pub(crate) fn signed_volume(pos: &[Vec3], tris: &[[u32; 3]]) -> f64 {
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
pub(crate) struct Grid {
    /// The lattice point the box starts at (so the lattice is `lo + i`, in voxels).
    pub(crate) lo: IVec3,
    pub(crate) blocks: IVec3,
    pub(crate) size: f32,
}

impl Grid {
    pub(crate) fn block_index(&self, b: IVec3) -> usize {
        ((b.z as usize * self.blocks.y as usize) + b.y as usize) * self.blocks.x as usize + b.x as usize
    }

    pub(crate) fn block_coords(&self, i: usize) -> IVec3 {
        let (bx, by) = (self.blocks.x as usize, self.blocks.y as usize);
        IVec3::new((i % bx) as i32, ((i / bx) % by) as i32, (i / (bx * by)) as i32)
    }

    /// A point of the model in lattice units, counted from the box's start.
    pub(crate) fn to_lattice(&self, p: Vec3) -> Vec3 {
        p / self.size - self.lo.as_vec3()
    }
}

/// The nearest triangle's side, as a sign for the distance (negative inside).
pub(crate) fn side(p: Vec3, tri: [Vec3; 3], vn: [Vec3; 3], flip: bool) -> f32 {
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
pub(crate) const EDGES: [(usize, usize); 12] = [(0, 1), (2, 3), (4, 5), (6, 7), (0, 2), (1, 3), (4, 6), (5, 7), (0, 4), (1, 5), (2, 6), (3, 7)];

/// Which of a cell's 256 ways of corners inside and outside (bit `k` set: corner `k` is inside) the surface can't be drawn through as one
/// sheet: a face with its corners alternating in and out, or two opposite corners of the cell alone on their side. Two sheets of surface
/// touch there, and one point for the cell pinches them into a doubled edge or a pinched point.
pub(crate) fn critical(cfg: usize) -> bool {
    static TABLE: std::sync::OnceLock<[bool; 256]> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = [false; 256];
        for cfg in 0..256usize {
            let inside = |k: usize| cfg >> k & 1 == 1;
            for k in 0..4 {
                let m = (1usize << k) | (1 << (7 - k));
                t[cfg] |= cfg == m || cfg == (!m & 0xff);
            }
            for axis in 0..3 {
                for side in 0..2 {
                    let f: Vec<usize> = (0..8).filter(|&k| (k >> axis & 1) == side).collect();
                    t[cfg] |= inside(f[0]) == inside(f[3]) && inside(f[1]) == inside(f[2]) && inside(f[0]) != inside(f[1]);
                }
            }
        }
        t
    })[cfg]
}

/// A point this far (in voxels) from every triangle is clear of the surface: a step of one voxel along an axis can't cross it from
/// there unless the other end is within half a voxel of it, so two points both this far apart from the surface, a step apart, are on the same side.
const CLEAR: f32 = 0.51;

/// The winding number has to be this far from a half (the line between inside and outside) to overrule the sign the nearest triangle gives a point
/// that is next to the surface: right at a lone sheet the number is a half, give or take the tree's error, and says nothing there.
const SURE: f32 = 0.2;

/// The lattice point `i` of block `gi` steps one along `axis` (0, 1 or 2): its index in a field laid out block by block, or `None` past the box
/// or into a block the field has none of. `block_ids` is each block's number in the grid, in the field's order, and `table` the reverse.
fn step(gi: usize, i: usize, axis: usize, block_ids: &[u32], table: &[u32], grid: &Grid) -> Option<usize> {
    let stride = [1, B, B * B][axis];
    let c = [i % B, (i / B) % B, i / (B * B)][axis];
    if c + 1 < B {
        return Some(gi * B3 + i + stride);
    }
    let mut b = grid.block_coords(block_ids[gi] as usize);
    b[axis] += 1;
    if b[axis] >= grid.blocks[axis] {
        return None;
    }
    let n = table[grid.block_index(b)];
    (n != u32::MAX).then(|| n as usize * B3 + i + stride - B * stride)
}

/// Whether the signed field has a step of one voxel, between two points both clear of the surface, that goes from inside to outside: the
/// nearest triangle's side can't say that (it is the nearest-normal sign of a scan that crosses itself, flipping between neighbours where two
/// shells overlap), so the whole field has to be signed again by `sign_by_winding`.
pub(crate) fn has_far_flips(dist: &[f32], block_ids: &[u32], table: &[u32], grid: &Grid) -> bool {
    let clear = |d: f32| d.is_finite() && d.abs() > CLEAR;
    dist.par_chunks(B3).enumerate().any(|(gi, d)| {
        (0..B3).any(|i| {
            clear(d[i]) && (0..3).any(|axis| step(gi, i, axis, block_ids, table, grid).is_some_and(|j| clear(dist[j]) && (dist[j] < 0.0) != (d[i] < 0.0)))
        })
    })
}

/// Signs a field again by the winding number, where the nearest triangle's side is wrong because the scan crosses itself (it passes through
/// its own toes, lips and lids, as a stack of overlapping shells would). The distances stay as they are, only which side they are on changes.
/// - Points clear of the surface (`CLEAR`) are grouped into the lumps that join by steps of one voxel (such a step can't cross the surface), and
///   each lump takes the side the number says at its farthest point from the surface, more than a half wrapped round it, either way up, being inside.
///   So a lump is one side throughout, and the field can't flip between two clear points.
/// - A point next to the surface keeps the side of its nearest triangle, unless the number is sure (`SURE`) of the other.
/// The tree is asked once for each lump and once for each point at the surface, not once for every point.
pub(crate) fn sign_by_winding(dist: &mut [f32], block_ids: &[u32], table: &[u32], grid: &Grid, tree: &Winding) {
    let n = dist.len();
    let clear = |d: f32| d.is_finite() && d.abs() > CLEAR;
    let mut parent: Vec<u32> = (0..n as u32).collect();
    fn find(parent: &mut [u32], mut i: u32) -> u32 {
        while parent[i as usize] != i {
            parent[i as usize] = parent[parent[i as usize] as usize];
            i = parent[i as usize];
        }
        i
    }
    for gi in 0..n / B3 {
        for i in 0..B3 {
            let a = gi * B3 + i;
            if !clear(dist[a]) {
                continue;
            }
            for axis in 0..3 {
                if let Some(b) = step(gi, i, axis, block_ids, table, grid).filter(|&b| clear(dist[b])) {
                    let (ra, rb) = (find(&mut parent, a as u32), find(&mut parent, b as u32));
                    if ra != rb {
                        parent[ra as usize] = rb;
                    }
                }
            }
        }
    }
    // Each lump's point farthest from the surface.
    let mut farthest = vec![u32::MAX; n];
    for a in 0..n {
        if clear(dist[a]) {
            let r = find(&mut parent, a as u32) as usize;
            if farthest[r] == u32::MAX || dist[a].abs() > dist[farthest[r] as usize].abs() {
                farthest[r] = a as u32;
            }
        }
    }
    let world = |a: usize| -> Vec3 {
        let (gi, i) = (a / B3, a % B3);
        let o = grid.block_coords(block_ids[gi] as usize) * B as i32 + grid.lo;
        (o + IVec3::new((i % B) as i32, ((i / B) % B) as i32, (i / (B * B)) as i32)).as_vec3() * grid.size
    };
    let inside = |a: usize| tree.at(world(a)).abs() > 0.5;
    let lumps: Vec<(u32, bool)> = (0..n).into_par_iter().filter(|&r| farthest[r] != u32::MAX).map(|r| (r as u32, inside(farthest[r] as usize))).collect();
    let mut lump_inside = vec![false; n];
    for (r, v) in lumps {
        lump_inside[r as usize] = v;
    }
    let roots: Vec<u32> = (0..n).map(|a| if clear(dist[a]) { find(&mut parent, a as u32) } else { 0 }).collect();
    dist.par_iter_mut().enumerate().for_each(|(a, d)| {
        if !d.is_finite() {
            return;
        }
        let inside = if clear(*d) {
            lump_inside[roots[a] as usize]
        } else {
            let w = tree.at(world(a)).abs();
            if (w - 0.5).abs() > SURE { w > 0.5 } else { *d < 0.0 }
        };
        let m = d.abs();
        *d = if inside { -m.max(1e-5) } else { m };
    });
}

/// Makes the field one the surface can be drawn through whole, from `start`, the cells (by lower corner) the cell pass found to look at.
/// Returns the blocks (as numbered in `table`) whose cells have to be made again.
/// - A `critical` cell: its outside corner nearest the surface is made inside (its distance turned about zero, so the surface bulges across
///   it by less than a voxel), which joins the two sheets that touched there. Only outside corners turn in, so this ends.
/// - A cell with a corner the field never reached, and an edge between two it did that crosses the surface (where the scan crosses itself the
///   nearest-normal sign can flip between neighbours far from any surface, and that edge's quad needs all four cells round it): each corner
///   not reached takes the sign most of its neighbours have, and a distance a little past the band. That ends too, as each point is filled once.
/// The fills are only for a mesh with no holes (`fill`): in one with holes a corner the field never reached next to a surface edge is a hole's
/// cap or its want of one, which the winding sign (or its want) decides. A scan that crosses itself a lot can leave such a flip that runs out to where the field was never made; then the fills are taken back
/// (they would only move the break) and the critical cells alone are put right.
pub(crate) fn repair_field(dist: &mut [f32], table: &[u32], grid: &Grid, dims: IVec3, nb: usize, start: Vec<IVec3>, fill: bool) -> Vec<usize> {
    let mut log: Vec<(usize, f32)> = Vec::new();
    let (mut again, unsolved) = repair_pass(dist, table, grid, dims, nb, start.clone(), fill, &mut log);
    if unsolved > 0 && fill {
        for &(i, v) in log.iter().rev() {
            dist[i] = v;
        }
        log.clear();
        let (more, _) = repair_pass(dist, table, grid, dims, nb, start, false, &mut log);
        again.extend(more);
        again.sort_unstable();
        again.dedup();
    }
    again
}

/// One go at `repair_field`, with or without the fills, noting each old value in `log`. Also returns how many cells it could not put right
/// (a cell the surface goes through that has a corner in a block that was never made).
fn repair_pass(dist: &mut [f32], table: &[u32], grid: &Grid, dims: IVec3, nb: usize, start: Vec<IVec3>, fill: bool, log: &mut Vec<(usize, f32)>) -> (Vec<usize>, usize) {
    let at = |p: IVec3| -> Option<usize> {
        if p.cmplt(IVec3::ZERO).any() || p.cmpge(dims).any() {
            return None;
        }
        let bi = table[grid.block_index(p / B as i32)];
        let l = p % B as i32;
        (bi != u32::MAX).then(|| bi as usize * B3 + (l.z as usize * B + l.y as usize) * B + l.x as usize)
    };
    let mut dirty = vec![false; nb];
    let mut stack = start;
    let mut unsolved = 0;
    let corner_of = |c: IVec3, k: usize| c + IVec3::new((k & 1) as i32, ((k >> 1) & 1) as i32, (k >> 2) as i32);
    // The cells with this point as a corner are to be made again, and looked at again.
    let touched = |p: IVec3, dirty: &mut Vec<bool>, stack: &mut Vec<IVec3>| {
        for j in 0..8 {
            let n = p - IVec3::new((j & 1) as i32, ((j >> 1) & 1) as i32, (j >> 2) as i32);
            if n.cmplt(IVec3::ZERO).any() || n.cmpge(dims).any() {
                continue;
            }
            let bi = table[grid.block_index(n / B as i32)];
            if bi != u32::MAX {
                dirty[bi as usize] = true;
                stack.push(n);
            }
        }
    };
    while let Some(c) = stack.pop() {
        let idx: Vec<Option<usize>> = (0..8).map(|k| at(corner_of(c, k))).collect();
        let vals: Vec<f32> = idx.iter().map(|i| i.map_or(f32::INFINITY, |i| dist[i])).collect();
        if idx.iter().any(|i| i.is_none()) {
            // Only a cell the surface goes through is a loss.
            if vals.iter().any(|v| *v < 0.0) && vals.iter().any(|v| v.is_finite() && *v >= 0.0) {
                unsolved += 1;
            }
            continue;
        }
        if vals.iter().all(|v| v.is_finite()) {
            let cfg = (0..8).fold(0usize, |m, k| m | ((vals[k] < 0.0) as usize) << k);
            if !critical(cfg) {
                continue;
            }
            let k = (0..8).filter(|&k| vals[k] >= 0.0).min_by(|&a, &b| vals[a].total_cmp(&vals[b])).unwrap();
            let i = idx[k].unwrap();
            log.push((i, dist[i]));
            dist[i] = -vals[k].max(0.01);
            touched(corner_of(c, k), &mut dirty, &mut stack);
            continue;
        }
        let crosses = EDGES.iter().any(|&(a, b)| vals[a].is_finite() && vals[b].is_finite() && (vals[a] < 0.0) != (vals[b] < 0.0));
        if !crosses || !fill {
            continue;
        }
        for k in (0..8).filter(|&k| !vals[k].is_finite()) {
            // The sign most of the points round it have: it was no nearer the surface than a band, so it is on the side its neighbours are.
            let p = corner_of(c, k);
            let mut inside = 0i32;
            for j in 0..27 {
                let q = p + IVec3::new(j % 3 - 1, j / 3 % 3 - 1, j / 9 - 1);
                if let Some(i) = at(q).filter(|&i| dist[i].is_finite()) {
                    inside += if dist[i] < 0.0 { 1 } else { -1 };
                }
            }
            let near = (0..8).filter(|&j| vals[j].is_finite()).min_by(|&a, &b| {
                let (da, db) = ((a ^ k).count_ones(), (b ^ k).count_ones());
                da.cmp(&db).then(vals[a].abs().total_cmp(&vals[b].abs()))
            });
            let Some(j) = near else { continue };
            let inside = if inside != 0 { inside > 0 } else { vals[j] < 0.0 };
            let i = idx[k].unwrap();
            log.push((i, dist[i]));
            dist[i] = if inside { -(BAND + 0.1) } else { BAND + 0.1 };
            touched(p, &mut dirty, &mut stack);
        }
    }
    ((0..nb).filter(|&b| dirty[b]).collect(), unsolved)
}

/// What a block's cells made.
struct Cells {
    /// For each cell whose lower corner is in the block: the point it made (an index within `pos`), or `NONE`.
    at: Vec<u16>,
    pos: Vec<Vec3>,
    carry: Vec<Carry>,
    /// Whether any cell of the block has a crease through it (`bends`).
    bent: bool,
    /// For each point of `pos`, whether it is held on a crease's arc (`make_cells`).
    ridge: Vec<bool>,
    /// The creases the points on them lie along (`Crease`), for the surface beside them to be rounded to (`fillet_profile`).
    creases: Vec<Crease>,
}

/// A place on a rounded crease: where it is, which way it runs, how far the two planes bend (radians, at most a right angle), how much of the fillet it
/// is given (`crease_fit`'s ramps, 0 to 1) and which way the fillet goes (1 out of the solid in a valley, -1 into it at an edge).
#[derive(Clone, Copy)]
struct Crease {
    at: Vec3,
    dir: Vec3,
    /// The two planes' outward normals (the pair facing furthest apart).
    faces: [Vec3; 2],
    bend: f32,
    amount: f32,
    out: f32,
    /// Whether it is where two shells meet (the seam of a merge), as the old triangles in its cell belong to more than one (`blend_seam`).
    seam: bool,
}

/// How far in radii the middle of the arc is from the crease along the bisector, for a crease whose planes bend `bend`.
fn fillet_depth(bend: f32) -> f32 {
    1.0 / (bend * 0.5).cos() - 1.0
}

/// The way along a plane facing `n` that leads from the crease away over the surface: square to the crease, and out into the open past the other plane
/// at a valley (where the surface of one plane is on the outer side of the other) and in past it at an edge.
fn away(cr: &Crease, n: Vec3) -> Vec3 {
    let e = cr.dir.cross(n).normalize_or_zero();
    let other = if cr.faces[0].dot(n) < cr.faces[1].dot(n) { cr.faces[0] } else { cr.faces[1] };
    if e.dot(other) * cr.out < 0.0 { -e } else { e }
}

/// Where a point that lies in a plane at `d` from the crease (along the plane, away from it, all in radii) goes when the crease is rounded with a circle
/// of radius 1 tangent to both planes: `(along, up)` is how far it moves along the plane (away from the crease) and out of it (towards the air). The
/// plane is carried onto the arc evenly, from the point the circle leaves it (`tan(bend / 2)` out, where it stays) to the crease (the middle of the arc).
fn fillet_profile(d: f32, bend: f32) -> (f32, f32) {
    let t = (bend * 0.5).tan();
    if d >= t || t < 1e-4 {
        return (0.0, 0.0);
    }
    let phi = bend * 0.5 * (1.0 - d / t);
    (t - phi.sin() - d, 1.0 - phi.cos())
}

/// The seam of a merge, rounded: how far (in voxels) either side of it the new points are smoothed, the weight going from 1 within `SEAM_FULL` of it down to 0
/// at `SEAM_REACH` (a smooth step, so the smoothed band meets the clay without a kink), and the rounds of smoothing, each point going `SEAM_STEP` of the way to the
/// middle of its neighbours (`blend_seam`). Measured at 0.04 and 0.07 on two balls: three voxels and twelve rounds make the fillet about three voxels wide and take the
/// scallops out; fewer rounds or a shorter reach leave bumps, more cut the corner deeper (20 rounds over four voxels 0.96 of a voxel against 0.81).
const SEAM_REACH: f32 = 3.0;
const SEAM_FULL: f32 = 1.0;
const SEAM_ROUNDS: usize = 12;
const SEAM_STEP: f32 = 0.5;

/// Widens and evens the fillet along the seam of two shells merged into one mesh. A fillet a voxel wide has a row or two of points across it and so follows
/// the lattice, a bump about every voxel along the seam, however the points are placed; so the new points within `SEAM_REACH` voxels of `seams` (a piece of the
/// seam's line at each place a cell found it: its middle and which way it runs) are given `SEAM_ROUNDS` rounds of smoothing over the triangles' edges, each
/// weighted by a smooth step of how far it is from the seam, which rounds the crease off over a few voxels and spaces the rows evenly along it. `candidates` are the points that
/// can be that near (the blocks round the creases), so the rest of the mesh is not looked at. A point whose smoothing would turn one of its triangles over (against
/// `facing`, the way the old surface faced there) goes back to where it was.
fn blend_seam(pos: &mut [Vec3], tris: &[[u32; 3]], seams: &[(Vec3, Vec3)], candidates: &[u32], size: f32, facing: &(dyn Fn(u32) -> Vec3 + Sync)) {
    let reach = SEAM_REACH * size;
    let cell_of = |p: Vec3| (p / reach).floor().as_ivec3();
    let mut hash: std::collections::HashMap<IVec3, Vec<u32>> = std::collections::HashMap::new();
    for (i, s) in seams.iter().enumerate() {
        hash.entry(cell_of(s.0)).or_default().push(i as u32);
    }
    // Each candidate's weight: the smooth step of its distance to the nearest piece of the seam (a piece runs 0.75 of a voxel either way from its middle).
    let weighed: Vec<(u32, f32)> = candidates
        .par_iter()
        .filter_map(|&i| {
            let p = pos[i as usize];
            let home = cell_of(p);
            let mut best = f32::MAX;
            for d in 0..27 {
                let Some(list) = hash.get(&(home + IVec3::new(d % 3 - 1, d / 3 % 3 - 1, d / 9 - 1))) else { continue };
                for &j in list {
                    let (at, dir) = seams[j as usize];
                    let along = (p - at).dot(dir).clamp(-0.75 * size, 0.75 * size);
                    best = best.min((p - at - dir * along).length_squared());
                }
            }
            let t = ((best.sqrt() / size - SEAM_FULL) / (SEAM_REACH - SEAM_FULL)).clamp(0.0, 1.0);
            let w = 1.0 - t * t * (3.0 - 2.0 * t);
            (w > 0.0).then_some((i, w))
        })
        .collect();
    if weighed.is_empty() {
        return;
    }
    let slot: std::collections::HashMap<u32, u32> = weighed.iter().enumerate().map(|(k, &(i, _))| (i, k as u32)).collect();
    // A bit for each point of the band, to pass over the triangles that have none without a lookup.
    let mut bits = vec![0u64; pos.len() / 64 + 1];
    for &(i, _) in &weighed {
        bits[(i >> 6) as usize] |= 1 << (i & 63);
    }
    let inside = |v: u32| bits[(v >> 6) as usize] >> (v & 63) & 1 == 1;
    // The neighbours of each point of the band: the far end of each edge it has, once.
    let mut next: Vec<Vec<u32>> = vec![Vec::new(); weighed.len()];
    for t in tris {
        if !t.iter().any(|&v| inside(v)) {
            continue;
        }
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            if inside(a) {
                next[slot[&a] as usize].push(b);
            }
            if inside(b) {
                next[slot[&b] as usize].push(a);
            }
        }
    }
    for n in next.iter_mut() {
        n.sort_unstable();
        n.dedup();
    }
    let before: Vec<Vec3> = weighed.iter().map(|&(i, _)| pos[i as usize]).collect();
    for _ in 0..SEAM_ROUNDS {
        let moved: Vec<Vec3> = weighed
            .par_iter()
            .zip(next.par_iter())
            .map(|(&(i, w), n)| {
                let p = pos[i as usize];
                if n.is_empty() {
                    return p;
                }
                let mean = n.iter().map(|&j| pos[j as usize]).sum::<Vec3>() / n.len() as f32;
                p + (mean - p) * (SEAM_STEP * w)
            })
            .collect();
        for (&(i, _), m) in weighed.iter().zip(moved) {
            pos[i as usize] = m;
        }
    }
    // A triangle turned over (against the way the old surface faced) puts its points back, twice over.
    for _ in 0..2 {
        let mut back: Vec<u32> = Vec::new();
        for t in tris {
            if !t.iter().any(|&v| inside(v)) {
                continue;
            }
            let [a, b, c] = t.map(|v| pos[v as usize]);
            if (b - a).cross(c - a).dot(t.iter().map(|&v| facing(v)).sum::<Vec3>()) < 0.0 {
                back.extend(t.iter().filter(|&&v| inside(v)));
            }
        }
        if back.is_empty() {
            break;
        }
        for v in back {
            pos[v as usize] = before[slot[&v] as usize];
        }
    }
}

const NONE: u16 = u16::MAX;

/// How inside is told from outside at a lattice point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sign {
    /// The nearest feature's normal everywhere (what a watertight mesh needs, and all of it).
    Local,
    /// The nearest feature's normal, except next to a hole, where the winding number says (and the field reaches
    /// further, so the hole closes). A mesh with no hole never builds the winding tree, so it costs nothing extra.
    Winding,
}

impl Sign {
    /// `BARRO_REMESH_SIGN=local` forces the nearest-normal sign everywhere, for the bench and the captures that compare.
    pub fn from_env() -> Sign {
        match std::env::var("BARRO_REMESH_SIGN").as_deref() {
            Ok("local") => Sign::Local,
            _ => Sign::Winding,
        }
    }
}

/// The point nearest a cell's planes: each is a point on the old surface and the unit normal there, in lattice units, and `mean` is the
/// mean of the points (where the result leans when the planes don't settle it). Least squares of the distances to the planes, which
/// is `A x = b` with `A` the sum of `n n^T`; `A` is split into its eigenvectors (Jacobi turns, a few sweeps on a 3 by 3) and each one
/// whose eigenvalue is under `SHARP_CUT` of the biggest is left out of the solve, so a flat patch (one direction of normals) moves the point
/// only along its normal and a crease (two) only across it, and what the planes don't say stays at the mean. Also returns how many directions were kept and the second eigenvalue over the first (0 for a flat patch, 1 at a right angle).
pub(crate) fn qef_point(planes: &[(Vec3, Vec3)], mean: Vec3) -> (Vec3, usize, f32) {
    let mut a = [[0f32; 3]; 3];
    let mut b = [0f32; 3];
    for &(p, n) in planes {
        let d = n.dot(p - mean);
        let n = n.to_array();
        for i in 0..3 {
            b[i] += n[i] * d;
            for j in 0..3 {
                a[i][j] += n[i] * n[j];
            }
        }
    }
    let mut v = [[1f32, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..6 {
        for (p, q) in [(0usize, 1usize), (0, 2), (1, 2)] {
            if a[p][q].abs() < 1e-9 {
                continue;
            }
            let theta = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
            let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
            let c = 1.0 / (t * t + 1.0).sqrt();
            let s = t * c;
            let apq = a[p][q];
            a[p][p] -= t * apq;
            a[q][q] += t * apq;
            a[p][q] = 0.0;
            a[q][p] = 0.0;
            let r = 3 - p - q;
            let (arp, arq) = (a[r][p], a[r][q]);
            a[r][p] = c * arp - s * arq;
            a[p][r] = a[r][p];
            a[r][q] = s * arp + c * arq;
            a[q][r] = a[r][q];
            for row in v.iter_mut() {
                let (vp, vq) = (row[p], row[q]);
                row[p] = c * vp - s * vq;
                row[q] = s * vp + c * vq;
            }
        }
    }
    let top = a[0][0].max(a[1][1]).max(a[2][2]);
    if !(top > 1e-6) {
        return (mean, 0, 0.0);
    }
    let mut x = mean;
    let mut rank = 0;
    for k in 0..3 {
        if a[k][k] > SHARP_CUT * top {
            rank += 1;
            let e = Vec3::new(v[0][k], v[1][k], v[2][k]);
            x += e * (e.dot(Vec3::from_array(b)) / a[k][k]);
        }
    }
    let mut eig = [a[0][0], a[1][1], a[2][2]];
    eig.sort_by(|p, q| q.total_cmp(p));
    (x, rank, eig[1] / top)
}

/// Whether the field's slope changes across a cell by `CREASE_SLOPE`: of the four edges of the cell along each axis, the differences of the distance at
/// their ends (the field's gradient is a unit vector, so these are the same on a flat face and differ by the sine of the bend at a crease).
fn bends(vals: &[f32; 8]) -> bool {
    [[(0, 1), (2, 3), (4, 5), (6, 7)], [(0, 2), (1, 3), (4, 6), (5, 7)], [(0, 4), (1, 5), (2, 6), (3, 7)]].iter().any(|axis| {
        let d = axis.map(|(a, b)| vals[b] - vals[a]);
        d.iter().cloned().fold(f32::MIN, f32::max) - d.iter().cloned().fold(f32::MAX, f32::min) > CREASE_SLOPE
    })
}

/// The crease a rounded cell's fit has found (its planes `planes`, in the cell `cell`): which way it runs, how far its two planes bend (the widest two of them),
/// and whether the fillet goes out of the solid at a valley (the field is the lower of the planes' distances, as a union's is) or into it at an edge (the
/// higher). The fillet's `amount` is ramped in from none to full as the crease gets sharp enough (`ratio`: the planes' second eigenvalue over the first,
/// 0.1 is the fit's own cut and 0.3 is 60 degrees) and as the cell's corners say which of valley or edge it is, so the fillet goes from none to full along
/// a crease that bends more and more without a step. `at` is left for the caller to say. Also returns the planes' bisector, facing out of the solid.
fn crease_fit(planes: &[(Vec3, Vec3)], cell: Vec3, vals: &[f32; 8], ratio: f32, flip: bool) -> Option<(Crease, Vec3)> {
    let bend = ((ratio - SHARP_CUT) / 0.2).clamp(0.0, 1.0);
    let bisector = planes.iter().fold(Vec3::ZERO, |a, p| a + p.1);
    if bend <= 0.0 || bisector.length_squared() < 1e-6 {
        return None;
    }
    let (mut to_low, mut to_high) = (0.0, 0.0);
    for k in 0..8 {
        let c = cell + Vec3::new((k & 1) as f32, ((k >> 1) & 1) as f32, (k >> 2) as f32);
        let (lo, hi) = planes.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &(x, n)| (lo.min(n.dot(c - x)), hi.max(n.dot(c - x))));
        to_low += (vals[k] - lo).abs();
        to_high += (vals[k] - hi).abs();
    }
    let sure = ((to_high - to_low).abs() / (to_high + to_low).max(1e-6) / 0.3).clamp(0.0, 1.0);
    // The two planes facing furthest apart: the crease runs along both, and the angle between them is how far it bends.
    let (mut cos, mut dir, mut faces) = (1.0f32, Vec3::ZERO, [Vec3::ZERO; 2]);
    for (i, a) in planes.iter().enumerate() {
        for b in &planes[i + 1..] {
            let c = a.1.dot(b.1);
            if c < cos {
                cos = c;
                dir = a.1.cross(b.1);
                faces = [a.1, b.1];
            }
        }
    }
    if flip {
        faces = faces.map(|f| -f);
    }
    let bent = cos.clamp(-1.0, 1.0).acos().min(std::f32::consts::FRAC_PI_2);
    // (A mesh turned inside out has its planes' normals pointing in, which swaps what low and high mean as well: `out` is per the outside.)
    let out = if to_low < to_high { 1.0 } else { -1.0 } * if flip { -1.0 } else { 1.0 };
    Some((Crease { at: Vec3::ZERO, dir: dir.normalize_or_zero(), faces, bend: bent, amount: bend * sure, out, seam: false }, bisector.normalize() * if flip { -1.0 } else { 1.0 }))
}

/// For a sharp remesh: of one block's old triangles (`keys` low 32 bits, as the block's list is kept; `at` gives a triangle's corners in lattice
/// units) the ones whose bounding box reaches each of its cells (the cell and its lattice edges: the box from the cell's corner to a voxel on from it), laid
/// out cell after cell. Returns the triangles and, for cell `i`, where its run starts (`[i]`) and ends (`[i + 1]`).
fn cell_bins(keys: &[u64], at: &dyn Fn(u32) -> [Vec3; 3], origin: Vec3) -> (Vec<u32>, Vec<u32>) {
    let range = |lo: f32, hi: f32| -> Option<(usize, usize)> {
        let (a, b) = ((lo - 1.0).ceil().max(0.0), hi.floor().min(B as f32 - 1.0));
        (a <= b).then(|| (a as usize, b as usize))
    };
    let mut pairs: Vec<(u16, u32)> = Vec::with_capacity(keys.len() * 8);
    for &key in keys {
        let ti = (key & 0xffff_ffff) as u32;
        let [a, b, c] = at(ti).map(|p| p - origin);
        let (mn, mx) = (a.min(b).min(c), a.max(b).max(c));
        let (Some(x), Some(y), Some(z)) = (range(mn.x, mx.x), range(mn.y, mx.y), range(mn.z, mx.z)) else { continue };
        for cz in z.0..=z.1 {
            for cy in y.0..=y.1 {
                for cx in x.0..=x.1 {
                    pairs.push((((cz * B + cy) * B + cx) as u16, ti));
                }
            }
        }
    }
    pairs.sort_unstable();
    let mut start = vec![0u32; B3 + 1];
    for &(c, _) in &pairs {
        start[c as usize + 1] += 1;
    }
    for i in 0..B3 {
        start[i + 1] += start[i];
    }
    (pairs.into_iter().map(|(_, t)| t).collect(), start)
}

/// The middle of what is left of triangle `t` inside the unit box at `cell` (the mean of the clipped polygon's corners), or none if it never
/// reaches it (a hair of slack, so a triangle lying in the box's wall counts for both cells).
fn clipped_middle(t: [Vec3; 3], cell: Vec3) -> Option<Vec3> {
    const SLACK: f32 = 1e-4;
    let mut poly = [Vec3::ZERO; 12];
    let mut n = 3;
    for k in 0..3 {
        poly[k] = t[k] - cell;
    }
    for axis in 0..3 {
        for high in [false, true] {
            let mut out = [Vec3::ZERO; 12];
            let mut m = 0;
            let depth = |p: Vec3| if high { 1.0 + SLACK - p[axis] } else { p[axis] + SLACK };
            for i in 0..n {
                let (p, q) = (poly[i], poly[(i + 1) % n]);
                let (dp, dq) = (depth(p), depth(q));
                if dp >= 0.0 {
                    out[m] = p;
                    m += 1;
                }
                if (dp >= 0.0) != (dq >= 0.0) {
                    out[m] = p + (q - p) * (dp / (dp - dq));
                    m += 1;
                }
            }
            if m == 0 {
                return None;
            }
            poly = out;
            n = m;
        }
    }
    Some(poly[..n].iter().sum::<Vec3>() / n as f32 + cell)
}

/// A sharp remesh's planes at a cell: of the old triangles that reach the cell's box (`near`, from `cell_bins`) each puts a plane down (its middle
/// inside the box and its unit normal), and the ones facing alike (within `SHARP_SAME`) are one, at the mean of their middles, so the many
/// small triangles of a finely sculpted side weigh no more than the one big triangle of the side across the edge (the fit counts each direction
/// once). Meeting the edge of the box is enough: a cell the edge of a cube only clips the corner of still hears the face it clips, and so
/// puts its point on the edge, where the crossings of its own lattice edges would have said one face only and left a dent at the next cell.
/// Returns how many planes are in `planes`.
fn cell_planes(near: &[u32], at: &dyn Fn(u32) -> [Vec3; 3], cell: Vec3, planes: &mut [(Vec3, Vec3); SHARP_PLANES]) -> usize {
    // Each plane so far: the sum of normals, the sum of middles and how many went in.
    let mut sums = [(Vec3::ZERO, Vec3::ZERO, 0f32); SHARP_PLANES];
    let mut np = 0;
    for &ti in near {
        let t = at(ti);
        let nn = (t[1] - t[0]).cross(t[2] - t[0]);
        if nn.length_squared() < 1e-12 {
            continue;
        }
        let nn = nn.normalize();
        let Some(mid) = clipped_middle(t, cell) else { continue };
        let slot = (0..np).find(|&k| sums[k].0.normalize().dot(nn) > SHARP_SAME).or_else(|| (np < SHARP_PLANES).then(|| np));
        let Some(k) = slot else { continue };
        if k == np {
            np += 1;
        }
        sums[k].0 += nn;
        sums[k].1 += mid;
        sums[k].2 += 1.0;
    }
    let mut out = 0;
    for &(n, m, c) in &sums[..np] {
        if n.length_squared() > 1e-12 {
            planes[out] = (m / c, n.normalize());
            out += 1;
        }
    }
    out
}

/// A triangle's skin lies in the open (`Exposed`), inside another shell (`Buried`), or crosses into it (`Straddles`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Skin {
    Exposed,
    Straddles,
    Buried,
}

/// How far off a triangle (in voxels) its outer side is asked about the winding number: the number only jumps at a skin, so any small step will do.
const BURIED_STEP: f32 = 0.1;
/// The most shells told apart; more than this and the skin is left alone (the pairs of boxes are checked one by one).
const MAX_SHELLS: usize = 2000;

/// For a mesh of two shells or more that overlap (a body and a head merged without a boolean): which triangles lie inside another shell, as the winding
/// number of the whole mesh says at a point just off each one's outer side (0 where the skin is in the open, 1 or more where another shell wraps it),
/// and the tree to ask it with. The union's surface is made of the exposed skin alone, so leaving the buried skin out of the field makes the distance
/// the one to the union and no point is pulled in towards skin that is not there. A triangle with some of its corners and middle in the open and some
/// buried crosses the crease and stays in, being the real skin up to the crease. A mesh with one shell, or shells whose boxes do not meet,
/// has nothing buried and costs a union-find over its corners and nothing more: no tree is built.
fn bury(pos: &[Vec3], tris: &[[u32; 3]], size: f32, flip: bool) -> Option<(Vec<Skin>, Winding, Vec<u32>)> {
    // Shells: the corners that share a triangle are one.
    let mut parent: Vec<u32> = (0..pos.len() as u32).collect();
    fn find(parent: &mut [u32], mut i: u32) -> u32 {
        while parent[i as usize] != i {
            let up = parent[parent[i as usize] as usize];
            parent[i as usize] = up;
            i = up;
        }
        i
    }
    for t in tris {
        let (a, b, c) = (find(&mut parent, t[0]), find(&mut parent, t[1]), find(&mut parent, t[2]));
        parent[b as usize] = a;
        let c = find(&mut parent, c);
        let a = find(&mut parent, a);
        parent[c as usize] = a;
    }
    let mut shell_of = vec![u32::MAX; pos.len()];
    let mut boxes: Vec<(Vec3, Vec3)> = Vec::new();
    let of_tri: Vec<u32> = tris
        .iter()
        .map(|t| {
            let r = find(&mut parent, t[0]) as usize;
            if shell_of[r] == u32::MAX {
                shell_of[r] = boxes.len() as u32;
                boxes.push((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)));
            }
            let b = &mut boxes[shell_of[r] as usize];
            for &v in t {
                b.0 = b.0.min(pos[v as usize]);
                b.1 = b.1.max(pos[v as usize]);
            }
            shell_of[r]
        })
        .collect();
    let n = boxes.len();
    if n < 2 || n > MAX_SHELLS {
        return None;
    }
    let step = size * BURIED_STEP;
    // The shells whose boxes meet each one's.
    let meets = |a: usize, b: usize| boxes[a].0.cmple(boxes[b].1 + Vec3::splat(step)).all() && boxes[b].0.cmple(boxes[a].1 + Vec3::splat(step)).all();
    let near: Vec<Vec<u32>> = (0..n).map(|a| (0..n).filter(|&b| b != a && meets(a, b)).map(|b| b as u32).collect()).collect();
    if near.iter().all(|v| v.is_empty()) {
        return None;
    }
    let tree = Winding::new(pos, tris);
    let skin: Vec<Skin> = tris
        .par_iter()
        .zip(of_tri.par_iter())
        .map(|(t, &sh)| {
            let [a, b, c] = t.map(|v| pos[v as usize]);
            let (mn, mx) = (a.min(b).min(c) - Vec3::splat(step), a.max(b).max(c) + Vec3::splat(step));
            if !near[sh as usize].iter().any(|&o| mn.cmple(boxes[o as usize].1).all() && boxes[o as usize].0.cmple(mx).all()) {
                return Skin::Exposed;
            }
            let nn = (b - a).cross(c - a);
            if nn.length_squared() < 1e-24 {
                return Skin::Exposed;
            }
            let out = nn.normalize() * if flip { -step } else { step };
            let buried = [a, b, c, (a + b + c) / 3.0].iter().filter(|&&p| tree.at(p + out).abs() > 0.5).count();
            match buried {
                0 => Skin::Exposed,
                4 => Skin::Buried,
                _ => Skin::Straddles,
            }
        })
        .collect();
    skin.iter().any(|&k| k != Skin::Exposed).then(|| (skin, tree, of_tri))
}

/// Which way to cut the quad `p` (its four points in order round it) in two: `true` for the diagonal from the first point to the third, `false` for
/// the second to the fourth. The shorter diagonal, which on a bent quad (a crease between two cells' points) is the one along the crease and so
/// the one that leaves it straight, unless that cut folds the quad (the halves facing against each other, which a point that crossed its neighbours
/// does) or leaves a half a sliver (three points along a crease, which a crease's quad has all the time with `sharp` on): then the other, if that is
/// sound, and if neither is the cut that keeps both halves facing the way the old surface did, `normal` giving that for each point by its number
/// (the halves' areas projected on the mean of their points' normals, the worse of the two the larger). `tiny` is the area under which a half has no
/// say in which way the other faces.
fn cut_through(p: &[Vec3; 4], tiny: f32, normal: &dyn Fn(usize) -> Vec3) -> bool {
    let area = |a: usize, b: usize, c: usize| (p[b] - p[a]).cross(p[c] - p[a]) * 0.5;
    let halves = [[area(0, 1, 2), area(0, 2, 3)], [area(0, 1, 3), area(1, 2, 3)]];
    let short = ((p[0] - p[2]).length_squared() > (p[1] - p[3]).length_squared()) as usize;
    let folds = |h: [Vec3; 2]| h[0].length().min(h[1].length()) > tiny && h[0].dot(h[1]) < 0.0;
    let sliver = |h: [Vec3; 2]| h[0].length().min(h[1].length()) < 0.1 * (h[0].length() + h[1].length()) * 0.5;
    let sound = |k: usize| !folds(halves[k]) && !sliver(halves[k]);
    if sound(short) {
        return short == 0;
    }
    if sound(1 - short) {
        return short == 1;
    }
    let facing = |h: [Vec3; 2], ids: [[usize; 3]; 2]| {
        let along = |a: Vec3, ids: [usize; 3]| a.dot((normal(ids[0]) + normal(ids[1]) + normal(ids[2])).normalize_or_zero());
        along(h[0], ids[0]).min(along(h[1], ids[1]))
    };
    match (folds(halves[0]), folds(halves[1])) {
        (true, false) => false,
        (false, true) => true,
        _ => {
            let s0 = facing(halves[0], [[0, 1, 2], [0, 2, 3]]);
            let s1 = facing(halves[1], [[0, 1, 3], [1, 2, 3]]);
            s0 > s1 || (s0 == s1 && short == 0)
        }
    }
}

/// Which triangles touch a hole: the ones with a point that has an edge only one triangle uses (the rim of a hole, or a
/// loose flap) or more than two do. A point of a watertight surface has as many neighbours as triangles.
pub fn rim_triangles(adj: &Adjacency, tris: &[[u32; 3]], n: usize) -> Vec<bool> {
    let open: Vec<bool> = (0..n as u32).into_par_iter().map(|v| adj.neighbours(v).len() != adj.tris_of(v).len()).collect();
    if !open.par_iter().any(|&o| o) {
        return Vec::new();
    }
    tris.par_iter().map(|t| t.iter().any(|&v| open[v as usize])).collect()
}

/// Remeshes the model at a voxel size, closing holes (`Sign::Winding`). `adj` is the adjacency of `tris`.
#[cfg(test)]
pub fn remesh(pos: &[Vec3], tris: &[[u32; 3]], adj: &Adjacency, size: f32, ctl: &Ctl) -> Result<Remeshed, Stop> {
    remesh_with(pos, tris, adj, size, Sign::Winding, ctl)
}

/// Remeshes the model at a voxel size. `adj` is the adjacency of `tris`. Order of everything it returns is the paged one.
pub fn remesh_with(pos: &[Vec3], tris: &[[u32; 3]], adj: &Adjacency, size: f32, sign: Sign, ctl: &Ctl) -> Result<Remeshed, Stop> {
    remesh_opts(pos, tris, adj, size, sign, false, ctl)
}

/// The same, with `sharp` to keep the old surface's edges and corners (each point at the least squares fit to the planes of the old
/// triangles at the cell, see `cell_planes` and `qef_point`) instead of rounding them to the voxel size. Costs a little more per cell on the
/// surface and nothing off it. Without it a smooth surface is as it was, and a crease is fitted and the surface beside it rounded to a small fillet
/// (`CREASE_RADIUS`, `fillet_profile`) so it comes out even.
pub fn remesh_opts(pos: &[Vec3], tris: &[[u32; 3]], adj: &Adjacency, size: f32, sign: Sign, sharp: bool, ctl: &Ctl) -> Result<Remeshed, Stop> {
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
    // The triangles round a hole reach further, so the field crosses it; the rest are as ever.
    let rim = if sign == Sign::Winding { rim_triangles(adj, tris, pos.len()) } else { Vec::new() };
    let winding = (!rim.is_empty()).then(|| Winding::new(pos, tris));
    let band_of = |ti: u32| if rim.is_empty() || !rim[ti as usize] { BAND } else { BAND_OPEN };
    let pad = IVec3::splat(if winding.is_some() { BAND_OPEN } else { BAND }.ceil() as i32 + 1);
    let lo = (bmin / size).floor().as_ivec3() - pad;
    let hi = (bmax / size).ceil().as_ivec3() + pad;
    let dims = hi - lo + IVec3::ONE;
    let blocks = (dims + IVec3::splat(B as i32 - 1)) / B as i32;
    let table_len = blocks.x as u64 * blocks.y as u64 * blocks.z as u64;
    if table_len > MAX_TABLE {
        return fail("the voxels are too small for a model this size");
    }
    let grid = Grid { lo, blocks, size };
    let flip = signed_volume(pos, tris) < 0.0;
    // Shells that overlap each carry their skin on inside the other: that skin is left out of the field (see `bury`). Not tried on a mesh with holes.
    let burial = if sign == Sign::Winding && rim.is_empty() { bury(pos, tris, size, flip) } else { None };
    let shells: Option<&[u32]> = burial.as_ref().map(|b| &b.2[..]);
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
                if burial.as_ref().is_some_and(|b| b.0[ti as usize] == Skin::Buried) {
                    continue;
                }
                let band = band_of(ti);
                let [a, b, c] = t.map(lat);
                let (mn, mx) = (a.min(b).min(c) - Vec3::splat(band), a.max(b).max(c) + Vec3::splat(band));
                let i0 = IVec3::new(mn.x.ceil() as i32, mn.y.ceil() as i32, mn.z.ceil() as i32).max(IVec3::ZERO);
                let i1 = IVec3::new(mx.x.floor() as i32, mx.y.floor() as i32, mx.z.floor() as i32).min(dims - IVec3::ONE);
                if i0.cmpgt(i1).any() {
                    continue;
                }
                let (b0, b1) = (i0 / B as i32, i1 / B as i32);
                // A big triangle reaches a box much bigger than itself: keep only the blocks it is truly near.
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
            let band = band_of(ti);
            let [a, b, c] = tris[ti as usize].map(lat);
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
            if let Some(wn) = winding.as_ref().filter(|_| rim[w[i] as usize]) {
                // Next to a hole: more than half wrapped round it, either way up, is inside.
                let at = (p + grid.lo.as_vec3()) * size;
                d[i] = d[i].sqrt() * if wn.at(at).abs() > 0.5 { -1.0 } else { 1.0 };
                continue;
            }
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

    // A scan that crosses itself can flip the side between neighbours far from any surface; where it does, the winding number says the sides.
    if rim.is_empty() {
        let block_ids: Vec<u32> = groups.iter().map(|g| g.0).collect();
        if has_far_flips(&dist, &block_ids, &table, &grid) {
            match &burial {
                Some(b) => sign_by_winding(&mut dist, &block_ids, &table, &grid, &b.1),
                None => sign_by_winding(&mut dist, &block_ids, &table, &grid, &Winding::new(pos, tris)),
            }
        }
        ctl.check()?;
    }

    // The 9 by 9 by 9 corners a block's cells reach, gathered from it and the blocks beyond.
    let gather = |bi: usize, dist: &[f32], which: &[u32]| -> (Vec<f32>, Vec<u32>) {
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
    // A block's points, and the cells in it that two sheets of surface go through (`critical`).
    let make_cells = |bi: usize, dist: &[f32], which: &[u32], fit: bool| -> (Cells, Vec<IVec3>) {
        let mut out = Cells { at: vec![NONE; B3], pos: Vec::new(), carry: Vec::new(), bent: false, ridge: Vec::new(), creases: Vec::new() };
        let mut pinched: Vec<IVec3> = Vec::new();
        if ctl.stopped() {
            return (out, pinched);
        }
        let (v, tid) = gather(bi, dist, which);
        let o = grid.block_coords(groups[bi].0 as usize) * B as i32;
        // For a sharp remesh, the old triangles whose box reaches each cell of the block, so a cell can look at the surface the points of its box lie on.
        // A rounded remesh fits its points to the planes only in the blocks `fit` names (those by a crease, `Cells::bent`), so smooth surface costs what it did.
        let (bins, bin_at) = if sharp || fit { cell_bins(&keys[groups[bi].1..groups[bi].2], &|ti| tris[ti as usize].map(lat), o.as_vec3()) } else { (Vec::new(), Vec::new()) };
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
                    if !finite {
                        // A corner the field never reached next to a surface edge: `make_well_composed` fills it in.
                        let reached = vals.iter().filter(|v| v.is_finite()).count() as u32;
                        let inside_reached = vals.iter().filter(|v| v.is_finite() && **v < 0.0).count() as u32;
                        if inside_reached > 0 && inside_reached < reached {
                            pinched.push(o + IVec3::new(cx as i32, cy as i32, cz as i32));
                        }
                        continue;
                    }
                    if inside == 0 || inside == 8 {
                        continue;
                    }
                    if critical((0..8).fold(0usize, |m, k| m | ((vals[k] < 0.0) as usize) << k)) {
                        pinched.push(o + IVec3::new(cx as i32, cy as i32, cz as i32));
                    }
                    let cell = (o + IVec3::new(cx as i32, cy as i32, cz as i32)).as_vec3();
                    out.bent |= bends(&vals);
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
                    let lat_p = cell + local;
                    // The old triangle nearest the point, among the ones nearest its eight corners; the point then
                    // moves towards its place on that triangle (by at most half a voxel, so cells keep their order),
                    // which puts it back on the old surface and keeps the stair steps of the grid out of the shading.
                    let nearest = |lat_p: Vec3| {
                        let mut best = (f32::MAX, u32::MAX, Vec3::ZERO, [1.0, 0.0, 0.0]);
                        for k in 0..8 {
                            let ti = tid[corner(k)];
                            // A corner the field was filled in at (see `make_well_composed`) has no triangle.
                            if ti == best.1 || ti == u32::MAX {
                                continue;
                            }
                            let [a, b, c] = tris[ti as usize].map(lat);
                            let (q, w, d2, _) = closest(lat_p, a, b, c);
                            if d2 < best.0 {
                                best = (d2, ti, q, w);
                            }
                        }
                        best
                    };
                    let mut lat_p = lat_p;
                    let mut best = nearest(lat_p);
                    // A point more than a voxel and a half from any old triangle is the cap of a hole: it stays where the field put it.
                    let mut planes = [(Vec3::ZERO, Vec3::ZERO); SHARP_PLANES];
                    let np = if (sharp || fit) && best.0 <= 2.25 {
                        let ci = (cz * B + cy) * B + cx;
                        cell_planes(&bins[bin_at[ci] as usize..bin_at[ci + 1] as usize], &|ti| tris[ti as usize].map(lat), cell, &mut planes)
                    } else {
                        0
                    };
                    // Sharp, a point on a crease is the fit. Rounded, a crease is noted (`Crease`), for the points beside it to be carried onto a fillet
                    // (`fillet_profile`), and its cells keep their means, snapped to the old surface like any other: put on the line, as they once were (held
                    // 0.4 of a voxel off it), the cells either side of a crease landed on it in pairs, and the fillet was no wider than the gap between two points.
                    // A corner (three directions) is one cell's, not a row's, so it is held at the middle of its own arc, the way the cube's corners were.
                    let mut on_crease = false;
                    let mut held = false;
                    if np > 0 {
                        let (x, rank, ratio) = qef_point(&planes[..np], lat_p);
                        if !sharp && rank >= 2 {
                            if let Some((mut crease, bisector)) = crease_fit(&planes[..np], cell, &vals, ratio, flip) {
                                crease.at = (x + grid.lo.as_vec3()) * size;
                                if let Some(shells) = shells {
                                    let ci = (cz * B + cy) * B + cx;
                                    let mut near = bins[bin_at[ci] as usize..bin_at[ci + 1] as usize].iter().map(|&ti| shells[ti as usize]);
                                    crease.seam = near.next().is_some_and(|first| near.any(|s| s != first));
                                }
                                if rank == 2 && crease.dir != Vec3::ZERO {
                                    out.creases.push(crease);
                                } else if rank == 3 && x.cmpge(cell).all() && x.cmple(cell + Vec3::ONE).all() {
                                    held = true;
                                    on_crease = true;
                                    lat_p = x + bisector * (crease.out * crease.amount * CREASE_RADIUS * fillet_depth(crease.bend));
                                }
                            }
                        } else {
                            on_crease = rank >= 2;
                            lat_p = x.clamp(cell - Vec3::splat(SHARP_REACH), cell + Vec3::splat(1.0 + SHARP_REACH));
                        }
                        best = nearest(lat_p);
                    }
                    let (d2, ti, q, w) = best;
                    // A triangle that crosses into another shell is only snapped to where it is still in the open.
                    let buried_q = burial.as_ref().is_some_and(|b| {
                        b.0[ti as usize] == Skin::Straddles && {
                            let [t0, t1, t2] = tris[ti as usize].map(|v| pos[v as usize]);
                            let nn = (t1 - t0).cross(t2 - t0).normalize_or_zero() * if flip { -size * BURIED_STEP } else { size * BURIED_STEP };
                            b.1.at((q + grid.lo.as_vec3()) * size + nn).abs() > 0.5
                        }
                    });
                    let step = if d2 > 2.25 || buried_q || held { Vec3::ZERO } else { (q - lat_p).clamp_length_max(SNAP) };
                    out.at[(cz * B + cy) * B + cx] = out.pos.len() as u16;
                    // The points of a crease lie on a line, so a quad round a lattice edge it crosses has all four on it and no area, and which way its halves
                    // face is the noise in the last digit (a half facing away is drawn as a back face, a grey patch). A step towards the cell's middle, a
                    // fiftieth of the way, makes the four a parallelogram the way the lattice has them, so every half faces outwards.
                    let mut at = lat_p + step;
                    if on_crease {
                        at += CREASE_SPREAD * (cell + Vec3::splat(0.5) - at);
                    }
                    out.pos.push((at + grid.lo.as_vec3()) * size);
                    out.carry.push(Carry { tri: ti, bary: w });
                    out.ridge.push(held);
                }
            }
        }
        let n = done.fetch_add(1, Ordering::Relaxed) + 1;
        if n % 256 == 0 {
            (ctl.say)(0.66 + 0.14 * n as f32 / nb as f32);
        }
        (out, pinched)
    };
    let (mut cells, pinched): (Vec<Cells>, Vec<Vec<IVec3>>) = (0..nb).into_par_iter().map(|bi| make_cells(bi, &dist, &which, false)).unzip();
    ctl.check()?;
    // Where two sheets of the scan touch (lids, lips, toes) the field is turned so they join, and the blocks that changed are made again.
    let pinched: Vec<IVec3> = pinched.into_iter().flatten().collect();
    if !pinched.is_empty() {
        let again = repair_field(&mut dist, &table, &grid, dims, nb, pinched, rim_triangles(adj, tris, pos.len()).is_empty());
        let fresh: Vec<(usize, Cells)> = again.par_iter().map(|&bi| (bi, make_cells(bi, &dist, &which, false).0)).collect();
        for (bi, c) in fresh {
            cells[bi] = c;
        }
        ctl.check()?;
    }
    // A rounded remesh fits the points of the blocks by a crease (and the blocks round those) to the planes, so the crease is a line of points and
    // not a run of triangles bridging it unevenly; the rest of the surface is as it was made.
    // The creases of a rounded remesh, and the blocks whose points lie beside them (`fillet_profile`).
    let mut creases: Vec<Crease> = Vec::new();
    let mut beside: Vec<usize> = Vec::new();
    if !sharp {
        let bent: Vec<bool> = cells.iter().map(|c| c.bent).collect();
        if bent.iter().any(|&b| b) {
            let mut fit = vec![false; nb];
            for bi in (0..nb).filter(|&bi| bent[bi]) {
                let bc = grid.block_coords(groups[bi].0 as usize);
                for d in 0..27 {
                    let c = bc + IVec3::new(d % 3 - 1, d / 3 % 3 - 1, d / 9 - 1);
                    if c.cmplt(IVec3::ZERO).any() || (c * B as i32).cmpge(dims).any() {
                        continue;
                    }
                    let n = table[grid.block_index(c)];
                    if n != u32::MAX {
                        fit[n as usize] = true;
                    }
                }
            }
            let todo: Vec<usize> = (0..nb).filter(|&bi| fit[bi]).collect();
            let fresh: Vec<(usize, Cells)> = todo.par_iter().map(|&bi| (bi, make_cells(bi, &dist, &which, true).0)).collect();
            for (bi, c) in fresh {
                cells[bi] = c;
            }
            ctl.check()?;
            creases = todo.iter().flat_map(|&bi| cells[bi].creases.iter().copied()).collect();
            beside = todo;
        }
    }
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
    // The outward normal of an old triangle, which is what a new point's surface faces (`cut_through` asks it of a quad that is bent).
    let old_normal = |ti: u32| {
        let [t0, t1, t2] = tris[ti as usize].map(|v| pos[v as usize]);
        (t1 - t0).cross(t2 - t0).normalize_or_zero() * if flip { -1.0 } else { 1.0 }
    };
    let mut moved: std::collections::HashMap<u32, Vec3> = std::collections::HashMap::new();
    if !creases.is_empty() {
        let cell_of = |p: Vec3| (p / (2.0 * size)).floor().as_ivec3();
        let mut hash: std::collections::HashMap<IVec3, Vec<u32>> = std::collections::HashMap::new();
        for (i, c) in creases.iter().enumerate() {
            hash.entry(cell_of(c.at)).or_default().push(i as u32);
        }
        // The nearest crease a point (with its surface facing `n`) is in the plane of, within a voxel and a half along it: how far it is from it (across)
        // and the crease.
        let nearest_crease = |p: Vec3, n: Vec3| -> Option<(f32, &Crease)> {
            let mut best: Option<(f32, &Crease)> = None;
            let home = cell_of(p);
            for d in 0..27 {
                let Some(list) = hash.get(&(home + IVec3::new(d % 3 - 1, d / 3 % 3 - 1, d / 9 - 1))) else { continue };
                for &i in list {
                    let cr = &creases[i as usize];
                    let v = p - cr.at;
                    let e = cr.dir.cross(n).normalize_or_zero();
                    let across = v.dot(e).abs();
                    if v.dot(cr.dir).abs() > 1.5 * size || n.dot(cr.dir).abs() > 0.3 || v.dot(n).abs() > 0.5 * across + 0.2 * size {
                        continue;
                    }
                    if best.map_or(true, |b| across < b.0) {
                        best = Some((across, cr));
                    }
                }
            }
            best
        };
        // The points beside a crease (not on it): where they are, which cell, and the plane they lie in.
        let mut band: Vec<(u32, IVec3)> = Vec::new();
        for &bi in &beside {
            let o = grid.block_coords(groups[bi].0 as usize) * B as i32;
            for ci in 0..B3 {
                let at = cells[bi].at[ci];
                if at == NONE || cells[bi].ridge[at as usize] {
                    continue;
                }
                let i = base[bi] + at as u32;
                let n = old_normal(source[i as usize].tri);
                if nearest_crease(new_pos[i as usize], n).is_some_and(|(across, _)| across < RELAX_REACH * size) {
                    band.push((i, o + IVec3::new((ci % B) as i32, (ci / B % B) as i32, (ci / (B * B)) as i32)));
                }
            }
        }
        // They are moved over their plane towards the middle of their neighbours (the cells beside them that made a point), and put back on the plane
        // they came from, so the rows beside a crease are spaced evenly across it and along it, wherever the lattice fell.
        let slot: std::collections::HashMap<u32, usize> = band.iter().enumerate().map(|(k, b)| (b.0, k)).collect();
        let neighbours: Vec<Vec<u32>> = band
            .iter()
            .map(|&(_, c)| [IVec3::X, IVec3::NEG_X, IVec3::Y, IVec3::NEG_Y, IVec3::Z, IVec3::NEG_Z].iter().filter_map(|&d| point_of(c + d)).collect())
            .collect();
        moved = band.iter().map(|b| (b.0, new_pos[b.0 as usize])).collect();
        let mut cur: Vec<Vec3> = band.iter().map(|b| new_pos[b.0 as usize]).collect();
        let planes: Vec<(Vec3, Vec3)> = band
            .iter()
            .map(|b| {
                let tri = source[b.0 as usize].tri;
                (pos[tris[tri as usize][0] as usize], old_normal(tri))
            })
            .collect();
        for _ in 0..RELAX_ROUNDS {
            let next: Vec<Vec3> = (0..band.len())
                .into_par_iter()
                .map(|k| {
                    if neighbours[k].len() < 2 {
                        return cur[k];
                    }
                    let mean = neighbours[k].iter().map(|j| slot.get(j).map_or(new_pos[*j as usize], |&s| cur[s])).sum::<Vec3>() / neighbours[k].len() as f32;
                    let n = planes[k].1;
                    let step = mean - cur[k];
                    let moved = cur[k] + (step - n * step.dot(n)) * RELAX_STEP;
                    let back = n.dot(moved - planes[k].0);
                    let off = (moved - cur[k]).length();
                    // A point that would have to go far to get back onto its plane is on the other side of the crease from it: it stays.
                    if back.abs() < 0.15 * size && off < 0.5 * size { moved - n * back } else { cur[k] }
                })
                .collect();
            cur = next;
        }
        for (k, b) in band.iter().enumerate() {
            new_pos[b.0 as usize] = cur[k];
        }
        // Then the rows beside the crease are carried onto the fillet.
        for b in &band {
            let p = new_pos[b.0 as usize];
            let n = old_normal(source[b.0 as usize].tri);
            let Some((across, cr)) = nearest_crease(p, n) else { continue };
            let (along, up) = fillet_profile(across / (CREASE_RADIUS * size), cr.bend);
            if along != 0.0 || up != 0.0 {
                new_pos[b.0 as usize] = p + (away(cr, n) * along + n * (up * cr.out)) * (cr.amount * CREASE_RADIUS * size);
            }
        }
    }
    let done = AtomicUsize::new(0);
    let quads: Vec<Vec<[u32; 3]>> = (0..nb)
        .into_par_iter()
        .map(|bi| {
            let mut out: Vec<[u32; 3]> = Vec::new();
            if ctl.stopped() {
                return out;
            }
            let (v, _) = gather(bi, &dist, &which);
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
                            if cut_through(&[a, b, c, d], 0.01 * size * size, &|k| old_normal(source[[q0, q1, q2, q3][k] as usize].tri)) {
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
    // A point carried over its plane or onto the arc may have turned a triangle over, where the lattice put the rows beside a crease close to it or to each other
    // (a back face, which the card draws grey): the points of a triangle facing away from the old surface go back to where the cell put them, twice over.
    for _ in 0..2 {
        if moved.is_empty() {
            break;
        }
        let mut back: Vec<u32> = Vec::new();
        for t in &new_tris {
            if !t.iter().any(|v| moved.contains_key(v)) {
                continue;
            }
            let [a, b, c] = t.map(|v| new_pos[v as usize]);
            let reference = t.iter().map(|&v| old_normal(source[v as usize].tri)).sum::<Vec3>();
            if (b - a).cross(c - a).dot(reference) < 0.0 {
                back.extend(t.iter().filter(|v| moved.contains_key(v)));
            }
        }
        if back.is_empty() {
            break;
        }
        for v in back {
            if let Some(at) = moved.remove(&v) {
                new_pos[v as usize] = at;
            }
        }
    }
    // Where two shells meet, the fillet is widened and evened (`blend_seam`); a mesh of one shell has no such crease and costs nothing.
    let seams: Vec<(Vec3, Vec3)> = creases.iter().filter(|c| c.seam).map(|c| (c.at, c.dir)).collect();
    if !seams.is_empty() {
        let candidates: Vec<u32> = beside.iter().flat_map(|&bi| base[bi]..base[bi] + cells[bi].pos.len() as u32).collect();
        blend_seam(&mut new_pos, &new_tris, &seams, &candidates, size, &|v| old_normal(source[v as usize].tri));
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

    /// Paint on one half of a ball stays on that half through a remesh, and the other half stays bare.
    #[test]
    fn painted_colour_comes_through_a_remesh_on_the_same_side() {
        let m = SculptMesh::icosphere(5, 1.0);
        let red = crate::colour::pack([200, 30, 30, 255]);
        let old: Vec<u32> = m.pos.iter().map(|p| if p.x > 0.0 { red } else { crate::colour::BARE }).collect();
        let out = run(&m, 0.06);
        let new = crate::colour::carry_remesh(&old, &m.tris, &out.source);
        assert_eq!(new.len(), out.pos.len());
        for (p, &c) in out.pos.iter().zip(&new) {
            if p.x > 0.1 {
                assert_eq!(c, red);
            } else if p.x < -0.1 {
                assert_eq!(c, crate::colour::BARE);
            }
        }
    }

    fn run_sharp(m: &SculptMesh, size: f32) -> Remeshed {
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        remesh_opts(&m.pos, &m.tris, &m.adj, size, Sign::Winding, true, &Ctl { say: &say, cancel: &cancel }).unwrap()
    }

    /// The cube of side 2 the tests use: twelve triangles, each far bigger than a voxel.
    fn cube() -> SculptMesh {
        let c = [[-1., -1., -1.], [1., -1., -1.], [1., 1., -1.], [-1., 1., -1.], [-1., -1., 1.], [1., -1., 1.], [1., 1., 1.], [-1., 1., 1.]];
        let pos: Vec<Vec3> = c.iter().map(|p| Vec3::from_array(*p)).collect();
        let tris: Vec<[u32; 3]> = vec![[0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7], [0, 1, 5], [0, 5, 4], [1, 2, 6], [1, 6, 5], [2, 3, 7], [2, 7, 6], [3, 0, 4], [3, 4, 7]];
        SculptMesh::new(pos, tris)
    }

    /// How far a point is from the box of half sides `h` round the origin.
    fn off_box(p: Vec3, h: Vec3) -> f32 {
        let q = p.abs() - h;
        q.max(Vec3::ZERO).length() + q.max_element().min(0.0)
    }

    /// How far a point is from the nearest triangle of a result.
    fn off_result(r: &Remeshed, p: Vec3) -> f32 {
        r.tris.iter().map(|t| closest(p, r.pos[t[0] as usize], r.pos[t[1] as usize], r.pos[t[2] as usize]).2).fold(f32::MAX, f32::min).sqrt()
    }

    /// For a remeshed cube of side 2: how far (the worst) its eight corners, and points along its twelve edges, are from the new
    /// surface, and how far the new points are from the cube's (the surface keeps to the cube's faces).
    fn cube_errors(r: &Remeshed) -> (f32, f32, f32) {
        let mut corner = 0f32;
        let mut edge = 0f32;
        for i in 0..8 {
            let c = Vec3::new(if i & 1 == 0 { -1.0 } else { 1.0 }, if i & 2 == 0 { -1.0 } else { 1.0 }, if i & 4 == 0 { -1.0 } else { 1.0 });
            corner = corner.max(off_result(r, c));
            for axis in 0..3 {
                if c[axis] > 0.0 {
                    continue;
                }
                let mut d = c;
                for k in 1..40 {
                    d[axis] = -1.0 + 2.0 * k as f32 / 40.0;
                    edge = edge.max(off_result(r, d));
                }
            }
        }
        let faces = r.pos.iter().map(|&p| off_box(p, Vec3::ONE).abs()).fold(0.0, f32::max);
        (corner, edge, faces)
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

    /// The scans touch and cross themselves (toes, lips, lids, the stylised figures' overlapping parts), so a cell can have two sheets through
    /// it and the nearest triangle's side can flip between neighbours far from any surface: whatever the voxel size, up to 400 voxels along,
    /// a remesh of each shipped figure has to come out closed with no doubled edge, and the same by the print check's own counters.
    #[test]
    fn the_starters_remesh_closed_and_manifold_at_every_voxel_size() {
        use crate::starters::{Figure, build};
        for f in [Figure::Male, Figure::Female, Figure::MaleStylised, Figure::FemaleStylised, Figure::Child, Figure::Head, Figure::Hand] {
            let m = build(f);
            let (lo, hi) = m.pos.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(a, b), &p| (a.min(p), b.max(p)));
            let longest = (hi - lo).max_element();
            for cells in [48.0, 83.0, 140.0, 190.0, 260.0, 400.0] {
                let r = run(&m, longest / cells);
                let (open, doubled) = edge_problems(&r.tris);
                assert_eq!((open, doubled), (0, 0), "{} at {cells} voxels along: {open} open, {doubled} doubled", f.name());
                if cells > 140.0 {
                    continue;
                }
                let report = crate::printcheck::check(&r.pos, &r.tris, &crate::printcheck::Settings { thin: 0.001, reach: 0.01, crossings: false, walls: false }, &|_| {}, &|| false).unwrap();
                assert!(report.open.is_empty() && report.nonmanifold.is_empty() && report.conflicts.is_empty() && report.pinched.is_empty(), "{} at {cells}: {} open, {} non-manifold, {} conflicts, {} pinched", f.name(), report.open.len(), report.nonmanifold.len(), report.conflicts.len(), report.pinched.len());
            }
        }
    }

    /// Two closed balls put into one mesh that cross each other: the inside is the two together, so the remesh is one closed surface with
    /// nothing of either ball's skin left inside the other, whatever the voxel size.
    #[test]
    fn two_balls_that_cross_remesh_as_their_union() {
        let a = SculptMesh::icosphere(5, 1.0);
        let b = SculptMesh::icosphere(5, 1.0);
        let mut pos = a.pos.clone();
        pos.extend(b.pos.iter().map(|p| *p + Vec3::new(1.0, 0.2, 0.1)));
        let n = a.pos.len() as u32;
        let mut tris: Vec<[u32; 3]> = a.tris.to_vec();
        tris.extend(b.tris.iter().map(|t| [t[0] + n, t[1] + n, t[2] + n]));
        let m = SculptMesh::new(pos, tris);
        for size in [0.11, 0.07, 0.05, 0.031] {
            let r = run(&m, size);
            assert_eq!(edge_problems(&r.tris), (0, 0), "at {size}");
            assert_eq!(euler(&r), 2, "one closed surface at {size}");
            // Less than two balls' worth of skin (they share a lens of it), more than one's.
            let cells = run(&a, size).tris.len();
            assert!(r.tris.len() > cells && r.tris.len() < 2 * cells, "{} triangles against {cells} for one ball", r.tris.len());
        }
    }

    /// A body of radius 1 and a head of radius 0.75 centred at `HEAD`, put into one mesh so each one's skin carries on inside the other's.
    const HEAD: Vec3 = Vec3::new(0.0, 1.2, 0.2);

    fn body_and_head() -> SculptMesh {
        body_and_head_at(HEAD)
    }

    fn body_and_head_at(head: Vec3) -> SculptMesh {
        let a = SculptMesh::icosphere(5, 1.0);
        let b = SculptMesh::icosphere(5, 0.75);
        let mut pos = a.pos.clone();
        pos.extend(b.pos.iter().map(|p| *p + head));
        let n = a.pos.len() as u32;
        let mut tris: Vec<[u32; 3]> = a.tris.to_vec();
        tris.extend(b.tris.iter().map(|t| [t[0] + n, t[1] + n, t[2] + n]));
        SculptMesh::new(pos, tris)
    }

    /// Signed distance to the two balls' union (negative inside).
    fn union_sdf(p: Vec3) -> f32 {
        (p.length() - 1.0).min((p - HEAD).length() - 0.75)
    }

    fn run_with(m: &SculptMesh, size: f32, sharp: bool) -> Remeshed {
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        remesh_opts(&m.pos, &m.tris, &m.adj, size, Sign::Winding, sharp, &Ctl { say: &say, cancel: &cancel }).unwrap()
    }

    /// The worst distance (in voxels) of a point of the remesh from the union's surface, how many are over a quarter of a voxel off it, and
    /// the worst distance of the points within two voxels of the crease circle (where the balls meet).
    fn union_report(r: &Remeshed, size: f32) -> (f32, usize, f32) {
        let mut worst = 0f32;
        let mut over = 0;
        let mut worst_crease = 0f32;
        for &p in &r.pos {
            let off = union_sdf(p).abs() / size;
            worst = worst.max(off);
            over += (off > 0.25) as usize;
            // On the crease the two spheres are equally far from the point.
            if ((p.length() - 1.0) - ((p - HEAD).length() - 0.75)).abs() < 2.0 * size {
                worst_crease = worst_crease.max(off);
            }
        }
        (worst, over, worst_crease)
    }

    /// Two balls that cross, one mesh: the remesh's points lie on the union's surface, crease included, with the skin each ball has inside the other
    /// left out of the field (otherwise the points near the crease are pulled in towards it at random and the band along it is ragged).
    #[test]
    fn the_crease_of_two_merged_balls_lies_on_the_unions_surface() {
        let m = body_and_head();
        for size in [0.04f32, 0.07] {
            for sharp in [false, true] {
                let r = run_with(&m, size, sharp);
                let (worst, over, crease) = union_report(&r, size);
                println!("size {size} sharp {sharp}: {} points, worst {worst:.3} voxel, {over} over a quarter, worst by the crease {crease:.3}", r.pos.len());
                // Before the buried skin was left out: worst 0.04 and 0.26 voxel rounded, 0.47 and 0.50 sharp, with 0, 2, 8 and 26 points over a quarter.
                // Rounded, the crease is a fillet a few voxels wide (`blend_seam`), up to 0.65 of a voxel off the union's surface (a fillet a voxel in radius was up to 0.3, the mean
                // was up to 0.2 off); sharp, the fit lands on it.
                if sharp {
                    assert_eq!(over, 0, "{over} points over a quarter of a voxel off the union at {size}, sharp {sharp}");
                }
                assert!(worst < if sharp { 0.05 } else { 0.75 }, "worst {worst} voxel at {size}, sharp {sharp}");
                assert!(crease < if sharp { 0.05 } else { 0.75 }, "worst by the crease {crease} voxel at {size}, sharp {sharp}");
                assert_eq!(edge_problems(&r.tris), (0, 0), "at {size}, sharp {sharp}");
                assert_eq!(euler(&r), 2, "one closed surface at {size}, sharp {sharp}");
            }
        }
    }

    /// The circle where the two balls' skins meet: a point of it for each of `n` angles round.
    fn crease_circle(n: usize) -> Vec<Vec3> {
        let len = HEAD.length();
        let u = HEAD / len;
        let d = (1.0 + len * len - 0.75 * 0.75) / (2.0 * len);
        let r = (1.0 - d * d).sqrt();
        let v = u.cross(Vec3::X).normalize();
        let w = u.cross(v);
        (0..n).map(|i| { let a = i as f32 / n as f32 * std::f32::consts::TAU; u * d + (v * a.cos() + w * a.sin()) * r }).collect()
    }

    /// How far (in voxels) the remesh's nearest point is from the worst of 360 places round the crease circle, and the deepest (in voxels) that
    /// any point within a voxel of the circle lies inside the union.
    fn ring_report(r: &Remeshed, size: f32) -> (f32, f32) {
        let ring = crease_circle(360);
        let gap = ring.iter().map(|&c| r.pos.iter().map(|&p| (p - c).length()).fold(f32::MAX, f32::min)).fold(0f32, f32::max) / size;
        let deepest = r.pos.iter().filter(|&&p| ring.iter().any(|&c| (p - c).length() < size)).map(|&p| -union_sdf(p) / size).fold(0f32, f32::max);
        (gap, deepest)
    }

    /// Along the crease the points lie on the union's surface (no point of the band beside the circle sinks in), and with `sharp` on, the circle
    /// itself is followed: some point is within half a voxel of every place round it, where the rounded remesh stays up to about a voxel off.
    #[test]
    fn the_crease_circle_of_two_merged_balls_is_followed_smoothly() {
        let m = body_and_head();
        for size in [0.04f32, 0.07] {
            for sharp in [false, true] {
                let (gap, deepest) = ring_report(&run_with(&m, size, sharp), size);
                println!("size {size} sharp {sharp}: nearest point to the worst place on the circle {gap:.3} voxel, deepest inside within a voxel of it {deepest:.3}");
                // Before: the deepest was 0.04 and 0.26 rounded, 0.47 and 0.50 sharp; the gap 0.83 and 1.02 rounded, 0.55 and 0.75 sharp.
                assert!(deepest < if sharp { 0.05 } else { 0.25 }, "a point {deepest} voxel inside the union by the crease at {size}, sharp {sharp}");
                assert!(gap < if sharp { 0.7 } else { 1.25 }, "{gap} voxel from the circle at {size}, sharp {sharp}");
            }
        }
    }

    /// What the seam of two merged balls is like, in voxels (`seam_report`).
    struct Seam {
        /// Edges whose two triangles face more than a right angle apart, and of those the ones where neither triangle is under a hundredth of a
        /// voxel squared (the others are slivers: four points along the crease, a strip with no area to show anything).
        folded: usize,
        folded_real: usize,
        /// Edges bent over 60 degrees more than two voxels from the crease circle, where the union's surface is smooth.
        bent_off: usize,
        /// The standard deviation, and the worst minus the best, of the distance from 360 places round the crease circle to the remesh.
        spread: f32,
        range: f32,
        /// The sawtooth: the root mean square, and the worst, of that distance against the mean of those within two voxels along the circle (the
        /// crease bends from 30 to 87 degrees round it, and the fillet's depth with it, so it is what changes faster than that which is ragged).
        rough: f32,
        rough_max: f32,
        /// Triangles within two voxels of the circle with an angle under 15 degrees.
        thin: usize,
        /// The angle (degrees) between the faces either side of an edge between a voxel and a fifth and three and a half voxels from the circle (beside the fillet, where the union is smooth): the mean, the 95th percentile and the worst.
        /// Where the clay is smooth it is a few degrees, and the small flat facets and short spikes beside the fillet are what raise the top of it.
        facet_mean: f32,
        facet_p95: f32,
        facet_max: f32,
        /// The cut across the fillet at 180 places round the circle (a plane through the place, square to the circle), as a run of straight segments within
        /// three voxels of it: the most any one corner of the run turns (degrees), averaged over the places and the worst place, and the same for the
        /// biggest share of the run's whole turn that one corner takes. A fillet the lattice can follow spreads the turn over its corners evenly.
        cut_turn_mean: f32,
        cut_turn_max: f32,
        cut_share_mean: f32,
        /// The scallops: the surface's normal (the corners' normals blended at the nearest point) against the union's at places a half to three voxels either
        /// side of the circle (on each ball, measured along it), at 720 places round it: the angle between them (degrees) against its running mean over two voxels along the circle, as the root mean square and the worst
        /// over every offset (the fillet cuts the corner, so the angle itself is mostly steady; a bump about each voxel is what this picks out).
        scallop_rms: f32,
        scallop_max: f32,
        /// The mean of the distance (in voxels) from the circle to the surface, which is how far the fillet cuts the corner off the union.
        depth_mean: f32,
    }

    /// The scallop figures (see `Seam::scallop_rms`): `(root mean square, worst)`.
    fn scallops(r: &Remeshed, size: f32) -> (f32, f32) {
        let mut vn = vec![Vec3::ZERO; r.pos.len()];
        for t in &r.tris {
            let [a, b, c] = t.map(|i| r.pos[i as usize]);
            let n = (b - a).cross(c - a);
            for &i in t {
                vn[i as usize] += n;
            }
        }
        let ring = crease_circle(720);
        let near: Vec<[u32; 3]> = r.tris.iter().copied().filter(|t| {
            let m = (r.pos[t[0] as usize] + r.pos[t[1] as usize] + r.pos[t[2] as usize]) / 3.0;
            ring.iter().step_by(6).any(|&c| (m - c).length() < 5.0 * size)
        }).collect();
        let n = ring.len();
        let w = ((2.0 * size / (ring[1] - ring[0]).length()).round() as usize).max(2);
        let (mut sum, mut count, mut worst) = (0f32, 0usize, 0f32);
        for head in [false, true] {
            for s in [0.5f32, 1.0, 1.5, 2.0, 3.0] {
                let err: Vec<f32> = (0..n).into_par_iter().map(|k| {
                    let c = ring[k];
                    let t = (ring[(k + 1) % n] - ring[(k + n - 1) % n]).normalize();
                    let (n1, n2) = (c.normalize(), (c - HEAD).normalize());
                    let (q, exact) = if head {
                        let e = t.cross(n2).normalize();
                        let e = if e.dot(n1) > 0.0 { e } else { -e };
                        let d = ((c - HEAD) + e * s * size).normalize();
                        (HEAD + d * 0.75, d)
                    } else {
                        let e = t.cross(n1).normalize();
                        let e = if e.dot(n2) > 0.0 { e } else { -e };
                        let d = (c + e * s * size).normalize();
                        (d, d)
                    };
                    let mut best = (f32::MAX, [0.0f32; 3], [0u32; 3]);
                    for t in &near {
                        let (_, bary, d2, _) = closest(q, r.pos[t[0] as usize], r.pos[t[1] as usize], r.pos[t[2] as usize]);
                        if d2 < best.0 {
                            best = (d2, bary, *t);
                        }
                    }
                    let mine = (vn[best.2[0] as usize] * best.1[0] + vn[best.2[1] as usize] * best.1[1] + vn[best.2[2] as usize] * best.1[2]).normalize_or_zero();
                    mine.dot(exact).clamp(-1.0, 1.0).acos().to_degrees()
                }).collect();
                let resid: Vec<f32> = (0..n).map(|i| err[i] - (0..=2 * w).map(|k| err[(i + n + k - w) % n]).sum::<f32>() / (2 * w + 1) as f32).collect();
                sum += resid.iter().map(|d| d * d).sum::<f32>();
                count += n;
                worst = worst.max(resid.iter().fold(0f32, |a, d| a.max(d.abs())));
            }
        }
        ((sum / count as f32).sqrt(), worst)
    }

    /// The cuts across the fillet (see `Seam::cut_turn_mean`): `(mean over places of the worst corner's turn, the worst of those, the mean share)`.
    fn cut_turns(r: &Remeshed, size: f32) -> (f32, f32, f32) {
        let ring = crease_circle(180);
        let near: Vec<usize> = (0..r.tris.len()).filter(|&i| {
            let t = r.tris[i];
            let m = (r.pos[t[0] as usize] + r.pos[t[1] as usize] + r.pos[t[2] as usize]) / 3.0;
            ring.iter().any(|&c| (m - c).length() < 4.0 * size)
        }).collect();
        let axis = HEAD.normalize();
        let (mut sum, mut worst, mut share_sum, mut count) = (0f32, 0f32, 0f32, 0);
        for (k, &c) in ring.iter().enumerate() {
            let next = ring[(k + 1) % ring.len()];
            let tangent = (next - c).normalize();
            let radial = tangent.cross(axis).normalize();
            let bis = (c.normalize() + (c - HEAD).normalize()).normalize();
            let centre = c - bis * 3.0 * size;
            let flat = |q: Vec3| ((q - c).dot(axis), (q - c).dot(radial));
            let mut segs: Vec<(f32, (f32, f32), (f32, f32))> = Vec::new();
            for &i in &near {
                let t = r.tris[i];
                let q = t.map(|v| r.pos[v as usize]);
                let h = q.map(|x| (x - c).dot(tangent));
                let mut ends: Vec<Vec3> = Vec::new();
                for e in 0..3 {
                    let (a, b) = (e, (e + 1) % 3);
                    if (h[a] < 0.0) != (h[b] < 0.0) {
                        ends.push(q[a] + (q[b] - q[a]) * (h[a] / (h[a] - h[b])));
                    }
                }
                if ends.len() == 2 && ends.iter().all(|e| (*e - c).length() < 3.0 * size) {
                    let (p0, p1) = (flat(ends[0]), flat(ends[1]));
                    let mid = flat((ends[0] + ends[1]) * 0.5);
                    let o = flat(centre);
                    segs.push(((mid.1 - o.1).atan2(mid.0 - o.0), p0, p1));
                }
            }
            // (A cut through the sliver of a triangle is a few hundredths of a voxel long and points anywhere: not a corner of the surface.)
            segs.retain(|s| ((s.2 .0 - s.1 .0).powi(2) + (s.2 .1 - s.1 .1).powi(2)).sqrt() > 0.25 * size);
            segs.sort_by(|a, b| a.0.total_cmp(&b.0));
            let dirs: Vec<(f32, f32)> = segs.iter().map(|s| {
                let d = (s.2 .0 - s.1 .0, s.2 .1 - s.1 .1);
                let l = (d.0 * d.0 + d.1 * d.1).sqrt().max(1e-9);
                (d.0 / l, d.1 / l)
            }).collect();
            // A segment's two ends are in no order: turn them to run on the way the cut goes (by the angle round the centre).
            let dirs: Vec<(f32, f32)> = dirs.iter().zip(&segs).map(|(d, s)| {
                let o = flat(centre);
                let cross = (s.1 .0 - o.0) * (s.2 .1 - o.1) - (s.1 .1 - o.1) * (s.2 .0 - o.0);
                if cross >= 0.0 { *d } else { (-d.0, -d.1) }
            }).collect();
            let turns: Vec<f32> = dirs.windows(2).map(|w| (w[0].0 * w[1].1 - w[0].1 * w[1].0).atan2(w[0].0 * w[1].0 + w[0].1 * w[1].1).to_degrees().abs()).collect();
            if turns.len() < 3 {
                continue;
            }
            let top = turns.iter().cloned().fold(0f32, f32::max);
            let total: f32 = turns.iter().sum();
            sum += top;
            worst = worst.max(top);
            share_sum += top / total.max(1e-3);
            count += 1;
        }
        (sum / count.max(1) as f32, worst, share_sum / count.max(1) as f32)
    }

    fn seam_report(r: &Remeshed, size: f32) -> Seam {
        let ring = crease_circle(360);
        let near_ring = |p: Vec3| ring.iter().map(|&c| (p - c).length()).fold(f32::MAX, f32::min);
        let cross = |t: [u32; 3]| (r.pos[t[1] as usize] - r.pos[t[0] as usize]).cross(r.pos[t[2] as usize] - r.pos[t[0] as usize]);
        let mut seen: HashMap<(u32, u32), (Vec3, f32)> = HashMap::new();
        let mut seam = Seam { folded: 0, folded_real: 0, bent_off: 0, spread: 0.0, range: 0.0, rough: 0.0, rough_max: 0.0, thin: 0, facet_mean: 0.0, facet_p95: 0.0, facet_max: 0.0, cut_turn_mean: 0.0, cut_turn_max: 0.0, cut_share_mean: 0.0, scallop_rms: 0.0, scallop_max: 0.0, depth_mean: 0.0 };
        let mut facets: Vec<f32> = Vec::new();
        for &t in r.tris.iter() {
            let (n, area) = (cross(t).normalize_or_zero(), cross(t).length() * 0.5 / (size * size));
            let [a, b, c] = t.map(|i| r.pos[i as usize]);
            if near_ring((a + b + c) / 3.0) < 2.0 * size {
                let angle = |p: Vec3, q: Vec3, s: Vec3| (q - p).normalize_or_zero().dot((s - p).normalize_or_zero()).clamp(-1.0, 1.0).acos().to_degrees();
                seam.thin += (angle(a, b, c).min(angle(b, c, a)).min(angle(c, a, b)) < 15.0) as usize;
            }
            for k in 0..3 {
                let (i, j) = (t[k], t[(k + 1) % 3]);
                if let Some(&(m, other)) = seen.get(&(j, i)) {
                    let d = n.dot(m);
                    seam.folded += (d < 0.0) as usize;
                    seam.folded_real += (d < 0.0 && area.min(other) >= 0.01) as usize;
                    seam.bent_off += (d < 0.5 && near_ring((r.pos[i as usize] + r.pos[j as usize]) * 0.5) > 2.0 * size) as usize;
                    if d > 0.0 && area.min(other) >= 0.01 && { let nr = near_ring((r.pos[i as usize] + r.pos[j as usize]) * 0.5); nr > 1.2 * size && nr < 3.5 * size } {
                        facets.push(d.clamp(-1.0, 1.0).acos().to_degrees());
                    }
                }
                seen.insert((i, j), (n, area));
            }
        }
        let depth: Vec<f32> = ring
            .iter()
            .map(|&c| r.tris.iter().map(|&t| closest(c, r.pos[t[0] as usize], r.pos[t[1] as usize], r.pos[t[2] as usize]).2).fold(f32::MAX, f32::min).sqrt() / size)
            .collect();
        let n = depth.len();
        let mean = depth.iter().sum::<f32>() / n as f32;
        seam.depth_mean = mean;
        let (rms, top) = scallops(r, size);
        seam.scallop_rms = rms;
        seam.scallop_max = top;
        seam.spread = (depth.iter().map(|d| (d - mean) * (d - mean)).sum::<f32>() / n as f32).sqrt();
        seam.range = depth.iter().cloned().fold(f32::MIN, f32::max) - depth.iter().cloned().fold(f32::MAX, f32::min);
        let w = ((2.0 * size / (ring[1] - ring[0]).length()).round() as usize).max(2);
        let resid: Vec<f32> = (0..n).map(|i| depth[i] - (0..=2 * w).map(|k| depth[(i + n + k - w) % n]).sum::<f32>() / (2 * w + 1) as f32).collect();
        seam.rough = (resid.iter().map(|d| d * d).sum::<f32>() / n as f32).sqrt();
        seam.rough_max = resid.iter().fold(0f32, |a, d| a.max(d.abs()));
        let (cut_mean, cut_max, share) = cut_turns(r, size);
        seam.cut_turn_mean = cut_mean;
        seam.cut_turn_max = cut_max;
        seam.cut_share_mean = share;
        facets.sort_by(|a, b| a.total_cmp(b));
        if !facets.is_empty() {
            seam.facet_mean = facets.iter().sum::<f32>() / facets.len() as f32;
            seam.facet_p95 = facets[(facets.len() * 95 / 100).min(facets.len() - 1)];
            seam.facet_max = facets[facets.len() - 1];
        }
        seam
    }

    /// In the app the grey patches along the sharp seam were back faces: with the points of a crease all on one line, a quad round a lattice edge it
    /// crosses has four points on that line and no area, which way its two halves face is the noise in the last digits, and the card draws a half
    /// facing away in grey (its shader has no cull and shades the back differently). 100 triangles within three voxels of the crease circle faced
    /// away at 0.04 sharp (37 at 0.07), 28 rounded at 0.04; the points of a crease are now moved a fiftieth of the way to the middle of their cell
    /// (`CREASE_SPREAD`, at most 0.017 of a voxel off the crease), which makes the four a parallelogram the way the lattice has them: 6 and 4 sharp
    /// (2 with an area over 0.01 voxel squared at 0.04: a strip whose points cross), none rounded.
    #[test]
    fn next_to_no_triangle_at_the_seam_of_two_merged_balls_faces_away() {
        let m = body_and_head();
        for (size, sharp, most, most_real) in [(0.04f32, false, 0, 0), (0.07, false, 0, 0), (0.04, true, 8, 2), (0.07, true, 6, 0)] {
            let (all, real) = faces_away(&run_with(&m, size, sharp), size, 3.0);
            println!("size {size} sharp {sharp}: {all} faces away, {real} over 0.01 voxel squared");
            assert!(all <= most && real <= most_real, "{all} faces away, {real} with some area, at {size}, sharp {sharp}");
        }
    }

    /// Prints the seam's numbers for both modes at both sizes: `cargo test --release seam_numbers -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn seam_numbers() {
        let m = body_and_head();
        for size in [0.04f32, 0.07] {
            for sharp in [false, true] {
                let r = run_with(&m, size, sharp);
                let s = seam_report(&r, size);
                let (worst, over, _) = union_report(&r, size);
                println!(
                    "size {size} sharp {sharp}: folded {} ({} over a hundredth of a voxel squared), bent off the crease {}, depth spread {:.3} range {:.3}, sawtooth {:.3} worst {:.3}, thin {}, facets mean {:.1} p95 {:.1} max {:.1} degrees, cut corner mean {:.1} worst {:.1} share {:.2}, scallop rms {:.2} worst {:.2} degrees, fillet depth mean {:.3} voxel, worst off the union {worst:.3} ({over} over a quarter), {} triangles",
                    s.folded, s.folded_real, s.bent_off, s.spread, s.range, s.rough, s.rough_max, s.thin, s.facet_mean, s.facet_p95, s.facet_max, s.cut_turn_mean, s.cut_turn_max, s.cut_share_mean, s.scallop_rms, s.scallop_max, s.depth_mean, r.tris.len()
                );
            }
        }
    }

    /// With Keep sharp edges the points sit on the crease, so a quad round a lattice edge the crease crosses has three or four points along a line, and
    /// cut along the shorter diagonal that is a sliver, or folds. Before the cut looked at that, the two merged balls had 8 and 10 edges whose triangles
    /// face more than a right angle apart that were not slivers (at 0.04 and 0.07); now 8 and 2 (the four that stay at 0.04 are strips a few hundredths
    /// of a voxel across, a half of each under 0.05 of a voxel squared), and none bent off the crease. Trying to take them out by putting the points of
    /// such a strip back to where the mean puts them moved the corner points of a cube, and points of the figures over a voxel off, so it is not done.
    #[test]
    fn the_sharp_seam_of_two_merged_balls_has_next_to_no_folded_triangles() {
        let m = body_and_head();
        for (size, most) in [(0.04f32, 8), (0.07, 4)] {
            let s = seam_report(&run_with(&m, size, true), size);
            println!("size {size}: {} edges folded, {} of them over a hundredth of a voxel squared, {} bent off the crease", s.folded, s.folded_real, s.bent_off);
            assert!(s.folded_real <= most, "{} folded edges with some area at {size}", s.folded_real);
            assert_eq!(s.bent_off, 0, "edges bent over 60 degrees away from the crease at {size}");
        }
    }

    /// Rounded, the mean of where the surface crosses a cell's edges puts no point on a crease between two balls, the points near it snap to one side
    /// or the other, and triangles bridge it unevenly: a sawtooth of triangles standing off the clay, about 1.4 voxels long (it measures 0.10 and 0.11 of
    /// a voxel by the root mean square of the depth against its running mean, 0.29 and 0.30 at worst). Fitting the crease's cells to the old planes and
    /// holding their points 0.4 of a voxel off it made that 0.02 and 0.025, but the cells either side of the crease landed on the one line in pairs, so the
    /// fillet was a hard line in the shading with a row of slivers along it, and the rows beside it sat at distances the lattice chose: small flat
    /// facets and spikes a voxel long (140 and 54 thin triangles within two voxels of the circle, faces up to 16 degrees apart between one voxel and
    /// three and a half from it where the union is smooth, 6 and 0 folded edges). The cells now keep their means and the rows within two and a half
    /// voxels of the crease are spread evenly over their planes and carried onto one circle a voxel in radius (`fillet_profile`): 14 and 9 thin
    /// triangles, the faces at most 7.6 and 8.0 degrees apart (the 95th percentile 2.7 and 4.6, as the sharp remesh's are), no folded edge, for a sawtooth
    /// of 0.034 and 0.048 (a chord of the arc where the point rows leave a gap, which a hard line had none of) and a depth that varies by 0.045 and 0.058.
    /// A fillet a voxel wide still has only a row or two of points across it, so it followed the lattice (a bump about every voxel along the seam, see
    /// `the_seam_of_two_merged_balls_has_no_scallops`); the points within three voxels of where two shells meet are now smoothed (`blend_seam`), which
    /// makes the fillet about three voxels wide: no thin triangle, the sawtooth 0.024 and 0.028 (worst 0.054 and 0.076), a depth that varies by 0.057 and 0.053, and
    /// faces beside it up to 15 degrees apart (the 95th percentile 9 degrees, since the arc is now wide enough to turn that much between one voxel's edges).
    #[test]
    fn the_rounded_seam_of_two_merged_balls_is_an_even_fillet() {
        let m = body_and_head();
        for size in [0.04f32, 0.07] {
            let r = run_with(&m, size, false);
            let s = seam_report(&r, size);
            println!(
                "size {size}: sawtooth {:.3} worst {:.3}, depth spread {:.3} range {:.3}, {} thin, {} folded ({} with area), faces beside the fillet {:.1} mean {:.1} p95 {:.1} worst degrees apart",
                s.rough, s.rough_max, s.spread, s.range, s.thin, s.folded, s.folded_real, s.facet_mean, s.facet_p95, s.facet_max
            );
            assert!(s.rough < 0.04, "sawtooth {} of a voxel at {size}", s.rough);
            assert!(s.rough_max < 0.1, "worst {} of a voxel off the running mean at {size}", s.rough_max);
            assert!(s.spread < 0.075, "the fillet's depth varies by {} of a voxel at {size}", s.spread);
            assert_eq!(s.folded, 0, "{} folded edges at {size}", s.folded);
            assert!(s.thin <= 4, "{} thin triangles by the crease at {size}", s.thin);
            assert!(s.facet_p95 < 11.0 && s.facet_max < 18.0, "faces beside the fillet up to {} degrees apart ({} at the 95th percentile) at {size}", s.facet_max, s.facet_p95);
            assert_eq!(s.bent_off, 0);
            assert_eq!(edge_problems(&r.tris), (0, 0));
            assert_eq!(euler(&r), 2);
        }
    }

    /// The rounded seam used to scallop: a fillet a voxel wide has a row or two of points across it, so the shading followed the lattice, a bump about
    /// every voxel along the seam (the surface's normal, a half to three voxels either side of the circle on each ball, strays from its running mean over
    /// two voxels along the circle by 2.4 and 2.2 degrees by the root mean square, 10.9 and 13.8 at worst, at 0.04 and 0.07). The points within three voxels of the
    /// seam are smoothed (`blend_seam`), which makes the fillet about three voxels wide and takes it to 1.0 and 1.1 degrees, 5.0 and 4.5 at worst, at the cost
    /// of cutting the corner off the union deeper: the fillet's depth at the circle was 0.43 of a voxel and is 0.81 and 0.75 (the points are at most 0.63 and 0.60 off the union).
    /// A mesh of one shell, and a sharp remesh, have no such band.
    #[test]
    fn the_seam_of_two_merged_balls_has_no_scallops() {
        let m = body_and_head();
        for size in [0.04f32, 0.07] {
            let r = run_with(&m, size, false);
            let (rms, worst) = scallops(&r, size);
            let s = seam_report(&r, size);
            println!("size {size}: scallops {rms:.2} degrees by the root mean square, {worst:.2} at worst; fillet depth {:.3} voxel", s.depth_mean);
            assert!(rms < 1.4, "the normal strays {rms} degrees from its running mean along the seam at {size}");
            assert!(worst < 6.5, "worst {worst} degrees at {size}");
            assert!(s.depth_mean > 0.5 && s.depth_mean < 1.0, "the fillet cuts the corner {} of a voxel at {size}", s.depth_mean);
            let faced = faces_away(&r, size, 4.0);
            assert_eq!(faced, (0, 0), "faces turned away by the seam at {size}");
        }
    }

    /// A smooth surface is not fitted: a ball has no cell with a bend in it at 0.04 and 0.07, so no block takes the fit's cost and every point is
    /// where the mean (snapped) put it, on the sphere to a hundredth of a voxel.
    #[test]
    fn a_ball_is_not_fitted_and_stays_on_its_sphere() {
        let m = SculptMesh::icosphere(5, 1.0);
        for size in [0.04f32, 0.07] {
            let r = run(&m, size);
            let worst = r.pos.iter().map(|p| (p.length() - 1.0).abs()).fold(0f32, f32::max) / size;
            assert!(worst < 0.02, "worst {worst} of a voxel off the sphere at {size}");
        }
    }

    /// A quad of three points along a line (a crease's, with Keep sharp edges) cut along its shorter diagonal is a sliver and is cut the other way; a
    /// dart (a point pushed in past the line of the two beside it) is cut along the diagonal inside it, which can be the longer.
    #[test]
    fn a_quad_is_cut_so_that_neither_half_is_a_sliver_or_folded() {
        let up = |_: usize| Vec3::Z;
        let v = |x: f32, y: f32| Vec3::new(x, y, 0.0);
        // Points 0, 1 and 2 nearly in line: 0 to 2 is the shorter diagonal and leaves a sliver 0, 1, 2.
        assert!(!cut_through(&[v(0.0, 0.0), v(1.0, 0.05), v(2.0, 0.0), v(1.0, 3.0)], 1e-4, &up));
        // A square: the shorter diagonal (a tie goes to the first).
        assert!(cut_through(&[v(0.0, 0.0), v(1.0, 0.0), v(1.0, 1.0), v(0.0, 1.0)], 1e-4, &up));
        // A dart: point 2 is in past the line from 1 to 3, so the diagonal 1 to 3 (the shorter) lies outside and folds; 0 to 2 is inside.
        assert!(cut_through(&[v(0.0, 0.0), v(3.0, -0.9), v(2.5, 0.0), v(3.0, 0.9)], 1e-4, &up));
    }

    /// The triangles within `reach` voxels of the crease circle that face away (over 78 degrees from the bisector of the two balls' normals there).
    /// Returns how many, and how many of those have an area over 0.01 voxel squared. The card draws such a face as a back face
    /// (grey, the clay's colour gone), whatever its point normals say.
    fn faces_away(r: &Remeshed, size: f32, reach: f32) -> (usize, usize) {
        let ring = crease_circle(720);
        let (mut all, mut real) = (0, 0);
        for t in r.tris.iter() {
            let [a, b, c] = t.map(|i| r.pos[i as usize]);
            let mid = (a + b + c) / 3.0;
            if ring.iter().map(|&q| (mid - q).length()).fold(f32::MAX, f32::min) / size > reach {
                continue;
            }
            let cr = (b - a).cross(c - a);
            let f = cr.normalize_or_zero();
            let (n1, n2) = (mid.normalize(), (mid - HEAD).normalize());
            if f.dot((n1 + n2).normalize()) < 0.2 {
                all += 1;
                real += (cr.length() * 0.5 / (size * size) >= 0.01) as usize;
            }
        }
        (all, real)
    }

    /// The skin inside the other ball is found (a third of a ball's skin and more, with some that crosses the crease), and a mesh of one shell, or of
    /// shells that do not meet, has none and builds no tree.
    #[test]
    fn buried_skin_is_found_only_where_shells_overlap() {
        let m = body_and_head();
        let (skin, _, _) = bury(&m.pos, &m.tris, 0.04, false).expect("two balls that cross have skin inside each other");
        let count = |k: Skin| skin.iter().filter(|&&s| s == k).count();
        let (exposed, straddles, buried) = (count(Skin::Exposed), count(Skin::Straddles), count(Skin::Buried));
        println!("{exposed} exposed, {straddles} straddling, {buried} buried of {}", skin.len());
        assert!(buried > skin.len() / 10 && straddles > 0 && straddles < buried / 4, "{exposed} exposed, {straddles} straddling, {buried} buried");
        // The head's skin all faces the same way as the body's, whichever way round the mesh is turned.
        let turned: Vec<[u32; 3]> = m.tris.iter().map(|t| [t[0], t[2], t[1]]).collect();
        let (again, _, _) = bury(&m.pos, &turned, 0.04, true).unwrap();
        assert_eq!(again, skin);
        let one = SculptMesh::icosphere(5, 1.0);
        assert!(bury(&one.pos, &one.tris, 0.04, false).is_none(), "one shell");
        let apart = body_and_head_at(Vec3::new(0.0, 3.0, 0.0));
        assert!(bury(&apart.pos, &apart.tris, 0.04, false).is_none(), "two shells that do not meet");
        // Boxes that meet but balls that do not touch: nothing is inside anything.
        let close = body_and_head_at(Vec3::new(1.3, 1.3, 0.0));
        assert!(bury(&close.pos, &close.tris, 0.04, false).is_none(), "balls whose boxes meet but whose skins do not");
    }

    /// What the new points carry (the mask, colour and face sets come across by it) is never the skin inside the other ball, and is the index in the
    /// mesh as it was.
    #[test]
    fn the_new_points_of_two_merged_balls_carry_exposed_skin() {
        let m = body_and_head();
        let (skin, _, _) = bury(&m.pos, &m.tris, 0.04, false).unwrap();
        for sharp in [false, true] {
            let r = run_with(&m, 0.04, sharp);
            let on_buried = r.source.iter().filter(|c| skin[c.tri as usize] == Skin::Buried).count();
            assert_eq!(on_buried, 0, "{on_buried} of {} points carry buried skin, sharp {sharp}", r.source.len());
        }
    }

    /// Time of a remesh of the two merged balls (the least of ten runs), rounded and sharp, at 0.04: `cargo test --release two_merged_balls_timing -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn two_merged_balls_timing() {
        let m = body_and_head();
        for size in [0.04f32, 0.02] {
            for sharp in [false, true] {
                let best = (0..10).map(|_| { let t = std::time::Instant::now(); run_with(&m, size, sharp); t.elapsed().as_secs_f64() * 1000.0 }).fold(f64::MAX, f64::min);
                println!("two balls at {size}, sharp {sharp}: {best:.1} ms");
            }
        }
        let one = SculptMesh::icosphere(5, 1.0);
        let best = (0..10).map(|_| { let t = std::time::Instant::now(); run_with(&one, 0.04, false); t.elapsed().as_secs_f64() * 1000.0 }).fold(f64::MAX, f64::min);
        println!("one ball at 0.04: {best:.1} ms");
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

    /// The mean of a cell's crossings cuts a cube's corners and edges off (by 0.5 to 0.9 of a voxel at a voxel of 0.13, 0.057 or 0.037 on a
    /// cube of 2, less where they fall close to the mean), and with the sharp option they are where they were, to under a twentieth of a voxel, with every point still on the cube's
    /// faces. Closed, manifold and one piece either way.
    #[test]
    fn sharp_keeps_a_cubes_corners_and_edges_and_the_default_rounds_them() {
        let m = cube();
        for size in [0.13f32, 0.11, 0.09, 0.057, 0.0371] {
            let round = run(&m, size);
            let sharp = run_sharp(&m, size);
            let (rc, re, rf) = cube_errors(&round);
            let (sc, se, sf) = cube_errors(&sharp);
            println!("voxel {size}: default corner {:.3} edge {:.3} faces {:.3}; sharp corner {:.3} edge {:.3} faces {:.3} (in voxels)", rc / size, re / size, rf / size, sc / size, se / size, sf / size);
            // Whether the default rounds depends on where the cube's corners fall in their cells (the point snaps back to the surface by up to
            // half a voxel, which finds a corner that lies close to the mean); at 0.13 it is half a voxel, and never better than sharp's.
            if size == 0.13 {
                assert!(rc > size * 0.3 && re > size * 0.3, "the default should round the cube: corner {rc} edge {re}");
            }
            assert!(sc < size * 0.05, "corner {sc} at voxel {size}");
            assert!(se < size * 0.05, "edge {se} at voxel {size}");
            assert!(sf < size * 0.05, "a point {sf} off the cube's faces at voxel {size}");
            assert!(sc <= rc + size * 0.01 && se <= re + size * 0.01);
            assert_eq!(edge_problems(&sharp.tris), (0, 0));
            assert_eq!(euler(&sharp), 2);
            assert!((signed_volume(&sharp.pos, &sharp.tris) - 8.0).abs() < 8.0 * 0.01);
            assert!(signed_volume(&round.pos, &round.tris) <= signed_volume(&sharp.pos, &sharp.tris) + 1e-3);
            }
    }

    /// A box turned off the lattice's axes keeps its edges too (its volume comes out within half a percent where the default loses more),
    /// and stays closed.
    #[test]
    fn sharp_keeps_the_edges_of_a_box_turned_off_the_grid() {
        let q = glam::Quat::from_euler(glam::EulerRot::XYZ, 0.31, 0.52, 0.17);
        let m = cube();
        let h = Vec3::new(1.5, 0.7, 0.35);
        let shift = Vec3::new(0.013, 0.021, 0.007);
        let b = SculptMesh::new(m.pos.iter().map(|&p| q * (p * h) + shift).collect(), m.tris.to_vec());
        let size = 0.1;
        let (round, sharp) = (run(&b, size), run_sharp(&b, size));
        let into = |r: &Remeshed| {
            let worst = r.pos.iter().map(|&p| off_box(q.inverse() * (p - shift), h).abs() / size).fold(0.0, f32::max);
            (worst, signed_volume(&r.pos, &r.tris) as f32 / (8.0 * h.x * h.y * h.z))
        };
        let ((rw, rv), (sw, sv)) = (into(&round), into(&sharp));
        println!("turned box: default worst {rw:.3} voxels off the surface, volume {rv:.4}; sharp {sw:.3}, volume {sv:.4}");
        assert!(sw < 0.2, "a point {sw} voxels off the box");
        assert!((1.0 - sv).abs() < (1.0 - rv).abs() * 0.5 && (1.0 - sv).abs() < 0.005, "volume {sv} against {rv}");
        assert_eq!(edge_problems(&sharp.tris), (0, 0));
        assert_eq!(euler(&sharp), 2);
    }

    /// Where the surface is smooth the sharp option has nothing to find, so a sphere is as round and as exact as without it: the same
    /// number of triangles, closed, with the radius error within a few hundredths of a voxel of the default's.
    #[test]
    fn sharp_is_no_worse_on_a_sphere() {
        let m = SculptMesh::icosphere(5, 1.0);
        for size in [0.14f32, 0.07, 0.035] {
            let (round, sharp) = (run(&m, size), run_sharp(&m, size));
            assert_eq!(edge_problems(&sharp.tris), (0, 0));
            assert_eq!(euler(&sharp), 2);
            let err = |r: &Remeshed| {
                let e: Vec<f32> = r.pos.iter().map(|p| (p.length() - 1.0).abs() / size).collect();
                (e.iter().sum::<f32>() / e.len() as f32, e.iter().cloned().fold(0.0, f32::max))
            };
            let ((rm, rx), (sm, sx)) = (err(&round), err(&sharp));
            println!("sphere, voxel {size}: default radius error mean {rm:.4} max {rx:.4}; sharp mean {sm:.4} max {sx:.4} (voxels), {} and {} triangles", round.tris.len(), sharp.tris.len());
            assert!(sm < rm + 0.03 && sx < rx + 0.1, "sharp {sm} {sx} against {rm} {rx}");
            assert_eq!(round.tris.len(), sharp.tris.len());
            let vol = signed_volume(&sharp.pos, &sharp.tris);
            assert!((vol - 4.0 / 3.0 * std::f64::consts::PI).abs() / vol < 0.02, "{vol}");
            let longest = sharp.tris.iter().map(|t| (0..3).map(|k| (sharp.pos[t[k] as usize] - sharp.pos[t[(k + 1) % 3] as usize]).length()).fold(0.0, f32::max)).fold(0.0, f32::max);
            assert!(longest < size * 2.0, "{longest}");
        }
    }

    /// The sharp points stay in their cells, so what the plain remesh keeps true holds with them: closed and with no doubled edge on the
    /// shipped figures (whose touching lips, lids and toes are the hard case) at several voxel sizes, on balls that cross, and on a mesh
    /// with holes (a cap keeps the mean).
    #[test]
    fn sharp_remeshes_stay_closed_and_manifold() {
        use crate::starters::{Figure, build};
        for f in [Figure::Male, Figure::FemaleStylised, Figure::Child, Figure::Head, Figure::Hand] {
            let m = build(f);
            let (lo, hi) = m.pos.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(a, b), &p| (a.min(p), b.max(p)));
            let longest = (hi - lo).max_element();
            for cells in [48.0, 83.0, 140.0, 260.0] {
                let r = run_sharp(&m, longest / cells);
                let (open, doubled) = edge_problems(&r.tris);
                assert_eq!((open, doubled), (0, 0), "{} at {cells} voxels along: {open} open, {doubled} doubled", f.name());
                assert_eq!(euler(&r), euler(&run(&m, longest / cells)), "{} at {cells} voxels along: not the same shape as the default", f.name());
            }
        }
        let a = SculptMesh::icosphere(5, 1.0);
        let mut pos = a.pos.clone();
        pos.extend(a.pos.iter().map(|p| *p + Vec3::new(1.0, 0.2, 0.1)));
        let n = a.pos.len() as u32;
        let mut tris: Vec<[u32; 3]> = a.tris.to_vec();
        tris.extend(a.tris.iter().map(|t| [t[0] + n, t[1] + n, t[2] + n]));
        let balls = SculptMesh::new(pos, tris);
        for size in [0.11, 0.07, 0.05, 0.031] {
            let r = run_sharp(&balls, size);
            assert_eq!(edge_problems(&r.tris), (0, 0), "balls at {size}");
            assert_eq!(euler(&r), 2, "balls at {size}");
        }
        let holed = box_with_holes(20, &[Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, -1.0, 0.2), Vec3::new(0.3, 0.2, 1.0)], 0.3);
        let r = run_sharp(&holed, 0.103);
        assert_eq!(edge_problems(&r.tris), (0, 0), "a box with holes");
        assert_eq!(euler(&r), 2, "a box with holes");
    }

    /// A prism with the polygon `poly` (counter-clockwise, in x and y) from `-h` to `h` in z, as a mesh, and its true edges: a segment up each
    /// corner and one along each rim of each cap.
    fn prism(poly: &[(f32, f32)], h: f32) -> (SculptMesh, Vec<(Vec3, Vec3)>) {
        let n = poly.len() as u32;
        let mut pos = Vec::new();
        for z in [-h, h] {
            pos.extend(poly.iter().map(|&(x, y)| Vec3::new(x, y, z)));
        }
        let mut tris = Vec::new();
        for i in 1..n - 1 {
            tris.push([n, n + i, n + i + 1]);
            tris.push([0, i + 1, i]);
        }
        let mut segs = Vec::new();
        for i in 0..n {
            let j = (i + 1) % n;
            tris.push([i, j, n + j]);
            tris.push([i, n + j, n + i]);
            segs.push((pos[i as usize], pos[(i + n) as usize]));
            segs.push((pos[i as usize], pos[j as usize]));
            segs.push((pos[(i + n) as usize], pos[(j + n) as usize]));
        }
        (SculptMesh::new(pos, tris), segs)
    }

    /// How far a point is from a segment.
    fn off_segment(p: Vec3, (a, b): (Vec3, Vec3)) -> f32 {
        let ab = b - a;
        let t = ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0);
        (p - (a + ab * t)).length()
    }

    /// What a remesh of a turned shape gets wrong along its true edges, in voxels: `edge` the worst and `mean` the mean distance of points along
    /// the edges (the ends left out) from the new surface (a ragged edge has dents and bulges of a few tenths, a straight one none), `corner` the
    /// worst of the corners, `faces` the worst distance of any new point from the old surface, `on` how many new points lie on a true edge (within
    /// a fiftieth of a voxel) for each voxel of edge, and `volume` the new volume over the old.
    struct EdgeReport {
        edge: f32,
        mean: f32,
        corner: f32,
        faces: f32,
        on: f32,
        volume: f32,
    }

    fn edge_report(old: &SculptMesh, segs: &[(Vec3, Vec3)], r: &Remeshed, size: f32) -> EdgeReport {
        let off_old = |p: Vec3| old.tris.iter().map(|t| closest(p, old.pos[t[0] as usize], old.pos[t[1] as usize], old.pos[t[2] as usize]).2).fold(f32::MAX, f32::min).sqrt();
        let (mut edge, mut sum, mut count, mut corner, mut length) = (0f32, 0f32, 0usize, 0f32, 0f32);
        for &(a, b) in segs {
            corner = corner.max(off_result(r, a)).max(off_result(r, b));
            length += (b - a).length() / size;
            let samples = ((b - a).length() / size * 3.0).ceil().max(4.0) as usize;
            for k in 1..samples {
                let d = off_result(r, a + (b - a) * (k as f32 / samples as f32));
                edge = edge.max(d);
                sum += d;
                count += 1;
            }
        }
        let faces = r.pos.iter().map(|&p| off_old(p)).fold(0.0, f32::max);
        let on = r.pos.iter().filter(|&&p| segs.iter().any(|&s| off_segment(p, s) < 0.02 * size)).count();
        EdgeReport { edge: edge / size, mean: sum / count as f32 / size, corner: corner / size, faces: faces / size, on: on as f32 / length, volume: (signed_volume(&r.pos, &r.tris) / signed_volume(&old.pos, &old.tris)) as f32 }
    }

    /// The cube turned 35 degrees about the vertical and 25 about the horizontal, and a box of 2 by 1 by 0.6 with a 45 degree bevel on one
    /// edge turned the same way, each at a few places against the lattice: the worst of the lot is what `sharp_keeps_the_edges_of_turned_shapes_straight` holds.
    fn turned_shapes() -> Vec<(&'static str, SculptMesh, Vec<(Vec3, Vec3)>)> {
        let q = glam::Quat::from_euler(glam::EulerRot::YXZ, 35f32.to_radians(), 25f32.to_radians(), 0.0);
        let cube_segs: Vec<(Vec3, Vec3)> = {
            let c = |i: usize| Vec3::new(if i & 1 == 0 { -1.0 } else { 1.0 }, if i & 2 == 0 { -1.0 } else { 1.0 }, if i & 4 == 0 { -1.0 } else { 1.0 });
            (0..8usize).flat_map(|i| (0..3).filter(move |k| i & (1 << k) == 0).map(move |k| (c(i), c(i | (1 << k))))).collect()
        };
        let (bevelled, bevel_segs) = prism(&[(-1.0, -0.5), (1.0, -0.5), (1.0, 0.25), (0.75, 0.5), (-1.0, 0.5)], 0.3);
        let mut out = Vec::new();
        for (name, m, segs) in [("cube", cube(), cube_segs), ("bevelled box", bevelled, bevel_segs)] {
            for shift in [Vec3::new(0.013, 0.021, 0.007), Vec3::new(0.041, -0.017, 0.033), Vec3::new(-0.022, 0.038, -0.029)] {
                let turn = |p: Vec3| q * p + shift;
                out.push((name, SculptMesh::new(m.pos.iter().map(|&p| turn(p)).collect(), m.tris.to_vec()), segs.iter().map(|&(a, b)| (turn(a), turn(b))).collect()));
            }
        }
        out
    }

    /// The shapes in `turned_shapes` (task 165) at about 22 and 40 voxels across, default and sharp, at three places against the lattice each:
    /// prints what `edge_report` says (`--nocapture`). With Keep sharp edges the true edges come out straight to a hundredth of a voxel (they
    /// rippled by 0.3 to 0.45 before: the planes a cell was fitted to came from the lattice edges it had crossings on, so a cell the crease
    /// only clipped heard one face, and the point of a cell the crease passed beside was held inside the cell), corners within a fifth, faces
    /// flat, the volume true to a few thousandths and the mesh closed; the default rounds them by a third to nine tenths of a voxel.
    #[test]
    fn sharp_keeps_the_edges_of_turned_shapes_straight() {
        for (name, m, segs) in turned_shapes() {
            for cells in [22.0f32, 40.0] {
                let size = 2.0 / cells;
                let (round, sharp) = (run(&m, size), run_sharp(&m, size));
                let (d, e) = (edge_report(&m, &segs, &round, size), edge_report(&m, &segs, &sharp, size));
                println!("{name} at {cells} across, default: edge worst {:.3} mean {:.3}, corner {:.3}, faces {:.3}, {:.2} points on an edge per voxel of it, volume {:.4}", d.edge, d.mean, d.corner, d.faces, d.on, d.volume);
                println!("{name} at {cells} across, sharp:   edge worst {:.3} mean {:.3}, corner {:.3}, faces {:.3}, {:.2} points on an edge per voxel of it, volume {:.4}", e.edge, e.mean, e.corner, e.faces, e.on, e.volume);
                assert!(e.edge < 0.1, "{name} at {cells}: an edge {:.3} voxels from the surface", e.edge);
                assert!(e.mean < 0.01, "{name} at {cells}: edges {:.3} voxels from the surface on average", e.mean);
                assert!(e.corner < 0.2, "{name} at {cells}: a corner {:.3} voxels from the surface", e.corner);
                assert!(e.faces < 0.05, "{name} at {cells}: a point {:.3} voxels off the old surface", e.faces);
                assert!((1.0 - e.volume).abs() < 0.003, "{name} at {cells}: volume {:.4}", e.volume);
                assert!(e.on > 0.5, "{name} at {cells}: {:.2} points on an edge per voxel of it", e.on);
                assert!(e.edge < d.edge * 0.25 && d.edge > 0.3, "{name} at {cells}: the default's edge {:.3}, sharp {:.3}", d.edge, e.edge);
                assert_eq!(edge_problems(&sharp.tris), (0, 0), "{name} at {cells}");
                assert_eq!(euler(&sharp), 2, "{name} at {cells}");
            }
        }
    }

    /// For a remeshed turned cube shaded at the smooth angle `deg` (task 165): of the triangles lying within 3 degrees of one of the cube's six face
    /// planes, how far the shader (`autosmooth`, see `smooth::smooth_share`) leaves its worst pixel from the flat face, the point normals interpolated
    /// at 861 places over the triangle: `(triangles on a face, how many are shaded more than 2 degrees off flat somewhere, how many more than 5, the
    /// worst in degrees, how many have a point normal at the angle or more off the face)`.
    fn outline_counts(r: &Remeshed, deg: f32) -> (usize, usize, usize, f32, usize) {
        let q = glam::Quat::from_euler(glam::EulerRot::YXZ, 35f32.to_radians(), 25f32.to_radians(), 0.0);
        let planes: Vec<Vec3> = [Vec3::X, Vec3::Y, Vec3::Z].iter().flat_map(|&a| [q * a, q * -a]).collect();
        let m = SculptMesh::new(r.pos.clone(), r.tris.clone());
        let lim = crate::smooth::Limits::at(deg);
        let nrm: Vec<Vec3> = (0..m.pos.len()).map(|v| m.shading_normal(v, lim)).collect();
        let t = deg.to_radians();
        let (mut on, mut over2, mut over5, mut worst, mut far) = (0, 0, 0, 0f32, 0);
        for tri in m.tris.iter() {
            let [a, b, c] = tri.map(|i| m.pos[i as usize]);
            let Some(f) = (b - a).cross(c - a).try_normalize() else { continue };
            if !planes.iter().any(|p| p.dot(f) > 3f32.to_radians().cos()) {
                continue;
            }
            on += 1;
            let [na, nb, nc] = tri.map(|i| nrm[i as usize]);
            far += [na, nb, nc].iter().any(|n| n.dot(f) < t.cos()) as usize;
            let off = crate::smooth::worst_off_flat(f, [na, nb, nc], t, 40);
            worst = worst.max(off);
            over2 += (off > 2.0) as usize;
            over5 += (off > 5.0) as usize;
        }
        (on, over2, over5, worst, far)
    }

    /// A cube turned 35 and 25 degrees off the lattice and remeshed with Keep sharp edges at about 20 voxels across, shaded at 40 degrees (task 165):
    /// the point on an edge has one side's normal, so a triangle of the other side that touches it has a point normal 90 degrees off its face, and
    /// the shader's fade from the point's normal to the face's passed through a ridge there. It rose to 12.5 degrees off flat (the shader gave the
    /// smooth normal up from a quarter of the angle): 666 of 7110 triangles on the faces at 20 across, a faint zigzag a triangle in from each edge.
    /// Now the fade starts at a twelfth of the angle and the ridge peaks at about four degrees, which nothing shows. Sliver triangles at the edges
    /// (a millionth of their neighbours' area, pointing anywhere) used to give a point a wrong, "curved" group about one point in fifty.
    #[test]
    fn a_sharp_remeshed_turned_cube_has_only_a_faint_ridge_on_its_faces() {
        for (name, m, _) in turned_shapes().into_iter().filter(|s| s.0 == "cube") {
            for cells in [14.0f32, 20.0, 22.0, 40.0] {
                let sharp = run_sharp(&m, 2.0 / cells);
                let (on, o2, o5, worst, far) = outline_counts(&sharp, 40.0);
                println!("{name} at {cells} across: {on} triangles on the faces, {o2} shaded 2+ degrees off flat, {o5} 5+, worst {worst:.1} degrees, {far} with a point normal 40+ off");
                assert!(far > 0 && far < on / 5, "{far} of {on} triangles have a crease point");
                assert_eq!(o5, 0, "{o5} of {on} triangles at {cells} across are shaded 5+ degrees off their flat face");
                assert!(worst < 5.0, "{worst} degrees off flat at {cells} across");
            }
        }
    }

    /// How many of a remesh's edges are folded over (the two triangles that share it turned more than a right angle from each other: a point
    /// that crossed its neighbours leaves a pleat like that), and how far the new points are, the worst, from the old surface in voxels.
    fn folds(old: &SculptMesh, r: &Remeshed, size: f32) -> (usize, f32) {
        let normal = |t: [u32; 3]| (r.pos[t[1] as usize] - r.pos[t[0] as usize]).cross(r.pos[t[2] as usize] - r.pos[t[0] as usize]).normalize_or_zero();
        let mut seen: HashMap<(u32, u32), Vec3> = HashMap::new();
        let mut turned = 0;
        for &t in r.tris.iter() {
            let n = normal(t);
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                if let Some(m) = seen.get(&(b, a)) {
                    turned += (n.dot(*m) < 0.0) as usize;
                }
                seen.insert((a, b), n);
            }
        }
        let off = r.pos.iter().zip(&r.source).map(|(&p, c)| {
            let t = old.tris[c.tri as usize];
            closest(p, old.pos[t[0] as usize], old.pos[t[1] as usize], old.pos[t[2] as usize]).2.sqrt()
        }).fold(0.0, f32::max);
        (turned, off / size)
    }

    /// The sharp points may sit up to half a voxel outside their cell (so a crease that runs just outside a cell is found by it), which lets
    /// two neighbours cross; on the shipped figures, the hard case, about as many edges come out folded over as with the default.
    #[test]
    fn sharp_points_outside_their_cells_do_not_fold_the_figures() {
        use crate::starters::{Figure, build};
        for f in [Figure::Male, Figure::FemaleStylised, Figure::Child, Figure::Head, Figure::Hand] {
            let m = build(f);
            let (lo, hi) = m.pos.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(a, b), &p| (a.min(p), b.max(p)));
            let longest = (hi - lo).max_element();
            for cells in [48.0, 83.0, 140.0] {
                let size = longest / cells;
                let (round, sharp) = (run(&m, size), run_sharp(&m, size));
                let ((rt, ro), (st, so)) = (folds(&m, &round, size), folds(&m, &sharp, size));
                println!("{} at {cells} voxels along: default {rt} of {} edges folded, worst {ro:.2} voxels off the old surface; sharp {st} of {}, worst {so:.2}", f.name(), round.tris.len(), sharp.tris.len());
                assert!(st as f32 <= rt as f32 * 3.0 + 10.0, "{} at {cells}: {st} turned against {rt}", f.name());
                assert!(so < ro + 0.5, "{} at {cells}: a point {so} voxels off the surface against {ro}", f.name());
            }
        }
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

    /// A sphere with a few round holes punched in it, the way an import that isn't watertight comes.
    fn holed(level: u32, radius: f32) -> SculptMesh {
        let m = SculptMesh::icosphere(level, 1.0);
        let at = [Vec3::Y, Vec3::new(0.8, -0.3, 0.5).normalize(), Vec3::new(-0.6, -0.2, -0.77).normalize()];
        let kept: Vec<[u32; 3]> = m
            .tris
            .iter()
            .copied()
            .filter(|t| {
                let c = t.iter().map(|&v| m.pos[v as usize]).sum::<Vec3>() / 3.0;
                at.iter().all(|a| (c - *a).length() > radius)
            })
            .collect();
        assert!(kept.len() < m.tris.len());
        SculptMesh::new(m.pos.clone(), kept)
    }

    /// A box from -1 to 1 with each face a grid of `n` by `n` squares (two triangles each), the squares near `holes` left out.
    fn box_with_holes(n: usize, holes: &[Vec3], radius: f32) -> SculptMesh {
        let mut pos: Vec<Vec3> = Vec::new();
        let mut tris: Vec<[u32; 3]> = Vec::new();
        let mut index: HashMap<(i32, i32, i32), u32> = HashMap::new();
        let mut vert = |p: Vec3, pos: &mut Vec<Vec3>| -> u32 {
            let key = ((p.x * 1000.0).round() as i32, (p.y * 1000.0).round() as i32, (p.z * 1000.0).round() as i32);
            *index.entry(key).or_insert_with(|| {
                pos.push(p);
                pos.len() as u32 - 1
            })
        };
        for axis in 0..3 {
            for sign in [-1.0f32, 1.0] {
                for i in 0..n {
                    for j in 0..n {
                        let at = |a: usize, b: usize| {
                            let (u, v) = (-1.0 + 2.0 * a as f32 / n as f32, -1.0 + 2.0 * b as f32 / n as f32);
                            match axis {
                                0 => Vec3::new(sign, u, v),
                                1 => Vec3::new(v, sign, u),
                                _ => Vec3::new(u, v, sign),
                            }
                        };
                        let centre = (at(i, j) + at(i + 1, j + 1)) * 0.5;
                        if holes.iter().any(|h| (centre - *h).length() < radius) {
                            continue;
                        }
                        let q = [at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)].map(|p| vert(p, &mut pos));
                        // Wound so the normal faces out.
                        let corners = [at(i, j), at(i + 1, j), at(i + 1, j + 1)];
                        let flip = (corners[1] - corners[0]).cross(corners[2] - corners[0]).dot(centre) > 0.0;
                        let (a, b, c, d) = if flip { (q[0], q[1], q[2], q[3]) } else { (q[0], q[3], q[2], q[1]) };
                        tris.push([a, b, c]);
                        tris.push([a, c, d]);
                    }
                }
            }
        }
        let pos = pos.into_iter().map(|p| p + Vec3::new(0.0131, 0.0277, -0.0191)).collect();
        SculptMesh::new(pos, tris)
    }

    #[test]
    fn holes_a_few_voxels_wide_in_flat_faces_close_with_the_winding_sign_and_not_without_it() {
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        let m = box_with_holes(20, &[Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, -1.0, 0.2), Vec3::new(0.3, 0.2, 1.0)], 0.3);
        // Holes of about six voxels across.
        let size = 0.103;
        assert!(!rim_triangles(&m.adj, &m.tris, m.pos.len()).is_empty());
        let local = remesh_with(&m.pos, &m.tris, &m.adj, size, Sign::Local, &Ctl { say: &say, cancel: &cancel }).unwrap();
        assert!(edge_problems(&local.tris).0 > 0, "the nearest-normal sign was expected to leave the holes open");
        let wound = remesh_with(&m.pos, &m.tris, &m.adj, size, Sign::Winding, &Ctl { say: &say, cancel: &cancel }).unwrap();
        assert_eq!(edge_problems(&wound.tris), (0, 0));
        assert_eq!(euler(&wound), 2);
        let vol = signed_volume(&wound.pos, &wound.tris);
        assert!((vol - 8.0).abs() < 0.8, "{vol}");
        // The plain call does it too.
        let auto = remesh(&m.pos, &m.tris, &m.adj, size, &Ctl { say: &say, cancel: &cancel }).unwrap();
        assert_eq!((auto.pos.len(), auto.tris.len()), (wound.pos.len(), wound.tris.len()));
    }

    #[test]
    fn a_closed_mesh_is_not_open_and_a_holed_one_is() {
        let m = SculptMesh::icosphere(4, 1.0);
        assert!(rim_triangles(&m.adj, &m.tris, m.pos.len()).is_empty());
        let h = holed(4, 0.12);
        let rim = rim_triangles(&h.adj, &h.tris, h.pos.len());
        assert!(rim.iter().any(|&r| r) && rim.iter().any(|&r| !r));
    }

    #[test]
    fn round_holes_in_a_sphere_close_with_the_winding_sign_and_leave_no_seam() {
        let m = holed(5, 0.15);
        let size = 0.05;
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        let r = remesh_with(&m.pos, &m.tris, &m.adj, size, Sign::Winding, &Ctl { say: &say, cancel: &cancel }).unwrap();
        assert_eq!(edge_problems(&r.tris), (0, 0));
        assert_eq!(euler(&r), 2);
        let vol = signed_volume(&r.pos, &r.tris);
        assert!((vol - 4.0 / 3.0 * std::f64::consts::PI).abs() / vol < 0.03, "{vol}");
        for p in &r.pos {
            assert!((p.length() - 1.0).abs() < size * 0.6, "{}", p.length());
        }
        // The plain call sees the holes and does the same.
        let a = remesh(&m.pos, &m.tris, &m.adj, size, &Ctl { say: &say, cancel: &cancel }).unwrap();
        assert_eq!((a.pos.len(), a.tris.len()), (r.pos.len(), r.tris.len()));
    }

    #[test]
    fn a_closed_mesh_remeshes_the_same_either_way() {
        let m = SculptMesh::icosphere(5, 1.0);
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        let local = remesh_with(&m.pos, &m.tris, &m.adj, 0.06, Sign::Local, &Ctl { say: &say, cancel: &cancel }).unwrap();
        let wound = remesh_with(&m.pos, &m.tris, &m.adj, 0.06, Sign::Winding, &Ctl { say: &say, cancel: &cancel }).unwrap();
        assert_eq!((local.pos.len(), local.tris.len()), (wound.pos.len(), wound.tris.len()));
        assert_eq!(edge_problems(&wound.tris), (0, 0));
    }

    /// A dummy layer for each kind: a colour (three numbers a point), a weight (one) and an id that can't blend.
    #[test]
    fn any_layer_goes_across_blended_or_by_the_nearest_point() {
        let m = SculptMesh::icosphere(5, 1.0);
        let r = run(&m, 0.06);
        let colour: Vec<f32> = m.pos.iter().flat_map(|p| [p.x * 0.5 + 0.5, p.y * 0.5 + 0.5, p.z * 0.5 + 0.5]).collect();
        let c = carry_blend(&colour, 3, &m.tris, &r.source);
        assert_eq!(c.len(), r.pos.len() * 3);
        for (p, c) in r.pos.iter().zip(c.chunks(3)) {
            // A smooth ramp stays one: each new point's colour is the old surface's at about where it is.
            let want = p.normalize() * 0.5 + Vec3::splat(0.5);
            assert!((Vec3::new(c[0], c[1], c[2]) - want).length() < 0.05, "{c:?} vs {want:?}");
        }
        // One number a point is the same call, and one more point of the mask's own (clamped) path agrees.
        let weight: Vec<f32> = m.pos.iter().map(|p| p.x * 0.5 + 0.5).collect();
        let one = carry_blend(&weight, 1, &m.tris, &r.source);
        assert!(carry(&weight, &m.tris, &r.source).iter().zip(&one).all(|(a, b)| (a - b.clamp(0.0, 1.0)).abs() < 1e-6));
        // Ids are the nearest old point's, so only ids that were there come out, whole.
        let ids: Vec<u32> = m.pos.iter().map(|p| (p.x > 0.0) as u32 * 7 + (p.y > 0.0) as u32 * 100).collect();
        let carried = carry_nearest(&ids, &m.tris, &r.source);
        assert_eq!(carried.len(), r.pos.len());
        assert!(carried.iter().all(|id| [0, 7, 100, 107].contains(id)));
        for (p, id) in r.pos.iter().zip(&carried) {
            if p.x.abs() > 0.1 && p.y.abs() > 0.1 {
                assert_eq!(*id, (p.x > 0.0) as u32 * 7 + (p.y > 0.0) as u32 * 100);
            }
        }
        assert!(carried.contains(&0) && carried.contains(&107));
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

    /// A sphere with bumps, the way a sculpt leaves it, and the same with a few holes in it: `cargo test --release
    /// remesh_timing -- --ignored --nocapture` (`BARRO_BENCH=8` is level 8, 9 is 5.2 million triangles). The holed one times
    /// the nearest-normal sign (which leaves the holes open) beside the winding number's (which closes them), and each closed row is also run
    /// with the sharp option, twice back to back with the default, to see what it costs.
    #[test]
    #[ignore]
    fn remesh_timing() {
        let level: u32 = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(8);
        let mut m = SculptMesh::icosphere(level, 1.0);
        let bumped: Vec<Vec3> = m.pos.iter().map(|p| *p * (1.0 + 0.04 * (p.x * 9.0).sin() * (p.y * 7.0).cos() + 0.02 * (p.z * 23.0).sin())).collect();
        m.set_positions(bumped);
        let holes = [Vec3::Y, Vec3::new(0.8, -0.3, 0.5).normalize(), Vec3::new(-0.6, -0.2, -0.77).normalize(), Vec3::X, -Vec3::Z];
        let kept: Vec<[u32; 3]> = m.tris.iter().copied().filter(|t| {
            let c = t.iter().map(|&v| m.pos[v as usize]).sum::<Vec3>() / 3.0;
            holes.iter().all(|h| (c - *h).length() > 0.015)
        }).collect();
        let holed = SculptMesh::new(m.pos.clone(), kept);
        let area = area_estimate(&m.pos, &m.tris);
        println!("level {level}: {} triangles, area {area:.2}", m.tris.len());
        let pool = rayon::ThreadPoolBuilder::new().num_threads((std::thread::available_parallelism().map_or(4, |n| n.get()) / 2).max(2)).build().unwrap();
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        for size in [0.02f32, 0.01, 0.005, 0.0025] {
            let est = estimate_tris(area, size);
            if est > 3_000_000 {
                continue;
            }
            for (name, mesh, sign, sharp) in [("closed, nearest normal", &m, Sign::Local, false), ("closed, winding", &m, Sign::Winding, false), ("closed, winding, sharp", &m, Sign::Winding, true), ("closed, winding", &m, Sign::Winding, false), ("closed, winding, sharp", &m, Sign::Winding, true), ("holed, nearest normal", &holed, Sign::Local, false), ("holed, winding", &holed, Sign::Winding, false), ("holed, winding, sharp", &holed, Sign::Winding, true)] {
                let t = std::time::Instant::now();
                let r = pool.install(|| remesh_opts(&mesh.pos, &mesh.tris, &mesh.adj, size, sign, sharp, &Ctl { say: &say, cancel: &cancel }).unwrap());
                println!("voxel {size}, {name}: {} triangles (estimated {est}), {} open edges, in {:.0} ms", r.tris.len(), edge_problems(&r.tris).0, t.elapsed().as_secs_f32() * 1000.0);
            }
        }
    }
}
