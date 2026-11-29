//! The connector library: the shapes a split can be joined with, as closed solids. No window, no card, no booleans (`printkey.rs` places them
//! and takes them out of the parts).
//!
//! A connector is built in a frame of its own: x and y lie across the cut face and z points from the face into the part the connector goes into.
//! `place` turns that frame into the model's. A **plug** stands on one part and its **socket** (the plug grown by the clearance, a little deeper)
//! is taken out of the other. A **dowel** is a plug that is a part of its own: a socket is taken out of both parts and it sits in the two.
//! A **slide** (a dovetail or a puzzle key) is a rail along the cut face that the other part slides on to, from the side its groove is open.
//!
//! The size is the half width (`radius`): the across of a round peg, the side of a square one, the flats of a hex one, the side of a
//! triangle. The depth is `length`, and the turn is in radians (about the plug's own axis; for a slide, the way it runs on the face).

use glam::{Vec2, Vec3};

pub type Solid = (Vec<Vec3>, Vec<[u32; 3]>);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Shape {
    #[default]
    Round,
    /// A round peg with a flat side: it goes in one way.
    Keyed,
    Square,
    Hex,
    Triangle,
    /// A round peg that narrows to its tip, so the parts find each other as they close.
    Frustum,
    /// A round peg with a ridge near its tip that clicks into a groove in the socket.
    Snap,
    /// A rail along the face that widens away from it, so the part can only slide on and off.
    Dovetail,
    /// A rail along the face with a round head on a narrow neck (a jigsaw tab), so the part slides on and stays.
    Puzzle,
}

impl Shape {
    pub const ALL: [Shape; 9] = [Shape::Round, Shape::Keyed, Shape::Square, Shape::Hex, Shape::Triangle, Shape::Frustum, Shape::Snap, Shape::Dovetail, Shape::Puzzle];

    pub fn name(self) -> &'static str {
        match self {
            Shape::Round => "Round",
            Shape::Keyed => "Keyed",
            Shape::Square => "Square",
            Shape::Hex => "Hex",
            Shape::Triangle => "Triangle",
            Shape::Frustum => "Frustum",
            Shape::Snap => "Snap-fit",
            Shape::Dovetail => "Dovetail",
            Shape::Puzzle => "Puzzle key",
        }
    }

    pub fn tip(self) -> &'static str {
        match self {
            Shape::Round => "A plain round peg",
            Shape::Keyed => "Round with a flat side, so the parts only go together one way",
            Shape::Square => "A square peg: it can't turn in its socket",
            Shape::Hex => "A hex peg: it can't turn, and it's easier to fit than a square one",
            Shape::Triangle => "A triangle peg: it can't turn, and only goes in three ways",
            Shape::Frustum => "A peg that narrows to its tip, so the parts guide each other in",
            Shape::Snap => "A peg with a ridge that clicks into a groove in the socket; thin and tall ones flex best",
            Shape::Dovetail => "A rail along the face that widens away from it: the part slides on from the open end and can't lift off",
            Shape::Puzzle => "A rail with a round head on a narrow neck: the part slides on from the open end and can't lift off",
        }
    }

    /// A rail along the face, not a peg standing on it.
    pub fn slide(self) -> bool {
        matches!(self, Shape::Dovetail | Shape::Puzzle)
    }

    /// Whether it can be a dowel (a part of its own, in a hole in each side).
    pub fn can_dowel(self) -> bool {
        matches!(self, Shape::Round | Shape::Square | Shape::Hex | Shape::Triangle)
    }

    /// How far the outline reaches from its middle, as a multiple of the radius (the room a connector needs round it).
    pub fn reach(self) -> f32 {
        match self {
            Shape::Square => 1.4143,
            Shape::Hex | Shape::Triangle => 1.1547,
            Shape::Snap => 1.25,
            _ => 1.0,
        }
    }
}

/// What a connector is made of, in the model's units.
#[derive(Clone, Copy, Debug)]
pub struct Spec {
    pub shape: Shape,
    pub radius: f32,
    pub length: f32,
    pub clearance: f32,
    pub turn: f32,
}

impl Spec {
    /// How far into its own part a plug is buried, so it joins cleanly.
    pub fn embed(&self) -> f32 {
        self.radius * 0.5
    }
}

fn turned(points: Vec<Vec2>, turn: f32) -> Vec<Vec2> {
    if turn == 0.0 {
        return points;
    }
    let (s, c) = turn.sin_cos();
    points.into_iter().map(|p| Vec2::new(p.x * c - p.y * s, p.x * s + p.y * c)).collect()
}

/// How much to add to the radius so the outline stands `by` further out on every side.
pub fn grown(shape: Shape, radius: f32, by: f32) -> f32 {
    match shape {
        // The triangle's side is twice the radius, and the side stands `by` further out when the radius grows by root three times that.
        Shape::Triangle => radius + by * 1.732_05,
        _ => radius + by,
    }
}

/// A plug's outline in the plane, going round counter-clockwise (a slide has none: see `slide_outline`).
pub fn outline(shape: Shape, radius: f32, turn: f32) -> Vec<Vec2> {
    const SIDES: usize = 24;
    let round = |r: f32| -> Vec<Vec2> { (0..SIDES).map(|i| i as f32 / SIDES as f32 * std::f32::consts::TAU).map(|a| Vec2::new(a.cos(), a.sin()) * r).collect() };
    let polygon = |corners: usize, r: f32, first: f32| -> Vec<Vec2> { (0..corners).map(|i| first + i as f32 / corners as f32 * std::f32::consts::TAU).map(|a| Vec2::new(a.cos(), a.sin()) * r).collect() };
    let points = match shape {
        Shape::Square => polygon(4, radius * 1.4143, std::f32::consts::FRAC_PI_4 * -1.0),
        Shape::Hex => polygon(6, radius * 1.1547, 0.0),
        Shape::Triangle => polygon(3, radius * 1.1547, std::f32::consts::FRAC_PI_2),
        // The flat is cut off at 0.55 of the radius on the +x side.
        Shape::Keyed => {
            let ring = round(radius);
            let flat = radius * 0.55;
            let mut out = Vec::new();
            for i in 0..SIDES {
                let (a, b) = (ring[i], ring[(i + 1) % SIDES]);
                let (ia, ib) = (a.x <= flat, b.x <= flat);
                if ia {
                    out.push(a);
                }
                if ia != ib {
                    let t = (flat - a.x) / (b.x - a.x);
                    out.push(a + (b - a) * t);
                }
            }
            out
        }
        _ => round(radius),
    };
    turned(points, turn)
}

fn signed_area(p: &[Vec2]) -> f32 {
    (0..p.len()).map(|i| p[i].perp_dot(p[(i + 1) % p.len()])).sum::<f32>() * 0.5
}

/// A closed solid from `outline` (which must be star-shaped about the mean of its points) stood on z: at each station `(z, scale)` the outline
/// is that much bigger about the origin. The ends are capped with a fan to the middle. Faces out, whichever way the outline goes round.
pub fn loft(outline: &[Vec2], stations: &[(f32, f32)]) -> Solid {
    let mut ring = outline.to_vec();
    if signed_area(&ring) < 0.0 {
        ring.reverse();
    }
    let n = ring.len() as u32;
    let centre = ring.iter().fold(Vec2::ZERO, |a, p| a + *p) / n as f32;
    let mut pos: Vec<Vec3> = Vec::new();
    for &(z, s) in stations {
        pos.extend(ring.iter().map(|p| Vec3::new(p.x * s, p.y * s, z)));
    }
    let (first, last) = (stations[0], stations[stations.len() - 1]);
    let (c0, c1) = (pos.len() as u32, pos.len() as u32 + 1);
    pos.push(Vec3::new(centre.x * first.1, centre.y * first.1, first.0));
    pos.push(Vec3::new(centre.x * last.1, centre.y * last.1, last.0));
    let mut tris = Vec::new();
    let top = (stations.len() as u32 - 1) * n;
    for i in 0..n {
        let j = (i + 1) % n;
        tris.push([c0, j, i]);
        tris.push([c1, top + i, top + j]);
    }
    for k in 0..stations.len() as u32 - 1 {
        let (a, b) = (k * n, (k + 1) * n);
        for i in 0..n {
            let j = (i + 1) % n;
            tris.push([a + i, a + j, b + j]);
            tris.push([a + i, b + j, b + i]);
        }
    }
    (pos, tris)
}

/// A solid of a frame of its own set in the model: its x, y and z along `bx`, `by` and `bz` from `origin`, wound to face out whichever way round
/// the three go.
pub fn place(solid: &Solid, origin: Vec3, bx: Vec3, by: Vec3, bz: Vec3) -> Solid {
    let pos = solid.0.iter().map(|p| origin + bx * p.x + by * p.y + bz * p.z).collect();
    let mut tris = solid.1.clone();
    if bx.cross(by).dot(bz) < 0.0 {
        for t in &mut tris {
            t.swap(1, 2);
        }
    }
    (pos, tris)
}

/// Joins solids into one mesh (they don't touch).
pub fn gather(parts: Vec<Solid>) -> Solid {
    let (mut pos, mut tris) = (Vec::new(), Vec::new());
    for (p, t) in parts {
        let base = pos.len() as u32;
        pos.extend(p);
        tris.extend(t.iter().map(|t| t.map(|v| v + base)));
    }
    (pos, tris)
}

/// How wide a plug is along its length: the radius's scale at each depth (`z`) from burying it to the tip.
fn stations(shape: Shape, length: f32, embed: f32) -> Vec<(f32, f32)> {
    match shape {
        Shape::Frustum => vec![(-embed, 1.0), (0.0, 1.0), (length, 0.55)],
        Shape::Snap => vec![(-embed, 1.0), (length * 0.45, 1.0), (length * 0.62, 1.22), (length * 0.8, 1.22), (length * 0.93, 0.95), (length, 0.82)],
        _ => vec![(-embed, 1.0), (length, 1.0)],
    }
}

/// The plug of a peg shape (not a slide), standing on the face and reaching `length` into the other part.
pub fn plug(s: &Spec) -> Solid {
    loft(&outline(s.shape, s.radius, s.turn), &stations(s.shape, s.length, s.embed()))
}

/// The socket for `plug`: the same grown by the clearance, and deeper by it. It starts outside the face, so the cut is clean.
pub fn socket(s: &Spec) -> Solid {
    loft(&outline(s.shape, grown(s.shape, s.radius, s.clearance), s.turn), &stations(s.shape, s.length + s.clearance, s.embed()))
}

/// A hole of `radius` and `depth` from just outside the face: for a dowel's, or a magnet's.
pub fn hole(shape: Shape, radius: f32, depth: f32, turn: f32) -> Solid {
    loft(&outline(shape, radius, turn), &[(-radius * 0.5, 1.0), (depth, 1.0)])
}

/// A dowel, centred on the face, reaching `length` into each side, its ends eased so it starts in a hole.
pub fn dowel(s: &Spec) -> Solid {
    let ease = (s.length * 0.12).min(s.radius * 0.4).max(s.length * 0.02);
    loft(&outline(s.shape, s.radius, s.turn), &[(-s.length, 0.82), (-s.length + ease, 1.0), (s.length - ease, 1.0), (s.length, 0.82)])
}

/// A slide's section across the rail: x across it, y out of the face into the other part. It starts `embed` inside its own part.
pub fn slide_outline(shape: Shape, radius: f32, depth: f32, embed: f32, grow: f32) -> Vec<Vec2> {
    let (r, d) = (radius + grow, depth + grow);
    match shape {
        Shape::Puzzle => {
            let head = r.min(d * 0.45);
            let centre = d - head;
            let neck = (0.38 * head).max(1e-4);
            let s = (head * head - neck * neck).max(0.0).sqrt();
            let first = (-s).atan2(neck);
            let mut out = vec![Vec2::new(neck, -embed), Vec2::new(neck, centre - s)];
            const ARC: usize = 16;
            // From the right of the neck, up round the head, to the left of it.
            let (from, to) = (first, std::f32::consts::PI - first);
            for i in 1..ARC {
                let a = from + (to - from) * i as f32 / ARC as f32;
                out.push(Vec2::new(a.cos() * head, centre + a.sin() * head));
            }
            out.push(Vec2::new(-neck, centre - s));
            out.push(Vec2::new(-neck, -embed));
            out
        }
        // Dovetail: narrow where it leaves the face, wide at the top.
        _ => {
            let neck = 0.55 * r;
            vec![Vec2::new(-neck, -embed), Vec2::new(neck, -embed), Vec2::new(neck, 0.0), Vec2::new(r, d), Vec2::new(-r, d), Vec2::new(-neck, 0.0)]
        }
    }
}

/// A slide's rail in its own frame (x across, y out of the face, z along it) from `-back` to `front` along the face.
pub fn rail(s: &Spec, back: f32, front: f32) -> Solid {
    loft(&slide_outline(s.shape, s.radius, s.length, s.embed(), 0.0), &[(-back, 1.0), (front, 1.0)])
}

/// The groove for `rail`: grown by the clearance, from just behind the rail's start to `open` along the face (past the face's rim, so the
/// groove is open there and the part slides on from it).
pub fn groove(s: &Spec, back: f32, open: f32) -> Solid {
    loft(&slide_outline(s.shape, s.radius, s.length, s.embed(), s.clearance), &[(-back - s.clearance, 1.0), (open, 1.0)])
}

/// A box from `lo` to `hi`, facing out.
pub fn cuboid(lo: Vec3, hi: Vec3) -> Solid {
    let pos: Vec<Vec3> = (0..8).map(|i| Vec3::new(if i & 1 == 0 { lo.x } else { hi.x }, if i >> 1 & 1 == 0 { lo.y } else { hi.y }, if i >> 2 & 1 == 0 { lo.z } else { hi.z })).collect();
    let quads = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
    let mut tris = Vec::new();
    for q in quads {
        tris.push([q[0], q[1], q[2]]);
        tris.push([q[0], q[2], q[3]]);
    }
    let volume: f32 = tris.iter().map(|t| pos[t[0] as usize].dot(pos[t[1] as usize].cross(pos[t[2] as usize])) / 6.0).sum();
    if volume < 0.0 {
        for t in &mut tris {
            t.swap(1, 2);
        }
    }
    (pos, tris)
}

/// The volume a solid holds.
pub fn volume(s: &Solid) -> f32 {
    s.1.iter().map(|t| s.0[t[0] as usize].dot(s.0[t[1] as usize].cross(s.0[t[2] as usize])) / 6.0).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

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

    fn spec(shape: Shape) -> Spec {
        Spec { shape, radius: 2.0, length: 5.0, clearance: 0.2, turn: 0.0 }
    }

    #[test]
    fn every_connector_is_a_closed_solid_that_faces_out_and_its_socket_is_bigger() {
        for shape in Shape::ALL {
            let s = spec(shape);
            let (plug, socket) = if shape.slide() { (rail(&s, 6.0, 8.0), groove(&s, 6.0, 12.0)) } else { (plug(&s), socket(&s)) };
            closed(&plug.1).unwrap_or_else(|e| panic!("{shape:?} plug: {e}"));
            closed(&socket.1).unwrap_or_else(|e| panic!("{shape:?} socket: {e}"));
            let (vp, vs) = (volume(&plug), volume(&socket));
            assert!(vp > 0.0, "{shape:?} plug faces in: {vp}");
            assert!(vs > vp, "{shape:?}: socket {vs} against plug {vp}");
        }
    }

    #[test]
    fn a_plug_is_as_big_as_its_size_and_depth_say() {
        let area = |shape: Shape| {
            let o = outline(shape, 2.0, 0.0);
            signed_area(&o)
        };
        assert!((area(Shape::Round) - std::f32::consts::PI * 4.0).abs() < 0.2);
        assert!((area(Shape::Square) - 16.0).abs() < 0.01, "a 4 wide square");
        // A hex across 4 flats holds two root three times its apothem squared, twice over.
        assert!((area(Shape::Hex) - 4.0 * 3f32.sqrt() * 2.0).abs() < 0.05, "{}", area(Shape::Hex));
        let side = 4.0f32;
        assert!((area(Shape::Triangle) - 3f32.sqrt() / 4.0 * side * side).abs() < 0.01, "a triangle of side 4: {}", area(Shape::Triangle));
        // A straight plug holds its section times its length plus what is buried.
        let s = spec(Shape::Square);
        assert!((volume(&plug(&s)) - 16.0 * (5.0 + 1.0)).abs() < 0.05, "{}", volume(&plug(&s)));
        // The frustum holds less than the straight one, and a dowel is centred on the face.
        assert!(volume(&plug(&spec(Shape::Frustum))) < volume(&plug(&spec(Shape::Round))));
        let d = dowel(&spec(Shape::Round));
        assert!(d.0.iter().map(|p| p.z).fold(f32::MIN, f32::max) == 5.0 && d.0.iter().map(|p| p.z).fold(f32::MAX, f32::min) == -5.0);
    }

    #[test]
    fn a_turn_turns_the_outline_and_a_placed_solid_faces_out_either_way_round() {
        let a = outline(Shape::Square, 2.0, 0.0);
        let b = outline(Shape::Square, 2.0, std::f32::consts::FRAC_PI_4);
        assert!((a[0].length() - b[0].length()).abs() < 1e-4);
        assert!(a[0].distance(b[0]) > 1.0, "the corner moved");
        let s = plug(&spec(Shape::Hex));
        for basis in [(Vec3::X, Vec3::Y, Vec3::Z), (Vec3::Y, Vec3::X, Vec3::Z), (Vec3::X, Vec3::Z, Vec3::Y)] {
            let p = place(&s, Vec3::new(1.0, 2.0, 3.0), basis.0, basis.1, basis.2);
            closed(&p.1).unwrap();
            assert!(volume(&p) > 0.0);
        }
    }
}
