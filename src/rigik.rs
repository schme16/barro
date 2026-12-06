//! Posing by grabbing the body: drag a hand and the arm bends to follow, drag a foot and the leg does, the head turns, the middle leans, and
//! dragging the hips carries the whole body with the feet left where they stand. GPU-free.
//!
//! Every move works on a copy of the skeleton as it was when the pointer went down (`Grab::apply`), so a drag is always a whole pose from
//! that start, not a pile of small steps, and letting go is one undo step. The bends are the skeleton's own turns (`turn_alone`), so the
//! clay follows through the skin the card already poses by; nothing here knows about the clay.

use glam::{Quat, Vec3};

use crate::rig::{CHEST, HEAD, Limb, NECK, Part, Role, SPINE, Structure};
use crate::skeleton::Skeleton;

/// What a press on the body takes hold of.
#[derive(Clone, Debug, PartialEq)]
pub enum Grab {
    /// A limb's end (a hand, a foot, a wing's tip): the limb bends to follow it. The number is the limb's place in `Structure::limbs`.
    Limb(usize),
    /// The head (or the neck): a drag turns and nods it.
    Head,
    /// The chest and spine: a drag leans the body from the spine.
    Lean,
    /// The hips: a drag carries the body, and the feet stay where they stand.
    Body,
    /// A tail, or a bendy shape's spine: the end follows the pointer and the rest curves after it (the joints, root first).
    Chain(Vec<usize>),
}

/// What the pointer has done since it went down: the way the grabbed point has moved in the object's space (in the view's plane), and the way the pointer has
/// moved on screen.
#[derive(Clone, Copy, Debug, Default)]
pub struct Input {
    pub delta: Vec3,
}

/// The least a bend may be told to do: a limb never folds shorter than this share of its length, and the head never turns further than this.
const MIN_REACH: f32 = 0.12;
const MAX_YAW: f32 = 1.3;
const MAX_NOD: f32 = 0.9;
const MAX_LEAN: f32 = 1.1;
/// How many bones behind the joint taken a drag along a tail or a long body bends.
const CHAIN_BONES: usize = 5;

/// Which way the middle of a limb sticks out when it bends, in the frame of the body the limb hangs from: an elbow back and down, a knee
/// forward (a dog's hind knee too), a wing's elbow back.
fn pole_rest(part: Part, side: i8) -> Vec3 {
    let s = side as f32;
    match part {
        Part::Arm => Vec3::new(0.3 * s, -0.6, -1.0),
        Part::Leg | Part::HindLeg => Vec3::new(0.2 * s, 0.6, 1.0),
        Part::FrontLeg => Vec3::new(0.0, -0.4, -1.0),
        Part::Wing => Vec3::new(0.0, 0.5, -1.0),
        _ => Vec3::new(0.0, 0.0, 1.0),
    }
}

/// Where the middle joint goes when the end is at `end_to`, for a root at `root` with bones `l1` and `l2` long: on the side `pole` points to.
/// Returns the new middle and end (the end comes short of the target when it is out of reach).
pub fn two_bone(root: Vec3, mid: Vec3, end: Vec3, target: Vec3, pole: Vec3) -> (Vec3, Vec3) {
    let (l1, l2) = ((mid - root).length().max(1e-6), (end - mid).length().max(1e-6));
    let to = target - root;
    let reach = (l1 + l2) * 0.9995;
    let least = ((l1 - l2).abs() * 1.02).max(MIN_REACH * (l1 + l2));
    let d = to.length().clamp(least, reach);
    let dir = if to.length_squared() > 1e-12 { to.normalize() } else { (end - root).normalize_or(Vec3::NEG_Y) };
    let a = (l1 * l1 - l2 * l2 + d * d) / (2.0 * d);
    let h = (l1 * l1 - a * a).max(0.0).sqrt();
    let mut perp = pole - dir * pole.dot(dir);
    if perp.length_squared() < 1e-6 {
        // The pole lies along the limb: keep the way it bends already.
        perp = (mid - root) - dir * (mid - root).dot(dir);
    }
    if perp.length_squared() < 1e-9 {
        perp = dir.any_orthonormal_vector();
    }
    let perp = perp.normalize();
    (root + dir * a + perp * h, root + dir * d)
}

/// The turn that carries direction `from` to `to`, no further than `max` radians.
fn arc(from: Vec3, to: Vec3, max: f32) -> Quat {
    let (a, b) = (from.normalize_or(Vec3::Y), to.normalize_or(from.normalize_or(Vec3::Y)));
    let q = Quat::from_rotation_arc(a, b);
    let (axis, angle) = q.to_axis_angle();
    if angle > max { Quat::from_axis_angle(axis, max) } else { q }
}

/// Bends a limb so its end goes to `target` (as far as it reaches), the middle sticking out the way it should. A leg's foot keeps the way it faces.
pub fn ik_limb(s: &mut Skeleton, limb: &Limb, target: Vec3) {
    let (r, m, e) = (limb.root(), limb.mid(), limb.end());
    let frame = s.joints[r].rot;
    let pole = frame * pole_rest(limb.part, limb.side);
    let (new_mid, new_end) = two_bone(s.joints[r].pos, s.joints[m].pos, s.joints[e].pos, target, pole);
    let foot_was = limb.tip().map(|t| s.joints[t].rot);
    let q1 = Quat::from_rotation_arc((s.joints[m].pos - s.joints[r].pos).normalize_or(Vec3::NEG_Y), (new_mid - s.joints[r].pos).normalize_or(Vec3::NEG_Y));
    s.turn_alone(r, q1);
    let q2 = Quat::from_rotation_arc((s.joints[e].pos - s.joints[m].pos).normalize_or(Vec3::NEG_Y), (new_end - s.joints[m].pos).normalize_or(Vec3::NEG_Y));
    s.turn_alone(m, q2);
    if let (Some(t), Some(was)) = (limb.tip(), foot_was)
        && limb.part.is_leg()
    {
        let q3 = was * s.joints[t].rot.inverse();
        s.turn_alone(e, q3);
    }
}

/// Curves a chain of joints (the first stays where it is) so its last joint goes towards `target`, each bone turning after the one before.
pub fn follow_chain(s: &mut Skeleton, chain: &[usize], target: Vec3) {
    if chain.len() < 2 {
        return;
    }
    let mut p: Vec<Vec3> = chain.iter().map(|&j| s.joints[j].pos).collect();
    let len: Vec<f32> = p.windows(2).map(|w| (w[1] - w[0]).length().max(1e-6)).collect();
    let n = p.len() - 1;
    let root = p[0];
    let reach: f32 = len.iter().sum();
    let to = target - root;
    let goal = if to.length() > reach * 0.999 { root + to.normalize() * reach * 0.999 } else { target };
    for _ in 0..8 {
        p[n] = goal;
        for i in (0..n).rev() {
            p[i] = p[i + 1] + (p[i] - p[i + 1]).normalize_or(Vec3::Y) * len[i];
        }
        p[0] = root;
        for i in 0..n {
            p[i + 1] = p[i] + (p[i + 1] - p[i]).normalize_or(Vec3::Y) * len[i];
        }
    }
    for i in 0..n {
        let at = s.joints[chain[i]].pos;
        let now = s.joints[chain[i + 1]].pos - at;
        s.turn_branch(chain[i + 1], at, arc(now, p[i + 1] - p[i], std::f32::consts::PI));
    }
}

/// Turns and nods the head by `delta`: how far the pointer has gone towards the body's left (a turn) and up (a nod), in head-bone lengths.
pub fn turn_head(s: &mut Skeleton, st: &Structure, delta: Vec3) {
    // A bird with no neck turns its head on its chest.
    let (Some(neck), Some(head)) = (st.at(NECK).or(st.at(CHEST)), st.at(HEAD)) else { return };
    let frame = s.joints[neck].rot;
    let length = (s.joints[head].pos - s.joints[neck].pos).length().max(1e-6);
    let (left, up) = (frame * Vec3::X, frame * Vec3::Y);
    let yaw = (delta.dot(left) / length).clamp(-MAX_YAW, MAX_YAW);
    let nod = (-delta.dot(up) / length).clamp(-MAX_NOD, MAX_NOD);
    // The turn is about the neck's own way up, the nod about the way across.
    let axis_up = (s.joints[head].pos - s.joints[neck].pos).normalize_or(up);
    let q = Quat::from_axis_angle(left, nod) * Quat::from_axis_angle(axis_up, yaw);
    s.turn_alone(neck, q);
}

/// Leans the body from the spine so the chest goes towards where `delta` carries it.
pub fn lean(s: &mut Skeleton, st: &Structure, delta: Vec3) {
    let (Some(spine), Some(chest)) = (st.at(SPINE), st.at(CHEST)) else { return };
    let from = s.joints[chest].pos - s.joints[spine].pos;
    let q = arc(from, from + delta, MAX_LEAN);
    s.turn_alone(spine, q);
}

/// Carries the whole body by `delta`, and bends each leg to keep its foot where it stood.
pub fn move_body(s: &mut Skeleton, st: &Structure, delta: Vec3) {
    let feet: Vec<(usize, Vec3)> = st.limbs.iter().enumerate().filter(|(_, l)| l.part.is_leg()).map(|(i, l)| (i, s.joints[l.end()].pos)).collect();
    s.shift_all(delta);
    for (i, at) in feet {
        let limb = st.limbs[i].clone();
        ik_limb(s, &limb, at);
    }
}

impl Grab {
    /// What a press on the bone that ends at joint `j` takes hold of, or `None` for a rig with nothing to grab there.
    pub fn of(s: &Skeleton, st: &Structure, j: usize) -> Option<Grab> {
        let Role { part, step } = s.joints.get(j)?.role;
        let side = if s.joints[j].rest.x > 1e-6 { 1 } else if s.joints[j].rest.x < -1e-6 { -1 } else { 0 };
        match part {
            // A joint put in by hand, or a many-limbed animal's: the bones up to where its branch leaves another (a leg from the body), five
            // at most, bend after the pointer; the joint it leaves from stays.
            Part::None => {
                let mut chain = vec![j];
                while chain.len() <= CHAIN_BONES
                    && let Some(p) = s.joints[*chain.last()?].parent
                {
                    chain.push(p);
                    if s.children(p) != 1 {
                        break;
                    }
                }
                chain.reverse();
                (chain.len() >= 2).then_some(Grab::Chain(chain))
            }
            Part::Body => match step {
                crate::rig::HIPS | SPINE | crate::rig::BELLY => Some(Grab::Body),
                CHEST | crate::rig::RIBS => Some(Grab::Lean),
                _ => Some(Grab::Head),
            },
            p if p.is_limb() => {
                let at = st.limbs.iter().position(|l| l.part == p && l.side == side)?;
                if step == 0 {
                    Some(if p.is_leg() { Grab::Body } else if p == Part::Arm { Grab::Lean } else { Grab::Limb(at) })
                } else {
                    Some(Grab::Limb(at))
                }
            }
            Part::Tail | Part::Bend => {
                let at = st.tail.iter().position(|&t| t == j)?;
                if at == 0 && part == Part::Bend {
                    return Some(Grab::Body);
                }
                // The five bones up to the one taken curve after the pointer, the ones past it come along and the rest of the body stays where
                // it is (a tail's first joint never moves), so a snake bends where it is held.
                let end = at.max(1).min(st.tail.len() - 1);
                Some(Grab::Chain(st.tail[end.saturating_sub(CHAIN_BONES)..=end].to_vec()))
            }
            _ => None,
        }
    }

    /// The joint the grabbed point belongs to, which is where the pointer's movement is measured from.
    pub fn handle(&self, st: &Structure) -> Option<usize> {
        match self {
            Grab::Limb(i) => Some(st.limbs[*i].end()),
            Grab::Head => st.at(HEAD),
            Grab::Lean => st.at(CHEST),
            Grab::Body => st.at(crate::rig::HIPS).or_else(|| st.tail.first().copied()),
            Grab::Chain(c) => c.last().copied(),
        }
    }

    /// The pose the drag `input` makes of the one `start` stood in.
    pub fn apply(&self, start: &Skeleton, st: &Structure, input: Input) -> Skeleton {
        let mut s = start.clone();
        match self {
            Grab::Limb(i) => {
                let l = &st.limbs[*i];
                ik_limb(&mut s, l, start.joints[l.end()].pos + input.delta);
            }
            Grab::Head => turn_head(&mut s, st, input.delta),
            Grab::Lean => lean(&mut s, st, input.delta),
            Grab::Body => move_body(&mut s, st, input.delta),
            Grab::Chain(c) => {
                if let Some(&end) = c.last() {
                    follow_chain(&mut s, c, start.joints[end].pos + input.delta);
                }
            }
        }
        s
    }

    /// What it says it is doing, in plain words, for the line beside the pointer.
    pub fn plain(&self, st: &Structure) -> String {
        match self {
            Grab::Limb(i) => st.limbs[*i].plain(),
            Grab::Head => "Head".to_string(),
            Grab::Lean => "Spine".to_string(),
            Grab::Body => "Body".to_string(),
            Grab::Chain(_) => match st.kind {
                crate::rig::Kind::Other => "Spine",
                crate::rig::Kind::Long => "Body",
                crate::rig::Kind::None => "Bones",
                crate::rig::Kind::ManyLimbs => "Limb",
                _ => "Tail",
            }
            .to_string(),
        }
    }
}

/// Every joint in the rig that a press might land on, for tests that sweep them all.
#[cfg(test)]
pub fn every_grab(s: &Skeleton, st: &Structure) -> Vec<Grab> {
    (0..s.joints.len()).filter_map(|j| Grab::of(s, st, j)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig::{Kind, Probe, classify, place};
    use crate::starters::{self, Figure};

    fn man() -> (Skeleton, Structure) {
        let m = starters::build(Figure::Male);
        let probe = Probe::of(&m);
        let s = place(&m, &probe, classify(&probe, &m)).unwrap();
        let st = Structure::of(&s);
        (s, st)
    }

    #[test]
    fn a_two_bone_limb_reaches_what_it_can_and_keeps_its_bones_long() {
        let (root, mid, end) = (Vec3::ZERO, Vec3::new(0.0, -1.0, 0.0), Vec3::new(0.0, -2.0, 0.0));
        let (m, e) = two_bone(root, mid, end, Vec3::new(0.5, -1.2, 1.0), Vec3::new(0.0, 0.0, -1.0));
        assert!((e - Vec3::new(0.5, -1.2, 1.0)).length() < 1e-4);
        assert!((m.length() - 1.0).abs() < 1e-4 && ((e - m).length() - 1.0).abs() < 1e-4);
        // The middle went to the side the pole points to, not the other.
        let line = (e - root).normalize();
        assert!((m - line * m.dot(line)).dot(Vec3::NEG_Z) > 0.0, "{m:?}");
        // Out of reach: it stretches towards it and stops short.
        let (_, far) = two_bone(root, mid, end, Vec3::new(0.0, 0.0, 10.0), Vec3::NEG_Z);
        assert!((far.length() - 2.0).abs() < 0.01 && far.z > 1.9);
    }

    #[test]
    fn grabbing_a_hand_bends_the_arm_with_the_elbow_back_and_leaves_the_other_side() {
        let (s, st) = man();
        let arm = st.limbs.iter().position(|l| l.part == Part::Arm && l.side == 1).unwrap();
        let hand = s.joints[st.limbs[arm].end()].pos;
        let other_hand = s.joints[st.limb(Part::Arm, -1).unwrap().end()].pos;
        let want = s.joints[st.limbs[arm].root()].pos + Vec3::new(-0.05, -0.1, 0.4);
        let s1 = Grab::Limb(arm).apply(&s, &st, Input { delta: want - hand });
        let l = &st.limbs[arm];
        assert!((s1.joints[l.end()].pos - want).length() < 0.02, "{:?}", s1.joints[l.end()].pos);
        // Lengths hold, the elbow sticks out behind the line from shoulder to hand, and the other arm hasn't moved.
        for w in [[l.root(), l.mid()], [l.mid(), l.end()]] {
            let (a, b) = ((s.joints[w[1]].pos - s.joints[w[0]].pos).length(), (s1.joints[w[1]].pos - s1.joints[w[0]].pos).length());
            assert!((a - b).abs() < 1e-3, "{a} {b}");
        }
        let (r, m, e) = (s1.joints[l.root()].pos, s1.joints[l.mid()].pos, s1.joints[l.end()].pos);
        let on_line = r + (e - r) * ((m - r).dot(e - r) / (e - r).length_squared());
        assert!((m - on_line).dot(Vec3::new(0.3, -0.6, -1.0)) > 0.01, "elbow should stick out back and down: {:?}", m - on_line);
        assert_eq!(s1.joints[st.limb(Part::Arm, -1).unwrap().end()].pos, other_hand);
    }

    #[test]
    fn a_knee_bends_forward() {
        let (s, st) = man();
        let leg = st.limbs.iter().position(|l| l.part == Part::Leg && l.side == 1).unwrap();
        let l = &st.limbs[leg];
        let foot = s.joints[l.end()].pos;
        // Lift the foot a long way up: the leg has to fold, the knee out in front.
        let s1 = Grab::Limb(leg).apply(&s, &st, Input { delta: Vec3::new(0.0, 0.4, 0.05) });
        let (r, m, e) = (s1.joints[l.root()].pos, s1.joints[l.mid()].pos, s1.joints[l.end()].pos);
        assert!((e - (foot + Vec3::new(0.0, 0.4, 0.05))).length() < 0.02);
        let on_line = r + (e - r) * ((m - r).dot(e - r) / (e - r).length_squared());
        assert!((m - on_line).z > 0.01, "knee should be in front: {:?}", m - on_line);
    }

    #[test]
    fn the_feet_stay_planted_when_the_hips_are_carried_down() {
        let (s, st) = man();
        let feet: Vec<Vec3> = st.limbs.iter().filter(|l| l.part == Part::Leg).map(|l| s.joints[l.end()].pos).collect();
        let s1 = Grab::Body.apply(&s, &st, Input { delta: Vec3::new(0.0, -0.2, 0.0) });
        for (l, was) in st.limbs.iter().filter(|l| l.part == Part::Leg).zip(&feet) {
            assert!((s1.joints[l.end()].pos - *was).length() < 0.01, "{}", s1.joints[l.end()].name);
        }
        // The hips went down by what was asked, and the knees bent forward to make room.
        assert!((s1.joints[st.body[0]].pos.y - (s.joints[st.body[0]].pos.y - 0.2)).abs() < 1e-5);
        let l = st.limb(Part::Leg, 1).unwrap();
        assert!(s1.joints[l.mid()].pos.z > s.joints[l.mid()].pos.z + 0.01);
    }

    #[test]
    fn the_head_turns_towards_the_pointer_and_nods() {
        let (s, st) = man();
        let head = st.body[4];
        let s1 = Grab::Head.apply(&s, &st, Input { delta: Vec3::new(0.2, 0.0, 0.0) });
        // A turn about the neck's way up leaves the head's middle where it was and turns the bone's frame.
        assert!((s1.joints[head].pos - s.joints[head].pos).length() < 0.02);
        let turned = s1.joints[head].rot * Vec3::Z;
        assert!(turned.x > 0.1, "{turned:?}");
        let s2 = Grab::Head.apply(&s, &st, Input { delta: Vec3::new(0.0, -0.3, 0.0) });
        assert!((s2.joints[head].rot * Vec3::Z).y < -0.05);
    }

    fn animal(f: Figure) -> (Skeleton, Structure) {
        let m = starters::build(f);
        let probe = Probe::of(&m);
        let s = place(&m, &probe, classify(&probe, &m)).unwrap();
        let st = Structure::of(&s);
        (s, st)
    }

    #[test]
    fn a_husky_lifts_a_paw_with_the_elbow_back_and_a_hind_knee_forward() {
        let (s, st) = animal(Figure::Dog);
        for (part, forward) in [(Part::FrontLeg, -1.0f32), (Part::HindLeg, 1.0)] {
            let i = st.limbs.iter().position(|l| l.part == part && l.side == 1).unwrap();
            let l = &st.limbs[i];
            let was = s.joints[l.end()].pos;
            let s1 = Grab::Limb(i).apply(&s, &st, Input { delta: Vec3::new(0.0, 0.15, 0.12) });
            let (r, m, e) = (s1.joints[l.root()].pos, s1.joints[l.mid()].pos, s1.joints[l.end()].pos);
            assert!((e - (was + Vec3::new(0.0, 0.15, 0.12))).length() < 0.02, "{part:?} reaches the pointer");
            let on_line = r + (e - r) * ((m - r).dot(e - r) / (e - r).length_squared());
            assert!((m - on_line).z * forward > 0.005, "{part:?}: the middle joint sticks out the right way: {:?}", m - on_line);
            // The other three paws stay where they stood.
            for o in st.limbs.iter().filter(|o| o.root() != l.root()) {
                assert_eq!(s1.joints[o.end()].pos, s.joints[o.end()].pos);
            }
        }
    }

    #[test]
    fn carrying_a_husky_by_the_hips_keeps_its_paws_planted() {
        let (s, st) = animal(Figure::Dog);
        let paws: Vec<Vec3> = st.limbs.iter().map(|l| s.joints[l.end()].pos).collect();
        let s1 = Grab::Body.apply(&s, &st, Input { delta: Vec3::new(0.0, -0.1, 0.0) });
        for (l, was) in st.limbs.iter().zip(&paws) {
            assert!((s1.joints[l.end()].pos - *was).length() < 0.01, "{}", s1.joints[l.end()].name);
        }
        assert!(s1.joints[st.body[0]].pos.y < s.joints[st.body[0]].pos.y - 0.09);
    }

    #[test]
    fn a_bird_with_no_neck_turns_its_head_on_its_chest() {
        let (s, st) = animal(Figure::Bird);
        assert!(st.at(crate::rig::NECK).is_none());
        let head = st.body[4];
        let s1 = Grab::Head.apply(&s, &st, Input { delta: Vec3::new(0.05, 0.0, 0.0) });
        assert!((s1.joints[head].rot * Vec3::Z).x > 0.1, "the head turned");
        assert!(s1.joints[head].pos != s.joints[head].pos, "swung round the chest");
        let s2 = Grab::Head.apply(&s, &st, Input { delta: Vec3::new(0.0, -0.05, 0.0) });
        assert!((s2.joints[head].rot * Vec3::Z).y < -0.05, "and nods");
    }

    #[test]
    fn every_grab_in_every_rig_lands_without_stretching_or_losing_a_joint() {
        for f in [Figure::Male, Figure::Child, Figure::Dog, Figure::Bird] {
            let m = starters::build(f);
            let probe = Probe::of(&m);
            let s = place(&m, &probe, classify(&probe, &m)).unwrap();
            let st = Structure::of(&s);
            for g in every_grab(&s, &st) {
                for d in [Vec3::new(0.1, 0.1, 0.1) * probe.height(), Vec3::new(-0.2, 0.05, -0.1) * probe.height()] {
                    let s1 = g.apply(&s, &st, Input { delta: d });
                    for (k, j) in s1.joints.iter().enumerate() {
                        if let Some(p) = j.parent {
                            let (a, b) = ((s.joints[k].pos - s.joints[p].pos).length(), (j.pos - s1.joints[p].pos).length());
                            assert!((a - b).abs() < 1e-3 * probe.height().max(1.0), "{}: {} stretched from {a} to {b} in {g:?}", f.name(), j.name);
                        }
                        assert!(j.pos.is_finite());
                    }
                }
            }
            let _ = Kind::Human;
        }
    }
}
