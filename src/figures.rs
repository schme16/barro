//! Scale figures: a 28 mm and a 32 mm miniature, a coin, a hand, a 75 mm bust plinth, a 180 cm person and a 28 mm and a 32 mm round
//! base, drawn as faint ghosts beside the model so you can see how big it really is. Each is a flat silhouette with some thickness (the
//! bases and the plinth are solids of their own), built in millimetres standing on the floor and facing the view, and the card scales it
//! to the scene's unit, so changing the unit or the model costs no upload.
//!
//! Nothing here touches the window or the card: [`mesh`] gives the points and triangles, [`layout`] says where each one stands.

use glam::{Mat4, Vec2, Vec3};

/// The figures to put beside a model.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Figure {
    Mini28,
    Mini32,
    Coin,
    Hand,
    Base28,
    Base32,
    Plinth75,
    Person,
}

impl Figure {
    pub const ALL: [Figure; 8] = [Figure::Mini28, Figure::Mini32, Figure::Coin, Figure::Hand, Figure::Base28, Figure::Base32, Figure::Plinth75, Figure::Person];

    pub fn name(self) -> &'static str {
        match self {
            Figure::Mini28 => "28 mm figure",
            Figure::Mini32 => "32 mm figure",
            Figure::Coin => "Coin",
            Figure::Hand => "Hand",
            Figure::Base28 => "28 mm round base",
            Figure::Base32 => "32 mm round base",
            Figure::Plinth75 => "75 mm bust plinth",
            Figure::Person => "180 cm person",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Figure::Mini28 => "A tabletop miniature 28 mm tall, head to feet, as a ghost beside the model",
            Figure::Mini32 => "A tabletop miniature 32 mm tall, head to feet, as a ghost beside the model",
            Figure::Coin => "A coin 24 mm across and 1.75 mm thick, standing on its edge",
            Figure::Hand => "An open hand 190 mm from wrist to fingertip",
            Figure::Base28 => "A round base 28 mm across and 3 mm thick, to stand a figure on, lying flat on the floor",
            Figure::Base32 => "A round base 32 mm across and 3 mm thick, to stand a figure on, lying flat on the floor",
            Figure::Plinth75 => "A stepped plinth 75 mm square, the size a 75 mm bust stands on",
            Figure::Person => "A person 180 cm tall, head to feet: for a statue or a prop to stand beside",
        }
    }

    /// The name the project keeps it under.
    pub fn slug(self) -> &'static str {
        match self {
            Figure::Mini28 => "mini28",
            Figure::Mini32 => "mini32",
            Figure::Coin => "coin",
            Figure::Hand => "hand",
            Figure::Base28 => "base28",
            Figure::Base32 => "base32",
            Figure::Plinth75 => "plinth75",
            Figure::Person => "person",
        }
    }

    pub fn from_slug(s: &str) -> Option<Figure> {
        Figure::ALL.into_iter().find(|f| f.slug() == s)
    }

    /// Which place it has on the card (an object id no object of the scene has).
    pub fn id(self) -> u64 {
        // Well clear of the top few ids that the curve and extract previews take.
        u64::MAX - 0x100 - self as u64
    }

    /// How tall it stands, in millimetres.
    pub fn height_mm(self) -> f32 {
        match self {
            Figure::Mini28 => 28.0,
            Figure::Mini32 => 32.0,
            Figure::Coin => 24.0,
            Figure::Hand => 190.0,
            Figure::Base28 | Figure::Base32 => BASE_HEIGHT,
            Figure::Plinth75 => PLINTH_HEIGHT,
            Figure::Person => 1800.0,
        }
    }

    /// How wide it is, in millimetres.
    pub fn width_mm(self) -> f32 {
        match self {
            Figure::Base28 => return 28.0,
            Figure::Base32 => return 32.0,
            _ => {}
        }
        let (lo, hi) = outline(self).iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| (lo.min(p.x), hi.max(p.x)));
        (hi - lo) * self.height_mm()
    }

    fn thickness_mm(self) -> f32 {
        match self {
            Figure::Mini28 | Figure::Mini32 => 0.22 * self.height_mm() * 0.35,
            Figure::Coin => 1.75,
            Figure::Hand => 14.0,
            Figure::Base28 => 28.0,
            Figure::Base32 => 32.0,
            Figure::Plinth75 => 75.0,
            Figure::Person => 0.22 * self.height_mm() * 0.35,
        }
    }
}

/// How thick a round base is, in millimetres: the usual 3 mm slotta-less resin or plastic base.
const BASE_HEIGHT: f32 = 3.0;
/// How tall the bust plinth is, in millimetres.
const PLINTH_HEIGHT: f32 = 22.0;

/// The right side of the plinth from the floor up, as (half width in widths, height in heights): a foot, a long neck and a cap that juts
/// out a little, which is what a bust sits on.
const PLINTH_RIGHT: [(f32, f32); 6] = [(0.5, 0.0), (0.5, 0.18), (0.40, 0.18), (0.40, 0.82), (0.46, 0.82), (0.46, 1.0)];

/// A person's body from the neck down, 1 tall in all with the head, arms a little away from the body, centred on x = 0: the right half, from
/// the neck to the crotch. The head is a round one put on top by [`person_half`], and the other half is this turned about the middle.
const BODY_HALF: [(f32, f32); 24] = [
    (0.030, 0.872),
    (0.030, 0.862),
    (0.085, 0.855),
    (0.150, 0.840),
    (0.175, 0.815),
    (0.185, 0.700),
    (0.195, 0.570),
    (0.205, 0.520),
    (0.190, 0.495),
    (0.168, 0.515),
    (0.160, 0.600),
    (0.150, 0.720),
    (0.138, 0.770),
    (0.125, 0.680),
    (0.115, 0.560),
    (0.125, 0.500),
    (0.125, 0.450),
    (0.115, 0.300),
    (0.105, 0.120),
    (0.100, 0.050),
    (0.120, 0.020),
    (0.120, 0.0),
    (0.020, 0.0),
    (0.028, 0.300),
];

/// The right half of a person, from the top of the head down to the crotch (the last point is on the middle, so is the first).
fn person_half() -> Vec<Vec2> {
    let mut half = Vec::new();
    // A round head, 0.134 across, from the crown round to under the chin.
    for k in 0..=9 {
        let a = (90.0 - k as f32 * 15.0).to_radians();
        half.push(Vec2::new(0.067 * a.cos(), 0.933 + 0.067 * a.sin()));
    }
    half.extend(BODY_HALF.iter().map(|&(x, y)| Vec2::new(x, y)));
    half.push(Vec2::new(0.0, 0.470));
    half
}

/// An open hand, 1 long from the wrist to the middle fingertip, thumb to the right, centred on the wrist.
const HAND: &[(f32, f32)] = &[
    (-0.19, 0.0),
    (0.19, 0.0),
    (0.22, 0.18),
    (0.26, 0.30),
    (0.40, 0.38),
    (0.52, 0.50),
    (0.50, 0.57),
    (0.42, 0.55),
    (0.31, 0.47),
    (0.235, 0.55),
    (0.17, 0.52),
    (0.165, 0.86),
    (0.12, 0.92),
    (0.075, 0.86),
    (0.06, 0.57),
    (0.05, 0.93),
    (0.0, 1.0),
    (-0.05, 0.93),
    (-0.06, 0.57),
    (-0.07, 0.86),
    (-0.11, 0.92),
    (-0.155, 0.86),
    (-0.165, 0.55),
    (-0.17, 0.72),
    (-0.20, 0.77),
    (-0.24, 0.72),
    (-0.245, 0.50),
    (-0.24, 0.30),
    (-0.21, 0.15),
];

/// The silhouette as points going round it, 1 tall, standing on y = 0 and centred on x = 0.
fn outline(f: Figure) -> Vec<Vec2> {
    match f {
        Figure::Mini28 | Figure::Mini32 | Figure::Person => {
            let half = person_half();
            // Down the right side, then up the left: skip the two points that sit on the middle so they aren't there twice.
            let left: Vec<Vec2> = half[1..half.len() - 1].iter().rev().map(|p| Vec2::new(-p.x, p.y)).collect();
            half.into_iter().chain(left).collect()
        }
        Figure::Coin => (0..48).map(|i| (i as f32 / 48.0) * std::f32::consts::TAU).map(|a| Vec2::new(a.cos() * 0.5, 0.5 + a.sin() * 0.5)).collect(),
        Figure::Hand => HAND.iter().map(|&(x, y)| Vec2::new(x, y)).collect(),
        Figure::Plinth75 => plinth_outline(),
        // The bases are solids of their own; this is the round shape seen from above, for the width.
        Figure::Base28 | Figure::Base32 => (0..48).map(|i| (i as f32 / 48.0) * std::f32::consts::TAU).map(|a| Vec2::new(a.cos() * 0.5, 0.5 + a.sin() * 0.5)).collect(),
    }
}

/// The plinth as a silhouette 1 tall (it is 75 mm wide and `PLINTH_HEIGHT` tall, so a width of 1 is `75 / PLINTH_HEIGHT` heights): up the
/// right side, then back down the left.
fn plinth_outline() -> Vec<Vec2> {
    let ratio = 75.0 / PLINTH_HEIGHT;
    let right: Vec<Vec2> = PLINTH_RIGHT.iter().map(|&(w, y)| Vec2::new(w * ratio, y)).collect();
    let left = right.iter().rev().map(|p| Vec2::new(-p.x, p.y));
    right.iter().copied().chain(left).collect()
}

/// A round base: a short disc with a rim cut at 45 degrees, `across` wide, lying flat on y = 0. All its points are shared, so it is closed.
fn base_mesh(across: f32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    const SIDES: u32 = 48;
    let (r, h, bevel) = (across * 0.5, BASE_HEIGHT, 0.6);
    // Four rings: the foot (a little in), the foot of the wall, the top of the wall, the lid's rim (a little in), and a middle point each for the lids.
    let rings = [(r - bevel, 0.0), (r, bevel), (r, h - bevel), (r - bevel, h)];
    let mut pos: Vec<Vec3> = Vec::new();
    for &(rad, y) in &rings {
        for i in 0..SIDES {
            let a = i as f32 / SIDES as f32 * std::f32::consts::TAU;
            pos.push(Vec3::new(a.cos() * rad, y, a.sin() * rad));
        }
    }
    let (under, over) = (pos.len() as u32, pos.len() as u32 + 1);
    pos.push(Vec3::ZERO);
    pos.push(Vec3::new(0.0, h, 0.0));
    let mut tris = Vec::new();
    for i in 0..SIDES {
        let j = (i + 1) % SIDES;
        // The wall between each pair of rings, wound so the outside faces out (x to z going round is clockwise seen from above).
        for k in 0..3 {
            let (a, b) = (k * SIDES + i, k * SIDES + j);
            let (c, d) = (a + SIDES, b + SIDES);
            tris.push([a, d, c]);
            tris.push([a, b, d]);
        }
        tris.push([under, j, i]);
        tris.push([over, 3 * SIDES + i, 3 * SIDES + j]);
    }
    if volume(&pos, &tris) < 0.0 {
        for t in &mut tris {
            t.swap(1, 2);
        }
    }
    (pos, tris)
}

/// The points and triangles of a figure in millimetres, standing on y = 0, centred on x = 0 and z = 0, facing +z, triangles wound
/// counter-clockwise from outside.
pub fn mesh(f: Figure) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    match f {
        Figure::Base28 => return base_mesh(28.0),
        Figure::Base32 => return base_mesh(32.0),
        _ => {}
    }
    let h = f.height_mm();
    let pts: Vec<Vec2> = outline(f).into_iter().map(|p| p * h).collect();
    extrude(&pts, f.thickness_mm())
}

/// Twice the area of a polygon, positive when it goes round counter-clockwise.
fn area2(p: &[Vec2]) -> f32 {
    (0..p.len()).map(|i| p[i].perp_dot(p[(i + 1) % p.len()])).sum()
}

/// Cuts a simple polygon into triangles by ear clipping. The points may go either way round; the triangles come back counter-clockwise.
pub fn triangulate(poly: &[Vec2]) -> Vec<[u32; 3]> {
    let n = poly.len();
    if n < 3 {
        return Vec::new();
    }
    let mut ring: Vec<u32> = (0..n as u32).collect();
    if area2(poly) < 0.0 {
        ring.reverse();
    }
    let at = |i: u32| poly[i as usize];
    let inside = |a: Vec2, b: Vec2, c: Vec2, p: Vec2| (b - a).perp_dot(p - a) >= 0.0 && (c - b).perp_dot(p - b) >= 0.0 && (a - c).perp_dot(p - c) >= 0.0;
    let mut out = Vec::with_capacity(n - 2);
    let mut guard = 0;
    while ring.len() > 3 && guard < n * n {
        guard += 1;
        let m = ring.len();
        let mut clipped = false;
        for k in 0..m {
            let (ia, ib, ic) = (ring[(k + m - 1) % m], ring[k], ring[(k + 1) % m]);
            let (a, b, c) = (at(ia), at(ib), at(ic));
            // A corner that turns the wrong way, or a sliver with no area, isn't an ear.
            if (b - a).perp_dot(c - b) <= 1e-9 {
                continue;
            }
            let blocked = ring.iter().any(|&j| j != ia && j != ib && j != ic && at(j) != a && at(j) != b && at(j) != c && inside(a, b, c, at(j)));
            if blocked {
                continue;
            }
            out.push([ia, ib, ic]);
            ring.remove(k);
            clipped = true;
            break;
        }
        if !clipped {
            // A polygon that touches itself has no ear to find; take the corner that is flattest and carry on, so a bad outline still ends.
            let m = ring.len();
            out.push([ring[m - 1], ring[0], ring[1]]);
            ring.remove(0);
        }
    }
    if ring.len() == 3 {
        out.push([ring[0], ring[1], ring[2]]);
    }
    out
}

/// A silhouette pushed back `depth` (half in front of z = 0, half behind): the points of the front, the points of the back, the two lids and
/// the wall between, all sharing the rim's points so it is one closed surface.
pub fn extrude(poly: &[Vec2], depth: f32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let n = poly.len() as u32;
    let flip = area2(poly) < 0.0;
    let order: Vec<u32> = if flip { (0..n).rev().collect() } else { (0..n).collect() };
    let mut pos: Vec<Vec3> = poly.iter().map(|p| p.extend(depth * 0.5)).collect();
    pos.extend(poly.iter().map(|p| p.extend(-depth * 0.5)));
    let mut tris = triangulate(poly);
    // The back lid faces the other way.
    tris.extend(tris.clone().into_iter().map(|[a, b, c]| [c + n, b + n, a + n]));
    for w in 0..n as usize {
        let (i, j) = (order[w], order[(w + 1) % n as usize]);
        tris.push([i, i + n, j + n]);
        tris.push([i, j + n, j]);
    }
    // The wall's winding follows the outline's direction: if the volume came out inside out, turn the lot.
    if volume(&pos, &tris) < 0.0 {
        for t in &mut tris {
            t.swap(1, 2);
        }
    }
    (pos, tris)
}

/// The volume a closed surface holds (negative when it is wound inside out).
pub fn volume(pos: &[Vec3], tris: &[[u32; 3]]) -> f32 {
    tris.iter()
        .map(|t| {
            let [a, b, c] = t.map(|v| pos[v as usize]);
            a.dot(b.cross(c)) / 6.0
        })
        .sum()
}

/// Where each figure stands, as the matrix that takes its millimetres to the scene (whose unit is `unit_mm` millimetres): in a row to the
/// right of the model's box, on the floor it stands on, with a gap, each turned about its own vertical by `yaw` (the way round that points
/// its face at `yaw`'s side: 0 faces +z). `min` and `max` are the box round the model, in scene units.
pub fn layout(figures: &[Figure], unit_mm: f32, min: Vec3, max: Vec3, yaw: f32) -> Vec<(Figure, Mat4)> {
    let scale = 1.0 / unit_mm.max(1e-9);
    let gap = 6.0 * scale;
    let mut x = max.x + gap;
    let mut out = Vec::new();
    // The thickness is behind the middle of the model's depth, so the figures stand level with it.
    let z = (min.z + max.z) * 0.5;
    for &f in figures {
        let w = f.width_mm() * scale;
        out.push((f, Mat4::from_translation(Vec3::new(x + w * 0.5, min.y, z)) * Mat4::from_rotation_y(yaw) * Mat4::from_scale(Vec3::splat(scale))));
        x += w + gap;
    }
    out
}

/// The smallest box that holds the model and every figure in a row beside it (scene units), for framing the view on the lot.
pub fn reach(figures: &[Figure], unit_mm: f32, min: Vec3, max: Vec3) -> (Vec3, Vec3) {
    let scale = 1.0 / unit_mm.max(1e-9);
    let mut hi = max;
    for (f, m) in layout(figures, unit_mm, min, max, 0.0) {
        let foot = m.transform_point3(Vec3::ZERO);
        hi.x = hi.x.max(foot.x + f.width_mm() * 0.5 * scale);
        hi.y = hi.y.max(foot.y + f.height_mm() * scale);
    }
    (min, hi)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_figure_is_a_closed_surface_that_holds_something_and_stands_at_its_height() {
        for f in Figure::ALL {
            let (pos, tris) = mesh(f);
            // Every point is used and every edge is shared by exactly two triangles, one each way.
            let mut edges = std::collections::HashMap::new();
            for t in &tris {
                for k in 0..3 {
                    *edges.entry((t[k], t[(k + 1) % 3])).or_insert(0) += 1;
                }
            }
            for (&(a, b), &n) in &edges {
                assert_eq!(n, 1, "{f:?}: edge {a}-{b} is used {n} times the same way");
                assert!(edges.contains_key(&(b, a)), "{f:?}: edge {a}-{b} has nothing coming back along it");
            }
            assert!(volume(&pos, &tris) > 0.0, "{f:?} is inside out");
            let top = pos.iter().map(|p| p.y).fold(f32::MIN, f32::max);
            let bottom = pos.iter().map(|p| p.y).fold(f32::MAX, f32::min);
            assert!((top - f.height_mm()).abs() < 1e-3 && bottom.abs() < 1e-3, "{f:?} spans {bottom} to {top}");
        }
    }

    #[test]
    fn the_ear_clipper_cuts_every_outline_into_exactly_its_own_area() {
        for f in Figure::ALL {
            let poly = outline(f);
            let tris = triangulate(&poly);
            assert_eq!(tris.len(), poly.len() - 2, "{f:?}");
            let area: f32 = tris.iter().map(|t| area2(&[poly[t[0] as usize], poly[t[1] as usize], poly[t[2] as usize]]) / 2.0).sum();
            assert!((area - area2(&poly).abs() / 2.0).abs() < 1e-4, "{f:?}: {area} against {}", area2(&poly).abs() / 2.0);
        }
    }

    #[test]
    fn the_coin_is_the_size_of_a_coin() {
        let (pos, tris) = mesh(Figure::Coin);
        let v = volume(&pos, &tris);
        // A 48 sided disc a little under a perfect one: 24 mm across, 1.75 thick.
        let disc = std::f32::consts::PI * 12.0 * 12.0 * 1.75;
        assert!(v < disc && v > disc * 0.98, "{v} against {disc}");
    }

    #[test]
    fn the_ear_clipper_covers_a_shape_with_a_dent_exactly() {
        // An L: area 3.
        let l = [Vec2::new(0.0, 0.0), Vec2::new(2.0, 0.0), Vec2::new(2.0, 1.0), Vec2::new(1.0, 1.0), Vec2::new(1.0, 2.0), Vec2::new(0.0, 2.0)];
        for poly in [l.to_vec(), l.iter().rev().copied().collect::<Vec<_>>()] {
            let tris = triangulate(&poly);
            assert_eq!(tris.len(), 4);
            let area: f32 = tris.iter().map(|t| area2(&[poly[t[0] as usize], poly[t[1] as usize], poly[t[2] as usize]]) / 2.0).sum();
            assert!((area - 3.0).abs() < 1e-5, "{area}");
        }
    }

    #[test]
    fn the_figures_stand_in_a_row_beside_the_model_in_its_own_unit() {
        let (min, max) = (Vec3::new(-1.0, 2.0, -1.0), Vec3::new(3.0, 5.0, 1.0));
        // In centimetres a 32 mm figure is 3.2 units tall.
        let row = layout(&[Figure::Mini32, Figure::Coin], 10.0, min, max, 0.0);
        assert_eq!(row.len(), 2);
        let foot = row[0].1.transform_point3(Vec3::ZERO);
        let head = row[0].1.transform_point3(Vec3::Y * 32.0);
        assert!((head.y - foot.y - 3.2).abs() < 1e-5 && foot.y == 2.0, "{foot} {head}");
        // Beside the box and not inside it, and the coin past the first figure.
        assert!(foot.x > max.x && row[1].1.transform_point3(Vec3::ZERO).x > foot.x);
    }

    #[test]
    fn the_reach_holds_the_model_and_every_figure() {
        let (min, max) = (Vec3::new(-1.0, 0.0, -1.0), Vec3::new(1.0, 2.0, 1.0));
        let (lo, hi) = reach(&[Figure::Mini28, Figure::Hand], 1.0, min, max);
        assert_eq!(lo, min);
        // The hand is 190 tall and the row is wider than the model.
        assert!(hi.y >= 190.0 && hi.x > max.x + 28.0);
        assert_eq!(reach(&[], 1.0, min, max), (min, max));
    }

    #[test]
    fn a_figure_turns_about_its_own_vertical_to_face_the_way_asked() {
        let (min, max) = (Vec3::ZERO, Vec3::ONE);
        let quarter = std::f32::consts::FRAC_PI_2;
        let facing = |yaw: f32| layout(&[Figure::Mini28], 1.0, min, max, yaw)[0].1.transform_vector3(Vec3::Z).normalize();
        assert!((facing(0.0) - Vec3::Z).length() < 1e-5);
        assert!((facing(quarter) - Vec3::X).length() < 1e-5);
        // It stands in the same place whichever way it faces.
        let foot = |yaw: f32| layout(&[Figure::Mini28], 1.0, min, max, yaw)[0].1.transform_point3(Vec3::ZERO);
        assert!((foot(0.0) - foot(quarter)).length() < 1e-5);
    }

    #[test]
    fn the_bases_the_plinth_and_the_person_are_the_size_they_are_named() {
        let span = |f: Figure| {
            let (pos, _) = mesh(f);
            let (lo, hi) = pos.iter().fold((Vec3::MAX, Vec3::MIN), |(lo, hi), p| (lo.min(*p), hi.max(*p)));
            hi - lo
        };
        let (b28, b32) = (span(Figure::Base28), span(Figure::Base32));
        assert!((b28.x - 28.0).abs() < 0.1 && (b28.z - 28.0).abs() < 0.1 && (b28.y - 3.0).abs() < 1e-4, "{b28}");
        assert!((b32.x - 32.0).abs() < 0.1 && (b32.z - 32.0).abs() < 0.1, "{b32}");
        // The plinth is 75 mm square at the foot.
        let p = span(Figure::Plinth75);
        assert!((p.x - 75.0).abs() < 1e-3 && (p.z - 75.0).abs() < 1e-3, "{p}");
        // A person stands 180 cm tall, and the width the layout uses is the mesh's own.
        assert!((span(Figure::Person).y - 1800.0).abs() < 0.5);
        for f in [Figure::Base28, Figure::Base32, Figure::Plinth75, Figure::Person] {
            assert!((f.width_mm() - span(f).x).abs() < 0.2, "{f:?}: {} against {}", f.width_mm(), span(f).x);
        }
    }

    #[test]
    fn each_figure_has_a_place_of_its_own_on_the_card() {
        let ids: std::collections::HashSet<u64> = Figure::ALL.iter().map(|f| f.id()).collect();
        assert_eq!(ids.len(), Figure::ALL.len());
        for f in Figure::ALL {
            assert_eq!(Figure::from_slug(f.slug()), Some(f));
        }
    }
}
