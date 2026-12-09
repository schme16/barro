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
/// the skin's sphere (the ball, the clearance and the lid's thickness out) smoothly, then that sphere from its rim in towards the front, then the lid's rolled edge,
/// a quarter round that dips from the skin's thickness down to the clearance where it ends. Clay from the middle of the sheet, which the ball would hide, is left
/// where it is. The edge is an almond in azimuth, deepest in the middle of each lid and meeting the other lid's at the eye's two corners, where the profile is just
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
        Skin { centre, up, forward, radius, upper, lower, tilt }
    }

    /// The thickness of the skin at azimuth `phi`: each lid's own, run into the other's across the eye's corners.
    fn rim_at(&self, phi: f32) -> f32 {
        match (self.upper, self.lower) {
            (Some(u), Some(l)) => (l.rim + (u.rim - l.rim) * (0.5 + 0.5 * (phi - self.tilt).sin())) * self.radius,
            (Some(l), None) | (None, Some(l)) => l.rim * self.radius,
            (None, None) => 0.0,
        }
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
        Skin::new(self.centre, self.up, normal, self.radius, self.upper, self.lower, self.tilt)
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

    /// Where the clay of the face at `(x, y, z)` in the eye's frame (x across, y up, z the way it looks) goes, in that frame, or nothing where it stays.
    pub fn target(&self, x: f32, y: f32, z: f32, params: &Params) -> Option<Vec3> {
        let r = self.radius;
        let rho = x.hypot(y);
        if rho < 1e-6 * r.max(1e-9) || z > FRONT_LIMIT * r {
            return None;
        }
        let phi = y.atan2(x);
        let rim = self.rim_at(phi);
        let p = self.profile(params, rim);
        if z < -p.rho_c {
            return None;
        }
        let arc = self.upper.map_or(0.0, |l| self.lid_arc(&l, HALF_PI, phi, &p, params)) + self.lower.map_or(0.0, |l| self.lid_arc(&l, -HALF_PI, phi, &p, params));
        let end = p.s_f + arc;
        let tuck = rim.max(params.clearance).max(0.02 * r);
        // The profile is longer than the sheet between the fillet's foot and half a radius from the axis, where clay gets scarce (a lid that comes down far would have to be made
        // from the few points near the middle, spread thin and torn), so it is laid along that stretch with a radial stretch of `1 / k`, and the clay nearer the axis is left alone.
        let k = ((p.rho_c - 0.5 * r) / (end + 4.0 * tuck)).clamp(0.25, 1.0);
        let s = (p.rho_c - rho) / k;
        // Past the edge the skin tucks in. The stretch a rim's thickness either side of the edge is eased in to the edge (squeezed almost onto it, so the edge is a tight line of points
        // rather than one left jagged by where the points fell, and still one-to-one and in order, so nothing turns over: gathering them onto a line would). Beyond that the skin lies
        // along the ball at the clearance for a rim's thickness (under the lip), then dives straight into the ball for two more, where the clay that is left alone begins.
        if s <= 0.0 || s > end + 4.0 * tuck {
            return None;
        }
        let beyond = s - end - tuck;
        if beyond > 0.0 {
            let psi = (p.psi_t - (end - p.s_f) / p.rf).max(0.0);
            let radius = r + params.clearance - (beyond - tuck).max(0.0);
            // On along the ball under the lip: angle by the way the sheet was going, which is in towards the front.
            let psi = (psi - beyond.min(tuck) / (r + params.clearance)).max(0.0);
            return Some(Vec3::new(radius * psi.sin() * phi.cos(), radius * psi.sin() * phi.sin(), radius * psi.cos()));
        }
        let s = if s > end - tuck {
            // Eased in to the edge (a cubic that goes flat there): the points near the edge are squeezed almost onto it, and the edge is a tight line of them, but still one-to-one.
            let u = ((s - (end - tuck)) / (2.0 * tuck)).min(1.0);
            end - tuck + tuck * (1.0 - (1.0 - u) * (1.0 - u) * (1.0 - u))
        } else {
            s
        };
        // The profile at arclength `s` from where the fillet leaves the face: out from the axis, forward of the eye's middle, and the way out of the skin there.
        let (at, out) = if s <= p.s_f {
            let a = -HALF_PI - s / p.lf;
            ((p.rho_c + p.lf * a.cos(), p.lf + p.lf * a.sin()), (-a.cos(), -a.sin()))
        } else {
            let psi = p.psi_t - (s - p.s_f) / p.rf;
            ((p.rf * psi.sin(), p.rf * psi.cos()), (psi.sin(), psi.cos()))
        };
        // The rolled edge: a quarter round over the last stretch of the skin, thickness long, that dips from the skin's thickness to the clearance where it ends.
        let a = if rim > 1e-6 * r { (end - s) / rim } else { 1.0 };
        let dip = if a < 1.0 { rim * (1.0 - (1.0 - (1.0 - a) * (1.0 - a)).sqrt()) } else { 0.0 };
        let (rho_img, mut z_img) = (at.0 - out.0 * dip, at.1 - out.1 * dip);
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
    let skin = &skin.on_the_face(points);
    let side = skin.up.cross(skin.forward);
    let reach = (skin.extent(params) + skin.radius) * 1.5;
    let mut moves: Vec<(u32, Vec3)> = points
        .par_iter()
        .filter_map(|&(v, p, keep)| {
            let rel = p - skin.centre;
            if keep <= 0.0 || rel.length() > reach {
                return None;
            }
            let to = skin.target(rel.dot(side), rel.dot(skin.up), rel.dot(skin.forward), params)?;
            let to = skin.centre + side * to.x + skin.up * to.y + skin.forward * to.z;
            let to = p + (to - p) * keep;
            (to != p && to.is_finite()).then_some((v, to))
        })
        .collect();
    moves.sort_unstable_by_key(|m| m.0);
    moves
}

/// Taubin steps over the wrapped band: this many pairs of a shrinking step and a growing one.
const RELAX_PAIRS: usize = 10;
/// The shrinking and the growing step of one Taubin pair (the growing one a little larger, so low frequencies come back and the band does not shrink).
const LAMBDA: f32 = 0.5;
const MU: f32 = -0.53;

/// `fit_skin`, then the wrapped band smoothed: the wrap lays each point by where it fell in the sheet, so on an irregular mesh the rim and the fillet come out ragged, point
/// by point. `nbrs[i]` are the numbers of the points joined to `points[i]` by an edge (those not in `points` are left out). Only points the wrap moved are smoothed (so the work
/// follows the band, not the mesh), with a Taubin step and its growing partner a few times, feathered to nothing over the first two points in from where the band ends. After
/// every step the rules are put back: the skin on show keeps off the ball by the clearance (the lip, which rests on it, is put back on it), the clay tucked into the ball under the
/// lip is not touched, and masked or half-masked clay stays as the wrap put it.
pub fn fit_skin_relaxed(points: &[(u32, Vec3, f32)], nbrs: &[Vec<u32>], skin: &Skin, params: &Params) -> Vec<(u32, Vec3)> {
    let mut moves = fit_skin(points, skin, params);
    if moves.is_empty() || nbrs.len() != points.len() {
        return moves;
    }
    let at: std::collections::HashMap<u32, usize> = points.iter().enumerate().map(|(i, p)| (p.0, i)).collect();
    let mut cur: Vec<Vec3> = points.iter().map(|p| p.1).collect();
    let mut moved = vec![false; points.len()];
    for &(v, to) in &moves {
        if let Some(&i) = at.get(&v) {
            cur[i] = to;
            moved[i] = true;
        }
    }
    // Each point of the band: its neighbours that are in the band, how far in from the band's end it is (hops), and what it is held to.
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
    let (rest, tol) = (skin.radius + params.clearance.max(0.0), 2e-4 * skin.radius);
    // The first stretch of the dive, until it is a quarter of the clearance inside the clearance, is still in sight past the ball: it is smoothed with the rest, and kept out of the ball.
    let hidden = skin.radius + 0.25 * params.clearance.max(0.0);
    #[derive(Clone, Copy, PartialEq)]
    enum Hold {
        Free,
        /// Rests on the ball at the clearance: kept on it.
        Lip,
        /// Not touched: tucked well into the ball, or held by a mask.
        Fixed,
    }
    let hold: Vec<Hold> = band
        .iter()
        .map(|&i| {
            let d = (cur[i] - skin.centre).length();
            if points[i].2 < 1.0 || d < hidden {
                Hold::Fixed
            } else if (d - rest).abs() < tol {
                Hold::Lip
            } else {
                Hold::Free
            }
        })
        .collect();
    // The skin proper keeps off the ball by the clearance; the dive's first stretch only off the ball.
    let floors: Vec<bool> = band.iter().map(|&i| (cur[i] - skin.centre).length() >= rest - tol).collect();
    let weight: Vec<f32> = depth.iter().map(|&d| (d.min(2) as f32) / 2.0).collect();
    for step in 0..2 * RELAX_PAIRS {
        let k = if step % 2 == 0 { LAMBDA } else { MU };
        let next: Vec<Vec3> = (0..band.len())
            .into_par_iter()
            .map(|b| {
                let i = band[b];
                if hold[b] == Hold::Fixed || weight[b] <= 0.0 {
                    return cur[i];
                }
                // The average of the neighbours that are not tucked away: the skin smooths along itself, not towards what lies under the lip.
                let (mut sum, mut n) = (Vec3::ZERO, 0.0);
                for &j in &near[b] {
                    if local.get(&j).is_none_or(|&m| hold[m] != Hold::Fixed) {
                        sum += cur[j];
                        n += 1.0;
                    }
                }
                if n == 0.0 {
                    return cur[i];
                }
                let mut p = cur[i] + (sum / n - cur[i]) * (k * weight[b]);
                let off = p - skin.centre;
                let d = off.length();
                if d > 1e-9 {
                    let floor = if floors[b] { rest } else { hidden };
                    if hold[b] == Hold::Lip || d < floor {
                        p = skin.centre + off / d * if hold[b] == Hold::Lip { rest } else { floor };
                    }
                }
                p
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

    /// How many triangles of the wrapped skin turned over: among those with all three points on show and moved, the ones past the rolled lip (further than the clearance plus
    /// half the thinnest rim from the ball) whose normal now points against the one they had, and the ones over the front of the ball whose normal points into the eye.
    fn turned_over(head: &SculptMesh, after: &[Vec3], moves: &[(u32, Vec3)], skin: &Skin, params: &Params) -> (usize, usize, usize) {
        let moved: std::collections::HashSet<u32> = moves.iter().map(|m| m.0).collect();
        let normal = |pos: &[Vec3], t: &[u32; 3]| (pos[t[1] as usize] - pos[t[0] as usize]).cross(pos[t[2] as usize] - pos[t[0] as usize]).normalize_or_zero();
        let (mut counted, mut against, mut inward) = (0, 0, 0);
        for t in head.tris.iter() {
            if !t.iter().all(|v| moved.contains(v) && showing(after, *v, skin, params)) {
                continue;
            }
            let (before, now) = (normal(&head.pos, t), normal(after, t));
            let centroid = t.iter().map(|&v| after[v as usize]).sum::<Vec3>() / 3.0 - skin.centre;
            let past_lip = t.iter().all(|&v| (after[v as usize] - skin.centre).length() > EYE_R + params.clearance + 0.5 * 0.06 * EYE_R);
            if past_lip {
                counted += 1;
                against += (before.dot(now) <= 0.0) as usize;
            }
            if centroid.z > 0.3 * EYE_R {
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
            let (counted, against, inward) = turned_over(&head, &after, &moves, &skin, &params);
            assert!(counted > 100, "only {counted} triangles of skin");
            assert_eq!((against, inward), (0, 0), "{against} of {counted} triangles of skin face against how they did, and {inward} over the ball face into the eye");
        }
    }

    /// A unit sphere head whose points are shifted a little along it by a fixed pseudo-random amount (a third of their spacing), as a remeshed model's are: the regular
    /// icosphere lays its points in rows the wrap keeps tidy, an irregular mesh does not.
    fn rough_head() -> SculptMesh {
        let mut head = SculptMesh::icosphere(6, 1.0);
        let mut seed = 12345u32;
        let mut next = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
        };
        let pos: Vec<Vec3> = head
            .pos
            .iter()
            .map(|&p| {
                let n = p.normalize();
                let (a, b) = (n.any_orthonormal_vector(), n.cross(n.any_orthonormal_vector()));
                (p + (a * next() + b * next()) * 0.012).normalize()
            })
            .collect();
        head.pos = pos.into();
        head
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

    /// How crinkled the wrapped skin is on show: the mean turn between the normals of triangles that share an edge (1 less their dot), over the pairs both on show.
    fn crinkle(head: &SculptMesh, after: &[Vec3], moves: &[(u32, Vec3)], skin: &Skin, params: &Params) -> f32 {
        let moved: std::collections::HashSet<u32> = moves.iter().map(|m| m.0).collect();
        let normal = |t: &[u32; 3]| (after[t[1] as usize] - after[t[0] as usize]).cross(after[t[2] as usize] - after[t[0] as usize]).normalize_or_zero();
        let mut edges: std::collections::HashMap<(u32, u32), Vec<usize>> = std::collections::HashMap::new();
        for (i, t) in head.tris.iter().enumerate() {
            if t.iter().all(|v| moved.contains(v) && showing(after, *v, skin, params)) {
                for k in 0..3 {
                    let (a, b) = (t[k], t[(k + 1) % 3]);
                    edges.entry((a.min(b), a.max(b))).or_default().push(i);
                }
            }
        }
        let (mut total, mut n) = (0.0, 0);
        for tris in edges.values().filter(|t| t.len() == 2) {
            total += 1.0 - normal(&head.tris[tris[0]]).dot(normal(&head.tris[tris[1]]));
            n += 1;
        }
        total / n.max(1) as f32
    }

    #[test]
    fn smoothing_the_band_takes_the_ragged_rim_out_and_keeps_the_lip_on_the_ball() {
        let head = rough_head();
        let (skin, params) = (skin_scene(Some(UPPER), Some(LOWER), 5.0).1, skin_scene(Some(UPPER), Some(LOWER), 5.0).2);
        let points: Vec<(u32, Vec3, f32)> = head.pos.iter().enumerate().map(|(i, &p)| (i as u32, p, head.free(i))).collect();
        let nbrs: Vec<Vec<u32>> = {
            let all = neighbours_of(&head);
            points.iter().map(|p| all[p.0 as usize].clone()).collect()
        };
        let plain = fit_skin(&points, &skin, &params);
        let relaxed = fit_skin_relaxed(&points, &nbrs, &skin, &params);
        assert_eq!(plain.iter().map(|m| m.0).collect::<Vec<_>>(), relaxed.iter().map(|m| m.0).collect::<Vec<_>>());
        let (mut a, mut b) = (head.pos.to_vec(), head.pos.to_vec());
        apply(&mut a, &plain);
        apply(&mut b, &relaxed);
        let (rough, smooth) = (crinkle(&head, &a, &plain, &skin, &params), crinkle(&head, &b, &relaxed, &skin, &params));
        assert!(smooth < 0.5 * rough, "the band's crinkle went from {rough} to {smooth}");
        // Nothing on show comes nearer the ball than the clearance, and what rested on it still does; the clay tucked in under the lip is as it was.
        let rest = EYE_R + params.clearance;
        for (p, r) in plain.iter().zip(&relaxed) {
            let (d0, d1) = ((p.1 - skin.centre).length(), (r.1 - skin.centre).length());
            let hidden = EYE_R + 0.25 * params.clearance;
            if d0 < hidden {
                assert!((p.1 - r.1).length() < 1e-6, "tucked clay moved");
            } else if (d0 - rest).abs() < 2e-4 * EYE_R {
                assert!((d1 - rest).abs() < 1e-5, "a lip point is {} from the ball", d1 - EYE_R);
            } else if d0 < rest {
                assert!(d1 > hidden - 1e-5, "the dive's first stretch went into the ball: {}", d1 - EYE_R);
            } else {
                assert!(d1 > rest - 1e-5, "skin on show is {} from the ball", d1 - EYE_R);
            }
        }
        // Where the wrap moved nothing, nothing moves; a held point is not smoothed.
        let mut held = points.clone();
        for p in held.iter_mut().filter(|p| p.0 % 7 == 0) {
            p.2 = 0.0;
        }
        let with_held = fit_skin_relaxed(&held, &nbrs, &skin, &params);
        assert!(with_held.iter().all(|m| m.0 % 7 != 0));
        assert!(!with_held.is_empty());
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
