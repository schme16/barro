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
    /// A corner of the curve (a sharp point), where it turns without rounding.
    pub corner: bool,
}

/// The most points `sample` will put along a curve, so a tiny step on a long curve can't ask for the earth.
pub const MAX_SAMPLES: usize = 200_000;

fn lerp(a: Sample, b: Sample, t: f32) -> Sample {
    Sample { p: a.p.lerp(b.p, t), radius: a.radius + (b.radius - a.radius) * t, twist: a.twist + (b.twist - a.twist) * t, corner: false }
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
/// Each point comes with the index of the control point it starts at, and the corners are where `sharp` points sit. A `closed` curve
/// goes on from the last point back to the first, and its last sample is the first again.
fn dense(pts: &[CurvePt], per_unit: f32, least: usize, closed: bool) -> (Vec<Sample>, Vec<usize>, Vec<usize>) {
    let n = pts.len();
    let mut out: Vec<Sample> = Vec::new();
    let mut corners: Vec<usize> = Vec::new();
    let mut seg: Vec<usize> = Vec::new();
    let stretches = if closed { n } else { n - 1 };
    for i in 0..stretches {
        let (a, b) = (&pts[i], &pts[(i + 1) % n]);
        let open_start = !closed && i == 0;
        let open_end = !closed && i + 2 >= n;
        let before = &pts[(i + n - 1) % n];
        let after = &pts[(i + 2) % n];
        let p0 = if open_start || a.sharp { reflect(a.p, b.p) } else { before.p };
        let p3 = if open_end || b.sharp { reflect(b.p, a.p) } else { after.p };
        let r0 = if open_start || a.sharp { 2.0 * a.radius - b.radius } else { before.radius };
        let r3 = if open_end || b.sharp { 2.0 * b.radius - a.radius } else { after.radius };
        let w0 = if open_start || a.sharp { 2.0 * a.twist - b.twist } else { before.twist };
        let w3 = if open_end || b.sharp { 2.0 * b.twist - a.twist } else { after.twist };
        let steps = ((b.p - a.p).length() * per_unit).ceil().max(least as f32) as usize;
        let steps = steps.min(MAX_SAMPLES / n.max(1) + 1);
        for k in 0..steps {
            let u = k as f32 / steps as f32;
            if k == 0 && (open_start || a.sharp) {
                corners.push(out.len());
            }
            seg.push(i);
            out.push(Sample { p: centripetal(p0, a.p, b.p, p3, u), radius: smooth(r0, a.radius, b.radius, r3, u).max(0.0), twist: smooth(w0, a.twist, b.twist, w3, u), corner: false });
        }
    }
    let last = if closed { pts[0] } else { pts[n - 1] };
    corners.push(out.len());
    seg.push(stretches - 1);
    out.push(Sample { p: last.p, radius: last.radius.max(0.0), twist: last.twist, corner: false });
    (out, corners, seg)
}

/// The curve through `pts` as a polyline for drawing and picking, `steps` points to each stretch between two control points, each
/// with the number of the stretch it is in. A `closed` curve has a stretch from the last point back to the first.
pub fn polyline(pts: &[CurvePt], steps: usize, closed: bool) -> Vec<(Vec3, usize)> {
    if pts.len() < 2 {
        return pts.iter().map(|c| (c.p, 0)).collect();
    }
    let (d, _, seg) = dense(pts, 0.0, steps.max(1), closed && pts.len() > 2);
    d.iter().zip(seg).map(|(s, i)| (s.p, i)).collect()
}

/// The length of the curve through `pts`, more or less (a fine polyline along it).
pub fn length(pts: &[CurvePt], closed: bool) -> f32 {
    if pts.len() < 2 {
        return 0.0;
    }
    let (d, _, _) = dense(pts, 4.0, 8, closed);
    d.windows(2).map(|w| (w[1].p - w[0].p).length()).sum()
}

/// The curve through `pts` as points `step` apart along it (a little less or more, so that the ends and the corners come out
/// exactly). Few points, or all of them in one place, give none. Here `radius` is the control points' radius as the curve passes.
pub fn sample(pts: &[CurvePt], step: f32) -> Vec<Sample> {
    sample_curve(pts, step, false)
}

/// The same for a curve that closes on itself: the last point goes back to the first, and the first sample isn't repeated at the end.
pub fn sample_loop(pts: &[CurvePt], step: f32) -> Vec<Sample> {
    if pts.len() < 3 {
        return Vec::new();
    }
    let mut s = sample_curve(pts, step, true);
    s.pop();
    s
}

fn sample_curve(pts: &[CurvePt], step: f32, closed: bool) -> Vec<Sample> {
    if pts.len() < 2 || !(step > 0.0) {
        return Vec::new();
    }
    // Fine enough that the chords are well under a step.
    let (d, corners, _) = dense(pts, 2.0 / step, 8, closed);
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
        // A mark that isn't the end of the curve is a corner.
        if pair[1] != d.len() - 1 && let Some(l) = out.last_mut() {
            l.corner = true;
        }
    }
    if closed && pts[0].sharp && let Some(f) = out.first_mut() {
        f.corner = true;
    }
    out
}

/// The way the curve runs at each sample, a unit vector (the chord across its neighbours, one-sided at the ends).
pub fn tangents(s: &[Sample]) -> Vec<Vec3> {
    tangents_of(s, false)
}

fn tangents_of(s: &[Sample], closed: bool) -> Vec<Vec3> {
    let n = s.len();
    (0..n)
        .map(|i| {
            let (a, b) = if closed { (s[(i + n - 1) % n].p, s[(i + 1) % n].p) } else { (s[i.saturating_sub(1)].p, s[(i + 1).min(n - 1)].p) };
            (b - a).try_normalize().unwrap_or(Vec3::X)
        })
        .collect()
}

/// A frame at each sample that doesn't spin as it goes: `(tangent, normal, binormal)`, right-handed (normal x binormal = tangent),
/// from the double reflection method. The first normal is the one nearest `hint`.
pub fn frames(s: &[Sample], hint: Vec3) -> Vec<(Vec3, Vec3, Vec3)> {
    frames_of(s, hint, false).0
}

/// The frames of a curve that closes on itself, and how far the last hop back to the start leaves the frame turned about the curve, in
/// radians. A frame carried round a loop comes back turned a little (more on a bent loop), so a tube that is let go round it has a step
/// at the seam; turning the profile by minus that, a little more at each sample, closes the seam.
pub fn frames_loop(s: &[Sample], hint: Vec3) -> (Vec<(Vec3, Vec3, Vec3)>, f32) {
    frames_of(s, hint, true)
}

fn frames_of(s: &[Sample], hint: Vec3, closed: bool) -> (Vec<(Vec3, Vec3, Vec3)>, f32) {
    let t = tangents_of(s, closed);
    let n = s.len();
    let mut out = Vec::with_capacity(n);
    if n == 0 {
        return (out, 0.0);
    }
    let mut hint = hint.try_normalize().unwrap_or(Vec3::Y);
    if hint.cross(t[0]).length_squared() < 1e-4 {
        hint = t[0].any_orthonormal_vector();
    }
    let n0 = (hint - t[0] * hint.dot(t[0])).normalize();
    let mut normal = n0;
    out.push((t[0], normal, t[0].cross(normal)));
    // Carries the frame from sample `i` to the one after it (the first again, round a loop).
    let carry = |i: usize, normal: Vec3| -> Vec3 {
        let j = (i + 1) % n;
        let v1 = s[j].p - s[i].p;
        let c1 = v1.length_squared();
        if c1 < 1e-20 {
            return normal;
        }
        // Reflect the frame across the plane halfway between this sample and the next, then across the plane that lines the
        // reflected tangent up with the next one.
        let r_l = normal - v1 * (2.0 / c1 * v1.dot(normal));
        let t_l = t[i] - v1 * (2.0 / c1 * v1.dot(t[i]));
        let v2 = t[j] - t_l;
        let c2 = v2.length_squared();
        let next = if c2 < 1e-20 { r_l } else { r_l - v2 * (2.0 / c2 * v2.dot(r_l)) };
        // Keep it exactly square to the tangent, whatever rounding did.
        (next - t[j] * next.dot(t[j])).try_normalize().unwrap_or(r_l)
    };
    for i in 0..n - 1 {
        normal = carry(i, normal);
        out.push((t[i + 1], normal, t[i + 1].cross(normal)));
    }
    let turned = if closed {
        let back = carry(n - 1, normal);
        let b0 = t[0].cross(n0);
        back.dot(b0).atan2(back.dot(n0))
    } else {
        0.0
    };
    (out, turned)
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

    fn ring(n: usize, big: f32) -> Vec<CurvePt> {
        (0..n)
            .map(|i| {
                let a = std::f32::consts::TAU * i as f32 / n as f32;
                CurvePt::at(Vec3::new(a.cos() * big, 0.0, a.sin() * big), 0.1)
            })
            .collect()
    }

    #[test]
    fn a_loop_is_sampled_evenly_all_the_way_round_with_no_repeat_at_the_seam() {
        let s = sample_loop(&ring(7, 2.0), 0.2);
        let circle = std::f32::consts::TAU * 2.0;
        assert!((s.len() as f32 - circle / 0.2).abs() < 3.0, "{} samples", s.len());
        // Every gap is about a step, the one back to the start included.
        for i in 0..s.len() {
            let gap = (s[(i + 1) % s.len()].p - s[i].p).length();
            assert!((gap - 0.2).abs() < 0.03, "gap {i} is {gap}");
        }
        assert!(sample_loop(&ring(2, 2.0), 0.2).is_empty());
    }

    #[test]
    fn a_loop_through_a_corner_keeps_it_and_the_seam_is_smooth_without_one() {
        let mut pts = ring(6, 2.0);
        pts[3].sharp = true;
        let s = sample_loop(&pts, 0.2);
        assert_eq!(s.iter().filter(|x| x.corner).count(), 1);
        assert!(s.iter().any(|x| x.corner && (x.p - pts[3].p).length() < 1e-4));
        // With no corner the curve leaves the first point the way it arrived: the chord across the seam runs along the tangent.
        let s = sample_loop(&ring(8, 2.0), 0.1);
        let t = tangents_of(&s, true);
        assert!(t[0].dot(t[s.len() - 1]) > 0.99, "a kink at the seam");
    }

    #[test]
    fn a_flat_loop_brings_the_frame_back_unturned_and_a_climbing_one_does_not() {
        let (f, turned) = frames_loop(&sample_loop(&ring(8, 2.0), 0.1), Vec3::Y);
        assert!(turned.abs() < 1e-3, "{turned}");
        assert!((f[0].1 - Vec3::Y).length() < 1e-3);
        let bent: Vec<CurvePt> = (0..10)
            .map(|i| {
                let a = std::f32::consts::TAU * i as f32 / 10.0;
                CurvePt::at(Vec3::new(a.cos() * 2.0, (a * 2.0).sin() * 0.9, a.sin() * 2.0 + a.cos() * 0.8), 0.1)
            })
            .collect();
        let (_, turned) = frames_loop(&sample_loop(&bent, 0.1), Vec3::Y);
        assert!(turned.abs() > 0.05, "{turned}");
    }

    #[test]
    fn a_closed_polyline_has_a_stretch_back_to_the_first_point() {
        let open = polyline(&ring(5, 2.0), 4, false);
        let shut = polyline(&ring(5, 2.0), 4, true);
        assert_eq!(open.len(), 4 * 4 + 1);
        assert_eq!(shut.len(), 5 * 4 + 1);
        assert_eq!(shut.last().unwrap().1, 4);
        assert!((shut.last().unwrap().0 - shut[0].0).length() < 1e-4);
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
