//! Posing through the mask: the gizmo's move, turn and stretch applied to the clay the mask leaves free, so a masked body holds still
//! while an unmasked arm swings from the shoulder. Each point moves by its own share of the change (the mask's weight, eased), a turn
//! turns it by that share of the angle, and so the clay between held and free bends instead of tearing.
//!
//! Work is by pages, like a brush: only the pages that hold clay with a weight are touched, the points are worked out on every core from
//! where they began (so a drag never drifts and a snapped number lands exactly), and the card is sent only those pages. GPU-free.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use std::sync::Arc;

use glam::{Affine3A, Mat3, Quat, Vec3};
use rayon::prelude::*;

use crate::brush::{Dirty, Step};
use crate::mesh::{PAGE, SculptMesh, TRI_PAGE};

/// One change to make, worked about a point, in the object's own space: stretch along `basis`' axes, then turn, then move. A point with
/// weight `w` gets `w` of each (`w` of the angle, `w` of the way from no stretch to the full one, `w` of the move).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Op {
    pub pivot: Vec3,
    pub shift: Vec3,
    /// Unit axis of the turn.
    pub axis: Vec3,
    pub angle: f32,
    /// Orthonormal columns the stretch is measured along.
    pub basis: Mat3,
    /// How much the clay is stretched along each column of `basis` (1 for none).
    pub stretch: Vec3,
}

impl Op {
    /// Nothing at all, about this point.
    pub fn none(pivot: Vec3) -> Op {
        Op { pivot, shift: Vec3::ZERO, axis: Vec3::Y, angle: 0.0, basis: Mat3::IDENTITY, stretch: Vec3::ONE }
    }

    pub fn is_none(&self) -> bool {
        self.shift == Vec3::ZERO && self.angle == 0.0 && self.stretch == Vec3::ONE
    }

    /// Where a point `p` with weight `w` goes.
    #[inline]
    pub fn at(&self, w: f32, p: Vec3) -> Vec3 {
        let mut q = p - self.pivot;
        if self.stretch != Vec3::ONE {
            let k = Vec3::ONE.lerp(self.stretch, w);
            q = self.basis * ((self.basis.transpose() * q) * k);
        }
        if self.angle != 0.0 {
            q = Quat::from_axis_angle(self.axis, self.angle * w) * q;
        }
        self.pivot + q + self.shift * w
    }
}

/// A bend: the free clay curves about `axis` through `pivot`, as an arc from the pivot along `limb` (unit, across `axis`) for `length`, a
/// total of `angle`, and past the arc's end carries on straight at that angle. The clay behind the pivot (its back along `limb`) stays.
/// A smooth curve of one radius, not a hinge: a point a quarter of the way along turns a quarter of the angle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bend {
    pub pivot: Vec3,
    pub axis: Vec3,
    pub limb: Vec3,
    pub angle: f32,
    pub length: f32,
}

impl Bend {
    /// Where the bend puts `p` all the way (a point with weight 1), and the turn its normal takes.
    #[inline]
    pub fn whole(&self, p: Vec3) -> (Vec3, Quat) {
        let q = p - self.pivot;
        let t = q.dot(self.limb);
        if t <= 0.0 || self.angle == 0.0 || self.length <= 1e-9 {
            return (p, Quat::IDENTITY);
        }
        let d = q - self.limb * t;
        let tc = t.min(self.length);
        let phi = self.angle * tc / self.length;
        let (s, c) = phi.sin_cos();
        let (sinc, vers) = if phi.abs() < 1e-4 { (1.0 - phi * phi / 6.0, phi * 0.5) } else { (s / phi, (1.0 - c) / phi) };
        let across = self.axis.cross(self.limb);
        let centre = self.pivot + self.limb * (tc * sinc) + across * (tc * vers);
        let turn = Quat::from_axis_angle(self.axis, phi);
        (centre + turn * (d + self.limb * (t - tc)), turn)
    }
}

/// A twist: the clay turns about `axis` through `pivot`, by nothing at the pivot and all of `angle` from `length` along the axis on, eased
/// between, so a limb winds up along its length instead of turning whole from one edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Twist {
    pub pivot: Vec3,
    pub axis: Vec3,
    pub angle: f32,
    pub length: f32,
}

impl Twist {
    /// The angle a point with weight `w` is turned by.
    #[inline]
    pub fn angle_at(&self, w: f32, p: Vec3) -> f32 {
        let r = ((p - self.pivot).dot(self.axis) / self.length.max(1e-9)).clamp(0.0, 1.0);
        self.angle * w * r * r * (3.0 - 2.0 * r)
    }
}

/// How many bones a skeleton pose can hold (the card keeps their matrices after the points' words).
pub const MAX_BONES: usize = 48;

/// Each point's bones, for a skeleton pose: two words a point. The first holds four bone numbers a byte each; the second four weights a byte
/// each, adding to 255 (or all zero for a point no bone moves).
#[derive(Default, Debug, Clone, PartialEq)]
pub struct Skin {
    pub words: Vec<u32>,
}

impl Skin {
    pub fn pack(bones: [u8; 4], weights: [u8; 4]) -> [u32; 2] {
        [u32::from_le_bytes(bones), u32::from_le_bytes(weights)]
    }

    /// Where the bones put point `v` at `p`: each bone's matrix blended by the point's shares (linear blend skinning), or, when `duals` holds the
    /// bones' dual quaternions (`dual_bones`), their turns and moves blended as one (dual quaternion skinning, which keeps a joint's volume).
    #[inline]
    pub fn at(&self, mats: &[Affine3A], duals: &[Dual], v: usize, p: Vec3) -> Vec3 {
        let (b, w) = (self.words[v * 2].to_le_bytes(), self.words[v * 2 + 1].to_le_bytes());
        if !duals.is_empty() {
            let (mut r, mut d) = (Quat::from_xyzw(0.0, 0.0, 0.0, 0.0), Quat::from_xyzw(0.0, 0.0, 0.0, 0.0));
            let mut first: Option<Quat> = None;
            for k in 0..4 {
                if w[k] > 0 {
                    let (bone, wt) = (duals[b[k] as usize], w[k] as f32 / 255.0);
                    // A turn and its negative are the same turn: the blend takes them the same way round as the first bone's.
                    let reference = *first.get_or_insert(bone.r);
                    let wt = if bone.r.dot(reference) < 0.0 { -wt } else { wt };
                    r = r + bone.r * wt;
                    d = d + bone.d * wt;
                }
            }
            let len = r.length();
            if len < 1e-9 {
                return p;
            }
            let (r, d) = (r * (1.0 / len), d * (1.0 / len));
            let t = d * r.conjugate();
            return r * p + Vec3::new(t.x, t.y, t.z) * 2.0;
        }
        let mut out = Vec3::ZERO;
        for k in 0..4 {
            if w[k] > 0 {
                out += mats[b[k] as usize].transform_point3(p) * (w[k] as f32 / 255.0);
            }
        }
        out
    }
}

/// How the bones' turns are blended where a point has more than one: **linear** averages the matrices (a joint's volume shrinks as it turns: an
/// arm raised pinches the chest), **dual** blends the turns as dual quaternions (the volume holds; a twist stays a twist).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Blend {
    Linear,
    #[default]
    Dual,
}

/// A bone's matrix as a dual quaternion: its turn `r`, and `d` = half its move times `r`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dual {
    pub r: Quat,
    pub d: Quat,
}

impl Dual {
    pub fn of(a: &Affine3A) -> Dual {
        let r = Quat::from_mat3a(&a.matrix3).normalize();
        let t = Quat::from_xyzw(a.translation.x, a.translation.y, a.translation.z, 0.0);
        Dual { r, d: (t * r) * 0.5 }
    }
}

/// The dual quaternions of the bones' matrices, or none for linear blending (an empty list is what `Skin::at` takes as linear).
pub fn dual_bones(mats: &[Affine3A], blend: Blend) -> Vec<Dual> {
    if blend == Blend::Dual { mats.iter().map(Dual::of).collect() } else { Vec::new() }
}

/// One change to the clay: the gizmo's move, turn and stretch, a bend, a twist, or a skeleton's bones turned (one matrix a bone, from where
/// each bone stood to where it is now).
#[derive(Clone, Debug, PartialEq)]
pub enum Deform {
    Rigid(Op),
    Bend(Bend),
    Twist(Twist),
    Skin(Vec<Affine3A>, Blend),
    /// A skeleton put back to its rest pose: each point goes to where it stood when the skin was made (the ones sculpted since, less what the bones
    /// had done to them, so what was sculpted stays (never drawn by the card: it is only put into the mesh).
    Rest(Vec<Affine3A>, Blend),
}

impl From<Op> for Deform {
    fn from(op: Op) -> Deform {
        Deform::Rigid(op)
    }
}

impl Deform {
    pub fn is_none(&self) -> bool {
        match self {
            Deform::Rigid(o) => o.is_none(),
            Deform::Bend(b) => b.angle == 0.0,
            Deform::Twist(t) => t.angle == 0.0,
            Deform::Skin(m, _) => m.iter().all(|a| *a == Affine3A::IDENTITY),
            Deform::Rest(..) => false,
        }
    }

    /// Where a point with weight `w` goes (not for a skeleton, which goes by the point's own bones: see `Skin::at`).
    #[inline]
    pub fn at(&self, w: f32, p: Vec3) -> Vec3 {
        match self {
            Deform::Rigid(o) => o.at(w, p),
            Deform::Bend(b) => p.lerp(b.whole(p).0, w),
            Deform::Twist(t) => t.pivot + Quat::from_axis_angle(t.axis, t.angle_at(w, p)) * (p - t.pivot),
            Deform::Skin(..) | Deform::Rest(..) => p,
        }
    }
}

/// How much of a change a point gets, from how much of it the mask leaves free (and hidden clay none): eased, so the bend from held to
/// free has no kink at either end.
#[inline]
pub fn weight(free: f32) -> f32 {
    let w = free.clamp(0.0, 1.0);
    w * w * (3.0 - 2.0 * w)
}

/// What a point is held by below this isn't worth moving.
pub const MIN_WEIGHT: f32 = 1e-3;

/// How much of the change point `v` gets: what the mask leaves free, eased, and nothing for hidden clay or a share too small to see.
#[inline]
fn share(mesh: &SculptMesh, v: usize) -> f32 {
    if mesh.hide.vert(v) {
        return 0.0;
    }
    let w = weight(mesh.mask.free(v));
    if w > MIN_WEIGHT { w } else { 0.0 }
}

/// Pages a slice of work takes at a time, in each stage: the unit the budget is looked at between, so a frame overruns it by at most one of
/// these. Settling a page (its normals, bounds and the page going to the card) costs about eight times what moving its points does, and a
/// slice of 32 of them took 6 ms at level 9 where the frame was given 2.
const SLICE_POINTS: usize = 16;
const SLICE_SETTLE: usize = 2;
const SLICE_TRIS: usize = 32;

/// The longest a frame is allowed to be while the pose goes into the mesh, however long the window's frames are: a pose that takes a few
/// frames longer to land costs nobody anything, and a frame that draws, sends the pages and does a slice stays under 8 ms at level 9.
pub const RELEASE_FRAME_MAX_MS: f32 = 8.0;
/// And the most of that a slice may take (the points stage costs the frame little more than the slice does).
pub const RELEASE_BUDGET_MAX_MS: f32 = 4.0;

/// A pose in hand. While the pointer is down nothing is worked out on the window's thread: the card is sent each point's share once
/// (`weights`) and told the change every frame (`on_card`), and moves the clay itself, so a press is one number a point and a frame is
/// one set of numbers. When the pointer is let go the points are put where the card showed them, a few pages a frame (`step`), and the card's copy
/// of each page takes over from the posed one as it is sent.
pub struct Session {
    deform: Deform,
    /// A skeleton pose's bones for each point (then `weights` is only which points move).
    skin: Option<Arc<Skin>>,
    /// Where each point stood when the skin was made, for a skeleton's rest pose, and which points have been sculpted (or moved some other way)
    /// since, one bit a point: the rest of the others is exactly where they stood, the sculpted ones keep what was done to them.
    rest: Option<(Arc<Vec<Vec3>>, Arc<Vec<u64>>)>,
    /// Each point's share of the change (0 for the held, hidden and dead), in the mesh's order: what the card draws by and what the points
    /// are put in the mesh by, so the two agree to the bit.
    weights: Vec<f32>,
    /// Tells this pose from the last, so the card is sent the weights once.
    serial: u64,
    commit: Option<Commit>,
}

/// The work of putting a pose into the mesh, in three stages, each a page or so at a time.
struct Commit {
    stage: Stage,
    page: usize,
    verts: Vec<u32>,
    orig: Vec<Vec3>,
    /// The picking pages of triangles that have a point that moved.
    tri_flags: Vec<AtomicBool>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Stage {
    /// Every moving point goes where the change puts it (the card still shows it from the old copy).
    Points,
    /// Normals, bounds and the card's copy, page by page; the card stops posing a page once it holds the new one.
    Settle,
    /// The bounds of the picking pages of triangles.
    Tris,
}

impl Session {
    /// Takes hold of the clay the pose will move: works out each point's share, on every core (about a millisecond for 2.6 million points).
    /// `None` when nothing is free (all masked or hidden).
    pub fn begin(mesh: &SculptMesh) -> Option<Session> {
        let n = mesh.pos.len();
        let mut weights = vec![0.0f32; n];
        let any = AtomicBool::new(false);
        weights.par_chunks_mut(PAGE).enumerate().for_each(|(p, out)| {
            let mut some = false;
            for (k, w) in out.iter_mut().enumerate() {
                *w = share(mesh, p * PAGE + k);
                some |= *w > 0.0;
            }
            if some {
                any.store(true, Ordering::Relaxed);
            }
        });
        static SERIAL: AtomicU64 = AtomicU64::new(1);
        any.load(Ordering::Relaxed).then(|| Session { deform: Deform::Rigid(Op::none(Vec3::ZERO)), skin: None, rest: None, weights, serial: SERIAL.fetch_add(1, Ordering::Relaxed), commit: None })
    }

    /// Takes hold of the clay a skeleton moves: every live, shown point with a bone. `None` when no point has one.
    pub fn begin_skin(mesh: &SculptMesh, skin: Arc<Skin>) -> Option<Session> {
        let n = mesh.pos.len();
        if skin.words.len() != n * 2 {
            return None;
        }
        let mut weights = vec![0.0f32; n];
        weights.par_chunks_mut(PAGE).enumerate().for_each(|(p, out)| {
            for (k, w) in out.iter_mut().enumerate() {
                let v = p * PAGE + k;
                *w = if skin.words[v * 2 + 1] != 0 && mesh.alive(v) && !mesh.hide.vert(v) { 1.0 } else { 0.0 };
            }
        });
        static SERIAL: AtomicU64 = AtomicU64::new(1 << 40);
        weights.iter().any(|&w| w > 0.0).then(|| Session { deform: Deform::Skin(Vec::new(), Blend::default()), skin: Some(skin), rest: None, weights, serial: SERIAL.fetch_add(1, Ordering::Relaxed), commit: None })
    }

    /// Takes hold of the clay a skeleton's rest pose moves, with the matrices that carry each bone from the rest pose to where it stands.
    pub fn begin_rest(mesh: &SculptMesh, skin: Arc<Skin>, rest: Arc<Vec<Vec3>>, sculpted: Arc<Vec<u64>>, mats: Vec<Affine3A>, blend: Blend) -> Option<Session> {
        if rest.len() != mesh.pos.len() || sculpted.len() < mesh.pos.len().div_ceil(64) {
            return None;
        }
        let mut s = Session::begin_skin(mesh, skin)?;
        s.rest = Some((rest, sculpted));
        s.deform = Deform::Rest(mats, blend);
        Some(s)
    }

    /// How far, along `dir` from `pivot`, the clay this pose moves reaches (for the length of a bend or a twist).
    pub fn reach(&self, mesh: &SculptMesh, pivot: Vec3, dir: Vec3) -> f32 {
        let weights = &self.weights;
        (0..mesh.pos.len().div_ceil(PAGE)).into_par_iter().map(|p| mesh.page_range(p).filter(|&v| weights[v] > 0.0 && mesh.alive(v)).map(|v| (mesh.pos[v] - pivot).dot(dir)).fold(0.0f32, f32::max)).reduce(|| 0.0, f32::max)
    }

    /// What the card is sent once for this pose, and which pose it is for: each point's share of the change (one number a point), or for a
    /// skeleton each point's two words of bones (read by the card as raw words).
    pub fn weights(&self) -> (u64, &[f32]) {
        match &self.skin {
            Some(s) => (self.serial, bytemuck::cast_slice(&s.words)),
            None => (self.serial, &self.weights),
        }
    }

    /// The change the pointer has made so far.
    pub fn set(&mut self, d: impl Into<Deform>) {
        self.deform = d.into();
    }

    /// What the card is told to draw: the change, and the first point it is no longer to move (the ones before it are in the copy it has).
    pub fn on_card(&self) -> (Deform, u32) {
        let done = match &self.commit {
            Some(c) if c.stage == Stage::Settle => (c.page * PAGE) as u32,
            Some(c) if c.stage == Stage::Tris => u32::MAX,
            _ => 0,
        };
        (self.deform.clone(), done)
    }

    /// Whether the pose has been let go and is still being put into the mesh.
    pub fn committing(&self) -> bool {
        self.commit.is_some()
    }

    /// The pointer is let go: the next `step`s put the pose into the mesh.
    pub fn release(&mut self, mesh: &SculptMesh) {
        if self.commit.is_none() {
            let n = mesh.pos.len();
            self.commit = Some(Commit { stage: Stage::Points, page: 0, verts: Vec::with_capacity(n), orig: Vec::with_capacity(n), tri_flags: (0..mesh.tri_pages.len()).map(|_| AtomicBool::new(false)).collect() });
        }
    }

    /// Works for about `budget` (at least one slice). `Some` with the undo step once the mesh holds the pose; the pages to send are
    /// added to `dirty`.
    pub fn step(&mut self, mesh: &mut SculptMesh, dirty: &mut Dirty, budget: Duration) -> Option<Step> {
        let started = Instant::now();
        let (deform, weights, skin, rest) = (&self.deform, &self.weights, self.skin.as_deref(), self.rest.as_ref().map(|(r, s)| (r.as_slice(), s.as_slice())));
        let duals = match deform {
            Deform::Skin(m, b) | Deform::Rest(m, b) => dual_bones(m, *b),
            _ => Vec::new(),
        };
        let duals = duals.as_slice();
        let c = self.commit.as_mut()?;
        let pages = mesh.pos.len().div_ceil(PAGE);
        loop {
            let slice = match c.stage {
                Stage::Points => SLICE_POINTS,
                Stage::Settle => SLICE_SETTLE,
                Stage::Tris => SLICE_TRIS,
            };
            let (from, to) = (c.page, (c.page + slice).min(pages));
            match c.stage {
                Stage::Points => {
                    let moved: Vec<(Vec<u32>, Vec<Vec3>, Vec<Vec3>)> = (from..to)
                        .into_par_iter()
                        .map(|p| {
                            let (mut vs, mut was, mut now) = (Vec::new(), Vec::new(), Vec::new());
                            for v in mesh.page_range(p) {
                                let w = weights[v];
                                if w > 0.0 && mesh.alive(v) {
                                    vs.push(v as u32);
                                    was.push(mesh.pos[v]);
                                    now.push(match (deform, skin) {
                                        (Deform::Skin(mats, _), Some(skin)) => skin.at(mats, duals, v, mesh.pos[v]),
                                        (Deform::Rest(mats, _), Some(skin)) => {
                                            let (rest, sculpted) = rest.expect("a rest pose has the rest points");
                                            let r = rest[v];
                                            // Nothing but poses has moved this point: it goes back to where it stood, to the bit, whatever blends posed it.
                                            // One that was sculpted is taken back by what the bones did to where it stood, so what was done to it stays.
                                            if sculpted[v / 64] >> (v % 64) & 1 == 0 { r } else { r + (mesh.pos[v] - skin.at(mats, duals, v, r)) }
                                        }
                                        _ => deform.at(w, mesh.pos[v]),
                                    });
                                    for &t in mesh.tris_of(v as u32) {
                                        c.tri_flags[t as usize / TRI_PAGE].store(true, Ordering::Relaxed);
                                    }
                                }
                            }
                            (vs, was, now)
                        })
                        .collect();
                    for (vs, was, now) in moved {
                        for (&v, &p) in vs.iter().zip(&now) {
                            mesh.pos[v as usize] = p;
                        }
                        c.verts.extend(vs);
                        c.orig.extend(was);
                    }
                    c.page = to;
                    if to >= pages {
                        c.stage = Stage::Settle;
                        c.page = 0;
                    }
                }
                Stage::Settle => {
                    // Every point of these pages whose normal changes: the moving ones and the held ones beside them.
                    let around: Vec<u32> = (from..to)
                        .into_par_iter()
                        .flat_map_iter(|p| {
                            mesh.page_range(p).filter(|&v| mesh.alive(v) && (weights[v] > 0.0 || mesh.neighbours(v as u32).iter().any(|&nb| weights[nb as usize] > 0.0))).map(|v| v as u32)
                        })
                        .collect();
                    mesh.refresh_normals(&around);
                    let listed: Vec<usize> = (from..to).collect();
                    mesh.refit_listed(&listed, &[]);
                    dirty.pages.extend_from_slice(&listed);
                    c.page = to;
                    if to >= pages {
                        c.stage = Stage::Tris;
                        c.page = 0;
                    }
                }
                Stage::Tris => {
                    let all = mesh.tri_pages.len();
                    let to = (from + slice).min(all);
                    let listed: Vec<usize> = (from..to).filter(|&p| c.tri_flags[p].load(Ordering::Relaxed)).collect();
                    mesh.refit_listed(&[], &listed);
                    c.page = to;
                    if to >= all {
                        let c = self.commit.take().unwrap();
                        return Some(Step { verts: c.verts, pos: c.orig, ..Step::default() });
                    }
                }
            }
            if started.elapsed() >= budget {
                return None;
            }
        }
    }

    /// The whole of it at once (typed numbers, or the gizmo put away mid-drag): the pose is in the mesh and the pages are in `dirty`.
    pub fn finish(mut self, mesh: &mut SculptMesh, dirty: &mut Dirty) -> Step {
        self.release(mesh);
        loop {
            if let Some(step) = self.step(mesh, dirty, Duration::MAX) {
                return step;
            }
        }
    }
}

/// The middle of the mask's edge: the points that have a neighbour on the other side of half, which for the ring where an arm meets the body is
/// the ring's middle, on the arm's axis. `None` when the mask has no edge.
pub fn edge_centre(mesh: &SculptMesh) -> Option<Vec3> {
    let n = mesh.pos.len();
    let (sum, count) = (0..n.div_ceil(PAGE))
        .into_par_iter()
        .map(|p| {
            let mut s = (Vec3::ZERO, 0u32);
            for v in mesh.page_range(p).filter(|&v| mesh.alive(v)) {
                let held = mesh.mask.get(v) >= 0.5;
                if mesh.neighbours(v as u32).iter().any(|&nb| (mesh.mask.get(nb as usize) >= 0.5) != held) {
                    s.0 += mesh.pos[v];
                    s.1 += 1;
                }
            }
            s
        })
        .reduce(|| (Vec3::ZERO, 0), |a, b| (a.0 + b.0, a.1 + b.1));
    (count > 0).then(|| sum / count as f32)
}

/// The middle of the clay by how much of it there is: what the mask leaves free (`free`), or what it holds. `None` when there's none.
pub fn centroid(mesh: &SculptMesh, free: bool) -> Option<Vec3> {
    let n = mesh.pos.len();
    let (sum, total) = (0..n.div_ceil(PAGE))
        .into_par_iter()
        .map(|p| {
            let mut s = (Vec3::ZERO, 0.0f32);
            for v in mesh.page_range(p).filter(|&v| mesh.alive(v)) {
                let w = if free { mesh.free(v) } else { mesh.mask.get(v) };
                s.0 += mesh.pos[v] * w;
                s.1 += w;
            }
            s
        })
        .reduce(|| (Vec3::ZERO, 0.0), |a, b| (a.0 + b.0, a.1 + b.1));
    (total > 1e-4).then(|| sum / total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arm() -> SculptMesh {
        arm_of(4)
    }

    fn arm_of(level: u32) -> SculptMesh {
        let mut m = SculptMesh::icosphere(level, 1.0);
        m.mask.ensure(m.pos.len());
        // Hold the lower half, free the upper: a soft band across the middle.
        for v in 0..m.pos.len() {
            let y = m.pos[v].y;
            m.mask.set(v, (0.5 - y * 2.5).clamp(0.0, 1.0));
        }
        m
    }

    fn setup() -> (SculptMesh, Dirty) {
        let m = arm();
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        (m, d)
    }

    #[test]
    fn a_turn_leaves_held_clay_and_turns_free_clay_whole() {
        let (mut m, mut d) = setup();
        let was = m.pos.clone();
        let mut s = Session::begin(&m).expect("free clay");
        let op = Op { angle: 1.0, axis: Vec3::Z, ..Op::none(Vec3::ZERO) };
        s.set(op);
        s.finish(&mut m, &mut d);
        for v in 0..m.pos.len() {
            let w = weight(m.free(v));
            if w == 0.0 {
                assert_eq!(m.pos[v], was[v], "held point {v} moved");
            } else if w == 1.0 {
                assert!(m.pos[v].distance(Quat::from_axis_angle(Vec3::Z, 1.0) * was[v]) < 1e-5, "free point {v} not turned whole");
            }
        }
        // The bend between is smooth: nothing tears, so every edge is about as long as it was, give or take the turn's share.
        let worst = (0..m.tris.len()).flat_map(|t| m.tris[t]).map(|v| m.pos[v as usize].distance(was[v as usize])).fold(0.0f32, f32::max);
        assert!(worst > 0.5, "something should have moved far");
    }

    #[test]
    fn halfway_is_half_the_angle_not_a_shortened_chord() {
        let w = 0.5;
        let op = Op { angle: 1.0, axis: Vec3::Z, ..Op::none(Vec3::ZERO) };
        let p = Vec3::new(1.0, 0.0, 0.0);
        let q = op.at(weight(w), p);
        // Eased 0.5 is still 0.5: half the angle, and still on the circle.
        assert!((q.length() - 1.0).abs() < 1e-6);
        assert!((q.y.atan2(q.x) - 0.5).abs() < 1e-5);
    }

    #[test]
    fn a_bend_is_an_arc_not_a_hinge() {
        let b = Bend { pivot: Vec3::ZERO, axis: Vec3::Z, limb: Vec3::Y, angle: 1.0, length: 2.0 };
        // Behind the pivot: still. On the arc: a quarter of the way along is a quarter of the angle, and a point on the axis stays at the same distance from the centre.
        assert_eq!(b.whole(Vec3::new(0.3, -0.5, 0.2)).0, Vec3::new(0.3, -0.5, 0.2));
        let (p, turn) = b.whole(Vec3::new(0.0, 0.5, 0.0));
        let (axis, angle) = turn.to_axis_angle();
        assert!((angle - 0.25).abs() < 1e-5 && axis.dot(Vec3::Z) > 0.99, "a quarter of the way is a quarter of the angle: {angle}");
        // Bending Y toward the arc's centre (a turn about Z by a positive angle takes Y towards -X): the radius is length / angle.
        let r = 2.0;
        assert!(((p - Vec3::new(-r, 0.0, 0.0)).length() - r).abs() < 1e-4, "the axis stays on the arc: {p:?}");
        // Past the arc's end it carries on straight at the full angle.
        let (far, turn) = b.whole(Vec3::new(0.0, 3.0, 0.0));
        let end = b.whole(Vec3::new(0.0, 2.0, 0.0)).0;
        assert!((((far - end).length()) - 1.0).abs() < 1e-4);
        assert!((turn.to_axis_angle().1 - 1.0).abs() < 1e-5);
        // No angle, no change; the weight is a share of the way.
        assert_eq!(Bend { angle: 0.0, ..b }.whole(Vec3::Y).0, Vec3::Y);
        let half = Deform::Bend(b).at(0.5, Vec3::new(0.0, 1.0, 0.0));
        assert!(half.abs_diff_eq(Vec3::Y.lerp(b.whole(Vec3::Y).0, 0.5), 1e-6));
    }

    #[test]
    fn a_twist_winds_up_along_its_length_and_keeps_the_radius() {
        let t = Twist { pivot: Vec3::ZERO, axis: Vec3::Y, angle: 1.2, length: 2.0 };
        assert_eq!(t.angle_at(1.0, Vec3::new(1.0, -1.0, 0.0)), 0.0, "behind the pivot nothing turns");
        assert!((t.angle_at(1.0, Vec3::new(1.0, 2.0, 0.0)) - 1.2).abs() < 1e-6, "the far end turns it all");
        assert!((t.angle_at(1.0, Vec3::new(1.0, 1.0, 0.0)) - 0.6).abs() < 1e-6, "the middle half, eased");
        let p = Deform::Twist(t).at(1.0, Vec3::new(1.0, 1.0, 0.0));
        assert!((Vec3::new(p.x, 0.0, p.z).length() - 1.0).abs() < 1e-5 && (p.y - 1.0).abs() < 1e-6);
        assert!(Deform::Twist(t).at(0.0, Vec3::new(1.0, 1.0, 0.0)).abs_diff_eq(Vec3::new(1.0, 1.0, 0.0), 1e-6), "held clay stays");
    }

    #[test]
    fn stretch_moves_and_scales_by_share() {
        let op = Op { stretch: Vec3::new(2.0, 1.0, 1.0), shift: Vec3::new(0.0, 1.0, 0.0), ..Op::none(Vec3::ZERO) };
        assert!(op.at(1.0, Vec3::new(1.0, 0.0, 0.0)).abs_diff_eq(Vec3::new(2.0, 1.0, 0.0), 1e-6));
        assert!(op.at(0.0, Vec3::new(1.0, 0.0, 0.0)).abs_diff_eq(Vec3::new(1.0, 0.0, 0.0), 1e-6));
        assert!(op.at(0.5, Vec3::new(1.0, 0.0, 0.0)).abs_diff_eq(Vec3::new(1.5, 0.5, 0.0), 1e-6));
    }

    #[test]
    fn nothing_free_means_no_pose() {
        let mut m = SculptMesh::icosphere(3, 1.0);
        m.mask.ensure(m.pos.len());
        for v in 0..m.pos.len() {
            m.mask.set(v, 1.0);
        }
        assert!(Session::begin(&m).is_none());
    }

    #[test]
    fn the_step_puts_everything_back_and_normals_and_bounds_follow() {
        let (mut m, mut d) = setup();
        let was = m.pos.clone();
        let mut s = Session::begin(&m).unwrap();
        let op = Op { angle: 0.8, axis: Vec3::X, shift: Vec3::new(0.1, 0.0, 0.2), ..Op::none(Vec3::new(0.0, 0.2, 0.0)) };
        s.set(op);
        let step = s.finish(&mut m, &mut d);
        // Normals are what a fresh pass would give, bounds hold every point of their page.
        let mut check = m.nrm.clone();
        let all: Vec<u32> = (0..m.pos.len() as u32).collect();
        m.refresh_normals(&all);
        for v in 0..m.pos.len() {
            assert!(check[v].distance(m.nrm[v]) < 1e-5, "normal {v}");
        }
        check.clear();
        for p in 0..m.pages.len() {
            let b = m.pages[p];
            for v in m.page_range(p) {
                assert!(m.pos[v].cmpge(b.min - Vec3::splat(1e-5)).all() && m.pos[v].cmple(b.max + Vec3::splat(1e-5)).all(), "page {p} bounds");
            }
        }
        // Picking pages still find the model where it is now.
        let tip = m.pos.iter().copied().max_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
        let from = tip + Vec3::new(0.0, 3.0, 0.0);
        let hit = m.raycast(from, (tip - from).normalize()).expect("a ray at the highest point hits");
        assert!((from + (tip - from).normalize() * hit.0).distance(tip) < 0.05);
        // Back it goes.
        for (v, p) in step.verts.iter().zip(&step.pos) {
            m.pos[*v as usize] = *p;
        }
        assert_eq!(m.pos, was);
    }

    #[test]
    fn a_few_pages_a_frame_gives_the_same_clay_as_all_at_once_and_the_card_is_never_told_to_pose_what_it_holds_new() {
        let (mut a, mut b) = (arm_of(6), arm_of(6));
        let (mut da, mut db) = (Dirty::default(), Dirty::default());
        da.begin(a.pos.len());
        db.begin(b.pos.len());
        let op = Op { angle: 0.7, axis: Vec3::Y, shift: Vec3::new(0.2, 0.1, 0.0), stretch: Vec3::new(1.0, 1.3, 1.0), ..Op::none(Vec3::new(0.0, 0.1, 0.0)) };
        let mut s = Session::begin(&a).unwrap();
        s.set(op);
        let whole = s.finish(&mut a, &mut da);
        let mut s = Session::begin(&b).unwrap();
        s.set(op);
        assert_eq!(s.on_card(), (op.into(), 0));
        s.release(&b);
        let (mut frames, mut sent, mut step) = (0, Vec::new(), None);
        while step.is_none() {
            step = s.step(&mut b, &mut db, Duration::ZERO);
            frames += 1;
            assert!(frames < 10_000);
            if step.is_none() {
                // Everything the card was sent so far is before the point it stops posing at.
                let (_, done) = s.on_card();
                sent.extend(db.pages.drain(..));
                assert!(sent.iter().all(|&p| (p + 1) * PAGE <= done as usize), "a page was sent that the card would still pose");
            }
        }
        assert!(frames > 3, "the work should have taken a few steps");
        assert_eq!(a.pos, b.pos);
        assert_eq!(a.nrm, b.nrm);
        assert_eq!(whole.verts, step.as_ref().unwrap().verts);
        assert_eq!(whole.pos, step.unwrap().pos);
    }

    #[test]
    fn normals_after_a_big_pose_are_what_a_fresh_pass_gives() {
        let mut m = arm_of(6);
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        let mut s = Session::begin(&m).unwrap();
        s.set(Op { angle: 1.1, axis: Vec3::X, shift: Vec3::new(0.1, 0.0, 0.2), ..Op::none(Vec3::new(0.0, 0.2, 0.0)) });
        s.finish(&mut m, &mut d);
        let check = m.nrm.clone();
        let all: Vec<u32> = (0..m.pos.len() as u32).collect();
        m.refresh_normals(&all);
        let bad = (0..m.pos.len()).filter(|&v| check[v].distance(m.nrm[v]) > 1e-4).count();
        assert_eq!(bad, 0, "normals out of date");
    }

    #[test]
    fn the_card_is_sent_each_points_share_once_and_held_and_hidden_clay_get_none() {
        let mut m = SculptMesh::icosphere(3, 1.0);
        m.mask.ensure(m.pos.len());
        m.mask.set(0, 0.3333);
        m.mask.set(1, 1.0);
        let s = Session::begin(&m).unwrap();
        let (serial, w) = s.weights();
        assert_eq!(w.len(), m.pos.len());
        assert_eq!(w[0], weight(1.0 - 0.3333), "the share is not rounded to anything");
        assert_eq!(w[1], 0.0);
        assert_eq!(w[2], 1.0);
        assert_ne!(Session::begin(&m).unwrap().weights().0, serial, "each pose is its own");
    }

    #[test]
    fn centres_of_what_is_free_and_what_is_held() {
        let (m, _) = setup();
        let free = centroid(&m, true).unwrap();
        let held = centroid(&m, false).unwrap();
        assert!(free.y > 0.0 && held.y < 0.0);
    }

    #[test]
    fn a_pose_kept_in_the_history_stays_posed_and_undoes_and_redoes_exactly() {
        let (mut m, mut d) = setup();
        let was = m.pos.clone();
        let mut h = crate::history::History::new(64 << 20, || {});
        let mut s = Session::begin(&m).unwrap();
        s.set(Op { angle: 0.9, axis: Vec3::Z, ..Op::none(Vec3::new(0.0, 0.2, 0.0)) });
        let step = s.finish(&mut m, &mut d);
        let posed = m.pos.clone();
        h.push(step, &m);
        let settle = |h: &mut crate::history::History, m: &mut SculptMesh, d: &mut Dirty| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
            loop {
                let u = h.update(m, d);
                d.finish(m);
                d.begin(m.pos.len());
                if h.idle() && !u.more {
                    return;
                }
                assert!(std::time::Instant::now() < end);
            }
        };
        settle(&mut h, &mut m, &mut d);
        assert_eq!(m.pos, posed, "keeping the step must not move the clay");
        h.request(false);
        settle(&mut h, &mut m, &mut d);
        assert_eq!(m.pos, was, "undo puts every point back, to the bit");
        h.request(true);
        settle(&mut h, &mut m, &mut d);
        assert_eq!(m.pos, posed, "redo poses it again, to the bit");
    }
}
