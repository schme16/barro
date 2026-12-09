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
}
