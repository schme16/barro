//! The pose library: stand, sit, walk, run, wave, point and crouch for a person; stand, sit and walk for a four-legged animal; a bird's wings out.
//! A pose is how far each joint is bent from the rest pose, in the frame of the bone above it (a knee bent a right angle is a right angle on a
//! short leg or a long one), so it fits whatever proportions the rig has, and it can be saved from the pose a model is in and laid on another
//! model of the same kind. GPU-free.
//!
//! The left side's bends are written and the right gets the mirror image, unless the pose says a side (a wave is with one arm). After the bends
//! the body is put back on the ground: lowered or raised until its lowest foot stands where the rest pose's did.

use glam::{EulerRot, Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::rig::{Kind, Part, Role, Structure};
use crate::skeleton::{Skeleton, mirrored_turn};

/// One joint's bend, as a pose keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bent {
    /// The joint's role (`Role::code`) and side (+1 left, -1 right, 0 middle): what finds it in another rig of the same kind.
    pub role: u16,
    pub side: i8,
    /// How far it is turned from rest, in the frame of the bone above (xyzw).
    pub turn: [f32; 4],
}

/// A pose that can be laid on a rig.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pose {
    pub name: String,
    pub kind: u8,
    pub bends: Vec<Bent>,
    /// How far the body is carried from where it stands at rest, in lengths of the rig's spine (hips to head); only used when `ground` is off.
    pub shift: [f32; 3],
    /// Put the body down on the ground after the bends, as the library's poses do; a saved pose keeps where it was instead.
    pub ground: bool,
}

/// Which sides a library bend applies to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    /// The left as written, the right as its mirror image.
    Both,
    Left,
    Right,
    Middle,
}

struct Row(Part, u8, Side, [f32; 3]);

/// A pose in the library: its name, what it is for and the bends.
pub struct Def {
    pub name: &'static str,
    pub tip: &'static str,
    pub kind: Kind,
    rows: &'static [Row],
}

use Part::{Arm, Body, FrontLeg, HindLeg, Leg, Tail, Wing};
use Side::{Both, Left, Middle, Right};

const HUMAN: &[Def] = &[
    Def { name: "Stand", tip: "Arms down by the sides, as a person stands", kind: Kind::Human, rows: &[Row(Arm, 0, Both, [0.0, 0.0, -16.0]), Row(Arm, 1, Both, [-8.0, 0.0, 0.0])] },
    Def {
        name: "Sit",
        tip: "Sitting, thighs level, shins straight down, hands on the knees",
        kind: Kind::Human,
        rows: &[Row(Leg, 0, Both, [-90.0, 0.0, 0.0]), Row(Leg, 1, Both, [90.0, 0.0, 0.0]), Row(Arm, 0, Both, [-34.0, 0.0, -10.0]), Row(Arm, 1, Both, [-48.0, 0.0, 0.0])],
    },
    Def {
        name: "Walk",
        tip: "Mid stride: one leg forward, one back, the arms swinging the other way",
        kind: Kind::Human,
        rows: &[
            Row(Leg, 0, Left, [-26.0, 0.0, 0.0]),
            Row(Leg, 1, Left, [6.0, 0.0, 0.0]),
            Row(Leg, 0, Right, [20.0, 0.0, 0.0]),
            Row(Leg, 1, Right, [28.0, 0.0, 0.0]),
            Row(Leg, 2, Right, [-12.0, 0.0, 0.0]),
            Row(Arm, 0, Left, [24.0, 0.0, -14.0]),
            Row(Arm, 0, Right, [-24.0, 0.0, 14.0]),
            Row(Arm, 1, Both, [-22.0, 0.0, 0.0]),
        ],
    },
    Def {
        name: "Run",
        tip: "Running: a long stride, elbows bent, leaning forward",
        kind: Kind::Human,
        rows: &[
            Row(Body, 1, Middle, [12.0, 0.0, 0.0]),
            Row(Leg, 0, Left, [-62.0, 0.0, 0.0]),
            Row(Leg, 1, Left, [30.0, 0.0, 0.0]),
            Row(Leg, 0, Right, [36.0, 0.0, 0.0]),
            Row(Leg, 1, Right, [92.0, 0.0, 0.0]),
            Row(Leg, 2, Right, [-24.0, 0.0, 0.0]),
            Row(Arm, 0, Left, [44.0, 0.0, -10.0]),
            Row(Arm, 0, Right, [-50.0, 0.0, 10.0]),
            Row(Arm, 1, Both, [-90.0, 0.0, 0.0]),
        ],
    },
    Def { name: "Wave", tip: "Waving with the left hand raised", kind: Kind::Human, rows: &[Row(Arm, 0, Left, [0.0, 0.0, 150.0]), Row(Arm, 1, Left, [0.0, 0.0, -38.0]), Row(Arm, 0, Right, [0.0, 0.0, -16.0]), Row(Arm, 1, Right, [-8.0, 0.0, 0.0])] },
    Def {
        name: "Point",
        tip: "Pointing ahead with the left arm, the head turned to look along it",
        kind: Kind::Human,
        rows: &[Row(Arm, 0, Left, [-88.0, 0.0, 12.0]), Row(Arm, 0, Right, [0.0, 0.0, -16.0]), Row(Arm, 1, Right, [-8.0, 0.0, 0.0]), Row(Body, 3, Middle, [0.0, 18.0, 0.0])],
    },
    Def {
        name: "Crouch",
        tip: "Down on the toes, knees bent deep, leaning forward with the arms out in front",
        kind: Kind::Human,
        rows: &[
            Row(Body, 1, Middle, [30.0, 0.0, 0.0]),
            Row(Leg, 0, Both, [-112.0, 0.0, 0.0]),
            Row(Leg, 1, Both, [136.0, 0.0, 0.0]),
            Row(Leg, 2, Both, [-22.0, 0.0, 0.0]),
            Row(Arm, 0, Both, [-52.0, 0.0, -8.0]),
            Row(Arm, 1, Both, [-40.0, 0.0, 0.0]),
        ],
    },
];

const FOUR_LEGGED: &[Def] = &[
    Def { name: "Stand", tip: "Standing, head up", kind: Kind::FourLegged, rows: &[Row(Body, 3, Middle, [-10.0, 0.0, 0.0])] },
    Def {
        name: "Sit",
        tip: "Sitting on its haunches with the front legs straight",
        kind: Kind::FourLegged,
        rows: &[
            Row(Body, 0, Middle, [-38.0, 0.0, 0.0]),
            Row(FrontLeg, 0, Both, [38.0, 0.0, 0.0]),
            Row(HindLeg, 0, Both, [-95.0, 0.0, 0.0]),
            Row(HindLeg, 1, Both, [130.0, 0.0, 0.0]),
            Row(HindLeg, 2, Both, [-45.0, 0.0, 0.0]),
            Row(Body, 3, Middle, [28.0, 0.0, 0.0]),
            Row(Tail, 0, Middle, [22.0, 0.0, 0.0]),
        ],
    },
    Def {
        name: "Walk",
        tip: "Mid stride: opposite front and hind legs forward together",
        kind: Kind::FourLegged,
        rows: &[
            Row(FrontLeg, 0, Left, [-24.0, 0.0, 0.0]),
            Row(FrontLeg, 0, Right, [20.0, 0.0, 0.0]),
            Row(FrontLeg, 1, Right, [-16.0, 0.0, 0.0]),
            Row(HindLeg, 0, Right, [-24.0, 0.0, 0.0]),
            Row(HindLeg, 1, Right, [10.0, 0.0, 0.0]),
            Row(HindLeg, 0, Left, [22.0, 0.0, 0.0]),
            Row(HindLeg, 1, Left, [26.0, 0.0, 0.0]),
            Row(Body, 3, Middle, [-8.0, 0.0, 0.0]),
            Row(Tail, 0, Middle, [0.0, 14.0, 0.0]),
        ],
    },
];

const BIRD: &[Def] = &[
    Def { name: "Stand", tip: "Perched with the wings folded", kind: Kind::Bird, rows: &[] },
    Def { name: "Wings out", tip: "Both wings spread wide", kind: Kind::Bird, rows: &[Row(Wing, 0, Both, [0.0, 0.0, 88.0]), Row(Wing, 1, Both, [0.0, 0.0, 6.0])] },
];

/// The poses for a kind of rig, in the order the menu lists them (a bendy shape has none: it bends where you drag it).
pub fn library(kind: Kind) -> &'static [Def] {
    match kind {
        Kind::Human => HUMAN,
        Kind::FourLegged => FOUR_LEGGED,
        Kind::Bird => BIRD,
        _ => &[],
    }
}

fn side_of(s: &Skeleton, j: usize) -> i8 {
    if s.joints[j].rest.x > 1e-6 {
        1
    } else if s.joints[j].rest.x < -1e-6 {
        -1
    } else {
        0
    }
}

fn euler(deg: [f32; 3]) -> Quat {
    Quat::from_euler(EulerRot::XYZ, deg[0].to_radians(), deg[1].to_radians(), deg[2].to_radians())
}

impl Def {
    pub fn pose(&self) -> Pose {
        let mut bends = Vec::new();
        for Row(part, step, side, deg) in self.rows {
            let q = euler(*deg);
            let code = Role::new(*part, *step).code();
            let mut put = |side: i8, q: Quat| bends.push(Bent { role: code, side, turn: q.to_array() });
            match side {
                Both => {
                    put(1, q);
                    put(-1, mirrored_turn(q));
                }
                Left => put(1, q),
                Right => put(-1, mirrored_turn(q)),
                Middle => put(0, q),
            }
        }
        Pose { name: self.name.to_string(), kind: self.kind.code(), bends, shift: [0.0; 3], ground: true }
    }
}

/// The length of the rig's spine (hips to head), which a pose measures the body's carrying in.
fn spine_length(s: &Skeleton, st: &Structure) -> f32 {
    match (st.at(crate::rig::HIPS), st.at(crate::rig::HEAD)) {
        (Some(a), Some(b)) => (s.joints[b].rest - s.joints[a].rest).length().max(1e-6),
        _ => s.joints.iter().map(|j| j.rest.y).fold(f32::MIN, f32::max) - s.joints.iter().map(|j| j.rest.y).fold(f32::MAX, f32::min),
    }
}

/// The lowest a foot's tip goes in a pose (or its end, for a leg with no tip).
fn lowest_foot(s: &Skeleton, st: &Structure) -> Option<f32> {
    st.limbs.iter().filter(|l| l.part.is_leg()).map(|l| s.joints[l.tip().unwrap_or(l.end())].pos.y).reduce(f32::min)
}

impl Pose {
    /// The pose this makes of `rest` (a rig at rest: joints where they began, nothing turned): each bend laid on, root outwards, then the body
    /// put on the ground (or carried by what was saved).
    pub fn apply(&self, rest: &Skeleton, st: &Structure) -> Skeleton {
        let mut s = rest.clone();
        for j in 0..s.joints.len() {
            let role = s.joints[j].role;
            if role == Role::NONE {
                continue;
            }
            let side = side_of(&s, j);
            if let Some(b) = self.bends.iter().find(|b| b.role == role.code() && b.side == side) {
                let q = Quat::from_array(b.turn).normalize();
                let f = s.joints[j].rot;
                s.turn_alone(j, f * q * f.inverse());
            }
        }
        if self.ground {
            if let (Some(was), Some(now)) = (lowest_foot(rest, st), lowest_foot(&s, st)) {
                s.shift_all(Vec3::new(0.0, was - now, 0.0));
            }
        } else {
            s.shift_all(Vec3::from(self.shift) * spine_length(rest, st));
        }
        s
    }

    /// The pose a rig is in, kept as bends from rest and where its body is carried (so it can be saved, and laid on another model of the same kind).
    pub fn capture(name: &str, s: &Skeleton, st: &Structure) -> Pose {
        let mut bends = Vec::new();
        for j in 0..s.joints.len() {
            let role = s.joints[j].role;
            let Some(child) = (0..s.joints.len()).find(|&k| s.joints[k].parent == Some(j)) else { continue };
            if role == Role::NONE {
                continue;
            }
            // Every bone below a joint carries the same turn, so the first child's tells it: the turn in the frame of the bone above.
            let q = (s.joints[j].rot.inverse() * s.joints[child].rot).normalize();
            if q.angle_between(Quat::IDENTITY) > 0.5f32.to_radians() {
                bends.push(Bent { role: role.code(), side: side_of(s, j), turn: q.to_array() });
            }
        }
        let carried = match st.at(crate::rig::HIPS) {
            Some(h) => s.joints[h].pos - s.joints[h].rest,
            None => Vec3::ZERO,
        };
        Pose { name: name.to_string(), kind: s.kind.code(), bends, shift: (carried / spine_length(s, st)).to_array(), ground: false }
    }

    /// The same pose the other way round, left for right.
    pub fn mirrored(&self) -> Pose {
        let bends = self.bends.iter().map(|b| Bent { role: b.role, side: -b.side, turn: mirrored_turn(Quat::from_array(b.turn)).to_array() }).collect();
        Pose { bends, shift: [-self.shift[0], self.shift[1], self.shift[2]], ..self.clone() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig::{Probe, classify, place};
    use crate::starters::{self, Figure};

    fn rig(f: Figure) -> (Skeleton, Structure) {
        let m = starters::build(f);
        let probe = Probe::of(&m);
        let s = place(&m, &probe, classify(&probe, &m)).unwrap();
        let st = Structure::of(&s);
        (s, st)
    }

    fn pose(kind: Kind, name: &str) -> Pose {
        library(kind).iter().find(|d| d.name == name).unwrap().pose()
    }

    fn y(s: &Skeleton, j: usize) -> f32 {
        s.joints[j].pos.y
    }

    #[test]
    fn the_library_has_what_the_task_asks_for() {
        let names = |k| library(k).iter().map(|d| d.name).collect::<Vec<_>>();
        for n in ["Stand", "Sit", "Walk", "Run", "Wave", "Point", "Crouch"] {
            assert!(names(Kind::Human).contains(&n), "{n}");
        }
        for n in ["Stand", "Sit", "Walk"] {
            assert!(names(Kind::FourLegged).contains(&n), "{n}");
        }
    }

    #[test]
    fn every_pose_keeps_every_bone_its_length_and_the_feet_on_the_ground() {
        for f in [Figure::Male, Figure::Female, Figure::Child, Figure::MaleStylised, Figure::Dog, Figure::Cat, Figure::Bird] {
            let (rest, st) = rig(f);
            for d in library(rest.kind) {
                let s = d.pose().apply(&rest, &st);
                for (k, j) in s.joints.iter().enumerate() {
                    if let Some(p) = j.parent {
                        let (a, b) = ((rest.joints[k].pos - rest.joints[p].pos).length(), (j.pos - s.joints[p].pos).length());
                        assert!((a - b).abs() < 2e-3 * a.max(0.01), "{} {}: {} went from {a} to {b}", f.name(), d.name, j.name);
                    }
                }
                if st.limbs.iter().any(|l| l.part.is_leg()) {
                    let (was, now) = (lowest_foot(&rest, &st).unwrap(), lowest_foot(&s, &st).unwrap());
                    assert!((was - now).abs() < 1e-4, "{} {}: lowest foot {now} against {was}", f.name(), d.name);
                }
            }
        }
    }

    #[test]
    fn sitting_puts_the_knees_out_front_and_the_hips_down() {
        let (rest, st) = rig(Figure::Male);
        let s = pose(Kind::Human, "Sit").apply(&rest, &st);
        let leg = st.limb(Part::Leg, 1).unwrap();
        let (hips, knee, foot) = (st.body[0], leg.mid(), leg.end());
        assert!(y(&s, hips) < y(&rest, hips) - 0.2, "the hips come down by most of a thigh: {} to {}", y(&rest, hips), y(&s, hips));
        assert!(s.joints[knee].pos.z > s.joints[hips].pos.z + 0.3, "the knee is out in front of the hips");
        // The thigh is level and the shin hangs straight down.
        assert!((y(&s, knee) - y(&s, leg.root())).abs() < 0.09);
        assert!((s.joints[foot].pos.z - s.joints[knee].pos.z).abs() < 0.03);
    }

    #[test]
    fn waving_puts_the_left_hand_over_the_head_and_leaves_the_right_down() {
        let (rest, st) = rig(Figure::Male);
        let s = pose(Kind::Human, "Wave").apply(&rest, &st);
        let (l, r) = (st.limb(Part::Arm, 1).unwrap(), st.limb(Part::Arm, -1).unwrap());
        assert!(y(&s, l.end()) > y(&s, st.body[4]), "the wrist is above the head: {} against {}", y(&s, l.end()), y(&s, st.body[4]));
        assert!(y(&s, r.end()) < y(&s, st.body[2]));
    }

    #[test]
    fn pointing_puts_the_hand_out_ahead() {
        let (rest, st) = rig(Figure::Male);
        let s = pose(Kind::Human, "Point").apply(&rest, &st);
        let l = st.limb(Part::Arm, 1).unwrap();
        assert!(s.joints[l.end()].pos.z > s.joints[l.root()].pos.z + 0.4);
        assert!((y(&s, l.end()) - y(&s, l.root())).abs() < 0.12);
    }

    #[test]
    fn walking_has_one_foot_ahead_of_the_other_and_the_arms_the_other_way() {
        let (rest, st) = rig(Figure::Male);
        let s = pose(Kind::Human, "Walk").apply(&rest, &st);
        let (ll, rl) = (st.limb(Part::Leg, 1).unwrap(), st.limb(Part::Leg, -1).unwrap());
        let (la, ra) = (st.limb(Part::Arm, 1).unwrap(), st.limb(Part::Arm, -1).unwrap());
        assert!(s.joints[ll.end()].pos.z > s.joints[rl.end()].pos.z + 0.2);
        // The left leg is ahead, so the left arm is behind.
        assert!(s.joints[la.end()].pos.z < s.joints[ra.end()].pos.z - 0.1);
    }

    #[test]
    fn crouching_and_running_lean_forward_and_stay_low_or_long() {
        let (rest, st) = rig(Figure::Male);
        let c = pose(Kind::Human, "Crouch").apply(&rest, &st);
        assert!(y(&c, st.body[4]) < y(&rest, st.body[4]) - 0.4, "the head comes well down: {} to {}", y(&rest, st.body[4]), y(&c, st.body[4]));
        assert!(c.joints[st.body[4]].pos.z > rest.joints[st.body[4]].pos.z + 0.1, "and forward");
        let r = pose(Kind::Human, "Run").apply(&rest, &st);
        assert!(r.joints[st.body[4]].pos.z > rest.joints[st.body[4]].pos.z + 0.03);
    }

    #[test]
    fn a_dog_sits_down_at_the_back_and_walks_on_the_diagonal() {
        let (rest, st) = rig(Figure::Dog);
        let s = pose(Kind::FourLegged, "Sit").apply(&rest, &st);
        assert!(y(&s, st.body[0]) < y(&rest, st.body[0]) - 0.05, "the hips come down");
        assert!(y(&s, st.body[4]) > y(&rest, st.body[4]) - 0.02, "the head stays up");
        let w = pose(Kind::FourLegged, "Walk").apply(&rest, &st);
        let (fl, hr) = (st.limb(Part::FrontLeg, 1).unwrap(), st.limb(Part::HindLeg, -1).unwrap());
        assert!(w.joints[fl.end()].pos.z > rest.joints[fl.end()].pos.z + 0.03);
        assert!(w.joints[hr.end()].pos.z > rest.joints[hr.end()].pos.z + 0.03);
    }

    #[test]
    fn a_saved_pose_lays_back_on_the_same_rig_and_on_another_of_the_kind() {
        let (rest, st) = rig(Figure::Male);
        let sit = pose(Kind::Human, "Sit").apply(&rest, &st);
        let saved = Pose::capture("My sit", &sit, &st);
        let json = serde_json::to_string(&saved).unwrap();
        let back: Pose = serde_json::from_str(&json).unwrap();
        let again = back.apply(&rest, &st);
        for (a, b) in sit.joints.iter().zip(&again.joints) {
            assert!((a.pos - b.pos).length() < 1e-3, "{}: {:?} against {:?}", a.name, a.pos, b.pos);
        }
        // On a child it keeps its shape: the knees out in front, the shin down.
        let (child, cst) = rig(Figure::Child);
        let c = back.apply(&child, &cst);
        let leg = cst.limb(Part::Leg, 1).unwrap();
        assert!(c.joints[leg.mid()].pos.z > c.joints[cst.body[0]].pos.z + 0.15);
    }

    #[test]
    fn mirroring_a_pose_swaps_left_and_right() {
        let (rest, st) = rig(Figure::Male);
        let wave = pose(Kind::Human, "Wave").apply(&rest, &st);
        let flipped = Pose::capture("flip", &wave, &st).mirrored().apply(&rest, &st);
        let (l, r) = (st.limb(Part::Arm, 1).unwrap(), st.limb(Part::Arm, -1).unwrap());
        assert!(y(&flipped, r.end()) > y(&flipped, st.body[4]), "the right hand is up now");
        assert!(y(&flipped, l.end()) < y(&flipped, st.body[2]));
        // Mirroring twice is the pose it was.
        let twice = Pose::capture("flip", &wave, &st).mirrored().mirrored().apply(&rest, &st);
        for (a, b) in wave.joints.iter().zip(&twice.joints) {
            assert!((a.pos - b.pos).length() < 1e-3);
        }
    }
}

#[cfg(test)]
mod flank {
    use crate::rig::{Part, Probe, Structure, classify, place};
    use crate::skeleton::{SkinJob, compute_skin, weight_of};
    use crate::starters::{self, Figure};

    /// The arm of a person in an A pose hangs close to the ribs, and the nearest bone to the side of the chest would be the arm's: a raised hand would
    /// take the flank up with it like a fin. The bones out to the side of the chest and the belly (Ribs, Belly) hold it instead.
    #[test]
    fn the_flank_of_a_person_follows_the_body_not_the_arm_that_hangs_beside_it() {
        for f in [Figure::Male, Figure::Female, Figure::FemaleStylised, Figure::Child] {
            let m = starters::build(f);
            let probe = Probe::of(&m);
            let s = place(&m, &probe, classify(&probe, &m)).unwrap();
            let st = Structure::of(&s);
            let skin = compute_skin(&SkinJob::of(&m, s.segments()));
            let bones = s.bone_joints();
            let arm = st.limb(Part::Arm, 1).unwrap();
            let upper = bones.iter().position(|&b| b == arm.mid()).unwrap() as u8;
            let (shoulder, chest) = (s.joints[arm.root()].pos, s.joints[st.body[2]].pos);
            // Torso points between the middle and the arm, from the belly to the armpit.
            let (mut n, mut taken) = (0, 0.0);
            for (v, p) in m.pos.iter().enumerate() {
                if p.x > 0.4 * shoulder.x && p.x < 0.9 * shoulder.x && p.y < chest.y + 0.02 && p.y > chest.y - 0.18 * probe.height() {
                    n += 1;
                    taken += weight_of(&skin, v, upper);
                }
            }
            assert!(n > 100, "{}: {n} points", f.name());
            assert!(taken / (n as f32) < 0.08, "{}: the arm holds {:.0}% of the side of the chest", f.name(), 100.0 * taken / n as f32);
        }
    }
}
