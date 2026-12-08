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
//!   the two disagree by more than the angle allows, fading in from [`FADE_FROM`] of the angle to [`FADE_TO`] of it so there is no seam. Triangles that
//!   sit on the point's own group change nothing. The fade has to start early: a point on an edge has one side's normal, so a triangle of the other side
//!   that touches it has a point normal 90 degrees off its face, interpolated across the triangle, and wherever that is between the fade's start and
//!   the angle the pixel is shaded off the flat face, a ridge as high as the fade's start (12.5 degrees when it began at a quarter of the angle: a
//!   faint zigzag outline a triangle in from each edge of a remeshed cube). One normal per point can't be right for both sides, so the ridge is kept
//!   too low to show instead.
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

/// Where the pixels start giving the point's normal up for the face's own and where they have finished, as fractions of the smooth angle. These are the
/// numbers in `autosmooth` (`clay.wgsl`) and the ray tracer's twin (`trace.wgsl`); a test checks the shaders say the same.
pub const FADE_FROM: f32 = 0.08;
pub const FADE_TO: f32 = 0.2;

/// How small a face's area is, against the biggest round the point, for it to be too small to say which way a group leans.
const SLIVER: f32 = 1e-3;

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
    // A face with next to no area (a sliver where a remesh's surface passes through a lattice corner: 1e-7 of its neighbours') points anywhere, so it
    // doesn't count towards a group being curved: two of them were a "curved" group that beat the whole flat face beside them.
    let biggest = fs[..n].iter().map(|f| f.0.length_squared()).fold(0.0, f32::max);
    let real = |i: usize| fs[i].0.length_squared() >= biggest * SLIVER * SLIVER;
    let mut best: Option<(bool, f32, Vec3)> = None;
    for g in 0..n {
        if root(&set, g) != g {
            continue;
        }
        let members = || (0..n).filter(|&i| root(&set, i) == g);
        let sum: Vec3 = members().map(|i| fs[i].0).sum();
        let avg = sum.try_normalize()?;
        let curved = members().any(|i| real(i) && unit[i].dot(avg) < 0.9995);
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

/// What `autosmooth` does for a pixel: how much of the interpolated normal `n` stays (1) against the face's `nf` (0), for the angle `t` in radians.
#[cfg(test)]
pub fn smooth_share(n: Vec3, nf: Vec3, t: f32) -> f32 {
    let nf = if nf.dot(n) < 0.0 { -nf } else { nf };
    let (lo, hi) = ((FADE_TO * t).cos(), (FADE_FROM * t).cos());
    let k = ((n.normalize().dot(nf) - lo) / (hi - lo)).clamp(0.0, 1.0);
    k * k * (3.0 - 2.0 * k)
}

/// How far (degrees) off the flat face `f` the shader leaves its worst pixel in a triangle with these point normals, sampled `steps` times along each side.
#[cfg(test)]
pub fn worst_off_flat(f: Vec3, normals: [Vec3; 3], t: f32, steps: usize) -> f32 {
    let mut worst = 0f32;
    for i in 0..=steps {
        for j in 0..=steps - i {
            let (u, v) = (i as f32 / steps as f32, j as f32 / steps as f32);
            let mut n = (normals[0] * (1.0 - u - v) + normals[1] * u + normals[2] * v).normalize_or_zero();
            if n.dot(f) < 0.0 {
                n = -n;
            }
            let k = smooth_share(n, f, t);
            let shaded = (f * (1.0 - k) + n * k).normalize_or_zero();
            worst = worst.max(shaded.dot(f).clamp(-1.0, 1.0).acos().to_degrees());
        }
    }
    worst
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

    /// Faces with next to no area point anywhere. Two of them (a millionth of their neighbours', as a sharp remesh leaves where its surface runs through a
    /// lattice corner) with opposite leans were a "curved" group of their own, which beat the flat face beside them and gave the point the sliver's normal.
    #[test]
    fn slivers_do_not_decide_which_side_a_point_keeps() {
        let faces = [
            (Vec3::Z, [0, 1, 2]),
            (Vec3::Z, [0, 2, 3]),
            (Vec3::new(-8.0e-10, 1.27e-8, -1.15e-9), [0, 7, 8]),
            (Vec3::new(8.0e-10, 1.09e-8, 1.15e-9), [0, 8, 9]),
        ];
        let n = point_normal(0, faces.iter().copied(), lim(40.0));
        assert!(n.dot(Vec3::Z) > 0.9999, "the flat face's normal, not the slivers': {n}");
        // A small real face (a tenth of the length) still counts: a rim's curved side keeps its curve against a flat top.
        let (l, r) = (Vec3::new(-0.17, 0.0, 0.985).normalize() * 0.1, Vec3::new(0.17, 0.0, 0.985).normalize() * 0.1);
        let faces = [(l, [0, 1, 2]), (r, [0, 2, 3]), (Vec3::Y, [0, 4, 5]), (Vec3::Y, [0, 5, 6])];
        let n = point_normal(0, faces.iter().copied(), lim(40.0));
        assert!(n.dot(Vec3::Z) > 0.99, "the small curved side against the big flat top: {n}");
    }

    /// A round post with flat ends, 24 sides (15 degrees apart): the points of each rim keep the wall's normal, level with the ends, and an end's middle
    /// its own, so the wall stays smooth and the ends flat. (A printed digit's walls, in small.)
    #[test]
    fn a_post_keeps_a_smooth_wall_and_flat_ends() {
        use crate::mesh::SculptMesh;
        let sides = 24u32;
        let ring = |i: u32, y: f32| {
            let a = i as f32 / sides as f32 * std::f32::consts::TAU;
            Vec3::new(a.cos(), y, a.sin())
        };
        let mut pos: Vec<Vec3> = (0..sides).map(|i| ring(i, 0.0)).chain((0..sides).map(|i| ring(i, 1.0))).collect();
        pos.extend([Vec3::ZERO, Vec3::Y]);
        let (bottom, top) = (2 * sides, 2 * sides + 1);
        let mut tris = Vec::new();
        for i in 0..sides {
            let j = (i + 1) % sides;
            // Wound so the faces look out: the wall, then the top and the bottom as fans.
            tris.push([i, sides + i, sides + j]);
            tris.push([i, sides + j, j]);
            tris.push([top, sides + j, sides + i]);
            tris.push([bottom, i, j]);
        }
        let m = SculptMesh::new(pos, tris);
        let lim = Limits::at(40.0);
        for i in 0..sides {
            let out = Vec3::new(m.pos[i as usize].x, 0.0, m.pos[i as usize].z);
            for v in [i, sides + i] {
                let n = m.shading_normal(v as usize, lim);
                assert!(n.y.abs() < 1e-3 && n.dot(out) > 0.99, "a rim point {v} (at {out}) keeps the wall's normal: {n}");
            }
        }
        assert!((m.shading_normal(top as usize, lim) - Vec3::Y).length() < 1e-4);
        assert!((m.shading_normal(bottom as usize, lim) + Vec3::Y).length() < 1e-4);
    }

    /// Where a surface is smooth auto-smooth changes nothing: every point of a sphere and of a bumpy one keeps the plain average, and the shader's fade
    /// leaves a pixel's normal within half a degree of the interpolated one on a fine sphere (the fade starts at `FADE_FROM` of the angle, low, to keep the ridge on a
    /// crease down, so a surface coarse enough that its triangles lean off their points by that much would begin to facet).
    #[test]
    fn a_sphere_and_a_bumpy_surface_keep_their_smooth_normals() {
        use crate::mesh::SculptMesh;
        let t = 40f32.to_radians();
        let lim = Limits::at(40.0);
        let mut bumpy = SculptMesh::icosphere(5, 1.0);
        for p in bumpy.pos.iter_mut() {
            *p *= 1.0 + 0.05 * (7.0 * p.x).sin() * (5.0 * p.y + 1.0).sin() + 0.03 * (11.0 * p.z).cos();
        }
        let all: Vec<u32> = (0..bumpy.pos.len() as u32).collect();
        bumpy.refresh_normals(&all);
        for (name, m) in [("ico3", SculptMesh::icosphere(3, 1.0)), ("ico4", SculptMesh::icosphere(4, 1.0)), ("ico5", SculptMesh::icosphere(5, 1.0)), ("bumpy", bumpy)] {
            let moved = (0..m.pos.len()).filter(|&v| (m.shading_normal(v, lim) - m.nrm[v]).length() > 1e-5).count();
            assert_eq!(moved, 0, "{name}: {moved} points left the plain average");
            let mut worst = 0f32;
            for tri in m.tris.iter() {
                let [a, b, c] = tri.map(|i| m.pos[i as usize]);
                let f = (b - a).cross(c - a).normalize();
                let ns = tri.map(|i| m.nrm[i as usize]);
                for i in 0..=8 {
                    for j in 0..=8 - i {
                        let (u, v) = (i as f32 / 8.0, j as f32 / 8.0);
                        let n = (ns[0] * (1.0 - u - v) + ns[1] * u + ns[2] * v).normalize();
                        let k = smooth_share(n, f, t);
                        let shaded = (f * (1.0 - k) + n * k).normalize();
                        worst = worst.max(shaded.dot(n).clamp(-1.0, 1.0).acos().to_degrees());
                    }
                }
            }
            println!("{name}: shader moves a pixel at most {worst:.2} degrees");
            // The coarsest and the bumpy one lean their triangles off their points by two to three degrees, so the fade takes that much off a pixel there.
            let limit = match name {
                "ico3" => 2.5,
                "bumpy" => 3.5,
                _ => 0.5,
            };
            assert!(worst < limit, "{name}: the fade moved a pixel {worst} degrees off the smooth normal");
        }
    }

    /// The fade is written in each shader as numbers, not read from here.
    #[test]
    fn the_shaders_fade_where_the_constants_say() {
        let clay = include_str!("shaders/clay.wgsl");
        let trace = include_str!("shaders/trace.wgsl");
        assert!(clay.contains(&format!("cos({} * t), cos({} * t)", FADE_TO, FADE_FROM)), "clay.wgsl's fade");
        assert!(trace.contains(&format!("cos({} * P.crease.x), cos({} * P.crease.x)", FADE_TO, FADE_FROM)), "trace.wgsl's fade");
    }

    #[test]
    fn off_leaves_every_point_the_plain_average() {
        assert!(Limits::at(40.0).is_some());
        assert!(Limits::at(OFF).is_none());
        assert!(Limits::at(DEFAULT).is_none(), "auto-smooth starts off");
    }
}
