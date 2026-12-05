//! Trace: an outline drawn round something (a picture laid on a view, most often) made into a slab of clay. The outline is a closed curve
//! in a plane; inside it the plane is filled with even triangles (`cap.rs`), and each point inside is lifted off the plane and dropped below
//! it by the same height, so the top and the bottom meet at the outline. The height rises from nothing at the outline to the whole thickness
//! a little way in, along a quarter of an ellipse, so the edge is round and the middle flat; a wide rounding makes the whole of it a pillow.
//! GPU-free. The slab is built in the plane z = 0, the outline's `x` and `y` as they are, and the caller moves it where it belongs.

use std::collections::{HashMap, HashSet};

use glam::{Vec2, Vec3};
use rayon::prelude::*;

use crate::curve::{self, CurvePt};
use crate::rings::Solid;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Params {
    /// How thick the slab is, top to bottom.
    pub thickness: f32,
    /// How far in from the outline the edge rounds over before the top is flat. Wider than the slab reaches in, it is a pillow.
    pub round: f32,
    /// How many points go round the outline; the triangles inside are as big as the pieces of it.
    pub detail: u32,
}

impl Default for Params {
    fn default() -> Params {
        Params { thickness: 0.2, round: 0.1, detail: 256 }
    }
}

/// The most triangles a trace is let to ask for.
pub const MAX_TRIS: usize = 4_000_000;

/// Whether the segments `a`-`b` and `c`-`d` cross (touching at an end doesn't count).
fn crosses(a: Vec2, b: Vec2, c: Vec2, d: Vec2) -> bool {
    let side = |p: Vec2, q: Vec2, r: Vec2| (q - p).perp_dot(r - p);
    let (d1, d2, d3, d4) = (side(c, d, a), side(c, d, b), side(a, b, c), side(a, b, d));
    ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0)) && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
}

/// Whether a closed outline crosses itself anywhere. Each piece is only tried against those whose boxes it overlaps, sorted along x.
pub fn crosses_itself(ring: &[Vec2]) -> bool {
    let n = ring.len();
    let mut spans: Vec<(f32, f32, usize)> = (0..n).map(|i| {
        let (a, b) = (ring[i], ring[(i + 1) % n]);
        (a.x.min(b.x), a.x.max(b.x), i)
    }).collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (k, &(_, hi, i)) in spans.iter().enumerate() {
        for &(lo2, _, j) in &spans[k + 1..] {
            if lo2 > hi {
                break;
            }
            // Pieces that share an end can't cross.
            if (i + 1) % n == j || (j + 1) % n == i || i == j {
                continue;
            }
            if crosses(ring[i], ring[(i + 1) % n], ring[j], ring[(j + 1) % n]) {
                return true;
            }
        }
    }
    false
}

/// Twice the signed area of a closed outline: positive when it goes round anticlockwise.
fn area2(ring: &[Vec2]) -> f32 {
    (0..ring.len()).map(|i| ring[i].perp_dot(ring[(i + 1) % ring.len()])).sum()
}

/// How far `p` is from the nearest piece of the outline.
fn distance(ring: &[Vec2], p: Vec2) -> f32 {
    let n = ring.len();
    let mut best = f32::MAX;
    for i in 0..n {
        let (a, b) = (ring[i], ring[(i + 1) % n]);
        let ab = b - a;
        let t = ((p - a).dot(ab) / ab.length_squared().max(1e-30)).clamp(0.0, 1.0);
        best = best.min((a + ab * t - p).length_squared());
    }
    best.sqrt()
}

/// The slab's height above the plane at `d` in from the outline: a quarter of an ellipse `w` wide and `half` high, then flat.
fn height(d: f32, w: f32, half: f32) -> f32 {
    let t = 1.0 - (d / w.max(1e-12)).min(1.0);
    half * (1.0 - t * t).max(0.0).sqrt()
}

/// Splits every edge that joins two points of the outline that aren't next to each other on it (a chord) at its middle, so every triangle
/// has a point inside: the top and the bottom share only the outline, and no edge has more than the two faces it should.
fn split_chords(pts: &mut Vec<Vec2>, tris: &mut Vec<[u32; 3]>, ring: usize) {
    let outline_edge = |a: u32, b: u32| {
        let (a, b) = (a as usize, b as usize);
        a < ring && b < ring && ((a + 1) % ring == b || (b + 1) % ring == a)
    };
    loop {
        let mut chords: HashSet<(u32, u32)> = HashSet::new();
        for t in tris.iter() {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                if (a as usize) < ring && (b as usize) < ring && !outline_edge(a, b) {
                    chords.insert((a.min(b), a.max(b)));
                }
            }
        }
        if chords.is_empty() {
            return;
        }
        let mut mid: HashMap<(u32, u32), u32> = HashMap::new();
        for &(a, b) in &chords {
            pts.push((pts[a as usize] + pts[b as usize]) * 0.5);
            mid.insert((a, b), pts.len() as u32 - 1);
        }
        let mut out = Vec::with_capacity(tris.len() + chords.len() * 2);
        for t in tris.iter() {
            // A triangle with one of them is cut in two from the middle of it to the corner across; with more than one, the first goes now
            // and the rest on the next pass.
            let cut = (0..3).find_map(|k| mid.get(&(t[k].min(t[(k + 1) % 3]), t[k].max(t[(k + 1) % 3]))).map(|&m| (k, m)));
            match cut {
                Some((k, m)) => {
                    let (a, b, c) = (t[k], t[(k + 1) % 3], t[(k + 2) % 3]);
                    out.push([a, m, c]);
                    out.push([m, b, c]);
                }
                None => out.push(*t),
            }
        }
        *tris = out;
    }
}

/// The slab for the closed outline through `outline` (its points' `x` and `y`; `z` is ignored), or why there isn't one.
pub fn build(outline: &[CurvePt], p: &Params) -> Result<Solid, String> {
    if outline.len() < 3 {
        return Err("An outline needs three points".into());
    }
    let flat: Vec<CurvePt> = outline.iter().map(|c| CurvePt { p: Vec3::new(c.p.x, c.p.y, 0.0), ..*c }).collect();
    let around = curve::length(&flat, true);
    if !(around > 0.0) {
        return Err("The outline has no size".into());
    }
    let step = around / p.detail.max(12) as f32;
    let mut ring: Vec<Vec2> = curve::sample_loop(&flat, step).iter().map(|s| Vec2::new(s.p.x, s.p.y)).collect();
    // Points that fell on top of one another (a corner sampled twice) are one.
    ring.dedup_by(|a, b| a.distance(*b) < step * 1e-3);
    while ring.len() > 3 && ring[0].distance(ring[ring.len() - 1]) < step * 1e-3 {
        ring.pop();
    }
    if ring.len() < 3 {
        return Err("The outline has no size".into());
    }
    if crosses_itself(&ring) {
        return Err("The outline crosses itself: move a point so it goes round without crossing".into());
    }
    let a2 = area2(&ring);
    if a2.abs() < step * step {
        return Err("The outline has no area inside it".into());
    }
    // About two triangles a point inside, on top and again underneath.
    let inside = a2.abs() * 0.5 / (0.433 * step * step);
    if inside * 4.0 > MAX_TRIS as f32 {
        return Err("That would be too many triangles: lower the detail".into());
    }
    // Anticlockwise, so the top faces +z.
    if a2 < 0.0 {
        ring.reverse();
    }
    let n = ring.len();
    let ring3: Vec<Vec3> = ring.iter().map(|q| Vec3::new(q.x, q.y, 0.0)).collect();
    let cap = crate::cap::cap(&ring3, &[], true, step, 1.0, &HashSet::new()).ok_or_else(|| "Couldn't fill the outline".to_string())?;
    let mut pts: Vec<Vec2> = ring.clone();
    pts.extend(cap.extra.iter().map(|q| Vec2::new(q.x, q.y)));
    let mut tris = cap.tris;
    split_chords(&mut pts, &mut tris, n);
    // The cap's triangles face whichever way it chose: the top's face +z.
    let up: f32 = tris.iter().map(|t| (pts[t[1] as usize] - pts[t[0] as usize]).perp_dot(pts[t[2] as usize] - pts[t[0] as usize])).sum();
    if up < 0.0 {
        for t in &mut tris {
            t.swap(1, 2);
        }
    }
    let half = p.thickness * 0.5;
    let heights: Vec<f32> = pts[n..].par_iter().map(|&q| height(distance(&ring, q), p.round, half)).collect();
    let inner = pts.len() - n;
    let mut s = Solid { pos: Vec::with_capacity(n + inner * 2), tris: Vec::with_capacity(tris.len() * 2) };
    s.pos.extend(ring3);
    s.pos.extend(pts[n..].iter().zip(&heights).map(|(q, &h)| Vec3::new(q.x, q.y, h)));
    s.pos.extend(pts[n..].iter().zip(&heights).map(|(q, &h)| Vec3::new(q.x, q.y, -h)));
    // Underneath, a point inside is the one above it, `inner` further on; the outline is shared.
    let below = |v: u32| if (v as usize) < n { v } else { v + inner as u32 };
    s.tris.extend(tris.iter().copied());
    s.tris.extend(tris.iter().map(|t| [below(t[0]), below(t[2]), below(t[1])]));
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rings::is_closed;

    fn outline(pts: &[(f32, f32)]) -> Vec<CurvePt> {
        pts.iter().map(|&(x, y)| CurvePt { sharp: true, ..CurvePt::at(Vec3::new(x, y, 0.0), 0.0) }).collect()
    }

    /// A C shape, which a lathe couldn't make: a square with a bite out of its right side.
    fn c_shape() -> Vec<CurvePt> {
        outline(&[(0.0, 0.0), (2.0, 0.0), (2.0, 0.6), (0.8, 0.6), (0.8, 1.4), (2.0, 1.4), (2.0, 2.0), (0.0, 2.0)])
    }

    #[test]
    fn a_traced_outline_is_a_closed_slab_as_thick_as_asked_that_faces_out() {
        for pts in [c_shape(), c_shape().into_iter().rev().collect()] {
            let s = build(&pts, &Params { thickness: 0.3, round: 0.1, detail: 200 }).unwrap();
            assert!(is_closed(&s.tris), "every edge has two faces, one each way");
            assert!(s.volume() > 0.0, "it faces out");
            let (lo, hi) = (s.pos.iter().map(|p| p.z).fold(f32::MAX, f32::min), s.pos.iter().map(|p| p.z).fold(f32::MIN, f32::max));
            assert!((hi - 0.15).abs() < 1e-3 && (lo + 0.15).abs() < 1e-3, "{lo} to {hi}");
            // About its area times its thickness, a little less for the rounded edge.
            let full = (4.0 - 1.2 * 0.8) * 0.3;
            assert!(s.volume() < full as f64 && s.volume() > full as f64 * 0.85, "{} against {full}", s.volume());
            // Nothing inside the bite.
            assert!(!s.pos.iter().any(|p| p.x > 0.85 && p.y > 0.65 && p.y < 1.35));
        }
    }

    #[test]
    fn rounding_wider_than_the_slab_makes_a_pillow() {
        let square = outline(&[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]);
        let crisp = build(&square, &Params { thickness: 0.2, round: 0.02, detail: 160 }).unwrap();
        let pillow = build(&square, &Params { thickness: 0.2, round: 0.5, detail: 160 }).unwrap();
        assert!(is_closed(&pillow.tris));
        assert!(pillow.volume() < crisp.volume() * 0.8, "{} against {}", pillow.volume(), crisp.volume());
        // The pillow is only its whole thickness in the very middle.
        let near_top = |s: &Solid| s.pos.iter().filter(|p| p.z > 0.099).count() as f32 / s.pos.len() as f32;
        assert!(near_top(&pillow) < 0.05 && near_top(&crisp) > 0.3, "{} {}", near_top(&pillow), near_top(&crisp));
    }

    #[test]
    fn the_triangles_are_even_and_as_big_as_the_outlines_pieces() {
        let s = build(&c_shape(), &Params { thickness: 0.3, round: 0.1, detail: 300 }).unwrap();
        let step = 9.6 / 300.0;
        let mut lens: Vec<f32> = s.tris.iter().flat_map(|t| (0..3).map(move |k| (t[k], t[(k + 1) % 3]))).map(|(a, b)| {
            let (a, b) = (s.pos[a as usize], s.pos[b as usize]);
            Vec2::new(a.x - b.x, a.y - b.y).length()
        }).collect();
        lens.sort_by(f32::total_cmp);
        let median = lens[lens.len() / 2];
        assert!(median > step * 0.7 && median < step * 1.5, "{median} against {step}");
    }

    #[test]
    fn an_outline_that_crosses_itself_or_has_no_inside_says_so() {
        let bow = outline(&[(0.0, 0.0), (1.0, 1.0), (1.0, 0.0), (0.0, 1.0)]);
        assert!(build(&bow, &Params::default()).unwrap_err().contains("crosses itself"));
        let line = outline(&[(0.0, 0.0), (1.0, 0.0), (2.0, 0.0)]);
        assert!(build(&line, &Params::default()).is_err());
        assert!(build(&outline(&[(0.0, 0.0), (1.0, 0.0)]), &Params::default()).is_err());
    }

    #[test]
    fn a_smooth_traced_outline_builds_too() {
        // Points round a wobbly loop, smooth (not corners), as a pen leaves them.
        let pts: Vec<CurvePt> = (0..40).map(|i| {
            let a = std::f32::consts::TAU * i as f32 / 40.0;
            let r = 1.0 + 0.3 * (a * 3.0).sin();
            CurvePt::at(Vec3::new(r * a.cos(), r * a.sin(), 0.0), 0.0)
        }).collect();
        let s = build(&pts, &Params { thickness: 0.2, round: 0.15, detail: 400 }).unwrap();
        assert!(is_closed(&s.tris) && s.volume() > 0.0);
    }
}
