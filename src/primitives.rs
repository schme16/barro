//! The shapes a model can start from: sphere, rounded cube, capsule, cylinder, torus, plane, and the eye and its cornea, made from the numbers in
//! [`Settings`] so they can be changed live (the window rebuilds on a worker as a slider moves; see `app/primitives.rs`).
//!
//! Everything but the sphere is drawn as a grid of quads first, so the density is the same all over and no pole
//! gathers triangles: a box is six grids that share their rims, and rounding it pushes the grid's points onto the arcs. Each
//! quad is then cut into two triangles along its shorter diagonal, which on an even grid is the same way everywhere (every inside
//! point has six neighbours, which is what Loop subdivision, remesh and the brushes like best) and on a squeezed one is the cut
//! that leaves the better triangles. The sphere is the icosphere Barro has always started from.
//!
//! The eye is a ball with the iris and pupil as face sets of their own (sclera, iris, pupil), for stylised characters. It is the same box
//! grid as the cylinder, bent into a ball with its axis along +Z (the way the eye looks): a square grid of quads at each end, drawn out to a
//! disc, and rings of points between them at chosen angles from the front, so no pole gathers triangles, and the ring at the pupil's edge and
//! the ring at the iris's edge are rings of points, which makes each face set's border a true circle. The cornea is the same ball a few per
//! cent bigger, whole or only a cap over the front, to be a second object. A pair comes from **Mirror** in the Objects panel (the eye is
//! built on the middle of the scene, so mirrored across X it stands where its other half would).
//!
//! Sizes are in the model's own units (the sphere Barro starts with has a radius of 1). Every shape is made centred on the origin;
//! where it stands in the scene is the object's own placement.

use crate::theme::Menus as _;
use glam::Vec3;

use crate::blobs::Blobs;
use crate::mesh::SculptMesh;
use crate::starters::Figure;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Sphere,
    RoundedCube,
    Capsule,
    Cylinder,
    Torus,
    Plane,
    /// A ball with the iris and pupil as face sets, looking along +Z.
    Eye,
    /// The clear shell over an eye: a ball a few per cent bigger than it, or a cap of one over its front.
    Cornea,
    /// Balls and capsules that melt into each other (`blobs.rs`), meshed from their signed distance.
    Blobs,
    /// The starter figures (`starters.rs`): not shapes with sliders, but bodies to sculpt from.
    Male,
    Female,
    MaleStylised,
    FemaleStylised,
    Child,
    Head,
    Hand,
    Dog,
    Cat,
    Bird,
}

impl Kind {
    pub const ALL: [Kind; 9] = [Kind::Sphere, Kind::RoundedCube, Kind::Capsule, Kind::Cylinder, Kind::Torus, Kind::Plane, Kind::Eye, Kind::Cornea, Kind::Blobs];

    /// The ten starter figures.
    pub const STARTERS: [Kind; 10] = [Kind::Male, Kind::Female, Kind::MaleStylised, Kind::FemaleStylised, Kind::Child, Kind::Head, Kind::Hand, Kind::Dog, Kind::Cat, Kind::Bird];
    /// Every kind there is, shapes first.
    pub const EVERY: [Kind; 19] = [
        Kind::Sphere,
        Kind::RoundedCube,
        Kind::Capsule,
        Kind::Cylinder,
        Kind::Torus,
        Kind::Plane,
        Kind::Eye,
        Kind::Cornea,
        Kind::Blobs,
        Kind::Male,
        Kind::Female,
        Kind::MaleStylised,
        Kind::FemaleStylised,
        Kind::Child,
        Kind::Head,
        Kind::Hand,
        Kind::Dog,
        Kind::Cat,
        Kind::Bird,
    ];

    /// The figure, when this is one of the starters.
    pub fn figure(self) -> Option<Figure> {
        match self {
            Kind::Male => Some(Figure::Male),
            Kind::Female => Some(Figure::Female),
            Kind::MaleStylised => Some(Figure::MaleStylised),
            Kind::FemaleStylised => Some(Figure::FemaleStylised),
            Kind::Child => Some(Figure::Child),
            Kind::Head => Some(Figure::Head),
            Kind::Hand => Some(Figure::Hand),
            Kind::Dog => Some(Figure::Dog),
            Kind::Cat => Some(Figure::Cat),
            Kind::Bird => Some(Figure::Bird),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Male => "Male",
            Kind::Female => "Female",
            Kind::MaleStylised => "Male, stylised",
            Kind::FemaleStylised => "Female, stylised",
            Kind::Child => "Child",
            Kind::Head => "Head",
            Kind::Hand => "Hand",
            Kind::Dog => "Dog",
            Kind::Cat => "Cat",
            Kind::Bird => "Bird",
            Kind::Sphere => "Sphere",
            Kind::RoundedCube => "Rounded cube",
            Kind::Capsule => "Capsule",
            Kind::Cylinder => "Cylinder",
            Kind::Torus => "Torus",
            Kind::Plane => "Plane",
            Kind::Eye => "Eye",
            Kind::Cornea => "Cornea",
            Kind::Blobs => "Blobs",
        }
    }

    /// A line for the menu.
    pub fn hint(self) -> &'static str {
        if let Some(f) = self.figure() {
            return f.hint();
        }
        match self {
            Kind::Male | Kind::Female | Kind::MaleStylised | Kind::FemaleStylised | Kind::Child | Kind::Head | Kind::Hand | Kind::Dog | Kind::Cat | Kind::Bird => "",
            Kind::Sphere => "Even triangles all over, the way Barro starts",
            Kind::RoundedCube => "A box with its edges and corners rounded off, as far as a sphere when the rounding is as big as the box",
            Kind::Capsule => "A tube with a round end each side",
            Kind::Cylinder => "A tube with flat ends, or none",
            Kind::Torus => "A ring, like a doughnut",
            Kind::Plane => "A flat sheet, for cloth, walls and ground",
            Kind::Eye => "An eyeball for a stylised character, looking along +Z, with the iris a gentle dish and its rings of points on the iris's and pupil's edges. Face sets: 1 sclera, 2 iris, 3 pupil. Mirror it across X for the other eye",
            Kind::Cornea => "The clear shell over an eye: a ball a few per cent bigger than it (the Eye's radius, plus 4%), whole or only a cap over the front",
            Kind::Blobs => "Balls and capsules that melt into each other where they meet, moved live; Make it clay turns them into one mesh",
        }
    }

    /// Whether the shape is one closed skin (a plane, and a tube with no ends, have an edge).
    #[cfg(test)]
    pub fn closed(self, caps: bool) -> bool {
        match self {
            Kind::Plane | Kind::Cornea => false,
            Kind::Cylinder => caps,
            _ => true,
        }
    }
}

/// What a primitive is made from. The fields a shape doesn't use are kept so that switching shape and back finds them as they were.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Settings {
    pub kind: Kind,
    /// Width, height and depth of the box, the sheet (width and depth) or the tube (the height).
    pub size: Vec3,
    /// How far the box's edges are rounded off, up to half its smallest side.
    pub rounding: f32,
    /// The radius of the sphere, the capsule, the cylinder, or the torus's ring.
    pub radius: f32,
    /// The torus's thickness: the radius of its tube.
    pub thickness: f32,
    /// Quads along the longest side (the sphere takes `level`): the detail. All the shape's quads are about the same size.
    pub detail: u32,
    /// The sphere's icosphere level.
    pub level: u32,
    /// A cylinder's flat ends.
    pub caps: bool,
    /// How many scene units a metre is, for the starter figures (they are real sizes: 1000 when the scene is in millimetres, 1 in metres).
    pub per_m: f32,
    /// The eye's iris, as the angle in degrees from the front to its edge (half the angle it spans).
    pub iris: f32,
    /// The eye's pupil, as the angle in degrees from the front to its edge (less than the iris's).
    pub pupil: f32,
    /// How far the iris is dished: 0 follows the ball, 1 is flat across, more hollows it.
    pub dish: f32,
    /// The cornea's reach in degrees from the front: 180 is a whole ball, less is a cap.
    pub cap: f32,
    /// The blobs' balls and capsules, and how far they melt into each other (`detail` is their cells along the longest side).
    pub blobs: Blobs,
}

impl Settings {
    pub fn new(kind: Kind) -> Settings {
        Settings { kind, size: Vec3::new(1.6, 1.6, 1.6), rounding: 0.3, radius: 1.0, thickness: 0.35, detail: 24, level: 5, caps: true, per_m: 1.0, blobs: Blobs::default(), iris: 35.0, pupil: 14.0, dish: 1.15, cap: 70.0 }.fitted()
    }

    /// The starting numbers of a shape, made to suit it.
    pub fn starting(kind: Kind) -> Settings {
        let mut s = Settings::new(kind);
        match kind {
            Kind::Sphere => s.radius = 1.0,
            Kind::RoundedCube => (s.size, s.rounding) = (Vec3::splat(1.6), 0.3),
            Kind::Capsule => (s.radius, s.size.y) = (0.6, 2.4),
            Kind::Cylinder => (s.radius, s.size.y) = (0.7, 1.6),
            Kind::Torus => (s.radius, s.thickness) = (1.0, 0.35),
            Kind::Plane => (s.size.x, s.size.z) = (2.4, 2.4),
            Kind::Eye => (s.radius, s.detail) = (1.0, 48),
            // A few per cent over the eye's radius, so it stands clear of the iris's dish.
            Kind::Cornea => (s.radius, s.detail) = (1.0 * CORNEA_OVER, 48),
            Kind::Blobs => s.detail = 56,
            _ => {}
        }
        s.fitted()
    }

    /// The same numbers brought inside what the shape can be (a rounding can't be bigger than the box, a torus can't swallow its own hole).
    pub fn fitted(mut self) -> Settings {
        self.size = self.size.max(Vec3::splat(0.02));
        self.radius = self.radius.max(0.01);
        self.thickness = self.thickness.clamp(0.01, self.radius * 0.99);
        self.rounding = self.rounding.clamp(0.0, self.size.min_element() * 0.5);
        if self.kind == Kind::Capsule {
            self.size.y = self.size.y.max(self.radius * 2.0);
        }
        self.iris = self.iris.clamp(5.0, 80.0);
        self.pupil = self.pupil.clamp(2.0, self.iris * 0.9);
        self.dish = self.dish.clamp(0.0, 2.0);
        self.cap = if self.cap > 179.0 { 180.0 } else { self.cap.clamp(15.0, 180.0) };
        self.detail = self.detail.clamp(if self.kind == Kind::Blobs { crate::blobs::MIN_DETAIL } else { MIN_DETAIL }, MAX_DETAIL);
        self.blobs = self.blobs.fitted();
        self.level = self.level.min(MAX_LEVEL);
        self
    }

    /// How far the shape reaches from its middle along the unit direction `n`: how far from a surface its middle has to be for it to stand on it.
    pub fn support(&self, n: Vec3) -> f32 {
        let s = self.fitted();
        let n_signed = n;
        let n = n.abs();
        let side = (1.0 - n.y * n.y).max(0.0).sqrt();
        match s.kind {
            Kind::Sphere | Kind::Eye | Kind::Cornea => s.radius,
            Kind::RoundedCube => {
                let r = s.rounding_now();
                (s.size * 0.5 - Vec3::splat(r)).max(Vec3::ZERO).dot(n) + r
            }
            Kind::Capsule => (s.size.y * 0.5 - s.radius) * n.y + s.radius,
            Kind::Cylinder => s.radius * side + s.size.y * 0.5 * n.y,
            Kind::Torus => s.radius * side + s.thickness,
            Kind::Plane => 0.02,
            Kind::Blobs => s.blobs.support(n_signed),
            _ => s.kind.figure().map_or(0.0, |f| f.half_extent().dot(n) * s.per_m),
        }
    }

    /// The rounding the box can have at its size.
    fn rounding_now(&self) -> f32 {
        self.rounding.clamp(0.0, self.size.min_element() * 0.5)
    }

    /// The triangles it will have, without making it.
    pub fn triangles(&self) -> usize {
        let s = self.fitted();
        match s.kind {
            Kind::Sphere => 20 * 4usize.pow(s.level),
            // Counted by making it: the lattice decides, so this is for tests and tools, not for a popover that asks every frame.
            Kind::Blobs => raw(&s).1.len(),
            k if k.figure().is_some() => k.figure().map_or(0, |f| f.triangles()),
            _ => shape(&s).tris,
        }
    }

    /// Makes the mesh, on whatever thread asks. The numbers are kept as they were typed or dragged (a rounding asked for while the box was
    /// still thin comes back when the box grows), and brought inside what the shape can be here.
    pub fn build(&self) -> SculptMesh {
        let s = self.fitted();
        match s.kind {
            Kind::Sphere => SculptMesh::icosphere(s.level, s.radius),
            k if k.figure().is_some() => crate::starters::build_scaled(k.figure().expect("checked"), s.per_m),
            Kind::Eye => {
                let (pos, tris) = raw(&s);
                let mut mesh = SculptMesh::new(pos, tris);
                let ids = eye_sets(&mesh.pos, &mesh.tris, s.iris.to_radians(), s.pupil.to_radians());
                mesh.sets.install(ids, &mesh.tris, &mesh.adj, mesh.pos.len());
                mesh
            }
            _ => {
                let (pos, tris) = raw(&s);
                SculptMesh::new(pos, tris)
            }
        }
    }
}

/// The list of shapes, to add or to replace the object in hand with: sets what was `chosen` (and the second half, whether it replaces).
pub fn shape_menu(ui: &mut egui::Ui, chosen: &mut Option<(Kind, bool)>) {
    for kind in Kind::ALL {
        if ui.button(kind.name()).on_hover_text(kind.hint()).clicked() {
            *chosen = Some((kind, false));
            ui.close();
        }
    }
    ui.menu("Starter figures", |ui| {
        for kind in Kind::STARTERS {
            if ui.button(kind.name()).on_hover_text(kind.hint()).clicked() {
                *chosen = Some((kind, false));
                ui.close();
            }
        }
    });
    ui.separator();
    ui.menu("Replace the object in hand with", |ui| {
        for kind in Kind::ALL.into_iter().chain(Kind::STARTERS) {
            if ui.button(kind.name()).on_hover_text(kind.hint()).clicked() {
                *chosen = Some((kind, true));
                ui.close();
            }
        }
    });
}

pub const MIN_DETAIL: u32 = 4;
pub const MAX_DETAIL: u32 = 160;
pub const MAX_LEVEL: u32 = 9;

/// The raw points and triangles (a sphere's too: `build` gives that one as the icosphere).
pub fn raw(s: &Settings) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let s = s.fitted();
    match s.kind {
        Kind::Sphere => {
            let m = SculptMesh::icosphere(s.level, s.radius);
            (m.pos.clone(), (*m.tris).clone())
        }
        Kind::RoundedCube => rounded_box(s.size * 0.5, s.rounding_now(), edge(&s)),
        Kind::Capsule => {
            let r = s.radius;
            rounded_box(Vec3::new(r, s.size.y * 0.5, r), r, edge(&s))
        }
        Kind::Cylinder => cylinder(s.radius, s.size.y, s.caps, edge(&s)),
        Kind::Torus => torus(s.radius, s.thickness, edge(&s)),
        Kind::Plane => plane(s.size.x, s.size.z, edge(&s)),
        Kind::Eye => {
            let (rings, n) = eye_rings(&s);
            let (iris, dish) = (s.iris.to_radians(), s.dish);
            ball(&rings, n, true, |t| s.radius * (1.0 - eye_dip(t, iris, dish)))
        }
        Kind::Cornea => {
            let (rings, n) = cornea_rings(&s);
            ball(&rings, n, s.cap >= 180.0, |_| s.radius)
        }
        Kind::Blobs => s.blobs.mesh(s.detail),
        k => crate::starters::solid(k.figure().expect("a figure")),
    }
}

/// How big the shape's quads are: its longest side over its detail.
fn edge(s: &Settings) -> f32 {
    let longest = match s.kind {
        Kind::Sphere => s.radius * 2.0,
        Kind::RoundedCube => s.size.max_element(),
        Kind::Capsule => s.size.y.max(s.radius * 2.0),
        Kind::Cylinder => s.size.y.max(s.radius * 2.0),
        Kind::Torus => (s.radius + s.thickness) * 2.0,
        Kind::Plane => s.size.x.max(s.size.z),
        Kind::Eye | Kind::Cornea => s.radius * 2.0,
        _ => 1.0,
    };
    longest / s.detail as f32
}

/// What a shape will come to, counted without making it.
struct Shape {
    tris: usize,
}

fn shape(s: &Settings) -> Shape {
    let s = s.fitted();
    let e = edge(&s);
    let quads = match s.kind {
        Kind::Sphere => 0,
        Kind::RoundedCube => box_quads(&box_axes(s.size * 0.5, s.rounding_now(), e)),
        Kind::Capsule => {
            let r = s.radius;
            box_quads(&box_axes(Vec3::new(r, s.size.y * 0.5, r), r, e))
        }
        Kind::Cylinder => {
            let (n, ny) = (ring_quarter(s.radius, e), steps(s.size.y, e));
            4 * n * ny + if s.caps { 2 * n * n } else { 0 }
        }
        Kind::Torus => ring_count(s.radius, e) * ring_count(s.thickness, e),
        Kind::Plane => steps(s.size.x, e) * steps(s.size.z, e),
        Kind::Eye => {
            let (rings, n) = eye_rings(&s);
            ball_quads(&rings, n, true)
        }
        Kind::Cornea => {
            let (rings, n) = cornea_rings(&s);
            ball_quads(&rings, n, s.cap >= 180.0)
        }
        k => k.figure().map_or(0, |f| f.triangles() / 2),
    };
    Shape { tris: quads * 2 }
}

/// How many pieces a length is cut into for edges about `e` long.
fn steps(len: f32, e: f32) -> usize {
    ((len / e).round() as usize).max(1)
}

/// The edges along a quarter turn of a circle of radius `r` (at least two, so a ring has eight).
fn ring_quarter(r: f32, e: f32) -> usize {
    ((std::f32::consts::FRAC_PI_2 * r / e).round() as usize).max(2)
}

/// The edges all the way round a circle of radius `r`, a multiple of four (at least eight).
fn ring_count(r: f32, e: f32) -> usize {
    ring_quarter(r, e) * 4
}

/// The positions along one axis of a rounded box with half-side `h` and rounding `r` (a straight run between the roundings, and
/// a corner's arc cut into even angles on each side of it), from one end to the other.
fn axis_samples(h: f32, r: f32, e: f32) -> Vec<f32> {
    let flat = (h - r).max(0.0);
    let mut one_side = Vec::new();
    if r > 1e-6 {
        // An arc of a quarter turn is two faces' worth of 45 degrees, so each face holds half the edges of the arc.
        let m = ((std::f32::consts::FRAC_PI_2 * r / e / 2.0).round() as usize).max(1);
        for j in 1..=m {
            one_side.push(flat + r * (j as f32 / m as f32 * std::f32::consts::FRAC_PI_4).tan());
        }
    }
    let n = steps(2.0 * flat, e);
    let mut out: Vec<f32> = one_side.iter().rev().map(|v| -v).collect();
    if flat > 1e-6 {
        out.extend((0..=n).map(|i| -flat + 2.0 * flat * i as f32 / n as f32));
    } else {
        out.push(0.0);
    }
    out.extend(one_side);
    out
}

fn box_axes(half: Vec3, r: f32, e: f32) -> [Vec<f32>; 3] {
    [axis_samples(half.x, r, e), axis_samples(half.y, r, e), axis_samples(half.z, r, e)]
}

/// The quads of the six faces of a grid with these many samples along each axis.
fn box_quads(a: &[Vec<f32>; 3]) -> usize {
    let (x, y, z) = (a[0].len() - 1, a[1].len() - 1, a[2].len() - 1);
    2 * (x * y + y * z + z * x)
}

/// Cuts a quad into two triangles along its shorter diagonal (the first corner's, when they are the same).
fn cut(out: &mut Vec<[u32; 3]>, pos: &[Vec3], q: [u32; 4]) {
    let d = |a: u32, b: u32| pos[a as usize].distance_squared(pos[b as usize]);
    if d(q[1], q[3]) < d(q[0], q[2]) * 0.999 {
        out.push([q[0], q[1], q[3]]);
        out.push([q[1], q[2], q[3]]);
    } else {
        out.push([q[0], q[1], q[2]]);
        out.push([q[0], q[2], q[3]]);
    }
}

/// A grid on the six faces of a box whose sample positions are given along each axis, every point then taken through `place`.
/// The faces share their rim points, so the skin is one closed surface. `ends` leaves the two faces across the second axis open.
fn box_grid(axes: &[Vec<f32>; 3], ends: bool, place: impl Fn(Vec3) -> Vec3) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let n = [axes[0].len(), axes[1].len(), axes[2].len()];
    let side = |i: usize, k: usize| i == 0 || i == n[0] - 1 || k == 0 || k == n[2] - 1;
    // Without ends the points that only the two end faces have are left out, so no point is left unused.
    let on_skin = |i: usize, j: usize, k: usize| side(i, k) || (ends && (j == 0 || j == n[1] - 1));
    // Every grid point on the skin gets a number, in the order they are met.
    let mut id = vec![u32::MAX; n[0] * n[1] * n[2]];
    let mut pos = Vec::new();
    for i in 0..n[0] {
        for j in 0..n[1] {
            for k in 0..n[2] {
                if on_skin(i, j, k) {
                    id[(i * n[1] + j) * n[2] + k] = pos.len() as u32;
                    pos.push(place(Vec3::new(axes[0][i], axes[1][j], axes[2][k])));
                }
            }
        }
    }
    let at = |i: usize, j: usize, k: usize| id[(i * n[1] + j) * n[2] + k];
    let mut tris = Vec::new();
    // For each face: the axis it faces along, and its two others in turn (x y z, y z x, z x y), so that a quad's corners
    // taken a, b, c, d go round counter-clockwise seen from outside on the + face, and the other way on the - face.
    for axis in 0..3 {
        if !ends && axis == 1 {
            continue;
        }
        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
        for side in [0usize, 1] {
            let fixed = if side == 1 { n[axis] - 1 } else { 0 };
            for a in 0..n[u] - 1 {
                for b in 0..n[v] - 1 {
                    let corner = |du: usize, dv: usize| {
                        let mut ijk = [0usize; 3];
                        ijk[axis] = fixed;
                        ijk[u] = a + du;
                        ijk[v] = b + dv;
                        at(ijk[0], ijk[1], ijk[2])
                    };
                    let q = if side == 1 { [corner(0, 0), corner(1, 0), corner(1, 1), corner(0, 1)] } else { [corner(0, 0), corner(0, 1), corner(1, 1), corner(1, 0)] };
                    cut(&mut tris, &pos, q);
                }
            }
        }
    }
    (pos, tris)
}

/// A box of half-sides `half` with its edges and corners rounded to radius `r`: each point of the box's skin is taken to the middle of the
/// flat part and pushed out along the way it points from there. A capsule is the same with a radius as big as its width, and a sphere
/// the same with the radius as big as the box.
pub fn rounded_box(half: Vec3, r: f32, e: f32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let r = r.clamp(0.0, half.min_element());
    let inner = half - Vec3::splat(r);
    let axes = box_axes(half, r, e);
    box_grid(&axes, true, |p| {
        let core = p.clamp(-inner, inner);
        let d = p - core;
        if r <= 1e-6 || d.length_squared() < 1e-12 { p } else { core + d.normalize() * r }
    })
}

/// A tube of radius `r` and the given height, with flat ends if `caps`. The ends are squares of points drawn out to a circle, the
/// sides the rim of the same grid, so the rings round the tube and across the ends all share their points.
pub fn cylinder(r: f32, height: f32, caps: bool, e: f32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let n = ring_quarter(r, e);
    // The square's points are spaced by angle, so the rim ends up at even angles round the circle and the quads in the middle match the rim's.
    let across: Vec<f32> = (0..=n).map(|i| (-std::f32::consts::FRAC_PI_4 + std::f32::consts::FRAC_PI_2 * i as f32 / n as f32).tan()).collect();
    let nh = steps(height, e);
    let up: Vec<f32> = (0..=nh).map(|i| -height * 0.5 + height * i as f32 / nh as f32).collect();
    let axes = [across.clone(), up, across];
    box_grid(&axes, caps, |p| {
        // The square of side two drawn out to the circle of radius one, along the lines from the middle.
        let flat = glam::Vec2::new(p.x, p.z);
        let m = flat.x.abs().max(flat.y.abs());
        let xz = if flat.length_squared() < 1e-12 { flat } else { flat * (m / flat.length()) };
        Vec3::new(xz.x * r, p.y, xz.y * r)
    })
}

/// A ring of tube radius `t` round a circle of radius `r` in the XZ plane, lying flat (Y up).
pub fn torus(r: f32, t: f32, e: f32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let (nu, nv) = (ring_count(r, e), ring_count(t, e));
    let mut pos = Vec::with_capacity(nu * nv);
    for i in 0..nu {
        let u = std::f32::consts::TAU * i as f32 / nu as f32;
        let (su, cu) = u.sin_cos();
        for j in 0..nv {
            let v = std::f32::consts::TAU * j as f32 / nv as f32;
            let (sv, cv) = v.sin_cos();
            let out = r + t * cv;
            pos.push(Vec3::new(out * cu, t * sv, out * su));
        }
    }
    let at = |i: usize, j: usize| ((i % nu) * nv + j % nv) as u32;
    let mut tris = Vec::with_capacity(nu * nv * 2);
    for i in 0..nu {
        for j in 0..nv {
            // Going round the ring (u, towards +Z from +X) and round the tube (v, up from the outside) is clockwise seen from outside, so the other way is taken.
            cut(&mut tris, &pos, [at(i, j), at(i, j + 1), at(i + 1, j + 1), at(i + 1, j)]);
        }
    }
    (pos, tris)
}

/// A flat sheet lying in the XZ plane facing up, `w` wide (X) and `d` deep (Z).
pub fn plane(w: f32, d: f32, e: f32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let (nx, nz) = (steps(w, e), steps(d, e));
    let mut pos = Vec::with_capacity((nx + 1) * (nz + 1));
    for i in 0..=nx {
        for k in 0..=nz {
            pos.push(Vec3::new(-w * 0.5 + w * i as f32 / nx as f32, 0.0, -d * 0.5 + d * k as f32 / nz as f32));
        }
    }
    let at = |i: usize, k: usize| (i * (nz + 1) + k) as u32;
    let mut tris = Vec::with_capacity(nx * nz * 2);
    for i in 0..nx {
        for k in 0..nz {
            cut(&mut tris, &pos, [at(i, k), at(i, k + 1), at(i + 1, k + 1), at(i + 1, k)]);
        }
    }
    (pos, tris)
}

/// How much bigger than the eye its cornea starts out.
pub const CORNEA_OVER: f32 = 1.04;

/// The most the iris's dish may sink the surface, as a share of the radius (a dish asked for past it is held there, so a wide iris with a deep dish can't turn inside out).
const MAX_DIP: f32 = 0.4;

/// How far under the ball's surface (as a share of the radius) the eye is at the polar angle `t`: nothing outside the iris, and inside it a bowl
/// that is deepest in the middle, `dish` times what would make the iris flat across (the sunk middle is as far back as its edge when it is 1).
fn eye_dip(t: f32, iris: f32, dish: f32) -> f32 {
    if t >= iris {
        return 0.0;
    }
    let flat = 1.0 - iris.cos();
    (dish * flat).min(MAX_DIP) * (1.0 - (t / iris) * (t / iris))
}

/// The polar angles (from the front, ascending) of the rings of points of the eye, and how many quads a quarter turn of them holds. The first
/// is the pupil's edge and one further on is the iris's: the front cap inside the first is the pupil, the rings out to the second the iris.
/// The last is the edge of the back cap, which is as wide as the rows of quads there are as long as they are wide.
fn eye_rings(s: &Settings) -> (Vec<f32>, usize) {
    let (iris, pupil) = (s.iris.to_radians(), s.pupil.to_radians());
    let e = edge(s);
    // A ring is the same number of points all the way down, so the count is for a ring about as wide as the iris's edge and the equator are on average.
    let share = (1.0 + iris.sin()) * 0.5;
    let n = ring_quarter(s.radius * share, e);
    let back = share.asin().clamp(std::f32::consts::FRAC_PI_6, std::f32::consts::FRAC_PI_3);
    let end = std::f32::consts::PI - back;
    let (k1, k2) = (steps((iris - pupil) * s.radius, e).max(2), steps((end - iris) * s.radius, e).max(2));
    let mut rings: Vec<f32> = (0..=k1).map(|i| pupil + (iris - pupil) * i as f32 / k1 as f32).collect();
    // The iris's edge is where the first run ends, put there rather than worked out again, so the face set borders are exactly on a ring.
    rings[k1] = iris;
    rings.extend((1..=k2).map(|i| iris + (end - iris) * i as f32 / k2 as f32));
    (rings, n)
}

/// The same for the cornea: a whole ball has its caps 30 degrees wide, a cap of it has the front cap and runs out to the angle `cap` asks for.
fn cornea_rings(s: &Settings) -> (Vec<f32>, usize) {
    let cap = s.cap.to_radians();
    let whole = s.cap >= 180.0;
    let (front, last) = if whole { (std::f32::consts::FRAC_PI_6, std::f32::consts::PI - std::f32::consts::FRAC_PI_6) } else { ((cap * 0.4).min(std::f32::consts::FRAC_PI_6), cap) };
    let e = edge(s);
    let n = ring_quarter(s.radius * ((front + last) * 0.5).sin(), e);
    let k = steps((last - front) * s.radius, e);
    ((0..=k).map(|i| front + (last - front) * i as f32 / k as f32).collect(), n)
}

/// What a ball of these rings comes to in quads: a cap each end (the back one only if `closed`) and the belts between the rings.
fn ball_quads(rings: &[f32], n: usize, closed: bool) -> usize {
    n * n * if closed { 2 } else { 1 } + 4 * n * (rings.len() - 1)
}

/// A ball looking along +Z, from rings of points at these polar angles (ascending, the first the edge of the front cap and the last the edge of the back
/// one), each of `4 n` points, with a square grid of `n` by `n` quads drawn out to a disc at each end, so no point is a pole. `radius_at` is how far from the
/// middle the surface is at a polar angle. Not `closed`, the back cap is left off and the ball is a bowl open at the last ring.
fn ball(rings: &[f32], n: usize, closed: bool, radius_at: impl Fn(f32) -> f32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    use std::f32::consts::PI;
    let (first, last) = (rings[0], *rings.last().expect("a ball has rings"));
    // The box grid has its second axis going from the back to the front, so what it is given is the angle from the back.
    let up: Vec<f32> = rings.iter().rev().map(|t| PI - t).collect();
    let across: Vec<f32> = (0..=n).map(|i| (-std::f32::consts::FRAC_PI_4 + std::f32::consts::FRAC_PI_2 * i as f32 / n as f32).tan()).collect();
    let (v_front, v_back) = (up[up.len() - 1], up[0]);
    let (pos, tris) = box_grid(&[across.clone(), up, across], true, |p| {
        // How far out from the middle of the square the point is, 1 on its rim: along a cap it is what scales the angle, down the belts it is always 1.
        let flat = glam::Vec2::new(p.x, p.z);
        let m = flat.x.abs().max(flat.y.abs()).min(1.0);
        let m = if m > 0.99999 { 1.0 } else { m };
        let dir = flat.normalize_or_zero();
        let t = if p.y >= v_front {
            first * m
        } else if p.y <= v_back {
            PI - (PI - last) * m
        } else {
            PI - p.y
        };
        let r = radius_at(t);
        // The box's up is the eye's front: turned a quarter about X so that it is +Z (a turn, so the winding stays outwards).
        let (s, c) = t.sin_cos();
        Vec3::new(s * dir.x, -s * dir.y, c) * r
    });
    if closed {
        return (pos, tris);
    }
    // Open: the triangles of the back cap go (every corner at or past the last ring) and the points nobody uses with them.
    let angle = |i: u32| (pos[i as usize].z / pos[i as usize].length()).clamp(-1.0, 1.0).acos();
    let kept: Vec<[u32; 3]> = tris.into_iter().filter(|t| t.iter().any(|&i| angle(i) < last - 1e-4)).collect();
    let mut remap = vec![u32::MAX; pos.len()];
    let mut out = Vec::new();
    for t in &kept {
        for &i in t {
            if remap[i as usize] == u32::MAX {
                remap[i as usize] = out.len() as u32;
                out.push(pos[i as usize]);
            }
        }
    }
    (out, kept.into_iter().map(|t| t.map(|i| remap[i as usize])).collect())
}

/// The face set of each triangle of an eye: 3 the pupil (every corner within `pupil` radians of the front), 2 the iris (every corner within `iris`),
/// 1 the sclera for the rest. The rings of points lie on those angles, so each border is a ring and the sets don't depend on where a diagonal falls.
pub fn eye_sets(pos: &[Vec3], tris: &[[u32; 3]], iris: f32, pupil: f32) -> Vec<u16> {
    let angle = |i: u32| {
        let p = pos[i as usize];
        (p.z / p.length().max(1e-12)).clamp(-1.0, 1.0).acos()
    };
    tris.iter()
        .map(|t| {
            let far = t.iter().map(|&i| angle(i)).fold(0.0, f32::max);
            if far <= pupil + 1e-3 {
                3
            } else if far <= iris + 1e-3 {
                2
            } else {
                1
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// Every edge (as a pair of points) with how many triangles use it, one way and the other.
    fn edges(tris: &[[u32; 3]]) -> HashMap<(u32, u32), (u32, u32)> {
        let mut m: HashMap<(u32, u32), (u32, u32)> = HashMap::new();
        for t in tris {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                let e = m.entry((a.min(b), a.max(b))).or_default();
                if a < b { e.0 += 1 } else { e.1 += 1 }
            }
        }
        m
    }

    fn volume(pos: &[Vec3], tris: &[[u32; 3]]) -> f32 {
        tris.iter().map(|t| pos[t[0] as usize].dot(pos[t[1] as usize].cross(pos[t[2] as usize])) / 6.0).sum()
    }

    fn area(pos: &[Vec3], tris: &[[u32; 3]]) -> f32 {
        tris.iter().map(|t| (pos[t[1] as usize] - pos[t[0] as usize]).cross(pos[t[2] as usize] - pos[t[0] as usize]).length() * 0.5).sum()
    }

    /// Closed and well wound: every edge is used by two triangles, once each way, and the inside is on the left.
    fn assert_closed(pos: &[Vec3], tris: &[[u32; 3]], what: &str) {
        for (e, n) in edges(tris) {
            assert_eq!(n, (1, 1), "{what}: edge {e:?} is not shared by two triangles that run opposite ways");
        }
        assert!(volume(pos, tris) > 0.0, "{what}: wound inside out");
        assert!(tris.iter().all(|t| t[0] != t[1] && t[1] != t[2] && t[0] != t[2]), "{what}: a triangle with a corner twice");
        assert!(tris.iter().all(|t| t.iter().all(|&i| (i as usize) < pos.len())), "{what}: an index off the end");
        let mut used = vec![false; pos.len()];
        tris.iter().flatten().for_each(|&i| used[i as usize] = true);
        assert!(used.iter().all(|u| *u), "{what}: a point nobody uses");
    }

    #[test]
    fn every_closed_shape_is_one_closed_skin_wound_outwards() {
        for kind in Kind::ALL.into_iter().filter(|k| k.closed(true)) {
            for detail in [4, 9, 24, 40] {
                let s = Settings { detail, level: 3, ..Settings::starting(kind) };
                let (pos, tris) = raw(&s);
                assert_closed(&pos, &tris, &format!("{kind:?} at detail {detail}"));
            }
        }
    }

    #[test]
    fn the_triangle_count_is_what_comes_out() {
        for kind in Kind::ALL {
            for caps in [true, false] {
                for detail in [4, 13, 24] {
                    let s = Settings { detail, level: 3, caps, ..Settings::starting(kind) };
                    assert_eq!(s.triangles(), raw(&s).1.len(), "{kind:?} caps {caps} detail {detail}");
                }
            }
        }
    }

    #[test]
    fn a_rounded_cube_runs_from_a_box_to_a_sphere_and_fills_its_size() {
        let size = Vec3::new(2.0, 1.0, 3.0);
        for r in [0.0, 0.1, 0.3, 0.5] {
            let (pos, tris) = raw(&Settings { size, rounding: r, detail: 30, ..Settings::starting(Kind::RoundedCube) });
            let b = crate::mesh::Bounds::of(pos.iter().copied());
            assert!((b.max - size * 0.5).abs().max_element() < 1e-4 && (b.min + size * 0.5).abs().max_element() < 1e-4, "rounding {r}: {:?} {:?}", b.min, b.max);
            assert_closed(&pos, &tris, "rounded cube");
            // The box less what rounding takes: a straight run along each side, the quarter tubes of the edges, and the corners' sphere.
            let (a, b, c) = (size.x - 2.0 * r, size.y - 2.0 * r, size.z - 2.0 * r);
            let pi = std::f32::consts::PI;
            let exact = a * b * c + 2.0 * r * (a * b + b * c + c * a) + pi * r * r * (a + b + c) + 4.0 / 3.0 * pi * r * r * r;
            let v = volume(&pos, &tris);
            assert!(v < exact + 1e-3 && v > exact * 0.96, "rounding {r}: volume {v} against {exact}");
        }
        // All the way round, equal sides: a sphere, every point at the same distance from the middle.
        let (pos, _) = raw(&Settings { size: Vec3::splat(2.0), rounding: 1.0, detail: 20, ..Settings::starting(Kind::RoundedCube) });
        assert!(pos.iter().all(|p| (p.length() - 1.0).abs() < 1e-4));
    }

    #[test]
    fn a_capsule_is_a_cylinder_with_round_ends() {
        let s = Settings { radius: 0.5, size: Vec3::new(1.0, 3.0, 1.0), detail: 30, ..Settings::starting(Kind::Capsule) };
        let (pos, tris) = raw(&s);
        assert_closed(&pos, &tris, "capsule");
        let b = crate::mesh::Bounds::of(pos.iter().copied());
        assert!((b.max.y - 1.5).abs() < 1e-4 && (b.min.y + 1.5).abs() < 1e-4 && (b.max.x - 0.5).abs() < 1e-4);
        // Beyond the end of the straight part, the points sit on the cap's sphere; along it, on the cylinder.
        for p in &pos {
            let (xz, up) = (glam::Vec2::new(p.x, p.z).length(), p.y.abs());
            let d = if up > 1.0 { (xz * xz + (up - 1.0) * (up - 1.0)).sqrt() } else { xz };
            assert!((d - 0.5).abs() < 1e-4, "{p:?} is {d} from the axis");
        }
        // Pi r squared times the straight part plus the ball: the volume, a little under (the skin is flat between its points).
        let exact = std::f32::consts::PI * 0.25 * 2.0 + 4.0 / 3.0 * std::f32::consts::PI * 0.125;
        let v = volume(&pos, &tris);
        assert!(v < exact && v > exact * 0.97, "{v} against {exact}");
    }

    #[test]
    fn a_cylinder_has_its_radius_and_height_and_may_go_without_ends() {
        let s = Settings { radius: 0.7, size: Vec3::new(1.0, 2.0, 1.0), detail: 28, ..Settings::starting(Kind::Cylinder) };
        let (pos, tris) = raw(&s);
        assert_closed(&pos, &tris, "cylinder");
        assert!(pos.iter().all(|p| glam::Vec2::new(p.x, p.z).length() <= 0.7 + 1e-4 && p.y.abs() <= 1.0 + 1e-4));
        assert!(pos.iter().any(|p| (glam::Vec2::new(p.x, p.z).length() - 0.7).abs() < 1e-4));
        let exact = std::f32::consts::PI * 0.49 * 2.0;
        let v = volume(&pos, &tris);
        assert!(v < exact && v > exact * 0.97, "{v} against {exact}");
        // Without ends the same tube is open at the top and the bottom: those edges belong to one triangle.
        let (pos, tris) = raw(&Settings { caps: false, ..s });
        let lone = edges(&tris).values().filter(|n| n.0 + n.1 == 1).count();
        assert_eq!(lone, 2 * 4 * ring_quarter(0.7, edge(&s)));
        assert!(pos.iter().all(|p| (glam::Vec2::new(p.x, p.z).length() - 0.7).abs() < 1e-4));
    }

    #[test]
    fn a_torus_has_its_ring_and_tube() {
        let s = Settings { radius: 1.0, thickness: 0.3, detail: 36, ..Settings::starting(Kind::Torus) };
        let (pos, tris) = raw(&s);
        assert_closed(&pos, &tris, "torus");
        for p in &pos {
            let d = ((glam::Vec2::new(p.x, p.z).length() - 1.0).powi(2) + p.y * p.y).sqrt();
            assert!((d - 0.3).abs() < 1e-4);
        }
        // 2 pi squared R r squared.
        let exact = 2.0 * std::f32::consts::PI * std::f32::consts::PI * 1.0 * 0.09;
        let v = volume(&pos, &tris);
        assert!(v < exact && v > exact * 0.93, "{v} against {exact}");
    }

    #[test]
    fn a_plane_is_flat_faces_up_and_has_its_area() {
        let (pos, tris) = raw(&Settings { size: Vec3::new(3.0, 0.0, 2.0), detail: 12, ..Settings::starting(Kind::Plane) });
        assert!(pos.iter().all(|p| p.y == 0.0));
        assert!((area(&pos, &tris) - 6.0).abs() < 1e-3);
        for t in &tris {
            let n = (pos[t[1] as usize] - pos[t[0] as usize]).cross(pos[t[2] as usize] - pos[t[0] as usize]);
            assert!(n.y > 0.0, "a triangle faces down");
        }
        // Its edge is the only edge with one triangle.
        let lone = edges(&tris).values().filter(|n| n.0 + n.1 == 1).count();
        assert!(lone > 0 && edges(&tris).values().all(|n| n.0 + n.1 <= 2));
    }

    #[test]
    fn the_triangles_are_even_and_nearly_all_points_have_six_neighbours() {
        // The shape's quads are about one size, so its triangles' longest edges stay within a small multiple of the target, whatever the shape.
        for kind in [Kind::RoundedCube, Kind::Capsule, Kind::Cylinder, Kind::Torus, Kind::Plane] {
            let s = Settings { detail: 30, ..Settings::starting(kind) };
            let e = edge(&s.fitted());
            let (pos, tris) = raw(&s);
            let worst = tris.iter().flat_map(|t| (0..3).map(move |k| (t[k], t[(k + 1) % 3]))).map(|(a, b)| pos[a as usize].distance(pos[b as usize])).fold(0.0, f32::max);
            assert!(worst < e * 3.2, "{kind:?}: the longest edge is {worst} for quads of {e}");
            let mut valence = vec![0u32; pos.len()];
            for ((a, b), _) in edges(&tris) {
                valence[a as usize] += 1;
                valence[b as usize] += 1;
            }
            let six = valence.iter().filter(|&&v| v == 6).count() as f32 / pos.len() as f32;
            assert!(six > 0.45, "{kind:?}: only {six} of the points have six neighbours");
        }
    }

    #[test]
    fn made_into_a_sculpt_mesh_they_are_paged_and_closed() {
        for kind in Kind::ALL {
            let s = Settings { detail: 16, level: 3, ..Settings::starting(kind) };
            let m = s.build();
            assert_eq!(m.tris.len(), s.triangles());
            assert_eq!(m.pages.len(), m.pos.len().div_ceil(crate::mesh::PAGE));
        }
    }

    #[test]
    fn a_shape_stands_on_a_surface_by_how_far_it_reaches_that_way() {
        let up = Vec3::Y;
        let side = Vec3::X;
        assert!((Settings { radius: 0.7, ..Settings::starting(Kind::Sphere) }.support(up) - 0.7).abs() < 1e-5);
        let capsule = Settings { radius: 0.5, size: Vec3::new(1.0, 3.0, 1.0), ..Settings::starting(Kind::Capsule) };
        assert!((capsule.support(up) - 1.5).abs() < 1e-5 && (capsule.support(side) - 0.5).abs() < 1e-5);
        let cube = Settings { size: Vec3::new(2.0, 1.0, 2.0), rounding: 0.0, ..Settings::starting(Kind::RoundedCube) };
        assert!((cube.support(up) - 0.5).abs() < 1e-5 && (cube.support(side) - 1.0).abs() < 1e-5);
        let cylinder = Settings { radius: 0.5, size: Vec3::new(1.0, 2.0, 1.0), ..Settings::starting(Kind::Cylinder) };
        assert!((cylinder.support(up) - 1.0).abs() < 1e-5 && (cylinder.support(side) - 0.5).abs() < 1e-5);
        let torus = Settings { radius: 1.0, thickness: 0.25, ..Settings::starting(Kind::Torus) };
        assert!((torus.support(up) - 0.25).abs() < 1e-5 && (torus.support(side) - 1.25).abs() < 1e-5);
        // The points never go past it.
        for s in [capsule, cube, cylinder, torus] {
            let (pos, _) = raw(&Settings { detail: 24, ..s });
            for n in [up, side, Vec3::new(1.0, 1.0, 0.0).normalize()] {
                let far = pos.iter().map(|p| p.dot(n)).fold(f32::MIN, f32::max);
                assert!(far <= s.support(n) + 1e-4, "{:?} along {n:?}: {far} against {}", s.kind, s.support(n));
            }
        }
    }

    #[test]
    fn settings_stay_inside_what_a_shape_can_be() {
        let s = Settings { rounding: 5.0, thickness: 9.0, radius: 1.0, size: Vec3::new(1.0, 2.0, 3.0), detail: 100_000, level: 40, ..Settings::starting(Kind::Capsule) }.fitted();
        assert!(s.rounding <= 0.5 && s.thickness < s.radius && s.detail == MAX_DETAIL && s.level == MAX_LEVEL && s.size.y >= s.radius * 2.0);
    }

    /// The angle from the front (+Z) of a point, as the eye is looked at from its middle.
    fn from_front(p: Vec3) -> f32 {
        (p.z / p.length()).clamp(-1.0, 1.0).acos()
    }

    /// The border between face sets `a` and `b`: the points on it and how many border edges each has, from the edges whose two triangles are in those two sets.
    fn border(mesh: &SculptMesh, a: u16, b: u16) -> HashMap<u32, Vec<u32>> {
        let mut by_edge: HashMap<(u32, u32), Vec<u16>> = HashMap::new();
        for (t, tri) in mesh.tris.iter().enumerate() {
            for k in 0..3 {
                let (x, y) = (tri[k], tri[(k + 1) % 3]);
                by_edge.entry((x.min(y), x.max(y))).or_default().push(mesh.sets.id(t));
            }
        }
        let mut points: HashMap<u32, Vec<u32>> = HashMap::new();
        for ((x, y), ids) in by_edge {
            assert_eq!(ids.len(), 2, "an edge of the eye isn't shared by two triangles");
            if (ids[0] == a && ids[1] == b) || (ids[0] == b && ids[1] == a) {
                points.entry(x).or_default().push(y);
                points.entry(y).or_default().push(x);
            }
        }
        points
    }

    #[test]
    fn an_eye_is_one_closed_skin_wound_outwards_whatever_its_numbers() {
        for (iris, pupil, dish, detail) in [(35.0, 14.0, 1.15, 48), (5.0, 2.0, 0.0, 12), (80.0, 70.0, 2.0, 30), (30.0, 10.0, 1.0, 100), (60.0, 5.0, 0.5, 4)] {
            let s = Settings { iris, pupil, dish, detail, ..Settings::starting(Kind::Eye) };
            let (pos, tris) = raw(&s);
            assert_closed(&pos, &tris, &format!("eye iris {iris} pupil {pupil} dish {dish} detail {detail}"));
            assert!(pos.iter().all(|p| p.is_finite()));
        }
    }

    #[test]
    fn an_eyes_points_are_on_its_ball_but_for_the_dished_iris_and_it_looks_along_z() {
        let s = Settings { radius: 1.5, iris: 35.0, pupil: 14.0, dish: 1.15, ..Settings::starting(Kind::Eye) };
        let (pos, tris) = raw(&s);
        let iris = 35f32.to_radians();
        for p in &pos {
            let (r, t) = (p.length(), from_front(*p));
            if t >= iris - 1e-3 {
                assert!((r - 1.5).abs() < 1e-3, "{p:?} outside the iris is {r} from the middle");
            } else {
                assert!(r < 1.5 && r > 1.5 * 0.6, "{p:?} in the iris is {r} from the middle");
            }
        }
        let b = crate::mesh::Bounds::of(pos.iter().copied());
        assert!((b.min.z + 1.5).abs() < 1e-4, "the back of the ball is at {}", b.min.z);
        assert!((b.max.x - 1.5).abs() < 1e-3 && (b.min.x + 1.5).abs() < 1e-3 && (b.max.y - 1.5).abs() < 1e-3 && (b.min.y + 1.5).abs() < 1e-3);
        // The ball is a little less than a sphere's (the dish took a bite) and a good deal of one.
        let v = volume(&pos, &tris);
        let ball = 4.0 / 3.0 * std::f32::consts::PI * 1.5f32.powi(3);
        assert!(v < ball && v > ball * 0.9, "{v} against {ball}");
        // Mirrored across X it is the same eye: the points match.
        let key = |x: f32, y: f32, z: f32| [(x * 1e3).round() as i32, (y * 1e3).round() as i32, (z * 1e3).round() as i32];
        let have: std::collections::HashSet<[i32; 3]> = pos.iter().map(|p| key(p.x, p.y, p.z)).collect();
        let near = pos.iter().filter(|p| have.contains(&key(-p.x, p.y, p.z))).count();
        assert!(near as f32 > pos.len() as f32 * 0.99, "only {near} of {} points have a mirror image", pos.len());
    }

    #[test]
    fn the_iris_is_a_dish_that_goes_from_following_the_ball_through_flat_to_hollow() {
        let front = |dish: f32| {
            let (pos, _) = raw(&Settings { iris: 35.0, pupil: 14.0, dish, ..Settings::starting(Kind::Eye) });
            // The point nearest the front: the middle of the pupil (no point is exactly on the axis when the cap's grid has an odd count, but one is within a degree or two of it).
            let centre = pos.iter().min_by(|a, b| from_front(**a).total_cmp(&from_front(**b))).map_or(0.0, |p| p.z);
            let edge = pos.iter().filter(|p| (from_front(**p) - 35f32.to_radians()).abs() < 1e-3).map(|p| p.z).fold(f32::MAX, f32::min);
            (centre, edge)
        };
        let (c0, e0) = front(0.0);
        assert!((c0 - 1.0).abs() < 1e-4 && c0 > e0 + 0.1, "no dish follows the ball: {c0} {e0}");
        let (c1, e1) = front(1.0);
        assert!((c1 - e1).abs() < 0.01, "a dish of 1 is flat across (the highest point is a little off the middle, which has no point of its own with an odd count): the middle is at {c1} and the edge at {e1}");
        let (c2, e2) = front(1.15);
        assert!(c2 < e2 - 1e-3 && c2 > e2 - 0.05, "a gentle dish is a little hollow: the middle is at {c2} and the edge at {e2}");
        // And a hollow iris still faces out: the triangles of the dish don't fold back on themselves.
        let (pos, tris) = raw(&Settings { iris: 35.0, pupil: 14.0, dish: 1.15, ..Settings::starting(Kind::Eye) });
        for t in &tris {
            let n = (pos[t[1] as usize] - pos[t[0] as usize]).cross(pos[t[2] as usize] - pos[t[0] as usize]);
            let c = (pos[t[0] as usize] + pos[t[1] as usize] + pos[t[2] as usize]) / 3.0;
            assert!(n.dot(c) > 0.0 || n.length() < 1e-9, "a triangle at {c:?} faces in");
        }
    }

    #[test]
    fn an_eye_has_sclera_iris_and_pupil_as_three_rings_of_face_sets() {
        let s = Settings { iris: 38.0, pupil: 15.0, detail: 40, ..Settings::starting(Kind::Eye) };
        let mesh = s.build();
        assert_eq!(mesh.sets.highest(), 3);
        let ids: Vec<u16> = (0..mesh.tris.len()).map(|t| mesh.sets.id(t)).collect();
        for set in 1..=3 {
            assert!(ids.iter().any(|&i| i == set), "no triangle in face set {set}");
        }
        assert!(ids.iter().all(|&i| (1..=3).contains(&i)), "a triangle outside the three sets");
        let (iris, pupil) = (38f32.to_radians(), 15f32.to_radians());
        for (t, tri) in mesh.tris.iter().enumerate() {
            let far = tri.iter().map(|&i| from_front(mesh.pos[i as usize])).fold(0.0, f32::max);
            let near = tri.iter().map(|&i| from_front(mesh.pos[i as usize])).fold(f32::MAX, f32::min);
            match ids[t] {
                3 => assert!(far <= pupil + 1e-3, "a pupil triangle reaches {far}"),
                2 => assert!(far <= iris + 1e-3 && near >= pupil - 1e-3, "an iris triangle runs from {near} to {far}"),
                _ => assert!(near >= iris - 1e-3, "a sclera triangle reaches in to {near}"),
            }
        }
        // The pupil is inside the iris: nothing in the pupil touches the sclera, so the only borders are sclera to iris and iris to pupil.
        assert!(border(&mesh, 1, 3).is_empty(), "the pupil touches the sclera");
        // Each border is one closed loop of points: two border edges each, all at one angle from the front, and walking it comes back having met them all.
        let (_, around) = eye_rings(&s.fitted());
        for (a, b, angle) in [(1, 2, iris), (2, 3, pupil)] {
            let ring = border(&mesh, a, b);
            assert_eq!(ring.len(), 4 * around, "the border of sets {a} and {b}");
            assert!(ring.values().all(|next| next.len() == 2), "the border of sets {a} and {b} isn't a simple loop");
            for &v in ring.keys() {
                assert!((from_front(mesh.pos[v as usize]) - angle).abs() < 1e-3, "the border of sets {a} and {b} leaves its circle");
            }
            let start = *ring.keys().next().unwrap();
            let (mut seen, mut stack) = (std::collections::HashSet::new(), vec![start]);
            while let Some(v) = stack.pop() {
                if seen.insert(v) {
                    stack.extend(ring[&v].iter().copied());
                }
            }
            assert_eq!(seen.len(), ring.len(), "the border of sets {a} and {b} is in more than one piece");
        }
    }

    #[test]
    fn an_eyes_sizes_follow_its_settings() {
        let at = |iris: f32, pupil: f32| {
            let mesh = Settings { iris, pupil, detail: 36, ..Settings::starting(Kind::Eye) }.build();
            let reach = |set: u16| (0..mesh.tris.len()).filter(|&t| mesh.sets.id(t) == set).flat_map(|t| mesh.tris[t]).map(|i| from_front(mesh.pos[i as usize]).to_degrees()).fold(0.0, f32::max);
            (reach(3), reach(2))
        };
        for (iris, pupil) in [(30.0, 10.0), (45.0, 20.0), (60.0, 30.0)] {
            let (p, i) = at(iris, pupil);
            assert!((p - pupil).abs() < 0.05 && (i - iris).abs() < 0.05, "asked for {iris} and {pupil}, got {i} and {p}");
        }
        // A pupil asked for as wide as the iris is held inside it, and the sets never lose one.
        let (p, i) = at(20.0, 40.0);
        assert!(p < i && p > 0.0);
        // A wider iris is more triangles in its set.
        let count = |iris: f32, set: u16| {
            let mesh = Settings { iris, pupil: 10.0, detail: 36, ..Settings::starting(Kind::Eye) }.build();
            (0..mesh.tris.len()).filter(|&t| mesh.sets.id(t) == set).count()
        };
        assert!(count(50.0, 2) > count(30.0, 2));
    }

    #[test]
    fn an_eye_has_no_pole_the_triangles_are_even_and_the_count_is_what_comes_out() {
        for detail in [8, 24, 48, 90] {
            let s = Settings { detail, ..Settings::starting(Kind::Eye) };
            let (pos, tris) = raw(&s);
            assert_eq!(s.triangles(), tris.len(), "detail {detail}");
            let mut valence = vec![0u32; pos.len()];
            for ((a, b), _) in edges(&tris) {
                valence[a as usize] += 1;
                valence[b as usize] += 1;
            }
            assert!(*valence.iter().max().unwrap() <= 8, "detail {detail}: a point has {} neighbours", valence.iter().max().unwrap());
            let e = edge(&s.fitted());
            let worst = tris.iter().flat_map(|t| (0..3).map(move |k| (t[k], t[(k + 1) % 3]))).map(|(a, b)| pos[a as usize].distance(pos[b as usize])).fold(0.0, f32::max);
            assert!(worst < e * 3.5, "detail {detail}: the longest edge is {worst} for quads of {e}");
        }
    }

    #[test]
    fn a_whole_cornea_is_a_closed_ball_a_few_per_cent_over_the_eye() {
        let eye = Settings::starting(Kind::Eye);
        let cornea = Settings { cap: 180.0, ..Settings::starting(Kind::Cornea) };
        assert!((cornea.radius / eye.radius - CORNEA_OVER).abs() < 1e-6 && CORNEA_OVER > 1.02 && CORNEA_OVER < 1.08);
        let (pos, tris) = raw(&cornea);
        assert_closed(&pos, &tris, "cornea");
        assert!(pos.iter().all(|p| (p.length() - cornea.radius).abs() < 1e-4));
        assert_eq!(cornea.triangles(), tris.len());
        // It stands clear of every point of the eye.
        let (inside, _) = raw(&eye);
        assert!(inside.iter().all(|p| p.length() < cornea.radius - 0.02));
        assert!(!cornea.build().sets.any());
    }

    #[test]
    fn a_cornea_cap_is_an_open_bowl_over_the_front_with_one_edge_at_its_angle() {
        for (cap, detail) in [(70.0f32, 48), (15.0, 48), (120.0, 20), (178.0, 30), (179.5, 30), (45.0, 100)] {
            let s = Settings { cap, detail, ..Settings::starting(Kind::Cornea) };
            let (pos, tris) = raw(&s);
            assert_eq!(s.triangles(), tris.len(), "cap {cap} detail {detail}");
            let mut used = vec![false; pos.len()];
            tris.iter().flatten().for_each(|&i| used[i as usize] = true);
            assert!(used.iter().all(|u| *u), "cap {cap}: a point nobody uses");
            if cap > 179.0 {
                assert_closed(&pos, &tris, "a cornea reaching all the way round");
                continue;
            }
            let reach = pos.iter().map(|&p| from_front(p)).fold(0.0, f32::max).to_degrees();
            assert!((reach - cap).abs() < 0.05, "asked to reach {cap}, reaches {reach}");
            assert!(pos.iter().all(|p| (p.length() - s.radius).abs() < 1e-4));
            // Its edge is one ring of points, all at that angle, and every other edge has two triangles (running opposite ways).
            let lone: Vec<(u32, u32)> = edges(&tris).into_iter().filter(|(_, n)| n.0 + n.1 == 1).map(|(e, _)| e).collect();
            assert!(!lone.is_empty());
            for (e, n) in edges(&tris) {
                assert!(n == (1, 1) || n.0 + n.1 == 1, "edge {e:?} has {n:?}");
            }
            assert!(lone.iter().all(|&(a, b)| (from_front(pos[a as usize]).to_degrees() - cap).abs() < 0.05 && (from_front(pos[b as usize]).to_degrees() - cap).abs() < 0.05));
            let mut degree: HashMap<u32, u32> = HashMap::new();
            for (a, b) in &lone {
                *degree.entry(*a).or_default() += 1;
                *degree.entry(*b).or_default() += 1;
            }
            assert!(degree.values().all(|&d| d == 2), "the edge of the cap isn't a simple loop");
            // It faces out: the winding is the ball's.
            assert!(tris.iter().all(|t| (pos[t[1] as usize] - pos[t[0] as usize]).cross(pos[t[2] as usize] - pos[t[0] as usize]).dot(pos[t[0] as usize]) > 0.0));
        }
    }

    #[test]
    fn eye_settings_stay_inside_what_an_eye_can_be() {
        let s = Settings { iris: 200.0, pupil: 500.0, dish: 9.0, cap: 3.0, ..Settings::starting(Kind::Eye) }.fitted();
        assert!(s.iris == 80.0 && s.pupil < s.iris && s.dish == 2.0 && s.cap == 15.0);
        let s = Settings { iris: 1.0, pupil: 0.0, ..Settings::starting(Kind::Eye) }.fitted();
        assert!(s.iris == 5.0 && s.pupil >= 2.0 && s.pupil < s.iris);
        // A hollow iris on a wide one doesn't go through the middle: the dish is held to a share of the radius.
        let (pos, tris) = raw(&Settings { iris: 80.0, pupil: 20.0, dish: 2.0, ..Settings::starting(Kind::Eye) });
        assert!(pos.iter().all(|p| p.length() > 0.55));
        assert_closed(&pos, &tris, "wide hollow iris");
    }

    #[test]
    fn the_starter_figures_are_kinds_that_build_with_their_face_sets() {
        for kind in Kind::STARTERS {
            let f = kind.figure().expect("a starter is a figure");
            assert_eq!(Kind::EVERY[kind as usize], kind);
            let mesh = Settings::starting(kind).build();
            assert!(mesh.sets.any(), "{} has no face sets", kind.name());
            assert_eq!(mesh.sets.highest() as usize, f.parts().len(), "{}", kind.name());
            assert!(Settings::starting(kind).support(Vec3::Y) > 0.05);
            assert!(!kind.hint().is_empty());
        }
        assert!(Kind::ALL.iter().all(|k| k.figure().is_none()));
    }
}
