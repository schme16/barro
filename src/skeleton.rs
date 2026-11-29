//! A simple skeleton to pose the clay by: joints placed inside the model, chained into bones, each point of the clay given its bones and
//! shares of them (its skin), and a joint turned with its children following. The maths is here, GPU-free: where a joint sits, the
//! matrices a turn gives each bone, and the skin worked out on every core from the mesh and the bones. The card poses the clay from the
//! matrices while the pointer is down and the mesh takes the pose on release, as it does for the mask pose (`pose.rs`).
//!
//! A joint is a point in the object's own space with a parent (or none, a root). A bone runs from a joint's parent to the joint, so
//! turning a joint turns the bones below it: the ones from it to its children, and theirs. With **mirror** on, each joint left of the
//! middle has a twin on the right, and a turn of one is the mirrored turn of the other.

use std::sync::Arc;

use glam::{Affine3A, Quat, Vec3};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::mesh::{Adjacency, PAGE, SculptMesh};
use crate::pose::{MAX_BONES, Skin};

/// What the skeleton's joints keep in a project: where each is, its parent and its twin.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Props {
    pub joints: Vec<JointProps>,
    pub mirror: bool,
    /// Which object it belongs to, in the file's order (the first is 0).
    pub object: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct JointProps {
    pub pos: [f32; 3],
    pub parent: Option<u32>,
    pub twin: Option<u32>,
}

impl Default for JointProps {
    fn default() -> JointProps {
        JointProps { pos: [0.0; 3], parent: None, twin: None }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Joint {
    pub pos: Vec3,
    pub parent: Option<usize>,
    /// The joint on the other side of the middle, when mirror made one.
    pub twin: Option<usize>,
    /// A number that stays with the joint as others come and go, which is how undo finds it again.
    pub uid: u32,
    /// Where the joint stood when the skin was last worked out (the rest pose), and how far the bone ending at it has turned from then.
    pub rest: Vec3,
    pub rot: Quat,
}

#[derive(Clone, Debug)]
pub struct Skeleton {
    pub joints: Vec<Joint>,
    pub selected: Option<usize>,
    pub mirror: bool,
    next_uid: u32,
    /// Bumped whenever a joint is added, taken out or put somewhere else by the user: the skin no longer fits.
    pub shape_rev: u64,
}

impl Default for Skeleton {
    fn default() -> Skeleton {
        Skeleton { joints: Vec::new(), selected: None, mirror: true, next_uid: 1, shape_rev: 0 }
    }
}

/// What turning a joint did to the joints below it: a joint's number, and the bits of its position and its turn (xyz, then xyzw), old xor new, which undo and redo carry out.
pub type Moved = Vec<(u32, [u32; 7])>;

/// The turn the twin of a joint makes when the joint turns by `q`: the mirror image (across X) of a turn is a turn about the mirrored axis the other way.
pub fn mirrored_turn(q: Quat) -> Quat {
    Quat::from_xyzw(q.x, -q.y, -q.z, q.w)
}

fn mirror_x(p: Vec3) -> Vec3 {
    Vec3::new(-p.x, p.y, p.z)
}

fn bits(p: Vec3, q: Quat) -> [u32; 7] {
    [p.x.to_bits(), p.y.to_bits(), p.z.to_bits(), q.x.to_bits(), q.y.to_bits(), q.z.to_bits(), q.w.to_bits()]
}

fn from_bits(b: [u32; 7]) -> (Vec3, Quat) {
    let f = |i: usize| f32::from_bits(b[i]);
    (Vec3::new(f(0), f(1), f(2)), Quat::from_xyzw(f(3), f(4), f(5), f(6)))
}

impl Skeleton {
    pub fn is_empty(&self) -> bool {
        self.joints.is_empty()
    }

    /// The joints that have a parent, in order: bone `k` runs from that joint's parent to it.
    pub fn bone_joints(&self) -> Vec<usize> {
        (0..self.joints.len()).filter(|&j| self.joints[j].parent.is_some()).collect()
    }

    /// Whether `j` is below `root` (a child, or a child's child), not `root` itself.
    pub fn below(&self, j: usize, root: usize) -> bool {
        let mut at = self.joints[j].parent;
        let mut guard = 0;
        while let Some(p) = at {
            if p == root {
                return true;
            }
            at = self.joints[p].parent;
            guard += 1;
            if guard > self.joints.len() {
                break;
            }
        }
        false
    }

    /// Adds a joint at `pos` under `parent`, and (with mirror on, away from the middle) its twin under the parent's twin. Returns the new joint, or
    /// `None` when there are already as many bones as the card can pose.
    pub fn add(&mut self, pos: Vec3, parent: Option<usize>, centre_eps: f32) -> Option<usize> {
        let twin_pos = mirror_x(pos);
        let wants_twin = self.mirror && (pos.x - twin_pos.x).abs() > centre_eps;
        let bones_after = self.joints.iter().filter(|j| j.parent.is_some()).count() + if parent.is_some() { 1 + wants_twin as usize } else { 0 };
        if bones_after > MAX_BONES {
            return None;
        }
        let j = self.push(pos, parent);
        if wants_twin {
            let twin_parent = parent.map(|p| self.joints[p].twin.unwrap_or(p));
            let t = self.push(twin_pos, twin_parent);
            self.joints[j].twin = Some(t);
            self.joints[t].twin = Some(j);
        }
        self.selected = Some(j);
        self.shape_rev += 1;
        Some(j)
    }

    fn push(&mut self, pos: Vec3, parent: Option<usize>) -> usize {
        self.joints.push(Joint { pos, parent, twin: None, uid: self.next_uid, rest: pos, rot: Quat::IDENTITY });
        self.next_uid += 1;
        self.joints.len() - 1
    }

    /// Takes a joint out (and its twin, with mirror on); its children are joined to its parent.
    pub fn remove(&mut self, j: usize) {
        let mut gone = vec![j];
        if self.mirror
            && let Some(t) = self.joints[j].twin
        {
            gone.push(t);
        }
        gone.sort_unstable();
        gone.dedup();
        for &g in gone.iter().rev() {
            let parent = self.joints[g].parent;
            let uid = self.joints[g].uid;
            // Children first (so a twin's link doesn't point at a number that is about to shift).
            for k in 0..self.joints.len() {
                if self.joints[k].parent == Some(g) {
                    self.joints[k].parent = parent;
                }
                if self.joints[k].twin == Some(g) {
                    self.joints[k].twin = None;
                }
            }
            self.joints.remove(g);
            let fix = |x: Option<usize>| x.map(|i| if i > g { i - 1 } else { i });
            for jt in &mut self.joints {
                jt.parent = fix(jt.parent);
                jt.twin = fix(jt.twin);
            }
            let _ = uid;
        }
        self.selected = None;
        self.shape_rev += 1;
    }

    /// The matrices a turn of joint `j` by `q` (in the object's own space) gives each bone: the bones below it turned about it, the rest still.
    /// With mirror on, the twin's bones turn by the mirror image.
    pub fn turn_matrices(&self, j: usize, q: Quat) -> Vec<Affine3A> {
        let bones = self.bone_joints();
        let mut mats = vec![Affine3A::IDENTITY; bones.len()];
        let mut about = |root: usize, q: Quat| {
            let at = self.joints[root].pos;
            let m = Affine3A::from_translation(at) * Affine3A::from_quat(q) * Affine3A::from_translation(-at);
            for (k, &b) in bones.iter().enumerate() {
                if self.below(b, root) {
                    mats[k] = m;
                }
            }
        };
        about(j, q);
        if self.mirror
            && let Some(t) = self.joints[j].twin
        {
            about(t, mirrored_turn(q));
        }
        mats
    }

    /// Carries the turn out on the joints below the joint (and its twin's), and says what moved (old xor new, by joint number).
    pub fn apply_turn(&mut self, j: usize, q: Quat) -> Moved {
        let mut moved = Moved::new();
        let mut roots = vec![(j, q)];
        if self.mirror
            && let Some(t) = self.joints[j].twin
        {
            roots.push((t, mirrored_turn(q)));
        }
        for (root, q) in roots {
            let at = self.joints[root].pos;
            for k in 0..self.joints.len() {
                if self.below(k, root) {
                    let old = bits(self.joints[k].pos, self.joints[k].rot);
                    self.joints[k].pos = at + q * (self.joints[k].pos - at);
                    self.joints[k].rot = (q * self.joints[k].rot).normalize();
                    let new = bits(self.joints[k].pos, self.joints[k].rot);
                    moved.push((self.joints[k].uid, std::array::from_fn(|i| old[i] ^ new[i])));
                }
            }
        }
        moved
    }

    /// Undo or redo of a pose: each joint named takes its other side (joints taken out since are left alone).
    pub fn flip(&mut self, moved: &[(u32, [u32; 7])]) {
        for &(uid, x) in moved {
            if let Some(jt) = self.joints.iter_mut().find(|jt| jt.uid == uid) {
                let b = bits(jt.pos, jt.rot);
                (jt.pos, jt.rot) = from_bits(std::array::from_fn(|i| b[i] ^ x[i]));
            }
        }
    }

    /// The skin was just worked out for the joints as they stand: this is the rest pose now.
    pub fn set_rest(&mut self) {
        for j in &mut self.joints {
            j.rest = j.pos;
            j.rot = Quat::IDENTITY;
        }
    }

    /// The matrix each bone is carried by from the rest pose to where it stands (a turn from where it began, about its parent joint).
    pub fn rest_matrices(&self) -> Vec<Affine3A> {
        self.bone_joints()
            .into_iter()
            .map(|b| {
                let p = self.joints[b].parent.expect("a bone has a parent");
                Affine3A::from_translation(self.joints[p].pos) * Affine3A::from_quat(self.joints[b].rot) * Affine3A::from_translation(-self.joints[p].rest)
            })
            .collect()
    }

    /// Puts every joint back where it began, and says what that moved (for the undo step that goes with the clay).
    pub fn to_rest(&mut self) -> Moved {
        let mut moved = Moved::new();
        for j in &mut self.joints {
            let old = bits(j.pos, j.rot);
            (j.pos, j.rot) = (j.rest, Quat::IDENTITY);
            let new = bits(j.pos, j.rot);
            if old != new {
                moved.push((j.uid, std::array::from_fn(|i| old[i] ^ new[i])));
            }
        }
        moved
    }

    /// Whether any joint is away from where it began.
    pub fn posed(&self) -> bool {
        self.joints.iter().any(|j| j.pos != j.rest || j.rot != Quat::IDENTITY)
    }

    /// The bones as segments, for the skin: where each starts and ends.
    pub fn segments(&self) -> Vec<Segment> {
        let bones = self.bone_joints();
        let at = |j: usize| bones.iter().position(|&b| b == j);
        bones
            .iter()
            .map(|&b| {
                let p = self.joints[b].parent.expect("a bone has a parent");
                let mut near = Vec::new();
                // The bone that ends where this one starts, the bones that start where this one ends, and the ones beside it from the same joint.
                if let Some(k) = at(p) {
                    near.push(k);
                }
                for (k, &o) in bones.iter().enumerate() {
                    let op = self.joints[o].parent;
                    if o != b && (op == Some(b) || op == Some(p)) {
                        near.push(k);
                    }
                }
                Segment { a: self.joints[p].pos, b: self.joints[b].pos, near }
            })
            .collect()
    }

    pub fn props(&self, object: usize) -> Props {
        Props {
            joints: self.joints.iter().map(|j| JointProps { pos: j.pos.to_array(), parent: j.parent.map(|p| p as u32), twin: j.twin.map(|t| t as u32) }).collect(),
            mirror: self.mirror,
            object,
        }
    }

    pub fn from_props(p: &Props) -> Skeleton {
        let n = p.joints.len();
        let ok = |x: Option<u32>| x.map(|i| i as usize).filter(|&i| i < n);
        let joints = p.joints.iter().enumerate().map(|(k, j)| Joint { pos: Vec3::from(j.pos), parent: ok(j.parent).filter(|&q| q != k), twin: ok(j.twin).filter(|&q| q != k), uid: k as u32 + 1, rest: Vec3::from(j.pos), rot: Quat::IDENTITY }).collect();
        Skeleton { joints, selected: None, mirror: p.mirror, next_uid: n as u32 + 1, shape_rev: 1 }
    }
}

/// One bone for the skin: its two ends, and the bones that share a joint with it.
#[derive(Clone, Debug)]
pub struct Segment {
    pub a: Vec3,
    pub b: Vec3,
    pub near: Vec<usize>,
}

impl Segment {
    #[inline]
    pub fn distance(&self, p: Vec3) -> f32 {
        let ab = self.b - self.a;
        let l2 = ab.length_squared();
        let t = if l2 < 1e-12 { 0.0 } else { ((p - self.a).dot(ab) / l2).clamp(0.0, 1.0) };
        (p - (self.a + ab * t)).length()
    }
}

/// Where a click on the model puts a joint: the middle of the clay under it, found by a ray through to the far side (halfway between where
/// it goes in and where it comes out). `None` when the ray misses.
pub fn middle_under(mesh: &SculptMesh, origin: Vec3, dir: Vec3) -> Option<Vec3> {
    let (t1, _) = mesh.raycast(origin, dir)?;
    // Past the near surface, a little, then on to the next one: the far side of a solid, or the next layer of a shell.
    let nudge = (mesh.bounds().radius() * 1e-4).max(1e-6);
    let from = origin + dir * (t1 + nudge);
    match mesh.raycast(from, dir) {
        Some((t2, _)) => Some(from + dir * (t2 * 0.5)),
        None => Some(origin + dir * t1),
    }
}

/// What the skin needs from the mesh, held by the worker (the points are a copy; the rest are shared and don't change while it works).
pub struct SkinJob {
    pub pos: Vec<Vec3>,
    pub set_ids: Arc<Vec<u16>>,
    pub adj: Arc<Adjacency>,
    pub bones: Vec<Segment>,
}

impl SkinJob {
    pub fn of(mesh: &SculptMesh, bones: Vec<Segment>) -> SkinJob {
        SkinJob { pos: mesh.pos.clone(), set_ids: mesh.sets.ids().clone(), adj: mesh.adj.clone(), bones }
    }

    #[inline]
    fn set_of(&self, v: usize) -> usize {
        self.adj.tris_of(v as u32).first().map_or(0, |&t| self.set_ids.get(t as usize).copied().unwrap_or(0) as usize & 255)
    }
}

/// How wide the blend between two bones is, as a share of the thickness of the clay round the bone.
const BLEND: f32 = 0.35;

/// Works out each point's bones and their shares, on every core, a page of points at a time. A point takes the (up to four) bones it is nearest, by
/// the distance from the point to the bone, softened by `exp(-(gap / width)^2)` with the gap past the nearest one's and the width a share of the
/// clay's thickness round that bone. Where the model has face sets (the starter figures' head, torso, arms and legs), a bone belongs to the set
/// most of its nearest points are in, and a point only takes bones of its own set and the bones touching them, so a hand held against a thigh
/// doesn't take the thigh's weight. A point no bone is near enough to is still the nearest bone's.
pub fn compute_skin(job: &SkinJob) -> Skin {
    let nb = job.bones.len();
    let n = job.pos.len();
    if nb == 0 || n == 0 {
        return Skin { words: vec![0; n * 2] };
    }
    let nearest = |p: Vec3| -> (usize, f32) { (0..nb).map(|i| (i, job.bones[i].distance(p))).min_by(|a, b| a.1.total_cmp(&b.1)).expect("a bone") };
    // First pass: which set each bone's nearest points are in, and how thick the clay is round each.
    let chunk = PAGE * 16;
    let (hist, sum, count) = (0..n.div_ceil(chunk))
        .into_par_iter()
        .fold(
            || (vec![0u32; nb * 256], vec![0.0f64; nb], vec![0u32; nb]),
            |mut acc, c| {
                for v in c * chunk..((c + 1) * chunk).min(n) {
                    if !job.adj.alive(v as u32) {
                        continue;
                    }
                    let (i, d) = nearest(job.pos[v]);
                    let s = job.set_of(v);
                    if s != 0 {
                        acc.0[i * 256 + s] += 1;
                    }
                    acc.1[i] += d as f64;
                    acc.2[i] += 1;
                }
                acc
            },
        )
        .reduce(
            || (vec![0u32; nb * 256], vec![0.0f64; nb], vec![0u32; nb]),
            |mut a, b| {
                a.0.iter_mut().zip(&b.0).for_each(|(x, y)| *x += y);
                a.1.iter_mut().zip(&b.1).for_each(|(x, y)| *x += y);
                a.2.iter_mut().zip(&b.2).for_each(|(x, y)| *x += y);
                a
            },
        );
    // A bone's sets: the ones holding at least a fifth of the points that are nearest it.
    let home: Vec<[bool; 256]> = (0..nb)
        .map(|i| {
            let total: u32 = hist[i * 256..(i + 1) * 256].iter().sum();
            let mut h = [false; 256];
            for s in 1..256 {
                h[s] = total > 0 && hist[i * 256 + s] * 5 >= total;
            }
            h
        })
        .collect();
    let any_sets = hist.iter().any(|&c| c > 0);
    let widest = job.bones.iter().map(|b| b.a.distance(b.b)).fold(0.0f32, f32::max).max(1e-6);
    let thick: Vec<f32> = (0..nb).map(|i| if count[i] > 0 { (sum[i] / count[i] as f64) as f32 } else { widest * 0.2 }).collect();
    // The bones a point of set `s` may take: those at home in it and the ones touching them (all of them for a point in no set).
    let allowed: Vec<Vec<usize>> = (0..256)
        .map(|s| {
            if !any_sets || s == 0 {
                return (0..nb).collect();
            }
            let mut a: Vec<usize> = (0..nb).filter(|&i| home[i][s]).collect();
            if a.is_empty() {
                return (0..nb).collect();
            }
            let touching: Vec<usize> = a.iter().flat_map(|&i| job.bones[i].near.iter().copied()).collect();
            a.extend(touching);
            a.sort_unstable();
            a.dedup();
            a
        })
        .collect();
    let mut words = vec![0u32; n * 2];
    words.par_chunks_mut(PAGE * 2).enumerate().for_each(|(page, out)| {
        let mut ds: Vec<(usize, f32)> = Vec::with_capacity(nb);
        for (k, pair) in out.chunks_exact_mut(2).enumerate() {
            let v = page * PAGE + k;
            if !job.adj.alive(v as u32) {
                continue;
            }
            let p = job.pos[v];
            ds.clear();
            ds.extend(allowed[job.set_of(v)].iter().map(|&i| (i, job.bones[i].distance(p))));
            let (best, dmin) = ds.iter().copied().min_by(|a, b| a.1.total_cmp(&b.1)).expect("a bone");
            let width = (thick[best] * BLEND).max(1e-6);
            let mut top = [(0usize, 0.0f32); 4];
            for &(i, d) in &ds {
                let g = (d - dmin) / width;
                let w = (-g * g).exp();
                if w > top[3].1 {
                    top[3] = (i, w);
                    top.sort_by(|a, b| b.1.total_cmp(&a.1));
                }
            }
            let sum: f32 = top.iter().map(|t| t.1).sum();
            let mut bytes = [0u8; 4];
            let mut ids = [0u8; 4];
            let mut total = 0i32;
            for (s, t) in top.iter().enumerate() {
                ids[s] = t.0 as u8;
                bytes[s] = (t.1 / sum * 255.0).round() as u8;
                total += bytes[s] as i32;
            }
            // The first is the biggest: it takes up what rounding left over, so the four add to 255 exactly.
            bytes[0] = (bytes[0] as i32 + 255 - total).clamp(0, 255) as u8;
            pair.copy_from_slice(&Skin::pack(ids, bytes));
        }
    });
    Skin { words }
}

/// The joints of a standing person in an A pose, put in the clay of a starter figure (the man, the woman or the child) the way a click would: each one
/// in the middle of the clay seen from the front. The left side is placed and mirror makes the right. The places are shares of the figure's height,
/// taken from the realistic man; a woman, a stylised figure or a child is near enough to turn by.
pub fn human_rig(mesh: &SculptMesh) -> Skeleton {
    let ground = mesh.bounds().min.y;
    let h = mesh.bounds().max.y - ground;
    let mut s = Skeleton::default();
    let eps = mesh.bounds().radius() * 0.01;
    let mut put = |s: &mut Skeleton, x: f32, y: f32, parent: Option<usize>| -> Option<usize> {
        let at = middle_under(mesh, Vec3::new(x * h, ground + y * h, 5.0 * h), Vec3::NEG_Z)?;
        s.add(at, parent, eps)
    };
    let pelvis = put(&mut s, 0.0, 0.52, None);
    let spine = put(&mut s, 0.0, 0.70, pelvis);
    let neck = put(&mut s, 0.0, 0.86, spine);
    put(&mut s, 0.0, 0.93, neck);
    let shoulder = put(&mut s, 0.113, 0.81, spine);
    let elbow = put(&mut s, 0.193, 0.63, shoulder);
    put(&mut s, 0.229, 0.52, elbow);
    let hip = put(&mut s, 0.045, 0.49, pelvis);
    let knee = put(&mut s, 0.074, 0.29, hip);
    put(&mut s, 0.100, 0.075, knee);
    s.selected = None;
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leg() -> Skeleton {
        let mut s = Skeleton { mirror: false, ..Skeleton::default() };
        let a = s.add(Vec3::new(0.0, -1.0, 0.0), None, 0.01).unwrap();
        let b = s.add(Vec3::new(0.0, 0.0, 0.0), Some(a), 0.01).unwrap();
        s.add(Vec3::new(0.0, 1.0, 0.0), Some(b), 0.01).unwrap();
        s
    }

    fn rod() -> SculptMesh {
        let base = SculptMesh::icosphere(5, 0.3);
        SculptMesh::new(base.pos.iter().map(|p| Vec3::new(p.x, p.y * 6.0, p.z)).collect(), (*base.tris).clone())
    }

    #[test]
    fn bones_run_from_a_joints_parent_and_a_turn_takes_what_is_below() {
        let s = leg();
        assert_eq!(s.bone_joints(), vec![1, 2]);
        assert!(s.below(2, 1) && s.below(2, 0) && !s.below(1, 1) && !s.below(0, 1));
        let m = s.turn_matrices(1, Quat::from_rotation_z(0.5));
        assert_eq!(m[0], Affine3A::IDENTITY, "the bone above the joint stays");
        assert!(m[1].transform_point3(Vec3::new(0.0, 1.0, 0.0)).distance(Quat::from_rotation_z(0.5) * Vec3::Y) < 1e-6);
        assert!(m[1].transform_point3(Vec3::ZERO).length() < 1e-6, "the joint itself is the pivot");
    }

    #[test]
    fn mirror_makes_a_twin_across_x_and_a_turn_is_the_mirror_image() {
        let mut s = Skeleton::default();
        let root = s.add(Vec3::new(0.0, 0.0, 0.0), None, 0.01).unwrap();
        assert_eq!(s.joints.len(), 1, "a joint on the middle has no twin");
        let sh = s.add(Vec3::new(0.3, 0.0, 0.0), Some(root), 0.01).unwrap();
        let el = s.add(Vec3::new(0.6, 0.0, 0.0), Some(sh), 0.01).unwrap();
        assert_eq!(s.joints.len(), 5);
        let (sh2, el2) = (s.joints[sh].twin.unwrap(), s.joints[el].twin.unwrap());
        assert_eq!(s.joints[sh2].pos, Vec3::new(-0.3, 0.0, 0.0));
        assert_eq!(s.joints[el2].parent, Some(sh2), "the twin's parent is the parent's twin");
        assert_eq!(s.joints[sh2].parent, Some(root), "a joint on the middle is its own twin's parent");
        let q = Quat::from_rotation_z(0.8) * Quat::from_rotation_y(0.3);
        let moved = s.apply_turn(sh, q);
        assert_eq!(moved.len(), 2);
        let (a, b) = (s.joints[el].pos, s.joints[el2].pos);
        assert!((a.x + b.x).abs() < 1e-6 && (a.y - b.y).abs() < 1e-6 && (a.z - b.z).abs() < 1e-6, "the twin ends up the mirror image: {a:?} {b:?}");
    }

    #[test]
    fn a_pose_flips_back_and_forth_by_joint_number_to_the_bit() {
        let mut s = leg();
        let was: Vec<Vec3> = s.joints.iter().map(|j| j.pos).collect();
        let moved = s.apply_turn(1, Quat::from_rotation_x(0.7));
        let posed: Vec<Vec3> = s.joints.iter().map(|j| j.pos).collect();
        assert_ne!(was, posed);
        s.flip(&moved);
        assert_eq!(s.joints.iter().map(|j| j.pos).collect::<Vec<_>>(), was);
        s.flip(&moved);
        assert_eq!(s.joints.iter().map(|j| j.pos).collect::<Vec<_>>(), posed);
    }

    #[test]
    fn rest_matrices_carry_the_rest_pose_to_the_posed_one_and_back_to_rest_puts_joints_home() {
        let mut s = leg();
        let q = Quat::from_rotation_z(0.6);
        s.apply_turn(1, q);
        assert!(s.posed());
        let m = s.rest_matrices();
        assert_eq!(m[0], Affine3A::IDENTITY);
        assert!(m[1].transform_point3(Vec3::new(0.0, 1.0, 0.0)).distance(s.joints[2].pos) < 1e-5, "the bone's far end lands on its joint");
        let moved = s.to_rest();
        assert!(!s.posed());
        assert_eq!(s.joints[2].pos, Vec3::Y);
        s.flip(&moved);
        assert!(s.posed(), "undoing the rest pose poses it again");
    }

    #[test]
    fn taking_a_joint_out_joins_its_children_to_its_parent() {
        let mut s = leg();
        s.remove(1);
        assert_eq!(s.joints.len(), 2);
        assert_eq!(s.joints[1].parent, Some(0));
    }

    #[test]
    fn it_survives_a_save_and_a_load() {
        let mut s = Skeleton::default();
        let r = s.add(Vec3::ZERO, None, 0.01).unwrap();
        s.add(Vec3::new(0.4, 0.1, 0.0), Some(r), 0.01);
        let back = Skeleton::from_props(&serde_json::from_str(&serde_json::to_string(&s.props(2)).unwrap()).unwrap());
        assert_eq!(back.joints.len(), 3);
        assert_eq!(back.props(2), s.props(2));
    }

    #[test]
    fn a_click_puts_the_joint_in_the_middle_of_the_clay() {
        let m = rod();
        let mid = middle_under(&m, Vec3::new(0.2, 0.7, 3.0), Vec3::NEG_Z).expect("a hit");
        assert!(mid.z.abs() < 0.01, "halfway through the rod: {mid:?}");
        assert!(middle_under(&m, Vec3::new(5.0, 0.0, 3.0), Vec3::NEG_Z).is_none());
    }

    #[test]
    fn the_skin_follows_the_nearest_bone_and_blends_at_the_joint() {
        let m = rod();
        let s = leg();
        let job = SkinJob::of(&m, s.segments());
        let skin = compute_skin(&job);
        let share = |v: usize, bone: u8| -> f32 {
            let (ids, ws) = (skin.words[v * 2].to_le_bytes(), skin.words[v * 2 + 1].to_le_bytes());
            assert_eq!(ws.iter().map(|&w| w as u32).sum::<u32>(), 255, "shares add to the whole");
            (0..4).filter(|&k| ids[k] == bone).map(|k| ws[k] as f32 / 255.0).sum()
        };
        let (top, bottom, middle) = (0..m.pos.len()).fold((0, 0, 0), |(t, b, mid), v| {
            let y = m.pos[v].y;
            (if y > m.pos[t].y { v } else { t }, if y < m.pos[b].y { v } else { b }, if y.abs() < m.pos[mid].y.abs() { v } else { mid })
        });
        assert!(share(top, 1) > 0.95, "the top is the upper bone's: {}", share(top, 1));
        assert!(share(bottom, 0) > 0.95, "the bottom is the lower bone's");
        let (a, b) = (share(middle, 0), share(middle, 1));
        assert!(a > 0.25 && b > 0.25, "at the joint both bones hold: {a} {b}");
    }

    #[test]
    fn a_skeleton_pose_lands_the_points_where_the_bones_put_them() {
        use crate::brush::Dirty;
        use crate::pose::{Deform, Session};
        let mut m = rod();
        let s = leg();
        let skin = Arc::new(compute_skin(&SkinJob::of(&m, s.segments())));
        let was = m.pos.clone();
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        let mut session = Session::begin_skin(&m, skin.clone()).expect("points with bones");
        let q = Quat::from_rotation_z(1.0);
        let mats = s.turn_matrices(1, q);
        session.set(Deform::Skin(mats.clone()));
        session.finish(&mut m, &mut d);
        let top = (0..m.pos.len()).max_by(|&a, &b| was[a].y.total_cmp(&was[b].y)).unwrap();
        assert!(m.pos[top].distance(q * was[top]) < 0.02, "the tip turned with the upper bone: {:?} against {:?}", m.pos[top], q * was[top]);
        let bottom = (0..m.pos.len()).min_by(|&a, &b| was[a].y.total_cmp(&was[b].y)).unwrap();
        assert!(m.pos[bottom].distance(was[bottom]) < 1e-4, "the lower end held");
    }

    #[test]
    fn a_person_rig_in_the_starter_man_skins_a_hand_to_the_forearm_and_a_foot_to_the_shin() {
        let m = crate::starters::build(crate::starters::Figure::Male);
        let s = human_rig(&m);
        assert_eq!(s.joints.len(), 16, "ten placed, six of them with twins");
        assert_eq!(s.bone_joints().len(), 15);
        let skin = compute_skin(&SkinJob::of(&m, s.segments()));
        let bones = s.bone_joints();
        let top = |v: usize| -> usize {
            let (ids, ws) = (skin.words[v * 2].to_le_bytes(), skin.words[v * 2 + 1].to_le_bytes());
            assert_eq!(ws.iter().map(|&w| w as u32).sum::<u32>(), 255);
            bones[ids[(0..4).max_by_key(|&k| ws[k]).unwrap()] as usize]
        };
        let by = |f: &dyn Fn(Vec3) -> f32| (0..m.pos.len()).max_by(|&a, &b| f(m.pos[a]).total_cmp(&f(m.pos[b]))).unwrap();
        let wrist = top(by(&|p| p.x));
        assert!(s.joints[wrist].pos.x > 0.3 && s.joints[wrist].pos.y < 0.2, "the far hand follows the last bone of the arm: {:?}", s.joints[wrist].pos);
        assert!(s.joints[wrist].parent.is_some_and(|p| s.joints[p].pos.x > 0.0 && s.joints[p].pos.y > s.joints[wrist].pos.y), "its child joint is the wrist, past the elbow");
        let foot = top(by(&|p| -p.y));
        assert!(s.joints[foot].pos.y < -0.7, "the sole follows the shin: {:?}", s.joints[foot].pos);
        let head = top(by(&|p| p.y));
        assert!(s.joints[head].pos.y > 0.6 && s.joints[head].pos.x.abs() < 0.01, "the crown follows the neck to head bone");
        // Both sides are the same: a vertex and its mirror image take twin bones.
        let a = by(&|p| p.x);
        let b = by(&|p| -p.x);
        assert_eq!(s.joints[top(a)].twin, Some(top(b)), "the two hands follow twin bones");
    }
}
