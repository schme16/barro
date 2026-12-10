//! Fitting lids to an eye: the clay of one object that is inside another (the eye), or closer to its surface than a clearance, is pushed out
//! along the shortest way to the clearance from the eye's surface, so the lids wrap the ball instead of the ball poking through them.
//!
//! Each point is asked how far it is from the eye's surface, `d` (negative inside), and where that surface's nearest point is. A point is then
//! asked to stand at `lifted(d)` from the surface instead: the clearance `c` for every point nearer than `c - reach`, its own place for every
//! point further than `c + reach`, and a smooth join between (a parabola that meets the first flat and the second along its own slope), so
//! the clay that is moved runs into the clay that isn't without a step or a dent ring. A point moves along the line from the surface's nearest point
//! through it (for a ball, straight out from its centre), so a patch of lid that was inside the ball is laid on the ball's skin in the same
//! order its points had, and its triangles don't fold. Masked clay stays put, and half-masked clay goes half the way.
//!
//! The work here is on points and numbers only (the window's side, `app/lids.rs`, copies the points near the eye, runs this on a worker, and lays
//! the moves on the model as one undo step), so it is all tested without a window.

use glam::{Affine3A, Vec3};
use rayon::prelude::*;

use crate::bvh::Bvh;

/// How far the nearest way out of an eye's mesh may turn from straight out from its middle before the lids go straight out instead (the cosine of the angle).
const LOOKS_OUT: f32 = 0.8;

/// What the lids are fitted to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    /// How far from the eye's surface the lids stand, in the lid object's own units.
    pub clearance: f32,
    /// How far past the clearance the lids are drawn out to meet the clay that stays, in the same units.
    pub reach: f32,
}

/// The eye's surface, in the lid object's own space.
pub enum Surface<'a> {
    /// A plain ball: the exact distance, no triangles to search. The window asks the eye's mesh (which is the ball and whatever was sculpted on it);
    /// this is the exact answer the tests hold the mesh's to.
    #[allow(dead_code)]
    Ball { centre: Vec3, radius: f32 },
    /// Any closed mesh (a sculpted eye, the cornea): the nearest point of its triangles, and the side of that triangle the point is on.
    /// `centre` is the middle of the eye's box and `core` half its shortest side (see `LOOKS_OUT`).
    Mesh { bvh: Bvh<'a>, pos: &'a [Vec3], tris: &'a [[u32; 3]], diagonal: f32, centre: Vec3, core: f32 },
}

impl<'a> Surface<'a> {
    /// The eye as a mesh, its points already in the lid object's space (`into_frame`).
    pub fn of_mesh(pos: &'a [Vec3], tris: &'a [[u32; 3]]) -> Surface<'a> {
        let bvh = Bvh::build(pos, tris);
        let (lo, hi) = bvh.bounds();
        Surface::Mesh { bvh, pos, tris, diagonal: (hi - lo).length(), centre: (lo + hi) * 0.5, core: (hi - lo).min_element() * 0.5 }
    }

    /// The box round the eye, in the lid object's space.
    pub fn bounds(&self) -> (Vec3, Vec3) {
        match self {
            Surface::Ball { centre, radius } => (*centre - Vec3::splat(*radius), *centre + Vec3::splat(*radius)),
            Surface::Mesh { bvh, .. } => bvh.bounds(),
        }
    }

    /// How far `p` is from the surface (negative inside) and the direction that is out of the eye there, or nothing where there is no telling
    /// (the very centre of a ball) or no surface (an empty mesh). `limit` is how far outside the answer is wanted: further than that is nothing.
    pub fn locate(&self, p: Vec3, limit: f32) -> Option<(f32, Vec3)> {
        match self {
            Surface::Ball { centre, radius } => {
                let off = p - *centre;
                let len = off.length();
                (len > 1e-9 * radius.max(1e-9) && len - radius <= limit).then(|| (len - radius, off / len))
            }
            Surface::Mesh { bvh, pos, tris, diagonal, centre, core } => {
                let near = bvh.nearest(p, *diagonal + limit, |_| false)?;
                let t = tris[near.tri as usize];
                let [a, b, c] = t.map(|v| pos[v as usize]);
                let normal = (b - a).cross(c - a).normalize_or_zero();
                let off = p - near.point;
                let dist = near.dist2.sqrt();
                if dist <= 1e-9 * diagonal.max(1e-9) {
                    return (normal != Vec3::ZERO && 0.0 <= limit).then_some((0.0, normal));
                }
                let inside = off.dot(normal) < 0.0;
                let (d, out) = if inside { (-dist, -off / dist) } else { (dist, off / dist) };
                if inside {
                    // The nearest surface from inside is the way out only where the eye is a ball. The iris's dish is nearer the middle than the ball is, so clay
                    // that the ball passes through near its axis found the dish nearest and was lifted out through the pupil, to stand over the iris. A point whose
                    // nearest way out turns more than about 37 degrees from straight out from the middle goes straight out from it instead, to where that line
                    // leaves the eye; one near the middle, where straight out is no telling, is left where it is, inside the eye and hidden by it.
                    let radial = p - *centre;
                    let len = radial.length();
                    if len < core * 0.25 {
                        return None;
                    }
                    let up = radial / len;
                    if out.dot(up) < LOOKS_OUT {
                        let hit = bvh.ray(p, up, *diagonal, |_| false)?;
                        return Some((-hit.t, up));
                    }
                }
                (d <= limit).then_some((d, out))
            }
        }
    }
}

/// Where a point `d` from the surface is asked to stand: the clearance if it is nearer than `reach` short of it, its own place if it is further than
/// `reach` past it, and a parabola between, level where it meets the first and as steep as the second where it meets that.
pub fn lifted(d: f32, params: &Params) -> f32 {
    let (c, w) = (params.clearance, params.reach.max(0.0));
    let t = d - c;
    if t >= w {
        d
    } else if w <= 1e-12 || t <= -w {
        c.max(d)
    } else {
        c + (t + w) * (t + w) / (4.0 * w)
    }
}

/// The points among `points` (each one's number, where it is and how free of mask and hiding it is: 1 free, 0 held) that the lids move, and where
/// each goes. Sorted by point number.
pub fn fit(points: &[(u32, Vec3, f32)], eye: &Surface, params: &Params) -> Vec<(u32, Vec3)> {
    let reach_out = params.clearance.max(0.0) + params.reach.max(0.0);
    let (lo, hi) = eye.bounds();
    let (lo, hi) = (lo - Vec3::splat(reach_out), hi + Vec3::splat(reach_out));
    let mut moves: Vec<(u32, Vec3)> = points
        .par_iter()
        .filter_map(|&(v, p, keep)| {
            if p.cmplt(lo).any() || p.cmpgt(hi).any() {
                return None;
            }
            if keep <= 0.0 {
                return None;
            }
            let (d, out) = eye.locate(p, reach_out)?;
            let to = p + out * ((lifted(d, params) - d) * keep);
            (to != p && to.is_finite()).then_some((v, to))
        })
        .collect();
    moves.sort_unstable_by_key(|m| m.0);
    moves
}

/// One lid's edge: how far down the eyeball (up, for the lower lid) it comes, and the thickness of its rounded rim, each as a share of the eye's radius.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lid {
    /// How far from the eyeball's top (or bottom) the edge comes, as a share of the eye's radius, 0 to 1 (1 is as far as the eyeball's middle).
    pub cover: f32,
    /// How thick the lid and its rolled rim are, as a share of the eye's radius.
    pub rim: f32,
}

/// Lids that are skin over the eyeball: an upper and a lower, in the eye's frame (its up, and the way it looks, which `on_the_face` turns to the face's normal), their edges turned by `tilt` about it.
///
/// Fitting these does not push clay out along the shortest way (which can only lay it on the ball's widest ring, as a ledge); it wraps the clay of the face round the eye.
/// Look along the way the eye looks, with the face as a flat sheet round the eye. Each radial line of that sheet (at azimuth `phi` about the eye's axis) is laid along
/// one profile in the plane through the axis and that line, with no stretch along it: first a concave fillet of radius `reach` that rises from the face and meets
/// the skin's sphere (the ball, the clearance and the lid's thickness out) smoothly, then that sphere from its rim in towards the front, then the lid's edge, a half round of
/// the skin's thickness (the skin bends over its top, round its tip, and back under itself), and then the clay past the edge is the lid's underside, on the ball at the clearance
/// going back under the lid, and then down into the ball. Clay from the middle of the sheet, which the ball would hide, is left where it is. The edge is an almond in azimuth, deepest in the middle of each lid and meeting the other lid's at the eye's two corners, where the profile is just
/// the fillet and its rolled edge, so a lid that comes to nothing at the corners still rolls into the cheek with no step.
#[derive(Clone, Copy, Debug)]
pub struct Skin {
    pub centre: Vec3,
    pub up: Vec3,
    pub forward: Vec3,
    /// The eye's radius, in the lid object's units.
    pub radius: f32,
    pub upper: Option<Lid>,
    pub lower: Option<Lid>,
    /// How far the lids' edges are turned about the way the eye looks (counter-clockwise seen from in front, so the eye's +X corner goes up), in radians.
    pub tilt: f32,
    /// How far apart the clay's points are where the lids go, in the lid object's units, or 0 where that is not known. A lid's rolled edge is laid over at least a few of them (a
    /// roll narrower than the points are apart would be one step, which shades unevenly point by point).
    pub spacing: f32,
}

/// The shape of the profile at one azimuth, in the plane through the eye's axis: the skin's sphere `rf`, the fillet of radius `lf` that meets it, where the fillet
/// touches the face (`rho_c` out from the axis), its length `s_f`, and the angle from the axis at which it meets the sphere.
struct Profile {
    rf: f32,
    lf: f32,
    rho_c: f32,
    s_f: f32,
    psi_t: f32,
}

/// How the sheet is laid along the profile at one azimuth (see `Skin::lay`).
struct Lay {
    p: Profile,
    rim: f32,
    /// How far along the sheet one turn of the edge's round goes (about the round's mean radius, so equal steps along the sheet are about equal steps along the round).
    turn: f32,
    tuck: f32,
    end: f32,
    k: f32,
}

/// How many of the clay's points a lid's rolled edge is drawn out along the sheet, at the least (the half round of its thickness is stretched along the sheet to this).
const ROLL_POINTS: f32 = 2.0;

/// How many of the clay's points apart the skin's top and its underside are, at the least: a lid thinner than the points are apart could not be rounded at its edge.
const THICK_POINTS: f32 = 1.2;

/// The rim of a lid with no thickness given: a flat skin would leave no lip to see, and 8% of the eye's radius reads as a lid's thickness on a cartoon eye.
pub const RIM: f32 = 0.08;

/// How far in front of the eye's middle (in eye radii) the clay of the face may lie and still be wrapped: clay further forward is something else (a muzzle).
const FRONT_LIMIT: f32 = 0.5;

const HALF_PI: f32 = std::f32::consts::FRAC_PI_2;

fn wrap(a: f32) -> f32 {
    (a + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}

impl Skin {
    /// The eye in the lid object's space: its centre, its up and the way it looks (they need not be unit or square, they are made so), its radius, and the lids.
    pub fn new(centre: Vec3, up: Vec3, forward: Vec3, radius: f32, upper: Option<Lid>, lower: Option<Lid>, tilt: f32) -> Skin {
        let forward = forward.normalize_or_zero();
        let up = (up - forward * up.dot(forward)).normalize_or_zero();
        Skin { centre, up, forward, radius, upper, lower, tilt, spacing: 0.0 }
    }

    /// The thickness of the skin at azimuth `phi`: each lid's own, run into the other's across the eye's corners.
    fn rim_at(&self, phi: f32) -> f32 {
        match (self.upper, self.lower) {
            (Some(u), Some(l)) => (l.rim + (u.rim - l.rim) * (0.5 + 0.5 * (phi - self.tilt).sin())) * self.radius,
            (Some(l), None) | (None, Some(l)) => l.rim * self.radius,
            (None, None) => 0.0,
        }
        .max(THICK_POINTS * self.spacing)
    }

    fn profile(&self, params: &Params, rim: f32) -> Profile {
        let rf = self.radius + params.clearance.max(0.0) + rim;
        let lf = params.reach.max(0.02 * self.radius);
        let rho_c = (rf * rf + 2.0 * rf * lf).sqrt();
        let theta_c = lf.atan2(rho_c);
        Profile { rf, lf, rho_c, s_f: lf * (HALF_PI - theta_c), psi_t: HALF_PI - theta_c }
    }

    /// The same lids with their axis turned to the face's normal at the eye, where the clay `points` round the eye lie in a sheet that is not square to the way the eye looks
    /// (an eye on the side of a round head looks straight ahead but the skin round it faces out): the sheet is wrapped about its own normal, so the fillet is level all round.
    /// The normal is the sheet's thinnest direction (the clay within 1.6 radii of the eye's middle, by inverse iteration on its covariance, from the way the eye looks), and
    /// the eye's own look is kept when there is too little clay to tell or the sheet is more than 60 degrees from it.
    pub fn on_the_face(&self, points: &[(u32, Vec3, f32)]) -> Skin {
        let near: Vec<Vec3> = points.iter().map(|p| p.1).filter(|p| (*p - self.centre).length() < 1.6 * self.radius).collect();
        if near.len() < 30 {
            return *self;
        }
        let mean = near.iter().fold(Vec3::ZERO, |a, p| a + *p) / near.len() as f32;
        let (mut xx, mut xy, mut xz, mut yy, mut yz, mut zz) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
        for p in &near {
            let d = (*p - mean).as_dvec3();
            (xx, xy, xz, yy, yz, zz) = (xx + d.x * d.x, xy + d.x * d.y, xz + d.x * d.z, yy + d.y * d.y, yz + d.y * d.z, zz + d.z * d.z);
        }
        let n = near.len() as f64;
        let ridge = (xx + yy + zz) / n * 1e-6 + 1e-30;
        let cov = glam::DMat3::from_cols(glam::DVec3::new(xx / n + ridge, xy / n, xz / n), glam::DVec3::new(xy / n, yy / n + ridge, yz / n), glam::DVec3::new(xz / n, yz / n, zz / n + ridge));
        let inverse = cov.inverse();
        let mut v = self.forward.as_dvec3();
        for _ in 0..40 {
            let w = inverse * v;
            if !w.is_finite() || w.length() < 1e-300 {
                return *self;
            }
            v = w.normalize();
        }
        let mut normal = v.as_vec3();
        if normal.dot(self.forward) < 0.0 {
            normal = -normal;
        }
        if normal.dot(self.forward) < 0.5 {
            return *self;
        }
        Skin { spacing: self.spacing, ..Skin::new(self.centre, self.up, normal, self.radius, self.upper, self.lower, self.tilt) }
    }

    /// Where the clay at `p` (in the lid object's space) goes, in the same space, or nothing where it stays. For a skin that is already turned to the face (`on_the_face`).
    pub fn place(&self, p: Vec3, params: &Params) -> Option<Vec3> {
        let side = self.up.cross(self.forward);
        let rel = p - self.centre;
        let to = self.target(rel.dot(side), rel.dot(self.up), rel.dot(self.forward), params)?;
        Some(self.centre + side * to.x + self.up * to.y + self.forward * to.z)
    }

    /// Whether the clay at `p` (as for `place`) is past the skin's edge, where the sheet turns back under it.
    fn past_the_edge(&self, p: Vec3, params: &Params) -> bool {
        let rel = p - self.centre;
        let (x, y) = (rel.dot(self.up.cross(self.forward)), rel.dot(self.up));
        let phi = y.atan2(x);
        let l = self.lay(phi, params);
        (l.p.rho_c - x.hypot(y)) / l.k > l.end
    }

    /// The same lids turned to the face (`on_the_face`) and told how far apart the mesh's points are about the eye (the mean length of the edges from the points within the lids' reach), which
    /// the lids' rolled edge is laid to (`spacing`). `nbrs[i]` are the numbers of the points joined to `points[i]`.
    pub fn on_the_mesh(&self, points: &[(u32, Vec3, f32)], nbrs: &[Vec<u32>], params: &Params) -> Skin {
        let face = self.on_the_face(points);
        let (mut sum, mut count) = (0.0f64, 0u32);
        let at: std::collections::HashMap<u32, usize> = points.iter().enumerate().map(|(i, p)| (p.0, i)).collect();
        let span = face.extent(params);
        for (i, p) in points.iter().enumerate() {
            if (p.1 - face.centre).length() < span {
                for j in nbrs.get(i).into_iter().flatten().filter_map(|v| at.get(v)) {
                    sum += (points[*j].1 - p.1).length() as f64;
                    count += 1;
                }
            }
        }
        Skin { spacing: if count > 0 { (sum / count as f64) as f32 } else { 0.0 }, ..face }
    }

    /// How far out from the eye's axis the skin's clay can come from: where the widest fillet meets the face.
    pub fn extent(&self, params: &Params) -> f32 {
        let rim = self.upper.iter().chain(self.lower.iter()).map(|l| l.rim).fold(0.0, f32::max) * self.radius;
        self.profile(params, rim).rho_c
    }

    /// How much of the profile past the fillet one lid lays over the ball at azimuth `phi`: its almond, deepest in the middle of the lid (at azimuth `mid`).
    fn lid_arc(&self, lid: &Lid, mid: f32, phi: f32, p: &Profile, params: &Params) -> f32 {
        let u = wrap(phi - mid - self.tilt) / HALF_PI;
        if u.abs() >= 1.0 || lid.cover <= 0.0 {
            return 0.0;
        }
        let lip_radius = self.radius + params.clearance.max(0.0);
        let edge = (self.radius * (1.0 - lid.cover.min(1.0)) / lip_radius).clamp(0.0, 1.0).asin();
        p.rf * (p.psi_t - edge).max(0.0) * (1.0 - u * u).powf(1.25)
    }

    /// How the sheet is laid along the profile at azimuth `phi`: the profile, the thickness there, where the skin's edge is (`end`, along the profile from the fillet's foot), how far it
    /// is dropped into the ball past it (`tuck` is how much more of the sheet is let go with it) and the stretch of the sheet along the profile (`k`, so the sheet's distance from the fillet's foot is `s * k`).
    fn lay(&self, phi: f32, params: &Params) -> Lay {
        let r = self.radius;
        let rim = self.rim_at(phi);
        let p = self.profile(params, rim);
        let arc = self.upper.map_or(0.0, |l| self.lid_arc(&l, HALF_PI, phi, &p, params)) + self.lower.map_or(0.0, |l| self.lid_arc(&l, -HALF_PI, phi, &p, params));
        let end = p.s_f + arc;
        let tuck = rim.max(params.clearance).max(0.02 * r);
        // The profile is longer than the sheet between the fillet's foot and half a radius from the axis, where clay gets scarce (a lid that comes down far would have to be made
        // from the few points near the middle, spread thin and torn), so it is laid along that stretch with a radial stretch of `1 / k`, and the clay nearer the axis is left alone.
        let k = ((p.rho_c - 0.5 * r) / (end + 4.0 * tuck)).clamp(0.25, 1.0);
        let (b_axis, a_axis) = (0.5 * rim, (0.5 * rim).max(ROLL_POINTS * self.spacing));
        let turn = (0.5 * (a_axis * a_axis + b_axis * b_axis)).sqrt();
        Lay { p, rim, turn, tuck, end, k }
    }

    /// How far out from the eye's axis, in the sheet, the clay stops being skin on show at azimuth `phi` and turns back under it: clay nearer the axis than that is past the edge.
    fn cut_at(&self, phi: f32, params: &Params) -> f32 {
        let l = self.lay(phi, params);
        l.p.rho_c - l.k * l.end
    }

    /// How far out from the eye's axis, in the sheet, a line lies that is `at` turns of the edge's round past the lid's tip, along the sheet (negative: short of it).
    fn pin_at(&self, phi: f32, params: &Params, at: f32) -> f32 {
        let l = self.lay(phi, params);
        l.p.rho_c - l.k * (l.end + at * l.turn)
    }

    /// Where the clay of the face at `(x, y, z)` in the eye's frame (x across, y up, z the way it looks) goes, in that frame, or nothing where it stays.
    pub fn target(&self, x: f32, y: f32, z: f32, params: &Params) -> Option<Vec3> {
        let r = self.radius;
        let rho = x.hypot(y);
        if rho < 1e-6 * r.max(1e-9) || z > FRONT_LIMIT * r {
            return None;
        }
        let phi = y.atan2(x);
        let Lay { p, rim, turn: _, tuck, end, k } = self.lay(phi, params);
        if z < -p.rho_c {
            return None;
        }
        let s = (p.rho_c - rho) / k;
        if s <= 0.0 || s > end + 4.0 * tuck {
            return None;
        }
        // The profile at arclength `s` from where the fillet leaves the face: out from the axis, forward of the eye's middle, and the way out of the skin there.
        let skin_at = |s: f32| -> ((f32, f32), (f32, f32)) {
            if s <= p.s_f {
                let a = -HALF_PI - s / p.lf;
                ((p.rho_c + p.lf * a.cos(), p.lf + p.lf * a.sin()), (-a.cos(), -a.sin()))
            } else {
                let psi = p.psi_t - (s - p.s_f) / p.rf;
                ((p.rf * psi.sin(), p.rf * psi.cos()), (psi.sin(), psi.cos()))
            }
        };
        // The lid's edge is a half round of the skin's thickness, drawn out along the sheet to a few points' spacing if that is more (so its rolled lip is rounded from the top of the skin, which
        // bends over gently, round the tip, which is at `end`, and back to the underside, which lies on the ball at the clearance). The clay past the edge goes on along the underside, back under
        // the lid, for two thicknesses, then drops straight into the ball to where the clay that is left alone begins (past `4 tuck`). So the lid is closed, and what is seen of it from a low
        // angle through the gap under the lip is the underside, which is clean.
        let (b_axis, a_axis) = (0.5 * rim, (0.5 * rim).max(ROLL_POINTS * self.spacing));
        // How far along the sheet one turn of the round's angle goes (about the round's mean radius, so equal steps along the sheet are about equal steps along the round).
        let turn = (0.5 * (a_axis * a_axis + b_axis * b_axis)).sqrt();
        let start = end - HALF_PI * turn;
        let (rho_img, mut z_img);
        if s <= start || b_axis <= 1e-6 * r {
            let (at, _) = skin_at(s);
            (rho_img, z_img) = at;
        } else {
            let (at, out) = skin_at(start);
            let tangent = (-out.1, out.0);
            let along = s - start;
            let (forward, inward) = if along <= std::f32::consts::PI * turn {
                let theta = along / turn;
                (a_axis * theta.sin(), b_axis * (1.0 - theta.cos()))
            } else {
                (-(along - std::f32::consts::PI * turn), rim)
            };
            // Past the underside's two thicknesses, down into the ball.
            let past = (along - std::f32::consts::PI * turn - 2.0 * rim).max(0.0);
            let down = 3.0 * params.clearance.max(0.5 * tuck) * (past / (2.0 * rim)).min(1.0) + past;
            if along > std::f32::consts::PI * turn && start >= p.s_f {
                // The underside follows the ball, at the clearance (and then down).
                let rest = r + params.clearance.max(0.0);
                let psi = (p.psi_t - (start - p.s_f) / p.rf + (along - std::f32::consts::PI * turn) / rest).min(std::f32::consts::PI - 0.05);
                let radius = rest - down;
                (rho_img, z_img) = (radius * psi.sin(), radius * psi.cos());
            } else {
                let inward = inward + down;
                (rho_img, z_img) = (at.0 + tangent.0 * forward - out.0 * inward, at.1 + tangent.1 * forward - out.1 * inward);
            }
        }
        // The face is not level with the eye's middle (it falls away behind it): its height is carried along the fillet and let go of by the time it meets the ball.
        if s < p.s_f {
            let k = 1.0 - s / p.s_f;
            z_img += z * k * k;
        }
        Some(Vec3::new(rho_img * phi.cos(), rho_img * phi.sin(), z_img))
    }
}

/// The points among `points` (as for `fit`) that skin lids over an eye move, and where each goes. Sorted by point number. Masked clay stays put and half-masked clay goes half way.
pub fn fit_skin(points: &[(u32, Vec3, f32)], skin: &Skin, params: &Params) -> Vec<(u32, Vec3)> {
    wrap_points(points, &skin.on_the_face(points), params)
}

/// `fit_skin` for a skin already turned to the face.
fn wrap_points(points: &[(u32, Vec3, f32)], skin: &Skin, params: &Params) -> Vec<(u32, Vec3)> {
    let reach = (skin.extent(params) + skin.radius) * 1.5;
    let mut moves: Vec<(u32, Vec3)> = points
        .par_iter()
        .filter_map(|&(v, p, keep)| {
            if keep <= 0.0 || (p - skin.centre).length() > reach {
                return None;
            }
            let to = skin.place(p, params)?;
            let to = p + (to - p) * keep;
            (to != p && to.is_finite()).then_some((v, to))
        })
        .collect();
    moves.sort_unstable_by_key(|m| m.0);
    moves
}

/// Taubin steps over the band: this many pairs of a shrinking step and a growing one.
const RELAX_PAIRS: usize = 10;
/// The shrinking and the growing step of one Taubin pair (the growing one a little larger, so low frequencies come back and the band does not shrink).
const LAMBDA: f32 = 0.5;
const MU: f32 = -0.53;
/// Steps of evening out how far the points are from the lid's edge, either side of it.
const EVEN_STEPS: usize = 150;
/// How many rows back from the lip are smoothed after the wrap, and in how many Taubin pairs (the lip itself is smoothed along itself).
const LIP_ROWS: u32 = 4;
const LIP_PAIRS: usize = 10;
/// Where the lip and the first clay past the edge are held, in turns of the edge's round along the sheet from the lid's tip (see `Skin::pin_at`): the lip just short of the tip and the clay
/// past the edge a little beyond it, so the tip between them is a thin face. (Held either side of the tip rather than on it, the lip is not a knife edge whose shading is the skin's or the
/// underside's by whichever has more area round each point; held a quarter turn either side, so the tip is a wide face, it makes a frill along the lip.)
const LIP_AT: f32 = -0.02;
const UNDER_AT: f32 = 0.15;

/// `fit_skin` on a mesh, with the mesh's own joins to lay it cleanly. The wrap puts each point on the skin by where it fell in the flat sheet of the face, and the skin is smooth, so
/// what comes out ragged is only that: where the points fell (an edge that is one row of points on the line the sheet drops past is torn and notched by where the points fall either side of
/// it, and a lip thinner than the points are apart is a single step of triangles that shade unevenly). So the points are first spread evenly over the sheet with the lip held to the edge,
/// then wrapped, and the edge's two rows are found by who is joined to whom, not by where the wrap put them, so the edge is one clean curve of points.
///
/// `nbrs[i]` are the numbers of the points joined to `points[i]` by an edge (those not in `points` are left out). The mesh's spacing is measured (`Skin::on_the_mesh`) and the lids' thickness
/// and rolled edge are laid to it.
/// 1. Where the wrap would move a point (the band), the lip (skin with a neighbour past the edge) and the first clay past the edge are held to lines just either side of the lid's tip, and
///    the points' places in the sheet are smoothed with a Taubin step and its growing partner a few times, feathered to nothing over the first two points in from where the band ends,
///    so the points lie evenly and there are no slivers for the wrap to stretch. Masked clay and the clay further past the edge are left as they are. Then each point's distance from the
///    edge is evened out between the two rows (towards the mean of its neighbours', many times), so the rows behind the lip lie evenly spaced from it.
/// 2. Those places are wrapped.
/// 3. The lip is smoothed along itself and the few rows behind it a little (Taubin again), feathered out, the clay past the edge held.
pub fn fit_skin_relaxed(points: &[(u32, Vec3, f32)], nbrs: &[Vec<u32>], skin: &Skin, params: &Params) -> Vec<(u32, Vec3)> {
    if nbrs.len() != points.len() {
        return fit_skin(points, skin, params);
    }
    let skin = &skin.on_the_mesh(points, nbrs, params);
    let at: std::collections::HashMap<u32, usize> = points.iter().enumerate().map(|(i, p)| (p.0, i)).collect();
    let mut moves = wrap_points(points, skin, params);
    if moves.is_empty() {
        return moves;
    }
    let mut cur: Vec<Vec3> = points.iter().map(|p| p.1).collect();
    let mut moved = vec![false; points.len()];
    for &(v, to) in &moves {
        if let Some(&i) = at.get(&v) {
            cur[i] = to;
            moved[i] = true;
        }
    }
    // Each point of the band: its neighbours (all that are in `points`), how far in from the band's end it is (hops), and how far it is smoothed.
    let band: Vec<usize> = (0..points.len()).filter(|&i| moved[i]).collect();
    let near: Vec<Vec<usize>> = band.iter().map(|&i| nbrs[i].iter().filter_map(|v| at.get(v).copied()).collect()).collect();
    let local: std::collections::HashMap<usize, usize> = band.iter().enumerate().map(|(k, &i)| (i, k)).collect();
    let mut depth = vec![u32::MAX; band.len()];
    let mut queue = std::collections::VecDeque::new();
    for (k, ring) in near.iter().enumerate() {
        if nbrs[band[k]].len() != ring.len() || ring.iter().any(|&j| !moved[j]) {
            depth[k] = 0;
            queue.push_back(k);
        }
    }
    while let Some(k) = queue.pop_front() {
        for &j in &near[k] {
            if let Some(&m) = local.get(&j) {
                if depth[m] == u32::MAX {
                    depth[m] = depth[k] + 1;
                    queue.push_back(m);
                }
            }
        }
    }
    let weight: Vec<f32> = band.iter().enumerate().map(|(b, &i)| if points[i].2 < 1.0 { 0.0 } else { (depth[b].min(2) as f32) / 2.0 }).collect();
    // What the first wrap made of each point: turned back under the lid (past the edge), or skin on show, of which the last row is the lip: any with a neighbour turned back. Found by who is
    // joined to whom, not by where the wrap put them, so the edge is one clean row of points however the mesh's points fell.
    let tucked: Vec<bool> = band.iter().map(|&i| skin.past_the_edge(points[i].1, params)).collect();
    let lip: Vec<bool> = (0..band.len()).map(|b| points[band[b]].2 >= 1.0 && !tucked[b] && near[b].iter().any(|j| local.get(j).is_some_and(|&m| tucked[m]))).collect();
    // The first clay past the edge, which meets the lip across the lid's tip.
    let under: Vec<bool> = (0..band.len()).map(|b| points[band[b]].2 >= 1.0 && tucked[b] && near[b].iter().any(|j| local.get(j).is_some_and(|&m| lip[m]))).collect();
    // 1. Spread the points evenly over the sheet. The clay past the edge and the masked clay are held where they are. The lip is held to the line just short of the lid's tip, and the first clay past the
    // edge to one just beyond it (both slid along them), so the points behind are spread out from a clean edge, and none of them crosses it. The two are close, so the tip between them is a thin
    // face: the lip's shading is the skin's, not a mix of the skin's and the underside's by whichever has more area round each point.
    let (side, to_sheet) = (skin.up.cross(skin.forward), |q: Vec3| {
        let rel = q - skin.centre;
        let (x, y) = (rel.dot(skin.up.cross(skin.forward)), rel.dot(skin.up));
        (x.hypot(y), y.atan2(x), rel.dot(skin.forward))
    });
    let from_sheet = |rho: f32, phi: f32, z: f32| skin.centre + side * (rho * phi.cos()) + skin.up * (rho * phi.sin()) + skin.forward * z;
    let inside = 0.02 * skin.radius;
    let mut sheet: Vec<Vec3> = points.iter().map(|p| p.1).collect();
    let on_a_line = |q: Vec3, line: f32| {
        let (_, phi, z) = to_sheet(q);
        from_sheet(skin.pin_at(phi, params, line), phi, z)
    };
    for (b, &i) in band.iter().enumerate() {
        if lip[b] {
            sheet[i] = on_a_line(sheet[i], LIP_AT);
        } else if under[b] {
            sheet[i] = on_a_line(sheet[i], UNDER_AT);
        }
    }
    for step in 0..2 * RELAX_PAIRS {
        let k = if step % 2 == 0 { LAMBDA } else { MU };
        let next: Vec<Vec3> = (0..band.len())
            .into_par_iter()
            .map(|b| {
                let i = band[b];
                if weight[b] <= 0.0 || (tucked[b] && !under[b]) || near[b].is_empty() {
                    return sheet[i];
                }
                let mean = near[b].iter().fold(Vec3::ZERO, |a, &j| a + sheet[j]) / near[b].len() as f32;
                let q = sheet[i] + (mean - sheet[i]) * (k * weight[b]);
                if lip[b] {
                    return on_a_line(q, LIP_AT);
                }
                if under[b] {
                    return on_a_line(q, UNDER_AT);
                }
                // Not past the lip.
                let (rho, phi, z) = to_sheet(q);
                let cut = skin.pin_at(phi, params, LIP_AT) + inside;
                if rho < cut { from_sheet(cut, phi, z) } else { q }
            })
            .collect();
        for (b, &i) in band.iter().enumerate() {
            sheet[i] = next[b];
        }
    }
    // Then even out how far each point is from the edge, keeping where it is along it: each is moved towards the mean of its neighbours' distances from the edge (the two rows at the tip are
    // held), until the rows either side lie evenly spaced from it however the mesh's points fell, so the lip's round is laid on a regular strip.
    let phis: Vec<(f32, f32)> = sheet.iter().map(|&q| { let (_, phi, z) = to_sheet(q); (phi, z) }).collect();
    let mut off: Vec<f32> = sheet.iter().zip(&phis).map(|(&q, &(phi, _))| to_sheet(q).0 - skin.cut_at(phi, params)).collect();
    let cuts: Vec<f32> = phis.iter().map(|&(phi, _)| skin.cut_at(phi, params)).collect();
    let (lip_off, under_off): (Vec<f32>, Vec<f32>) = phis.iter().map(|&(phi, _)| (skin.pin_at(phi, params, LIP_AT) - skin.cut_at(phi, params), skin.pin_at(phi, params, UNDER_AT) - skin.cut_at(phi, params))).unzip();
    for _ in 0..EVEN_STEPS {
        let next: Vec<f32> = (0..band.len())
            .into_par_iter()
            .map(|b| {
                let i = band[b];
                if weight[b] <= 0.0 || lip[b] || under[b] || near[b].is_empty() {
                    return off[i];
                }
                let mean = near[b].iter().map(|&j| off[j]).sum::<f32>() / near[b].len() as f32;
                let to = off[i] + (mean - off[i]) * weight[b];
                if tucked[b] { to.min(under_off[i] - inside) } else { to.max(lip_off[i] + inside) }
            })
            .collect();
        for (b, &i) in band.iter().enumerate() {
            off[i] = next[b];
        }
    }
    for (b, &i) in band.iter().enumerate() {
        if weight[b] > 0.0 && !lip[b] && !under[b] {
            sheet[i] = from_sheet(cuts[i] + off[i], phis[i].0, phis[i].1);
        }
    }
    // 2. Wrap them (the held points are where the first wrap put them), and lay the lip on the ball at the clearance (the wrap leaves it a little above, by how far in its sheet it fell from the edge).
    for (b, &i) in band.iter().enumerate() {
        if weight[b] > 0.0 {
            if let Some(to) = skin.place(sheet[i], params) {
                if to.is_finite() {
                    cur[i] = to;
                }
            }
        }
    }
    // 3. The lip is smoothed along itself, and the rows behind it a little where they are (the clay turned back under it is held), feathered out over the first few rows, so the lip's round is shaded evenly.
    let mut rows = vec![u32::MAX; band.len()];
    let mut queue: std::collections::VecDeque<usize> = std::collections::VecDeque::new();
    for b in 0..band.len() {
        if lip[b] {
            rows[b] = 0;
            queue.push_back(b);
        }
    }
    while let Some(b) = queue.pop_front() {
        for &j in &near[b] {
            if let Some(&m) = local.get(&j) {
                if rows[m] == u32::MAX && !tucked[m] {
                    rows[m] = rows[b] + 1;
                    queue.push_back(m);
                }
            }
        }
    }
    let share: Vec<f32> = (0..band.len()).map(|b| if tucked[b] || weight[b] <= 0.0 || rows[b] > LIP_ROWS { 0.0 } else if lip[b] { 1.0 } else { 1.0 - (rows[b] as f32 - 1.0) / LIP_ROWS as f32 }).collect();
    for step in 0..2 * LIP_PAIRS {
        let k = if step % 2 == 0 { LAMBDA } else { MU };
        let next: Vec<Vec3> = (0..band.len())
            .into_par_iter()
            .map(|b| {
                let i = band[b];
                if share[b] <= 0.0 {
                    return cur[i];
                }
                // The lip is smoothed along itself, the rows behind it among themselves and the lip.
                let (mut sum, mut n) = (Vec3::ZERO, 0.0);
                for &j in &near[b] {
                    if local.get(&j).is_some_and(|&m| !tucked[m] && (!lip[b] || lip[m])) {
                        sum += cur[j];
                        n += 1.0;
                    }
                }
                if n == 0.0 { cur[i] } else { cur[i] + (sum / n - cur[i]) * (k * share[b]) }
            })
            .collect();
        for (b, &i) in band.iter().enumerate() {
            cur[i] = next[b];
        }
    }
    for m in moves.iter_mut() {
        if let Some(&i) = at.get(&m.0) {
            m.1 = cur[i];
        }
    }
    moves
}

/// The box (corners `lo` and `hi`) of a part that sits in one object's space, in another's: the box round its eight corners carried over.
pub fn box_in(lo: Vec3, hi: Vec3, to: Affine3A) -> (Vec3, Vec3) {
    let mut out = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for i in 0..8 {
        let corner = Vec3::new(if i & 1 == 0 { lo.x } else { hi.x }, if i & 2 == 0 { lo.y } else { hi.y }, if i & 4 == 0 { lo.z } else { hi.z });
        let q = to.transform_point3(corner);
        out = (out.0.min(q), out.1.max(q));
    }
    out
}

/// The eye's points in the lid object's space.
pub fn into_frame(pos: &[Vec3], to: Affine3A) -> Vec<Vec3> {
    pos.par_iter().map(|&p| to.transform_point3(p)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::SculptMesh;
    use crate::primitives::{Kind, Settings};

    const EYE_R: f32 = 0.3;

    /// A unit sphere head, and an eye ball (the Eye primitive, radius `EYE_R`) with its centre `depth` inside the head's skin on the +Z side. The eye is turned
    /// to look into the head, so the part of it that meets the head's skin is the plain ball (the iris's dish is inside the ball, and lids would follow it).
    fn head_and_eye(depth: f32) -> (SculptMesh, Vec<Vec3>, Vec<[u32; 3]>, Vec3) {
        let head = SculptMesh::icosphere(6, 1.0);
        let eye = Settings { radius: EYE_R, detail: 40, ..Settings::starting(Kind::Eye) }.build();
        let centre = Vec3::new(0.0, 0.0, 1.0 - depth);
        let pos: Vec<Vec3> = eye.pos.iter().map(|&p| Vec3::new(p.x, -p.y, -p.z) + centre).collect();
        (head, pos, (*eye.tris).clone(), centre)
    }

    fn fit_head(head: &SculptMesh, eye: &Surface, params: &Params) -> Vec<(u32, Vec3)> {
        let points: Vec<(u32, Vec3, f32)> = head.pos.iter().enumerate().map(|(i, &p)| (i as u32, p, head.free(i))).collect();
        fit(&points, eye, params)
    }

    fn apply(pos: &mut [Vec3], moves: &[(u32, Vec3)]) {
        for &(v, p) in moves {
            pos[v as usize] = p;
        }
    }

    /// Triangles whose normal turned more than a right angle from what it was.
    fn folded(before: &[Vec3], after: &[Vec3], tris: &[[u32; 3]]) -> usize {
        let normal = |pos: &[Vec3], t: &[u32; 3]| (pos[t[1] as usize] - pos[t[0] as usize]).cross(pos[t[2] as usize] - pos[t[0] as usize]);
        tris.iter().filter(|t| normal(before, t).dot(normal(after, t)) <= 0.0).count()
    }

    #[test]
    fn the_lift_is_level_below_the_reach_and_the_clays_own_place_beyond_it_and_never_steps() {
        let p = Params { clearance: 0.05, reach: 0.2 };
        // Short of the clearance by more than the reach: stands at the clearance.
        assert_eq!(lifted(-1.0, &p), 0.05);
        assert_eq!(lifted(-0.15, &p), 0.05);
        // Past the clearance by the reach, or more: where it was.
        assert_eq!(lifted(0.25, &p), 0.25);
        assert_eq!(lifted(3.0, &p), 3.0);
        // Never lowers a point, never sends one below the clearance, never steps, and keeps its order.
        let mut last = lifted(-0.5, &p);
        for i in 1..=2000 {
            let d = -0.5 + i as f32 * 0.001;
            let l = lifted(d, &p);
            assert!(l >= d - 1e-6 && l >= 0.05 - 1e-6, "d {d} lifted to {l}");
            assert!(l >= last - 1e-6 && l - last < 0.0011 * 1.0001, "stepped at {d}: {last} to {l}");
            last = l;
        }
        // No reach at all is a plain floor at the clearance.
        let hard = Params { clearance: 0.05, reach: 0.0 };
        assert_eq!((lifted(0.0, &hard), lifted(0.05, &hard), lifted(0.5, &hard)), (0.05, 0.05, 0.5));
    }

    #[test]
    fn a_ball_pushed_half_into_a_head_leaves_its_lids_standing_off_it() {
        let (head, eye_pos, eye_tris, centre) = head_and_eye(0.15);
        let params = Params { clearance: 0.02, reach: 0.12 };
        let near = |pos: &[Vec3]| pos.iter().map(|p| (*p - centre).length()).fold(f32::MAX, f32::min);
        let before = near(&head.pos);
        assert!(before < EYE_R * 0.7, "the eye should be well into the head: nearest point {before}");
        for surface in [Surface::Ball { centre, radius: EYE_R }, Surface::of_mesh(&eye_pos, &eye_tris)] {
            let moves = fit_head(&head, &surface, &params);
            assert!(!moves.is_empty());
            let mut pos = head.pos.clone();
            apply(&mut pos, &moves);
            // Nothing is nearer the centre than the ball and the clearance (a mesh ball's facets sag a little inside its radius).
            let slack = if matches!(surface, Surface::Ball { .. }) { 1e-5 } else { EYE_R * 0.004 };
            let after = near(&pos);
            assert!(after >= EYE_R + params.clearance - slack, "nearest point {after}, wanted {}", EYE_R + params.clearance);
            // Points beyond the reach don't move.
            let beyond = EYE_R + params.clearance + params.reach + 1e-4;
            let mut far = 0;
            for (i, p) in head.pos.iter().enumerate() {
                if (*p - centre).length() > beyond + EYE_R * 0.004 {
                    assert_eq!(pos[i], *p, "point {i} is {} from the eye's centre and moved", (*p - centre).length());
                    far += 1;
                }
            }
            assert!(far > head.pos.len() / 2);
            // No triangle folds, and every point that moved went outwards, away from the eye.
            assert_eq!(folded(&head.pos, &pos, &head.tris), 0);
            assert!(moves.iter().all(|&(v, to)| (to - centre).length() >= (head.pos[v as usize] - centre).length() - 1e-6));
        }
    }

    /// The creature recipe's eye and head (task 177): a sphere head whose skin runs through the middle of an eye that looks along +Z with a dished iris, so
    /// the eye's ball stands out of the face and the skin inside it has to be pushed out sideways, to the rim of the ball, and never forward over the iris.
    #[test]
    fn clay_the_eye_passes_through_is_not_lifted_over_its_iris_and_pupil() {
        let head = SculptMesh::icosphere(6, 0.9);
        let (iris, pupil) = (40.0, 22.0);
        let eye = Settings { radius: EYE_R, iris, pupil, ..Settings::starting(Kind::Eye) }.build();
        // Where the recipe puts it: the centre a little in front of the skin (the head's surface here is a hair behind the eye's centre).
        let centre = Vec3::new(0.42, 0.15, (0.9f32 * 0.9 - 0.42 * 0.42 - 0.15 * 0.15).sqrt() + 0.03);
        let pos: Vec<Vec3> = eye.pos.iter().map(|&p| p + centre).collect();
        let params = Params { clearance: 0.06 * EYE_R, reach: 0.3 * EYE_R };
        let surface = Surface::of_mesh(&pos, &eye.tris);
        let inside = |p: Vec3| (p - centre).length() < EYE_R * 0.95;
        let in_front = |pos: &[Vec3]| {
            // Clay in front of the middle of the eye, within the iris's cone and the ball's reach: what shows in the pupil or over the iris.
            pos.iter().filter(|&&p| {
                let q = p - centre;
                q.z > 0.0 && q.length() < EYE_R * 1.3 && q.z > q.length() * iris.to_radians().cos()
            }).count()
        };
        let skin_through = head.pos.iter().filter(|&&p| inside(p)).count();
        assert!(skin_through > 200, "the skin should run through the eye: {skin_through} points");
        let mut pos_after = head.pos.clone();
        let moves = fit_head(&head, &surface, &params);
        assert!(!moves.is_empty());
        apply(&mut pos_after, &moves);
        let before = in_front(&head.pos);
        let after = in_front(&pos_after);
        assert_eq!((before, after), (0, 0), "clay in front of the iris, before and after the lids");
        // And the lids still stand off the ball: all of the head's clay is outside the eye's ball (a mesh ball's facets sag a little inside its radius), but the
        // clay near the middle, which stays inside the eye and is hidden by it.
        let hidden = |p: Vec3| (p - centre).length() < EYE_R * 0.4;
        let too_near = pos_after.iter().filter(|&&p| !hidden(p) && (p - centre).length() < EYE_R * 0.99).count();
        assert_eq!(too_near, 0, "clay inside the eye's ball");
    }

    #[test]
    fn the_ball_and_its_mesh_agree_about_where_the_lids_go() {
        let (head, eye_pos, eye_tris, centre) = head_and_eye(0.15);
        let params = Params { clearance: 0.03, reach: 0.1 };
        let ball = fit_head(&head, &Surface::Ball { centre, radius: EYE_R }, &params);
        let mesh = fit_head(&head, &Surface::of_mesh(&eye_pos, &eye_tris), &params);
        let (mut a, mut b) = (head.pos.clone(), head.pos.clone());
        apply(&mut a, &ball);
        apply(&mut b, &mesh);
        let worst = a.iter().zip(&b).map(|(p, q)| p.distance(*q)).fold(0.0, f32::max);
        assert!(worst < EYE_R * 0.04, "the two differ by {worst}");
    }

    #[test]
    fn masked_clay_stays_where_it_is_and_half_masked_clay_goes_half_way() {
        let (mut head, _, _, centre) = head_and_eye(0.15);
        head.mask.ensure(head.pos.len());
        let params = Params { clearance: 0.02, reach: 0.12 };
        let surface = Surface::Ball { centre, radius: EYE_R };
        let plain = fit_head(&head, &surface, &params);
        // Mask the +X half of the head, and half-mask the points of the -X half that move.
        for i in 0..head.pos.len() {
            if head.pos[i].x > 0.0 {
                head.mask.set(i, 1.0);
            } else if head.pos[i].x < -0.01 {
                head.mask.set(i, 0.5);
            }
        }
        let moves = fit_head(&head, &surface, &params);
        assert!(!moves.is_empty() && moves.len() < plain.len());
        let mut held = 0;
        for &(v, p) in &plain {
            let x = head.pos[v as usize].x;
            let got = moves.iter().find(|m| m.0 == v);
            if x > 0.0 {
                assert!(got.is_none(), "masked point {v} moved");
                held += 1;
            } else if x < -0.01 {
                let (from, full) = (head.pos[v as usize], p);
                let half = from + (full - from) * 0.5;
                assert!(got.is_some_and(|m| m.1.distance(half) < 1e-5), "half-masked point {v}");
            }
        }
        assert!(held > 10);
    }

    #[test]
    fn a_point_in_the_middle_of_the_ball_and_an_eye_far_away_are_both_left_alone() {
        let params = Params { clearance: 0.02, reach: 0.1 };
        let ball = Surface::Ball { centre: Vec3::ZERO, radius: 1.0 };
        let moves = fit(&[(0, Vec3::ZERO, 1.0), (1, Vec3::new(0.0, 0.0, 0.5), 1.0), (2, Vec3::new(5.0, 0.0, 0.0), 1.0)], &ball, &params);
        assert_eq!(moves.len(), 1);
        assert_eq!(moves[0].0, 1);
        assert!((moves[0].1 - Vec3::new(0.0, 0.0, 1.02)).length() < 1e-5);
        assert!(moves[0].1.is_finite());
    }

    #[test]
    fn a_box_carried_over_is_the_box_round_its_corners() {
        let to = Affine3A::from_rotation_translation(glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2), Vec3::new(10.0, 0.0, 0.0));
        let (lo, hi) = box_in(Vec3::new(0.0, 0.0, 0.0), Vec3::new(2.0, 1.0, 1.0), to);
        assert!((lo - Vec3::new(9.0, 0.0, 0.0)).length() < 1e-5 && (hi - Vec3::new(10.0, 2.0, 1.0)).length() < 1e-5, "{lo} {hi}");
    }

    // ---- Skin lids: an upper and a lower lid over the ball, with a rolled rim ----

    /// A unit sphere head with the ball (radius `EYE_R`) sitting just proud of its skin, looking out along +Z, and the lids' parameters as the panel's default shares of the radius.
    fn skin_scene(upper: Option<Lid>, lower: Option<Lid>, tilt_degrees: f32) -> (SculptMesh, Skin, Params) {
        let head = SculptMesh::icosphere(6, 1.0);
        let skin = Skin::new(Vec3::new(0.0, 0.0, 1.03), Vec3::Y, Vec3::Z, EYE_R, upper, lower, tilt_degrees.to_radians());
        (head, skin, Params { clearance: 0.06 * EYE_R, reach: 0.3 * EYE_R })
    }

    fn skin_fit(head: &SculptMesh, skin: &Skin, params: &Params) -> (Vec<Vec3>, Vec<(u32, Vec3)>) {
        let points: Vec<(u32, Vec3, f32)> = head.pos.iter().enumerate().map(|(i, &p)| (i as u32, p, head.free(i))).collect();
        let moves = fit_skin(&points, skin, params);
        let mut pos = head.pos.to_vec();
        apply(&mut pos, &moves);
        (pos, moves)
    }

    /// Whether a point of the skin is on show: outside the ball by the clearance or more (past the lip the clay tucks into the ball, out of sight).
    fn showing(after: &[Vec3], v: u32, skin: &Skin, params: &Params) -> bool {
        (after[v as usize] - skin.centre).length() > EYE_R + params.clearance - 0.002
    }

    /// How far the skin goes on past the lip under it, along the ball (the larger of the rim and the clearance, and not less than 2% of the radius).
    const TUCK: f32 = 0.08 * EYE_R;

    const UPPER: Lid = Lid { cover: 0.35, rim: 0.08 };
    const LOWER: Lid = Lid { cover: 0.2, rim: 0.06 };

    #[test]
    fn the_upper_lid_comes_down_by_its_cover_and_leaves_the_eye_open_below_its_edge() {
        let (head, skin, params) = skin_scene(Some(UPPER), None, 0.0);
        let (after, moves) = skin_fit(&head, &skin, &params);
        assert!(moves.len() > 200, "{} moved", moves.len());
        let edge = EYE_R * (1.0 - UPPER.cover);
        let (mut over, mut lowest) = (0, f32::MAX);
        for &(v, _) in moves.iter().filter(|m| showing(&after, m.0, &skin, &params)) {
            let rel = after[v as usize] - skin.centre;
            // Skin over the front of the ball: its height is not below the edge (the rolled rim dips a little at the very edge, and the skin lies along the ball under it).
            if rel.z > 0.3 * EYE_R && rel.x.abs() < 0.1 * EYE_R && rel.length() < EYE_R + params.clearance + UPPER.rim * EYE_R + 0.01 {
                over += 1;
                lowest = lowest.min(rel.y);
            }
        }
        assert!(over > 20, "only {over} points lie over the ball");
        assert!(lowest > edge - TUCK - 0.012, "the lid comes down to {lowest}, past its edge at {edge}");
        // It does come down to the edge, not stop short of it.
        assert!(lowest < edge + 0.03, "the lid stops at {lowest}, short of its edge at {edge}");
        // Below the edge, in front of the ball, there is no clay: the eye is open.
        for (v, p) in after.iter().enumerate() {
            let rel = *p - skin.centre;
            if rel.z > 0.3 * EYE_R && rel.x.abs() < 0.1 * EYE_R && rel.y < edge - TUCK - 0.012 && rel.x.hypot(rel.y) < 0.9 * EYE_R {
                assert!(rel.length() < EYE_R, "point {v} stands over the open eye at {rel}");
            }
        }
    }

    #[test]
    fn the_upper_and_lower_lids_leave_an_open_almond_and_each_has_its_own_cover() {
        let (head, skin, params) = skin_scene(Some(UPPER), Some(LOWER), 0.0);
        let (after, moves) = skin_fit(&head, &skin, &params);
        let (mut top, mut bottom) = (f32::MAX, f32::MIN);
        for &(v, _) in moves.iter().filter(|m| showing(&after, m.0, &skin, &params)) {
            let rel = after[v as usize] - skin.centre;
            if rel.z > 0.3 * EYE_R && rel.x.abs() < 0.1 * EYE_R && rel.length() < EYE_R + params.clearance + 0.1 * EYE_R + 0.01 {
                if rel.y > 0.0 {
                    top = top.min(rel.y);
                } else {
                    bottom = bottom.max(rel.y);
                }
            }
        }
        // Upper lid to 0.35 of the radius down from the top, lower to 0.2 up from the bottom.
        assert!(top < EYE_R * 0.65 + 0.03 && top > EYE_R * 0.65 - TUCK - 0.012, "upper edge at {top}");
        assert!(bottom > -EYE_R * 0.8 - 0.03 && bottom < -EYE_R * 0.8 + TUCK + 0.012, "lower edge at {bottom}");
        for p in after.iter() {
            let rel = *p - skin.centre;
            if rel.z > 0.3 * EYE_R && rel.x.abs() < 0.1 * EYE_R && rel.y < EYE_R * 0.65 - TUCK - 0.012 && rel.y > -EYE_R * 0.8 + TUCK + 0.012 && rel.x.hypot(rel.y) < 0.9 * EYE_R {
                assert!(rel.length() < EYE_R, "clay stands over the open eye at {rel}");
            }
        }
    }

    #[test]
    fn the_rim_is_a_rounded_lip_of_its_thickness_that_touches_the_ball_at_the_clearance() {
        let (head, skin, params) = skin_scene(Some(UPPER), Some(LOWER), 0.0);
        let (after, moves) = skin_fit(&head, &skin, &params);
        // No skin on show is nearer the eye than the clearance, and the lip comes right down to it (the clay tucked in under it is inside the ball, out of sight).
        let ds: Vec<f32> = moves.iter().map(|&(v, _)| (after[v as usize] - skin.centre).length() - EYE_R).filter(|d| *d > params.clearance - 0.002).collect();
        let nearest = ds.iter().cloned().fold(f32::MAX, f32::min);
        assert!(nearest > params.clearance - 2.5e-3, "a point is {nearest} from the ball, nearer than the clearance {}", params.clearance);
        assert!(nearest < params.clearance + 0.006, "the lip stops {nearest} from the ball, short of the clearance {}", params.clearance);
        // The skin over the ball lies a thickness out: the median over the upper lid is the clearance plus its rim.
        let mut over: Vec<f32> = moves
            .iter()
            .filter(|&&(v, _)| {
                let rel = after[v as usize] - skin.centre;
                rel.z > 0.3 * EYE_R && rel.y > 0.0 && rel.x.abs() < 0.1 * EYE_R && showing(&after, v, &skin, &params)
            })
            .map(|&(v, _)| (after[v as usize] - skin.centre).length() - EYE_R)
            .collect();
        assert!(over.len() > 8, "{} points down the middle of the upper lid", over.len());
        over.sort_by(|a, b| a.total_cmp(b));
        let median = over[over.len() / 2];
        let want = params.clearance + UPPER.rim * EYE_R;
        assert!((median - want).abs() < 0.003, "the upper lid's skin lies {median} from the ball, not {want}");
        assert!(over.iter().all(|d| *d < want + 1e-3), "something stands past the skin's thickness {want}");
        // The rim is round: the distance from the ball rises through the lip's thickness, from the clearance at its edge.
        assert!(over[0] < want - 0.002, "the lip's edge is {} from the ball", over[0]);
    }

    /// The sheet's points along a strip out from the eye's axis, as (how far out they were, where they are now), far to near.
    fn strip_profile(head: &SculptMesh, after: &[Vec3], skin: &Skin, along: Vec3, across: Vec3) -> Vec<(f32, Vec3)> {
        let mut strip: Vec<(f32, Vec3)> = Vec::new();
        for (v, &p) in head.pos.iter().enumerate() {
            let rel = p - skin.centre;
            if after[v] != p && rel.dot(across).abs() < 0.012 && rel.dot(along) > 0.0 && rel.dot(along) < 1.5 * EYE_R && rel.z < 0.1 && rel.z > -0.5 {
                strip.push((rel.dot(along), after[v]));
            }
        }
        strip.sort_by(|a, b| b.0.total_cmp(&a.0));
        strip
    }

    #[test]
    fn the_skin_runs_from_the_face_onto_the_ball_with_no_step_up_the_lid_or_round_the_widest_point() {
        let (head, skin, params) = skin_scene(Some(UPPER), Some(LOWER), 0.0);
        let (after, _) = skin_fit(&head, &skin, &params);
        // Up through the middle of the upper lid, down through the lower, and out sideways at the eye's widest point (a corner, where only the fillet is).
        for (along, across) in [(Vec3::Y, Vec3::X), (Vec3::X, Vec3::Y), (-Vec3::Y, Vec3::X)] {
            let strip = strip_profile(&head, &after, &skin, along, across);
            assert!(strip.len() > 6, "{} points in the strip", strip.len());
            for w in strip.windows(2) {
                // The sheet is laid on the profile a step at a time: neighbours end up about as far apart as they were (the lip's roll and the heights of the face add a little).
                let was = w[0].0 - w[1].0;
                let step = (w[0].1 - w[1].1).length();
                assert!(step < 3.5 * was + 0.034, "a step of {step} where the points were {was} apart, at {}", w[1].0);
                // And no jump in how far the skin stands from the eye's surface: a ledge is a sudden change in it.
                let (d0, d1) = ((w[0].1 - skin.centre).length() - EYE_R, (w[1].1 - skin.centre).length() - EYE_R);
                assert!((d0 - d1).abs() < 3.0 * was + 0.004, "the distance from the eye jumps from {d0} to {d1} at {}", w[1].0);
            }
        }
    }

    #[test]
    fn the_fillet_rolls_the_face_into_the_ball_round_the_whole_eye_with_no_lid_there() {
        // Cover 0: no lid, only the fillet round the eye. The face rises smoothly to the ball's skin: nothing stands nearer than the clearance, nothing folds over.
        let none = Lid { cover: 0.0, rim: 0.08 };
        let (head, skin, params) = skin_scene(Some(none), None, 0.0);
        let (after, moves) = skin_fit(&head, &skin, &params);
        assert!(moves.len() > 100);
        for &(v, _) in moves.iter().filter(|m| showing(&after, m.0, &skin, &params)) {
            let d = (after[v as usize] - skin.centre).length() - EYE_R;
            assert!(d > params.clearance - 3e-3, "a point is {d} from the ball");
        }
        let n = folded(&head.pos, &after, &head.tris);
        assert!(n * 100 < head.tris.len(), "{n} of {} triangles fold", head.tris.len());
    }

    /// Which of the head's points are past the lids' edge (where the skin turns back under itself), for the skin turned to the head's face.
    fn past_the_edge(head: &SculptMesh, face: &Skin, params: &Params) -> Vec<bool> {
        head.pos.iter().map(|&p| face.past_the_edge(p, params)).collect()
    }

    /// The lids as `fit_skin` lays them on this head: turned to its face.
    fn plain_face(head: &SculptMesh, skin: &Skin) -> Skin {
        let points: Vec<(u32, Vec3, f32)> = head.pos.iter().enumerate().map(|(i, &p)| (i as u32, p, head.free(i))).collect();
        skin.on_the_face(&points)
    }

    /// The lids as `fit_skin_relaxed` lays them on this head: turned to its face, and told how far apart its points are.
    fn meshed_face(head: &SculptMesh, skin: &Skin, params: &Params) -> Skin {
        let points: Vec<(u32, Vec3, f32)> = head.pos.iter().enumerate().map(|(i, &p)| (i as u32, p, head.free(i))).collect();
        let all = neighbours_of(head);
        let nbrs: Vec<Vec<u32>> = points.iter().map(|p| all[p.0 as usize].clone()).collect();
        skin.on_the_mesh(&points, &nbrs, params)
    }

    /// How many triangles of the wrapped skin turned over: among those with all three points on show and moved, the ones past the rolled lip (further than the clearance plus
    /// half the thinnest rim from the ball) whose normal now points against the one they had, and the ones over the front of the ball whose normal points into the eye.
    fn turned_over(head: &SculptMesh, after: &[Vec3], moves: &[(u32, Vec3)], face: &Skin, params: &Params) -> (usize, usize, usize) {
        let skin = face;
        let moved: std::collections::HashSet<u32> = moves.iter().map(|m| m.0).collect();
        // The clay past the lid's edge is turned back under it (it faces the other way, as the underside of a lid does), and is not skin; and the edge itself is a round that turns the skin
        // through a half circle, so only skin well behind it (more than 0.12 rad from the axis further out than the edge) is held to facing out.
        let past = past_the_edge(head, face, params);
        let behind_the_edge = |v: u32| {
            let (phi, psi) = about_the_eye(face, after[v as usize]);
            psi > edge_angle(face, phi, params) + 0.12
        };
        let normal = |pos: &[Vec3], t: &[u32; 3]| (pos[t[1] as usize] - pos[t[0] as usize]).cross(pos[t[2] as usize] - pos[t[0] as usize]).normalize_or_zero();
        let (mut counted, mut against, mut inward) = (0, 0, 0);
        for t in head.tris.iter() {
            if !t.iter().all(|v| moved.contains(v) && showing(after, *v, skin, params) && !past[*v as usize] && behind_the_edge(*v)) {
                continue;
            }
            let (before, now) = (normal(&head.pos, t), normal(after, t));
            let centroid = t.iter().map(|&v| after[v as usize]).sum::<Vec3>() / 3.0 - skin.centre;
            let past_lip = t.iter().all(|&v| (after[v as usize] - skin.centre).length() > EYE_R + params.clearance + 0.5 * 0.06 * EYE_R);
            if past_lip {
                counted += 1;
                against += (before.dot(now) <= 0.0) as usize;
            }
            // (A swell of clay standing well off the ball, such as a muzzle, has flanks that face the eye, as it should.)
            let near_the_ball = t.iter().all(|&v| (after[v as usize] - skin.centre).length() < EYE_R + 0.06);
            if centroid.z > 0.3 * EYE_R && near_the_ball {
                inward += (now.dot(centroid) < 0.0) as usize;
            }
        }
        (counted, against, inward)
    }

    #[test]
    fn the_wrapped_skin_does_not_turn_over_on_itself_at_the_lip_or_the_fillet() {
        for (upper, lower, tilt) in [(Some(UPPER), Some(LOWER), 5.0), (Some(UPPER), None, 0.0), (Some(Lid { cover: 0.6, rim: 0.1 }), Some(Lid { cover: 0.5, rim: 0.08 }), -20.0)] {
            let (head, skin, params) = skin_scene(upper, lower, tilt);
            let (after, moves) = skin_fit(&head, &skin, &params);
            let (counted, against, inward) = turned_over(&head, &after, &moves, &plain_face(&head, &skin), &params);
            assert!(counted > 100, "only {counted} triangles of skin");
            assert_eq!((against, inward), (0, 0), "{against} of {counted} triangles of skin face against how they did, and {inward} over the ball face into the eye");
        }
    }

    /// A unit sphere head whose points are shifted a little along it by a fixed pseudo-random amount (a third of their spacing), as a remeshed model's are: the regular
    /// icosphere lays its points in rows the wrap keeps tidy, an irregular mesh does not. `level` is the icosphere's, and `bump` adds a muzzle's swell of clay at the eye's inner
    /// side, standing out of the head past the front of the wrapped sheet, which the wrap leaves alone.
    fn rough_head_at(level: u32, bump: bool) -> SculptMesh {
        let mut head = SculptMesh::icosphere(level, 1.0);
        let spacing = head.tris.iter().map(|t| (head.pos[t[0] as usize] - head.pos[t[1] as usize]).length()).sum::<f32>() / head.tris.len() as f32;
        let mut seed = 12345u32;
        let mut next = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
        };
        let muzzle = Vec3::new(-0.3, -0.12, 1.0).normalize();
        let pos: Vec<Vec3> = head
            .pos
            .iter()
            .map(|&p| {
                let n = p.normalize();
                let (a, b) = (n.any_orthonormal_vector(), n.cross(n.any_orthonormal_vector()));
                let q = (p + (a * next() + b * next()) * 0.64 * spacing).normalize();
                if bump { q * (1.0 + 0.32 * (-(q - muzzle).length_squared() / (2.0 * 0.12 * 0.12)).exp()) } else { q }
            })
            .collect();
        head.pos = pos.into();
        head
    }

    fn rough_head() -> SculptMesh {
        rough_head_at(6, false)
    }

    fn neighbours_of(head: &SculptMesh) -> Vec<Vec<u32>> {
        let mut nbrs: Vec<Vec<u32>> = vec![Vec::new(); head.pos.len()];
        for t in head.tris.iter() {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                if !nbrs[a as usize].contains(&b) {
                    nbrs[a as usize].push(b);
                }
                if !nbrs[b as usize].contains(&a) {
                    nbrs[b as usize].push(a);
                }
            }
        }
        nbrs
    }

    /// The head fitted with lids the way the window does it (`fit_skin_relaxed`, with each point's neighbours), and the head's points after.
    fn relaxed_fit(head: &SculptMesh, skin: &Skin, params: &Params) -> (Vec<Vec3>, Vec<(u32, Vec3)>) {
        let points: Vec<(u32, Vec3, f32)> = head.pos.iter().enumerate().map(|(i, &p)| (i as u32, p, head.free(i))).collect();
        let all = neighbours_of(head);
        let nbrs: Vec<Vec<u32>> = points.iter().map(|p| all[p.0 as usize].clone()).collect();
        let moves = fit_skin_relaxed(&points, &nbrs, skin, params);
        let mut after = head.pos.to_vec();
        apply(&mut after, &moves);
        (after, moves)
    }

    /// Where a point is about the eye turned to the face: its azimuth and its angle from the eye's axis.
    fn about_the_eye(face: &Skin, p: Vec3) -> (f32, f32) {
        let rel = p - face.centre;
        (rel.dot(face.up).atan2(rel.dot(face.up.cross(face.forward))), (rel.dot(face.forward) / rel.length()).clamp(-1.0, 1.0).acos())
    }

    /// The angle from the eye's axis at which the skin's edge lies at azimuth `phi`.
    fn edge_angle(face: &Skin, phi: f32, params: &Params) -> f32 {
        let l = face.lay(phi, params);
        (l.p.psi_t - (l.end - l.p.s_f) / l.p.rf).max(0.0)
    }

    /// The angle from the eye's axis at which the lid's tip (the lip, at the edge) lies at azimuth `phi`.
    fn tip_angle(face: &Skin, phi: f32, params: &Params) -> f32 {
        let rho = face.pin_at(phi, params, LIP_AT);
        let q = face.target(rho * phi.cos(), rho * phi.sin(), 0.0, params).expect("the edge is wrapped");
        (q.z / q.length()).clamp(-1.0, 1.0).acos()
    }

    /// The lip: the skin on show that has a neighbour turned back under it, by azimuth, as (azimuth, angle from the axis, where it is).
    fn lip_of(head: &SculptMesh, after: &[Vec3], moves: &[(u32, Vec3)], face: &Skin, params: &Params) -> Vec<(f32, f32, Vec3)> {
        let (moved, past) = (moves.iter().map(|m| m.0).collect::<std::collections::HashSet<u32>>(), past_the_edge(head, face, params));
        let all = neighbours_of(head);
        let mut lip: Vec<(f32, f32, Vec3)> = (0..head.pos.len())
            .filter(|&v| moved.contains(&(v as u32)) && !past[v] && all[v].iter().any(|&w| past[w as usize] && moved.contains(&w)))
            .map(|v| {
                let (phi, psi) = about_the_eye(face, after[v]);
                (phi, psi, after[v])
            })
            .collect();
        lip.sort_by(|a, b| a.0.total_cmp(&b.0));
        lip
    }

    #[test]
    fn an_irregular_mesh_gets_one_clean_lip_with_no_shelf_in_front_of_it_and_nothing_torn_or_turned_over() {
        for (level, bump) in [(6, false), (6, true), (7, false)] {
            let head = rough_head_at(level, bump);
            let (skin, params) = (skin_scene(Some(UPPER), Some(LOWER), 5.0).1, skin_scene(Some(UPPER), Some(LOWER), 5.0).2);
            let face = meshed_face(&head, &skin, &params);
            let (after, moves) = relaxed_fit(&head, &skin, &params);
            let past = past_the_edge(&head, &face, &params);
            let rest = EYE_R + params.clearance;
            let at = format!("(icosphere {level}, bump {bump})");
            assert!(moves.len() > 300, "{} moved {at}", moves.len());
            // Doubled line: nothing runs on past the edge. Everything moved, skin or clay turned back under the lid, is at or behind the edge's angle from the axis (a hair in front of it, which
            // the round of the lip's tip leaves), where the old shelf lay a rim's thickness in front of it, along the ball, as a second ridge beyond the lip.
            let (mut skin_points, mut past_points) = (0, 0);
            for &(v, _) in &moves {
                let v = v as usize;
                let (phi, psi) = about_the_eye(&face, after[v]);
                let edge = edge_angle(&face, phi, &params);
                assert!(psi > edge - 0.01, "a point lies {} rad in front of the edge, as a shelf past the lip {at}", edge - psi);
                if past[v] {
                    // Under the lid: on the ball at the clearance or tucked below it, or on the lower half of the edge's round (up to half the thickness off it), never further out.
                    past_points += 1;
                    // (Not at the eye's corners, where the lids end on the face behind the ball's equator and what is under the skin is the face's own fillet.)
                    assert!(psi > 1.3 || (after[v] - skin.centre).length() < rest + 0.5 * UPPER.rim * EYE_R + 2e-3, "a point past the edge stands {} off the ball, at azimuth {} and {} from the axis where the edge is {edge} {at}", (after[v] - skin.centre).length() - EYE_R, phi.to_degrees(), psi);
                } else if (after[v] - skin.centre).length() > EYE_R + 0.25 * params.clearance {
                    skin_points += 1;
                }
            }
            assert!(skin_points > 200 && past_points > 50, "{skin_points} points of skin and {past_points} past the edge {at}");
            // No skin turns over, on show.
            let (counted, against, inward) = turned_over(&head, &after, &moves, &face, &params);
            assert!(counted > 100, "only {counted} triangles of skin {at}");
            assert_eq!((against, inward), (0, 0), "{against} of {counted} triangles of skin face against how they did, and {inward} over the ball face into the eye {at}");
            // Nothing on show comes nearer the ball than the clearance.
            for &(v, p) in &moves {
                if !past[v as usize] {
                    assert!((p - skin.centre).length() > rest - 1e-4 || (p - skin.centre).length() < EYE_R + 0.25 * params.clearance, "skin on show is {} from the ball {at}", (p - skin.centre).length() - EYE_R);
                }
            }
            // The lip is one clean line: its points follow the edge's curve closely, and none is missing from it (a tear or a notch would leave a gap along it, or a point off the curve).
            let lip = lip_of(&head, &after, &moves, &face, &params);
            assert!(lip.len() > 40, "{} points of lip {at}", lip.len());
            let spacing = head.tris.iter().map(|t| (after[t[0] as usize] - after[t[1] as usize]).length()).sum::<f32>() / head.tris.len() as f32;
            let off: Vec<f32> = lip.iter().map(|l| (l.1 - tip_angle(&face, l.0, &params)).abs() * EYE_R).collect();
            let worst = off.iter().cloned().fold(0.0, f32::max);
            assert!(worst < 0.4 * spacing, "a point of the lip is {worst} off the edge's curve, more than {} {at}", 0.4 * spacing);
            let widest = (0..lip.len()).map(|i| (lip[i].2 - lip[(i + 1) % lip.len()].2).length()).fold(0.0, f32::max);
            assert!(widest < 4.0 * spacing, "a gap of {widest} along the lip, where the points are {spacing} apart {at}");
        }
    }

    #[test]
    fn the_lid_is_closed_the_edge_is_a_round_and_the_underside_lies_on_the_ball_at_the_clearance() {
        let head = SculptMesh::icosphere(7, 1.0);
        let (_, skin, params) = skin_scene(Some(UPPER), None, 0.0);
        let (after, moves) = relaxed_fit(&head, &skin, &params);
        let face = meshed_face(&head, &skin, &params);
        let past = past_the_edge(&head, &face, &params);
        let rest = EYE_R + params.clearance;
        // Along the top of the eye (azimuth 90 degrees), going from the edge out: the skin's height off the ball goes from the round's tip (half the thickness) up to the thickness and stays,
        // and the clay turned back under the lid is at the clearance, nearer the ball than any skin behind the edge.
        let (mut under, mut tip, mut top) = (Vec::new(), Vec::new(), Vec::new());
        for &(v, _) in &moves {
            let (phi, psi) = about_the_eye(&face, after[v as usize]);
            if (phi - HALF_PI).abs() > 0.1 {
                continue;
            }
            let height = (after[v as usize] - skin.centre).length() - EYE_R;
            let edge = edge_angle(&face, phi, &params);
            if past[v as usize] {
                if psi > edge + 0.06 && psi < edge + 0.15 {
                    under.push(height);
                }
            } else if psi < edge + 0.03 {
                tip.push(height);
            } else if psi > edge + 0.15 && psi < edge + 0.3 {
                top.push(height);
            }
        }
        assert!(under.len() > 5 && !tip.is_empty() && top.len() > 5, "{} under, {} at the tip, {} on top", under.len(), tip.len(), top.len());
        let thickness = UPPER.rim * EYE_R;
        assert!(under.iter().all(|h| (*h - params.clearance).abs() < 0.002 || *h < params.clearance), "the underside stands {:?} off the ball", under.iter().cloned().fold(0.0, f32::max));
        assert!(tip.iter().all(|h| *h > params.clearance + 0.2 * thickness && *h < params.clearance + 0.8 * thickness), "the tip stands {tip:?} off the ball, not about half the thickness {thickness} out");
        assert!(top.iter().all(|h| (*h - params.clearance - thickness).abs() < 0.2 * thickness), "the skin behind the lip stands {:?} off the ball, not its thickness {thickness} out", top.iter().cloned().fold(0.0, f32::max));
        assert!(rest > EYE_R);
    }

    #[test]
    fn held_clay_is_not_smoothed_and_a_mesh_with_no_joins_is_wrapped_plain() {
        let head = rough_head();
        let (skin, params) = (skin_scene(Some(UPPER), Some(LOWER), 5.0).1, skin_scene(Some(UPPER), Some(LOWER), 5.0).2);
        let points: Vec<(u32, Vec3, f32)> = head.pos.iter().enumerate().map(|(i, &p)| (i as u32, p, head.free(i))).collect();
        let all = neighbours_of(&head);
        let nbrs: Vec<Vec<u32>> = points.iter().map(|p| all[p.0 as usize].clone()).collect();
        // Where the wrap moved nothing, nothing moves; a held point is not smoothed.
        let mut held = points.clone();
        for p in held.iter_mut().filter(|p| p.0 % 7 == 0) {
            p.2 = 0.0;
        }
        let with_held = fit_skin_relaxed(&held, &nbrs, &skin, &params);
        assert!(with_held.iter().all(|m| m.0 % 7 != 0));
        assert!(!with_held.is_empty());
        // With no joins given it is the plain wrap.
        assert_eq!(fit_skin_relaxed(&points, &[], &skin, &params), fit_skin(&points, &skin, &params));
    }

    #[test]
    fn the_lids_fit_without_folding_the_clay_over_much() {
        let (head, skin, params) = skin_scene(Some(UPPER), Some(LOWER), 5.0);
        let (after, _) = skin_fit(&head, &skin, &params);
        let n = folded(&head.pos, &after, &head.tris);
        assert!(n * 100 < head.tris.len(), "{n} of {} triangles fold", head.tris.len());
        assert!(after.iter().all(|p| p.is_finite()));
    }

    #[test]
    fn tilt_turns_the_edge_about_the_way_the_eye_looks() {
        // The upper lid is centred on the top with no tilt, and 30 degrees counter-clockwise (towards -X, as the +X corner rises) with it.
        let apex = |tilt: f32| {
            let (head, skin, params) = skin_scene(Some(UPPER), None, tilt);
            let (after, moves) = skin_fit(&head, &skin, &params);
            // The middle of the skin over the front of the ball, seen from in front: the lid's weight is on the side its edge is deepest.
            let lip = moves.iter().filter(|m| showing(&after, m.0, &skin, &params)).map(|&(v, _)| after[v as usize] - skin.centre).filter(|r| r.z > 0.3 * EYE_R).fold(Vec3::ZERO, |a, r| a + r);
            lip.y.atan2(lip.x).to_degrees()
        };
        let (level, tilted) = (apex(0.0), apex(30.0));
        assert!((level - 90.0).abs() < 12.0, "the lid is centred at {level} degrees");
        assert!((tilted - level - 30.0).abs() < 12.0, "tilted by {} degrees", tilted - level);
    }

    #[test]
    fn masked_clay_is_left_by_the_skin_and_a_far_eye_moves_nothing() {
        let (head, skin, params) = skin_scene(Some(UPPER), Some(LOWER), 0.0);
        let points: Vec<(u32, Vec3, f32)> = head.pos.iter().enumerate().map(|(i, &p)| (i as u32, p, head.free(i))).collect();
        let free = fit_skin(&points, &skin, &params);
        let half: Vec<(u32, Vec3, f32)> = points.iter().map(|&(v, p, _)| (v, p, 0.5)).collect();
        let held: Vec<(u32, Vec3, f32)> = points.iter().map(|&(v, p, _)| (v, p, 0.0)).collect();
        assert!(fit_skin(&held, &skin, &params).is_empty());
        let halved = fit_skin(&half, &skin, &params);
        assert_eq!(halved.len(), free.len());
        for (a, b) in free.iter().zip(&halved) {
            assert!(((points[a.0 as usize].1 + a.1) * 0.5 - b.1).length() < 1e-5);
        }
        let far = Skin { centre: Vec3::new(9.0, 0.0, 0.0), ..skin };
        assert!(fit_skin(&points, &far, &params).is_empty());
    }
}
