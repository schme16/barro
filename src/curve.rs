//! A curve through points you place, for the Tube and the Lathe: each point has a place, a radius and a twist, and the curve
//! between them is smooth (a centripetal Catmull-Rom, which doesn't loop or overshoot when the points are far apart on one side
//! and close on the other, as a pen's are). A point marked sharp is a corner: the curve arrives at it and leaves it in a straight
//! line's direction. `sample` turns it into points an even step apart along its length, the rings of a tube. GPU-free.

use glam::Vec3;

/// A point the curve goes through.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct CurvePt {
    pub p: Vec3,
    /// How far from the curve the tube reaches here (half its width).
    pub radius: f32,
    /// How far the profile is turned about the curve here, in radians.
    pub twist: f32,
    /// Put down on the clay, so it follows the clay when it's moved (a point in the air moves in the plane of the view).
    pub surface: bool,
    /// A corner rather than a smooth bend (the Lathe's, for a flat top or a rim).
    pub sharp: bool,
}

impl CurvePt {
    pub fn at(p: Vec3, radius: f32) -> CurvePt {
        CurvePt { p, radius, twist: 0.0, surface: false, sharp: false }
    }
}

/// A place along the curve.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Sample {
    pub p: Vec3,
    pub radius: f32,
    pub twist: f32,
}

/// The most points `sample` will put along a curve, so a tiny step on a long curve can't ask for the earth.
pub const MAX_SAMPLES: usize = 200_000;

fn lerp(a: Sample, b: Sample, t: f32) -> Sample {
    Sample { p: a.p.lerp(b.p, t), radius: a.radius + (b.radius - a.radius) * t, twist: a.twist + (b.twist - a.twist) * t }
}

/// The phantom point beyond an end (or a corner): the neighbour reflected through it, so the curve leaves in the chord's direction.
fn reflect(through: Vec3, other: Vec3) -> Vec3 {
    through * 2.0 - other
}

/// Uniform Catmull-Rom for a number (the radius, the twist), `u` from 0 to 1 between `v1` and `v2`.
fn smooth(v0: f32, v1: f32, v2: f32, v3: f32, u: f32) -> f32 {
    0.5 * (2.0 * v1 + (v2 - v0) * u + (2.0 * v0 - 5.0 * v1 + 4.0 * v2 - v3) * u * u + (3.0 * v1 - v0 - 3.0 * v2 + v3) * u * u * u)
}

/// A point of the centripetal Catmull-Rom through `p1` and `p2`, `u` from 0 to 1 (Barry and Goldman's pyramid).
fn centripetal(p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3, u: f32) -> Vec3 {
    let knot = |a: Vec3, b: Vec3| (a - b).length().sqrt().max(1e-4);
    let t0 = 0.0;
    let t1 = t0 + knot(p1, p0);
    let t2 = t1 + knot(p2, p1);
    let t3 = t2 + knot(p3, p2);
    let t = t1 + (t2 - t1) * u;
    let a1 = p0 * ((t1 - t) / (t1 - t0)) + p1 * ((t - t0) / (t1 - t0));
    let a2 = p1 * ((t2 - t) / (t2 - t1)) + p2 * ((t - t1) / (t2 - t1));
    let a3 = p2 * ((t3 - t) / (t3 - t2)) + p3 * ((t - t2) / (t3 - t2));
    let b1 = a1 * ((t2 - t) / (t2 - t0)) + a2 * ((t - t0) / (t2 - t0));
    let b2 = a2 * ((t3 - t) / (t3 - t1)) + a3 * ((t - t1) / (t3 - t1));
    b1 * ((t2 - t) / (t2 - t1)) + b2 * ((t - t1) / (t2 - t1))
}

/// The curve through `pts` finely: `per_unit` points to every unit of chord, at least `least` to each stretch between two points.
/// Each point comes with the index of the control point it starts at, and the corners are where `sharp` points sit.
fn dense(pts: &[CurvePt], per_unit: f32, least: usize) -> (Vec<Sample>, Vec<usize>, Vec<usize>) {
    let n = pts.len();
    let mut out: Vec<Sample> = Vec::new();
    let mut corners: Vec<usize> = Vec::new();
    let mut seg: Vec<usize> = Vec::new();
    for i in 0..n - 1 {
        let (a, b) = (&pts[i], &pts[i + 1]);
        let p0 = if i == 0 || a.sharp { reflect(a.p, b.p) } else { pts[i - 1].p };
        let p3 = if i + 2 >= n || b.sharp { reflect(b.p, a.p) } else { pts[i + 2].p };
        let r0 = if i == 0 || a.sharp { 2.0 * a.radius - b.radius } else { pts[i - 1].radius };
        let r3 = if i + 2 >= n || b.sharp { 2.0 * b.radius - a.radius } else { pts[i + 2].radius };
        let w0 = if i == 0 || a.sharp { 2.0 * a.twist - b.twist } else { pts[i - 1].twist };
        let w3 = if i + 2 >= n || b.sharp { 2.0 * b.twist - a.twist } else { pts[i + 2].twist };
        let steps = ((b.p - a.p).length() * per_unit).ceil().max(least as f32) as usize;
        let steps = steps.min(MAX_SAMPLES / n.max(1) + 1);
        for k in 0..steps {
            let u = k as f32 / steps as f32;
            if k == 0 && (i == 0 || a.sharp) {
                corners.push(out.len());
            }
            seg.push(i);
            out.push(Sample { p: centripetal(p0, a.p, b.p, p3, u), radius: smooth(r0, a.radius, b.radius, r3, u).max(0.0), twist: smooth(w0, a.twist, b.twist, w3, u) });
        }
    }
    let last = pts[n - 1];
    corners.push(out.len());
    seg.push(n - 2);
    out.push(Sample { p: last.p, radius: last.radius.max(0.0), twist: last.twist });
    (out, corners, seg)
}

/// The curve through `pts` as a polyline for drawing and picking, `steps` points to each stretch between two control points, each
/// with the number of the stretch it is in.
pub fn polyline(pts: &[CurvePt], steps: usize) -> Vec<(Vec3, usize)> {
    if pts.len() < 2 {
        return pts.iter().map(|c| (c.p, 0)).collect();
    }
    let (d, _, seg) = dense(pts, 0.0, steps.max(1));
    d.iter().zip(seg).map(|(s, i)| (s.p, i)).collect()
}

/// The length of the curve through `pts`, more or less (a fine polyline along it).
pub fn length(pts: &[CurvePt]) -> f32 {
    if pts.len() < 2 {
        return 0.0;
    }
    let (d, _, _) = dense(pts, 4.0, 8);
    d.windows(2).map(|w| (w[1].p - w[0].p).length()).sum()
}

/// The curve through `pts` as points `step` apart along it (a little less or more, so that the ends and the corners come out
/// exactly). Few points, or all of them in one place, give none. Here `radius` is the control points' radius as the curve passes.
pub fn sample(pts: &[CurvePt], step: f32) -> Vec<Sample> {
    if pts.len() < 2 || !(step > 0.0) {
        return Vec::new();
    }
    // Fine enough that the chords are well under a step.
    let (d, corners, _) = dense(pts, 2.0 / step, 8);
    let mut acc = Vec::with_capacity(d.len());
    let mut s = 0.0;
    acc.push(0.0f32);
    for w in d.windows(2) {
        s += (w[1].p - w[0].p).length();
        acc.push(s);
    }
    if s < step * 1e-3 || s < 1e-9 {
        return Vec::new();
    }
    let mut out: Vec<Sample> = Vec::new();
    // Corners come from the dense run's own marks (the start of each stretch whose start is sharp, and the ends).
    let mut marks: Vec<usize> = corners.into_iter().filter(|c| *c < d.len()).collect();
    marks.dedup();
    if marks.first() != Some(&0) {
        marks.insert(0, 0);
    }
    if marks.last() != Some(&(d.len() - 1)) {
        marks.push(d.len() - 1);
    }
    for pair in marks.windows(2) {
        let (a, b) = (acc[pair[0]], acc[pair[1]]);
        let len = b - a;
        if len <= 0.0 {
            continue;
        }
        let k = ((len / step).round() as usize).clamp(1, MAX_SAMPLES);
        for j in 0..=k {
            if j == 0 && !out.is_empty() {
                continue;
            }
            let target = if j == k { b } else { a + len * j as f32 / k as f32 };
            let i = acc.partition_point(|&x| x <= target).saturating_sub(1).min(d.len() - 2);
            let (s0, s1) = (acc[i], acc[i + 1]);
            let t = if s1 > s0 { ((target - s0) / (s1 - s0)).clamp(0.0, 1.0) } else { 0.0 };
            out.push(lerp(d[i], d[i + 1], t));
            if out.len() > MAX_SAMPLES {
                return out;
            }
        }
    }
    out
}

/// The way the curve runs at each sample, a unit vector (the chord across its neighbours, one-sided at the ends).
pub fn tangents(s: &[Sample]) -> Vec<Vec3> {
    let n = s.len();
    (0..n)
        .map(|i| {
            let (a, b) = (s[i.saturating_sub(1)].p, s[(i + 1).min(n - 1)].p);
            (b - a).try_normalize().unwrap_or(Vec3::X)
        })
        .collect()
}

/// A frame at each sample that doesn't spin as it goes: `(tangent, normal, binormal)`, right-handed (normal x binormal = tangent),
/// from the double reflection method. The first normal is the one nearest `hint`.
pub fn frames(s: &[Sample], hint: Vec3) -> Vec<(Vec3, Vec3, Vec3)> {
    let t = tangents(s);
    let n = s.len();
    let mut out = Vec::with_capacity(n);
    if n == 0 {
        return out;
    }
    let mut hint = hint.try_normalize().unwrap_or(Vec3::Y);
    if hint.cross(t[0]).length_squared() < 1e-4 {
        hint = t[0].any_orthonormal_vector();
    }
    let n0 = (hint - t[0] * hint.dot(t[0])).normalize();
    let mut normal = n0;
    out.push((t[0], normal, t[0].cross(normal)));
    for i in 0..n - 1 {
        // Reflect the frame across the plane halfway between this sample and the next, then across the plane that lines the
        // reflected tangent up with the next one.
        let v1 = s[i + 1].p - s[i].p;
        let c1 = v1.length_squared();
        if c1 < 1e-20 {
            out.push((t[i + 1], normal, t[i + 1].cross(normal)));
            continue;
        }
        let r_l = normal - v1 * (2.0 / c1 * v1.dot(normal));
        let t_l = t[i] - v1 * (2.0 / c1 * v1.dot(t[i]));
        let v2 = t[i + 1] - t_l;
        let c2 = v2.length_squared();
        normal = if c2 < 1e-20 { r_l } else { r_l - v2 * (2.0 / c2 * v2.dot(r_l)) };
        // Keep it exactly square to the tangent, whatever rounding did.
        normal = (normal - t[i + 1] * normal.dot(t[i + 1])).try_normalize().unwrap_or(r_l);
        out.push((t[i + 1], normal, t[i + 1].cross(normal)));
    }
    out
}

/// Where the curve is nearest to `q`, as the sample index and the distance, for picking it with a pointer (the points are in any space
/// the caller likes, such as the view's).
pub fn nearest_on_polyline(poly: &[glam::Vec2], q: glam::Vec2) -> Option<(usize, f32, f32)> {
    let mut best: Option<(usize, f32, f32)> = None;
    for (i, w) in poly.windows(2).enumerate() {
        let (a, b) = (w[0], w[1]);
        let ab = b - a;
        let len2 = ab.length_squared();
        let t = if len2 > 1e-12 { ((q - a).dot(ab) / len2).clamp(0.0, 1.0) } else { 0.0 };
        let d = (a + ab * t - q).length();
        if best.is_none_or(|(_, bd, _)| d < bd) {
            best = Some((i, d, t));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(n: usize) -> Vec<CurvePt> {
        (0..n).map(|i| CurvePt::at(Vec3::new(i as f32, 0.0, 0.0), 0.2)).collect()
    }

    #[test]
    fn a_straight_line_is_sampled_evenly_to_both_ends() {
        let s = sample(&line(5), 0.25);
        assert_eq!(s.first().unwrap().p, Vec3::ZERO);
        assert!((s.last().unwrap().p - Vec3::new(4.0, 0.0, 0.0)).length() < 1e-4);
        assert_eq!(s.len(), 17);
        for w in s.windows(2) {
            assert!(((w[1].p - w[0].p).length() - 0.25).abs() < 1e-3);
        }
    }

    #[test]
    fn the_curve_goes_through_each_point_and_radius_follows_them() {
        let mut pts = vec![CurvePt::at(Vec3::ZERO, 0.1), CurvePt::at(Vec3::new(1.0, 1.0, 0.0), 0.3), CurvePt::at(Vec3::new(3.0, 0.0, 1.0), 0.2), CurvePt::at(Vec3::new(4.0, 2.0, 0.0), 0.05)];
        pts[2].twist = 1.0;
        let s = sample(&pts, 0.01);
        for p in &pts {
            let near = s.iter().min_by(|a, b| (a.p - p.p).length().total_cmp(&(b.p - p.p).length())).unwrap();
            assert!((near.p - p.p).length() < 0.02, "{:?} is {} from the curve", p.p, (near.p - p.p).length());
            assert!((near.radius - p.radius).abs() < 0.02);
            assert!((near.twist - p.twist).abs() < 0.05);
        }
    }

    #[test]
    fn a_corner_is_a_sample_and_the_curve_does_not_round_it() {
        let mut pts = vec![CurvePt::at(Vec3::new(0.0, 0.0, 0.0), 0.1), CurvePt::at(Vec3::new(1.0, 0.0, 0.0), 0.1), CurvePt::at(Vec3::new(1.0, 1.0, 0.0), 0.1)];
        pts[1].sharp = true;
        let s = sample(&pts, 0.3);
        assert!(s.iter().any(|x| (x.p - pts[1].p).length() < 1e-4), "no sample at the corner");
        // Straight to the corner: with a chord this short the curve leaves its line only a little.
        assert!(s.iter().all(|x| x.p.y.abs() < 1e-3 || x.p.x > 0.999), "the curve cut the corner");
    }

    #[test]
    fn few_points_or_one_place_give_nothing() {
        assert!(sample(&line(1), 0.1).is_empty());
        let same = vec![CurvePt::at(Vec3::ONE, 0.1), CurvePt::at(Vec3::ONE, 0.1)];
        assert!(sample(&same, 0.1).is_empty());
        assert!(sample(&line(3), 0.0).is_empty());
    }

    #[test]
    fn frames_are_square_and_do_not_spin_on_a_straight_run() {
        let s = sample(&line(4), 0.2);
        let f = frames(&s, Vec3::Y);
        for (t, n, b) in &f {
            assert!((t.dot(*n)).abs() < 1e-4 && (t.dot(*b)).abs() < 1e-4 && (n.dot(*b)).abs() < 1e-4);
            assert!((n.cross(*b) - *t).length() < 1e-3);
            assert!((*n - f[0].1).length() < 1e-3);
        }
    }

    #[test]
    fn frames_along_a_bend_stay_square_and_close_to_the_last() {
        let pts: Vec<CurvePt> = (0..20).map(|i| {
            let a = i as f32 * 0.3;
            CurvePt::at(Vec3::new(a.cos() * 2.0, a * 0.4, a.sin() * 2.0), 0.1)
        }).collect();
        let s = sample(&pts, 0.1);
        let f = frames(&s, Vec3::Y);
        for w in f.windows(2) {
            assert!((w[0].1 - w[1].1).length() < 0.2, "the frame jumped");
            assert!((w[1].1.cross(w[1].2) - w[1].0).length() < 1e-3);
        }
    }

    #[test]
    fn nearest_point_on_a_polyline() {
        let poly = [glam::Vec2::new(0.0, 0.0), glam::Vec2::new(10.0, 0.0), glam::Vec2::new(10.0, 10.0)];
        let (i, d, t) = nearest_on_polyline(&poly, glam::Vec2::new(4.0, 3.0)).unwrap();
        assert_eq!(i, 0);
        assert!((d - 3.0).abs() < 1e-4 && (t - 0.4).abs() < 1e-4);
        let (i, _, _) = nearest_on_polyline(&poly, glam::Vec2::new(12.0, 6.0)).unwrap();
        assert_eq!(i, 1);
    }
}
