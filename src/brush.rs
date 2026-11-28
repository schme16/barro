//! Sculpt brushes and the stroke that carries them.
//!
//! A dab finds the pages its sphere reaches, works out every vertex's new place a page per core
//! (reading only old positions, so the order never matters), then writes them. Each stroke keeps
//! the first position of every vertex it moved, which is all undo needs. What a frame changed is
//! gathered in `Dirty`, so normals, bounds and the GPU upload cover only that.

use glam::Vec3;

use crate::automask::{Auto, Curve};
use crate::mesh::{DAB_PAR, SculptMesh, par_collect};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    /// Builds up (or digs, inverted) along the surface under the brush.
    Draw,
    /// Lays a flat layer of clay that builds to a height and stops, however often dabs overlap.
    Clay,
    /// Lays strips with a square, soft-edged tip that turns with the stroke; each pass adds a layer.
    ClayBuildup,
    /// Swells along each vertex's own normal.
    Inflate,
    /// Evens out bumps.
    Smooth,
    /// Presses towards the plane under the brush.
    Flatten,
    /// Pulls towards the brush's centre, sharpening creases.
    Pinch,
    /// Cuts a channel along the stroke and lifts a lip either side of it: eyelids, lips, scars, folds.
    DamStandard,
    /// A sharp, narrow line along the stroke, cut in (or, inverted, raised out).
    Crease,
    /// Drags what was under the brush when the stroke began.
    Grab,
    /// Paints the mask (inverted, rubs it out); masked clay doesn't move.
    Mask,
}

impl Tool {
    pub const ALL: [Tool; 11] = [Tool::Draw, Tool::Clay, Tool::ClayBuildup, Tool::Inflate, Tool::Smooth, Tool::Flatten, Tool::Pinch, Tool::DamStandard, Tool::Crease, Tool::Grab, Tool::Mask];

    pub fn name(self) -> &'static str {
        match self {
            Tool::Draw => "Draw",
            Tool::Clay => "Clay",
            Tool::ClayBuildup => "Clay buildup",
            Tool::Inflate => "Inflate",
            Tool::Smooth => "Smooth",
            Tool::Flatten => "Flatten",
            Tool::Pinch => "Pinch",
            Tool::DamStandard => "Dam standard",
            Tool::Crease => "Crease",
            Tool::Grab => "Grab",
            Tool::Mask => "Mask",
        }
    }

    /// The tool a name picks, ignoring case, spaces and dashes (`clay buildup`, `ClayBuildup`).
    pub fn parse(name: &str) -> Option<Tool> {
        let squash = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
        let want = squash(name);
        Tool::ALL.into_iter().find(|t| squash(t.name()) == want)
    }

    /// The key that picks it. The number row, 1 to 9 then 0, is for the ten brushes reached for most, in the panel's order; every other brush has a letter that says its name (the scheme is in the README, and `toolpanel` tests that no two share one). A brush with `None` has no key yet.
    pub fn key(self) -> Option<egui::Key> {
        use egui::Key::*;
        Some(match self {
            Tool::Draw => Num1,
            Tool::Clay => Num2,
            Tool::ClayBuildup => Num3,
            Tool::Inflate => Num4,
            Tool::Smooth => Num5,
            Tool::Flatten => Num6,
            Tool::Pinch => Num7,
            Tool::Grab => Num8,
            Tool::DamStandard => Num9,
            Tool::Mask => Num0,
            Tool::Crease => C,
        })
    }

    /// What that key is called on the keyboard.
    pub fn key_label(self) -> Option<&'static str> {
        Some(self.key()?.name())
    }

    /// Whether the brush follows the stroke's heading, and so waits for the first bit of travel.
    fn follows_heading(self) -> bool {
        matches!(self, Tool::ClayBuildup | Tool::DamStandard | Tool::Crease)
    }
}

/// One dab of a brush.
#[derive(Clone, Copy, Debug)]
pub struct Dab {
    pub centre: Vec3,
    pub radius: f32,
    /// 0..1, already through the pressure curve.
    pub strength: f32,
    /// Dig instead of build, shrink instead of swell.
    pub invert: bool,
}

/// What changed this frame, for normals, bounds and upload.
#[derive(Default)]
pub struct Dirty {
    /// A stamp per vertex: equal to `stamp` when the vertex is already listed.
    seen: Vec<u32>,
    stamp: u32,
    pub moved: Vec<u32>,
    pub pages: Vec<usize>,
    /// Pages whose mask changed: they need sending, but not new normals or bounds.
    mask_pages: Vec<usize>,
}

impl Dirty {
    pub fn begin(&mut self, verts: usize) {
        if self.seen.len() != verts {
            self.seen = vec![0; verts];
            self.stamp = 0;
        }
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.seen.fill(0);
            self.stamp = 1;
        }
        self.moved.clear();
        self.pages.clear();
        self.mask_pages.clear();
    }

    /// Vertex `v`'s mask changed. Vertices of a page tend to arrive together, so a repeat of the
    /// last page isn't listed again.
    pub fn note_mask(&mut self, v: u32) {
        let page = v as usize / crate::mesh::PAGE;
        if self.mask_pages.last() != Some(&page) {
            self.mask_pages.push(page);
        }
    }

    pub fn note(&mut self, v: u32) {
        if self.seen[v as usize] != self.stamp {
            self.seen[v as usize] = self.stamp;
            self.moved.push(v);
        }
    }

    /// After the dabs: refresh normals of the moved vertices and their neighbours, refit the
    /// bounds, and list the pages to upload.
    pub fn finish(&mut self, mesh: &mut SculptMesh) {
        if !self.mask_pages.is_empty() {
            self.pages.append(&mut self.mask_pages);
            self.pages.sort_unstable();
            self.pages.dedup();
        }
        if self.moved.is_empty() {
            return;
        }
        let moved = self.moved.clone();
        let mut ring = moved.clone();
        for &v in &moved {
            for &n in mesh.neighbours(v) {
                if self.seen[n as usize] != self.stamp {
                    self.seen[n as usize] = self.stamp;
                    ring.push(n);
                }
            }
        }
        mesh.refresh_normals(&ring);
        self.pages.extend(ring.iter().map(|&v| v as usize / crate::mesh::PAGE));
        self.pages.sort_unstable();
        self.pages.dedup();
        mesh.refit(&self.pages, &moved);
        // Done with these; the pages stay listed for the upload.
        self.moved.clear();
    }
}

/// The before picture of a stroke, for undo.
#[derive(Default)]
pub struct Before {
    seen: Vec<u32>,
    stamp: u32,
    pub verts: Vec<u32>,
    pub pos: Vec<Vec3>,
    /// A mask stroke keeps the old mask values here instead of positions (a stroke is one or the
    /// other, so the two share `seen`).
    pub mask: Vec<f32>,
    /// For the brushes that cap a vertex's rise against where it began: each vertex's place in
    /// `verts` and `pos`, good while `seen` says it was kept this stroke. Only sized (4 bytes a
    /// vertex) for strokes that ask for it.
    slot: Vec<u32>,
    indexed: bool,
    /// A stroke with cavity or peaks on keeps each vertex's curvature from the first dab that reached
    /// it (NaN until then); it lives here so strokes reuse the room.
    curve: Vec<f32>,
}

impl Before {
    fn begin(&mut self, verts: usize, indexed: bool) {
        self.indexed = indexed;
        if indexed && self.slot.len() != verts {
            self.slot = vec![0; verts];
        }
        if self.seen.len() != verts {
            self.seen = vec![0; verts];
            self.stamp = 0;
        }
        self.stamp = self.stamp.wrapping_add(1).max(1);
        self.verts.clear();
        self.pos.clear();
        self.mask.clear();
    }

    fn keep(&mut self, v: u32, p: Vec3) {
        if self.seen[v as usize] != self.stamp {
            self.seen[v as usize] = self.stamp;
            if self.indexed {
                self.slot[v as usize] = self.verts.len() as u32;
            }
            self.verts.push(v);
            self.pos.push(p);
        }
    }

    /// Where vertex `v` stood when the stroke began: its kept position, or `now` if the stroke
    /// hasn't moved it yet. Needs an indexed stroke.
    fn start(&self, v: usize, now: Vec3) -> Vec3 {
        if self.seen[v] == self.stamp { self.pos[self.slot[v] as usize] } else { now }
    }

    fn keep_mask(&mut self, v: u32, m: f32) {
        if self.seen[v as usize] != self.stamp {
            self.seen[v as usize] = self.stamp;
            self.verts.push(v);
            self.mask.push(m);
        }
    }
}

/// A stroke in progress.
pub struct Stroke {
    pub tool: Tool,
    pub before: Before,
    /// Grab: the vertices it holds, how strongly, and where they started.
    grabbed: Vec<Held>,
    pub grab_origin: Vec3,
    /// Clay buildup: which way the stroke is heading (smoothed) and where its last dab was, so the
    /// square tip can turn with it.
    heading: Vec3,
    last_centre: Option<Vec3>,
    /// Which way the pen leans over the surface, in the model's space, when tilt steers the tip.
    /// Its length is how far (0..1). It turns the square tip and tilts Flatten's plane.
    lean: Option<Vec3>,
    /// What this stroke protects for itself, and the model's size the curvature is measured against.
    auto: Auto,
    size: f32,
}

/// A vertex Grab holds: its hold from the dab itself and from the dab's mirror (0 where that one
/// doesn't reach it), and where it stood when the stroke began.
struct Held {
    v: u32,
    direct: f32,
    across: f32,
    start: Vec3,
}

/// How far a fully leaning pen tilts Flatten's plane (the lean's flat part is added to the normal, so 0.8 is about 40 degrees).
const PLANE_LEAN: f32 = 0.8;

/// How far past its radius the square tip's corners reach, so the search takes them in.
const SQUARE_REACH: f32 = 1.25;

/// Clay buildup's tip: a square on the surface, one side along the stroke, soft at its edges.
struct Tip {
    along: Vec3,
    across: Vec3,
    half: f32,
}

impl Tip {
    fn new(normal: Vec3, heading: Vec3, r: f32) -> Tip {
        // The stroke's heading flattened onto the surface; with no heading yet, any way along it.
        let flat = heading - normal * heading.dot(normal);
        let along = flat.try_normalize().unwrap_or_else(|| normal.any_orthonormal_vector());
        Tip { along, across: normal.cross(along), half: r * 0.9 }
    }

    /// 1 across the middle, easing to 0 at the edges; 0 outside the square.
    fn weight(&self, off: Vec3) -> f32 {
        let t = off.dot(self.along).abs().max(off.dot(self.across).abs()) / self.half;
        let x = ((t - 0.65) / 0.35).clamp(0.0, 1.0);
        1.0 - x * x * (3.0 - 2.0 * x)
    }
}

/// How many times a dab's reach a carving brush cuts at its deepest.
const CARVE_DEPTH: f32 = 1.0;

/// The two carving brushes' cross-section, for a vertex `off` from the dab's centre. The line runs
/// along the stroke's heading; how far a vertex is across it (in half widths, 0 on the line, 1 at the
/// edge) sets the profile, and how far along it (in radii) fades the dab out, so overlapping dabs
/// join into one even line. Returns how far to move along the normal (negative digs) and the pull
/// across the surface towards the line, or None where the dab doesn't reach. `lift` is how far a
/// full dab moves the surface, `pull` how hard it draws the sides in.
fn carve(tool: Tool, tip: &Tip, off: Vec3, r: f32, lift: f32, pull: f32, sign: f32) -> Option<(f32, Vec3)> {
    let (along, across) = (off.dot(tip.along), off.dot(tip.across));
    let (half, depth, rim, squeeze) = if tool == Tool::Crease { (r * 0.4, 1.0, 0.0, 0.08) } else { (r * 0.65, 0.9, 0.5, 0.04) };
    let t = across.abs() / half;
    let fade = falloff(along.abs(), r);
    if t >= 1.0 || fade <= 0.0 {
        return None;
    }
    let ease = |x: f32| { let x = x.clamp(0.0, 1.0); x * x * (3.0 - 2.0 * x) };
    // A V that is sharp on the line (Crease) or a rounded channel (Dam), and for Dam a lip beside it.
    let cut = if tool == Tool::Crease { (1.0 - t) * (1.0 - t) } else { 1.0 - ease(t / 0.5) };
    let lip = (std::f32::consts::PI * ((t - 0.35) / 0.65).clamp(0.0, 1.0)).sin();
    let up = (rim * lip - depth * cut) * fade * lift * sign;
    // Sides draw in towards the line (and, inverted, away), more where the wall is steep.
    let draw = -across.signum() * (4.0 * t * (1.0 - t)) * fade * pull * squeeze * half * sign;
    Some((up, tip.across * draw.clamp(-across.abs(), across.abs())))
}

/// Smooth falloff: 1 at the centre, 0 at the rim, flat at both.
fn falloff(d: f32, r: f32) -> f32 {
    let t = (d / r).min(1.0);
    let s = 1.0 - t * t;
    s * s
}

impl Stroke {
    pub fn begin(tool: Tool, mesh: &SculptMesh, before: Before) -> Stroke {
        let mut before = before;
        before.begin(mesh.pos.len(), matches!(tool, Tool::Clay | Tool::ClayBuildup));
        Stroke { tool, before, grabbed: Vec::new(), grab_origin: Vec3::ZERO, heading: Vec3::ZERO, last_centre: None, lean: None, auto: Auto::default(), size: 1.0 }
    }

    /// Holds the stroke to what `auto` lets through. Set once, as the stroke begins.
    pub fn auto_mask(&mut self, auto: Auto, mesh: &SculptMesh) {
        self.auto = auto;
        if auto.needs_size() {
            self.size = crate::maskops::curvature_size(mesh);
            self.before.curve.clear();
            self.before.curve.resize(mesh.pos.len(), f32::NAN);
        }
    }

    /// Grab takes hold of what's under its first dab (and under its mirror, when `mirror` is on).
    /// Each vertex keeps how strongly each of the two holds it, so a grab near the mirror line, where
    /// the two overlap, pulls the middle both ways at once instead of tearing along the line.
    pub fn grab(&mut self, mesh: &SculptMesh, dab: Dab, mirror: bool) {
        self.grab_origin = dab.centre;
        let far = mirrored(dab.centre, mirror).nth(1);
        let mut pages = mesh.pages_near(dab.centre, dab.radius);
        if let Some(c) = far {
            pages.extend(mesh.pages_near(c, dab.radius));
            pages.sort_unstable();
            pages.dedup();
        }
        let r = dab.radius;
        let held = par_collect(&pages, DAB_PAR, |&p| {
            let mut out = Vec::new();
            for v in mesh.page_range(p) {
                let free = mesh.mask.free(v);
                if free <= 0.0 {
                    continue;
                }
                let pos = mesh.pos[v];
                let hold = |c: Vec3| { let d = pos.distance(c); if d < r { falloff(d, r) * free } else { 0.0 } };
                let (direct, across) = (hold(dab.centre), far.map_or(0.0, hold));
                if direct > 0.0 || across > 0.0 {
                    out.push(Held { v: v as u32, direct, across, start: pos });
                }
            }
            out
        });
        self.grabbed = held.into_iter().flatten().collect();
    }

    /// Grab: move what it holds by `offset` from where the stroke began. What the mirror holds moves
    /// by the offset mirrored across X; a vertex both hold goes the weighted mean of the two, as far
    /// as the stronger hold says, so the pull is smooth and symmetric across the line.
    pub fn drag(&mut self, mesh: &mut SculptMesh, offset: Vec3, dirty: &mut Dirty) {
        let mirrored_offset = Vec3::new(-offset.x, offset.y, offset.z);
        for h in &self.grabbed {
            self.before.keep(h.v, mesh.pos[h.v as usize]);
            let total = h.direct + h.across;
            mesh.pos[h.v as usize] = h.start + (offset * h.direct + mirrored_offset * h.across) * (h.direct.max(h.across) / total);
            dirty.note(h.v);
        }
    }

    /// One dab, and its mirror across X when `mirror` is on.
    /// Which way the pen leans from now on (none for a pen that doesn't, or with tilt off).
    pub fn set_lean(&mut self, lean: Option<Vec3>) {
        self.lean = lean;
    }

    pub fn dab(&mut self, mesh: &mut SculptMesh, dab: Dab, mirror: bool, dirty: &mut Dirty) {
        // Which way the stroke is going, a little smoothed so the square tip doesn't twitch.
        if let Some(last) = self.last_centre {
            let step = dab.centre - last;
            // Measured over a third of a radius at least, so a shaky hand doesn't turn the tip.
            if step.length() > dab.radius * 0.3 {
                self.heading = (self.heading + step.normalize() * 0.5).normalize_or(step.normalize());
                self.last_centre = Some(dab.centre);
            }
        } else {
            self.last_centre = Some(dab.centre);
        }
        for (i, centre) in mirrored(dab.centre, mirror).enumerate() {
            // A leaning pen turns the square tip by where it leans, where the stroke's own heading
            // would; the carving lines still cut along the stroke.
            let flip = |v: Vec3| if i == 0 { v } else { Vec3::new(-v.x, v.y, v.z) };
            let lean = self.lean.map(flip);
            let heading = if self.tool == Tool::ClayBuildup { lean.unwrap_or(flip(self.heading)) } else { flip(self.heading) };
            self.one(mesh, Dab { centre, ..dab }, heading, lean, dirty);
        }
    }

    fn one(&mut self, mesh: &mut SculptMesh, dab: Dab, heading: Vec3, lean: Option<Vec3>, dirty: &mut Dirty) {
        // The square tip and the carving lines need to know which way the stroke goes, so they wait
        // for the first bit of travel (buildup's tip reaches back past it, so nothing is left bare).
        if self.tool.follows_heading() && heading == Vec3::ZERO {
            return;
        }
        // The square tip reaches past the radius at its corners.
        let search = if self.tool == Tool::ClayBuildup { dab.radius * SQUARE_REACH } else { dab.radius };
        let pages = mesh.pages_near(dab.centre, search);
        if pages.is_empty() {
            return;
        }
        let r = dab.radius;
        let sign = if dab.invert { -1.0 } else { 1.0 };
        if self.tool == Tool::Mask {
            self.paint_mask(mesh, &pages, dab, dirty);
            return;
        }

        // With backface masking the surface under the brush is only the clay that faces the way the
        // nearest vertex does, so the two faces of a thin plate don't cancel each other out.
        let reference = self.auto.backface.then(|| {
            let nearest = par_collect(&pages, DAB_PAR, |&p| mesh.page_range(p).map(|v| (mesh.pos[v].distance_squared(dab.centre), v)).fold((f32::MAX, 0), |a, b| if b.0 < a.0 { b } else { a }));
            mesh.nrm[nearest.into_iter().fold((f32::MAX, 0), |a, b| if b.0 < a.0 { b } else { a }).1]
        });

        // The surface under the brush: its average normal and point. Clay measures the point from
        // where its vertices began the stroke, so the plane it builds to holds still while dabs
        // overlap (the stroke's kept positions, looked up by vertex).
        let before = &self.before;
        let from_start = before.indexed;
        let (nsum, psum, wsum) = par_collect(&pages, DAB_PAR, |&p| {
            let mut acc = (Vec3::ZERO, Vec3::ZERO, 0.0f32);
            for v in mesh.page_range(p) {
                let d = mesh.pos[v].distance(dab.centre);
                if d < r {
                    let w = falloff(d, r) * reference.map_or(1.0, |n| crate::automask::facing(mesh.nrm[v].dot(n)));
                    acc.0 += mesh.nrm[v] * w;
                    acc.1 += if from_start { before.start(v, mesh.pos[v]) } else { mesh.pos[v] } * w;
                    acc.2 += w;
                }
            }
            acc
        })
        .into_iter()
        .fold((Vec3::ZERO, Vec3::ZERO, 0.0), |a, b| (a.0 + b.0, a.1 + b.1, a.2 + b.2));
        if wsum <= 1e-6 {
            return;
        }
        let normal = nsum.normalize_or(Vec3::Y);
        let plane = psum / wsum;
        // A leaning pen tilts the plane Flatten presses to, towards where the pen leans.
        let plane_normal = lean.map_or(normal, |l| (normal + (l - normal * l.dot(normal)) * PLANE_LEAN).normalize_or(normal));

        // How far a full-strength dab moves the surface: a fraction of the radius, so the brush
        // feels the same at any zoom and any model size.
        let reach = r * 0.12 * dab.strength;
        let tool = self.tool;
        // Clay buildup: the square tip's two sides, across the surface.
        let tip = Tip::new(normal, heading, r);
        // How thick a layer is: Clay stops a vertex at this rise above where it began, and
        // buildup lays this much under the middle of its tip.
        let layer = reach * if tool == Tool::Clay { 3.0 } else { 4.0 };
        let (auto, size, cache) = (self.auto, self.size, &self.before.curve);
        // Each is a vertex, where it goes (none when it stays), and its curvature when this is the first dab to reach it.
        let moves = par_collect(&pages, DAB_PAR, |&p| {
            let mut out: Vec<(u32, Option<Vec3>, f32)> = Vec::new();
            for v in mesh.page_range(p) {
                let pos = mesh.pos[v];
                let d = pos.distance(dab.centre);
                if d >= search {
                    continue;
                }
                let free = mesh.mask.free(v);
                if free <= 0.0 {
                    continue;
                }
                // The auto-masks work this out per dab and never touch the painted mask. Curvature is
                // measured the first time a stroke reaches a vertex and kept, so a stroke that builds a
                // ridge doesn't then find more ridge to build on.
                let mut fresh = f32::NAN;
                let free = if auto.is_on() {
                    let mut curve = 1.0;
                    if auto.curve != Curve::Off {
                        curve = cache[v];
                        if curve.is_nan() {
                            curve = auto.curve_value(mesh, v, size);
                            fresh = curve;
                        }
                    }
                    free * auto.facing_weight(mesh, v, normal) * curve
                } else {
                    free
                };
                if free <= 0.0 {
                    if !fresh.is_nan() {
                        out.push((v as u32, None, fresh));
                    }
                    continue;
                }
                let w = if tool == Tool::ClayBuildup { tip.weight(pos - dab.centre) } else if d < r { falloff(d, r) } else { 0.0 } * free;
                if w <= 0.0 {
                    continue;
                }
                let new = match tool {
                    Tool::Draw => pos + normal * (reach * w * sign),
                    Tool::Inflate => pos + mesh.nrm[v] * (reach * w * sign),
                    Tool::Clay => {
                        // Build up to a plane a little above where the surface began, and no more
                        // than a layer's rise for any vertex, however many dabs pass over it.
                        let start = before.start(v, pos);
                        let target = plane + normal * (layer * sign);
                        let h = (pos - target).dot(normal);
                        if h * sign >= 0.0 {
                            continue;
                        }
                        let new = pos - normal * (h * w * 0.5);
                        let rise = (pos - start).dot(normal) * sign;
                        let over = (new - start).dot(normal) * sign - layer.max(rise);
                        if over > 0.0 { new - normal * (over * sign) } else { new }
                    }
                    Tool::ClayBuildup => {
                        // Each vertex climbs towards a rise shaped like the tip, so the stroke
                        // lays an even strip and a vertex that has reached it stays put.
                        let rise = (pos - before.start(v, pos)).dot(normal) * sign;
                        let goal = layer * w;
                        if rise >= goal { continue } else { pos + normal * (sign * (goal - rise) * 0.4) }
                    }
                    Tool::Flatten => {
                        let h = (pos - plane).dot(plane_normal);
                        pos - plane_normal * (h * w * dab.strength * 0.5)
                    }
                    Tool::DamStandard | Tool::Crease => {
                        let off = pos - dab.centre;
                        carve(tool, &tip, off, r, free * reach * CARVE_DEPTH, free * dab.strength, sign).map_or(pos, |(up, side)| pos + normal * up + side)
                    }
                    Tool::Pinch => {
                        let to = dab.centre - pos;
                        let along = to - normal * to.dot(normal);
                        pos + along * (w * dab.strength * 0.25 * sign)
                    }
                    Tool::Smooth => smooth_target(mesh, v as u32, pos, w * dab.strength.max(0.05)),
                    Tool::Grab | Tool::Mask => continue,
                };
                out.push((v as u32, Some(new), fresh));
            }
            out
        });
        for (v, to, fresh) in moves.into_iter().flatten() {
            if !fresh.is_nan() {
                self.before.curve[v as usize] = fresh;
            }
            if let Some(p) = to {
                self.before.keep(v, mesh.pos[v as usize]);
                mesh.pos[v as usize] = p;
                dirty.note(v);
            }
        }
    }

    /// Adds to the mask under the brush, or (inverted) rubs it out. Like the other brushes it
    /// works out the new values first, a page per core, then writes them.
    fn paint_mask(&mut self, mesh: &mut SculptMesh, pages: &[usize], dab: Dab, dirty: &mut Dirty) {
        mesh.mask.ensure(mesh.pos.len());
        let sign = if dab.invert { -1.0 } else { 1.0 };
        let amount = dab.strength * crate::mask::RATE * sign;
        let changes = par_collect(pages, DAB_PAR, |&p| {
            let mut out = Vec::new();
            for v in mesh.page_range(p) {
                let d = mesh.pos[v].distance(dab.centre);
                if d >= dab.radius {
                    continue;
                }
                let old = mesh.mask.get(v);
                let new = (old + amount * falloff(d, dab.radius)).clamp(0.0, 1.0);
                if new != old {
                    out.push((v as u32, new));
                }
            }
            out
        });
        for (v, m) in changes.into_iter().flatten() {
            self.before.keep_mask(v, mesh.mask.get(v as usize));
            mesh.mask.set(v as usize, m);
            dirty.note_mask(v);
        }
    }
}

/// Where Smooth moves a vertex: towards its neighbours' average, keeping off the normal a
/// little so a smoothed sphere doesn't shrink as fast.
fn smooth_target(mesh: &SculptMesh, v: u32, pos: Vec3, amount: f32) -> Vec3 {
    let ns = mesh.neighbours(v);
    if ns.is_empty() {
        return pos;
    }
    let avg = ns.iter().map(|&n| mesh.pos[n as usize]).sum::<Vec3>() / ns.len() as f32;
    pos.lerp(avg, amount.min(1.0))
}

fn mirrored(c: Vec3, mirror: bool) -> impl Iterator<Item = Vec3> {
    let far_enough = c.x.abs() > 1e-5;
    std::iter::once(c).chain((mirror && far_enough).then(|| Vec3::new(-c.x, c.y, c.z)))
}

/// One undo step: positions to put back, or for a mask stroke the mask values.
#[derive(Default)]
pub struct Step {
    pub verts: Vec<u32>,
    pub pos: Vec<Vec3>,
    pub mask: Vec<f32>,
}

impl Step {
    /// Swaps the kept positions with the mesh's, so the same step serves undo and redo. The changes
    /// join this frame's `dirty`, to be finished with the frame's dabs. The history packs steps
    /// differently now (`history::Delta`); this stays as the plain form the tests read.
    #[allow(dead_code)]
    pub fn swap(&mut self, mesh: &mut SculptMesh, dirty: &mut Dirty) {
        for (v, p) in self.verts.iter().zip(&mut self.pos) {
            std::mem::swap(&mut mesh.pos[*v as usize], p);
            dirty.note(*v);
        }
        if !self.mask.is_empty() {
            mesh.mask.ensure(mesh.pos.len());
            for (v, m) in self.verts.iter().zip(&mut self.mask) {
                let was = mesh.mask.get(*v as usize);
                mesh.mask.set(*v as usize, *m);
                *m = was;
                dirty.note_mask(*v);
            }
        }
    }

    #[allow(dead_code)]
    pub fn bytes(&self) -> usize {
        self.verts.len() * 4 + self.pos.len() * 12 + self.mask.len() * 4
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke(tool: Tool, mesh: &mut SculptMesh, invert: bool) -> (Step, Dirty) {
        let mut s = Stroke::begin(tool, mesh, Before::default());
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        s.dab(mesh, Dab { centre: Vec3::new(0.0, 0.0, 1.0), radius: 0.3, strength: 1.0, invert }, false, &mut dirty);
        dirty.finish(mesh);
        (Step { verts: s.before.verts, pos: s.before.pos, mask: s.before.mask }, dirty)
    }

    #[test]
    fn draw_builds_out_and_undo_puts_it_back() {
        let mut m = SculptMesh::icosphere(7, 1.0);
        let start = m.pos.clone();
        let (mut step, dirty) = stroke(Tool::Draw, &mut m, false);
        assert!(!dirty.pages.is_empty() && dirty.pages.len() < m.pages.len() / 4, "only nearby pages: {}", dirty.pages.len());
        let top = m.pos.iter().map(|p| p.z).fold(f32::MIN, f32::max);
        assert!(top > 1.02, "{top}");
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        step.swap(&mut m, &mut d);
        d.finish(&mut m);
        assert_eq!(m.pos, start);
    }

    #[test]
    fn the_pages_a_stroke_and_its_undo_list_are_all_a_save_needs_to_copy() {
        let mut m = SculptMesh::icosphere(7, 1.0);
        let mut cache = crate::io::snapshot::PageCache::build(&m.pos);
        let (mut step, dirty) = stroke(Tool::Draw, &mut m, false);
        cache.note(&dirty.pages);
        assert_eq!(cache.snapshot(&m.pos).flatten(), m.pos, "after the stroke");
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        step.swap(&mut m, &mut d);
        d.finish(&mut m);
        cache.note(&d.pages);
        assert_eq!(cache.snapshot(&m.pos).flatten(), m.pos, "after the undo");
    }

    #[test]
    fn inverted_draw_digs() {
        let mut m = SculptMesh::icosphere(5, 1.0);
        stroke(Tool::Draw, &mut m, true);
        let (t, _) = m.raycast(Vec3::new(0.0, 0.0, 5.0), -Vec3::Z).unwrap();
        assert!(t > 4.02, "{t}");
    }

    #[test]
    fn smooth_takes_out_a_spike() {
        let mut m = SculptMesh::icosphere(4, 1.0);
        let v = m.raycast(Vec3::new(0.0, 0.0, 5.0), -Vec3::Z).map(|(_, t)| m.tris[t as usize][0]).unwrap();
        m.pos[v as usize] *= 1.15;
        let spike = m.pos[v as usize].length();
        for _ in 0..5 {
            stroke(Tool::Smooth, &mut m, false);
        }
        assert!(m.pos[v as usize].length() < spike - 0.1);
    }

    #[test]
    fn mask_paints_under_the_brush_and_undo_clears_it() {
        let mut m = SculptMesh::icosphere(6, 1.0);
        let (mut step, dirty) = stroke(Tool::Mask, &mut m, false);
        assert!(!dirty.pages.is_empty() && dirty.pages.len() < m.pages.len() / 2);
        let near = m.raycast(Vec3::new(0.0, 0.0, 5.0), -Vec3::Z).map(|(_, t)| m.tris[t as usize][0]).unwrap();
        assert!(m.mask.get(near as usize) > 0.5, "{}", m.mask.get(near as usize));
        let far = (0..m.pos.len()).find(|&v| m.pos[v].z < -0.9).unwrap();
        assert_eq!(m.mask.get(far), 0.0);
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        step.swap(&mut m, &mut d);
        d.finish(&mut m);
        assert!(m.mask.values().iter().all(|&x| x == 0.0));
        assert!(!d.pages.is_empty(), "undo sends the pages again");
        step.swap(&mut m, &mut d);
        assert!(m.mask.get(near as usize) > 0.5, "redo paints it back");
    }

    #[test]
    fn inverted_mask_rubs_it_out() {
        let mut m = SculptMesh::icosphere(6, 1.0);
        stroke(Tool::Mask, &mut m, false);
        stroke(Tool::Mask, &mut m, true);
        stroke(Tool::Mask, &mut m, true);
        assert!(m.mask.values().iter().all(|&x| x == 0.0));
    }

    #[test]
    fn masked_clay_stays_put_under_every_brush() {
        for tool in [Tool::Draw, Tool::Clay, Tool::ClayBuildup, Tool::Inflate, Tool::Smooth, Tool::Flatten, Tool::Pinch] {
            let mut m = SculptMesh::icosphere(6, 1.0);
            for _ in 0..3 {
                stroke(Tool::Mask, &mut m, false);
            }
            let start = m.pos.clone();
            let masked: Vec<usize> = (0..m.pos.len()).filter(|&v| m.mask.get(v) >= 1.0).collect();
            assert!(!masked.is_empty());
            stroke(tool, &mut m, false);
            assert!(masked.iter().all(|&v| m.pos[v] == start[v]), "{:?} moved masked clay", tool);
            if tool == Tool::Draw {
                assert!((0..m.pos.len()).any(|v| m.pos[v] != start[v]), "the soft rim of the mask still moves");
            }
        }
    }

    #[test]
    fn a_half_mask_moves_half_as_far() {
        let mut free = SculptMesh::icosphere(6, 1.0);
        let mut half = SculptMesh::icosphere(6, 1.0);
        half.mask.ensure(half.pos.len());
        for v in 0..half.pos.len() {
            half.mask.set(v, 0.5);
        }
        stroke(Tool::Draw, &mut free, false);
        stroke(Tool::Draw, &mut half, false);
        let rise = |m: &SculptMesh| m.pos.iter().map(|p| p.length()).fold(0.0f32, f32::max) - 1.0;
        assert!((rise(&half) / rise(&free) - 0.5).abs() < 0.05, "{} {}", rise(&half), rise(&free));
    }

    /// A stroke of `n` dabs along a line across the front of a sphere (x from -0.3 to 0.3, on the surface).
    fn long_stroke(tool: Tool, mesh: &mut SculptMesh, n: usize, passes: usize) -> Step {
        let mut s = Stroke::begin(tool, mesh, Before::default());
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        for _ in 0..passes {
            for i in 0..n {
                let x = -0.3 + 0.6 * i as f32 / (n - 1) as f32;
                let centre = Vec3::new(x, 0.0, (1.0 - x * x).sqrt());
                s.dab(mesh, Dab { centre, radius: 0.25, strength: 1.0, invert: false }, false, &mut dirty);
                dirty.finish(mesh);
                dirty.begin(mesh.pos.len());
            }
        }
        Step { verts: s.before.verts, pos: s.before.pos, mask: s.before.mask }
    }

    fn highest_rise(m: &SculptMesh, step: &Step) -> f32 {
        step.verts.iter().zip(&step.pos).map(|(&v, p)| (m.pos[v as usize] - *p).dot(p.normalize())).fold(0.0, f32::max)
    }

    #[test]
    fn clay_builds_to_a_height_and_stops() {
        // Draw keeps mounding as dabs overlap; Clay stops at a layer however many dabs pass.
        let (mut few, mut many, mut draw) = (SculptMesh::icosphere(6, 1.0), SculptMesh::icosphere(6, 1.0), SculptMesh::icosphere(6, 1.0));
        let a = long_stroke(Tool::Clay, &mut few, 8, 1);
        let b = long_stroke(Tool::Clay, &mut many, 8, 6);
        let c = long_stroke(Tool::Draw, &mut draw, 8, 6);
        let layer = 0.25 * 0.12 * 3.0;
        assert!(highest_rise(&many, &b) <= layer * 1.1, "{} over {layer}", highest_rise(&many, &b));
        assert!(highest_rise(&few, &a) > layer * 0.2);
        assert!(highest_rise(&draw, &c) > layer * 2.0, "Draw {}", highest_rise(&draw, &c));
    }

    #[test]
    fn clay_buildup_lays_a_strip_with_a_cap_and_a_next_pass_adds() {
        let mut m = SculptMesh::icosphere(7, 1.0);
        let a = long_stroke(Tool::ClayBuildup, &mut m, 10, 4);
        let cap = 0.25 * 0.12 * 4.0;
        let top = highest_rise(&m, &a);
        assert!(top > cap * 0.6 && top <= cap * 1.05, "{top} of {cap}");
        // Square and soft: the strip is wide and doesn't reach far past its tip's half width.
        let wide = a.verts.iter().map(|&v| m.pos[v as usize].y.abs()).fold(0.0, f32::max);
        assert!(wide < 0.25 * 1.3, "{wide}");
        // Another stroke starts from the new surface, so it adds a layer.
        let b = long_stroke(Tool::ClayBuildup, &mut m, 10, 4);
        let total = m.pos.iter().map(|p| p.length()).fold(0.0f32, f32::max) - 1.0;
        assert!(total > top * 1.5 && highest_rise(&m, &b) > cap * 0.5, "{total}");
    }

    #[test]
    fn the_height_cap_undoes_cleanly() {
        for tool in [Tool::Clay, Tool::ClayBuildup] {
            let mut m = SculptMesh::icosphere(6, 1.0);
            let start = m.pos.clone();
            let mut step = long_stroke(tool, &mut m, 8, 3);
            let mut d = Dirty::default();
            d.begin(m.pos.len());
            step.swap(&mut m, &mut d);
            d.finish(&mut m);
            assert_eq!(m.pos, start, "{tool:?}");
        }
    }

    #[test]
    fn buildup_waits_to_know_which_way_the_stroke_goes() {
        let mut m = SculptMesh::icosphere(6, 1.0);
        let start = m.pos.clone();
        let (step, _) = stroke(Tool::ClayBuildup, &mut m, false);
        assert!(step.verts.is_empty() && m.pos == start);
    }

    fn grabbed_sphere(centre: Vec3, offset: Vec3, mirror: bool, mask_first: bool) -> (SculptMesh, Vec<Vec3>) {
        let mut m = SculptMesh::icosphere(7, 1.0);
        if mask_first {
            for _ in 0..3 {
                let mut s = Stroke::begin(Tool::Mask, &m, Before::default());
                let mut d = Dirty::default();
                d.begin(m.pos.len());
                s.dab(&mut m, Dab { centre, radius: 0.15, strength: 1.0, invert: false }, false, &mut d);
            }
        }
        let start = m.pos.clone();
        let mut s = Stroke::begin(Tool::Grab, &m, Before::default());
        s.grab(&m, Dab { centre, radius: 0.3, strength: 1.0, invert: false }, mirror);
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        s.drag(&mut m, offset, &mut d);
        (m, start)
    }

    #[test]
    fn grab_beside_the_mirror_line_doesnt_tear_along_it() {
        // A grab whose reach crosses x = 0: the vertices either side of the line must move together.
        let (m, start) = grabbed_sphere(Vec3::new(0.1, 0.0, 0.995).normalize(), Vec3::new(0.2, 0.5, 0.3), true, false);
        let mut worst = 0.0f32;
        let mut pairs = 0;
        for v in 0..m.pos.len() {
            for &n in m.neighbours(v as u32) {
                let (a, b) = (m.pos[v] - start[v], m.pos[n as usize] - start[n as usize]);
                // The steepest honest slope of the pull is about 1.5 times offset over radius (3.2 here); a tear is ten times that.
                worst = worst.max((a - b).length() / start[v].distance(start[n as usize]).max(1e-6));
                pairs += 1;
            }
        }
        assert!(pairs > 1000);
        assert!(worst < 5.0, "neighbouring vertices pulled apart by {worst} times their spacing");
    }

    #[test]
    fn grab_with_mirror_pulls_the_two_sides_as_mirror_images() {
        let (m, start) = grabbed_sphere(Vec3::new(0.7, 0.3, 0.6).normalize(), Vec3::new(0.2, 0.5, 0.3), true, false);
        let moved = |x: f32| m.pos.iter().zip(&start).filter(|(p, s)| (**p - **s).length() > 1e-4 && s.x * x > 0.0).count();
        let (right, left) = (moved(1.0), moved(-1.0));
        assert!(right > 500 && (right as f32 - left as f32).abs() < right as f32 * 0.1, "{right} {left}");
        let top = |sign: f32| m.pos.iter().filter(|p| p.x * sign > 0.0).map(|p| p.y).fold(f32::MIN, f32::max);
        assert!((top(1.0) - top(-1.0)).abs() < 0.02, "{} {}", top(1.0), top(-1.0));
    }

    #[test]
    fn grab_leaves_masked_clay_where_it_is() {
        let c = Vec3::new(0.0, 0.0, 1.0);
        let (m, start) = grabbed_sphere(c, Vec3::new(0.0, 0.4, 0.2), false, true);
        let masked: Vec<usize> = (0..m.pos.len()).filter(|&v| m.mask.get(v) >= 1.0).collect();
        assert!(!masked.is_empty());
        assert!(masked.iter().all(|&v| m.pos[v] == start[v]));
        assert!((0..m.pos.len()).any(|v| m.pos[v] != start[v]));
    }

    /// The radial distance (from the middle of the sphere) of every vertex after a stroke, against before.
    fn change(m: &SculptMesh, start: &[Vec3]) -> Vec<f32> {
        m.pos.iter().zip(start).map(|(p, s)| p.length() - s.length()).collect()
    }

    #[test]
    fn dam_standard_cuts_a_channel_with_a_lip_beside_it() {
        let mut m = SculptMesh::icosphere(7, 1.0);
        let start = m.pos.clone();
        long_stroke(Tool::DamStandard, &mut m, 10, 1);
        let d = change(&m, &start);
        let (deepest, highest) = (d.iter().cloned().fold(0.0f32, f32::min), d.iter().cloned().fold(0.0f32, f32::max));
        assert!(deepest < -0.02, "the middle goes in: {deepest}");
        assert!(highest > 0.004, "and a lip stands up beside it: {highest}");
        // The lip is off the line: the vertices that went up all sit further from it than the ones that went deepest.
        let across = |v: usize| m.pos[v].y.abs();
        let dig_side = (0..d.len()).filter(|&v| d[v] < deepest * 0.5).map(across).fold(0.0f32, f32::max);
        let lip_side = (0..d.len()).filter(|&v| d[v] > highest * 0.5).map(across).fold(f32::MAX, f32::min);
        assert!(lip_side > dig_side * 0.9, "{lip_side} beside {dig_side}");
        // Inverted, it raises a ridge where it would have cut.
        let mut inv = SculptMesh::icosphere(7, 1.0);
        let mut s = Stroke::begin(Tool::DamStandard, &inv, Before::default());
        let mut dirty = Dirty::default();
        dirty.begin(inv.pos.len());
        for i in 0..10 {
            let x = -0.3 + 0.6 * i as f32 / 9.0;
            s.dab(&mut inv, Dab { centre: Vec3::new(x, 0.0, (1.0 - x * x).sqrt()), radius: 0.25, strength: 1.0, invert: true }, false, &mut dirty);
            dirty.finish(&mut inv);
            dirty.begin(inv.pos.len());
        }
        assert!(change(&inv, &start).iter().cloned().fold(0.0f32, f32::max) > 0.02);
    }

    #[test]
    fn crease_is_a_narrower_sharper_line_than_dam_standard() {
        let (mut dam, mut crease) = (SculptMesh::icosphere(7, 1.0), SculptMesh::icosphere(7, 1.0));
        let start = dam.pos.clone();
        long_stroke(Tool::DamStandard, &mut dam, 10, 1);
        long_stroke(Tool::Crease, &mut crease, 10, 1);
        // How wide each is where it has cut half as deep as it goes.
        let width = |m: &SculptMesh| {
            let d = change(m, &start);
            let deepest = d.iter().cloned().fold(0.0f32, f32::min);
            (0..m.pos.len()).filter(|&v| d[v] < deepest * 0.5 && m.pos[v].x.abs() < 0.1).map(|v| m.pos[v].y.abs()).fold(0.0f32, f32::max)
        };
        let (wd, wc) = (width(&dam), width(&crease));
        assert!(wc > 0.0 && wc < wd * 0.8, "crease {wc}, dam {wd}");
        assert!(change(&crease, &start).iter().cloned().fold(0.0f32, f32::min) < -0.02);
    }

    #[test]
    fn carving_brushes_wait_for_the_stroke_to_have_a_heading_and_undo_cleanly() {
        for tool in [Tool::DamStandard, Tool::Crease] {
            let mut m = SculptMesh::icosphere(6, 1.0);
            let (step, _) = stroke(tool, &mut m, false);
            assert!(step.verts.is_empty(), "{tool:?} needs a heading first");
            let start = m.pos.clone();
            let mut step = long_stroke(tool, &mut m, 8, 2);
            assert!(!step.verts.is_empty());
            let mut d = Dirty::default();
            d.begin(m.pos.len());
            step.swap(&mut m, &mut d);
            d.finish(&mut m);
            assert_eq!(m.pos, start, "{tool:?}");
        }
    }

    /// One full-strength dab at the sphere's front with the pen leaning as given.
    fn leaning_dab(tool: Tool, lean: Option<Vec3>) -> (SculptMesh, Step) {
        let mut m = SculptMesh::icosphere(7, 1.0);
        let mut s = Stroke::begin(tool, &m, Before::default());
        s.set_lean(lean);
        let mut dirty = Dirty::default();
        dirty.begin(m.pos.len());
        s.dab(&mut m, Dab { centre: Vec3::new(0.0, 0.0, 1.0), radius: 0.3, strength: 1.0, invert: false }, false, &mut dirty);
        dirty.finish(&mut m);
        (m, Step { verts: s.before.verts, pos: s.before.pos, mask: s.before.mask })
    }

    #[test]
    fn a_leaning_pen_turns_the_square_tip_and_needs_no_travel() {
        // Without a lean the square tip waits for the stroke to have a heading; with one it lays at once.
        assert!(leaning_dab(Tool::ClayBuildup, None).1.verts.is_empty());
        let (along_x, a) = leaning_dab(Tool::ClayBuildup, Some(Vec3::X));
        let (along_diag, _) = leaning_dab(Tool::ClayBuildup, Some(Vec3::new(1.0, 1.0, 0.0).normalize()));
        assert!(!a.verts.is_empty());
        // Turned half a quarter, the square's corners reach other vertices.
        assert!(along_x.pos != along_diag.pos);
        // The carving lines still go by the stroke, not the pen.
        assert!(leaning_dab(Tool::Crease, Some(Vec3::X)).1.verts.is_empty());
    }

    #[test]
    fn a_leaning_pen_tilts_the_plane_flatten_presses_to() {
        let (upright, _) = leaning_dab(Tool::Flatten, None);
        let (tilted, _) = leaning_dab(Tool::Flatten, Some(Vec3::X * 0.9));
        assert!(upright.pos != tilted.pos);
        // Tilted towards +x, the plane takes more off the +x side than the -x side, compared with upright.
        let drop = |a: &SculptMesh, side: f32| -> f32 { (0..a.pos.len()).filter(|&v| a.pos[v].x * side > 0.05 && a.pos[v].z > 0.9).map(|v| a.pos[v].length()).sum::<f32>() };
        let tilt_balance = drop(&tilted, 1.0) - drop(&tilted, -1.0);
        let flat_balance = drop(&upright, 1.0) - drop(&upright, -1.0);
        assert!(tilt_balance != flat_balance);
    }

    #[test]
    fn masked_clay_resists_the_carving_brushes() {
        for tool in [Tool::DamStandard, Tool::Crease] {
            let mut m = SculptMesh::icosphere(6, 1.0);
            for _ in 0..4 {
                stroke(Tool::Mask, &mut m, false);
            }
            let start = m.pos.clone();
            let masked: Vec<usize> = (0..m.pos.len()).filter(|&v| m.mask.get(v) >= 1.0).collect();
            assert!(!masked.is_empty());
            long_stroke(tool, &mut m, 10, 2);
            assert!(masked.iter().all(|&v| m.pos[v] == start[v]), "{tool:?} moved masked clay");
            assert!((0..m.pos.len()).any(|v| m.pos[v] != start[v]), "{tool:?} did nothing off the mask");
        }
    }

    #[test]
    fn tools_are_found_by_name() {
        assert_eq!(Tool::parse("clay buildup"), Some(Tool::ClayBuildup));
        assert_eq!(Tool::parse("Clay"), Some(Tool::Clay));
        assert_eq!(Tool::parse("dam-standard"), Some(Tool::DamStandard));
        assert_eq!(Tool::parse("crease"), Some(Tool::Crease));
        assert_eq!(Tool::parse("nope"), None);
    }

    /// A stroke with `auto` on, at the top of the sphere.
    fn auto_stroke(m: &mut SculptMesh, auto: Auto, centre: Vec3, radius: f32) {
        let mut s = Stroke::begin(Tool::Draw, m, Before::default());
        s.auto_mask(auto, m);
        let mut dirty = Dirty::default();
        dirty.begin(m.pos.len());
        s.dab(m, Dab { centre, radius, strength: 1.0, invert: false }, false, &mut dirty);
        dirty.finish(m);
    }

    /// Two layers of sphere back to back, like an ear: a plate with a front and a back face.
    fn plate() -> SculptMesh {
        let mut m = SculptMesh::icosphere(6, 1.0);
        // Squash the ball flat so its two faces sit 0.1 apart.
        for p in m.pos.iter_mut() {
            p.z *= 0.05;
        }
        let all: Vec<u32> = (0..m.pos.len() as u32).collect();
        m.refresh_normals(&all);
        m.refit(&(0..m.pages.len()).collect::<Vec<_>>(), &all);
        m
    }

    #[test]
    fn backface_leaves_the_far_face_of_a_thin_plate_alone() {
        let mut free = plate();
        let mut held = plate();
        let start = held.pos.clone();
        let top = Vec3::new(0.0, 0.0, 0.05);
        auto_stroke(&mut free, Auto::default(), top, 0.4);
        auto_stroke(&mut held, Auto { backface: true, curve: Curve::Off }, top, 0.4);
        let low = |m: &SculptMesh, s: &[Vec3]| (0..m.pos.len()).filter(|&v| s[v].z < -0.02).any(|v| m.pos[v] != s[v]);
        assert!(low(&free, &start), "without it the stroke pulls the underside too");
        assert!(!low(&held, &start), "with it the underside stays put");
        assert!((0..held.pos.len()).any(|v| held.pos[v] != start[v]), "the top still builds");
    }

    #[test]
    fn auto_masks_never_touch_the_painted_mask() {
        let mut m = SculptMesh::icosphere(6, 1.0);
        stroke(Tool::Mask, &mut m, false);
        let painted = m.mask.values().to_vec();
        auto_stroke(&mut m, Auto { backface: true, curve: Curve::Cavity }, Vec3::Z, 0.3);
        assert_eq!(m.mask.values(), painted.as_slice());
    }

    #[test]
    fn cavity_works_only_a_hollow_and_peaks_only_a_ridge() {
        // A bump built on the sphere has a ridge round its top and a hollow where it meets the ball.
        let mut build = SculptMesh::icosphere(7, 1.0);
        for _ in 0..4 {
            stroke(Tool::Draw, &mut build, false);
        }
        let moved = |auto: Auto| {
            let mut m = SculptMesh::icosphere(7, 1.0);
            m.pos.clone_from(&build.pos);
            let all: Vec<u32> = (0..m.pos.len() as u32).collect();
            m.refresh_normals(&all);
            m.refit(&(0..m.pages.len()).collect::<Vec<_>>(), &all);
            let before = m.pos.clone();
            auto_stroke(&mut m, auto, Vec3::new(0.0, 0.0, 1.0), 0.6);
            (0..m.pos.len()).filter(|&v| m.pos[v] != before[v]).count()
        };
        let all = moved(Auto::default());
        let hollows = moved(Auto { backface: false, curve: Curve::Cavity });
        let ridges = moved(Auto { backface: false, curve: Curve::Peaks });
        assert!(all > 0 && hollows < all && ridges < all, "{all} {hollows} {ridges}");
        assert!(hollows + ridges <= all, "no vertex is both: {all} {hollows} {ridges}");
    }

    /// `cargo test --release auto_mask_timing -- --ignored --nocapture`: what a dab costs with each
    /// auto-mask on, on a mesh bumpy enough that hollows and ridges are everywhere (a plain ball
    /// has none, so there the measure runs but nothing passes it). Level from `BARRO_BENCH`, default 9.
    #[test]
    #[ignore]
    fn auto_mask_timing() {
        let level = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(9);
        let mut m = SculptMesh::icosphere(level, 1.0);
        for p in m.pos.iter_mut() {
            let q = *p * 9.0;
            *p *= 1.0 + 0.03 * (q.x.sin() * q.y.cos() + q.z.sin());
        }
        let all: Vec<u32> = (0..m.pos.len() as u32).collect();
        m.refresh_normals(&all);
        m.refit(&(0..m.pages.len()).collect::<Vec<_>>(), &all);
        for (name, auto) in [
            ("off", Auto::default()),
            ("backface", Auto { backface: true, curve: Curve::Off }),
            ("cavity", Auto { backface: false, curve: Curve::Cavity }),
            ("peaks", Auto { backface: false, curve: Curve::Peaks }),
            ("backface+cavity", Auto { backface: true, curve: Curve::Cavity }),
        ] {
            let mut times = Vec::new();
            let mut moved = 0;
            for _ in 0..15 {
                let mut s = Stroke::begin(Tool::Inflate, &m, Before::default());
                s.auto_mask(auto, &m);
                let mut d = Dirty::default();
                d.begin(m.pos.len());
                let at = Vec3::new(0.0, 0.0, 1.0);
                let started = std::time::Instant::now();
                s.dab(&mut m, Dab { centre: at, radius: 0.25, strength: 0.0, invert: false }, false, &mut d);
                times.push(started.elapsed().as_secs_f32() * 1000.0);
                moved = d.moved.len();
            }
            times.sort_by(f32::total_cmp);
            eprintln!("{name:>16}: dab median {:.2} ms, {moved} vertices passed", times[times.len() / 2]);
        }
    }
}
