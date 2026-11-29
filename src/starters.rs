//! Starter figures: a man, a woman (each realistic or stylised), a child, a head, a hand, and a dog, a cat and a bird to sculpt from.
//!
//! The people, the head and the hand are Blender's CC0 Human Base Meshes (see `assets/starters/LICENCE.md`), cleaned up and packed into
//! `assets/starters/*.bstr` (`starterfile.rs` reads them): welded, one closed skin, the same on both sides of X to the last digit, sized for a
//! real person (a man 180 cm, a woman 168 cm, a child 115 cm; the figure is built in metres and the scene's unit scales it), and split into face
//! sets by part. The child is the stylised man with a bigger head and a rounder body: Blender's bundle has no child.
//!
//! The animals have no CC0 source yet, so they are still made here out of numbers. Each is a handful of **parts** (round cones for limbs and
//! necks, ellipsoids for heads, bodies and paws) joined with a smooth minimum, the same blend the Boolean tool's smooth join uses, so the joints
//! are soft and there are no seams to hide. The whole figure is one distance field, which is walked on a lattice and turned into the even quads
//! the voxel remesh makes (one point in each cell the surface goes through, a quad for each lattice edge it crosses), then relaxed a little along
//! the surface so the triangles are as even as they can be. A triangle takes the set of the part it is nearest to. The field is worked out on the
//! folded point `(|x|, y, z)`, so an animal is the same on both sides of X to the last digit.
//!
//! Figures face +Z and stand on Y, and are moved to sit in the middle of the scene. GPU-free.

use glam::{Mat3, Vec3};
use rayon::prelude::*;

use crate::blend::smin;
use crate::mesh::SculptMesh;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Figure {
    Male,
    Female,
    MaleStylised,
    FemaleStylised,
    Child,
    Head,
    Hand,
    Dog,
    Cat,
    Bird,
}

/// The shipped files, by name, for the tests that check every one.
pub const ASSETS: [(&str, &[u8]); 7] = [
    ("male", include_bytes!("../assets/starters/male.bstr")),
    ("female", include_bytes!("../assets/starters/female.bstr")),
    ("male_stylised", include_bytes!("../assets/starters/male_stylised.bstr")),
    ("female_stylised", include_bytes!("../assets/starters/female_stylised.bstr")),
    ("child", include_bytes!("../assets/starters/child.bstr")),
    ("head", include_bytes!("../assets/starters/head.bstr")),
    ("hand", include_bytes!("../assets/starters/hand.bstr")),
];

/// The face sets of the people: what to pick in the Face sets panel to isolate a part.
const PEOPLE: &[(u16, &str)] = &[(1, "head"), (2, "torso"), (3, "arms"), (4, "legs"), (5, "hands"), (6, "feet"), (7, "eyes")];

impl Figure {
    pub const ALL: [Figure; 10] = [Figure::Male, Figure::Female, Figure::MaleStylised, Figure::FemaleStylised, Figure::Child, Figure::Head, Figure::Hand, Figure::Dog, Figure::Cat, Figure::Bird];

    pub fn name(self) -> &'static str {
        match self {
            Figure::Male => "Male",
            Figure::Female => "Female",
            Figure::MaleStylised => "Male, stylised",
            Figure::FemaleStylised => "Female, stylised",
            Figure::Child => "Child",
            Figure::Head => "Head",
            Figure::Hand => "Hand",
            Figure::Dog => "Dog",
            Figure::Cat => "Cat",
            Figure::Bird => "Bird",
        }
    }

    /// The shipped file it comes from, if it comes from one.
    fn asset(self) -> Option<&'static [u8]> {
        let at = match self {
            Figure::Male => 0,
            Figure::Female => 1,
            Figure::MaleStylised => 2,
            Figure::FemaleStylised => 3,
            Figure::Child => 4,
            Figure::Head => 5,
            Figure::Hand => 6,
            Figure::Dog | Figure::Cat | Figure::Bird => return None,
        };
        Some(ASSETS[at].1)
    }

    /// The face sets it comes in, as (number, name): what to pick in the Face sets panel to isolate a part.
    pub fn parts(self) -> &'static [(u16, &'static str)] {
        match self {
            Figure::Male | Figure::Female | Figure::MaleStylised | Figure::FemaleStylised | Figure::Child => PEOPLE,
            Figure::Head => &[(1, "head"), (2, "ears"), (3, "neck and shoulders"), (4, "eyes")],
            Figure::Hand => &[(1, "palm and wrist"), (2, "thumb"), (3, "index finger"), (4, "middle finger"), (5, "ring finger"), (6, "little finger")],
            Figure::Dog | Figure::Cat => &[(1, "head"), (2, "torso"), (3, "legs"), (4, "tail")],
            Figure::Bird => &[(1, "head"), (2, "torso"), (3, "wings"), (4, "legs"), (5, "tail")],
        }
    }

    /// A line for the menu, with the face sets it comes in.
    pub fn hint(self) -> &'static str {
        match self {
            Figure::Male => "A man 180 cm tall with a realistic build, in an A pose, from Blender's CC0 base meshes. Face sets: 1 head, 2 torso, 3 arms, 4 legs, 5 hands, 6 feet, 7 eyes",
            Figure::Female => "A woman 168 cm tall with a realistic build, in an A pose, from Blender's CC0 base meshes. Face sets: 1 head, 2 torso, 3 arms, 4 legs, 5 hands, 6 feet, 7 eyes",
            Figure::MaleStylised => "A man 180 cm tall with stylised proportions and clean quad flow, from Blender's CC0 base meshes. Face sets: 1 head, 2 torso, 3 arms, 4 legs, 5 hands, 6 feet, 7 eyes",
            Figure::FemaleStylised => "A woman 168 cm tall with stylised proportions and clean quad flow, from Blender's CC0 base meshes. Face sets: 1 head, 2 torso, 3 arms, 4 legs, 5 hands, 6 feet, 7 eyes",
            Figure::Child => "A child of about six, 115 cm tall, with a big head and a round body: the stylised man reproportioned. Face sets: 1 head, 2 torso, 3 arms, 4 legs, 5 hands, 6 feet, 7 eyes",
            Figure::Head => "A realistic head, neck and shoulders with eyes, from Blender's CC0 base meshes. Face sets: 1 head, 2 ears, 3 neck and shoulders, 4 eyes",
            Figure::Hand => "A realistic hand and wrist with fingers, from Blender's CC0 base meshes. Face sets: 1 palm and wrist, 2 thumb, 3 to 6 the fingers from index to little",
            Figure::Dog => "A standing dog with floppy ears and a long tail. Face sets: 1 head, 2 torso, 3 legs, 4 tail",
            Figure::Cat => "A standing cat with pointed ears and a long tail. Face sets: 1 head, 2 torso, 3 legs, 4 tail",
            Figure::Bird => "A perched bird with folded wings. Face sets: 1 head, 2 torso, 3 wings, 4 legs, 5 tail",
        }
    }

    /// The edge of the lattice's cells for the animals, in the figure's own units. It sets the triangle count (about a hundred thousand).
    fn voxel(self) -> f32 {
        match self {
            Figure::Dog => 0.0125,
            Figure::Cat => 0.0092,
            Figure::Bird => 0.0072,
            _ => 0.01,
        }
    }

    /// How long an animal is in metres, nose to tail (the longest side of its box): the code-made animals are built in their own units, so this
    /// is what turns them into a real size. The people, the head and the hand are already in metres.
    fn real_length(self) -> f32 {
        match self {
            Figure::Dog => 0.95,
            Figure::Cat => 0.65,
            Figure::Bird => 0.28,
            _ => 1.0,
        }
    }

    /// How far the figure reaches from its middle each way in metres, to stand it on a surface.
    pub fn half_extent(self) -> Vec3 {
        match self {
            Figure::Male => Vec3::new(0.4701, 0.9, 0.1548),
            Figure::Female => Vec3::new(0.4315, 0.84, 0.1457),
            Figure::MaleStylised => Vec3::new(0.4389, 0.9, 0.1532),
            Figure::FemaleStylised => Vec3::new(0.3737, 0.84, 0.1405),
            Figure::Child => Vec3::new(0.2948, 0.575, 0.1096),
            Figure::Head => Vec3::new(0.1312, 0.1825, 0.1222),
            Figure::Hand => Vec3::new(0.0752, 0.1412, 0.0323),
            Figure::Dog | Figure::Cat | Figure::Bird => {
                let (lo, hi) = bounds(&parts(self));
                (hi - lo) * 0.5 * self.animal_scale()
            }
        }
    }

    /// What an animal's own units are multiplied by to come out in metres.
    fn animal_scale(self) -> f32 {
        let (lo, hi) = bounds(&parts(self));
        let e = hi - lo;
        self.real_length() / e.x.max(e.y).max(e.z)
    }

    /// About how many triangles it comes with, for the panel before it is made.
    pub fn triangles(self) -> usize {
        match self {
            Figure::Male => 341_000,
            Figure::Female => 341_000,
            Figure::MaleStylised | Figure::FemaleStylised | Figure::Child => 103_000,
            Figure::Head | Figure::Hand => 106_000,
            Figure::Dog | Figure::Cat | Figure::Bird => 100_000,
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

// -- the animals -------------------------------------------------------------------------------------------------------------------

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
        Figure::Dog => dog(),
        Figure::Cat => cat(),
        Figure::Bird => bird(),
        _ => unreachable!("{} comes from a file", f.name()),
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

/// The figure's points and triangles in metres, sat in the middle of the scene.
pub fn solid(f: Figure) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    match f.asset() {
        Some(bytes) => {
            let p = crate::starterfile::decode(bytes).expect("the shipped starters are whole");
            (p.pos, p.tris)
        }
        None => {
            let (mut pos, tris, middle) = made(f);
            let k = f.animal_scale();
            for p in pos.iter_mut() {
                *p = (*p - middle) * k;
            }
            (pos, tris)
        }
    }
}

/// The figure as clay in metres, with each triangle in its face set.
pub fn build(f: Figure) -> SculptMesh {
    build_scaled(f, 1.0)
}

/// The figure as clay with `per_m` scene units to the metre (1000 when the scene is in millimetres), each triangle in its face set: for the
/// shipped figures the set the file gives it, for an animal the part it is nearest.
pub fn build_scaled(f: Figure, per_m: f32) -> SculptMesh {
    if let Some(bytes) = f.asset() {
        let p = crate::starterfile::decode(bytes).expect("the shipped starters are whole");
        let order = crate::mesh::paged_order(&p.pos);
        let mut remap = vec![0u32; p.pos.len()];
        for (new, &old) in order.iter().enumerate() {
            remap[old as usize] = new as u32;
        }
        let pos: Vec<Vec3> = order.iter().map(|&old| p.pos[old as usize] * per_m).collect();
        // The pages want the triangles by lowest corner; the set numbers travel with them.
        let mut keyed: Vec<([u32; 3], u16)> = p.tris.iter().zip(&p.sets).map(|(t, &s)| (t.map(|v| remap[v as usize]), s)).collect();
        keyed.par_sort_unstable_by_key(|(t, _)| (t[0].min(t[1]).min(t[2]), *t));
        let (tris, ids): (Vec<[u32; 3]>, Vec<u16>) = keyed.into_iter().unzip();
        let mut mesh = SculptMesh::from_paged(pos, tris);
        mesh.sets.install(ids, &mesh.tris, &mesh.adj, mesh.pos.len());
        return mesh;
    }
    let (mut pos, tris, middle) = made(f);
    let k = f.animal_scale();
    for p in pos.iter_mut() {
        *p = (*p - middle) * k * per_m;
    }
    let mut mesh = SculptMesh::new(pos, tris);
    let list = parts(f);
    let field = Field { parts: &list };
    let ids: Vec<u16> = mesh
        .tris
        .par_iter()
        .map(|t| {
            let c = (mesh.pos[t[0] as usize] + mesh.pos[t[1] as usize] + mesh.pos[t[2] as usize]) / 3.0;
            field.set_at(c / (k * per_m) + middle)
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
    fn every_figure_is_one_closed_skin_facing_out() {
        for f in Figure::ALL {
            let t = std::time::Instant::now();
            let (pos, tris) = solid(f);
            let ms = t.elapsed().as_secs_f32() * 1000.0;
            eprintln!("{}: {} triangles in {ms:.0} ms", f.name(), tris.len());
            assert!(tris.len() > 50_000 && tris.len() < 400_000, "{} has {}", f.name(), tris.len());
            assert!(closed(&tris), "{} is not closed", f.name());
            let volume: f64 = tris.iter().map(|t| pos[t[0] as usize].as_dvec3().dot(pos[t[1] as usize].as_dvec3().cross(pos[t[2] as usize].as_dvec3())) / 6.0).sum();
            assert!(volume > 0.0, "{} faces in", f.name());
            assert!(pos.iter().all(|p| p.is_finite()));
        }
    }

    /// The print check from the Print menu, on every figure as it ships: no open edges, pinches, disagreeing edges or inside-out parts, no
    /// triangle passing through another (the eyeballs sit in their sockets, not through the skin), and as many separate parts as it should have.
    #[test]
    fn the_print_check_finds_nothing_wrong_with_any_figure() {
        let s = crate::printcheck::Settings { thin: 0.0, reach: 0.0, crossings: true, walls: false };
        for f in Figure::ALL {
            let (pos, tris) = solid(f);
            let r = crate::printcheck::check(&pos, &tris, &s, &|_| {}, &|| false).expect("not cancelled");
            let shells = match f {
                Figure::Male | Figure::Female | Figure::MaleStylised | Figure::FemaleStylised | Figure::Child | Figure::Head => 3,
                _ => 1,
            };
            assert!(r.open.is_empty() && r.nonmanifold.is_empty() && r.pinched.is_empty() && r.conflicts.is_empty() && r.inside_out.is_empty(), "{}: {} open, {} non-manifold, {} pinched, {} disagreeing, {} inside out", f.name(), r.open.len(), r.nonmanifold.len(), r.pinched.len(), r.conflicts.len(), r.inside_out.len());
            assert_eq!(r.parts, shells, "{}", f.name());
            // The scans have a few places where one part touches another and passes through it a hair: lips, lids, toes. The stylised eyes
            // are tight in their sockets too. A few hundred pairs is what they have; the eyes of the realistic figures sit clear.
            assert!(r.crossings.len() < 1500, "{} has {} pairs of triangles through one another", f.name(), r.crossings.len());
            if matches!(f, Figure::Male | Figure::Female | Figure::Head) {
                let ids = crate::starterfile::decode(f.asset().expect("shipped")).expect("whole").sets;
                let eyes = if f == Figure::Head { 4 } else { 7 };
                assert!(r.crossings.iter().all(|c| ids[c[0] as usize] != eyes && ids[c[1] as usize] != eyes), "{}'s eyes poke through", f.name());
            }
        }
    }

    #[test]
    fn the_people_are_the_height_of_a_person() {
        for (f, tall) in [(Figure::Male, 1.80), (Figure::Female, 1.68), (Figure::MaleStylised, 1.80), (Figure::FemaleStylised, 1.68), (Figure::Child, 1.15)] {
            let (pos, _) = solid(f);
            let (lo, hi) = pos.iter().fold((f32::MAX, f32::MIN), |(l, h), p| (l.min(p.y), h.max(p.y)));
            assert!((hi - lo - tall).abs() < 0.002, "{} is {} m", f.name(), hi - lo);
            assert!((lo + hi).abs() < 0.002, "{} is not in the middle", f.name());
        }
    }

    #[test]
    fn the_reach_the_menu_stands_a_figure_by_is_the_reach_it_has() {
        for f in Figure::ALL {
            let (pos, _) = solid(f);
            let (lo, hi) = pos.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(l, h), p| (l.min(*p), h.max(*p)));
            let half = (hi - lo) * 0.5;
            assert!((half - f.half_extent()).abs().max_element() < 0.01, "{}: {half:?} against {:?}", f.name(), f.half_extent());
        }
    }

    #[test]
    fn the_people_and_the_head_are_the_same_on_both_sides() {
        for f in [Figure::Male, Figure::Female, Figure::MaleStylised, Figure::FemaleStylised, Figure::Child, Figure::Head, Figure::Dog, Figure::Cat, Figure::Bird] {
            let (pos, _) = solid(f);
            let (mut lo, mut hi) = (f32::MAX, f32::MIN);
            for p in &pos {
                lo = lo.min(p.x);
                hi = hi.max(p.x);
            }
            assert!((lo + hi).abs() < 1e-3, "{} reaches {lo} to {hi}", f.name());
            // Each of a sample of points has a partner across the middle: exactly, for the shipped figures.
            let mut seen: HashMap<[u32; 3], u32> = HashMap::new();
            if f.asset().is_some() {
                for p in &pos {
                    *seen.entry([p.x.abs().to_bits(), p.y.to_bits(), p.z.to_bits()]).or_default() += 1;
                }
                assert!(seen.values().all(|&n| n <= 2), "{}", f.name());
                let pairs = seen.values().filter(|&&n| n == 2).count();
                assert!(pairs * 100 > pos.len() * 49, "{}: only {pairs} pairs among {}", f.name(), pos.len());
            } else {
                for p in pos.iter().step_by(pos.len() / 60) {
                    let near = pos.iter().map(|q| (*q - Vec3::new(-p.x, p.y, p.z)).length()).fold(f32::MAX, f32::min);
                    assert!(near < f.voxel() * f.animal_scale() * 0.5, "{}: no partner for {p:?} ({near})", f.name());
                }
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
                assert!(count * 1000 > mesh.tris.len(), "{}'s {name} has {count} of {}", f.name(), mesh.tris.len());
            }
            assert!(tally.iter().all(|t| t.0 != 0 || t.1 == 0), "{} has plain clay", f.name());
            assert_eq!(tally.len(), f.parts().len(), "{}", f.name());
        }
    }

    #[test]
    fn a_figure_made_for_a_unit_is_that_many_times_as_big() {
        let (a, b) = (build_scaled(Figure::Male, 1.0), build_scaled(Figure::Male, 1000.0));
        assert_eq!(a.tris.len(), b.tris.len());
        assert!((b.bounds().max.y - b.bounds().min.y - 1800.0).abs() < 2.0, "a man is 1800 mm");
        assert!(b.sets.any() && a.sets.any());
    }

    #[test]
    fn the_animals_are_a_real_size() {
        for (f, long) in [(Figure::Dog, 0.95), (Figure::Cat, 0.65), (Figure::Bird, 0.28)] {
            let (pos, _) = solid(f);
            let (lo, hi) = pos.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(l, h), p| (l.min(*p), h.max(*p)));
            let e = hi - lo;
            assert!((e.max_element() - long).abs() < 0.03, "{} is {e:?}", f.name());
        }
    }

    #[test]
    fn the_triangles_are_not_wild() {
        for f in [Figure::Dog, Figure::Cat, Figure::Bird] {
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

    /// A starter is ordinary clay once it is in: it steps up a level with its face sets carried, and a voxel remesh of it, at a size in
    /// millimetres, comes out as a whole surface.
    #[test]
    fn a_starter_takes_a_level_and_a_remesh_and_keeps_its_face_sets() {
        use std::collections::HashMap;
        let m = build_scaled(Figure::Child, 1000.0);
        let src = crate::multires::Source { pos: &m.pos, tris: &m.tris, adj: &m.adj, mask: &[], hidden: m.hide.bits(), sets: m.sets.ids(), multi: m.multi.as_ref() };
        let up = crate::multires::subdivide(&src, &|_| {}).expect("a level up");
        assert_eq!(up.tris.len(), m.tris.len() * 4);
        assert_eq!(crate::faceset::tally(up.sets.ids()).len(), Figure::Child.parts().len(), "every face set comes up a level with it");
        assert!(closed(&up.tris));
        assert!((up.bounds().max.y - up.bounds().min.y - 1150.0).abs() < 3.0);
        // The remesh, to about a fifth of the triangles.
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let say = |_: f32| {};
        let size = crate::remesh::size_for(crate::remesh::area_estimate(&m.pos, &m.tris), m.tris.len() / 5);
        let r = crate::remesh::remesh(&m.pos, &m.tris, &m.adj, size, &crate::remesh::Ctl { say: &say, cancel: &cancel }).expect("a remesh");
        assert!(r.tris.len() > 10_000 && r.tris.len() < m.tris.len(), "{} triangles", r.tris.len());
        let mut e: HashMap<(u32, u32), i32> = HashMap::new();
        for t in &r.tris {
            for k in 0..3 {
                *e.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
            }
        }
        // A voxel remesh of a scan leaves a few doubled edges where lids and lips touch (surface nets pinch there): a handful in thousands, not holes.
        let open = e.iter().filter(|&(&(a, b), _)| !e.contains_key(&(b, a))).count();
        let doubled = e.values().filter(|&&n| n > 1).count();
        assert!(open + doubled < r.tris.len() / 50, "{open} open and {doubled} doubled edges in {} triangles", r.tris.len());
    }
}
