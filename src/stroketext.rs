//! Text as geometry: a stroke font made in code (no font file, so nothing to license), the words drawn as thick lines on a grid, the grid's
//! outline traced and simplified, and each outline with its holes made into a closed prism that `boolean.rs` can sink into a face or raise from
//! it. No window, no card.
//!
//! A glyph is a few polylines on a grid four wide and six tall (`GLYPHS`). The words are laid side by side, every stroke is drawn as a line
//! of the pen's width with round ends on a fine grid of cells, and the filled cells are traced round (`trace`) into loops: an outer loop
//! for each blob and a hole for each counter (the inside of an 8 or an O). Straight runs and staircases are simplified away to the corners the
//! stroke really has, so a letter is a few dozen points, not a few hundred. A blob and its holes are flat-filled by `cap.rs` and stood up
//! into a prism, so the result is the union of the strokes already, with no two solids touching or overlapping (a boolean needs that).
//!
//! `solids` places the prisms with a map from the text's own plane (x along the line, y up it, z out of the face) to the model, so the same
//! text lies flat on a cut face or wraps round a base's rim.

use std::collections::HashMap;

use glam::{Vec2, Vec3};

use crate::cap;
use crate::connectors::{self, Solid};

/// How tall a capital is in the font's own units.
const CAP: f32 = 6.0;
/// The gap between letters, in the font's units.
const GAP: f32 = 1.7;
/// A cell of the tracing grid, in the font's units.
const CELL: f32 = 0.14;

/// The glyphs: polylines of `x,y` points separated by spaces, polylines separated by `;`. A polyline of one point is a dot.
const GLYPHS: &[(char, &str)] = &[
    ('0', "1,0 3,0 4,1 4,5 3,6 1,6 0,5 0,1 1,0"),
    ('1', "0.8,4.8 2,6 2,0;0.8,0 3.2,0"),
    ('2', "0,5 1,6 3,6 4,5 4,4 0,0 4,0"),
    ('3', "0,5 1,6 3,6 4,5 4,4 3,3 1.4,3;3,3 4,2 4,1 3,0 1,0 0,1"),
    ('4', "3,0 3,6 0,2 4,2"),
    ('5', "4,6 0,6 0,3 3,3 4,2 4,1 3,0 1,0 0,1"),
    ('6', "4,5 3,6 1,6 0,5 0,1 1,0 3,0 4,1 4,2 3,3 0,3"),
    ('7', "0,6 4,6 1.6,0"),
    ('8', "1,3 0,4 0,5 1,6 3,6 4,5 4,4 3,3 1,3 0,2 0,1 1,0 3,0 4,1 4,2 3,3"),
    ('9', "0,1 1,0 3,0 4,1 4,5 3,6 1,6 0,5 0,4 1,3 4,3"),
    ('A', "0,0 2,6 4,0;0.8,2 3.2,2"),
    ('B', "0,0 0,6 3,6 4,5 4,4 3,3.2 0,3.2;3,3.2 4,2.4 4,1 3,0 0,0"),
    ('C', "4,5 3,6 1,6 0,5 0,1 1,0 3,0 4,1"),
    ('D', "0,0 0,6 2.5,6 4,4.5 4,1.5 2.5,0 0,0"),
    ('E', "4,6 0,6 0,0 4,0;0,3 3,3"),
    ('F', "4,6 0,6 0,0;0,3 3,3"),
    ('G', "4,5 3,6 1,6 0,5 0,1 1,0 3,0 4,1 4,3 2.2,3"),
    ('H', "0,0 0,6;4,0 4,6;0,3 4,3"),
    ('I', "1,6 3,6;2,6 2,0;1,0 3,0"),
    ('J', "4,6 4,1 3,0 1,0 0,1"),
    ('K', "0,0 0,6;4,6 0,2.4;1.2,3.6 4,0"),
    ('L', "0,6 0,0 4,0"),
    ('M', "0,0 0,6 2,3 4,6 4,0"),
    ('N', "0,0 0,6 4,0 4,6"),
    ('O', "1,0 3,0 4,1 4,5 3,6 1,6 0,5 0,1 1,0"),
    ('P', "0,0 0,6 3,6 4,5 4,4 3,3 0,3"),
    ('Q', "1,0 3,0 4,1 4,5 3,6 1,6 0,5 0,1 1,0;2.4,1.6 4,0"),
    ('R', "0,0 0,6 3,6 4,5 4,4 3,3 0,3;2,3 4,0"),
    ('S', "4,5 3,6 1,6 0,5 0,4 1,3 3,3 4,2 4,1 3,0 1,0 0,1"),
    ('T', "0,6 4,6;2,6 2,0"),
    ('U', "0,6 0,1 1,0 3,0 4,1 4,6"),
    ('V', "0,6 2,0 4,6"),
    ('W', "0,6 1,0 2,3 3,0 4,6"),
    ('X', "0,6 4,0;0,0 4,6"),
    ('Y', "0,6 2,3 4,6;2,3 2,0"),
    ('Z', "0,6 4,6 0,0 4,0"),
    ('-', "0.4,3 3.6,3"),
    ('+', "0.4,3 3.6,3;2,1.4 2,4.6"),
    ('/', "0,0 4,6"),
    ('.', "2,0"),
    (':', "2,1;2,4.6"),
    ('_', "0,0 4,0"),
    ('#', "1.4,0.6 1.4,5.4;2.8,0.6 2.8,5.4;0.4,2 3.8,2;0.4,4 3.8,4"),
];

/// How far a character moves the pen, in the font's units (a space, or a character the font doesn't have, is a gap).
fn advance(c: char) -> f32 {
    match c {
        ' ' => 3.0,
        '.' | ':' => 1.2 + GAP,
        _ => 4.0 + GAP,
    }
}

/// One blob of the text and the holes in it, counter-clockwise outside and clockwise inside, in the text's own units with its box's corner at the origin.
#[derive(Clone, Debug)]
pub struct Group {
    pub outer: Vec<Vec2>,
    pub holes: Vec<Vec<Vec2>>,
}

/// Words laid out: the blobs and the box they fill.
#[derive(Clone, Debug)]
pub struct Text {
    pub groups: Vec<Group>,
    pub width: f32,
    pub height: f32,
}

/// What a glyph's strokes are: polylines in the font's units, moved along by `at`.
fn strokes(c: char, at: f32) -> Vec<Vec<Vec2>> {
    let c = c.to_ascii_uppercase();
    let Some((_, spec)) = GLYPHS.iter().find(|(g, _)| *g == c) else { return Vec::new() };
    spec.split(';')
        .map(|line| {
            line.split_whitespace()
                .filter_map(|p| {
                    let (x, y) = p.split_once(',')?;
                    Some(Vec2::new(x.parse::<f32>().ok()? + at, y.parse::<f32>().ok()?))
                })
                .collect()
        })
        .collect()
}

/// How far a point is from a segment.
fn dist_to_segment(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let l2 = ab.length_squared();
    let t = if l2 < 1e-12 { 0.0 } else { ((p - a).dot(ab) / l2).clamp(0.0, 1.0) };
    p.distance(a + ab * t)
}

fn signed_area(r: &[Vec2]) -> f32 {
    (0..r.len()).map(|i| r[i].perp_dot(r[(i + 1) % r.len()])).sum::<f32>() * 0.5
}

/// The loops round the filled cells of a grid `w` wide, with the filled on the left of each edge (so outer loops go counter-clockwise and holes clockwise).
fn trace(filled: &[bool], w: usize, h: usize) -> Vec<Vec<(i32, i32)>> {
    let at = |x: i32, y: i32| x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h && filled[y as usize * w + x as usize];
    let mut out: HashMap<(i32, i32), Vec<(i32, i32)>> = HashMap::new();
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            if !at(x, y) {
                continue;
            }
            if !at(x, y - 1) {
                out.entry((x, y)).or_default().push((x + 1, y));
            }
            if !at(x + 1, y) {
                out.entry((x + 1, y)).or_default().push((x + 1, y + 1));
            }
            if !at(x, y + 1) {
                out.entry((x + 1, y + 1)).or_default().push((x, y + 1));
            }
            if !at(x - 1, y) {
                out.entry((x, y + 1)).or_default().push((x, y));
            }
        }
    }
    let mut loops = Vec::new();
    let mut starts: Vec<(i32, i32)> = out.keys().copied().collect();
    starts.sort();
    for s in starts {
        while let Some(first) = out.get_mut(&s).and_then(|v| v.pop()) {
            let mut ring = vec![s];
            let (mut prev, mut cur) = (s, first);
            let mut guard = 0usize;
            while cur != s && guard < 4_000_000 {
                ring.push(cur);
                guard += 1;
                let d = (cur.0 - prev.0, cur.1 - prev.1);
                let Some(options) = out.get_mut(&cur) else { break };
                if options.is_empty() {
                    break;
                }
                // At a corner where two pieces touch, turn right first, so each stays a simple loop of its own.
                let rank = |to: (i32, i32)| {
                    let e = (to.0 - cur.0, to.1 - cur.1);
                    if e == (d.1, -d.0) {
                        0
                    } else if e == d {
                        1
                    } else {
                        2
                    }
                };
                let best = (0..options.len()).min_by_key(|&i| rank(options[i])).unwrap();
                let next = options.swap_remove(best);
                prev = cur;
                cur = next;
            }
            if cur == s && ring.len() >= 4 {
                loops.push(ring);
            }
        }
    }
    loops
}

/// The corners of a closed loop of grid points: the points where it changes direction.
fn corners(ring: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let n = ring.len();
    (0..n)
        .filter(|&i| {
            let (a, b, c) = (ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n]);
            (b.0 - a.0, b.1 - a.1) != (c.0 - b.0, c.1 - b.1)
        })
        .map(|i| ring[i])
        .collect()
}

/// Douglas-Peucker on a closed loop: the points that stay are the ones more than `tol` off the line between their neighbours that stay.
fn simplify(ring: &[Vec2], tol: f32) -> Vec<Vec2> {
    let n = ring.len();
    if n < 8 {
        return ring.to_vec();
    }
    // The two ends: the first point and the one furthest from it.
    let far = (1..n).max_by(|&a, &b| ring[a].distance_squared(ring[0]).total_cmp(&ring[b].distance_squared(ring[0]))).unwrap();
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[far] = true;
    fn run(ring: &[Vec2], keep: &mut [bool], from: usize, to: usize, tol: f32) {
        // `to` may wrap past the end of the ring.
        let n = ring.len();
        let mut stack = vec![(from, to)];
        while let Some((a, b)) = stack.pop() {
            if b <= a + 1 {
                continue;
            }
            let (pa, pb) = (ring[a % n], ring[b % n]);
            let (mut worst, mut at) = (0.0f32, a);
            for i in a + 1..b {
                let d = dist_to_segment(ring[i % n], pa, pb);
                if d > worst {
                    worst = d;
                    at = i;
                }
            }
            if worst > tol {
                keep[at % n] = true;
                stack.push((a, at));
                stack.push((at, b));
            }
        }
    }
    run(ring, &mut keep, 0, far, tol);
    run(ring, &mut keep, far, n, tol);
    (0..n).filter(|&i| keep[i]).map(|i| ring[i]).collect()
}

fn inside(p: Vec2, ring: &[Vec2]) -> bool {
    let mut c = false;
    let n = ring.len();
    for i in 0..n {
        let (a, b) = (ring[i], ring[(i + 1) % n]);
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            c = !c;
        }
    }
    c
}

/// The words as outlines `height` tall (a capital), the pen `stroke` wide (a fraction of the height, 0.1 to 0.3 is readable), the box's corner at the
/// origin. None for text with nothing to draw.
pub fn text(s: &str, height: f32, stroke: f32) -> Option<Text> {
    let hw = (stroke * CAP * 0.5).clamp(0.2, 1.3);
    let mut lines: Vec<Vec<Vec2>> = Vec::new();
    let mut pen = 0.0f32;
    let mut last = 0.0f32;
    for c in s.chars() {
        let st = strokes(c, pen);
        for p in st.iter().flatten() {
            last = last.max(p.x);
        }
        lines.extend(st);
        pen += advance(c);
    }
    if lines.is_empty() {
        return None;
    }
    let pad = hw + CELL * 2.0;
    let (w, h) = (((last + 2.0 * pad) / CELL).ceil() as usize + 1, ((CAP + 2.0 * pad) / CELL).ceil() as usize + 1);
    let origin = Vec2::splat(-pad);
    let mut filled = vec![false; w * h];
    let cell_at = |x: usize, y: usize| origin + Vec2::new(x as f32 + 0.5, y as f32 + 0.5) * CELL;
    for line in &lines {
        let segs: Vec<(Vec2, Vec2)> = if line.len() == 1 { vec![(line[0], line[0])] } else { line.windows(2).map(|p| (p[0], p[1])).collect() };
        for (a, b) in segs {
            let (lo, hi) = (a.min(b) - Vec2::splat(hw + CELL), a.max(b) + Vec2::splat(hw + CELL));
            let (x0, x1) = ((((lo.x - origin.x) / CELL).floor().max(0.0)) as usize, (((hi.x - origin.x) / CELL).ceil() as usize).min(w - 1));
            let (y0, y1) = ((((lo.y - origin.y) / CELL).floor().max(0.0)) as usize, (((hi.y - origin.y) / CELL).ceil() as usize).min(h - 1));
            for y in y0..=y1 {
                for x in x0..=x1 {
                    if dist_to_segment(cell_at(x, y), a, b) <= hw {
                        filled[y * w + x] = true;
                    }
                }
            }
        }
    }
    let to_font = |p: (i32, i32)| origin + Vec2::new(p.0 as f32, p.1 as f32) * CELL;
    let mut outers: Vec<Vec<Vec2>> = Vec::new();
    let mut holes: Vec<Vec<Vec2>> = Vec::new();
    for ring in trace(&filled, w, h) {
        let pts: Vec<Vec2> = corners(&ring).into_iter().map(to_font).collect();
        let pts = simplify(&pts, CELL * 0.6);
        if pts.len() < 3 {
            continue;
        }
        let a = signed_area(&pts);
        if a.abs() < CELL * CELL * 2.0 {
            continue;
        }
        if a > 0.0 {
            outers.push(pts);
        } else {
            holes.push(pts);
        }
    }
    if outers.is_empty() {
        return None;
    }
    let (mut lo, mut hi) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
    for p in outers.iter().flatten() {
        lo = lo.min(*p);
        hi = hi.max(*p);
    }
    // `height` is the ink's: a capital with the pen's width on its top and bottom.
    let k = height / (CAP + 2.0 * hw);
    let scale = |r: &[Vec2]| -> Vec<Vec2> { r.iter().map(|p| (*p - lo) * k).collect() };
    let mut groups: Vec<Group> = outers.iter().map(|o| Group { outer: scale(o), holes: Vec::new() }).collect();
    for hole in &holes {
        // A hole belongs to the smallest outline round it.
        let probe = hole[0];
        let owner = (0..outers.len()).filter(|&i| inside(probe, &outers[i])).min_by(|&a, &b| signed_area(&outers[a]).total_cmp(&signed_area(&outers[b])));
        if let Some(i) = owner {
            groups[i].holes.push(scale(hole));
        }
    }
    let size = (hi - lo) * k;
    Some(Text { groups, width: size.x, height: size.y })
}

/// Points along a ring so no edge is longer than `max`.
fn subdivided(ring: &[Vec2], max: f32) -> Vec<Vec2> {
    let mut out = Vec::with_capacity(ring.len());
    for i in 0..ring.len() {
        let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
        let n = ((a.distance(b) / max).ceil() as usize).max(1);
        for k in 0..n {
            out.push(a.lerp(b, k as f32 / n as f32));
        }
    }
    out
}

/// A blob and its holes stood up into a closed prism from `z0` to `z1`, each point placed by `to` (its place in the text's plane and its height).
/// Edges longer than `max_edge` are cut up first, so a prism that is bent to wrap round something follows it.
pub fn prism(g: &Group, z0: f32, z1: f32, max_edge: Option<f32>, to: &dyn Fn(Vec2, f32) -> Vec3) -> Option<Solid> {
    let split = |r: &[Vec2]| match max_edge {
        Some(m) if m > 0.0 => subdivided(r, m),
        _ => r.to_vec(),
    };
    let outer = split(&g.outer);
    let holes: Vec<Vec<Vec2>> = g.holes.iter().map(|h| split(h)).collect();
    let flat = |r: &[Vec2]| -> Vec<Vec3> { r.iter().map(|p| Vec3::new(p.x, p.y, 0.0)).collect() };
    let outer3 = flat(&outer);
    let holes3: Vec<Vec<Vec3>> = holes.iter().map(|h| flat(h)).collect();
    let hole_refs: Vec<&[Vec3]> = holes3.iter().map(|h| h.as_slice()).collect();
    let cap = cap::cap(&outer3, &hole_refs, false, 0.0, 0.0, &Default::default())?;
    let rings: Vec<&Vec<Vec2>> = std::iter::once(&outer).chain(holes.iter()).collect();
    let flat2: Vec<Vec2> = rings.iter().flat_map(|r| r.iter().copied()).collect();
    let n = flat2.len() as u32;
    let mut pos: Vec<Vec3> = flat2.iter().map(|p| to(*p, z0)).collect();
    pos.extend(flat2.iter().map(|p| to(*p, z1)));
    let mut tris: Vec<[u32; 3]> = Vec::new();
    for t in &cap.tris {
        if t.iter().any(|&v| v >= n) {
            return None;
        }
        let [a, b, c] = t.map(|v| flat2[v as usize]);
        let up = if (b - a).perp_dot(c - a) >= 0.0 { *t } else { [t[0], t[2], t[1]] };
        tris.push([up[0] + n, up[1] + n, up[2] + n]);
        tris.push([up[0], up[2], up[1]]);
    }
    let mut at = 0u32;
    for r in &rings {
        let m = r.len() as u32;
        for i in 0..m {
            let (a, b) = (at + i, at + (i + 1) % m);
            tris.push([a, b, b + n]);
            tris.push([a, b + n, a + n]);
        }
        at += m;
    }
    let mut solid: Solid = (pos, tris);
    if connectors::volume(&solid) < 0.0 {
        for t in &mut solid.1 {
            t.swap(1, 2);
        }
    }
    Some(solid)
}

/// The text's prisms for a frame in the model: the text's x along `right`, its y along `up`, its z along `out` from `origin` (the middle of the
/// box), from `z0` to `z1`.
pub fn flat_solids(t: &Text, origin: Vec3, right: Vec3, up: Vec3, out: Vec3, z0: f32, z1: f32) -> Vec<Solid> {
    let centre = Vec2::new(t.width, t.height) * 0.5;
    let to = |p: Vec2, z: f32| origin + right * (p.x - centre.x) + up * (p.y - centre.y) + out * z;
    t.groups.iter().filter_map(|g| prism(g, z0, z1, None, &to)).collect()
}

/// The text's prisms wrapped round a vertical wall that curves with radius `radius` (infinite is flat): `front` is the middle of the text on the
/// wall, `out` the way the wall faces there and `up` the way the text's y runs. Outward is positive z; a negative one is into the wall.
pub fn wrapped_solids(t: &Text, front: Vec3, out: Vec3, up: Vec3, radius: f32, z0: f32, z1: f32, max_edge: f32) -> Vec<Solid> {
    let centre = Vec2::new(t.width, t.height) * 0.5;
    let right = up.cross(out);
    let flat = !radius.is_finite() || radius > 1e6;
    let to = move |p: Vec2, z: f32| {
        let (x, y) = (p.x - centre.x, p.y - centre.y);
        if flat {
            front + right * x + up * y + out * z
        } else {
            // About a line through `front - out * radius`, along `up`.
            let a = x / radius;
            let axis = front - out * radius;
            axis + (out * a.cos() + right * a.sin()) * (radius + z) + up * y
        }
    };
    t.groups.iter().filter_map(|g| prism(g, z0, z1, Some(max_edge), &to)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boolean::{self, Op};
    use crate::cutparts::Input;
    use crate::remesh::Ctl;
    use std::sync::atomic::AtomicBool;

    /// Every edge is used once each way.
    fn closed(tris: &[[u32; 3]]) -> Result<(), String> {
        let mut dir: HashMap<(u32, u32), u32> = HashMap::new();
        for t in tris {
            for k in 0..3 {
                *dir.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
            }
        }
        for (&(a, b), &n) in &dir {
            if n != 1 || !dir.contains_key(&(b, a)) {
                return Err(format!("edge {a}->{b} used {n} times"));
            }
        }
        Ok(())
    }

    #[test]
    fn every_glyph_makes_closed_prisms_of_the_right_volume() {
        let all: String = GLYPHS.iter().map(|(c, _)| *c).collect();
        for c in all.chars() {
            let t = text(&c.to_string(), 6.0, 0.15).unwrap_or_else(|| panic!("no outline for {c}"));
            assert!(!c.is_ascii_alphanumeric() || (t.height - 6.0).abs() < 0.5, "{c}: {}", t.height);
            assert!(t.width > 0.3, "{c}: {} x {}", t.width, t.height);
            let solids = flat_solids(&t, Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z, 0.0, 1.0);
            assert_eq!(solids.len(), t.groups.len(), "{c}");
            for s in &solids {
                closed(&s.1).unwrap_or_else(|e| panic!("{c}: {e}"));
                assert!(connectors::volume(s) > 0.0, "{c}");
            }
        }
    }

    #[test]
    fn counters_are_holes() {
        let eight = text("8", 6.0, 0.15).unwrap();
        assert_eq!(eight.groups.len(), 1);
        assert_eq!(eight.groups[0].holes.len(), 2);
        let one = text("1", 6.0, 0.15).unwrap();
        assert!(one.groups[0].holes.is_empty());
        let two = text("ab", 6.0, 0.15).unwrap();
        assert!(two.groups.len() >= 2);
        assert!(text(" ", 6.0, 0.15).is_none());
    }

    #[test]
    fn a_word_sunk_into_a_block_leaves_it_closed_with_less_volume() {
        let t = text("A12", 4.0, 0.16).unwrap();
        // A block 20 x 10 x 5 with the text's frame on its +z face.
        let block = connectors::cuboid(Vec3::new(-10.0, -5.0, -5.0), Vec3::new(10.0, 5.0, 0.0));
        let solids = flat_solids(&t, Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z, -0.6, 0.4);
        let ink: f32 = solids.iter().map(|s| connectors::volume(s)).sum::<f32>() * 0.6 / 1.0;
        let (cp, ct) = connectors::gather(solids);
        let cancel = AtomicBool::new(false);
        let out = boolean::run(&Input { pos: &block.0, tris: &block.1, mask: &[], hidden: &[], sets: &[] }, &Input { pos: &cp, tris: &ct, mask: &[], hidden: &[], sets: &[] }, &boolean::Options { op: Op::Subtract, seam_set: 0 }, &Ctl { say: &|_| {}, cancel: &cancel }).unwrap();
        closed(&out.part.tris).unwrap();
        let after = connectors::volume(&(out.part.pos.clone(), out.part.tris.clone()));
        let before = connectors::volume(&block);
        assert!(after < before - ink * 0.9 && after > before - ink * 1.1, "{before} -> {after}, ink {ink}");
    }

    #[test]
    fn a_word_wrapped_round_a_wall_is_closed_too() {
        let t = text("BASE 7", 3.0, 0.16).unwrap();
        let solids = wrapped_solids(&t, Vec3::new(0.0, 0.0, 12.0), Vec3::Z, Vec3::Y, 12.0, -0.5, 0.3, 0.4);
        assert!(!solids.is_empty());
        for s in &solids {
            closed(&s.1).unwrap();
            assert!(connectors::volume(s) > 0.0);
        }
    }

    #[test]
    fn letters_read_the_right_way_round_from_the_front() {
        // An F has its arms to the right of its bar: the top of it reaches further right than its foot, seen from +z with x right and y up.
        let t = text("F", 6.0, 0.15).unwrap();
        let pts: Vec<Vec3> = flat_solids(&t, Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z, 0.0, 1.0).into_iter().flat_map(|s| s.0).collect();
        let (lo, hi) = (pts.iter().map(|p| p.y).fold(f32::MAX, f32::min), pts.iter().map(|p| p.y).fold(f32::MIN, f32::max));
        let mean_x = |from: f32, to: f32| {
            let v: Vec<f32> = pts.iter().filter(|p| p.y >= from && p.y <= to).map(|p| p.x).collect();
            v.iter().sum::<f32>() / v.len() as f32
        };
        let h = hi - lo;
        assert!(mean_x(hi - h * 0.12, hi) > mean_x(lo, lo + h * 0.12) + 0.5);
    }
}
