//! Auto-smooth: a sharp edge stays sharp.
//!
//! The clay is shaded from a normal at each point, the average of the faces round it. Across a crease that average points halfway between the two
//! sides, so a cube looks pillowy and the walls of a printed digit bloom into blobs. Auto-smooth keeps the creases: faces that meet at more than the
//! **smooth angle** (View > Smooth angle, Off to begin with; 40 degrees suits a printed part) aren't blended.
//!
//! Two halves, so it costs a frame nothing:
//!
//! * **At the points** ([`point_normal`], used by `SculptMesh::refresh_normals` for the points a stroke moved and nothing else). The faces round a point
//!   are grouped: two that share an edge are one group when they meet at no more than the smooth angle. A point with one group is as it always was. A
//!   point on a crease has several, and keeps the average of the one with a curve in it (the side of a round digit, say), since a flat side doesn't need
//!   its normal averaged.
//! * **At the pixels** (`autosmooth` in `clay.wgsl` and its twin in `trace.wgsl`). A triangle takes its own face's normal instead of the point's where
//!   the two disagree by more than the angle allows, fading in over the last stretch so there is no seam. Triangles that sit on the point's own group
//!   change nothing.
//!
//! A point stays on one normal whatever side you look from, so the ones the pixels can't fix (a curved side next to a crease) keep their smooth look and
//! the flat ones come out flat.

use std::sync::atomic::{AtomicU32, Ordering};

use glam::Vec3;
use serde::{Deserialize, Serialize};

/// The angle (degrees) auto-smooth starts at: off. On sculpted clay it flat-shaded every triangle a Crease or Dam standard tilted past 10 to 24
/// degrees off its points, from the slope across neighbouring pixels, which is noise where triangles are a pixel or smaller: a stippled, ticked line
/// along each stroke. A hard-surface or printed model turns it on (40 degrees keeps a digit's walls crisp).
pub const DEFAULT: f32 = OFF;
/// The most a model can be set to; at this auto-smooth is off and every point is the average of its faces, as it was before there was a setting.
pub const OFF: f32 = 180.0;

static ANGLE: AtomicU32 = AtomicU32::new(DEFAULT.to_bits());

/// The smooth angle now, in degrees.
pub fn angle() -> f32 {
    f32::from_bits(ANGLE.load(Ordering::Relaxed))
}

/// Sets the smooth angle (degrees, 0 to 180). Returns whether it changed. Only the window sets it: it is one value for the whole process, so a test that did
/// would change what every other test running beside it shades with. A test gives its angle to [`Limits::at`] instead.
pub fn set_angle(degrees: f32) -> bool {
    assert!(!cfg!(test), "a test must not set the process's smooth angle: pass Limits::at(degrees) in");
    let degrees = degrees.clamp(0.0, OFF);
    ANGLE.swap(degrees.to_bits(), Ordering::Relaxed) != degrees.to_bits()
}

/// What the card is told: the angle in radians, or 0 when it is off.
pub fn shader_angle() -> f32 {
    let a = angle();
    if a >= OFF { 0.0 } else { a.to_radians() }
}

/// What the points use: the cosine of the angle (faces closer than this are one group) and of half of it (a point whose faces all sit inside this cone
/// round their average has no crease, which most points don't, so is settled with no grouping).
#[derive(Clone, Copy)]
pub struct Limits {
    pub full: f32,
    pub half: f32,
}

impl Limits {
    /// `None` when auto-smooth is off.
    pub fn now() -> Option<Limits> {
        Limits::at(angle())
    }

    pub fn at(degrees: f32) -> Option<Limits> {
        (degrees < OFF).then(|| Limits { full: degrees.to_radians().cos(), half: (degrees * 0.5).to_radians().cos() })
    }
}

/// The most faces round a point that are grouped (a point with more keeps the plain average).
const MAX_FACES: usize = 24;

/// The normal of a point from the faces round it: each face's cross product (its normal, scaled by twice its area) and its three points. `p` is the
/// point itself.
pub fn point_normal(p: u32, faces: impl Iterator<Item = (Vec3, [u32; 3])>, lim: Limits) -> Vec3 {
    let mut fs = [(Vec3::ZERO, [0u32; 3]); MAX_FACES];
    let mut n = 0;
    let mut sum = Vec3::ZERO;
    let mut over = false;
    for (f, t) in faces {
        sum += f;
        if n < MAX_FACES {
            fs[n] = (f, t);
            n += 1;
        } else {
            over = true;
        }
    }
    let avg = sum.try_normalize().unwrap_or(Vec3::Y);
    if over || n < 2 {
        return avg;
    }
    // No crease: every face inside the cone of half the angle round the average (so no two of them are further apart than the angle).
    let c2 = lim.half * lim.half;
    let smooth = fs[..n].iter().all(|(f, _)| {
        let d = f.dot(avg);
        d >= 0.0 && d * d >= c2 * f.length_squared()
    });
    if smooth {
        return avg;
    }
    group(p, &fs[..n], lim.full).unwrap_or(avg)
}

/// The average of one group of the faces: the group joined across edges that don't pass the angle, preferring one with a curve in it and then the biggest.
fn group(p: u32, fs: &[(Vec3, [u32; 3])], cos_full: f32) -> Option<Vec3> {
    let n = fs.len();
    let mut set: [u8; MAX_FACES] = std::array::from_fn(|i| i as u8);
    fn root(set: &[u8; MAX_FACES], mut i: usize) -> usize {
        while set[i] as usize != i {
            i = set[i] as usize;
        }
        i
    }
    let unit: [Vec3; MAX_FACES] = std::array::from_fn(|i| if i < n { fs[i].0.try_normalize().unwrap_or(Vec3::Y) } else { Vec3::ZERO });
    for i in 0..n {
        for j in i + 1..n {
            // They share an edge at `p` when they share another point.
            let shared = fs[i].1.iter().any(|&a| a != p && fs[j].1.contains(&a));
            if shared && unit[i].dot(unit[j]) >= cos_full {
                let (a, b) = (root(&set, i), root(&set, j));
                set[a.max(b)] = a.min(b) as u8;
            }
        }
    }
    let mut best: Option<(bool, f32, Vec3)> = None;
    for g in 0..n {
        if root(&set, g) != g {
            continue;
        }
        let members = || (0..n).filter(|&i| root(&set, i) == g);
        let sum: Vec3 = members().map(|i| fs[i].0).sum();
        let avg = sum.try_normalize()?;
        let curved = members().any(|i| unit[i].dot(avg) < 0.9995);
        let area = sum.length();
        let better = match &best {
            None => true,
            Some((c, a, _)) => (curved, area) > (*c, *a),
        };
        if better {
            best = Some((curved, area, avg));
        }
    }
    best.map(|b| b.2)
}

/// What is kept between runs: the smooth angle.
#[derive(Serialize, Deserialize)]
struct Saved {
    #[serde(default = "default_angle")]
    angle: f32,
}

fn default_angle() -> f32 {
    DEFAULT
}

fn file() -> Option<std::path::PathBuf> {
    Some(crate::update::config_dir()?.join("shading.json"))
}

/// Reads the angle kept last time (and `BARRO_SMOOTH=<degrees>`, for the bench and the captures, which wins).
pub fn load() {
    if let Some(s) = file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str::<Saved>(&t).ok()) {
        set_angle(s.angle);
    }
    if let Some(a) = std::env::var("BARRO_SMOOTH").ok().and_then(|v| v.parse().ok()) {
        set_angle(a);
    }
}

pub fn save() {
    if let Some(f) = file() {
        let _ = std::fs::write(f, serde_json::to_string(&Saved { angle: angle() }).unwrap_or_default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lim(a: f32) -> Limits {
        Limits::at(a).unwrap()
    }

    /// The faces round the middle point of a cube's corner, as (cross product, points): three squares, each as two triangles' worth, so 90 degrees apart.
    #[test]
    fn a_cube_corner_keeps_one_face_and_a_flat_point_is_the_average() {
        let faces = [(Vec3::X, [0, 1, 2]), (Vec3::Y, [0, 3, 4]), (Vec3::Z, [0, 5, 6])];
        let n = point_normal(0, faces.iter().copied(), lim(40.0));
        assert!(n == Vec3::X || n == Vec3::Y || n == Vec3::Z, "a corner keeps the normal of one face: {n}");
        let flat = [(Vec3::Z, [0, 1, 2]), (Vec3::Z * 2.0, [0, 2, 3]), (Vec3::Z, [0, 3, 1])];
        assert!((point_normal(0, flat.iter().copied(), lim(40.0)) - Vec3::Z).length() < 1e-6);
    }

    /// A wall of round segments meeting a flat top: the point on the rim keeps the wall's smooth normal, not a blend with the top.
    #[test]
    fn a_rim_point_keeps_the_curved_side_and_not_a_blend_with_the_top() {
        let (l, r) = (Vec3::new(-0.17, 0.0, 0.985).normalize(), Vec3::new(0.17, 0.0, 0.985).normalize());
        // The sides' normals lean 10 degrees either way of +Z (a curve); the top is +Y, 90 degrees from both.
        let faces = [(l, [0, 1, 2]), (r, [0, 2, 3]), (Vec3::Y * 2.0, [0, 4, 5]), (Vec3::Y * 2.0, [0, 5, 6])];
        // Share edges: the sides share point 2, the top's two triangles share 5; the sides and the top share nothing, so they are apart whatever the angle.
        let n = point_normal(0, faces.iter().copied(), lim(40.0));
        assert!(n.dot(Vec3::Z) > 0.99, "the side's normal, not a blend with the top's: {n}");
    }

    #[test]
    fn off_leaves_every_point_the_plain_average() {
        assert!(Limits::at(40.0).is_some());
        assert!(Limits::at(OFF).is_none());
        assert!(Limits::at(DEFAULT).is_none(), "auto-smooth starts off");
    }
}
