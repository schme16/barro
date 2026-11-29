//! The Lathe: a side outline spun about an axis into a closed surface (a vase, a column, a helmet). The outline is a curve in a plane
//! that holds the axis: each point's `x` is how far it is from the axis and `y` how far along it. The rings round the axis have as
//! many points as their size asks for (a ring a tenth as wide has a tenth as many), so the triangles are even right down to a pole,
//! where a fan of a few closes it. An end that isn't on the axis is closed with a flat cap, or left open for the mouth of a vase.
//! GPU-free. The surface is built about the Y axis through the origin and the caller moves it where it belongs.

use glam::Vec3;

use crate::curve::{self, CurvePt};
use crate::rings::{self, CapAt, End, Profile, Ring, Solid};

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Params {
    /// How many points go round the widest ring.
    pub segments: u32,
    /// Cap an end that isn't on the axis (otherwise it is left open).
    pub close_ends: bool,
}

impl Default for Params {
    fn default() -> Params {
        Params { segments: 48, close_ends: true }
    }
}

/// The most triangles a lathe is let to ask for.
pub const MAX_TRIS: usize = 4_000_000;

/// The widest the outline reaches from the axis.
pub fn widest(outline: &[CurvePt]) -> f32 {
    outline.iter().map(|p| p.p.x.abs()).fold(0.0, f32::max)
}

/// The surface of the outline spun about Y, or why there isn't one.
pub fn build(outline: &[CurvePt], p: &Params) -> Result<Solid, String> {
    if outline.len() < 2 {
        return Err("a lathe needs two points".to_string());
    }
    let reach = widest(outline);
    if !(reach > 1e-6) {
        return Err("the outline is on the axis".to_string());
    }
    let pts: Vec<CurvePt> = outline.iter().map(|c| CurvePt { p: Vec3::new(c.p.x.abs(), c.p.y, 0.0), ..*c }).collect();
    let segments = p.segments.max(3);
    let edge = std::f32::consts::TAU * reach / segments as f32;
    let ring_step = edge * 0.87;
    let guess = curve::length(&pts) / ring_step * segments as f32 * 2.0;
    if guess > MAX_TRIS as f32 {
        return Err("that is more triangles than a lathe can have (turn the segments down)".to_string());
    }
    let samples = curve::sample(&pts, ring_step);
    if samples.len() < 2 {
        return Err("the points are all in one place".to_string());
    }
    let mut s = Solid::default();
    let mut rings_: Vec<Ring> = Vec::with_capacity(samples.len());
    let on_axis = |r: f32| r < edge * 0.15;
    for smp in &samples {
        let r = smp.p.x.max(0.0);
        let ring = if on_axis(r) {
            Ring::pole(&mut s, Vec3::new(0.0, smp.p.y, 0.0))
        } else {
            let n = rings::count_for(std::f32::consts::TAU * r, edge, 3);
            let first = s.pos.len() as u32;
            let mut u = Vec::with_capacity(n);
            for k in 0..n {
                let a = std::f32::consts::TAU * k as f32 / n as f32;
                s.add(Vec3::new(r * a.cos(), smp.p.y, -r * a.sin()));
                u.push(a);
            }
            Ring { first, u }
        };
        rings_.push(ring);
    }
    for w in rings_.windows(2) {
        rings::stitch(&mut s, &w[0], &w[1], false);
    }
    let last = samples.len() - 1;
    let mut closed = true;
    for (i, after) in [(0usize, false), (last, true)] {
        let r = samples[i].p.x.max(0.0);
        if on_axis(r) {
            continue;
        }
        if !p.close_ends {
            closed = false;
            continue;
        }
        let at = CapAt { ring: rings_[i].clone(), centre: Vec3::new(0.0, samples[i].p.y, 0.0), across: Vec3::X, up: -Vec3::Z, out: Vec3::Y, radius: r, twist: 0.0 };
        rings::cap(&mut s, &at, End::Flat, Profile::Round, edge, after);
    }
    if s.tris.len() > MAX_TRIS {
        return Err("that is more triangles than a lathe can have".to_string());
    }
    // The rings run the way the outline does, so the triangles face out when it runs up the axis and in when it runs down; a closed
    // one can say for itself which way is out, and an open one has only that to go by.
    let inside_out = if closed { s.volume() < 0.0 } else { samples[last].p.y < samples[0].p.y };
    if inside_out {
        s.flip();
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rings::is_closed;
    use std::f64::consts::PI;

    fn at(r: f32, y: f32) -> CurvePt {
        CurvePt::at(Vec3::new(r, y, 0.0), 0.0)
    }

    fn corner(r: f32, y: f32) -> CurvePt {
        CurvePt { sharp: true, ..at(r, y) }
    }

    fn edges(s: &Solid) -> f32 {
        let mut all = Vec::new();
        for t in &s.tris {
            for k in 0..3 {
                all.push((s.pos[t[k] as usize] - s.pos[t[(k + 1) % 3] as usize]).length());
            }
        }
        let mean = all.iter().sum::<f32>() / all.len() as f32;
        all.iter().cloned().fold(0.0, f32::max) / mean
    }

    /// A sphere of radius one as an outline, from the south pole to the north.
    fn ball(up: bool) -> Vec<CurvePt> {
        let mut o: Vec<CurvePt> = (0..=8).map(|i| {
            let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * i as f32 / 8.0;
            at(a.cos().max(0.0), a.sin())
        }).collect();
        if !up {
            o.reverse();
        }
        o
    }

    #[test]
    fn a_ball_outline_makes_a_ball_whichever_way_it_was_drawn() {
        for up in [true, false] {
            let s = build(&ball(up), &Params { segments: 64, close_ends: true }).unwrap();
            assert!(is_closed(&s.tris), "up={up} is not closed");
            let v = s.volume();
            assert!((v - 4.0 / 3.0 * PI).abs() / (4.0 / 3.0 * PI) < 0.05, "volume {v}");
            assert!(edges(&s) < 3.5, "uneven by {}", edges(&s));
        }
    }

    #[test]
    fn a_column_with_flat_ends_is_capped_and_the_cap_is_even() {
        let o = vec![corner(0.0, 0.0), corner(1.0, 0.0), corner(1.0, 3.0), corner(0.0, 3.0)];
        let s = build(&o, &Params { segments: 48, close_ends: true }).unwrap();
        assert!(is_closed(&s.tris));
        let v = s.volume();
        assert!((v - PI * 3.0).abs() / (PI * 3.0) < 0.02, "volume {v}");
        assert!(edges(&s) < 3.0);
        let top = s.pos.iter().map(|p| p.y).fold(f32::MIN, f32::max);
        assert!((top - 3.0).abs() < 1e-4);
    }

    #[test]
    fn a_vase_open_at_the_top_has_one_hole_and_a_closed_one_has_none() {
        let o = vec![at(0.0, 0.0), at(0.8, 0.2), at(1.0, 1.0), at(0.6, 2.0), at(0.7, 2.6)];
        let closed = build(&o, &Params::default()).unwrap();
        assert!(is_closed(&closed.tris));
        assert!(closed.volume() > 0.0);
        let open = build(&o, &Params { close_ends: false, ..Params::default() }).unwrap();
        assert!(!is_closed(&open.tris));
        // One loop of open edges, all at the top.
        let mut dir = std::collections::HashMap::new();
        for t in &open.tris {
            for k in 0..3 {
                *dir.entry((t[k], t[(k + 1) % 3])).or_insert(0) += 1;
            }
        }
        let open_edges: Vec<_> = dir.keys().filter(|(a, b)| !dir.contains_key(&(*b, *a))).collect();
        assert!(!open_edges.is_empty());
        let top = open.pos.iter().map(|p| p.y).fold(f32::MIN, f32::max);
        assert!(open_edges.iter().all(|(a, b)| (open.pos[*a as usize].y - top).abs() < 1e-3 && (open.pos[*b as usize].y - top).abs() < 1e-3));
        // Faces out: from the top of it the normals at the belly point away from the axis.
        let belly = open.tris.iter().find(|t| {
            let c = (open.pos[t[0] as usize] + open.pos[t[1] as usize] + open.pos[t[2] as usize]) / 3.0;
            (c.y - 1.0).abs() < 0.05
        }).unwrap();
        let (a, b, c) = (open.pos[belly[0] as usize], open.pos[belly[1] as usize], open.pos[belly[2] as usize]);
        let n = (b - a).cross(c - a);
        assert!(n.dot(Vec3::new(a.x, 0.0, a.z)) > 0.0);
        let down = vec![at(0.7, 2.6), at(0.6, 2.0), at(1.0, 1.0), at(0.8, 0.2), at(0.0, 0.0)];
        let flipped = build(&down, &Params { close_ends: false, ..Params::default() }).unwrap();
        let belly = flipped.tris.iter().find(|t| {
            let c = (flipped.pos[t[0] as usize] + flipped.pos[t[1] as usize] + flipped.pos[t[2] as usize]) / 3.0;
            (c.y - 1.0).abs() < 0.05
        }).unwrap();
        let (a, b, c) = (flipped.pos[belly[0] as usize], flipped.pos[belly[1] as usize], flipped.pos[belly[2] as usize]);
        assert!((b - a).cross(c - a).dot(Vec3::new(a.x, 0.0, a.z)) > 0.0);
    }

    #[test]
    fn the_triangles_are_close_to_equilateral_even_at_the_poles() {
        for (name, o) in [("ball", ball(true)), ("column", vec![corner(0.0, 0.0), corner(1.0, 0.0), corner(1.0, 3.0), corner(0.0, 3.0)])] {
            let s = build(&o, &Params { segments: 64, close_ends: true }).unwrap();
            let mut q = crate::rings::shapes(&s);
            q.sort_by(f32::total_cmp);
            let mean = q.iter().sum::<f32>() / q.len() as f32;
            println!("{name}: {} triangles, mean {mean:.2}, worst 1% {:.2}, worst {:.2}", q.len(), q[q.len() / 100], q[0]);
            assert!(mean > 0.8, "{name} mean {mean}");
            assert!(q[q.len() / 100] > 0.35, "{name}: the worst 1% are {}", q[q.len() / 100]);
        }
    }

    #[test]
    fn rings_have_fewer_points_as_they_narrow() {
        let s = build(&ball(true), &Params { segments: 64, close_ends: true }).unwrap();
        // Count the points at each height: the widest ring has about 64 and the poles one.
        let mut by_height: std::collections::BTreeMap<i32, usize> = Default::default();
        for p in &s.pos {
            *by_height.entry((p.y * 1000.0).round() as i32).or_insert(0) += 1;
        }
        assert!(by_height.values().copied().max().unwrap() <= 70);
        assert_eq!(by_height[&-1000], 1);
        assert_eq!(by_height[&1000], 1);
        assert!(by_height.values().any(|&n| n <= 8));
    }

    #[test]
    fn a_torus_outline_off_the_axis_works_and_nothing_is_said_of_nothing() {
        let o: Vec<CurvePt> = (0..=12).map(|i| {
            let a = std::f32::consts::TAU * i as f32 / 12.0;
            at(2.0 + a.cos() * 0.5, a.sin() * 0.5)
        }).collect();
        // The ends meet, so both are capped by flat discs and it comes out as a closed (if odd) surface, not a crash.
        assert!(build(&o, &Params::default()).is_ok());
        assert!(build(&[at(0.0, 0.0), at(0.0, 1.0)], &Params::default()).is_err());
        assert!(build(&[at(1.0, 0.0)], &Params::default()).is_err());
    }
}
