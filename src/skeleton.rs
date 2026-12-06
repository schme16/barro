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
    /// What Rig it took the model for (`rig::Kind::code`); 0 when the joints were put in by hand.
    pub kind: u8,
    /// Which object it belongs to, in the file's order (the first is 0).
    pub object: usize,
    /// The skin and the rest shape the joints go with, kept in their own chunks (`skns` and `skrs`) rather than in `HEAD`'s JSON.
    #[serde(skip)]
    pub skin: Option<Arc<SkinStore>>,
}

/// What a project keeps of the skin, so a reopened project poses as it did: each point's bones and shares (two words a point, see `Skin`), and, when
/// the joints were away from their rest, where every point stood at rest (empty when they weren't: the rest shape is the shape then).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SkinStore {
    pub skin: Arc<Skin>,
    pub rest: Arc<Vec<Vec3>>,
    /// One bit a point, set where something but a pose by bones has moved it since the skin was made, so Rest pose is as exact after reopening
    /// as before. Empty when unknown (a file from before it, or joints at rest): every point then counts as sculpted if the joints are posed.
    pub sculpted: Arc<Vec<u64>>,
    /// One bit a point, set where the weight brush has been (empty: nowhere), so Remake skin can keep that painting and a reopened project knows it has some.
    pub painted: Arc<Vec<u64>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct JointProps {
    pub pos: [f32; 3],
    pub parent: Option<u32>,
    pub twin: Option<u32>,
    /// What the joint is called, when it has been named (empty: the name is worked out from where it sits, see `Skeleton::auto_name`).
    pub name: String,
    /// How far the joint's own frame (its rings, with Local on) is turned about its bone, in radians.
    pub roll: f32,
    /// Where the joint stood when the skin was made, and how far its bone has turned since (xyzw): saved so Rest pose goes back to the true rest
    /// after the project is reopened. Absent in a file from before: the joint's place is its rest.
    pub rest: Option<[f32; 3]>,
    pub rot: Option<[f32; 4]>,
    /// What part of the body Rig it made the joint (`rig::Role::code`); 0 for a joint put in by hand.
    pub role: u16,
}

impl Default for JointProps {
    fn default() -> JointProps {
        JointProps { pos: [0.0; 3], parent: None, twin: None, name: String::new(), roll: 0.0, rest: None, rot: None, role: 0 }
    }
}

#[derive(Clone, Debug, PartialEq)]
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
    /// What the joint is called; empty means it goes by the name `Skeleton::auto_name` works out.
    pub name: String,
    /// How far the joint's frame is turned about its bone, in radians (the rings stand in it with Local on).
    pub roll: f32,
    /// What part of the body the joint is (an arm's elbow, the head) when Rig it placed it: what grabbing a hand and the pose library go by (`rig.rs`).
    pub role: crate::rig::Role,
}

#[derive(Clone, Debug)]
pub struct Skeleton {
    pub joints: Vec<Joint>,
    pub selected: Option<usize>,
    pub mirror: bool,
    next_uid: u32,
    /// Bumped whenever a joint is added, taken out or put somewhere else by the user: the skin no longer fits.
    pub shape_rev: u64,
    /// What Rig it took the model for (a person, a four-legged animal, a bird, something else), or `None` for joints put in by hand.
    pub kind: crate::rig::Kind,
}

impl Skeleton {
    /// A number that differs when a joint has been put elsewhere, added, or taken out (where they stood at rest, and who they hang from).
    pub fn shape_hash(&self) -> u64 {
        let mut h = 0xcbf29ce484222325u64;
        let mut eat = |x: u32| h = (h ^ x as u64).wrapping_mul(0x100000001b3);
        for j in &self.joints {
            for c in j.rest.to_array() {
                eat(c.to_bits());
            }
            eat(j.parent.map_or(u32::MAX, |p| p as u32));
        }
        h
    }
}

impl Default for Skeleton {
    fn default() -> Skeleton {
        Skeleton { joints: Vec::new(), selected: None, mirror: true, next_uid: 1, shape_rev: 0, kind: crate::rig::Kind::None }
    }
}

/// What turning a joint did to the joints below it: a joint's number, and the bits of its position and its turn (xyz, then xyzw), old xor new, which undo and redo carry out.
pub type Moved = Vec<(u32, [u32; 7])>;

/// What a stroke of the weight brush changed: each point and its two words (old xor new, so the same list undoes and redoes the stroke).
#[derive(Clone, Debug, Default)]
pub struct WeightXor {
    /// Which skin it was painted on (the window's `Bound::epoch`).
    pub epoch: u64,
    pub words: Vec<(u32, [u32; 2])>,
    /// Set for Remake skin over painting: the skin before and the skin after, which undo and redo swap (`words` is empty then).
    pub swap: Option<Arc<SkinSwap>>,
}

/// A skin as the window holds it, kept by the history so Remake skin can be taken back.
#[derive(Clone, Debug)]
pub struct SkinState {
    pub epoch: u64,
    pub skin: Arc<Skin>,
    pub rest: Arc<Vec<Vec3>>,
    pub sculpted: Arc<Vec<u64>>,
    pub painted: Arc<Vec<u64>>,
    pub params: SkinParams,
    /// Where the joints stood (`Skeleton::shape_hash`), to tell whether the skin still fits them when it comes back.
    pub joints: u64,
}

/// The skin Remake skin replaced (`a`) and the one it made (`b`).
#[derive(Clone, Debug)]
pub struct SkinSwap {
    pub a: SkinState,
    pub b: SkinState,
}

impl SkinState {
    pub fn bytes(&self) -> usize {
        self.skin.words.len() * 4 + self.rest.len() * 12 + (self.sculpted.len() + self.painted.len()) * 8
    }
}

/// The turn the twin of a joint makes when the joint turns by `q`: the mirror image (across X) of a turn is a turn about the mirrored axis the other way.
pub fn mirrored_turn(q: Quat) -> Quat {
    Quat::from_xyzw(q.x, -q.y, -q.z, q.w)
}

/// `shoulder.L` the other way round: `.L` and `.R` swapped (or `.l` and `.r`, `_L` and `_R`); a name with neither is left as it is.
pub fn flip_side(name: &str) -> String {
    for (a, b) in [(".L", ".R"), (".R", ".L"), (".l", ".r"), (".r", ".l"), ("_L", "_R"), ("_R", "_L"), (" left", " right"), (" right", " left")] {
        if let Some(stem) = name.strip_suffix(a) {
            return format!("{stem}{b}");
        }
    }
    name.to_string()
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
        self.joints.push(Joint { pos, parent, twin: None, uid: self.next_uid, rest: pos, rot: Quat::IDENTITY, name: String::new(), roll: 0.0, role: crate::rig::Role::NONE });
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

    /// Hangs joint `j` from `parent` instead (or from nothing, a root of its own), and its twin from the parent's twin, with mirror on. False when
    /// it would hang from itself or from a joint below it (a loop), or would take more bones than the card can pose.
    pub fn reparent(&mut self, j: usize, parent: Option<usize>) -> bool {
        if j >= self.joints.len() || parent.is_some_and(|p| p >= self.joints.len() || p == j || self.below(p, j)) {
            return false;
        }
        let twin = self.joints[j].twin.filter(|_| self.mirror);
        let twin_parent = parent.map(|p| self.joints[p].twin.filter(|_| self.mirror).unwrap_or(p));
        if let (Some(t), Some(tp)) = (twin, twin_parent)
            && (tp == t || self.below(tp, t))
        {
            return false;
        }
        let gained = [Some(j), twin].iter().flatten().filter(|&&k| self.joints[k].parent.is_none()).count() * parent.is_some() as usize;
        if self.bone_joints().len() + gained > MAX_BONES {
            return false;
        }
        self.joints[j].parent = parent;
        if let Some(t) = twin {
            self.joints[t].parent = twin_parent;
        }
        self.shape_rev += 1;
        true
    }

    /// Puts a joint in halfway along the bone that ends at `j` (and along its twin's, with mirror on), so the bone bends there. The new joint is
    /// what the bone was: a tail's or a spine's joint stays one. `None` at rest only, for a root, or with no bones to spare.
    pub fn split(&mut self, j: usize) -> Option<usize> {
        self.joints.get(j)?.parent?;
        let twin = self.joints[j].twin.filter(|_| self.mirror);
        if self.posed() || self.bone_joints().len() + 1 + twin.is_some() as usize > MAX_BONES {
            return None;
        }
        let cut = |s: &mut Skeleton, k: usize| -> Option<usize> {
            let p = s.joints[k].parent?;
            let n = s.push((s.joints[k].pos + s.joints[p].pos) * 0.5, Some(p));
            if matches!(s.joints[k].role.part, crate::rig::Part::Tail | crate::rig::Part::Bend) {
                s.joints[n].role = s.joints[k].role;
            }
            s.joints[k].parent = Some(n);
            Some(n)
        };
        let n = cut(self, j)?;
        if let Some(t) = twin
            && let Some(m) = cut(self, t)
        {
            self.joints[n].twin = Some(m);
            self.joints[m].twin = Some(n);
        }
        self.selected = Some(n);
        self.shape_rev += 1;
        Some(n)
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

    /// Turns the joints below joint `j` by `q` (in the object's own space) about it, and nothing else: no twin follows (the rig's own posing keeps both sides apart).
    pub fn turn_alone(&mut self, j: usize, q: Quat) {
        let at = self.joints[j].pos;
        for k in 0..self.joints.len() {
            if self.below(k, j) {
                self.joints[k].pos = at + q * (self.joints[k].pos - at);
                self.joints[k].rot = (q * self.joints[k].rot).normalize();
            }
        }
    }

    /// Turns joint `k` and the joints below it by `q` about `at`, and nothing else: the branch from a joint with other branches (a spider's leg
    /// from its body), which `turn_alone` on the body would take every leg round with.
    pub fn turn_branch(&mut self, k: usize, at: Vec3, q: Quat) {
        for i in 0..self.joints.len() {
            if i == k || self.below(i, k) {
                self.joints[i].pos = at + q * (self.joints[i].pos - at);
                self.joints[i].rot = (q * self.joints[i].rot).normalize();
            }
        }
    }

    /// How many joints hang from `j`.
    pub fn children(&self, j: usize) -> usize {
        self.joints.iter().filter(|k| k.parent == Some(j)).count()
    }

    /// Carries every joint along by `d` without turning any (the bones' matrices come out as plain moves).
    pub fn shift_all(&mut self, d: Vec3) {
        for j in &mut self.joints {
            j.pos += d;
        }
    }

    /// What differs between this pose and `before`'s (the same joints): each joint that moved or turned, old xor new, for the history.
    pub fn moved_since(&self, before: &Skeleton) -> Moved {
        self.joints
            .iter()
            .zip(&before.joints)
            .filter_map(|(now, was)| {
                let (a, b) = (bits(was.pos, was.rot), bits(now.pos, now.rot));
                (a != b).then(|| (now.uid, std::array::from_fn(|i| a[i] ^ b[i])))
            })
            .collect()
    }

    /// The matrix each bone needs to go from where `from` holds it to where this pose does (what the card is given while a pose is dragged:
    /// the clay is still shaped as `from`'s pose).
    pub fn matrices_from(&self, from: &Skeleton) -> Vec<Affine3A> {
        self.rest_matrices().into_iter().zip(from.rest_matrices()).map(|(now, was)| now * was.inverse()).collect()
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

    /// Puts joint `j` somewhere else (and its twin, with mirror on, at the mirror image), as the skeleton stands at rest: the skin no longer fits.
    /// `false` when a joint is away from its rest (a pose in the mesh), which moving a joint under would leave the skin and the clay disagreeing about.
    pub fn move_joint(&mut self, j: usize, to: Vec3) -> bool {
        if self.posed() {
            return false;
        }
        let mut set = |s: &mut Skeleton, k: usize, p: Vec3| {
            s.joints[k].pos = p;
            s.joints[k].rest = p;
        };
        set(self, j, to);
        if self.mirror
            && let Some(t) = self.joints[j].twin
        {
            set(self, t, mirror_x(to));
        }
        self.shape_rev += 1;
        true
    }

    /// Names joint `j` (and its twin the mirror way, with mirror on: `shoulder.L` gives `shoulder.R`). An empty name goes back to the automatic one.
    pub fn rename(&mut self, j: usize, name: &str) {
        let name = name.trim().to_string();
        self.joints[j].name = name.clone();
        if self.mirror
            && let Some(t) = self.joints[j].twin
        {
            self.joints[t].name = flip_side(&name);
        }
    }

    /// How far joint `j`'s frame is turned about its bone (and its twin's the other way, with mirror on).
    pub fn set_roll(&mut self, j: usize, roll: f32) {
        self.joints[j].roll = roll;
        if self.mirror
            && let Some(t) = self.joints[j].twin
        {
            self.joints[t].roll = -roll;
        }
    }

    /// What joint `j` is called: the name it was given, or one worked out from where it sits: a joint of the middle line goes `root`, `spine`,
    /// `chest`, `neck`, `head` up from the first, and a limb off to one side goes `shoulder`, `elbow`, `wrist`, `hand` (above the root) or `hip`,
    /// `knee`, `ankle`, `foot`, `toe` (below it), each with `.L` (to the +X side) or `.R`. Anything it can't place is `joint N`.
    pub fn auto_name(&self, j: usize) -> String {
        if !self.joints[j].name.is_empty() {
            return self.joints[j].name.clone();
        }
        let roots: Vec<usize> = (0..self.joints.len()).filter(|&k| self.joints[k].parent.is_none()).collect();
        let Some(&top) = roots.first() else { return format!("joint {}", j + 1) };
        let reach = self.joints.iter().map(|k| k.rest.distance(self.joints[top].rest)).fold(0.0f32, f32::max).max(1e-6);
        let side_eps = reach * 0.04;
        let side = |k: usize| -> &'static str {
            let x = self.joints[k].rest.x;
            if x > side_eps {
                ".L"
            } else if x < -side_eps {
                ".R"
            } else {
                ""
            }
        };
        // How many joints up the chain `k` is, and the first joint of its chain that is off to a side (where the limb starts).
        let chain = |k: usize| -> (Vec<usize>, Option<usize>) {
            let mut up = vec![k];
            let mut at = self.joints[k].parent;
            while let Some(p) = at {
                if up.len() > self.joints.len() {
                    break;
                }
                up.push(p);
                at = self.joints[p].parent;
            }
            up.reverse();
            let limb = up.iter().position(|&q| !side(q).is_empty());
            (up, limb)
        };
        let (up, limb) = chain(j);
        let root_y = self.joints[up[0]].rest.y;
        match limb {
            Some(from) => {
                let depth = up.len() - 1 - from;
                let arm = self.joints[up[from]].rest.y > root_y + reach * 0.1;
                let part = if arm {
                    ["shoulder", "elbow", "wrist", "hand", "finger"]
                } else {
                    ["hip", "knee", "ankle", "foot", "toe"]
                };
                match part.get(depth) {
                    Some(n) => format!("{n}{}", side(j)),
                    None => format!("joint {}", j + 1),
                }
            }
            None => {
                // The middle line: its names by how high each joint is among those on the line that share the chain.
                let depth = up.len() - 1;
                let names = ["root", "spine", "chest", "neck", "head"];
                // A short spine is root, spine, neck, head; a longer one has a chest.
                let line_len = self.joints.iter().enumerate().filter(|(k, _)| side(*k).is_empty() && self.below(*k, up[0]) || *k == up[0]).count();
                let at = if line_len <= 4 && depth >= 2 { depth + 1 } else { depth };
                match names.get(at) {
                    Some(n) => (*n).to_string(),
                    None => format!("joint {}", j + 1),
                }
            }
        }
    }

    /// The axes of joint `j`'s own frame, in the object's space: `y` along its bone (from its parent, or for a root toward its first child), `x`
    /// across it as far as roll turns it from the way most facing the front (the object's Z, or X where the bone points that way), `z` the rest, all
    /// carried with the joint as it turns. For the rings, with Local on.
    pub fn frame(&self, j: usize) -> [Vec3; 3] {
        let jt = &self.joints[j];
        let along = match jt.parent {
            Some(p) => jt.rest - self.joints[p].rest,
            None => self.joints.iter().find(|k| k.parent == Some(j)).map_or(Vec3::Y, |c| c.rest - jt.rest),
        }
        .normalize_or(Vec3::Y);
        let front = if along.dot(Vec3::Z).abs() > 0.9 { Vec3::X } else { Vec3::Z };
        let x0 = (front - along * front.dot(along)).normalize();
        let x = Quat::from_axis_angle(along, jt.roll) * x0;
        let z = x.cross(along);
        [jt.rot * x, jt.rot * along, jt.rot * z]
    }

    pub fn props(&self, object: usize) -> Props {
        Props {
            joints: self
                .joints
                .iter()
                .map(|j| JointProps {
                    pos: j.pos.to_array(),
                    parent: j.parent.map(|p| p as u32),
                    twin: j.twin.map(|t| t as u32),
                    name: j.name.clone(),
                    roll: j.roll,
                    rest: (j.rest != j.pos).then(|| j.rest.to_array()),
                    rot: (j.rot != Quat::IDENTITY).then(|| j.rot.to_array()),
                    role: j.role.code(),
                })
                .collect(),
            mirror: self.mirror,
            kind: self.kind.code(),
            object,
            skin: None,
        }
    }

    pub fn from_props(p: &Props) -> Skeleton {
        let n = p.joints.len();
        let ok = |x: Option<u32>| x.map(|i| i as usize).filter(|&i| i < n);
        let joints = p
            .joints
            .iter()
            .enumerate()
            .map(|(k, j)| Joint {
                pos: Vec3::from(j.pos),
                parent: ok(j.parent).filter(|&q| q != k),
                twin: ok(j.twin).filter(|&q| q != k),
                uid: k as u32 + 1,
                rest: Vec3::from(j.rest.unwrap_or(j.pos)),
                rot: j.rot.map_or(Quat::IDENTITY, |q| Quat::from_array(q).normalize()),
                name: j.name.clone(),
                roll: j.roll,
                role: crate::rig::Role::from_code(j.role),
            })
            .collect();
        Skeleton { joints, selected: None, mirror: p.mirror, next_uid: n as u32 + 1, shape_rev: 1, kind: crate::rig::Kind::from_code(p.kind) }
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

/// How the skin is worked out, which the panel sets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkinParams {
    /// Walk the distance along the surface from each bone, not through the air, so a hand held against a thigh doesn't take the thigh's weight,
    /// with face sets or without.
    pub geodesic: bool,
    /// How many rounds of averaging each point's shares with its neighbours' (0 leaves the first guess as it is).
    pub smooth: u8,
    /// How wide the blend between two bones is, as a share of the thickness of the clay round the thinner of them (small is tight, a hinge).
    pub blend: f32,
}

impl Default for SkinParams {
    fn default() -> SkinParams {
        SkinParams { geodesic: true, smooth: 2, blend: BLEND }
    }
}

impl SkinParams {
    /// A number that differs when the settings do, for telling a skin that is still good from one that isn't.
    pub fn stamp(&self) -> u64 {
        self.geodesic as u64 | (self.smooth as u64) << 1 | (self.blend.to_bits() as u64) << 8
    }
}

/// What the skin needs from the mesh, held by the worker (the points are a copy; the rest are shared and don't change while it works).
pub struct SkinJob {
    pub pos: Vec<Vec3>,
    pub set_ids: Arc<Vec<u16>>,
    pub adj: Arc<Adjacency>,
    pub bones: Vec<Segment>,
    pub params: SkinParams,
}

impl SkinJob {
    pub fn of(mesh: &SculptMesh, bones: Vec<Segment>) -> SkinJob {
        SkinJob::with(mesh, bones, SkinParams::default())
    }

    pub fn with(mesh: &SculptMesh, bones: Vec<Segment>, params: SkinParams) -> SkinJob {
        SkinJob { pos: mesh.pos.clone(), set_ids: mesh.sets.ids().clone(), adj: mesh.adj.clone(), bones, params }
    }

    #[inline]
    fn set_of(&self, v: usize) -> usize {
        self.adj.tris_of(v as u32).first().map_or(0, |&t| self.set_ids.get(t as usize).copied().unwrap_or(0) as usize & 255)
    }
}

/// How wide the blend between two bones is, as a share of the thickness of the clay round the bone.
pub const BLEND: f32 = 0.3;

/// A point past the reach of a bone's walk along the surface.
const FAR: f32 = f32::INFINITY;

/// How far past the edge of a bone's own clay its walk goes along the surface, in widths of the blend: beyond this the weight is nothing.
const REACH: f32 = 4.0;

/// The surface walk from one bone: out from the edge of the clay that is nearest it, over the clay that is nearer another bone, as far as `cutoff`.
/// (Inside its own clay a point's distance is the straight one to the bone.) Returns each point reached with its distance, by point number.
fn walk_from(job: &SkinJob, near: &[u8], bone: u8, seeds: &[(u32, f32)], cutoff: f32, scratch: &mut Vec<f32>) -> Vec<(u32, f32)> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    if scratch.len() != job.pos.len() {
        *scratch = vec![FAR; job.pos.len()];
    }
    let mut heap: BinaryHeap<Reverse<(u32, u32)>> = BinaryHeap::with_capacity(seeds.len() * 2);
    for &(v, d) in seeds {
        heap.push(Reverse((d.to_bits(), v)));
        scratch[v as usize] = scratch[v as usize].min(d);
    }
    let mut touched: Vec<u32> = Vec::with_capacity(seeds.len() * 4);
    while let Some(Reverse((bits, v))) = heap.pop() {
        let d = f32::from_bits(bits);
        if d > scratch[v as usize] {
            continue;
        }
        let at = job.pos[v as usize];
        for &nb in job.adj.neighbours(v) {
            let nbi = nb as usize;
            if near[nbi] == bone || !job.adj.alive(nb) {
                continue;
            }
            let nd = d + (job.pos[nbi] - at).length();
            if nd <= cutoff && nd < scratch[nbi] {
                if scratch[nbi] == FAR {
                    touched.push(nb);
                }
                scratch[nbi] = nd;
                heap.push(Reverse((nd.to_bits(), nb)));
            }
        }
    }
    let mut out: Vec<(u32, f32)> = touched.iter().map(|&v| (v, scratch[v as usize])).collect();
    for &v in &touched {
        scratch[v as usize] = FAR;
    }
    for &(v, _) in seeds {
        scratch[v as usize] = FAR;
    }
    out.sort_unstable_by_key(|e| e.0);
    out
}

/// The four biggest of the shares `candidates` (bone, distance) give, as bytes adding to 255: a bone takes `exp(-(gap / width)^2)` for its gap past the
/// nearest one's, the width a share (`blend`) of the thickness of the clay round the thinner of the two bones.
fn shares(candidates: &[(usize, f32)], thick: &[f32], blend: f32) -> ([u8; 4], [u8; 4]) {
    let (best, dmin) = candidates.iter().copied().min_by(|a, b| a.1.total_cmp(&b.1)).expect("a bone");
    let mut top = [(0usize, 0.0f32); 4];
    for &(i, d) in candidates {
        let width = (thick[best].min(thick[i]) * blend).max(1e-6);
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
    (ids, bytes)
}

/// One round of averaging each point's shares with its neighbours' (a point only listens to neighbours in its own face set, so a seam that was
/// cut on purpose stays), keeping the four biggest.
fn smooth_once(job: &SkinJob, words: &[u32], vset: &[u8], sets: bool) -> Vec<u32> {
    let n = job.pos.len();
    let mut out = vec![0u32; n * 2];
    out.par_chunks_mut(PAGE * 2).enumerate().for_each(|(page, chunk)| {
        let mut acc: Vec<(u8, f32)> = Vec::with_capacity(32);
        let mut heard: Vec<u32> = Vec::with_capacity(16);
        for (k, pair) in chunk.chunks_exact_mut(2).enumerate() {
            let v = page * PAGE + k;
            if v >= n || !job.adj.alive(v as u32) || words[v * 2 + 1] == 0 {
                continue;
            }
            acc.clear();
            let mut add = |w: usize, scale: f32, acc: &mut Vec<(u8, f32)>| {
                let (b, ws) = (words[w * 2].to_le_bytes(), words[w * 2 + 1].to_le_bytes());
                for j in 0..4 {
                    if ws[j] > 0 {
                        let x = ws[j] as f32 / 255.0 * scale;
                        match acc.iter_mut().find(|e| e.0 == b[j]) {
                            Some(e) => e.1 += x,
                            None => acc.push((b[j], x)),
                        }
                    }
                }
            };
            let set = if sets { vset[v] } else { 0 };
            heard.clear();
            heard.extend(job.adj.neighbours(v as u32).iter().copied().filter(|&nb| words[nb as usize * 2 + 1] != 0 && (!sets || vset[nb as usize] == set)));
            let keep = if heard.is_empty() { 1.0 } else { 0.5 };
            add(v, keep, &mut acc);
            for &nb in &heard {
                add(nb as usize, (1.0 - keep) / heard.len() as f32, &mut acc);
            }
            acc.sort_by(|a, b| b.1.total_cmp(&a.1));
            acc.truncate(4);
            let sum: f32 = acc.iter().map(|e| e.1).sum();
            let (mut ids, mut bytes, mut total) = ([0u8; 4], [0u8; 4], 0i32);
            for (s, e) in acc.iter().enumerate() {
                ids[s] = e.0;
                bytes[s] = (e.1 / sum * 255.0).round() as u8;
                total += bytes[s] as i32;
            }
            bytes[0] = (bytes[0] as i32 + 255 - total).clamp(0, 255) as u8;
            pair.copy_from_slice(&Skin::pack(ids, bytes));
        }
    });
    out
}

/// Works out each point's bones and their shares, on every core, a page of points at a time. A point takes the (up to four) bones it is nearest, by
/// the distance from the point to the bone (along the surface, from the edge of the clay that is nearest the bone, when `params.geodesic` is on;
/// through the air otherwise), softened by `exp(-(gap / width)^2)` with the gap past the nearest one's and the width a share of the clay's
/// thickness round the thinner of the two bones. Where the model has face sets (the starter figures' head, torso, arms and legs), a bone belongs to
/// the set most of its nearest points are in, and a point only takes bones of its own set and the bones touching them. Then the shares are averaged
/// with the neighbours' `params.smooth` times. A point no bone is near enough to is still the nearest bone's.
pub fn compute_skin(job: &SkinJob) -> Skin {
    let nb = job.bones.len();
    let n = job.pos.len();
    if nb == 0 || n == 0 {
        return Skin { words: vec![0; n * 2] };
    }
    // First pass: each point's nearest bone (through the air), which set each bone's nearest points are in, and how thick the clay is round each.
    // Each point's face set, looked up once (the walk, the shares and the smoothing all ask for it many times a point).
    let mut vset = vec![0u8; n];
    vset.par_chunks_mut(PAGE * 16).enumerate().for_each(|(c, out)| {
        for (k, s) in out.iter_mut().enumerate() {
            *s = job.set_of(c * PAGE * 16 + k) as u8;
        }
    });
    let mut near = vec![0u8; n];
    let mut near_d = vec![0.0f32; n];
    let chunk = PAGE * 16;
    let nearest = |p: Vec3| -> (usize, f32) { (0..nb).map(|i| (i, job.bones[i].distance(p))).min_by(|a, b| a.1.total_cmp(&b.1)).expect("a bone") };
    let (hist, sum, count) = near
        .par_chunks_mut(chunk)
        .zip(near_d.par_chunks_mut(chunk))
        .enumerate()
        .fold(
            || (vec![0u32; nb * 256], vec![0.0f64; nb], vec![0u32; nb]),
            |mut acc, (c, (nr, nd))| {
                for k in 0..nr.len() {
                    let v = c * chunk + k;
                    if !job.adj.alive(v as u32) {
                        continue;
                    }
                    let (i, d) = nearest(job.pos[v]);
                    nr[k] = i as u8;
                    nd[k] = d;
                    let s = vset[v] as usize;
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
    let blend = job.params.blend.max(0.02);
    // The walks along the surface: one a bone, from the points on the edge of its clay, as far as a weight could still be worth anything.
    let walks: Vec<Vec<(u32, f32)>> = if job.params.geodesic {
        let seeds: Vec<Vec<(u32, f32)>> = (0..n.div_ceil(chunk))
            .into_par_iter()
            .fold(
                || vec![Vec::new(); nb],
                |mut acc, c| {
                    for v in c * chunk..((c + 1) * chunk).min(n) {
                        if job.adj.alive(v as u32) && job.adj.neighbours(v as u32).iter().any(|&o| near[o as usize] != near[v] && job.adj.alive(o)) {
                            acc[near[v] as usize].push((v as u32, near_d[v]));
                        }
                    }
                    acc
                },
            )
            .reduce(
                || vec![Vec::new(); nb],
                |mut a, b| {
                    for (x, y) in a.iter_mut().zip(b) {
                        x.extend(y);
                    }
                    a
                },
            );
        let thickest = thick.iter().copied().fold(0.0f32, f32::max);
        (0..nb)
            .into_par_iter()
            .map_init(Vec::new, |scratch, i| {
                let reach = REACH * blend * thick[i].max(thickest * 0.5);
                let cutoff = seeds[i].iter().map(|s| s.1).fold(0.0f32, f32::max) + reach;
                walk_from(job, &near, i as u8, &seeds[i], cutoff, scratch)
            })
            .collect()
    } else {
        Vec::new()
    };
    let mut words = vec![0u32; n * 2];
    words.par_chunks_mut(PAGE * 2).enumerate().for_each(|(page, out)| {
        let first = page * PAGE;
        let mut cands: Vec<(usize, f32)> = Vec::with_capacity(nb);
        // This page's distances along the surface, bone by bone, where the walks reached.
        let mut reached: Vec<Vec<(u32, f32)>> = Vec::new();
        if job.params.geodesic {
            for w in &walks {
                let from = w.partition_point(|e| (e.0 as usize) < first);
                let to = w.partition_point(|e| (e.0 as usize) < first + PAGE);
                reached.push(w[from..to].to_vec());
            }
        }
        let mut local = vec![FAR; nb * PAGE];
        for (i, r) in reached.iter().enumerate() {
            for &(v, d) in r {
                local[i * PAGE + v as usize - first] = d;
            }
        }
        for (k, pair) in out.chunks_exact_mut(2).enumerate() {
            let v = first + k;
            if !job.adj.alive(v as u32) {
                continue;
            }
            let p = job.pos[v];
            cands.clear();
            if job.params.geodesic {
                for &i in &allowed[vset[v] as usize] {
                    let d = if near[v] as usize == i { near_d[v] } else { local[i * PAGE + k] };
                    if d < FAR {
                        cands.push((i, d));
                    }
                }
                if cands.is_empty() {
                    cands.push((near[v] as usize, near_d[v]));
                }
            } else {
                cands.extend(allowed[vset[v] as usize].iter().map(|&i| (i, job.bones[i].distance(p))));
            }
            let (ids, bytes) = shares(&cands, &thick, blend);
            pair.copy_from_slice(&Skin::pack(ids, bytes));
        }
    });
    drop(walks);
    for _ in 0..job.params.smooth {
        words = smooth_once(job, &words, &vset, any_sets);
    }
    Skin { words }
}

/// How much of bone `bone` point `v` follows, 0 to 1.
pub fn weight_of(skin: &Skin, v: usize, bone: u8) -> f32 {
    let (ids, ws) = (skin.words[v * 2].to_le_bytes(), skin.words[v * 2 + 1].to_le_bytes());
    (0..4).filter(|&k| ids[k] == bone).map(|k| ws[k] as f32 / 255.0).sum()
}

/// A point's two words after the brush moves `delta` (a share, minus to take away) of its weight towards `bone`: that bone's share goes up (or down)
/// by `delta` and the others give way (or fill in) in proportion, so the four still add to 255. A point that has no other bone can't have this one
/// taken away, and one with no bones at all is left as it is.
pub fn paint_words(words: [u32; 2], bone: u8, delta: f32) -> [u32; 2] {
    let (ids, ws) = (words[0].to_le_bytes(), words[1].to_le_bytes());
    let mut others: Vec<(u8, f32)> = (0..4).filter(|&k| ws[k] > 0 && ids[k] != bone).map(|k| (ids[k], ws[k] as f32 / 255.0)).collect();
    let current: f32 = (0..4).filter(|&k| ws[k] > 0 && ids[k] == bone).map(|k| ws[k] as f32 / 255.0).sum();
    if current == 0.0 && others.is_empty() {
        return words;
    }
    let others_sum: f32 = others.iter().map(|e| e.1).sum();
    if others_sum < 1e-6 && delta < 0.0 {
        return words;
    }
    let share = (current + delta).clamp(0.0, 1.0);
    let mut all: Vec<(u8, f32)> = Vec::with_capacity(5);
    if share > 0.0 {
        all.push((bone, share));
    }
    if others_sum > 1e-6 {
        let k = (1.0 - share) / others_sum;
        all.extend(others.drain(..).map(|(i, w)| (i, w * k)));
    }
    all.sort_by(|a, b| b.1.total_cmp(&a.1));
    all.truncate(4);
    let sum: f32 = all.iter().map(|e| e.1).sum();
    let (mut nids, mut bytes, mut total) = ([0u8; 4], [0u8; 4], 0i32);
    for (s, e) in all.iter().enumerate() {
        nids[s] = e.0;
        bytes[s] = (e.1 / sum * 255.0).round() as u8;
        total += bytes[s] as i32;
    }
    bytes[0] = (bytes[0] as i32 + 255 - total).clamp(0, 255) as u8;
    Skin::pack(nids, bytes)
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
        session.set(Deform::Skin(mats.clone(), crate::pose::Blend::default()));
        session.finish(&mut m, &mut d);
        let top = (0..m.pos.len()).max_by(|&a, &b| was[a].y.total_cmp(&was[b].y)).unwrap();
        assert!(m.pos[top].distance(q * was[top]) < 0.02, "the tip turned with the upper bone: {:?} against {:?}", m.pos[top], q * was[top]);
        let bottom = (0..m.pos.len()).min_by(|&a, &b| was[a].y.total_cmp(&was[b].y)).unwrap();
        assert!(m.pos[bottom].distance(was[bottom]) < 1e-4, "the lower end held");
    }

    /// Poses the rod with each turn in `turns` (a joint, an angle about z, and the blend that made it), one session apiece as the window does.
    fn pose_with(m: &mut SculptMesh, s: &mut Skeleton, skin: &Arc<Skin>, turns: &[(usize, f32, crate::pose::Blend)]) {
        use crate::brush::Dirty;
        use crate::pose::{Deform, Session};
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        for &(joint, angle, blend) in turns {
            let q = Quat::from_rotation_z(angle);
            let mut session = Session::begin_skin(m, skin.clone()).expect("points with bones");
            session.set(Deform::Skin(s.turn_matrices(joint, q), blend));
            s.apply_turn(joint, q);
            session.finish(m, &mut d);
        }
    }

    #[test]
    fn rest_pose_after_linear_and_dual_quaternion_poses_mixed_is_the_rest_to_the_bit() {
        use crate::brush::Dirty;
        use crate::pose::{Blend, Session};
        let mut m = rod();
        let mut s = leg();
        let skin = Arc::new(compute_skin(&SkinJob::of(&m, s.segments())));
        s.set_rest();
        let was = m.pos.clone();
        let rest = Arc::new(was.clone());
        pose_with(&mut m, &mut s, &skin, &[(1, 1.0, Blend::Linear), (1, -0.4, Blend::Dual), (1, 0.7, Blend::Linear), (1, 0.3, Blend::Dual)]);
        assert!(s.posed() && m.pos.iter().zip(&was).any(|(a, b)| a.distance(*b) > 0.1), "it is posed");
        // Rest with a blend that is neither the last pose's nor any one pose's: the points still come back as they were.
        for blend in [Blend::Linear, Blend::Dual] {
            let mut back = SculptMesh::new(m.pos.clone(), (*m.tris).clone());
            let mut d = Dirty::default();
            d.begin(back.pos.len());
            let sculpted = Arc::new(vec![0u64; back.pos.len().div_ceil(64)]);
            let mut session = Session::begin_rest(&back, skin.clone(), rest.clone(), sculpted, s.rest_matrices(), blend).expect("a rest pose");
            session.finish(&mut back, &mut d);
            let same = back.pos.iter().zip(&was).all(|(a, b)| a.x.to_bits() == b.x.to_bits() && a.y.to_bits() == b.y.to_bits() && a.z.to_bits() == b.z.to_bits());
            assert!(same, "every point is exactly where it stood, with {blend:?} on");
        }
    }

    #[test]
    fn rest_pose_keeps_what_was_sculpted_since_and_only_that() {
        use crate::brush::Dirty;
        use crate::pose::{Blend, Session};
        let mut m = rod();
        let mut s = leg();
        let skin = Arc::new(compute_skin(&SkinJob::of(&m, s.segments())));
        s.set_rest();
        let was = m.pos.clone();
        pose_with(&mut m, &mut s, &skin, &[(1, 0.8, Blend::Dual)]);
        // A bump on the point at the top, marked as sculpted.
        let top = (0..m.pos.len()).max_by(|&a, &b| was[a].y.total_cmp(&was[b].y)).unwrap();
        m.pos[top] += Vec3::new(0.0, 0.0, 0.05);
        let mut sculpted = vec![0u64; m.pos.len().div_ceil(64)];
        sculpted[top / 64] |= 1 << (top % 64);
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        let mut session = Session::begin_rest(&m, skin, Arc::new(was.clone()), Arc::new(sculpted), s.rest_matrices(), Blend::Dual).unwrap();
        session.release(&m);
        session.finish(&mut m, &mut d);
        assert!(m.pos[top].distance(was[top] + Vec3::new(0.0, 0.0, 0.05)) < 1e-4, "the bump stays: {:?}", m.pos[top] - was[top]);
        let others = (0..m.pos.len()).filter(|&v| v != top).all(|v| m.pos[v].to_array().map(f32::to_bits) == was[v].to_array().map(f32::to_bits));
        assert!(others, "nothing else moved from the rest");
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

    /// Two rods side by side with a gap of 0.05 (not joined: the surface between them is a long way round), a bone down each.
    fn two_rods() -> (SculptMesh, Vec<Segment>) {
        let base = SculptMesh::icosphere(4, 0.2);
        let n = base.pos.len() as u32;
        let mut pos: Vec<Vec3> = base.pos.iter().map(|p| Vec3::new(p.x - 0.225, p.y * 4.0, p.z)).collect();
        pos.extend(base.pos.iter().map(|p| Vec3::new(p.x + 0.225, p.y * 4.0, p.z)));
        let mut tris = (*base.tris).clone();
        tris.extend(base.tris.iter().map(|t| [t[0] + n, t[1] + n, t[2] + n]));
        let seg = |x: f32| Segment { a: Vec3::new(x, -0.5, 0.0), b: Vec3::new(x, 0.5, 0.0), near: Vec::new() };
        (SculptMesh::new(pos, tris), vec![seg(-0.225), seg(0.225)])
    }

    #[test]
    fn along_the_surface_a_rod_held_against_another_takes_none_of_its_weight() {
        let (m, bones) = two_rods();
        let share_of_other = |geodesic: bool| -> f32 {
            let job = SkinJob::with(&m, bones.clone(), SkinParams { geodesic, smooth: 0, blend: 0.6 });
            let skin = compute_skin(&job);
            // The left rod's point nearest the right one.
            let v = (0..m.pos.len()).filter(|&v| m.pos[v].x < 0.0).max_by(|&a, &b| m.pos[a].x.total_cmp(&m.pos[b].x)).unwrap();
            let (ids, ws) = (skin.words[v * 2].to_le_bytes(), skin.words[v * 2 + 1].to_le_bytes());
            (0..4).filter(|&k| ids[k] == 1).map(|k| ws[k] as f32 / 255.0).sum()
        };
        assert!(share_of_other(false) > 0.1, "through the air the other rod is close enough to count: {}", share_of_other(false));
        assert!(share_of_other(true) < 0.01, "along the surface it is nowhere near: {}", share_of_other(true));
    }

    #[test]
    fn smoothing_keeps_the_shares_whole_and_softens_the_joint() {
        let m = rod();
        let s = leg();
        let sharp = compute_skin(&SkinJob::with(&m, s.segments(), SkinParams { geodesic: true, smooth: 0, blend: 0.05 }));
        let soft = compute_skin(&SkinJob::with(&m, s.segments(), SkinParams { geodesic: true, smooth: 6, blend: 0.05 }));
        let spread = |skin: &Skin| -> usize { (0..m.pos.len()).filter(|&v| skin.words[v * 2 + 1].to_le_bytes().iter().filter(|&&w| w > 0).count() > 1).count() };
        assert!(spread(&soft) > spread(&sharp), "more points share two bones after smoothing: {} against {}", spread(&soft), spread(&sharp));
        for v in 0..m.pos.len() {
            assert_eq!(soft.words[v * 2 + 1].to_le_bytes().iter().map(|&w| w as u32).sum::<u32>(), 255);
        }
    }

    #[test]
    fn dual_quaternions_keep_the_length_of_a_bent_limb_where_linear_blending_pinches_it() {
        use crate::pose::{Blend, dual_bones};
        // A point half and half between two bones, the second turned a right angle about the origin.
        let skin = Skin { words: vec![Skin::pack([0, 1, 0, 0], [128, 127, 0, 0])[0], Skin::pack([0, 1, 0, 0], [128, 127, 0, 0])[1]] };
        let turn = Affine3A::from_quat(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2));
        let mats = [Affine3A::IDENTITY, turn];
        let p = Vec3::new(1.0, 0.0, 0.0);
        let linear = skin.at(&mats, &[], 0, p);
        let dual = skin.at(&mats, &dual_bones(&mats, Blend::Dual), 0, p);
        assert!(linear.length() < 0.75, "linear blending shrinks it: {linear:?}");
        assert!((dual.length() - 1.0).abs() < 0.01, "dual quaternions keep its length: {dual:?}");
        // One bone alone goes where its matrix puts the point, moves and all.
        let moved = [Affine3A::from_translation(Vec3::new(0.3, -0.2, 0.5)) * turn];
        let one = Skin { words: Skin::pack([0, 0, 0, 0], [255, 0, 0, 0]).to_vec() };
        let want = moved[0].transform_point3(p);
        assert!(one.at(&moved, &dual_bones(&moved, Blend::Dual), 0, p).distance(want) < 1e-5);
    }

    #[test]
    fn a_standing_persons_joints_are_named_from_where_they_sit() {
        let m = crate::starters::build(crate::starters::Figure::Male);
        let s = human_rig(&m);
        let names: Vec<String> = (0..s.joints.len()).map(|j| s.auto_name(j)).collect();
        for want in ["root", "spine", "neck", "head", "shoulder.L", "shoulder.R", "elbow.L", "wrist.R", "hip.L", "knee.R", "ankle.L"] {
            assert!(names.iter().any(|n| n == want), "{want} in {names:?}");
        }
        // The names of twins mirror, and a name that was given wins (and its twin gets the other side's).
        let mut s = s;
        let sh = names.iter().position(|n| n == "shoulder.L").unwrap();
        s.rename(sh, "clavicle.L");
        assert_eq!(s.auto_name(sh), "clavicle.L");
        assert_eq!(s.auto_name(s.joints[sh].twin.unwrap()), "clavicle.R");
        s.rename(sh, "");
        assert_eq!(s.auto_name(sh), "shoulder.L", "an empty name goes back to the automatic one");
    }

    #[test]
    fn a_joint_moves_with_its_twin_at_rest_and_not_while_posed() {
        let mut s = Skeleton::default();
        let root = s.add(Vec3::ZERO, None, 0.01).unwrap();
        let a = s.add(Vec3::new(0.4, 0.0, 0.0), Some(root), 0.01).unwrap();
        let t = s.joints[a].twin.unwrap();
        let rev = s.shape_rev;
        assert!(s.move_joint(a, Vec3::new(0.5, 0.2, 0.1)));
        assert_eq!(s.joints[t].pos, Vec3::new(-0.5, 0.2, 0.1));
        assert_eq!(s.joints[a].rest, Vec3::new(0.5, 0.2, 0.1), "the new place is the rest");
        assert!(s.shape_rev > rev, "the skin no longer fits");
        s.apply_turn(root, Quat::from_rotation_z(0.4));
        assert!(!s.move_joint(a, Vec3::ZERO), "a posed skeleton isn't moved under its skin");
    }

    #[test]
    fn a_joint_hangs_from_another_with_its_twin_and_never_from_below_itself() {
        let mut s = Skeleton::default();
        let root = s.add(Vec3::ZERO, None, 0.01).unwrap();
        let chest = s.add(Vec3::new(0.0, 1.0, 0.0), Some(root), 0.01).unwrap();
        let arm = s.add(Vec3::new(0.4, 1.0, 0.0), Some(root), 0.01).unwrap();
        let hand = s.add(Vec3::new(0.8, 1.0, 0.0), Some(arm), 0.01).unwrap();
        let twin = s.joints[arm].twin.unwrap();
        assert!(s.reparent(arm, Some(chest)));
        assert_eq!(s.joints[arm].parent, Some(chest));
        assert_eq!(s.joints[twin].parent, Some(chest), "the twin hangs from the middle joint too");
        assert!(!s.reparent(arm, Some(hand)), "a joint below it would make a loop");
        assert!(!s.reparent(arm, Some(arm)));
        assert_eq!(s.joints[arm].parent, Some(chest));
        assert!(s.reparent(hand, None), "a joint can be a root of its own");
        assert_eq!(s.joints[hand].parent, None);
        assert_eq!(s.joints[s.joints[hand].twin.unwrap()].parent, None);
    }

    #[test]
    fn a_split_bone_gets_a_joint_halfway_along_it_and_its_twin() {
        let mut s = Skeleton::default();
        let root = s.add(Vec3::ZERO, None, 0.01).unwrap();
        let a = s.add(Vec3::new(0.4, 0.0, 0.0), Some(root), 0.01).unwrap();
        let b = s.add(Vec3::new(0.8, 0.4, 0.0), Some(a), 0.01).unwrap();
        let tb = s.joints[b].twin.unwrap();
        let ta = s.joints[a].twin.unwrap();
        let n = s.split(b).unwrap();
        assert_eq!(s.joints[n].pos, Vec3::new(0.6, 0.2, 0.0));
        assert_eq!(s.joints[n].parent, Some(a));
        assert_eq!(s.joints[b].parent, Some(n));
        let m = s.joints[n].twin.unwrap();
        assert_eq!(s.joints[m].pos, Vec3::new(-0.6, 0.2, 0.0));
        assert_eq!((s.joints[m].parent, s.joints[tb].parent), (Some(ta), Some(m)));
        assert!(s.split(root).is_none(), "a root has no bone to split");
        s.apply_turn(root, Quat::from_rotation_z(0.4));
        assert!(s.split(b).is_none(), "not while posed");
    }

    #[test]
    fn a_joints_frame_runs_along_its_bone_and_roll_turns_it_about_it() {
        let mut s = leg();
        let f = s.frame(2);
        assert!(f[1].distance(Vec3::Y) < 1e-6, "y along the bone");
        assert!(f[0].dot(f[1]).abs() < 1e-6 && f[0].cross(f[1]).distance(-f[2]) < 1e-5 || f[0].cross(f[1]).distance(f[2]) < 1e-5, "a right-handed frame");
        s.set_roll(2, std::f32::consts::FRAC_PI_2);
        let g = s.frame(2);
        assert!(g[1].distance(Vec3::Y) < 1e-6 && (g[0].dot(f[0])).abs() < 1e-5, "x a quarter turn round, the bone as it was");
        s.apply_turn(1, Quat::from_rotation_z(0.5));
        assert!(s.frame(2)[1].distance(Quat::from_rotation_z(0.5) * Vec3::Y) < 1e-5, "the frame goes with the bone");
    }

    #[test]
    fn the_brush_moves_a_share_to_a_bone_and_the_others_give_way() {
        let w = Skin::pack([0, 1, 0, 0], [200, 55, 0, 0]);
        let more = paint_words(w, 1, 0.3);
        let (ids, ws) = (more[0].to_le_bytes(), more[1].to_le_bytes());
        assert_eq!(ws.iter().map(|&x| x as u32).sum::<u32>(), 255);
        let of = |b: u8| (0..4).filter(|&k| ids[k] == b).map(|k| ws[k] as f32 / 255.0).sum::<f32>();
        assert!((of(1) - (55.0 / 255.0 + 0.3)).abs() < 0.01 && (of(0) - (1.0 - of(1))).abs() < 0.01);
        // A bone that isn't there yet comes in, and a point that follows only one bone can't have it taken away.
        let third = paint_words(w, 5, 0.2);
        assert!((weight_of(&Skin { words: third.to_vec() }, 0, 5) - 0.2).abs() < 0.01);
        let one = Skin::pack([3, 0, 0, 0], [255, 0, 0, 0]);
        assert_eq!(paint_words(one, 3, -0.5), one);
        assert_eq!(paint_words([0, 0], 3, 0.5), [0, 0], "a point no bone moves is left alone");
        // Taking away gives it to the rest, and taking all of it leaves the others whole.
        let less = paint_words(w, 1, -1.0);
        assert_eq!(less[1].to_le_bytes()[0], 255);
    }

    /// `cargo test --release chest_report -- --ignored --nocapture`: how much of the arm the chest follows, for a few ways of skinning.
    #[test]
    #[ignore]
    fn chest_report() {
        use crate::pose::{Blend, dual_bones};
        let m = crate::starters::build(crate::starters::Figure::Male);
        let s = human_rig(&m);
        let sh = s.joints.iter().position(|j| j.pos.x > 0.3 && j.parent.is_some() && s.joints[j.parent.unwrap()].parent.is_some() && j.pos.y > 0.0).unwrap();
        println!("shoulder joint {} at {:?}, bounds {:?} {:?}", sh, s.joints[sh].pos, m.bounds().min, m.bounds().max);
        let q = Quat::from_rotation_z(1.7);
        let mats = s.turn_matrices(sh, q);
        let moving: Vec<bool> = mats.iter().map(|a| *a != Affine3A::IDENTITY).collect();
        let sp = s.joints[sh].pos;
        for (name, params) in [
            ("air, no smoothing, tight 0.35", SkinParams { geodesic: false, smooth: 0, blend: 0.35 }),
            ("surface, smooth 2, 0.30", SkinParams { geodesic: true, smooth: 2, blend: 0.30 }),
            ("surface, smooth 2, 0.20", SkinParams { geodesic: true, smooth: 2, blend: 0.20 }),
            ("surface, smooth 4, 0.12", SkinParams { geodesic: true, smooth: 4, blend: 0.12 }),
        ] {
            let skin = compute_skin(&SkinJob::with(&m, s.segments(), params));
            // The chest: points inside the body's width beside and below the shoulder joint, nearer the middle than the joint is.
            let chest: Vec<usize> = (0..m.pos.len()).filter(|&v| m.pos[v].x.abs() < sp.x - 0.05 && (m.pos[v].y - sp.y).abs() < 0.3 && m.pos[v].z.abs() < 0.4).collect();
            let arm_w = |v: usize| -> f32 {
                let (ids, ws) = (skin.words[v * 2].to_le_bytes(), skin.words[v * 2 + 1].to_le_bytes());
                (0..4).filter(|&k| moving[ids[k] as usize]).map(|k| ws[k] as f32 / 255.0).sum()
            };
            let mean = chest.iter().map(|&v| arm_w(v)).sum::<f32>() / chest.len() as f32;
            let touched = chest.iter().filter(|&&v| arm_w(v) > 0.1).count();
            let lbs: Vec<Vec3> = chest.iter().map(|&v| skin.at(&mats, &[], v, m.pos[v])).collect();
            let duals = dual_bones(&mats, Blend::Dual);
            let dqs: Vec<Vec3> = chest.iter().map(|&v| skin.at(&mats, &duals, v, m.pos[v])).collect();
            let moved = |a: &Vec<Vec3>| chest.iter().zip(a).map(|(&v, p)| p.distance(m.pos[v])).fold(0.0f32, f32::max);
            println!("{name}: {} chest points, mean arm weight {mean:.4}, {touched} over 0.1; furthest chest point moved: LBS {:.3}, DQS {:.3}", chest.len(), moved(&lbs), moved(&dqs));
        }
    }

    /// `cargo test --release skin_timing -- --ignored --nocapture`: the skin of a model the size of a level 9 sphere (a rod of two million points
    /// with two bones), through the air, along the surface, and with smoothing.
    #[test]
    #[ignore]
    fn skin_timing() {
        let base = SculptMesh::icosphere(9, 0.3);
        let m = SculptMesh::new(base.pos.iter().map(|p| Vec3::new(p.x, p.y * 6.0, p.z)).collect(), (*base.tris).clone());
        let s = leg();
        println!("{} points", m.pos.len());
        for (name, params) in [
            ("through the air", SkinParams { geodesic: false, smooth: 0, blend: 0.3 }),
            ("along the surface", SkinParams { geodesic: true, smooth: 0, blend: 0.3 }),
            ("along the surface, smooth 2", SkinParams { geodesic: true, smooth: 2, blend: 0.3 }),
        ] {
            let job = SkinJob::with(&m, s.segments(), params);
            let t = std::time::Instant::now();
            let _ = compute_skin(&job);
            println!("{name}: {:.0} ms", t.elapsed().as_secs_f32() * 1000.0);
        }
        // The starter man has face sets, which the shares and the smoothing look up per point (at 47 thousand points, a sixty-fourth of the bench's).
        let man = crate::starters::build(crate::starters::Figure::Male);
        let rig = human_rig(&man);
        for (name, params) in [("through the air", SkinParams { geodesic: false, smooth: 0, blend: 0.3 }), ("along the surface, smooth 2", SkinParams::default())] {
            let job = SkinJob::with(&man, rig.segments(), params);
            let t = std::time::Instant::now();
            let _ = compute_skin(&job);
            println!("the starter man ({} points), {name}: {:.1} ms", man.pos.len(), t.elapsed().as_secs_f32() * 1000.0);
        }
    }
}
