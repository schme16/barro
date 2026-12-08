//! The Tube: a surface of even triangles round a curve, with a radius and a twist at each point of it, a profile (round, square, flat,
//! star) and each end closed with a dome, a flat cap or left open. The curve is `curve.rs` and the rings and strips of triangles
//! are `rings.rs`; this puts them together. GPU-free, and quick: a 200 point tube is built in a few milliseconds.

use glam::Vec3;

use crate::curve::{self, CurvePt};
use crate::rings::{self, CapAt, End, Profile, Ring, Solid};

/// What a tube is like besides its curve.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Params {
    pub profile: Profile,
    /// How many points go round the thickest part of it; the triangles are as big everywhere else.
    pub detail: u32,
    pub start: End,
    pub end: End,
    /// Which way is up for the first frame (the profile's thin side is across it), so a flat tube lies the same way each time.
    pub up: Vec3,
    /// The curve goes round and meets itself: a ring (a torus, a bangle), with no ends to close.
    pub closed: bool,
    /// How much the tube narrows along its length, 0 (not at all) to 1 (to a point at the far end): one stroke of a lens profile is then a clump of hair.
    pub taper: f32,
}

impl Default for Params {
    fn default() -> Params {
        Params { profile: Profile::Round, detail: 24, start: End::Round, end: End::Round, up: Vec3::Y, closed: false, taper: 0.0 }
    }
}

/// The most triangles a tube is let to ask for.
pub const MAX_TRIS: usize = 4_000_000;

/// The radius a tube of `taper` has a fraction `along` (0 to 1) of the way down its length, for a point whose own radius is `radius`: all of it with no taper, and with taper 1 it
/// narrows to nothing at the end, a little fuller than a cone so the sides bulge as a leaf's do.
pub fn tapered(radius: f32, taper: f32, along: f32) -> f32 {
    radius * (1.0 - taper.clamp(0.0, 1.0) * (1.0 - (1.0 - along.clamp(0.0, 1.0)).powf(0.85)))
}

/// The `up` for a tube that lies on a surface: the profile's wide way is across the surface, so its thin way is along `normal`. `first` and `second` are the curve's first two points
/// (which give the way it runs); `fallback` is used when they, or the normal, don't give a way.
pub fn laid_up(first: Vec3, second: Vec3, normal: Vec3, fallback: Vec3) -> Vec3 {
    (second - first).cross(normal).try_normalize().unwrap_or(fallback)
}

/// The size the triangles come out, for a curve with these points: the edge the thickest ring's points are apart.
pub fn edge_for(pts: &[CurvePt], p: &Params) -> f32 {
    let widest = pts.iter().map(|c| c.radius).fold(0.0f32, f32::max);
    p.profile.perimeter() * widest / p.detail.max(3) as f32
}

/// Stretches a ring across a corner of the curve (where it turns without rounding), so the tube is as thick through the bend as along
/// its sides: the ring is square to the way the tube runs on average, which a turn of the curve makes thin on the inside.
fn mitre(s: &mut Solid, ring: &Ring, centre: Vec3, t: Vec3, d0: Vec3, d1: Vec3) {
    let turn = d1 - d0;
    let turn = (turn - t * turn.dot(t)).try_normalize();
    let cos = d0.dot(t).abs().max(0.4);
    let Some(turn) = turn else { return };
    if ring.u.len() < 3 {
        return;
    }
    let grow = 1.0 / cos - 1.0;
    for k in 0..ring.u.len() {
        let p = &mut s.pos[ring.first as usize + k];
        let v = *p - centre;
        *p += turn * (v.dot(turn) * grow);
    }
}

/// The tube round `pts`, or why there isn't one.
pub fn build(pts: &[CurvePt], p: &Params) -> Result<Solid, String> {
    let closed = p.closed && pts.len() >= 3;
    if pts.len() < 2 {
        return Err("a tube needs two points".to_string());
    }
    let widest = pts.iter().map(|c| c.radius).fold(0.0f32, f32::max);
    if !(widest > 1e-6) {
        return Err("the radius is nothing".to_string());
    }
    let edge = edge_for(pts, p);
    let ring_step = edge * 0.87;
    let length = curve::length(pts, closed);
    let guess = (length / ring_step) * p.detail as f32 * 2.0;
    if guess > MAX_TRIS as f32 {
        return Err("that is more triangles than a tube can have (turn the detail down, or make the radius bigger)".to_string());
    }
    let samples = if closed { curve::sample_loop(pts, ring_step) } else { curve::sample(pts, ring_step) };
    if samples.len() < if closed { 3 } else { 2 } {
        return Err("the points are all in one place".to_string());
    }
    let n = samples.len();
    // The radius at each sample, narrowed along the curve's length by the taper (the curve's own radii are kept as the most it has).
    let radii: Vec<f32> = if p.taper > 0.0 && !closed {
        let mut run = vec![0.0f32; n];
        for i in 1..n {
            run[i] = run[i - 1] + samples[i].p.distance(samples[i - 1].p);
        }
        let total = run[n - 1].max(1e-9);
        (0..n).map(|i| tapered(samples[i].radius, p.taper, run[i] / total)).collect()
    } else {
        samples.iter().map(|s| s.radius).collect()
    };
    // Round a ring the frame comes back turned; the profile is turned back a little at each sample so the seam closes.
    let (frames, turned) = if closed { curve::frames_loop(&samples, p.up) } else { (curve::frames(&samples, p.up), 0.0) };
    let mut s = Solid::default();
    let mut rings: Vec<Ring> = Vec::with_capacity(n);
    for (i, (smp, (t, across, up))) in samples.iter().zip(&frames).enumerate() {
        // A ring too small for three points is a point.
        let radius = radii[i];
        let ring = if radius * p.profile.perimeter() < edge * 0.25 {
            Ring::pole(&mut s, smp.p)
        } else {
            let count = rings::count_for(p.profile.perimeter() * radius, edge, p.profile.least_ring());
            let twist = smp.twist - turned * i as f32 / n as f32;
            rings::profile_ring(&mut s, p.profile, count, smp.p, *across, *up, radius, twist)
        };
        if smp.corner {
            let (before, after) = (samples[(i + n - 1) % n].p, samples[(i + 1) % n].p);
            let (first, last) = (i == 0 && !closed, i == n - 1 && !closed);
            if !first && !last && let (Some(d0), Some(d1)) = ((smp.p - before).try_normalize(), (after - smp.p).try_normalize()) {
                mitre(&mut s, &ring, smp.p, *t, d0, d1);
            }
        }
        rings.push(ring);
    }
    for w in rings.windows(2) {
        rings::stitch(&mut s, &w[0], &w[1], false);
    }
    if closed {
        rings::stitch(&mut s, &rings[n - 1], &rings[0], false);
    } else {
        let last = n - 1;
        let ends = [(0usize, p.start, false, -1.0f32), (last, p.end, true, 1.0f32)];
        for (i, end, after, sign) in ends {
            let (t, across, up) = frames[i];
            let r = radii[i];
            // A ring that is a point has nothing to close.
            if rings[i].u.len() < 3 || r * p.profile.perimeter() < edge * 0.25 {
                continue;
            }
            let at = CapAt { ring: rings[i].clone(), centre: samples[i].p, across, up, out: t * sign, radius: r, twist: samples[i].twist };
            rings::cap(&mut s, &at, end, p.profile, edge, after);
        }
    }
    if s.tris.len() > MAX_TRIS {
        return Err("that is more triangles than a tube can have".to_string());
    }
    // A tube that doubled back through itself, or whose ends are open, is left as it came; a closed one that faces in is turned out.
    if (closed || (p.start != End::Open && p.end != End::Open)) && s.volume() < 0.0 {
        s.flip();
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rings::is_closed;

    fn pts(n: usize, r: f32) -> Vec<CurvePt> {
        (0..n)
            .map(|i| {
                let a = i as f32 * 0.25;
                CurvePt::at(Vec3::new(a.cos() * 3.0, i as f32 * 0.12, a.sin() * 3.0), r)
            })
            .collect()
    }

    /// The edge lengths: the mean, and the longest over the mean.
    fn edges(s: &Solid) -> (f32, f32) {
        let mut all = Vec::new();
        for t in &s.tris {
            for k in 0..3 {
                all.push((s.pos[t[k] as usize] - s.pos[t[(k + 1) % 3] as usize]).length());
            }
        }
        let mean = all.iter().sum::<f32>() / all.len() as f32;
        (mean, all.iter().cloned().fold(0.0, f32::max) / mean)
    }

    #[test]
    fn every_profile_and_end_makes_a_closed_surface_facing_out() {
        for profile in Profile::ALL {
            for start in [End::Round, End::Flat] {
                for end in [End::Round, End::Flat] {
                    let mut c = pts(30, 0.3);
                    c[10].radius = 0.5;
                    c[20].twist = 2.0;
                    let s = build(&c, &Params { profile, start, end, detail: 16, ..Params::default() }).unwrap();
                    assert!(is_closed(&s.tris), "{} {:?} {:?} is not closed", profile.name(), start, end);
                    assert!(s.volume() > 0.0, "{} {:?} {:?} faces in", profile.name(), start, end);
                    let (_, longest) = edges(&s);
                    assert!(longest < 4.5, "{} {:?} {:?} has an edge {longest} times the mean", profile.name(), start, end);
                }
            }
        }
    }

    #[test]
    fn a_tube_is_a_closed_manifold_of_the_right_kind() {
        let s = build(&pts(30, 0.3), &Params::default()).unwrap();
        let (mut edge_count, mut seen) = (0, std::collections::HashSet::new());
        for t in &s.tris {
            for k in 0..3 {
                let (a, b) = (t[k].min(t[(k + 1) % 3]), t[k].max(t[(k + 1) % 3]));
                if seen.insert((a, b)) {
                    edge_count += 1;
                }
            }
        }
        // A sphere's Euler number: V - E + F = 2.
        assert_eq!(s.pos.len() as i64 - edge_count as i64 + s.tris.len() as i64, 2);
        // No point is left over.
        let used: std::collections::HashSet<u32> = s.tris.iter().flatten().copied().collect();
        assert_eq!(used.len(), s.pos.len());
    }

    #[test]
    fn the_triangles_are_even_where_the_radius_changes() {
        let mut c = pts(40, 0.1);
        for (i, p) in c.iter_mut().enumerate() {
            p.radius = 0.1 + 0.4 * (i as f32 / 39.0);
        }
        let s = build(&c, &Params { detail: 24, ..Params::default() }).unwrap();
        let (mean, longest) = edges(&s);
        assert!(longest < 3.5, "longest {longest} times the mean {mean}");
        assert!(is_closed(&s.tris));
    }

    #[test]
    fn the_triangles_are_close_to_equilateral() {
        let mut c = pts(40, 0.1);
        for (i, p) in c.iter_mut().enumerate() {
            p.radius = 0.1 + 0.4 * (i as f32 / 39.0);
        }
        for profile in [Profile::Round, Profile::Square] {
            let s = build(&c, &Params { detail: 24, profile, ..Params::default() }).unwrap();
            let mut q = crate::rings::shapes(&s);
            q.sort_by(f32::total_cmp);
            let mean = q.iter().sum::<f32>() / q.len() as f32;
            println!("{}: {} triangles, mean {mean:.2}, worst 1% {:.2}, worst {:.2}", profile.name(), q.len(), q[q.len() / 100], q[0]);
            assert!(mean > 0.75, "{} mean {mean}", profile.name());
        }
    }

    #[test]
    fn it_tapers_to_a_point_and_ends_open() {
        let mut c = pts(20, 0.4);
        c[19].radius = 0.0;
        let s = build(&c, &Params { start: End::Flat, ..Params::default() }).unwrap();
        assert!(is_closed(&s.tris));
        assert!(s.volume() > 0.0);
        let open = build(&pts(10, 0.3), &Params { start: End::Open, end: End::Open, ..Params::default() }).unwrap();
        assert!(!is_closed(&open.tris));
        // Two rings of open edges and nothing else.
        let mut once = std::collections::HashMap::new();
        for t in &open.tris {
            for k in 0..3 {
                *once.entry((t[k].min(t[(k + 1) % 3]), t[k].max(t[(k + 1) % 3]))).or_insert(0) += 1;
            }
        }
        assert!(once.values().all(|&n| n == 1 || n == 2));
    }

    /// The furthest any point of a tube is from its axis (the X axis) in a slab of it from `lo` to `hi` along it, across (y) and through (z).
    fn girth(s: &Solid, lo: f32, hi: f32) -> (f32, f32) {
        let mut out = (0.0f32, 0.0f32);
        for p in s.pos.iter().filter(|p| p.x >= lo && p.x < hi) {
            out = (out.0.max(p.y.abs()), out.1.max(p.z.abs()));
        }
        out
    }

    #[test]
    fn a_tapered_tube_narrows_to_a_point_at_its_end_and_stays_a_closed_surface() {
        let c = vec![CurvePt::at(Vec3::new(0.0, 0.0, 0.0), 0.4), CurvePt::at(Vec3::new(2.0, 0.0, 0.0), 0.4), CurvePt::at(Vec3::new(4.0, 0.0, 0.0), 0.4)];
        let plain = build(&c, &Params { profile: Profile::Lens, start: End::Flat, detail: 24, ..Params::default() }).unwrap();
        let s = build(&c, &Params { profile: Profile::Lens, start: End::Flat, detail: 24, taper: 1.0, ..Params::default() }).unwrap();
        assert!(is_closed(&s.tris) && s.volume() > 0.0);
        // The root is as wide as the radius, the middle about half way, and the point has nothing: it is no further out than the last ring of the lens before it.
        let (root, mid, near_end, tip) = (girth(&s, 0.0, 0.5).0, girth(&s, 1.8, 2.2).0, girth(&s, 3.4, 3.8).0, girth(&s, 3.95, 4.1).0);
        assert!((root - 0.4).abs() < 0.04, "root {root}");
        assert!(mid < root * 0.7 && mid > root * 0.3, "middle {mid} against root {root}");
        assert!(near_end < mid * 0.6, "near the end {near_end} against the middle {mid}");
        assert!(tip < 0.02, "the point is {tip} wide");
        assert!(s.volume() < plain.volume() * 0.5, "{} against {}", s.volume(), plain.volume());
        // With no taper the tube is as thick at its end as at its root.
        assert!((girth(&plain, 3.4, 3.8).0 - girth(&plain, 0.0, 0.5).0).abs() < 0.02);
        // The taper keeps the triangles even: no sliver runs along the tapering part.
        let (_, longest) = edges(&s);
        assert!(longest < 4.5, "an edge {longest} times the mean");
    }

    #[test]
    fn the_taper_follows_the_curves_length_not_its_points() {
        // Three points close together then a long reach: the narrowing is by how far along, so the middle of the length is half way whatever the points.
        let c = vec![CurvePt::at(Vec3::new(0.0, 0.0, 0.0), 0.4), CurvePt::at(Vec3::new(0.3, 0.0, 0.0), 0.4), CurvePt::at(Vec3::new(0.6, 0.0, 0.0), 0.4), CurvePt::at(Vec3::new(4.0, 0.0, 0.0), 0.4)];
        let s = build(&c, &Params { profile: Profile::Round, taper: 1.0, detail: 24, ..Params::default() }).unwrap();
        let at = |x: f32| girth(&s, x - 0.15, x + 0.15).0;
        assert!(at(2.0) < at(1.0) && at(3.0) < at(2.0), "{} {} {}", at(1.0), at(2.0), at(3.0));
        assert!((tapered(0.4, 1.0, 0.0) - 0.4).abs() < 1e-6 && tapered(0.4, 1.0, 1.0).abs() < 1e-6);
        assert_eq!(tapered(0.4, 0.0, 0.7), 0.4);
        assert!((tapered(0.4, 0.5, 1.0) - 0.2).abs() < 1e-6, "half the taper leaves half at the end");
    }

    #[test]
    fn a_lens_laid_on_a_surface_is_thin_along_the_surfaces_normal_and_wide_across_it() {
        // A curve along X on the floor (normal up, +Z), a lens drawn on it.
        let c = vec![CurvePt::at(Vec3::new(0.0, 0.0, 0.0), 0.4), CurvePt::at(Vec3::new(2.0, 0.0, 0.0), 0.4), CurvePt::at(Vec3::new(4.0, 0.0, 0.0), 0.4)];
        let up = laid_up(c[0].p, c[1].p, Vec3::Z, Vec3::Y);
        assert!(up.dot(Vec3::Y).abs() > 0.99, "{up:?}");
        let s = build(&c, &Params { profile: Profile::Lens, start: End::Flat, end: End::Flat, up, detail: 24, ..Params::default() }).unwrap();
        let (wide, thin) = girth(&s, 0.5, 3.5);
        assert!((wide - 0.4).abs() < 0.02 && thin < 0.4 * 0.3, "{wide} across and {thin} through");
        // Drawn on a wall instead (normal +Y) it is wide up the wall and thin out of it.
        let up = laid_up(c[0].p, c[1].p, Vec3::Y, Vec3::Y);
        let s = build(&c, &Params { profile: Profile::Lens, start: End::Flat, end: End::Flat, up, detail: 24, ..Params::default() }).unwrap();
        let (across, through) = girth(&s, 0.5, 3.5);
        assert!(across < 0.4 * 0.3 && (through - 0.4).abs() < 0.02, "{across} out of the wall and {through} up it");
        // A curve that runs along the normal has no way across: the fallback is used.
        assert_eq!(laid_up(Vec3::ZERO, Vec3::Z, Vec3::Z, Vec3::X), Vec3::X);
    }

    #[test]
    fn the_radius_is_where_the_points_are() {
        let c = vec![CurvePt::at(Vec3::new(-2.0, 0.0, 0.0), 0.5), CurvePt::at(Vec3::new(2.0, 0.0, 0.0), 0.5)];
        let s = build(&c, &Params { detail: 32, ..Params::default() }).unwrap();
        for p in &s.pos {
            let off = Vec3::new(0.0, p.y, p.z).length();
            // On the barrel the radius is 0.5; the domes are inside a ball of that radius about each end.
            assert!(off <= 0.5 + 1e-4, "{p:?}");
            assert!(p.x.abs() <= 2.5 + 1e-4);
        }
        let hi = s.pos.iter().map(|p| p.x).fold(f32::MIN, f32::max);
        assert!((hi - 2.5).abs() < 1e-3);
    }

    #[test]
    fn the_volume_is_a_tube_s() {
        let c = vec![CurvePt::at(Vec3::new(0.0, 0.0, 0.0), 0.5), CurvePt::at(Vec3::new(4.0, 0.0, 0.0), 0.5)];
        let s = build(&c, &Params { detail: 48, ..Params::default() }).unwrap();
        let exact = std::f64::consts::PI * 0.25 * 4.0 + 4.0 / 3.0 * std::f64::consts::PI * 0.125;
        assert!((s.volume() - exact).abs() / exact < 0.03, "{} against {exact}", s.volume());
    }

    /// A circle of `n` points in the XZ plane, `big` across, as the points of a ring.
    fn circle(n: usize, big: f32, r: f32) -> Vec<CurvePt> {
        (0..n)
            .map(|i| {
                let a = std::f32::consts::TAU * i as f32 / n as f32;
                CurvePt::at(Vec3::new(a.cos() * big, 0.0, a.sin() * big), r)
            })
            .collect()
    }

    /// Euler's number V - E + F, for a solid.
    fn euler(s: &Solid) -> i64 {
        let mut seen = std::collections::HashSet::new();
        for t in &s.tris {
            for k in 0..3 {
                seen.insert((t[k].min(t[(k + 1) % 3]), t[k].max(t[(k + 1) % 3])));
            }
        }
        s.pos.len() as i64 - seen.len() as i64 + s.tris.len() as i64
    }

    #[test]
    fn a_ring_is_a_closed_torus_with_no_seam_and_no_ends() {
        for profile in Profile::ALL {
            let s = build(&circle(8, 2.0, 0.3), &Params { closed: true, profile, detail: 16, ..Params::default() }).unwrap();
            assert!(is_closed(&s.tris), "{} ring is not closed", profile.name());
            assert_eq!(euler(&s), 0, "{} ring is not a torus", profile.name());
            assert!(s.volume() > 0.0, "{} ring faces in", profile.name());
            let (_, longest) = edges(&s);
            assert!(longest < 4.5, "{} ring has an edge {longest} times the mean", profile.name());
        }
    }

    #[test]
    fn a_ring_in_the_round_has_the_volume_of_a_torus() {
        let s = build(&circle(12, 2.0, 0.3), &Params { closed: true, detail: 32, ..Params::default() }).unwrap();
        let torus = 2.0 * std::f64::consts::PI.powi(2) * 2.0 * 0.3f64.powi(2);
        assert!((s.volume() - torus).abs() < torus * 0.03, "{} against {torus}", s.volume());
    }

    #[test]
    fn a_ring_that_climbs_and_twists_still_closes_with_no_step_at_the_seam() {
        // A loop that rises and falls out of the plane (a bent loop carries its frame back turned).
        let c: Vec<CurvePt> = (0..14)
            .map(|i| {
                let a = std::f32::consts::TAU * i as f32 / 14.0;
                CurvePt::at(Vec3::new(a.cos() * 2.0, (a * 2.0).sin() * 0.8, a.sin() * 2.0 + a.cos()), 0.2)
            })
            .collect();
        let s = build(&c, &Params { closed: true, profile: Profile::Square, detail: 20, ..Params::default() }).unwrap();
        assert!(is_closed(&s.tris));
        assert_eq!(euler(&s), 0);
        let (_, longest) = edges(&s);
        assert!(longest < 4.5, "an edge {longest} times the mean: the seam has a step");
    }

    #[test]
    fn a_thin_stretch_of_a_round_tube_stays_round() {
        // Thick at one end and a twentieth of that at the other, left open: the last ring still has eight points round it, not three.
        let pts = [CurvePt::at(Vec3::ZERO, 0.1), CurvePt::at(Vec3::X, 0.005)];
        let s = build(&pts, &Params { start: End::Open, end: End::Open, ..Params::default() }).unwrap();
        let last = s.pos.iter().map(|q| q.x).fold(f32::MIN, f32::max);
        let ring = s.pos.iter().filter(|q| q.x > last - 1e-4).count();
        assert_eq!(ring, 8);
    }

    #[test]
    fn a_corner_keeps_the_tube_as_thick_as_it_is_along_its_sides() {
        // An L: along X, then up Y, with a corner between.
        let mut c = vec![CurvePt::at(Vec3::new(-2.0, 0.0, 0.0), 0.2), CurvePt::at(Vec3::ZERO, 0.2), CurvePt::at(Vec3::new(0.0, 2.0, 0.0), 0.2)];
        c[1].sharp = true;
        let s = build(&c, &Params { detail: 16, ..Params::default() }).unwrap();
        assert!(is_closed(&s.tris));
        // Every point is within a mitre of the line (the outside of the bend reaches out to the corner of a square, no further), and the
        // tube is its full width a little way in from the corner on the straight, so the corner doesn't pinch.
        let line = |p: Vec3| {
            let on = |a: Vec3, b: Vec3| {
                let ab = b - a;
                (a + ab * ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) - p).length()
            };
            on(c[0].p, c[1].p).min(on(c[1].p, c[2].p))
        };
        let far = s.pos.iter().map(|p| line(*p)).fold(0.0f32, f32::max);
        assert!(far > 0.19 && far < 0.3, "{far}");
        let side = s.pos.iter().filter(|p| (p.x + 0.4).abs() < 0.03).map(|p| line(*p)).fold(0.0f32, f32::max);
        assert!(side > 0.19, "{side}");
    }

    #[test]
    fn nothing_to_build_says_why() {
        assert!(build(&pts(1, 0.3), &Params::default()).is_err());
        assert!(build(&pts(5, 0.0), &Params::default()).is_err());
        let same = vec![CurvePt::at(Vec3::ONE, 0.2), CurvePt::at(Vec3::ONE, 0.2)];
        assert!(build(&same, &Params::default()).is_err());
        // A huge detail on a long thin tube is turned down rather than tried.
        let long = vec![CurvePt::at(Vec3::ZERO, 0.001), CurvePt::at(Vec3::new(1000.0, 0.0, 0.0), 0.001)];
        assert!(build(&long, &Params { detail: 128, ..Params::default() }).is_err());
    }

    #[test]
    fn the_same_curve_builds_the_same_tube() {
        let a = build(&pts(30, 0.3), &Params::default()).unwrap();
        let b = build(&pts(30, 0.3), &Params::default()).unwrap();
        assert_eq!(a.pos, b.pos);
        assert_eq!(a.tris, b.tris);
    }

    #[test]
    fn it_becomes_a_mesh_the_sculpt_can_take() {
        let s = build(&pts(30, 0.3), &Params::default()).unwrap();
        let (v, t) = (s.pos.len(), s.tris.len());
        let m = crate::mesh::SculptMesh::new(s.pos, s.tris);
        assert_eq!(m.pos.len(), v);
        assert_eq!(m.tris.len(), t);
    }
}
