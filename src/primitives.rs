//! The shapes a model can start from: sphere, rounded cube, capsule, cylinder, torus and plane, made from the numbers in
//! [`Settings`] so they can be changed live (the window rebuilds on a worker as a slider moves; see `app/primitives.rs`).
//!
//! Everything but the sphere is drawn as a grid of quads first, so the density is the same all over and no pole
//! gathers triangles: a box is six grids that share their rims, and rounding it pushes the grid's points onto the arcs. Each
//! quad is then cut into two triangles along its shorter diagonal, which on an even grid is the same way everywhere (every inside
//! point has six neighbours, which is what Loop subdivision, remesh and the brushes like best) and on a squeezed one is the cut
//! that leaves the better triangles. The sphere is the icosphere Barro has always started from.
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
    pub const ALL: [Kind; 7] = [Kind::Sphere, Kind::RoundedCube, Kind::Capsule, Kind::Cylinder, Kind::Torus, Kind::Plane, Kind::Blobs];

    /// The ten starter figures.
    pub const STARTERS: [Kind; 10] = [Kind::Male, Kind::Female, Kind::MaleStylised, Kind::FemaleStylised, Kind::Child, Kind::Head, Kind::Hand, Kind::Dog, Kind::Cat, Kind::Bird];
    /// Every kind there is, shapes first.
    pub const EVERY: [Kind; 17] = [
        Kind::Sphere,
        Kind::RoundedCube,
        Kind::Capsule,
        Kind::Cylinder,
        Kind::Torus,
        Kind::Plane,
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
            Kind::Blobs => "Balls and capsules that melt into each other where they meet, moved live; Make it clay turns them into one mesh",
        }
    }

    /// Whether the shape is one closed skin (a plane, and a tube with no ends, have an edge).
    #[cfg(test)]
    pub fn closed(self, caps: bool) -> bool {
        match self {
            Kind::Plane => false,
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
    /// The blobs' balls and capsules, and how far they melt into each other (`detail` is their cells along the longest side).
    pub blobs: Blobs,
}

impl Settings {
    pub fn new(kind: Kind) -> Settings {
        Settings { kind, size: Vec3::new(1.6, 1.6, 1.6), rounding: 0.3, radius: 1.0, thickness: 0.35, detail: 24, level: 5, caps: true, per_m: 1.0, blobs: Blobs::default() }.fitted()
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
            Kind::Sphere => s.radius,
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
