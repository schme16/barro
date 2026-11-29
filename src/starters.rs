//! Starter figures: a man, a woman, a child, a dog, a cat and a bird to sculpt from, made here out of numbers so there is no model
//! file to ship and no licence to ask about.
//!
//! Each figure is a handful of **parts** (round cones for limbs and necks, ellipsoids for heads, bodies and paws) joined with a smooth
//! minimum, the same blend the Boolean tool's smooth join uses, so the joints are soft and there are no seams to hide. The whole
//! figure is one distance field, which is walked on a lattice and turned into the even quads the voxel remesh makes (one point in each
//! cell the surface goes through, a quad for each lattice edge it crosses), then relaxed a little along the surface so the triangles are
//! as even as they can be. Every part belongs to a face set (head, torso, arms, legs, tail, wings), and a triangle takes the set of the
//! part it is nearest to, so the parts can be isolated, hidden or masked from the Face sets panel.
//!
//! The field is worked out on the folded point `(|x|, y, z)`, so a figure is the same on both sides of X to the last digit, and a limb is
//! written down once. Figures face +Z and stand on Y; they are moved to sit in the middle of the scene. GPU-free, and about a
//! tenth of a second on a worker.

use glam::{Mat3, Vec3};
use rayon::prelude::*;

use crate::blend::smin;
use crate::mesh::SculptMesh;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Figure {
    Male,
    Female,
    Child,
    Dog,
    Cat,
    Bird,
}

impl Figure {
    pub const ALL: [Figure; 6] = [Figure::Male, Figure::Female, Figure::Child, Figure::Dog, Figure::Cat, Figure::Bird];

    pub fn name(self) -> &'static str {
        match self {
            Figure::Male => "Male",
            Figure::Female => "Female",
            Figure::Child => "Child",
            Figure::Dog => "Dog",
            Figure::Cat => "Cat",
            Figure::Bird => "Bird",
        }
    }

    /// The face sets it comes in, as (number, name): what to pick in the Face sets panel to isolate a part.
    pub fn parts(self) -> &'static [(u16, &'static str)] {
        match self {
            Figure::Male | Figure::Female | Figure::Child => &[(1, "head"), (2, "torso"), (3, "arms"), (4, "legs")],
            Figure::Dog | Figure::Cat => &[(1, "head"), (2, "torso"), (3, "legs"), (4, "tail")],
            Figure::Bird => &[(1, "head"), (2, "torso"), (3, "wings"), (4, "legs"), (5, "tail")],
        }
    }

    /// A line for the menu, with the face sets it comes in.
    pub fn hint(self) -> &'static str {
        match self {
            Figure::Male => "A standing man in an A pose, with simple proportions. Face sets: 1 head, 2 torso, 3 arms, 4 legs",
            Figure::Female => "A standing woman in an A pose, with simple proportions. Face sets: 1 head, 2 torso, 3 arms, 4 legs",
            Figure::Child => "A standing child of about six, with a big head and short limbs. Face sets: 1 head, 2 torso, 3 arms, 4 legs",
            Figure::Dog => "A standing dog with floppy ears and a long tail. Face sets: 1 head, 2 torso, 3 legs, 4 tail",
            Figure::Cat => "A standing cat with pointed ears and a long tail. Face sets: 1 head, 2 torso, 3 legs, 4 tail",
            Figure::Bird => "A perched bird with folded wings. Face sets: 1 head, 2 torso, 3 wings, 4 legs, 5 tail",
        }
    }

    /// The edge of the lattice's cells, in the figure's own units. It sets the triangle count (about a hundred thousand).
    fn voxel(self) -> f32 {
        match self {
            Figure::Male => 0.0125,
            Figure::Female => 0.0120,
            Figure::Child => 0.0095,
            Figure::Dog => 0.0125,
            Figure::Cat => 0.0092,
            Figure::Bird => 0.0072,
        }
    }

    /// How far the figure reaches from its middle each way, to stand it on a surface.
    pub fn half_extent(self) -> Vec3 {
        let (lo, hi) = bounds(&parts(self));
        (hi - lo) * 0.5
    }

    /// About how many triangles it comes with, for the panel before it is made.
    pub fn triangles(self) -> usize {
        match self {
            Figure::Male => 100_000,
            Figure::Female => 100_000,
            Figure::Child => 100_000,
            Figure::Dog => 100_000,
            Figure::Cat => 100_000,
            Figure::Bird => 100_000,
        }
    }
}

// -- the parts ---------------------------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum Shape {
    /// A round cone: a sphere of radius `ra` at `a` and one of `rb` at `b`, and the skin that wraps both.
    Cone { a: Vec3, b: Vec3, ra: f32, rb: f32 },
    /// An ellipsoid with these radii along the axes of `rot` (whose columns are the ellipsoid's own x, y and z in the world).
    Ball { c: Vec3, r: Vec3, rot: Mat3 },
}

/// One part of a figure.
#[derive(Clone, Copy, Debug)]
struct Part {
    shape: Shape,
    /// The face set it belongs to.
    set: u16,
    /// How softly it joins what came before it (the blend's width).
    k: f32,
}

fn cone(a: [f32; 3], b: [f32; 3], ra: f32, rb: f32, set: u16, k: f32) -> Part {
    Part { shape: Shape::Cone { a: Vec3::from(a), b: Vec3::from(b), ra, rb }, set, k }
}

fn ball(c: [f32; 3], r: [f32; 3], set: u16, k: f32) -> Part {
    Part { shape: Shape::Ball { c: Vec3::from(c), r: Vec3::from(r), rot: Mat3::IDENTITY }, set, k }
}

/// An ellipsoid turned about X (nodding forwards) and then Z (leaning sideways), in radians.
fn ball_turned(c: [f32; 3], r: [f32; 3], pitch: f32, roll: f32, set: u16, k: f32) -> Part {
    Part { shape: Shape::Ball { c: Vec3::from(c), r: Vec3::from(r), rot: Mat3::from_rotation_z(roll) * Mat3::from_rotation_x(pitch) }, set, k }
}

/// A flat ellipsoid lying from `a` to `b`: `along` is half its length, `thick` its radius across `side`, and `wide` the one square to both.
fn slab(a: [f32; 3], b: [f32; 3], side: Vec3, thick: f32, wide: f32, set: u16, k: f32) -> Part {
    let (a, b) = (Vec3::from(a), Vec3::from(b));
    let z = (b - a).normalize();
    let x = (side - z * side.dot(z)).normalize();
    let y = z.cross(x);
    Part { shape: Shape::Ball { c: (a + b) * 0.5, r: Vec3::new(thick, wide, (b - a).length() * 0.5), rot: Mat3::from_cols(x, y, z) }, set, k }
}

/// How far `q` is from the part's skin, negative inside (exact for the cone, close for the ellipsoid, which is all a blend needs).
fn distance(s: &Shape, q: Vec3) -> f32 {
    match *s {
        Shape::Cone { a, b, ra, rb } => {
            let ba = b - a;
            let l2 = ba.length_squared();
            let rr = ra - rb;
            let a2 = l2 - rr * rr;
            let il2 = 1.0 / l2;
            let pa = q - a;
            let y = pa.dot(ba);
            let z = y - l2;
            let x2 = (pa * l2 - ba * y).length_squared();
            let y2 = y * y * l2;
            let z2 = z * z * l2;
            let k = rr.signum() * rr * rr * x2;
            if z.signum() * a2 * z2 > k {
                (x2 + z2).sqrt() * il2 - rb
            } else if y.signum() * a2 * y2 < k {
                (x2 + y2).sqrt() * il2 - ra
            } else {
                ((x2 * a2 * il2).sqrt() + y * rr) * il2 - ra
            }
        }
        Shape::Ball { c, r, rot } => {
            let p = rot.transpose() * (q - c);
            let k0 = (p / r).length();
            let k1 = (p / (r * r)).length();
            if k1 < 1e-9 { -r.min_element() } else { k0 * (k0 - 1.0) / k1 }
        }
    }
}

/// The box round a part, with the fold in mind: x is how far from the middle plane it reaches.
fn reach(s: &Shape) -> (Vec3, Vec3) {
    match *s {
        Shape::Cone { a, b, ra, rb } => {
            let m = Vec3::splat(ra.max(rb));
            (a.min(b) - m, a.max(b) + m)
        }
        Shape::Ball { c, r, rot } => {
            let e = Vec3::new(
                (rot.col(0).x * r.x).hypot(rot.col(1).x * r.y).hypot(rot.col(2).x * r.z),
                (rot.col(0).y * r.x).hypot(rot.col(1).y * r.y).hypot(rot.col(2).y * r.z),
                (rot.col(0).z * r.x).hypot(rot.col(1).z * r.y).hypot(rot.col(2).z * r.z),
            );
            (c - e, c + e)
        }
    }
}

fn bounds(parts: &[Part]) -> (Vec3, Vec3) {
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for p in parts {
        let (a, b) = reach(&p.shape);
        lo = lo.min(a);
        hi = hi.max(b);
    }
    // Both sides of X are there, whichever one the parts were written on.
    let x = lo.x.abs().max(hi.x.abs());
    (Vec3::new(-x, lo.y, lo.z), Vec3::new(x, hi.y, hi.z))
}

/// The whole figure's distance field.
struct Field<'a> {
    parts: &'a [Part],
}

impl Field<'_> {
    /// The signed distance at `p`: the parts joined softly, in the order they are written.
    fn at(&self, p: Vec3) -> f32 {
        let q = Vec3::new(p.x.abs(), p.y, p.z);
        let mut d = f32::MAX;
        for part in self.parts {
            let e = distance(&part.shape, q);
            d = if d == f32::MAX { e } else { smin(d, e, part.k) };
        }
        d
    }

    /// The face set of the part nearest to `p`.
    fn set_at(&self, p: Vec3) -> u16 {
        let q = Vec3::new(p.x.abs(), p.y, p.z);
        let mut best = (f32::MAX, 0);
        for part in self.parts {
            let e = distance(&part.shape, q);
            if e < best.0 {
                best = (e, part.set);
            }
        }
        best.1
    }

    fn gradient(&self, p: Vec3, h: f32) -> Vec3 {
        let f = |d: Vec3| self.at(p + d);
        Vec3::new(f(Vec3::X * h) - f(Vec3::X * -h), f(Vec3::Y * h) - f(Vec3::Y * -h), f(Vec3::Z * h) - f(Vec3::Z * -h)) / (2.0 * h)
    }

    /// Moves `p` onto the skin, along the field's own slope.
    fn settle(&self, mut p: Vec3, h: f32) -> Vec3 {
        for _ in 0..2 {
            let g = self.gradient(p, h * 0.25);
            let l = g.length();
            if l < 1e-6 {
                break;
            }
            p -= g / l * (self.at(p) / l).clamp(-h, h);
        }
        p
    }
}

// -- the figures -------------------------------------------------------------------------------------------------------------------

/// What differs from one person to the next. All lengths are in the figure's units, with the feet at y = 0 and the person facing +Z.
struct Person {
    head: [f32; 3],
    head_y: f32,
    jaw: f32,
    neck: (f32, f32, f32),
    shoulder: (f32, f32),
    chest: (f32, [f32; 3]),
    belly: (f32, [f32; 3]),
    pelvis: (f32, [f32; 3]),
    /// How much a woman's chest stands out (a radius, or none).
    bust: f32,
    hip: (f32, f32),
    knee_y: f32,
    ankle_y: f32,
    thigh: (f32, f32),
    shin: (f32, f32),
    calf: f32,
    foot: [f32; 3],
    upper: f32,
    fore: f32,
    arm: [f32; 4],
    hand: [f32; 3],
    /// How far the arm leans out of the vertical, in degrees.
    lean: f32,
}

fn person(p: &Person) -> Vec<Part> {
    let mut v = Vec::new();
    // The head, with the neck and the jaw (set 1).
    v.push(ball([0.0, p.head_y, 0.015], p.head, 1, 0.0));
    v.push(ball([0.0, p.head_y - p.head[1] * 0.6, p.head[2] * 0.3], [p.jaw, p.jaw * 0.95, p.jaw * 1.05], 1, 0.05));
    v.push(cone([0.0, p.neck.0, -0.01], [0.0, p.neck.1, 0.0], p.neck.2 * 1.08, p.neck.2, 1, 0.05));
    // The torso (set 2): the shoulder line, chest, belly and pelvis.
    v.push(cone([0.0, p.shoulder.1 + 0.06, -0.01], [p.shoulder.0 * 0.85, p.shoulder.1, -0.01], p.neck.2 * 1.1, p.arm[0] * 1.1, 2, 0.08));
    v.push(ball([0.0, p.chest.0, 0.0], p.chest.1, 2, 0.1));
    v.push(ball([0.0, p.belly.0, 0.005], p.belly.1, 2, 0.12));
    v.push(ball([0.0, p.pelvis.0, 0.0], p.pelvis.1, 2, 0.1));
    if p.bust > 0.0 {
        v.push(ball([p.chest.1[0] * 0.42, p.chest.0 - p.chest.1[1] * 0.25, p.chest.1[2] * 0.7], [p.bust, p.bust * 0.95, p.bust * 0.9], 2, 0.1));
    }
    // The arms (set 3), hanging out from the shoulder in an A pose.
    let sh = [p.shoulder.0, p.shoulder.1, 0.0];
    v.push(ball(sh, [p.arm[0] * 1.18; 3], 3, 0.06));
    let (s1, c1) = p.lean.to_radians().sin_cos();
    let elbow = [sh[0] + p.upper * s1, sh[1] - p.upper * c1, 0.012];
    v.push(cone(sh, elbow, p.arm[0], p.arm[1], 3, 0.05));
    let (s2, c2) = (p.lean + 6.0).to_radians().sin_cos();
    let wrist = [elbow[0] + p.fore * s2, elbow[1] - p.fore * c2, 0.04];
    v.push(cone(elbow, wrist, p.arm[1] * 1.02, p.arm[3], 3, 0.04));
    let roll = -(p.lean + 8.0).to_radians();
    let hand_c = [wrist[0] + p.hand[1] * 0.65 * (p.lean + 8.0).to_radians().sin(), wrist[1] - p.hand[1] * 0.65 * (p.lean + 8.0).to_radians().cos(), 0.045];
    v.push(ball_turned(hand_c, p.hand, 0.0, roll, 3, 0.04));
    // The legs (set 4).
    let hip = [p.hip.0, p.hip.1, 0.0];
    let knee = [p.hip.0 + 0.02, p.knee_y, 0.022];
    let ankle = [p.hip.0, p.ankle_y, -0.012];
    v.push(cone(hip, knee, p.thigh.0, p.thigh.1, 4, 0.06));
    v.push(cone(knee, ankle, p.shin.0, p.shin.1, 4, 0.05));
    v.push(ball([p.hip.0 + 0.01, p.knee_y - (p.knee_y - p.ankle_y) * 0.35, -0.03], [p.calf * 0.9, p.calf * 1.9, p.calf], 4, 0.06));
    v.push(ball([p.hip.0, p.foot[1], p.foot[2] * 0.45], p.foot, 4, 0.04));
    v
}

fn male() -> Vec<Part> {
    person(&Person {
        head: [0.145, 0.215, 0.18],
        head_y: 2.78,
        jaw: 0.108,
        neck: (2.54, 2.68, 0.088),
        shoulder: (0.40, 2.42),
        chest: (2.15, [0.33, 0.35, 0.19]),
        belly: (1.80, [0.27, 0.28, 0.17]),
        pelvis: (1.56, [0.285, 0.17, 0.18]),
        bust: 0.0,
        hip: (0.16, 1.48),
        knee_y: 0.82,
        ankle_y: 0.15,
        thigh: (0.135, 0.095),
        shin: (0.09, 0.058),
        calf: 0.085,
        foot: [0.062, 0.062, 0.17],
        upper: 0.60,
        fore: 0.54,
        arm: [0.09, 0.07, 0.0, 0.046],
        hand: [0.034, 0.11, 0.058],
        lean: 30.0,
    })
}

fn female() -> Vec<Part> {
    person(&Person {
        head: [0.135, 0.20, 0.17],
        head_y: 2.62,
        jaw: 0.098,
        neck: (2.39, 2.52, 0.075),
        shoulder: (0.33, 2.26),
        chest: (2.02, [0.27, 0.30, 0.18]),
        belly: (1.71, [0.225, 0.26, 0.15]),
        pelvis: (1.47, [0.30, 0.18, 0.195]),
        bust: 0.105,
        hip: (0.155, 1.40),
        knee_y: 0.78,
        ankle_y: 0.14,
        thigh: (0.14, 0.088),
        shin: (0.08, 0.05),
        calf: 0.075,
        foot: [0.057, 0.057, 0.15],
        upper: 0.54,
        fore: 0.49,
        arm: [0.078, 0.062, 0.0, 0.042],
        hand: [0.031, 0.10, 0.052],
        lean: 28.0,
    })
}

fn child() -> Vec<Part> {
    person(&Person {
        head: [0.16, 0.195, 0.185],
        head_y: 1.62,
        jaw: 0.115,
        neck: (1.44, 1.52, 0.09),
        shoulder: (0.28, 1.39),
        chest: (1.19, [0.245, 0.26, 0.175]),
        belly: (0.95, [0.235, 0.25, 0.175]),
        pelvis: (0.79, [0.235, 0.15, 0.165]),
        bust: 0.0,
        hip: (0.12, 0.75),
        knee_y: 0.43,
        ankle_y: 0.09,
        thigh: (0.12, 0.088),
        shin: (0.08, 0.055),
        calf: 0.075,
        foot: [0.058, 0.047, 0.125],
        upper: 0.36,
        fore: 0.32,
        arm: [0.074, 0.06, 0.0, 0.045],
        hand: [0.034, 0.078, 0.052],
        lean: 26.0,
    })
}

fn dog() -> Vec<Part> {
    vec![
        // The torso (set 2): chest, loin, rump and the neck up to the head.
        ball([0.0, 0.92, 0.40], [0.27, 0.33, 0.38], 2, 0.0),
        ball([0.0, 0.90, -0.15], [0.23, 0.28, 0.35], 2, 0.14),
        ball([0.0, 0.93, -0.55], [0.23, 0.29, 0.28], 2, 0.12),
        cone([0.0, 1.02, 0.62], [0.0, 1.25, 0.86], 0.19, 0.15, 2, 0.1),
        // The head (set 1): skull, snout, nose and the floppy ears.
        ball([0.0, 1.36, 0.99], [0.17, 0.17, 0.2], 1, 0.08),
        cone([0.0, 1.30, 1.12], [0.0, 1.27, 1.40], 0.115, 0.075, 1, 0.06),
        ball([0.0, 1.285, 1.43], [0.07, 0.055, 0.055], 1, 0.03),
        cone([0.12, 1.48, 0.95], [0.22, 1.30, 0.92], 0.06, 0.04, 1, 0.05),
        // The legs (set 3): the front pair straight, the back pair bent at the hock.
        cone([0.18, 0.85, 0.45], [0.17, 0.47, 0.50], 0.125, 0.075, 3, 0.07),
        cone([0.17, 0.47, 0.50], [0.17, 0.08, 0.52], 0.075, 0.058, 3, 0.04),
        ball([0.17, 0.055, 0.57], [0.065, 0.055, 0.105], 3, 0.04),
        cone([0.19, 0.95, -0.50], [0.19, 0.55, -0.60], 0.165, 0.085, 3, 0.08),
        cone([0.19, 0.55, -0.60], [0.18, 0.09, -0.69], 0.085, 0.056, 3, 0.04),
        ball([0.18, 0.055, -0.63], [0.065, 0.055, 0.105], 3, 0.04),
        // The tail (set 4), raised and curling.
        cone([0.0, 1.0, -0.78], [0.0, 1.18, -1.04], 0.068, 0.05, 4, 0.05),
        cone([0.0, 1.18, -1.04], [0.0, 1.48, -1.14], 0.05, 0.036, 4, 0.03),
    ]
}

fn cat() -> Vec<Part> {
    vec![
        // The torso (set 2).
        ball([0.0, 0.62, 0.26], [0.19, 0.22, 0.23], 2, 0.0),
        ball([0.0, 0.60, -0.10], [0.17, 0.20, 0.24], 2, 0.1),
        ball([0.0, 0.62, -0.36], [0.18, 0.22, 0.20], 2, 0.09),
        cone([0.0, 0.70, 0.40], [0.0, 0.86, 0.52], 0.12, 0.098, 2, 0.08),
        // The head (set 1): round, with a short muzzle and pointed ears.
        ball([0.0, 0.91, 0.60], [0.138, 0.128, 0.125], 1, 0.06),
        ball([0.0, 0.86, 0.72], [0.066, 0.05, 0.054], 1, 0.05),
        cone([0.08, 0.98, 0.57], [0.11, 1.12, 0.55], 0.06, 0.018, 1, 0.04),
        // The legs (set 3).
        cone([0.12, 0.56, 0.30], [0.11, 0.28, 0.32], 0.085, 0.052, 3, 0.05),
        cone([0.11, 0.28, 0.32], [0.11, 0.06, 0.34], 0.052, 0.04, 3, 0.03),
        ball([0.11, 0.04, 0.37], [0.045, 0.04, 0.065], 3, 0.03),
        cone([0.13, 0.64, -0.34], [0.13, 0.36, -0.40], 0.115, 0.058, 3, 0.06),
        cone([0.13, 0.36, -0.40], [0.12, 0.07, -0.43], 0.058, 0.04, 3, 0.03),
        ball([0.12, 0.04, -0.38], [0.045, 0.04, 0.075], 3, 0.03),
        // The tail (set 4), long and curving up at the end.
        cone([0.0, 0.62, -0.50], [0.0, 0.56, -0.82], 0.05, 0.042, 4, 0.04),
        cone([0.0, 0.56, -0.82], [0.0, 0.68, -1.02], 0.042, 0.036, 4, 0.03),
        cone([0.0, 0.68, -1.02], [0.0, 0.92, -1.08], 0.036, 0.032, 4, 0.03),
    ]
}

fn bird() -> Vec<Part> {
    vec![
        // The torso (set 2): breast, rump and a short neck.
        ball([0.0, 0.52, 0.10], [0.18, 0.20, 0.18], 2, 0.0),
        ball([0.0, 0.38, -0.12], [0.15, 0.17, 0.22], 2, 0.1),
        cone([0.0, 0.62, 0.14], [0.0, 0.76, 0.20], 0.088, 0.068, 2, 0.08),
        // The head (set 1) and a short beak.
        ball([0.0, 0.82, 0.22], [0.09, 0.09, 0.10], 1, 0.05),
        cone([0.0, 0.815, 0.30], [0.0, 0.79, 0.43], 0.04, 0.02, 1, 0.03),
        // The wings (set 3), folded against the sides.
        slab([0.17, 0.60, 0.08], [0.15, 0.30, -0.42], Vec3::X, 0.032, 0.10, 3, 0.04),
        // The legs and feet (set 4).
        cone([0.07, 0.30, 0.02], [0.07, 0.12, 0.04], 0.04, 0.03, 4, 0.04),
        cone([0.07, 0.12, 0.04], [0.07, 0.03, 0.05], 0.03, 0.028, 4, 0.03),
        ball([0.07, 0.028, 0.10], [0.045, 0.028, 0.09], 4, 0.03),
        // The tail (set 5): a flat fan going back and down.
        slab([0.0, 0.40, -0.26], [0.0, 0.26, -0.66], Vec3::X, 0.11, 0.024, 5, 0.05),
    ]
}

fn parts(f: Figure) -> Vec<Part> {
    match f {
        Figure::Male => male(),
        Figure::Female => female(),
        Figure::Child => child(),
        Figure::Dog => dog(),
        Figure::Cat => cat(),
        Figure::Bird => bird(),
    }
}

// -- the surface -------------------------------------------------------------------------------------------------------------------

/// The corners of a cell, by bit: x is 1, y is 2, z is 4.
const EDGES: [[usize; 2]; 12] = [[0, 1], [2, 3], [4, 5], [6, 7], [0, 2], [1, 3], [4, 6], [5, 7], [0, 4], [1, 5], [2, 6], [3, 7]];

/// The figure's quads and the points they run through, before they are cut into triangles.
struct Skin {
    pos: Vec<Vec3>,
    quads: Vec<[u32; 4]>,
}

/// Walks the field on a lattice `h` apart and gathers the surface nets: a point in each cell the skin goes through and a quad for each
/// lattice edge it crosses. The lattice is laid out so x = 0 is a row of it, and the two sides come out the same.
fn skin(field: &Field, lo: Vec3, hi: Vec3, h: f32, iso: f32, slide: (f32, f32)) -> Skin {
    let pad = 3.0 * h;
    let nx_half = ((hi.x + pad) / h).ceil() as usize;
    let nx = nx_half * 2 + 1;
    let x0 = -(nx_half as f32) * h;
    let y0 = lo.y - pad + slide.0 * h;
    let z0 = lo.z - pad + slide.1 * h;
    let ny = ((hi.y + pad - y0) / h).ceil() as usize + 1;
    let nz = ((hi.z + pad - z0) / h).ceil() as usize + 1;
    let at = |i: usize, j: usize, k: usize| Vec3::new(x0 + i as f32 * h, y0 + j as f32 * h, z0 + k as f32 * h);
    let node = |i: usize, j: usize, k: usize| (k * ny + j) * nx + i;
    let mut value = vec![0.0f32; nx * ny * nz];
    value.par_chunks_mut(nx * ny).enumerate().for_each(|(k, slab)| {
        for j in 0..ny {
            for i in 0..nx {
                slab[j * nx + i] = field.at(at(i, j, k)) - iso;
            }
        }
    });
    let (cx, cy, cz) = (nx - 1, ny - 1, nz - 1);
    let cell = |i: usize, j: usize, k: usize| (k * cy + j) * cx + i;
    // A point in each cell the skin passes through.
    let made: Vec<(u32, Vec3)> = (0..cz)
        .into_par_iter()
        .flat_map_iter(|k| {
            let value = &value;
            let mut out = Vec::new();
            for j in 0..cy {
                for i in 0..cx {
                    let mut v = [0.0f32; 8];
                    let mut inside = 0;
                    for (c, slot) in v.iter_mut().enumerate() {
                        *slot = value[node(i + (c & 1), j + ((c >> 1) & 1), k + (c >> 2))];
                        inside += (*slot < 0.0) as u32;
                    }
                    if inside == 0 || inside == 8 {
                        continue;
                    }
                    let corner = |c: usize| at(i + (c & 1), j + ((c >> 1) & 1), k + (c >> 2));
                    let (mut sum, mut n) = (Vec3::ZERO, 0.0);
                    for [a, b] in EDGES {
                        if (v[a] < 0.0) != (v[b] < 0.0) {
                            let t = v[a] / (v[a] - v[b]);
                            sum += corner(a).lerp(corner(b), t);
                            n += 1.0;
                        }
                    }
                    out.push((cell(i, j, k) as u32, sum / n));
                }
            }
            out
        })
        .collect();
    let mut index = vec![u32::MAX; cx * cy * cz];
    let mut pos = Vec::with_capacity(made.len());
    for (c, p) in made {
        index[c as usize] = pos.len() as u32;
        pos.push(p);
    }
    // A quad for each lattice edge the skin crosses, facing out of the clay.
    let mut quads: Vec<[u32; 4]> = Vec::with_capacity(pos.len());
    for k in 1..cz {
        for j in 1..cy {
            for i in 1..cx {
                let a = value[node(i, j, k)] < 0.0;
                // The edge going +x from this point has the cells at (i, j-1..j, k-1..k) round it, and so on.
                let ex = a != (value[node(i + 1, j, k)] < 0.0);
                let ey = a != (value[node(i, j + 1, k)] < 0.0);
                let ez = a != (value[node(i, j, k + 1)] < 0.0);
                if ex {
                    let q = [cell(i, j - 1, k - 1), cell(i, j, k - 1), cell(i, j, k), cell(i, j - 1, k)];
                    push_quad(&mut quads, &index, q, a);
                }
                if ey {
                    let q = [cell(i - 1, j, k - 1), cell(i - 1, j, k), cell(i, j, k), cell(i, j, k - 1)];
                    push_quad(&mut quads, &index, q, a);
                }
                if ez {
                    let q = [cell(i - 1, j - 1, k), cell(i, j - 1, k), cell(i, j, k), cell(i - 1, j, k)];
                    push_quad(&mut quads, &index, q, a);
                }
            }
        }
    }
    Skin { pos, quads }
}

/// Whether every edge of the quads has one quad going each way.
fn closed_quads(quads: &[[u32; 4]]) -> bool {
    let mut seen: std::collections::HashMap<(u32, u32), u8> = std::collections::HashMap::with_capacity(quads.len() * 4);
    for q in quads {
        for c in 0..4 {
            let n = seen.entry((q[c], q[(c + 1) % 4])).or_default();
            *n += 1;
            if *n > 1 {
                return false;
            }
        }
    }
    seen.keys().all(|&(a, b)| seen.contains_key(&(b, a)))
}

/// Adds the quad round an edge whose first end is `inside`, turned so it faces from the inside to the outside.
fn push_quad(quads: &mut Vec<[u32; 4]>, index: &[u32], q: [usize; 4], inside: bool) {
    let v = q.map(|c| index[c]);
    if v.contains(&u32::MAX) {
        return;
    }
    quads.push(if inside { v } else { [v[3], v[2], v[1], v[0]] });
}

/// Moves each point towards the middle of its neighbours and back onto the skin, so the quads even out.
fn relax(skin: &mut Skin, field: &Field, h: f32, rounds: usize) {
    let n = skin.pos.len();
    let mut count = vec![0u32; n + 1];
    for q in &skin.quads {
        for c in 0..4 {
            count[q[c] as usize + 1] += 2;
        }
    }
    for i in 0..n {
        count[i + 1] += count[i];
    }
    let mut fill = count.clone();
    let mut next = vec![0u32; count[n] as usize];
    for q in &skin.quads {
        for c in 0..4 {
            let (a, b, z) = (q[c], q[(c + 1) % 4], q[(c + 3) % 4]);
            next[fill[a as usize] as usize] = b;
            fill[a as usize] += 1;
            next[fill[a as usize] as usize] = z;
            fill[a as usize] += 1;
        }
    }
    for _ in 0..rounds {
        let old = &skin.pos;
        let moved: Vec<Vec3> = (0..n)
            .into_par_iter()
            .map(|v| {
                let ring = &next[count[v] as usize..count[v + 1] as usize];
                if ring.is_empty() {
                    return old[v];
                }
                let mean = ring.iter().map(|&w| old[w as usize]).sum::<Vec3>() / ring.len() as f32;
                field.settle(old[v].lerp(mean, 0.6), h)
            })
            .collect();
        skin.pos = moved;
    }
    // The last round is not smoothed, only settled, so every point is on the skin.
}

/// The figure's points and triangles in the field's own place, and how far to move them to sit in the middle of the scene.
fn made(f: Figure) -> (Vec<Vec3>, Vec<[u32; 3]>, Vec3) {
    let list = parts(f);
    let field = Field { parts: &list };
    let (lo, hi) = bounds(&list);
    let h = f.voxel();
    // A cell where the skin pinches to a hair can leave two quads on one edge; the skin a hair out or in has no such cell.
    let mut s = skin(&field, lo, hi, h, 0.0, (0.0, 0.0));
    for (iso, y, z) in [(0.0, 0.31, 0.57), (0.0, 0.62, 0.21), (0.0, 0.17, 0.83), (0.011, 0.0, 0.0), (-0.011, 0.5, 0.5), (0.0, 0.43, 0.09), (0.02, 0.77, 0.38), (-0.02, 0.1, 0.66)] {
        if closed_quads(&s.quads) {
            break;
        }
        s = skin(&field, lo, hi, h, iso * h, (y, z));
    }
    for p in s.pos.iter_mut() {
        *p = field.settle(*p, h);
    }
    relax(&mut s, &field, h, 3);
    // Each quad is cut along its shorter diagonal.
    let mut tris = Vec::with_capacity(s.quads.len() * 2);
    for q in &s.quads {
        let p = |c: usize| s.pos[q[c] as usize];
        if (p(0) - p(2)).length_squared() <= (p(1) - p(3)).length_squared() {
            tris.push([q[0], q[1], q[2]]);
            tris.push([q[0], q[2], q[3]]);
        } else {
            tris.push([q[0], q[1], q[3]]);
            tris.push([q[1], q[2], q[3]]);
        }
    }
    let (mut a, mut b) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for p in &s.pos {
        a = a.min(*p);
        b = b.max(*p);
    }
    (s.pos, tris, Vec3::new(0.0, (a.y + b.y) * 0.5, (a.z + b.z) * 0.5))
}

/// The figure's points and triangles, sat in the middle of the scene.
pub fn solid(f: Figure) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let (mut pos, tris, middle) = made(f);
    for p in pos.iter_mut() {
        *p -= middle;
    }
    (pos, tris)
}

/// The figure as clay, with each triangle in the face set of the part nearest it.
pub fn build(f: Figure) -> SculptMesh {
    let (mut pos, tris, middle) = made(f);
    for p in pos.iter_mut() {
        *p -= middle;
    }
    let mut mesh = SculptMesh::new(pos, tris);
    let list = parts(f);
    let field = Field { parts: &list };
    let ids: Vec<u16> = mesh
        .tris
        .par_iter()
        .map(|t| {
            let c = (mesh.pos[t[0] as usize] + mesh.pos[t[1] as usize] + mesh.pos[t[2] as usize]) / 3.0;
            field.set_at(c + middle)
        })
        .collect();
    mesh.sets.install(ids, &mesh.tris, &mesh.adj, mesh.pos.len());
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn closed(tris: &[[u32; 3]]) -> bool {
        let mut e: HashMap<(u32, u32), i32> = HashMap::new();
        for t in tris {
            for k in 0..3 {
                *e.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
            }
        }
        e.iter().all(|(&(a, b), &n)| n == 1 && e.get(&(b, a)) == Some(&1))
    }

    #[test]
    fn every_figure_is_one_closed_skin_facing_out_with_about_a_hundred_thousand_triangles() {
        for f in Figure::ALL {
            let t = std::time::Instant::now();
            let (pos, tris) = solid(f);
            let ms = t.elapsed().as_secs_f32() * 1000.0;
            eprintln!("{}: {} triangles in {ms:.0} ms", f.name(), tris.len());
            assert!(tris.len() > 50_000 && tris.len() < 150_000, "{} has {}", f.name(), tris.len());
            assert!(closed(&tris), "{} is not closed", f.name());
            let volume: f64 = tris.iter().map(|t| pos[t[0] as usize].as_dvec3().dot(pos[t[1] as usize].as_dvec3().cross(pos[t[2] as usize].as_dvec3())) / 6.0).sum();
            assert!(volume > 0.0, "{} faces in", f.name());
            assert!(pos.iter().all(|p| p.is_finite()));
        }
    }

    #[test]
    fn every_figure_is_the_same_on_both_sides() {
        for f in Figure::ALL {
            let (pos, _) = solid(f);
            let (mut lo, mut hi) = (f32::MAX, f32::MIN);
            let mut mean = 0.0f64;
            for p in &pos {
                lo = lo.min(p.x);
                hi = hi.max(p.x);
                mean += p.x as f64;
            }
            assert!((lo + hi).abs() < 1e-3, "{} reaches {lo} to {hi}", f.name());
            assert!((mean / pos.len() as f64).abs() < 1e-3, "{} leans", f.name());
            // Each of a sample of points has a partner across the middle.
            for p in pos.iter().step_by(pos.len() / 60) {
                let near = pos.iter().map(|q| (*q - Vec3::new(-p.x, p.y, p.z)).length()).fold(f32::MAX, f32::min);
                assert!(near < f.voxel() * 0.5, "{}: no partner for {p:?} ({near})", f.name());
            }
        }
    }

    #[test]
    fn every_part_is_a_face_set_that_has_triangles_in_it() {
        for f in Figure::ALL {
            let mesh = build(f);
            let tally = crate::faceset::tally(mesh.sets.ids());
            for (n, name) in f.parts() {
                let count = tally.iter().find(|t| t.0 == *n).map_or(0, |t| t.1);
                assert!(count * 100 > mesh.tris.len(), "{}'s {name} has {count} of {}", f.name(), mesh.tris.len());
            }
            assert!(tally.iter().all(|t| t.0 != 0 || t.1 == 0), "{} has plain clay", f.name());
        }
    }

    #[test]
    fn the_triangles_are_even() {
        for f in Figure::ALL {
            let (pos, tris) = solid(f);
            let mut all = Vec::new();
            for t in &tris {
                for k in 0..3 {
                    all.push((pos[t[k] as usize] - pos[t[(k + 1) % 3] as usize]).length());
                }
            }
            let mean = all.iter().sum::<f32>() / all.len() as f32;
            let longest = all.iter().cloned().fold(0.0, f32::max);
            assert!(longest < mean * 3.0, "{}: longest edge {longest} against a mean of {mean}", f.name());
        }
    }
}
