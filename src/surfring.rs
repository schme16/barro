//! The brush ring lying on the clay. It's drawn on the plane the surface makes under the brush, so on
//! a slope it's the ellipse the brush really is, and it says three more things the old flat circle
//! couldn't: how the brush fades (a ring where it's half strength, and a soft gradient inside), what
//! it's about to do (brass to build, a warm red to dig, ivory to smooth, charcoal to mask, each with a
//! small mark at the middle), and for Clay buildup the square it lays, turning with the stroke or the
//! pen's lean. The same shape is drawn fainter at every symmetry copy's landing.
//!
//! All of it is egui shapes over the view: no mesh, no pass, and the only model work is one look at
//! the vertices under the ring for the way the surface faces (`footprint`), and how it curves, so the ring follows a ball or a ridge.

use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke};
use glam::{Mat4, Vec3};

use crate::brush::Tool;
use crate::camera::OrbitCamera;
use crate::mesh::SculptMesh;
use crate::theme::pal;

/// How many points go round a ring, and how many pieces each side of the square is cut in.
const SIDES: usize = 48;
const SQUARE_PIECES: usize = 8;

/// How far across the radius a brush is at half strength (its falloff is (1 - t^2)^2).
pub const HALF: f32 = 0.541;

/// Clay buildup's square, in radii: where it's at full strength to, and where it fades out.
pub const SQUARE_FULL: f32 = 0.9 * 0.65;
pub const SQUARE_EDGE: f32 = 0.9;

/// The most vertices looked at for the way the surface faces, so a big ring on a dense model stays cheap.
const NORMAL_SAMPLES: usize = 384;

/// What the brush is about to do, which sets the ring's colour and its mark.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Builds up (Draw, Clay, Clay buildup, Inflate).
    Build,
    /// Digs: any of the others held with Alt, or the pen's eraser end.
    Dig,
    /// Shift, or Smooth picked.
    Smooth,
    /// Ctrl, or Mask picked.
    Mask,
    /// Ctrl and Alt: rubbing the mask out (the same ivory line, with no charcoal inside).
    Unmask,
    /// Paints a face set: the ring is the set's own colour.
    Set(Color32),
    /// Moves or planes the clay without adding to it or taking away (Flatten, Pinch, Grab and the rest).
    Plain,
}

impl Mode {
    /// The mode for a tool, with Alt or the eraser end (`invert`) held. Smooth ignores the inversion, as the brush does.
    pub fn of(tool: Tool, invert: bool) -> Mode {
        match tool {
            Tool::Mask if invert => Mode::Unmask,
            Tool::Mask => Mode::Mask,
            Tool::Smooth => Mode::Smooth,
            Tool::History => Mode::Plain,
            _ if invert => Mode::Dig,
            Tool::Draw | Tool::Clay | Tool::ClayBuildup | Tool::Inflate => Mode::Build,
            _ => Mode::Plain,
        }
    }

    /// The ring's line. Brass is the accent; a mask is a charcoal ring drawn in ivory so it shows on the dark clay.
    pub fn line(self) -> Color32 {
        match self {
            Mode::Build | Mode::Plain => pal().accent,
            Mode::Dig => pal().warn,
            Mode::Smooth => pal().text_2,
            Mode::Mask | Mode::Unmask => pal().text,
            Mode::Set(c) => c,
        }
    }

    /// What the gradient inside is tinted with.
    fn tint(self) -> Color32 {
        match self {
            Mode::Mask => CHARCOAL,
            m => m.line(),
        }
    }
}

/// The colour of masked clay's ring.
const CHARCOAL: Color32 = Color32::from_rgb(0x1f, 0x1b, 0x17);

/// Where a point of the world falls on the view. The camera's matrices are multiplied once, not per point.
pub struct Projector {
    m: Mat4,
    rect: Rect,
}

impl Projector {
    pub fn new(cam: &OrbitCamera, rect: Rect) -> Projector {
        let aspect = rect.width() / rect.height().max(1.0);
        Projector { m: cam.projection(aspect) * cam.view(), rect }
    }

    pub fn at(&self, p: Vec3) -> Option<Pos2> {
        let clip = self.m * p.extend(1.0);
        (clip.w > 0.0).then(|| {
            let ndc = clip.truncate() / clip.w;
            Pos2::new(self.rect.min.x + (ndc.x + 1.0) * 0.5 * self.rect.width(), self.rect.min.y + (1.0 - ndc.y) * 0.5 * self.rect.height())
        })
    }
}

/// How the clay curves under the brush: the height of the surface above the plane the ring lies on, as `a x^2 + b x y + c y^2` for
/// `x` and `y` measured along two directions in the plane. A sphere is the same bend every way, a ridge bends one way and not the other.
#[derive(Clone, Copy, Debug)]
pub struct Bend {
    pub e1: Vec3,
    pub e2: Vec3,
    pub k: [f32; 3],
}

/// One landing of the brush on the clay.
#[derive(Clone, Copy, Debug)]
pub struct Spot {
    pub centre: Vec3,
    /// Which way the clay faces here (unit).
    pub normal: Vec3,
    /// How far the brush reaches, in the world.
    pub radius: f32,
    /// Which way Clay buildup's square, or a line brush, is turned: the stroke's heading, or the pen's lean. Zero or none until there is one.
    pub way: Option<Vec3>,
    /// Which way the pen leans over the surface (length 0 to 1), when it does.
    pub lean: Option<Vec3>,
    /// How the clay curves under the ring, so the ring follows it instead of standing off a ball or a slope; none is flat.
    pub bend: Option<Bend>,
    /// A mirror copy's: the way across flips, so a tip lies as its mirror image, as the brush lays it.
    pub mirrored: bool,
}

impl Spot {
    /// The same landing for a mirror or radial copy, which carries the centre, the facing and the turns across.
    pub fn through(&self, t: &glam::Affine3A) -> Spot {
        Spot { centre: t.transform_point3(self.centre), normal: t.transform_vector3(self.normal).normalize_or(self.normal), way: self.way.map(|w| t.transform_vector3(w)), lean: self.lean.map(|l| t.transform_vector3(l)), bend: self.bend.map(|b| Bend { e1: t.transform_vector3(b.e1), e2: t.transform_vector3(b.e2), k: b.k }), mirrored: self.mirrored != (t.matrix3.determinant() < 0.0), ..*self }
    }

    /// Two directions along the surface, at right angles: the square's sides when it has no heading yet, and the ring's points.
    fn basis(&self, toward: Vec3) -> (Vec3, Vec3) {
        let way = self.way.unwrap_or(Vec3::ZERO);
        let flat = way - self.normal * way.dot(self.normal);
        // With no heading yet, the side nearest the screen's right, so the square sits square to the view.
        let along = flat.try_normalize().unwrap_or_else(|| {
            let f = toward - self.normal * toward.dot(self.normal);
            f.try_normalize().unwrap_or_else(|| self.normal.any_orthonormal_vector())
        });
        let across = self.normal.cross(along);
        (along, if self.mirrored { -across } else { across })
    }

    /// Where the clay is under the point `d` along from the centre in the plane: lifted off the plane by the bend, and never past a
    /// share of the radius, so a ring over a sharp edge doesn't fly off.
    fn lifted(&self, d: Vec3) -> Vec3 {
        let h = self.bend.map_or(0.0, |b| {
            let (x, y) = (d.dot(b.e1), d.dot(b.e2));
            b.k[0] * x * x + b.k[1] * x * y + b.k[2] * y * y
        });
        self.centre + d + self.normal * h.clamp(-self.radius * 0.9, self.radius * 0.9)
    }

    /// The points of a ring `scale` of the way out, lying on the clay, or none if any is behind the camera.
    pub fn circle(&self, proj: &Projector, scale: f32, toward: Vec3) -> Option<Vec<Pos2>> {
        let (u, v) = self.basis(toward);
        let r = self.radius * scale;
        (0..SIDES)
            .map(|i| {
                let a = i as f32 / SIDES as f32 * std::f32::consts::TAU;
                proj.at(self.lifted(u * (a.cos() * r) + v * (a.sin() * r)))
            })
            .collect()
    }

    /// The square `half` radii out, one side along the way it's turned: each side cut in pieces, so it bends with the clay too.
    pub fn square(&self, proj: &Projector, half: f32, toward: Vec3) -> Option<Vec<Pos2>> {
        let (u, v) = self.basis(toward);
        let h = self.radius * half;
        let corners = [(1.0f32, 1.0f32), (1.0, -1.0), (-1.0, -1.0), (-1.0, 1.0)];
        let mut out = Vec::with_capacity(4 * SQUARE_PIECES);
        for k in 0..4 {
            let (a, b) = (corners[k], corners[(k + 1) % 4]);
            for i in 0..SQUARE_PIECES {
                let t = i as f32 / SQUARE_PIECES as f32;
                let (x, y) = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
                out.push(proj.at(self.lifted(u * (x * h) + v * (y * h)))?);
            }
        }
        Some(out)
    }
}

/// How a ring is dressed.
#[derive(Clone, Copy)]
pub struct Look {
    pub mode: Mode,
    /// Clay buildup's square tip.
    pub square: bool,
    /// While the pen presses: the size its pressure gives (a share of the radius) and how hard it presses, as a disc inside.
    pub pressed: Option<(f32, f32)>,
    /// How far out (a share of the radius) the brush is at about a fifth, a half and four fifths of its strength, from its falloff: the layers of the soft inside and the ring's inner line.
    pub rings: [f32; 3],
    /// A tip being stamped: its picture, small, so the ring shows what the dab will lay.
    pub tip: Option<[u8; TIP_CELLS * TIP_CELLS]>,
}

/// What `rings` is for the usual falloff.
pub const USUAL_RINGS: [f32; 3] = [0.78, HALF, 0.3];

/// How many cells across the ring's picture of a tip is.
pub const TIP_CELLS: usize = crate::shape::PREVIEW;

/// How far past the ring the clay is looked at, so the bend is known at the ring's own edge.
const REACH: f32 = 1.3;

/// The surface's facing under a ring, and how it curves: the clay's normals under it, weighted the way the brush's falloff is, so a bump smaller than
/// the ring doesn't tip it, and a curve fitted to how far the clay stands off that plane. Looks at a few hundred vertices at most. None where no clay is in reach.
pub fn footprint(mesh: &SculptMesh, centre: Vec3, radius: f32) -> Option<(Vec3, Option<Bend>)> {
    let reach = radius * REACH;
    let hidden = mesh.hide.any();
    let mut seen: Vec<(Vec3, f32)> = Vec::with_capacity(NORMAL_SAMPLES);
    let mut sum = Vec3::ZERO;
    for page in mesh.pages_near(centre, reach) {
        let range = mesh.page_range(page);
        let step = (range.len() / (NORMAL_SAMPLES / 4)).max(1);
        for v in range.step_by(step) {
            let t = (mesh.pos[v].distance(centre) / reach).min(1.0);
            if t < 1.0 && !(hidden && mesh.hide.vert(v)) {
                let s = 1.0 - t * t;
                let w = s * s * step as f32;
                sum += mesh.nrm[v] * w;
                seen.push((mesh.pos[v] - centre, w));
            }
        }
    }
    let normal = sum.try_normalize()?;
    Some((normal, fit_bend(&seen, normal, radius)))
}

/// The curve through the clay's heights above the plane (weighted least squares on x^2, xy and y^2), or none where there's too little to go on.
fn fit_bend(points: &[(Vec3, f32)], normal: Vec3, radius: f32) -> Option<Bend> {
    if points.len() < 12 {
        return None;
    }
    let e1 = normal.any_orthonormal_vector();
    let e2 = normal.cross(e1);
    let (mut m, mut rhs) = (glam::Mat3::ZERO, Vec3::ZERO);
    for &(d, w) in points {
        let (x, y, z) = (d.dot(e1), d.dot(e2), d.dot(normal));
        let f = Vec3::new(x * x, x * y, y * y);
        m += glam::Mat3::from_cols(f * f.x, f * f.y, f * f.z) * w;
        rhs += f * (z * w);
    }
    // Scaled by the size of what's measured, so the test for a flat or one-sided scatter doesn't depend on units.
    let scale = m.x_axis.x.max(m.z_axis.z).max(1e-30);
    if (m.determinant() / (scale * scale * scale)).abs() < 1e-6 {
        return None;
    }
    // No sharper than a ball half the ring's size across, so a ring that's bigger than the model's own bumps doesn't fold.
    let limit = 2.0 / radius;
    let k = (m.inverse() * rhs).clamp(Vec3::splat(-limit), Vec3::splat(limit));
    k.is_finite().then_some(Bend { e1, e2, k: k.to_array() })
}

/// Draws one landing of the brush. `ghost` is a copy's landing: the lines only, fainter, with no marks.
/// `toward` is a world direction that points to the right on the screen, which a square with no heading yet lines up with.
pub fn paint(painter: &Painter, proj: &Projector, look: &Look, spot: &Spot, ghost: bool, toward: Vec3) {
    let line = look.mode.line();
    let [wide, half, tight] = look.rings;
    let k = if ghost { 0.75 } else { 1.0 };
    let Some(outer) = spot.circle(proj, 1.0, toward) else { return };
    let rgba = |c: Color32, a: u8| Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a);

    // The soft inside, a few layers deepening towards the middle the way the brush's strength does.
    if !ghost {
        let tint = look.mode.tint();
        let boost = if look.mode == Mode::Mask { 2.2 } else { 1.0 };
        let layers: &[(f32, u8)] = if look.square { &[(1.0, 14), (0.7, 16), (0.4, 18)] } else { &[(1.0, 14), (wide, 14), (half, 18), (tight, 22)] };
        for &(scale, alpha) in layers {
            let alpha = (alpha as f32 * boost) as u8;
            let shape = if look.tip.is_some() {
                // A tip's picture, below, is what's laid; the circle is the size.
                if scale < 1.0 { continue } else { spot.circle(proj, 1.0, toward) }
            } else if look.square {
                spot.square(proj, SQUARE_EDGE * scale, toward)
            } else {
                spot.circle(proj, scale, toward)
            };
            if let Some(pts) = shape {
                painter.add(Shape::convex_polygon(pts, rgba(tint, alpha), Stroke::NONE));
            }
        }
        if let Some((size, strength)) = look.pressed
            && let Some(pts) = spot.circle(proj, size, toward)
        {
            painter.add(Shape::convex_polygon(pts, line.gamma_multiply(0.15 + 0.35 * strength), Stroke::NONE));
        }
    }

    if let Some(tip) = &look.tip {
        paint_tip(painter, proj, spot, tip, look.mode, ghost, toward);
        painter.add(Shape::closed_line(outer, Stroke::new(if ghost { 1.0 } else { 1.2 }, line.gamma_multiply(0.45 * k))));
    } else if look.square {
        // The circle is the size; the square is what's laid, solid where it's at full strength.
        painter.add(Shape::closed_line(outer, Stroke::new(1.0, line.gamma_multiply(0.35 * k))));
        if let Some(edge) = spot.square(proj, SQUARE_EDGE, toward) {
            if !ghost {
                painter.add(Shape::closed_line(edge.clone(), Stroke::new(3.0, Color32::from_black_alpha(60))));
            }
            painter.add(Shape::closed_line(edge, Stroke::new(1.5, line.gamma_multiply(k))));
        }
        if let Some(full) = spot.square(proj, SQUARE_FULL, toward) {
            painter.add(Shape::closed_line(full, Stroke::new(1.0, line.gamma_multiply(0.5 * k))));
        }
    } else {
        // A dark line beneath so the ring reads on clay of any colour, then the ring, then where it's half strength.
        if !ghost {
            painter.add(Shape::closed_line(outer.clone(), Stroke::new(3.0, Color32::from_black_alpha(60))));
        }
        painter.add(Shape::closed_line(outer, Stroke::new(if ghost { 1.3 } else { 1.5 }, line.gamma_multiply(k))));
        if let Some(inner) = spot.circle(proj, half, toward) {
            painter.add(Shape::closed_line(inner, Stroke::new(1.0, line.gamma_multiply(0.5 * k))));
        }
    }

    if ghost {
        return;
    }
    // Which way the pen leans, a short line out along the surface.
    if let Some(l) = spot.lean {
        let flat = l - spot.normal * l.dot(spot.normal);
        if let (Some(a), Some(b)) = (proj.at(spot.centre), proj.at(spot.centre + flat * spot.radius * 0.8)) {
            painter.line_segment([a, b], Stroke::new(1.5, line));
            painter.circle_filled(b, 2.5, line);
        }
    }
    if let Some(c) = proj.at(spot.centre) {
        mark(painter, c, look.mode, line);
    }
}

/// The line round what a tip's picture lays at half strength or more, as smooth loops in the picture's own space (each point `-1..1` across, the way `Stamp::sample` is read).
/// Marching squares over the cells' middles, each crossing put along its side by how far the two weights are from a half, so the line runs through the picture's soft edge
/// where a cell's own edge would step. The picture is taken to be 0 beyond its edge, so a tip that fills it is closed there.
fn tip_outline(tip: &[u8], n: usize) -> Vec<Vec<(f32, f32)>> {
    let at = |i: i32, j: i32| if i < 0 || j < 0 || i >= n as i32 || j >= n as i32 { 0.0 } else { tip[j as usize * n + i as usize] as f32 / 255.0 };
    let pos = |i: i32, j: i32| ((i as f32 + 0.5) / n as f32 * 2.0 - 1.0, (j as f32 + 0.5) / n as f32 * 2.0 - 1.0);
    // A crossing on a side between two cells' middles, named by the side so the squares that share it agree: twice the first corner, plus one along the side's way.
    let cross = |(i0, j0): (i32, i32), (i1, j1): (i32, i32)| {
        let (a, b) = (at(i0, j0), at(i1, j1));
        let t = ((0.5 - a) / (b - a)).clamp(0.0, 1.0);
        let (p, q) = (pos(i0, j0), pos(i1, j1));
        ((2 * i0.min(i1) + (i1 - i0).abs(), 2 * j0.min(j1) + (j1 - j0).abs()), (p.0 + (q.0 - p.0) * t, p.1 + (q.1 - p.1) * t))
    };
    let mut ends: std::collections::HashMap<(i32, i32), Vec<(i32, i32)>> = std::collections::HashMap::new();
    let mut spot: std::collections::HashMap<(i32, i32), (f32, f32)> = std::collections::HashMap::new();
    for j in -1..n as i32 {
        for i in -1..n as i32 {
            // The square's corners, clockwise from the top left, and which are in.
            let c = [(i, j), (i + 1, j), (i + 1, j + 1), (i, j + 1)];
            let on = c.map(|(x, y)| at(x, y) >= 0.5);
            let sides = [(0, 1), (1, 2), (2, 3), (3, 0)];
            let crossing: Vec<usize> = (0..4).filter(|&k| on[sides[k].0] != on[sides[k].1]).collect();
            let mut join = |k: usize, l: usize| {
                let (ka, pa) = cross(c[sides[k].0], c[sides[k].1]);
                let (kb, pb) = cross(c[sides[l].0], c[sides[l].1]);
                spot.insert(ka, pa);
                spot.insert(kb, pb);
                ends.entry(ka).or_default().push(kb);
                ends.entry(kb).or_default().push(ka);
            };
            match crossing.len() {
                2 => join(crossing[0], crossing[1]),
                4 => {
                    // A saddle: the middle says whether the two corners that are in are joined across it.
                    let middle = c.iter().map(|&(x, y)| at(x, y)).sum::<f32>() / 4.0 >= 0.5;
                    if middle == on[0] {
                        join(0, 1);
                        join(2, 3);
                    } else {
                        join(3, 0);
                        join(1, 2);
                    }
                }
                _ => {}
            }
        }
    }
    // Chain the sides' crossings into loops (open ones too, which can't be but cost nothing to keep).
    let mut loops = Vec::new();
    let mut used: std::collections::HashSet<(i32, i32)> = std::collections::HashSet::new();
    let mut keys: Vec<(i32, i32)> = ends.keys().copied().collect();
    keys.sort_unstable();
    for start in keys {
        if used.contains(&start) {
            continue;
        }
        let mut line = Vec::new();
        let (mut prev, mut now) = (None, start);
        loop {
            used.insert(now);
            line.push(spot[&now]);
            let next = ends[&now].iter().copied().find(|k| Some(*k) != prev && !used.contains(k));
            match next {
                Some(k) => (prev, now) = (Some(now), k),
                None => break,
            }
        }
        if line.len() >= 3 {
            loops.push(line);
        }
    }
    loops
}

/// A tip's picture lying on the clay: a soft tint where it's strong, and a smooth line round what's more than half strength, so its shape reads on any clay.
fn paint_tip(painter: &Painter, proj: &Projector, spot: &Spot, tip: &[u8; TIP_CELLS * TIP_CELLS], mode: Mode, ghost: bool, toward: Vec3) {
    let (u, v) = spot.basis(toward);
    let n = TIP_CELLS;
    // The picture's top is the stroke's left: image down is away from the way across.
    let lay = |x: f32, y: f32| proj.at(spot.lifted(u * (x * spot.radius) - v * (y * spot.radius)));
    let cell = |i: i32, j: i32| if i < 0 || j < 0 || i >= n as i32 || j >= n as i32 { 0.0 } else { tip[j as usize * n + i as usize] as f32 / 255.0 };
    let tint = mode.tint();
    let k = if ghost { 0.5 } else { 1.0 };
    // The tint is smooth: each corner of a cell takes the average of the four cells that meet there, and the triangles blend between.
    let grid: Vec<Option<(Pos2, f32)>> = (0..=n as i32)
        .flat_map(|j| (0..=n as i32).map(move |i| (i, j)))
        .map(|(i, j)| lay(i as f32 / n as f32 * 2.0 - 1.0, j as f32 / n as f32 * 2.0 - 1.0).map(|p| (p, (cell(i - 1, j - 1) + cell(i, j - 1) + cell(i - 1, j) + cell(i, j)) * 0.25)))
        .collect();
    let mut mesh = egui::Mesh::default();
    for j in 0..n {
        for i in 0..n {
            let corners = [(i, j), (i + 1, j), (i + 1, j + 1), (i, j + 1)];
            let Some(pts) = corners.iter().map(|&(x, y)| grid[y * (n + 1) + x]).collect::<Option<Vec<(Pos2, f32)>>>() else { continue };
            if pts.iter().all(|p| p.1 < 0.02) {
                continue;
            }
            let base = mesh.vertices.len() as u32;
            for (p, a) in pts {
                mesh.colored_vertex(p, Color32::from_rgba_unmultiplied(tint.r(), tint.g(), tint.b(), (a * 70.0 * k) as u8));
            }
            mesh.add_triangle(base, base + 1, base + 2);
            mesh.add_triangle(base, base + 2, base + 3);
        }
    }
    painter.add(Shape::mesh(mesh));
    // The edge of what's past half strength.
    let line = Stroke::new(1.5, mode.line().gamma_multiply(k));
    for outline in tip_outline(tip, n) {
        let pts: Option<Vec<Pos2>> = outline.iter().map(|&(x, y)| lay(x, y)).collect();
        if let Some(pts) = pts {
            painter.add(Shape::closed_line(pts, line));
        }
    }
}

/// The small mark at the middle that says the mode without colour: a cross to build, a bar to dig, a wave to smooth,
/// a solid square for mask and a hollow one for rubbing it out. Brushes that neither add nor take away have none.
fn mark(painter: &Painter, c: Pos2, mode: Mode, line: Color32) {
    let shade = Stroke::new(3.0, Color32::from_black_alpha(70));
    let ink = Stroke::new(1.5, line);
    let both = |a: Pos2, b: Pos2| {
        painter.line_segment([a, b], shade);
        painter.line_segment([a, b], ink);
    };
    let (w, d) = (5.0, egui::vec2(1.0, 0.0));
    match mode {
        Mode::Build => {
            both(c - d * w, c + d * w);
            both(c - egui::vec2(0.0, w), c + egui::vec2(0.0, w));
        }
        Mode::Dig => both(c - d * w, c + d * w),
        Mode::Smooth => {
            let pts: Vec<Pos2> = (0..=8).map(|i| c + egui::vec2(-w + i as f32, (i as f32 * 1.4).sin() * 1.8)).collect();
            painter.add(Shape::line(pts.clone(), shade));
            painter.add(Shape::line(pts, ink));
        }
        Mode::Mask => {
            let r = Rect::from_center_size(c, egui::vec2(w * 1.6, w * 1.6));
            painter.rect(r, 1.0, CHARCOAL, ink, egui::StrokeKind::Middle);
        }
        Mode::Unmask => {
            let r = Rect::from_center_size(c, egui::vec2(w * 1.6, w * 1.6));
            painter.rect_stroke(r, 1.0, ink, egui::StrokeKind::Middle);
        }
        Mode::Plain | Mode::Set(_) => {}
    }
}

#[cfg(test)]
mod tests {
    /// A picture of a soft disc `half` of the way across, the way the ring is given a tip.
    fn disc(n: usize, half: f32) -> Vec<u8> {
        (0..n * n)
            .map(|k| {
                let (x, y) = (((k % n) as f32 + 0.5) / n as f32 * 2.0 - 1.0, ((k / n) as f32 + 0.5) / n as f32 * 2.0 - 1.0);
                ((1.0 - ((x * x + y * y).sqrt() - half * 0.8) / (half * 0.4)).clamp(0.0, 1.0) * 255.0) as u8
            })
            .collect()
    }

    #[test]
    fn a_tips_outline_is_one_smooth_loop_where_the_picture_is_half_strength() {
        let n = TIP_CELLS;
        let tip = disc(n, 0.6);
        let loops = tip_outline(&tip, n);
        assert_eq!(loops.len(), 1);
        // Every point of it is on the half-strength line (the picture's own cells are no more than a few per cent off, as the line runs between their middles),
        // and the line is round: at the one radius all the way, where a line along the cells' edges would step by a cell (a twentieth of the radius here).
        let radii: Vec<f32> = loops[0].iter().map(|&(x, y)| (x * x + y * y).sqrt()).collect();
        let mean = radii.iter().sum::<f32>() / radii.len() as f32;
        assert!((mean - 0.6).abs() < 0.03, "{mean}");
        assert!(radii.iter().all(|r| (r - mean).abs() < 0.012), "{radii:?}");
        assert!(loops[0].len() > 40);
    }

    #[test]
    fn a_tips_outline_closes_at_the_edge_of_a_picture_that_fills_it_and_is_none_for_a_blank_one() {
        let n = 8;
        let full = vec![255u8; n * n];
        let loops = tip_outline(&full, n);
        assert_eq!(loops.len(), 1);
        assert!(loops[0].iter().all(|&(x, y)| x.abs() <= 1.0 + 1.0 / n as f32 && y.abs() <= 1.0 + 1.0 / n as f32));
        assert!(tip_outline(&vec![0u8; n * n], n).is_empty());
        // Two blobs are two loops.
        let mut two = vec![0u8; n * n];
        for (i, j) in [(1, 1), (1, 2), (2, 1), (2, 2), (5, 5), (5, 6), (6, 5), (6, 6)] {
            two[j * n + i] = 255;
        }
        assert_eq!(tip_outline(&two, n).len(), 2);
    }
    use super::*;

    fn camera() -> (OrbitCamera, Rect) {
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        (OrbitCamera::default(), rect)
    }

    fn top_spot(radius: f32) -> Spot {
        Spot { centre: Vec3::new(0.0, 0.0, 1.0), normal: Vec3::Z, radius, way: None, lean: None, bend: None, mirrored: false }
    }

    #[test]
    fn the_mode_follows_the_tool_alt_and_shift() {
        assert_eq!(Mode::of(Tool::Draw, false), Mode::Build);
        assert_eq!(Mode::of(Tool::Clay, true), Mode::Dig);
        assert_eq!(Mode::of(Tool::ClayBuildup, false), Mode::Build);
        assert_eq!(Mode::of(Tool::Flatten, false), Mode::Plain);
        assert_eq!(Mode::of(Tool::Flatten, true), Mode::Dig);
        // Smooth doesn't invert, so its colour stays.
        assert_eq!(Mode::of(Tool::Smooth, true), Mode::Smooth);
        assert_eq!(Mode::of(Tool::Mask, false), Mode::Mask);
        assert_eq!(Mode::of(Tool::Mask, true), Mode::Unmask);
    }

    #[test]
    fn each_mode_has_a_colour_of_its_own() {
        let all = [Mode::Build, Mode::Dig, Mode::Smooth, Mode::Mask];
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a.line(), b.line(), "{a:?} and {b:?} share a colour");
            }
        }
        // A mask's inside is charcoal, its line is not; rubbing it out is the same ivory, without the charcoal.
        assert_ne!(Mode::Mask.tint(), Mode::Mask.line());
        assert_ne!(Mode::Unmask.tint(), Mode::Mask.tint());
    }

    #[test]
    fn half_strength_is_where_the_falloff_says() {
        let t = HALF;
        let s = 1.0 - t * t;
        assert!((s * s - 0.5).abs() < 0.002);
    }

    #[test]
    fn a_ring_facing_the_camera_is_a_circle_and_one_on_a_slope_is_an_ellipse() {
        let (mut cam, rect) = camera();
        cam.target = Vec3::new(0.0, 0.0, 1.0);
        cam.rot = glam::Quat::IDENTITY;
        let proj = Projector::new(&cam, rect);
        let face = top_spot(0.2).circle(&proj, 1.0, Vec3::X).unwrap();
        let c = proj.at(Vec3::new(0.0, 0.0, 1.0)).unwrap();
        let radii: Vec<f32> = face.iter().map(|p| p.distance(c)).collect();
        let (lo, hi) = radii.iter().fold((f32::MAX, 0.0f32), |(l, h), &r| (l.min(r), h.max(r)));
        assert!(hi > 10.0 && (hi - lo) / hi < 0.02, "a ring square to the view is round, {lo} to {hi}");
        // The surface tipped 60 degrees away from the camera: one way squashed to half.
        let slope = Spot { normal: Vec3::new(0.866, 0.0, 0.5), ..top_spot(0.2) };
        let tilted = slope.circle(&proj, 1.0, Vec3::Y).unwrap();
        let across: Vec<f32> = tilted.iter().map(|p| (p.x - c.x).abs()).collect();
        let wide: Vec<f32> = tilted.iter().map(|p| (p.y - c.y).abs()).collect();
        let (x, y) = (across.iter().cloned().fold(0.0, f32::max), wide.iter().cloned().fold(0.0, f32::max));
        assert!((x / y - 0.5).abs() < 0.05, "the slope squashes the ring to about half: {x} by {y}");
    }

    #[test]
    fn the_square_turns_with_its_way_and_sits_on_the_surface() {
        let (mut cam, rect) = camera();
        cam.target = Vec3::new(0.0, 0.0, 1.0);
        cam.rot = glam::Quat::IDENTITY;
        let proj = Projector::new(&cam, rect);
        let mut s = top_spot(0.2);
        s.way = Some(Vec3::X);
        let a = s.square(&proj, 0.9, Vec3::X).unwrap();
        // Along x: the first corner is up and to the right, the edges are level and upright.
        assert!((a[0].y - a[24].y).abs() < 0.5 && (a[0].x - a[8].x).abs() < 0.5);
        // Turned a quarter way, it's the same square with the corners cycled (a square's own symmetry).
        s.way = Some(Vec3::Y);
        let b = s.square(&proj, 0.9, Vec3::X).unwrap();
        let near = |p: Pos2, q: Pos2| p.distance(q) < 0.5;
        assert!(a.iter().all(|p| b.iter().any(|q| near(*p, *q))));
        // Turned an eighth, the corners point along the axes.
        s.way = Some(Vec3::new(1.0, 1.0, 0.0));
        let c = s.square(&proj, 0.9, Vec3::X).unwrap();
        assert!(c.iter().any(|p| (p.y - proj.at(s.centre).unwrap().y).abs() < 0.5), "a corner level with the middle");
        // A heading off the surface is flattened onto it.
        s.way = Some(Vec3::new(1.0, 0.0, 5.0));
        let d = s.square(&proj, 0.9, Vec3::X).unwrap();
        assert!(a.iter().zip(&d).all(|(p, q)| near(*p, *q)));
    }

    #[test]
    fn a_copy_lands_mirrored_with_its_facing_and_turn() {
        let mirror = glam::Affine3A::from_scale(Vec3::new(-1.0, 1.0, 1.0));
        let s = Spot { centre: Vec3::new(0.5, 0.2, 1.0), normal: Vec3::new(0.6, 0.0, 0.8), radius: 0.1, way: Some(Vec3::Y), lean: Some(Vec3::X * 0.5), bend: None, mirrored: false };
        let m = s.through(&mirror);
        assert!((m.centre - Vec3::new(-0.5, 0.2, 1.0)).length() < 1e-5);
        assert!((m.normal - Vec3::new(-0.6, 0.0, 0.8)).length() < 1e-5);
        assert_eq!(m.way, Some(Vec3::Y));
        assert!((m.lean.unwrap() - Vec3::new(-0.5, 0.0, 0.0)).length() < 1e-5);
        assert_eq!(m.radius, 0.1);
        // A tip's two ways are the mirror images of the original's, so it lies as the brush lays it; mirrored twice, it is the original again.
        let ((a, b), (ma, mb)) = (s.basis(Vec3::X), m.basis(Vec3::X));
        assert!((ma - mirror.transform_vector3(a)).length() < 1e-4 && (mb - mirror.transform_vector3(b)).length() < 1e-4, "{ma} {mb} against {a} {b}");
        assert!(!m.through(&mirror).mirrored);
    }

    #[test]
    fn the_footprint_normal_on_a_sphere_points_out_and_a_far_ring_finds_nothing() {
        let mesh = SculptMesh::icosphere(5, 1.0);
        let at = Vec3::new(0.3, 0.8, 0.5).normalize();
        let (n, bend) = footprint(&mesh, at, 0.2).unwrap();
        assert!(n.dot(at) > 0.99, "the normal follows the sphere: {}", n.dot(at));
        assert!(footprint(&mesh, Vec3::splat(5.0), 0.2).is_none());
        // And it bends away from the plane the way a unit ball does: down by d^2 / 2 at d along it, whichever way.
        let bend = bend.expect("a sphere has a bend");
        let spot = Spot { centre: at, normal: n, radius: 0.2, way: None, lean: None, bend: Some(bend), mirrored: false };
        for d in [bend.e1 * 0.2, bend.e2 * 0.2, (bend.e1 + bend.e2).normalize() * 0.2] {
            let down = (spot.lifted(d) - at - d).dot(n);
            assert!((down + 0.02).abs() < 0.004, "a ring 0.2 out on a unit ball sits 0.02 below the plane, got {down}");
        }
    }

    #[test]
    fn a_bump_smaller_than_the_ring_does_not_tip_it() {
        let mut mesh = SculptMesh::icosphere(6, 1.0);
        let at = Vec3::Y;
        // One spike at the middle of the ring, tipping the normals right at it.
        let spike = (0..mesh.pos.len()).min_by(|&a, &b| mesh.pos[a].distance(at).total_cmp(&mesh.pos[b].distance(at))).unwrap();
        mesh.pos[spike] += Vec3::new(0.05, 0.0, 0.0);
        let all: Vec<u32> = (0..mesh.pos.len() as u32).collect();
        mesh.refresh_normals(&all);
        let (n, _) = footprint(&mesh, at, 0.3).unwrap();
        assert!(n.dot(at) > 0.98, "{}", n.dot(at));
    }

    /// What a frame of the ring costs on the UI thread: the facing under it, then the shapes and their tessellation, at three model sizes
    /// (`cargo test --release ring_timing -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn ring_timing() {
        let (mut cam, rect) = camera();
        cam.target = Vec3::new(0.0, 0.0, 1.0);
        cam.rot = glam::Quat::IDENTITY;
        let proj = Projector::new(&cam, rect);
        for level in [7, 8, 9] {
            let mesh = SculptMesh::icosphere(level, 1.0);
            let at = Vec3::new(0.3, 0.8, 0.5).normalize();
            let t = std::time::Instant::now();
            let n = 50;
            for _ in 0..n {
                std::hint::black_box(footprint(&mesh, at, 0.15));
            }
            let normal_ms = t.elapsed().as_secs_f64() * 1000.0 / n as f64;
            let spot = Spot { centre: at, normal: at, radius: 0.15, way: Some(Vec3::X), lean: None, bend: footprint(&mesh, at, 0.15).and_then(|f| f.1), mirrored: false };
            for (name, square, ghosts) in [("circle", false, 0), ("square", true, 0), ("circle with 7 ghosts", false, 7)] {
                let look = Look { mode: Mode::Build, square, pressed: Some((0.7, 0.5)), rings: USUAL_RINGS, tip: None };
                let ctx = egui::Context::default();
                let t = std::time::Instant::now();
                for _ in 0..n {
                    ctx.begin_pass(egui::RawInput::default());
                    let painter = ctx.layer_painter(egui::LayerId::background());
                    paint(&painter, &proj, &look, &spot, false, Vec3::X);
                    for _ in 0..ghosts {
                        paint(&painter, &proj, &look, &spot, true, Vec3::X);
                    }
                    let out = ctx.end_pass();
                    std::hint::black_box(ctx.tessellate(out.shapes, out.pixels_per_point));
                }
                println!("level {level}: footprint normal {normal_ms:.3} ms, {name} shapes and tessellation {:.3} ms", t.elapsed().as_secs_f64() * 1000.0 / n as f64);
            }
        }
    }
}
