//! Surfaces made of rings of points, for the Tube and the Lathe: a ring is a closed loop of points, a surface is rings one after
//! another with a strip of triangles between each two, and the strip is made so that rings of different counts meet in even
//! triangles (as a ring shrinks towards a pole it has fewer points, down to three, and a last fan closes it). Every edge ends up with
//! two faces, one each way. GPU-free.

use std::f32::consts::{PI, TAU};

use glam::{Affine3A, Vec2, Vec3};

/// Points and triangles, built up ring by ring.
#[derive(Default, Clone, Debug)]
pub struct Solid {
    pub pos: Vec<Vec3>,
    pub tris: Vec<[u32; 3]>,
}

impl Solid {
    pub fn add(&mut self, p: Vec3) -> u32 {
        self.pos.push(p);
        self.pos.len() as u32 - 1
    }

    /// Turns every triangle over.
    pub fn flip(&mut self) {
        for t in &mut self.tris {
            t.swap(1, 2);
        }
    }

    /// The volume it holds, from the triangles (negative when they face inwards; meaningless when it isn't closed).
    pub fn volume(&self) -> f64 {
        self.tris
            .iter()
            .map(|t| {
                let (a, b, c) = (self.pos[t[0] as usize].as_dvec3(), self.pos[t[1] as usize].as_dvec3(), self.pos[t[2] as usize].as_dvec3());
                a.dot(b.cross(c)) / 6.0
            })
            .sum()
    }

    /// This, with a copy of it for each of `copies` after the first (a mirror turns the triangles over, so they still face out). The
    /// first copy is the original and is taken as it is.
    pub fn with_copies(self, copies: &[Affine3A]) -> Solid {
        if copies.len() < 2 {
            return self;
        }
        let mut out = Solid { pos: Vec::with_capacity(self.pos.len() * copies.len()), tris: Vec::with_capacity(self.tris.len() * copies.len()) };
        for (k, m) in copies.iter().enumerate() {
            let base = out.pos.len() as u32;
            let mirrored = m.matrix3.determinant() < 0.0;
            out.pos.extend(self.pos.iter().map(|p| if k == 0 { *p } else { m.transform_point3(*p) }));
            out.tris.extend(self.tris.iter().map(|t| if mirrored && k > 0 { [t[0] + base, t[2] + base, t[1] + base] } else { [t[0] + base, t[1] + base, t[2] + base] }));
        }
        out
    }
}

/// A loop of points, one after another in the solid from `first`, each with how far round it is (`u`, from 0 up to a turn).
/// A single point is a pole.
#[derive(Clone, Debug)]
pub struct Ring {
    pub first: u32,
    pub u: Vec<f32>,
}

impl Ring {
    pub fn pole(s: &mut Solid, p: Vec3) -> Ring {
        Ring { first: s.add(p), u: vec![0.0] }
    }
}

/// Fills the strip between `a` and `b` with triangles. `b` comes after `a` as the surface goes on, and the triangles face the way a
/// surface does that runs from the ring `a` into `b` with both going round anticlockwise (right handed about the way it runs); `flip`
/// turns them over, for a surface that is laid on the other side of the first ring.
pub fn stitch(s: &mut Solid, a: &Ring, b: &Ring, flip: bool) {
    let (na, nb) = (a.u.len(), b.u.len());
    if na == 0 || nb == 0 {
        return;
    }
    // Start `b` at the point nearest round to where `a` starts, and put both on one line of angles.
    let j0 = (0..nb)
        .min_by(|&x, &y| {
            let d = |j: usize| {
                let e = (b.u[j] - a.u[0]).rem_euclid(TAU);
                e.min(TAU - e)
            };
            d(x).total_cmp(&d(y))
        })
        .unwrap();
    let shift = TAU * ((a.u[0] - b.u[j0]) / TAU).round();
    let ua = |k: usize| a.u[k % na] + TAU * (k / na) as f32;
    let ub = |m: usize| b.u[(j0 + m) % nb] + TAU * ((j0 + m) / nb) as f32 + shift;
    let ia = |k: usize| a.first + (k % na) as u32;
    let ib = |m: usize| b.first + ((j0 + m) % nb) as u32;
    let (mut i, mut j) = (0, 0);
    while i < na || j < nb {
        let advance_a = if j == nb { true } else if i == na { false } else { ua(i + 1) <= ub(j + 1) };
        let t = if advance_a {
            let t = [ia(i), ia(i + 1), ib(j)];
            i += 1;
            t
        } else {
            let t = [ia(i), ib(j + 1), ib(j)];
            j += 1;
            t
        };
        if t[0] != t[1] && t[1] != t[2] && t[0] != t[2] {
            s.tris.push(if flip { [t[0], t[2], t[1]] } else { t });
        }
    }
}

/// The fewest points round a profile with no corners (a round or flat tube): with fewer, a thin stretch of a tube drawn with a light touch
/// shows as a triangle or a square.
const ROUND_LEAST: usize = 8;

/// The shape of a tube's cross section, at a radius of one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Profile {
    Round,
    Square,
    /// A strap: wide and thin.
    Flat,
    Star,
    /// A leaf: wide, thin and pointed at both edges, so a tube laid on a surface runs out to nothing at its sides.
    Lens,
}

impl Profile {
    pub const ALL: [Profile; 5] = [Profile::Round, Profile::Square, Profile::Flat, Profile::Star, Profile::Lens];

    pub fn name(self) -> &'static str {
        match self {
            Profile::Round => "Round",
            Profile::Square => "Square",
            Profile::Flat => "Flat",
            Profile::Star => "Star",
            Profile::Lens => "Lens",
        }
    }

    pub fn tip(self) -> &'static str {
        match self {
            Profile::Round => "A round tube: hoses, ropes, fingers, branches",
            Profile::Square => "A square bar, turning with the twist",
            Profile::Flat => "A flat strap, wide and thin: ribbons, belts, straps, trim. The twist turns it about the curve",
            Profile::Star => "A five pointed star, for cables, piping and ornament",
            Profile::Lens => "A leaf: wide, thin and pointed at both edges, so a tube laid on the model blends into it. With Taper, one stroke is one clump of hair or fur",
        }
    }

    /// The corners of a polygon profile, anticlockwise, or none for the round one.
    fn corners(self) -> Option<Vec<Vec2>> {
        match self {
            Profile::Round => None,
            Profile::Square => Some(vec![Vec2::new(1.0, -1.0), Vec2::new(1.0, 1.0), Vec2::new(-1.0, 1.0), Vec2::new(-1.0, -1.0)]),
            Profile::Flat => Some(vec![Vec2::new(1.0, -0.22), Vec2::new(1.0, 0.22), Vec2::new(-1.0, 0.22), Vec2::new(-1.0, -0.22)]),
            Profile::Lens => Some(vec![
                Vec2::new(1.0, 0.0),
                Vec2::new(0.62, 0.17),
                Vec2::new(0.0, 0.27),
                Vec2::new(-0.62, 0.17),
                Vec2::new(-1.0, 0.0),
                Vec2::new(-0.62, -0.17),
                Vec2::new(0.0, -0.27),
                Vec2::new(0.62, -0.17),
            ]),
            Profile::Star => Some(
                (0..10)
                    .map(|k| {
                        let a = TAU * k as f32 / 10.0;
                        let r = if k % 2 == 0 { 1.0 } else { 0.45 };
                        Vec2::new(a.cos() * r, a.sin() * r)
                    })
                    .collect(),
            ),
        }
    }

    /// How long its outline is at a radius of one.
    pub fn perimeter(self) -> f32 {
        match self.corners() {
            None => TAU,
            Some(c) => (0..c.len()).map(|k| (c[(k + 1) % c.len()] - c[k]).length()).sum(),
        }
    }

    /// The fewest points a tube's ring of it is given: a profile with no corners stays round when the tube runs thin.
    pub fn least_ring(self) -> usize {
        self.corners().map_or(ROUND_LEAST, |c| c.len())
    }

    /// The fewest points a ring of it can have.
    pub fn least(self) -> usize {
        self.corners().map_or(3, |c| c.len())
    }

    /// `n` points round the outline an even step apart (a polygon keeps every corner, so `n` is at least its corner count), each with
    /// how far round the outline it is, from 0 to a turn.
    pub fn sample(self, n: usize) -> Vec<(Vec2, f32)> {
        let Some(c) = self.corners() else {
            let n = n.max(3);
            return (0..n)
                .map(|k| {
                    let u = TAU * k as f32 / n as f32;
                    (Vec2::new(u.cos(), u.sin()), u)
                })
                .collect();
        };
        let v = c.len();
        let n = n.max(v);
        let len: Vec<f32> = (0..v).map(|k| (c[(k + 1) % v] - c[k]).length()).collect();
        let total: f32 = len.iter().sum();
        // Each side gets its share of the points left over after the corners, the biggest remainders rounding up.
        let spare = (n - v) as f32;
        let want: Vec<f32> = len.iter().map(|l| spare * l / total).collect();
        let mut extra: Vec<usize> = want.iter().map(|w| w.floor() as usize).collect();
        let mut left = n - v - extra.iter().sum::<usize>();
        let mut order: Vec<usize> = (0..v).collect();
        order.sort_by(|&x, &y| (want[y] - want[y].floor()).total_cmp(&(want[x] - want[x].floor())));
        for &k in order.iter().cycle().take(left.min(v * 4)) {
            if left == 0 {
                break;
            }
            extra[k] += 1;
            left -= 1;
        }
        let mut out = Vec::with_capacity(n);
        let mut run = 0.0;
        for k in 0..v {
            let (a, b) = (c[k], c[(k + 1) % v]);
            for m in 0..=extra[k] {
                let t = m as f32 / (extra[k] + 1) as f32;
                out.push((a.lerp(b, t), TAU * (run + len[k] * t) / total));
            }
            run += len[k];
        }
        out
    }
}

/// How many points a ring `length` round has when the points are `step` apart, never fewer than `least`.
pub fn count_for(length: f32, step: f32, least: usize) -> usize {
    ((length / step).round() as usize).max(least)
}

/// One ring of a tube's surface: the profile at `scale`, turned `twist` about the way the tube runs, in the plane spanned by
/// `across` and `up` through `centre`.
pub fn profile_ring(s: &mut Solid, profile: Profile, n: usize, centre: Vec3, across: Vec3, up: Vec3, scale: f32, twist: f32) -> Ring {
    let (sin, cos) = twist.sin_cos();
    let first = s.pos.len() as u32;
    let mut u = Vec::with_capacity(n);
    for (p, at) in profile.sample(n) {
        let (x, y) = (p.x * cos - p.y * sin, p.x * sin + p.y * cos);
        s.pos.push(centre + (across * x + up * y) * scale);
        u.push(at);
    }
    Ring { first, u }
}

/// How a tube or lathe is closed at an end.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum End {
    /// A dome.
    Round,
    /// A flat cap.
    Flat,
    /// Left open.
    Open,
}

impl End {
    pub const ALL: [End; 3] = [End::Round, End::Flat, End::Open];

    pub fn name(self) -> &'static str {
        match self {
            End::Round => "Rounded",
            End::Flat => "Flat",
            End::Open => "Open",
        }
    }
}

/// What a cap needs to know about the ring it closes.
pub struct CapAt {
    pub ring: Ring,
    pub centre: Vec3,
    pub across: Vec3,
    pub up: Vec3,
    /// Which way is out of the end, a unit vector.
    pub out: Vec3,
    pub radius: f32,
    pub twist: f32,
}

/// Closes an end: a flat cap is rings the same shape, smaller and smaller, to a point at the middle; a rounded one is rings on a
/// dome. `last` is whether the surface runs on from the ring into the cap (the cap is after it), or the cap comes before it (flip).
/// `step` is the distance between the points.
pub fn cap(s: &mut Solid, at: &CapAt, end: End, profile: Profile, step: f32, last: bool) {
    let flip = !last;
    // An open end is left as it is, and a ring with no size is a point, with nothing to close.
    if end == End::Open || at.radius <= 0.0 {
        return;
    }
    let ring_step = step * 0.87;
    let rings = match end {
        End::Flat => ((at.radius / ring_step).round() as usize).max(1),
        _ => ((PI * 0.5 * at.radius / ring_step).ceil() as usize).max(1),
    };
    let mut prev = at.ring.clone();
    for j in 1..rings {
        let f = j as f32 / rings as f32;
        let (centre, scale) = match end {
            End::Flat => (at.centre, at.radius * (1.0 - f)),
            _ => {
                let phi = PI * 0.5 * f;
                (at.centre + at.out * (at.radius * phi.sin()), at.radius * phi.cos())
            }
        };
        let n = count_for(profile.perimeter() * scale, step, profile.least());
        let ring = profile_ring(s, profile, n, centre, at.across, at.up, scale, at.twist);
        stitch(s, &prev, &ring, flip);
        prev = ring;
    }
    let tip = match end {
        End::Flat => at.centre,
        _ => at.centre + at.out * at.radius,
    };
    let pole = Ring::pole(s, tip);
    stitch(s, &prev, &pole, flip);
}

/// Whether every edge of the triangles has exactly two faces, one running each way: a closed surface that faces one way.
#[cfg(test)]
pub fn is_closed(tris: &[[u32; 3]]) -> bool {
    let mut edges: std::collections::HashMap<(u32, u32), u32> = std::collections::HashMap::with_capacity(tris.len() * 3);
    for t in tris {
        for k in 0..3 {
            *edges.entry((t[k], t[(k + 1) % 3])).or_insert(0) += 1;
        }
    }
    edges.iter().all(|(&(a, b), &n)| n == 1 && edges.get(&(b, a)) == Some(&1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring_at(s: &mut Solid, n: usize, y: f32, r: f32) -> Ring {
        let first = s.pos.len() as u32;
        let mut u = Vec::new();
        for k in 0..n {
            let a = TAU * k as f32 / n as f32;
            s.add(Vec3::new(a.cos() * r, y, a.sin() * r));
            u.push(a);
        }
        Ring { first, u }
    }

    #[test]
    fn a_strip_between_rings_of_different_counts_uses_every_point_once_round() {
        for (na, nb) in [(8, 8), (8, 5), (5, 11), (3, 40), (40, 3), (6, 6)] {
            let mut s = Solid::default();
            let a = ring_at(&mut s, na, 0.0, 1.0);
            let b = ring_at(&mut s, nb, 1.0, 0.8);
            stitch(&mut s, &a, &b, false);
            assert_eq!(s.tris.len(), na + nb, "{na} to {nb}");
            // Every edge round each ring is used once, and the rungs twice (once each way).
            let mut dir = std::collections::HashMap::new();
            for t in &s.tris {
                for k in 0..3 {
                    *dir.entry((t[k], t[(k + 1) % 3])).or_insert(0) += 1;
                }
            }
            assert!(dir.values().all(|&n| n == 1), "an edge was used twice the same way ({na} to {nb})");
            for k in 0..na {
                assert!(dir.contains_key(&(a.first + k as u32, a.first + ((k + 1) % na) as u32)));
            }
            for k in 0..nb {
                assert!(dir.contains_key(&(b.first + ((k + 1) % nb) as u32, b.first + k as u32)));
            }
        }
    }

    #[test]
    fn a_pole_closes_a_ring_with_a_fan() {
        let mut s = Solid::default();
        let a = ring_at(&mut s, 7, 0.0, 1.0);
        let p = Ring::pole(&mut s, Vec3::new(0.0, 1.0, 0.0));
        stitch(&mut s, &a, &p, false);
        assert_eq!(s.tris.len(), 7);
        assert!(s.tris.iter().all(|t| t.contains(&p.first)));
    }

    #[test]
    fn profiles_have_the_points_asked_and_keep_their_corners() {
        for p in Profile::ALL {
            for n in [3usize, 4, 7, 10, 24, 33, 64] {
                let pts = p.sample(n);
                assert_eq!(pts.len(), n.max(p.least()), "{} at {n}", p.name());
                assert!(pts.windows(2).all(|w| w[1].1 > w[0].1), "{} isn't going round", p.name());
                assert!(pts.last().unwrap().1 < TAU);
            }
        }
        let sq = Profile::Square.sample(12);
        for corner in [Vec2::new(1.0, 1.0), Vec2::new(-1.0, 1.0), Vec2::new(-1.0, -1.0), Vec2::new(1.0, -1.0)] {
            assert!(sq.iter().any(|(p, _)| (*p - corner).length() < 1e-5));
        }
        // Even along a side.
        let flat = Profile::Flat.sample(40);
        let top: Vec<_> = flat.iter().filter(|(p, _)| (p.y - 0.22).abs() < 1e-5).collect();
        assert!(top.len() >= 15);
    }

    #[test]
    fn a_round_profile_is_a_circle() {
        for (p, _) in Profile::Round.sample(17) {
            assert!((p.length() - 1.0).abs() < 1e-5);
        }
        assert!((Profile::Round.perimeter() - TAU).abs() < 1e-5);
        assert!((Profile::Square.perimeter() - 8.0).abs() < 1e-4);
    }

    #[test]
    fn copies_of_a_solid_mirror_without_turning_inside_out() {
        let mut s = Solid::default();
        let a = ring_at(&mut s, 6, 0.0, 1.0);
        let b = ring_at(&mut s, 6, 1.0, 1.0);
        stitch(&mut s, &a, &b, false);
        let mirror = Affine3A::from_scale(Vec3::new(-1.0, 1.0, 1.0));
        let two = s.clone().with_copies(&[Affine3A::IDENTITY, mirror]);
        assert_eq!(two.tris.len(), s.tris.len() * 2);
        // The same side faces out in each: the normals of a triangle and of its mirror image agree after the mirror.
        let n = |s: &Solid, t: &[u32; 3]| (s.pos[t[1] as usize] - s.pos[t[0] as usize]).cross(s.pos[t[2] as usize] - s.pos[t[0] as usize]).normalize();
        for (k, t) in s.tris.iter().enumerate() {
            let mine = Vec3::new(-n(&s, t).x, n(&s, t).y, n(&s, t).z);
            let copy = n(&two, &two.tris[s.tris.len() + k]);
            assert!((mine - copy).length() < 1e-4);
        }
    }
}

/// How near to equilateral each triangle is, 1 for equilateral and towards 0 for a sliver (4 root 3 times the area over the sum of the
/// squared edges).
#[cfg(test)]
pub fn shapes(s: &Solid) -> Vec<f32> {
    s.tris
        .iter()
        .map(|t| {
            let (a, b, c) = (s.pos[t[0] as usize], s.pos[t[1] as usize], s.pos[t[2] as usize]);
            let area = (b - a).cross(c - a).length() * 0.5;
            let sum = (b - a).length_squared() + (c - b).length_squared() + (a - c).length_squared();
            if sum > 0.0 { 4.0 * 3f32.sqrt() * area / sum } else { 0.0 }
        })
        .collect()
}
