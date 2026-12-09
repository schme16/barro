//! The window's side of the Tube, the Lathe and Trace: what a press, a drag and a let go in the view do while one is in hand, the panel with their
//! settings, the worker that builds the surface, the preview drawn over the model while the curve is edited, and the new object **Make it
//! clay** adds.
//!
//! The curve editing is shared (`curvetool.rs`); only where a point may go differs (a tube's on the clay or in the air, a lathe's in the plane
//! of its outline). The surface is built from the curve and the settings alone, never from the model, so a build is a few milliseconds
//! and the preview follows a point being dragged on every frame. It rides the same path the extract's preview does: the mesh a worker built
//! is sent to the card a slice a frame as a parked object that belongs to no one, and drawn last, tinted and see-through; two ids take turns
//! so the old one stays on screen until the new one is whole. A change that comes while a build is under way waits for it, and the next
//! build starts from the curve as it is by then.

use crate::theme::Menus as _;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use egui::{Align2, Context, Pos2, Rect, RichText};
use glam::{Affine3A, Vec3};

use super::BarroApp;
use crate::keymap::Action;
use super::levels::{pool, short_count};
use crate::brush::Tool;
use crate::curve::CurvePt;
use crate::curvetool::{Edit, Hooks};
use crate::io::snapshot::PageCache;
use crate::lathe;
use crate::mesh::SculptMesh;
use crate::renderer::STREAM_BYTES;
use crate::rings::{End, Profile, Solid};
use crate::symmetry::Axis;
use crate::theme::{self, pal};
use crate::trace;
use crate::tube;

/// What **Make it clay** does with the clay in hand, beside making the new object.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum With {
    /// Left beside it, an object of its own.
    Beside,
    /// Joined on (the Boolean tool's join).
    Join,
    /// Taken out of it (Subtract): a groove, a hole, a notch.
    Cut,
    /// The clay outside it taken away (Intersect): a lathe turns the model down to its profile, a trace saws round its outline.
    Trim,
}

impl With {
    pub const ALL: [With; 4] = [With::Beside, With::Join, With::Cut, With::Trim];

    pub fn name(self) -> &'static str {
        match self {
            With::Beside => "Beside it",
            With::Join => "Join",
            With::Cut => "Cut out",
            With::Trim => "Trim to it",
        }
    }

    pub fn tip(self) -> &'static str {
        match self {
            With::Beside => "Add it as an object of its own, next to the model. The clay you are sculpting isn't touched",
            With::Join => "Join it to the clay you are sculpting (the Boolean tool's join), so it becomes part of the model",
            With::Cut => "Take it out of the clay you are sculpting (the Boolean tool's subtract): a groove, a hole, a notch. It is used up",
            With::Trim => "Keep only the clay inside it and cut the rest away (the Boolean tool's intersect): a lathe turns the model down to its profile, a trace saws round its outline. It is used up",
        }
    }

    /// The Boolean tool's operation, for all but Beside.
    pub fn op(self) -> Option<crate::boolean::Op> {
        use crate::boolean::Op;
        match self {
            With::Beside => None,
            With::Join => Some(Op::Join),
            With::Cut => Some(Op::Subtract),
            With::Trim => Some(Op::Intersect),
        }
    }

    /// Cuts or trims, so what is made has to be a closed solid and is a tool rather than clay.
    pub fn takes_away(self) -> bool {
        matches!(self, With::Cut | With::Trim)
    }
}

/// The two ids the preview takes turns in on the card (the extract's are the two above these).
const PREVIEW_IDS: [u64; 2] = [u64::MAX - 3, u64::MAX - 2];

/// How near a point has to be to a mirror plane, or the lathe's axis, to be put on it, in points of the view.
const SNAP_PX: f32 = 10.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Tube,
    Lathe,
    Trace,
}

/// Where the lathe's outline is drawn: the plane that holds the axis, in the object's own space. `radial` runs across the view,
/// `axis` along the spin, and `origin` is on the axis.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Plane {
    pub origin: Vec3,
    pub axis: Vec3,
    pub radial: Vec3,
}

impl Plane {
    pub fn normal(&self) -> Vec3 {
        self.axis.cross(self.radial).normalize_or(Vec3::Z)
    }

    /// The matrix that takes a surface spun about Y through the origin to this axis.
    pub fn frame(&self) -> Affine3A {
        Affine3A::from_cols(self.radial.into(), self.axis.into(), self.radial.cross(self.axis).into(), self.origin.into())
    }

    /// A point of the plane as the outline sees it: how far from the axis (across), and how far along it.
    pub fn local(&self, p: Vec3) -> Vec3 {
        let d = p - self.origin;
        Vec3::new(d.dot(self.radial), d.dot(self.axis), 0.0)
    }

    /// The plane that holds `axis` and faces `back` (the way to the camera) as nearly as it can, with `right` as the way across.
    pub fn facing(origin: Vec3, axis: Vec3, back: Vec3, right: Vec3, up: Vec3) -> Plane {
        let mut n = back - axis * back.dot(axis);
        if n.length_squared() < 1e-4 {
            n = up - axis * up.dot(axis);
        }
        if n.length_squared() < 1e-4 {
            n = axis.any_orthonormal_vector();
        }
        let n = n.normalize();
        let mut radial = axis.cross(n).normalize();
        if radial.dot(right + up * 0.01) < 0.0 {
            radial = -radial;
        }
        Plane { origin, axis, radial }
    }
}

/// What a build makes, and all it needs to: the same spec gives the same surface.
#[derive(Clone, PartialEq, Debug)]
pub enum Spec {
    Tube { pts: Vec<CurvePt>, params: tube::Params, copies: Vec<Affine3A> },
    Lathe { outline: Vec<CurvePt>, params: lathe::Params, plane: Plane },
    /// The outline is in the plane's own `x` (across) and `y` (up); the slab is built about z = 0 and the plane's frame takes it there.
    Trace { outline: Vec<CurvePt>, params: trace::Params, plane: Plane },
}

impl Spec {
    /// The surface, or why there isn't one.
    pub fn solid(&self) -> Result<Solid, String> {
        match self {
            Spec::Tube { pts, params, copies } => Ok(tube::build(pts, params)?.with_copies(copies)),
            Spec::Lathe { outline, params, plane } => Ok(placed(lathe::build(outline, params)?, plane)),
            Spec::Trace { outline, params, plane } => Ok(placed(trace::build(outline, params)?, plane)),
        }
    }
}

/// How many points a curve of this kind needs before it is anything: a trace has to go round.
fn least(kind: Kind) -> usize {
    if kind == Kind::Trace { 3 } else { 2 }
}

/// A surface built about the origin, taken to `plane`.
fn placed(mut s: Solid, plane: &Plane) -> Solid {
    let m = plane.frame();
    for p in &mut s.pos {
        *p = m.transform_point3(*p);
    }
    s
}

/// A surface a worker built, as a mesh the card can take.
pub struct Built {
    mesh: SculptMesh,
    pos_cache: PageCache<Vec3>,
    spec: Spec,
    tris: usize,
    worker_ms: f32,
}

struct Job {
    rx: Receiver<Result<Built, String>>,
}

impl Built {
    #[cfg(test)]
    pub fn tris_len(&self) -> usize {
        self.tris
    }
}

/// What a build took, for the bench and the panel.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub tris: usize,
    pub worker_ms: f32,
}

/// Builds on a worker; a panic in it doesn't take the window down.
fn spawn_build(spec: Spec, ctx: &Context) -> Job {
    let ctx = ctx.clone();
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| build(spec)));
        let done = done.unwrap_or_else(|_| Err("something went wrong inside Barro while doing this".to_string()));
        let _ = tx.send(done);
        ctx.request_repaint();
    });
    Job { rx }
}

/// The whole build: the surface, then the mesh made of it. (The bench and the tests time this.)
pub fn build(spec: Spec) -> Result<Built, String> {
    let t = Instant::now();
    let solid = spec.solid()?;
    let tris = solid.tris.len();
    let (mesh, pos_cache) = pool().install(|| {
        let mesh = SculptMesh::new(solid.pos, solid.tris);
        let pos_cache = PageCache::build(&mesh.pos);
        (mesh, pos_cache)
    });
    Ok(Built { mesh, pos_cache, spec, tris, worker_ms: t.elapsed().as_secs_f32() * 1000.0 })
}

pub struct Curve {
    pub tube: Edit,
    pub lathe: Edit,
    /// Trace's outline, always a ring. Its look's `radius` is the slab's thickness and `round` how far in its edge rounds over.
    pub trace: Edit,
    /// The plane Trace's outline is drawn in: square to the view as it was when the first point went down, through the model's middle.
    pub trace_plane: Option<Plane>,
    /// The Radius slider moves every point of the tube together (the pen's swell kept); off, a picked point has a radius of its own.
    pub lock_radius: bool,
    /// How far off the clay a point put on it sits, in radii.
    pub lift: f32,
    /// Make the copies the symmetry would too.
    pub mirror: bool,
    pub axis: Axis,
    /// A tube's radius follows how hard the pen presses while a curve is drawn.
    pub pen_radius: bool,
    /// What **Make it clay** does with the clay in hand: leaves the new object beside it, joins it on, cuts it out, or trims the clay to
    /// it; and whether the seam is the smooth blend.
    pub with: With,
    pub blend: bool,
    /// Trace's slab goes all the way through the model when it cuts or trims, like a bandsaw, whatever Thickness says.
    pub through: bool,
    pub plane: Option<Plane>,
    job: Option<Job>,
    asked: Option<Spec>,
    staged: Option<(u64, Built, bool)>,
    shown: Option<(u64, Built)>,
    clear_card: bool,
    problem: Option<String>,
    pub last: Option<Timing>,
    /// **Make it clay** was pressed and what it asked for isn't built yet.
    making: Option<Job>,
    /// Whether the panel is on the pointer, so a press on it isn't a point.
    pub over: bool,
    ids: [Option<egui::Id>; 3],
    /// The object the points were drawn for (they are in its own space, so another object can't have them).
    owner: u64,
    /// The curve the last **Make it clay** made, kept so undoing the new object's coming in puts it back in hand to go on editing.
    made: Option<Made>,
}

/// A curve made clay, as it was, and the object it became.
struct Made {
    /// The new object.
    object: u64,
    /// The object the points were drawn for.
    owner: u64,
    kind: Kind,
    edit: Edit,
    plane: Option<Plane>,
    /// It was joined to the clay in hand, cut out of it or trimmed it to it: a step of that object's after the new one came in.
    joined: bool,
    /// The curve as it was put back, while it is back in hand (a redo leaves it be once it has been changed); none while it is clay.
    back: Option<crate::curvetool::State>,
}

impl Default for Curve {
    fn default() -> Curve {
        Curve {
            tube: Edit::default(),
            lathe: Edit::default(),
            trace: {
                let mut e = Edit::default();
                e.closed = true;
                e.look = crate::curvetool::Look { radius: 0.12, round: 0.04, detail: 256, ..Default::default() };
                e
            },
            trace_plane: None,
            lock_radius: true,
            lift: 0.0,
            mirror: false,
            axis: Axis::Y,
            pen_radius: true,
            with: With::Beside,
            blend: false,
            through: true,
            plane: None,
            job: None,
            asked: None,
            staged: None,
            shown: None,
            clear_card: false,
            problem: None,
            last: None,
            making: None,
            over: false,
            ids: [None; 3],
            owner: 0,
            made: None,
        }
    }
}

impl Curve {
    pub fn kind_of(tool: Tool) -> Option<Kind> {
        match tool {
            Tool::Tube => Some(Kind::Tube),
            Tool::Lathe => Some(Kind::Lathe),
            Tool::Trace => Some(Kind::Trace),
            _ => None,
        }
    }

    pub fn edit(&self, kind: Kind) -> &Edit {
        match kind {
            Kind::Tube => &self.tube,
            Kind::Lathe => &self.lathe,
            Kind::Trace => &self.trace,
        }
    }

    pub fn edit_mut(&mut self, kind: Kind) -> &mut Edit {
        match kind {
            Kind::Tube => &mut self.tube,
            Kind::Lathe => &mut self.lathe,
            Kind::Trace => &mut self.trace,
        }
    }

    pub fn dragging(&self) -> bool {
        self.tube.dragging() || self.lathe.dragging() || self.trace.dragging()
    }

    /// Why the tube the curve asks for can't be built, once the build has been tried (a recipe waits for the preview and would wait for ever).
    pub fn failed(&self) -> Option<&str> {
        if self.job.is_some() || self.staged.is_some() { None } else { self.problem.as_deref() }
    }

    /// Make it clay was pressed and the tube it asks for is being built.
    pub fn making(&self) -> bool {
        self.making.is_some()
    }

    /// Puts the card's preview away (and the unfinished one with it).
    pub fn put_away(&mut self) {
        self.job = None;
        self.asked = None;
        self.shown = None;
        self.staged = None;
        // Even with nothing of ours recorded as shown (Make it clay takes the preview's mesh) the card may still hold the preview.
        self.clear_card = true;
    }

    /// The tube a worker would build now, if there are points enough.
    pub fn tube_spec(&self, copies: Vec<Affine3A>, up: Vec3) -> Option<Spec> {
        // A lens lies on the clay it was drawn on: its thin way is along the way the clay faced where the stroke began.
        let up = match (self.tube.look.profile, self.tube.lay, self.tube.pts.as_slice()) {
            (Profile::Lens, Some(n), [a, b, ..]) => tube::laid_up(a.p, b.p, n, up),
            _ => up,
        };
        (self.tube.pts.len() >= 2).then(|| Spec::Tube { pts: self.tube.pts.clone(), params: tube::Params { profile: self.tube.look.profile, detail: self.tube.look.detail, start: self.tube.look.start, end: self.tube.look.end, up, closed: self.tube.closed(), taper: self.tube.look.taper }, copies })
    }

    /// The lathe a worker would build now, if there are points enough.
    pub fn lathe_spec(&self) -> Option<Spec> {
        let plane = self.plane?;
        (self.lathe.pts.len() >= 2).then(|| {
            let outline = self.lathe.pts.iter().map(|c| CurvePt { p: plane.local(c.p), radius: 0.0, twist: 0.0, ..*c }).collect();
            // What cuts or trims has to be closed, so its ends are capped whatever the panel says.
            let close_ends = self.lathe.look.close_ends || self.with.takes_away();
            Spec::Lathe { outline, params: lathe::Params { segments: self.lathe.look.segments, close_ends, sweep: self.lathe.look.sweep.to_radians() }, plane }
        })
    }

    /// The slab a worker would build now, if the outline goes round three points or more. `scale` is the scene's size (`curve_scale`);
    /// `depth`, how thick a slab has to be to go right through the model, is the thickness when it cuts or trims all the way through.
    pub fn trace_spec(&self, scale: f32, depth: f32) -> Option<Spec> {
        let plane = self.trace_plane?;
        (self.trace.pts.len() >= 3).then(|| {
            let outline = self.trace.pts.iter().map(|c| CurvePt { p: plane.local(c.p), radius: 0.0, twist: 0.0, ..*c }).collect();
            let look = &self.trace.look;
            let thickness = if self.bandsaw() { depth } else { look.radius * scale };
            // A rounded or puffed slab is thin at its edges, so it wouldn't go through: through is straight-sided.
            Spec::Trace { outline, params: trace::Params { thickness, round: look.round * scale, detail: look.detail, puff: look.puff, straight: self.bandsaw() }, plane }
        })
    }

    /// Trace cuts or trims all the way through the model.
    pub fn bandsaw(&self) -> bool {
        self.through && self.with.takes_away()
    }

    /// Forgets the plane a curve of this kind was drawn in, so the next one is drawn square to the view as it is then.
    pub fn forget_plane(&mut self, kind: Kind) {
        match kind {
            Kind::Lathe => self.plane = None,
            Kind::Trace => self.trace_plane = None,
            Kind::Tube => {}
        }
    }
}

impl BarroApp {
    /// Whether the preview on the card is the whole of what the curve asks for.
    pub(super) fn curve_settled(&self) -> bool {
        self.curve.job.is_none() && self.curve.staged.is_none() && self.curve.making.is_none() && self.curve.shown.as_ref().is_some_and(|(_, b)| self.curve_kind().and_then(|k| self.curve_spec(k)).as_ref() == Some(&b.spec))
    }

    /// Which of the two is in hand.
    pub(super) fn curve_kind(&self) -> Option<Kind> {
        Curve::kind_of(self.tool)
    }

    /// The scene's size in the active object's own units: half the longest side of the box round every object (a unit sphere is 1). It is the
    /// scene's and not the object's, so a tube made after a tube is as thick as the first one was.
    fn curve_scale(&self) -> f32 {
        let b = self.scene_bounds();
        let size = (b.max - b.min).max_element() * 0.5;
        (size / self.object.matrix3.x_axis.length().max(1e-6)).max(1e-4)
    }

    /// How thick Trace's slab has to be to go right through the model from its plane: twice as far as the model's box reaches from the
    /// plane either way, and a twentieth more. Only what reaches across the model, since every row of the slab's sides is triangles.
    fn through_depth(&self) -> f32 {
        let b = self.mesh.bounds();
        let (n, half) = (self.curve.trace_plane.map_or(Vec3::Z, |p| p.normal()), (b.max - b.min) * 0.5);
        let off = self.curve.trace_plane.map_or(0.0, |p| (b.centre() - p.origin).dot(n).abs());
        ((n.abs().dot(half) + off) * 2.1).max(1e-3)
    }

    /// The lathe's plane as the camera sees the axis now.
    fn lathe_plane_now(&self) -> Plane {
        let cam = self.ocam();
        let right = cam.rot * Vec3::X;
        let up = cam.rot * Vec3::Y;
        let origin = self.mesh.bounds().centre();
        Plane::facing(origin, self.curve.axis.dir(), -cam.forward(), right, up)
    }

    /// Trace's plane as the camera is now: square to the view through the middle of the model, across the view and up it.
    fn trace_plane_now(&self) -> Plane {
        let cam = self.ocam();
        Plane { origin: self.mesh.bounds().centre(), axis: (cam.rot * Vec3::Y).normalize(), radial: (cam.rot * Vec3::X).normalize() }
    }

    /// Where the clay is under a point of the view, and which way it faces (towards the camera).
    fn clay_under(&self, rect: Rect, p: Pos2) -> Option<(Vec3, Vec3)> {
        let (o, d) = self.ray(rect, p);
        if !self.objs.reachable(self.objs.active) {
            return None;
        }
        let scale = self.object.matrix3.x_axis.length();
        let (t, tri) = self.mesh.raycast(o, d)?;
        if self.objs.many() {
            let (wo, wd) = self.world_ray(rect, p);
            if self.covered_by_other(wo, wd, t * scale) {
                return None;
            }
        }
        let tri = self.mesh.tris[tri as usize];
        let (a, b, c) = (self.mesh.pos[tri[0] as usize], self.mesh.pos[tri[1] as usize], self.mesh.pos[tri[2] as usize]);
        let mut n = (b - a).cross(c - a).try_normalize().unwrap_or(-d);
        if n.dot(d) > 0.0 {
            n = -n;
        }
        Some((o + d * t, n))
    }

    /// Runs `f` on the editor in hand, with what it needs to know about the view. The editor is taken out of the window for the time, so the
    /// closures can look at the model.
    fn with_curve_hooks<R>(&mut self, rect: Rect, kind: Kind, f: impl FnOnce(&mut Edit, &Hooks) -> R) -> R {
        // With nothing drawn the lathe's plane follows the camera; once there are points it stays where they are.
        if kind == Kind::Lathe && (self.curve.plane.is_none() || self.curve.lathe.is_empty()) {
            self.curve.plane = Some(self.lathe_plane_now());
        }
        if kind == Kind::Trace && (self.curve.trace_plane.is_none() || self.curve.trace.is_empty()) {
            self.curve.trace_plane = Some(self.trace_plane_now());
        }
        // The Radius slider is read before the editor is taken out: after, the window holds an empty one with the default radius.
        let radius = self.curve.edit(kind).look.radius * self.curve_scale();
        let mut edit = std::mem::take(self.curve.edit_mut(kind));
        let cam = self.ocam();
        let planes: Vec<(Axis, Vec3, Vec3)> = if kind == Kind::Tube { self.sym.planes_in(self.object) } else { Vec::new() };
        let plane = match kind {
            Kind::Lathe => self.curve.plane,
            Kind::Trace => self.curve.trace_plane,
            Kind::Tube => None,
        };
        // Only the lathe's axis pulls points onto it: a trace goes where it is drawn.
        let axis_snap = kind == Kind::Lathe;
        let per_px = |p: Vec3| cam.world_per_point(cam.depth_of(p), rect.height());
        let snap = |p: Vec3| -> Vec3 {
            let reach = SNAP_PX * per_px(p);
            if let Some(pl) = plane {
                if !axis_snap {
                    return p;
                }
                let across = (p - pl.origin).dot(pl.radial);
                return if across.abs() < reach { p - pl.radial * across } else { p };
            }
            let mut p = p;
            for (_, at, n) in &planes {
                let off = (p - *at).dot(*n);
                if off.abs() < reach {
                    p -= *n * off;
                }
            }
            p
        };
        let ray = |p: Pos2| self.ray(rect, p);
        let project = |p: Vec3| crate::sym_ui::to_screen(&cam, rect, p);
        let hit = |p: Pos2| self.clay_under(rect, p);
        let hooks = Hooks {
            rect,
            ray: &ray,
            project: &project,
            hit: &hit,
            forward: cam.forward(),
            right: cam.rot * Vec3::X,
            pivot: self.mesh.bounds().centre(),
            snap: &snap,
            plane: plane.map(|p| (p.origin, p.normal())),
            radius,
            lift: self.curve.lift,
            size: if kind == Kind::Tube && self.curve.pen_radius { self.pen_share() } else { 1.0 },
        };
        let out = f(&mut edit, &hooks);
        *self.curve.edit_mut(kind) = edit;
        out
    }

    /// How hard the pen is pressing, as a share of a full radius (1 for a mouse, or a pen that isn't down); never under a tenth, so a
    /// light touch still draws a thin tube. It follows the pen's size curve when that is on, and its strength curve when it isn't.
    fn pen_share(&self) -> f32 {
        let r = self.current();
        (if self.prefs.size_on { r.size } else { r.strength }).clamp(0.1, 1.0)
    }

    /// A press in the view while the Tube or the Lathe is in hand.
    pub(super) fn curve_press(&mut self, rect: Rect, p: Pos2, ctrl: bool, alt: bool) {
        let Some(kind) = self.curve_kind() else { return };
        self.with_curve_hooks(rect, kind, |e, h| e.press(h, p, ctrl, alt));
    }

    /// The pointer moves, or lets go, in the view with the button down.
    pub(super) fn curve_drag(&mut self, rect: Rect, p: Pos2, down: bool) {
        let Some(kind) = self.curve_kind() else { return };
        if !self.curve.edit(kind).dragging() {
            return;
        }
        if down {
            self.with_curve_hooks(rect, kind, |e, h| e.drag_to(h, p));
        } else {
            let changed = self.with_curve_hooks(rect, kind, |e, h| e.release(h));
            if changed {
                self.sync_radius_to_pick(kind);
            }
        }
    }

    /// A picked point's radius is the one new points get (with the radius unlocked: locked, the slider is the whole tube's).
    fn sync_radius_to_pick(&mut self, kind: Kind) {
        let (scale, lock) = (self.curve_scale(), self.curve.lock_radius);
        let e = self.curve.edit_mut(kind);
        if kind == Kind::Tube && !lock && let Some(r) = e.sel.and_then(|i| e.pts.get(i)).map(|c| c.radius) {
            e.look.radius = (r / scale).clamp(0.001, 0.5);
        }
    }

    /// Ctrl+Z and Ctrl+Shift+Z while one is in hand undo and redo the curve's points. False when there's nothing of the curve's to undo.
    pub(super) fn curve_undo(&mut self, redo: bool) -> bool {
        let Some(kind) = self.curve_kind() else { return false };
        let e = self.curve.edit_mut(kind);
        if redo { e.redo() } else { e.undo() }
    }

    /// The keys that belong to the curve: Delete takes the picked point away, Enter makes it clay.
    pub(super) fn curve_keys(&mut self, ctx: &Context) {
        let Some(kind) = self.curve_kind() else { return };
        let (del, enter) = (self.keys.fired(ctx, Action::CurveDelete), self.keys.fired(ctx, Action::CurveMake));
        if del {
            self.curve.edit_mut(kind).remove_selected();
        }
        if enter {
            self.curve_make(ctx);
        }
    }

    /// The curve and its points over the view.
    pub(super) fn curve_paint(&mut self, ui: &egui::Ui, rect: Rect, hover: Option<Pos2>) {
        let Some(kind) = self.curve_kind() else { return };
        if hover.is_some() && !(self.brushes.over || self.objpanel.over || self.curve.over) && self.nav.is_none() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        let painter = ui.painter().clone();
        let axis_line = (kind == Kind::Lathe).then(|| self.curve.plane).flatten();
        let scale = self.curve_scale();
        self.with_curve_hooks(rect, kind, |e, h| {
            if let Some(pl) = axis_line {
                let (a, b) = ((h.project)(pl.origin - pl.axis * scale * 2.0), (h.project)(pl.origin + pl.axis * scale * 2.0));
                if let (Some(a), Some(b)) = (a, b) {
                    painter.with_clip_rect(rect).add(egui::Shape::dashed_line(&[a, b], egui::Stroke::new(1.0, pal().accent.gamma_multiply(0.9)), 6.0, 4.0));
                }
            }
            e.paint(&painter, h);
        });
    }

    /// What is to be built now, from the points and the settings.
    fn curve_spec(&self, kind: Kind) -> Option<Spec> {
        match kind {
            Kind::Tube => {
                let copies = if self.curve.mirror { self.sym.copies_in(self.object) } else { vec![Affine3A::IDENTITY] };
                self.curve.tube_spec(copies, Vec3::Y)
            }
            Kind::Lathe => self.curve.lathe_spec(),
            Kind::Trace => self.curve.trace_spec(self.curve_scale(), self.through_depth()),
        }
    }

    /// Once a frame: collects a finished build, starts the next if the curve moved on, and draws the panel.
    pub(super) fn curve_frame(&mut self, ctx: &Context) {
        // The points are in the space of the object they were drawn for: another object starts a new curve.
        let owner = self.objs.current().id;
        if self.curve.owner != owner {
            if self.curve.owner != 0 {
                self.curve.tube.reset();
                self.curve.lathe.reset();
                self.curve.trace.reset();
                self.curve.plane = None;
                self.curve.trace_plane = None;
            }
            self.curve.owner = owner;
        }
        let Some(kind) = self.curve_kind() else {
            // Another tool: the preview goes (the curve itself stays, to come back to).
            if self.curve.shown.is_some() || self.curve.staged.is_some() || self.curve.job.is_some() {
                self.curve.put_away();
            }
            self.curve.over = false;
            return;
        };
        if self.extract.open {
            self.extract.close();
        }
        // A trace is always a ring (a reset or an undo can't open it).
        self.curve.trace.closed = true;
        self.curve_collect(ctx);
        let spec = self.curve_spec(kind);
        match spec {
            None => {
                self.curve.problem = None;
                if self.curve.shown.is_some() || self.curve.staged.is_some() {
                    self.curve.put_away();
                }
            }
            Some(spec) => {
                if self.curve.job.is_none() && self.curve.asked.as_ref() != Some(&spec) {
                    self.curve.asked = Some(spec.clone());
                    self.curve.job = Some(spawn_build(spec, ctx));
                }
            }
        }
        self.curve_ui(ctx, kind);
    }

    fn curve_collect(&mut self, ctx: &Context) {
        if let Some(job) = &self.curve.job {
            match job.rx.try_recv() {
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(10)),
                Err(TryRecvError::Disconnected) => self.curve.job = None,
                Ok(result) => {
                    self.curve.job = None;
                    match result {
                        Ok(built) => {
                            self.curve.problem = None;
                            self.curve.last = Some(Timing { tris: built.tris, worker_ms: built.worker_ms });
                            let on = self.curve.shown.as_ref().map(|s| s.0);
                            let id = PREVIEW_IDS.into_iter().find(|&i| Some(i) != on).unwrap();
                            self.curve.staged = Some((id, built, false));
                        }
                        Err(why) => {
                            // Nothing to show at these settings: the old preview goes, and the reason stands until they change.
                            self.curve.problem = Some(why);
                            self.curve.staged = None;
                            if self.curve.shown.take().is_some() {
                                self.curve.clear_card = true;
                            }
                        }
                    }
                    ctx.request_repaint();
                }
            }
        }
        if let Some(job) = &self.curve.making {
            match job.rx.try_recv() {
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(10)),
                Err(TryRecvError::Disconnected) => self.curve.making = None,
                Ok(result) => {
                    self.curve.making = None;
                    match result {
                        Ok(built) => self.curve_add(built, ctx),
                        Err(why) => self.files.problem = Some(format!("Couldn't make it: {why}.")),
                    }
                }
            }
        }
    }

    /// **Make it clay**: the preview's own mesh when it is the one the curve asks for, else a build on a worker.
    pub(super) fn curve_make(&mut self, ctx: &Context) {
        let Some(kind) = self.curve_kind() else { return };
        let Some(spec) = self.curve_spec(kind) else { return };
        if self.curve.making.is_some() || self.curve.problem.is_some() {
            return;
        }
        if self.curve.staged.is_none() && let Some((_, b)) = self.curve.shown.take_if(|(_, b)| b.spec == spec) {
            self.curve_add(b, ctx);
            return;
        }
        self.curve.making = Some(spawn_build(spec, ctx));
    }

    /// The surface joins the scene as an object after the one in hand (placed as it is), and becomes the one in hand once the card has it.
    fn curve_add(&mut self, built: Built, ctx: &Context) {
        let Built { mesh, pos_cache, tris, spec, .. } = built;
        let (name, kind) = match spec {
            Spec::Tube { .. } => ("Tube", Kind::Tube),
            Spec::Lathe { .. } => ("Lathe", Kind::Lathe),
            Spec::Trace { .. } => ("Trace", Kind::Trace),
        };
        // How wide a smooth join's blend is: a little over half the thickest the tube gets (the lathe's, a twentieth of its reach).
        let reach = match &spec {
            Spec::Tube { pts, .. } => pts.iter().map(|c| c.radius).fold(0.0f32, f32::max) * 0.6,
            Spec::Lathe { outline, .. } => lathe::widest(outline) * 0.05,
            Spec::Trace { params, .. } => params.thickness * 0.3,
        };
        // Whether the clay in hand can be joined to, asked before the new object comes in.
        let held = self.objs.why_not();
        let slot = self.new_slot(mesh, pos_cache);
        let at = self.objs.add(name, slot);
        self.objs.list[at].transform = self.object;
        let id = self.objs.list[at].id;
        // Its coming in is a step of the scene's undo; a join is a step of the model's after it, so undo takes the join back
        // and then the tube.
        let before = self.pick_now();
        self.note_added(vec![id], before);
        let (with, blend) = (self.curve.with, self.curve.blend);
        // A join, cut or trim changes the clay in hand, so it has to be one that can be changed (it may have been hidden to trace a
        // picture behind it).
        let joined = match (with.op(), held) {
            (None, _) => Err(""),
            (Some(_), Some(why)) => Err(why),
            (Some(op), None) => self.boolean_with(ctx, id, op, blend.then_some(reach)),
        };
        let doing = match with {
            With::Beside | With::Join => "join",
            With::Cut => "cut",
            With::Trim => "trim to",
        };
        match joined {
            Ok(()) => self.files.say(match with {
                With::Cut => format!("Made {} triangles and cutting them out of the model", short_count(tris)),
                With::Trim => format!("Made {} triangles and trimming the model to them", short_count(tris)),
                _ => format!("Made {} triangles and joining them to the model", short_count(tris)),
            }),
            Err(why) => {
                self.pending = Some(id);
                if with.op().is_some() {
                    self.files.say(format!("Made {} triangles as {}, but couldn't {doing} it: {}", short_count(tris), self.objs.list[at].name, why.to_lowercase()));
                } else {
                    self.files.say(format!("Made {} triangles as {}", short_count(tris), self.objs.list[at].name));
                }
            }
        }
        self.files.changed();
        // The curve is kept with the object it became, for an undo to put back (`curve_unmake`).
        let look = self.curve.edit(kind).look;
        let edit = std::mem::replace(self.curve.edit_mut(kind), Edit::with_look(look)).rested();
        let plane = match kind {
            Kind::Lathe => self.curve.plane,
            Kind::Trace => self.curve.trace_plane,
            Kind::Tube => None,
        };
        self.curve.made = Some(Made { object: id, owner: self.curve.owner, kind, edit, plane, joined: joined.is_ok() && with.op().is_some(), back: None });
        self.curve.forget_plane(kind);
        self.curve.put_away();
        self.tool = Tool::Draw;
    }

    /// The new object made from a curve went out with an undo: the curve comes back in hand as it was, its own undo with it, to go
    /// on editing. Not if another curve of the kind is being drawn, or the clay it was drawn for isn't the one in hand.
    pub(super) fn curve_unmake(&mut self, objects: &[u64]) {
        let owner = self.objs.current().id;
        let Some(m) = self.curve.made.as_mut().filter(|m| objects.contains(&m.object) && m.back.is_none() && m.owner == owner) else { return };
        let kind = m.kind;
        let e = match kind {
            Kind::Tube => &mut self.curve.tube,
            Kind::Lathe => &mut self.curve.lathe,
            Kind::Trace => &mut self.curve.trace,
        };
        if !e.pts.is_empty() {
            return;
        }
        let look = e.look;
        *e = std::mem::replace(&mut m.edit, Edit::with_look(look));
        m.back = Some(e.state());
        match kind {
            Kind::Lathe => self.curve.plane = m.plane,
            Kind::Trace => self.curve.trace_plane = m.plane,
            Kind::Tube => {}
        }
        self.curve.owner = owner;
        self.tool = match kind {
            Kind::Tube => Tool::Tube,
            Kind::Lathe => Tool::Lathe,
            Kind::Trace => Tool::Trace,
        };
    }

    /// The object comes back with a redo: the curve goes back to being clay, as **Make it clay** left it, unless it was changed after the
    /// undo put it back (then it stays in hand as it is).
    pub(super) fn curve_remake(&mut self, objects: &[u64]) {
        let Some(m) = self.curve.made.as_mut().filter(|m| objects.contains(&m.object)) else { return };
        let Some(back) = m.back.take() else { return };
        let kind = m.kind;
        let e = match kind {
            Kind::Tube => &mut self.curve.tube,
            Kind::Lathe => &mut self.curve.lathe,
            Kind::Trace => &mut self.curve.trace,
        };
        if back.differs(e) {
            self.curve.made = None;
            return;
        }
        let look = e.look;
        m.edit = std::mem::replace(e, Edit::with_look(look)).rested();
        self.curve.forget_plane(kind);
        self.curve.put_away();
        if Curve::kind_of(self.tool) == Some(kind) {
            self.tool = Tool::Draw;
        }
    }

    /// The clay a curve was joined to (or cut out of, or trimmed to) and the object it became, while that object is clay: undoing the
    /// join goes on to take the object out too, and redoing its coming in goes on to the join, so one press takes it all the way.
    pub(super) fn curve_made_joined(&self) -> Option<(u64, u64)> {
        self.curve.made.as_ref().filter(|m| m.joined).map(|m| (m.owner, m.object))
    }

    /// Once a frame with the card at hand: the preview on its way goes over a slice a frame and then shows, and what is no longer wanted goes.
    pub(super) fn curve_upkeep(&mut self, rs: &eframe::egui_wgpu::RenderState, ctx: &Context) {
        let Some(r) = self.renderer.as_mut() else { return };
        let model = glam::Mat4::from(self.object);
        let cv = &mut self.curve;
        if std::mem::take(&mut cv.clear_card) {
            // The extract's preview may be up; only ours goes.
            if r.preview.is_some_and(|(id, _)| PREVIEW_IDS.contains(&id)) {
                r.preview = None;
            }
            for id in PREVIEW_IDS {
                r.forget(id);
            }
            self.drawn = None;
        }
        if let Some((id, built, started)) = &mut cv.staged {
            if !std::mem::replace(started, true) {
                r.park_stream(&rs.device, *id, &built.mesh);
            }
            if r.pump_parked(&rs.device, &rs.queue, *id, &built.mesh, STREAM_BYTES) {
                let (id, built, _) = cv.staged.take().unwrap();
                let old = cv.shown.replace((id, built));
                r.preview = Some((id, model));
                if let Some((old, _)) = old {
                    r.forget(old);
                }
                self.drawn = None;
            } else {
                ctx.request_repaint();
            }
        }
        // The preview sits where the object does, which a gizmo may be moving.
        if let Some((id, at)) = r.preview.as_mut() {
            if PREVIEW_IDS.contains(id) && *at != model {
                *at = model;
                self.drawn = None;
            }
        }
        // A new scene took every parked buffer, ours with them.
        if let Some(id) = cv.shown.as_ref().map(|s| s.0) {
            if !r.knows(id) {
                cv.shown = None;
                cv.asked = None;
                if r.preview.is_some_and(|(p, _)| p == id) {
                    r.preview = None;
                }
            }
        }
    }

    fn curve_ui(&mut self, ctx: &Context, kind: Kind) {
        let p = pal();
        let scale = self.curve_scale();
        let sym_on = self.sym.is_on();
        let mut make = false;
        let mut start_again = false;
        let mut new_axis: Option<Axis> = None;
        let mut undo_press: Option<bool> = None;
        let title = match kind {
            Kind::Tube => "Tube",
            Kind::Lathe => "Lathe",
            Kind::Trace => "Trace",
        };
        let id = *self.curve.ids[kind as usize].get_or_insert_with(|| egui::Id::unique("curve panel"));
        let busy = self.curve.making.is_some();
        let (problem, last) = (self.curve.problem.clone(), self.curve.last);
        let resp = egui::Window::new(title).id(id).collapsible(false).resizable(false).anchor(Align2::RIGHT_TOP, [-16.0 - crate::layout::right_in(ctx), 190.0]).show(ctx, |ui| {
            ui.set_width(290.0);
            let cv = &mut self.curve;
            let empty = cv.edit(kind).is_empty();
            let few = cv.edit(kind).pts.len() < least(kind);
            let hint = match (kind, empty, few) {
                (Kind::Tube, true, _) => "Drag on the model to draw a curve on it, or off the model to draw in the air. Click to put down points.",
                (Kind::Tube, false, true) => "Click or drag for the next point. A tube needs two.",
                (Kind::Tube, false, false) => "Drag a point to move it. Press on the curve to add one. Ctrl+click or Delete takes one away.",
                (Kind::Lathe, true, _) => "Draw the side of it: one side, from one end to the other. A point on the dashed line is on the axis, a pole.",
                (Kind::Lathe, false, true) => "Click or drag for the next point of the outline. It needs two.",
                (Kind::Lathe, false, false) => "Drag a point to move it. Press on the outline to add one. Ctrl+click or Delete takes one away.",
                (Kind::Trace, true, _) => "Draw round the shape, a picture laid on this view most often: drag to trace it, or click for each point. It closes on itself.",
                (Kind::Trace, false, true) => "Go on round the shape: drag, or click for the next point. An outline needs three.",
                (Kind::Trace, false, false) => "Drag a point to move it. Press on the outline to add one. Ctrl+click or Delete takes one away.",
            };
            ui.label(RichText::new(hint).size(11.5).color(p.text_3));
            ui.add_space(6.0);
            let sel = cv.edit(kind).sel.filter(|&i| i < cv.edit(kind).pts.len());
            // Whatever the panel changes is a step of the curve's undo (a slider held down is one step, however far it goes).
            let before = cv.edit(kind).state();
            egui::Grid::new(title).num_columns(3).spacing([8.0, 6.0]).show(ui, |ui| {
                if kind == Kind::Tube {
                    ui.label(RichText::new("Radius").color(p.text_2));
                    let mut r = cv.tube.look.radius;
                    let tip = if cv.lock_radius {
                        "How thick the tube is: every point together, new points too (a pen's swell is kept). Untick Every point to give a picked point a radius of its own"
                    } else if sel.is_some() {
                        "How thick the tube is at the picked point (new points take this too)"
                    } else {
                        "How thick the tube is, at every point; new points take it too. Pick a point to give it a radius of its own"
                    };
                    let changed = ui.add(egui::Slider::new(&mut r, 0.001..=0.5).logarithmic(true).show_value(false)).on_hover_text(tip).changed();
                    ui.label(RichText::new(format!("{:.3}", r * scale)).font(theme::mono(12.0)).color(p.text));
                    ui.end_row();
                    if changed {
                        let lock = cv.lock_radius;
                        let e = cv.edit_mut(kind);
                        let old = std::mem::replace(&mut e.look.radius, r);
                        if lock {
                            e.scale_radius(r / old.max(1e-6));
                        } else {
                            e.set_radius(r * scale);
                        }
                    }
                    ui.label("");
                    ui.checkbox(&mut cv.lock_radius, "Every point").on_hover_text("On, Radius makes the whole tube thicker or thinner, every point together. Off, it sets the picked point's radius alone");
                    ui.end_row();
                    ui.label(RichText::new("Twist").color(p.text_2));
                    let mut w = sel.map_or(0.0, |i| cv.tube.pts[i].twist.to_degrees());
                    let turned = ui.add_enabled(sel.is_some(), egui::Slider::new(&mut w, -360.0..=360.0).show_value(false)).on_hover_text("Turns the profile about the curve at the picked point (a flat tube turns over)").changed();
                    ui.label(RichText::new(format!("{:.0}\u{b0}", w)).font(theme::mono(12.0)).color(p.text));
                    ui.end_row();
                    if turned && let Some(i) = sel {
                        cv.tube.pts[i].twist = w.to_radians();
                    }
                    ui.label(RichText::new("Detail").color(p.text_2));
                    let mut d = cv.tube.look.detail as f32;
                    ui.add(egui::Slider::new(&mut d, 8.0..=128.0).logarithmic(true).show_value(false)).on_hover_text("How many points go round the thickest part. The triangles are as big everywhere else");
                    cv.tube.look.detail = d.round() as u32;
                    ui.label(RichText::new(format!("{}", cv.tube.look.detail)).font(theme::mono(12.0)).color(p.text));
                    ui.end_row();
                    ui.label(RichText::new("Lift").color(p.text_2));
                    ui.add(egui::Slider::new(&mut cv.lift, 0.0..=1.5).show_value(false)).on_hover_text("How far a point put on the clay sits above it, in radii: 0 half buries the tube, 1 lays it on top");
                    ui.label(RichText::new(format!("{:.2}", cv.lift)).font(theme::mono(12.0)).color(p.text));
                    ui.end_row();
                    ui.label(RichText::new("Taper").color(p.text_2));
                    ui.add(egui::Slider::new(&mut cv.tube.look.taper, 0.0..=1.0).show_value(false)).on_hover_text("How much the tube narrows along its length: 0 keeps it as thick as you drew it, 1 comes to a point at the end (a tuft of hair, a thorn, a tail)");
                    ui.label(RichText::new(format!("{:.0}%", cv.tube.look.taper * 100.0)).font(theme::mono(12.0)).color(p.text));
                    ui.end_row();
                } else if kind == Kind::Trace {
                    let saw = cv.bandsaw();
                    let look = &mut cv.trace.look;
                    ui.label(RichText::new("Thickness").color(p.text_2));
                    let t = ui.add_enabled(!saw, egui::Slider::new(&mut look.radius, 0.005..=1.0).logarithmic(true).show_value(false));
                    if saw { t.on_disabled_hover_text("It goes all the way through the model to cut or trim; turn All the way through off to set it") } else { t.on_hover_text("How thick the slab is, from its top to its bottom") };
                    ui.label(RichText::new(if saw { "through".to_string() } else { format!("{:.3}", look.radius * scale) }).font(theme::mono(12.0)).color(p.text));
                    ui.end_row();
                    ui.label(RichText::new("Rounding").color(p.text_2));
                    ui.add(egui::Slider::new(&mut look.round, 0.001..=1.0).logarithmic(true).show_value(false)).on_hover_text("How far in from the outline the edge rounds over before the top is flat. Small is a crisp edge; past half the shape's width it is a pillow");
                    ui.label(RichText::new(format!("{:.3}", look.round * scale)).font(theme::mono(12.0)).color(p.text));
                    ui.end_row();
                    ui.label(RichText::new("Puff").color(p.text_2));
                    let t = ui.add_enabled(!saw, egui::Slider::new(&mut look.puff, 0.0..=1.0).show_value(false));
                    if saw { t.on_disabled_hover_text("Going all the way through, the sides are straight") } else { t.on_hover_text("Blows the shape up like a balloon: 0 is the slab Rounding makes, 1 makes each part as round as it is wide, a body fat and its legs thin. With Thickness about as wide as the shape, a full puff is round all over") };
                    ui.label(RichText::new(format!("{:.2}", look.puff)).font(theme::mono(12.0)).color(p.text));
                    ui.end_row();
                    ui.label(RichText::new("Detail").color(p.text_2));
                    let mut d = look.detail as f32;
                    ui.add(egui::Slider::new(&mut d, 32.0..=1024.0).logarithmic(true).show_value(false)).on_hover_text("How many points go round the outline. The triangles inside are as big as the pieces between them");
                    look.detail = d.round() as u32;
                    ui.label(RichText::new(format!("{}", look.detail)).font(theme::mono(12.0)).color(p.text));
                    ui.end_row();
                } else {
                    ui.label(RichText::new("Segments").color(p.text_2));
                    let mut d = cv.lathe.look.segments as f32;
                    ui.add(egui::Slider::new(&mut d, 6.0..=256.0).logarithmic(true).show_value(false)).on_hover_text("How many points go round the widest ring. Narrower rings have fewer, so the triangles are even");
                    cv.lathe.look.segments = d.round() as u32;
                    ui.label(RichText::new(format!("{}", cv.lathe.look.segments)).font(theme::mono(12.0)).color(p.text));
                    ui.end_row();
                    ui.label(RichText::new("Turn").color(p.text_2));
                    ui.add(egui::Slider::new(&mut cv.lathe.look.sweep, 15.0..=360.0).show_value(false)).on_hover_text("How far round it goes: 360 is a whole turn, less is a slice of one (a wedge, a quarter pipe) with a flat face at each side");
                    ui.label(RichText::new(format!("{:.0}\u{b0}", cv.lathe.look.sweep)).font(theme::mono(12.0)).color(p.text));
                    ui.end_row();
                }
            });
            ui.add_space(4.0);
            if kind == Kind::Tube {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Profile").color(p.text_2));
                    for pr in Profile::ALL {
                        ui.selectable_value(&mut cv.tube.look.profile, pr, pr.name()).on_hover_text(pr.tip());
                    }
                });
                if ui.button("Clump of hair").on_hover_text("Sets up one stroke to be one clump of hair or fur: a lens profile that comes to a point at its end, lying on the clay you draw on, and joined to the model when you make it clay").clicked() {
                    cv.tube.look.profile = Profile::Lens;
                    cv.tube.look.taper = 1.0;
                    cv.with = With::Join;
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Start").color(p.text_2));
                    for e in End::ALL {
                        ui.selectable_value(&mut cv.tube.look.start, e, e.name());
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("End").color(p.text_2));
                    for e in End::ALL {
                        ui.selectable_value(&mut cv.tube.look.end, e, e.name());
                    }
                });
                let ring_ok = cv.tube.pts.len() >= 3;
                let tip = if ring_ok { "Join the last point back to the first, so it is a ring with no ends (a bangle, a loop of rope, a torus)" } else { "A ring needs three points" };
                ui.add_enabled(ring_ok, egui::Checkbox::new(&mut cv.tube.closed, "Close it into a ring")).on_hover_text(tip);
                let mut corner = sel.is_some_and(|i| cv.tube.pts[i].sharp);
                if ui.add_enabled(sel.is_some(), egui::Checkbox::new(&mut corner, "Corner at the picked point")).on_hover_text("A sharp turn in the tube (a bent wire, the corner of a frame) instead of a smooth bend").changed() && let Some(i) = sel {
                    cv.tube.pts[i].sharp = corner;
                }
                ui.checkbox(&mut cv.pen_radius, "Radius from pen pressure").on_hover_text("Drawing with a pen, the harder you press the thicker the tube is at that point. A mouse always draws at the Radius above");
                if sym_on {
                    ui.checkbox(&mut cv.mirror, "Make the symmetry's copies too").on_hover_text("Builds a copy of the tube for each mirror or radial copy of the symmetry. Points close to a mirror plane snap onto it");
                }
            } else if kind == Kind::Trace {
                let mut corner = sel.is_some_and(|i| cv.trace.pts[i].sharp);
                if ui.add_enabled(sel.is_some(), egui::Checkbox::new(&mut corner, "Corner at the picked point")).on_hover_text("A sharp turn in the outline (the tip of a beak, a notch) instead of a smooth bend").changed() && let Some(i) = sel {
                    cv.trace.pts[i].sharp = corner;
                }
            } else {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Axis").color(p.text_2));
                    for a in Axis::ALL {
                        if ui.selectable_label(cv.axis == a, a.name()).on_hover_text("Spin about this axis of the model").clicked() && cv.axis != a {
                            new_axis = Some(a);
                        }
                    }
                });
                if cv.with.takes_away() {
                    let mut on = true;
                    ui.add_enabled(false, egui::Checkbox::new(&mut on, "Close the ends")).on_disabled_hover_text("What cuts or trims has to be closed, so its ends are capped");
                } else {
                    ui.checkbox(&mut cv.lathe.look.close_ends, "Close the ends").on_hover_text("Cap an end that isn't on the axis with a flat disc; off, it stays open, like the mouth of a vase");
                }
                let mut corner = sel.is_some_and(|i| cv.lathe.pts[i].sharp);
                if ui.add_enabled(sel.is_some(), egui::Checkbox::new(&mut corner, "Corner at the picked point")).on_hover_text("A sharp turn in the outline (the edge of a flat top) instead of a smooth bend").changed() && let Some(i) = sel {
                    cv.lathe.pts[i].sharp = corner;
                }
            }
            ui.add_space(6.0);
            if let Some(why) = &problem {
                ui.label(RichText::new(why).color(p.text_2));
            } else if let Some(t) = last.filter(|_| cv.edit(kind).pts.len() >= least(kind)) {
                ui.label(RichText::new(format!("{} triangles, built in {:.1} ms", short_count(t.tris), t.worker_ms)).color(p.text_2));
            } else {
                ui.label(RichText::new(" ").color(p.text_2));
            }
            ui.add_space(4.0);
            ui.label(RichText::new("With the model").color(p.text_2));
            ui.horizontal(|ui| {
                for w in With::ALL {
                    ui.selectable_value(&mut cv.with, w, w.name()).on_hover_text(format!("{}. Undo takes it back", w.tip()));
                }
            });
            if cv.with != With::Beside {
                ui.checkbox(&mut cv.blend, "Blend the seam").on_hover_text("A smooth fillet where they meet, as wide as about half the tube (the Boolean tool's smooth blend; slower, and it remeshes the model)");
            }
            if kind == Kind::Trace && cv.with.takes_away() {
                ui.checkbox(&mut cv.through, "All the way through").on_hover_text("The slab goes right through the model whatever Thickness says, so the outline cuts like a bandsaw: Trim to it saws the model to the outline, Cut out makes a hole through it. Off, it cuts only as deep as the slab is thick");
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let can = cv.edit(kind).pts.len() >= least(kind) && problem.is_none() && !busy;
                let label = match cv.with {
                    With::Beside => "Make it clay",
                    With::Join => "Make it clay and join",
                    With::Cut => "Cut it out",
                    With::Trim => "Trim to it",
                };
                let tip = match cv.with {
                    With::Beside => format!("Add it as a new object, next to this one, with its own undo{}. The clay you are sculpting isn't touched", crate::keymap::paren(Action::CurveMake)),
                    w => format!("{}{}", w.tip(), crate::keymap::paren(Action::CurveMake)),
                };
                let b = ui.add_enabled(can, egui::Button::new(label));
                make = (if can { b.on_hover_text(tip) } else { b.on_disabled_hover_text(if kind == Kind::Trace { "Draw an outline first" } else { "Draw a curve first" }) }).clicked();
                start_again = ui.add_enabled(!cv.edit(kind).is_empty(), egui::Button::new("Start again")).on_hover_text(format!("Throw the curve away and begin another{}", crate::keymap::hint(Action::Undo).map(|h| format!(" ({h} gets it back)")).unwrap_or_default())).clicked();
                let e = cv.edit(kind);
                let undo_tip = crate::keymap::with_key("Take the last change to the curve back", Action::Undo);
                undo_press = if ui.add_enabled(e.can_undo(), egui::Button::new("Undo")).on_hover_text(undo_tip).clicked() {
                    Some(false)
                } else if ui.add_enabled(e.can_redo(), egui::Button::new("Redo")).clicked() {
                    Some(true)
                } else {
                    None
                };
            });
            // What changed in the panel this frame is a step, unless it goes on with one a held slider began.
            let down = ui.input(|i| i.pointer.primary_down());
            let e = cv.edit_mut(kind);
            let changed = before.differs(e);
            if changed && !e.gesture {
                e.keep(before);
            }
            e.gesture = down && (changed || e.gesture);
        });
        if let Some(redo) = undo_press {
            let e = self.curve.edit_mut(kind);
            if redo { e.redo() } else { e.undo() };
        }
        self.curve.over = resp.is_some_and(|r| ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| r.response.rect.contains(p)));
        if let Some(a) = new_axis {
            self.curve_new_axis(a);
        }
        if start_again {
            self.curve.edit_mut(kind).clear();
            self.curve.forget_plane(kind);
        }
        if make {
            self.curve_make(ctx);
        }
    }

    /// The **Curves** menu: pick the Tube or the Lathe, make what's drawn into clay, or start again.
    pub(super) fn curve_menu(&mut self, ui: &mut egui::Ui) {
        let kind = self.curve_kind();
        let ctx = ui.ctx().clone();
        let menu = ui.menu(if kind.is_some() { "Curves \u{2022}" } else { "Curves" }, |ui| {
            for (tool, tip) in [
                (Tool::Tube, "Draw a curve on the model or in the air and build a tube along it, with a radius and a profile for each point"),
                (Tool::Lathe, "Draw a side outline and spin it into a vase, column or helmet"),
                (Tool::Trace, "Draw round a shape, a picture laid on a view most often, and make it a slab of clay with a rounded edge"),
            ] {
                let label = match tool.key_label() {
                    Some(k) => format!("{} ({k})", tool.name()),
                    None => tool.name().to_string(),
                };
                if ui.selectable_label(self.tool == tool, label).on_hover_text(tip).clicked() {
                    self.tool = tool;
                    ui.close();
                }
            }
            ui.separator();
            let can = kind.is_some_and(|k| self.curve.edit(k).pts.len() >= least(k)) && self.curve.problem.is_none();
            if ui.add_enabled(can, egui::Button::new("Make it clay")).on_hover_text("Add what's drawn as a new object, with its own undo (Enter)").clicked() {
                self.curve_make(&ctx);
                ui.close();
            }
            if ui.add_enabled(kind.is_some_and(|k| !self.curve.edit(k).is_empty()), egui::Button::new("Start again")).on_hover_text("Throw the curve away").clicked() {
                if let Some(k) = kind {
                    self.curve.edit_mut(k).clear();
                    self.curve.forget_plane(k);
                }
                ui.close();
            }
        });
        menu.response.on_hover_text("Tube, Lathe and Trace: shapes made from a curve you draw, added as objects of their own");
    }

    /// Changes the axis the lathe spins about, keeping each point where it is in the outline (across the axis and along it).
    fn curve_new_axis(&mut self, axis: Axis) {
        let old = self.curve.plane;
        self.curve.axis = axis;
        let now = self.lathe_plane_now();
        if let Some(old) = old.filter(|_| !self.curve.lathe.is_empty()) {
            for c in &mut self.curve.lathe.pts {
                let l = old.local(c.p);
                c.p = now.origin + now.radial * l.x + now.axis * l.y;
            }
        }
        self.curve.plane = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rings::is_closed;

    fn spec_tube(copies: Vec<Affine3A>) -> Spec {
        let pts = (0..8).map(|i| CurvePt::at(Vec3::new(0.5 + i as f32 * 0.1, i as f32 * 0.3, 0.0), 0.15)).collect();
        Spec::Tube { pts, params: tube::Params::default(), copies }
    }

    #[test]
    fn a_mirrored_tube_is_two_closed_tubes_facing_out() {
        let one = spec_tube(vec![Affine3A::IDENTITY]).solid().unwrap();
        let mirror = Affine3A::from_scale(Vec3::new(-1.0, 1.0, 1.0));
        let two = spec_tube(vec![Affine3A::IDENTITY, mirror]).solid().unwrap();
        assert_eq!(two.tris.len(), one.tris.len() * 2);
        assert!(is_closed(&two.tris));
        assert!((two.volume() - one.volume() * 2.0).abs() < 1e-3 * one.volume());
        assert!(two.pos.iter().any(|p| p.x < -0.4) && two.pos.iter().any(|p| p.x > 0.4));
    }

    #[test]
    fn a_closed_spec_builds_a_ring_and_a_slice_spec_a_slice() {
        let pts: Vec<CurvePt> = (0..8).map(|i| {
            let a = std::f32::consts::TAU * i as f32 / 8.0;
            CurvePt::at(Vec3::new(a.cos(), 0.0, a.sin()), 0.15)
        }).collect();
        let ring = Spec::Tube { pts: pts.clone(), params: tube::Params { closed: true, ..tube::Params::default() }, copies: vec![Affine3A::IDENTITY] };
        let open = Spec::Tube { pts, params: tube::Params::default(), copies: vec![Affine3A::IDENTITY] };
        assert_ne!(ring, open);
        let (r, o) = (ring.solid().unwrap(), open.solid().unwrap());
        assert!(is_closed(&r.tris) && is_closed(&o.tris));
        // A ring has no caps: fewer triangles than the same points as an open tube with its two domes.
        assert!(r.tris.len() != o.tris.len());
        let pl = Plane { origin: Vec3::ZERO, axis: Vec3::Y, radial: Vec3::X };
        let outline: Vec<CurvePt> = [(0.0, 0.0), (1.0, 0.0), (1.0, 2.0), (0.0, 2.0)].iter().map(|&(x, y)| CurvePt { sharp: true, ..CurvePt::at(Vec3::new(x, y, 0.0), 0.0) }).collect();
        let half = Spec::Lathe { outline: outline.clone(), params: lathe::Params { sweep: std::f32::consts::PI, ..lathe::Params::default() }, plane: pl };
        let whole = Spec::Lathe { outline, params: lathe::Params::default(), plane: pl };
        let (h, w) = (half.solid().unwrap(), whole.solid().unwrap());
        assert!(is_closed(&h.tris));
        assert!((h.volume() * 2.0 - w.volume()).abs() < w.volume() * 0.03);
    }

    #[test]
    fn the_same_spec_is_the_same_spec() {
        assert_eq!(spec_tube(vec![Affine3A::IDENTITY]), spec_tube(vec![Affine3A::IDENTITY]));
        let mut b = spec_tube(vec![Affine3A::IDENTITY]);
        if let Spec::Tube { pts, .. } = &mut b {
            pts[3].radius = 0.2;
        }
        assert_ne!(spec_tube(vec![Affine3A::IDENTITY]), b);
    }

    #[test]
    fn the_plane_faces_the_camera_holds_the_axis_and_runs_across() {
        // Looking down -Z from the front, spinning about Y: the plane is z = 0 and across is +X.
        let pl = Plane::facing(Vec3::new(1.0, 2.0, 3.0), Vec3::Y, Vec3::Z, Vec3::X, Vec3::Y);
        assert!(pl.radial.dot(Vec3::X) > 0.999 && pl.normal().dot(Vec3::Z).abs() > 0.999);
        // Spinning about X from the front: across runs up the screen, and the outline's plane is still z = 0.
        let px = Plane::facing(Vec3::ZERO, Vec3::X, Vec3::Z, Vec3::X, Vec3::Y);
        assert!(px.radial.dot(Vec3::Y).abs() > 0.999 && px.normal().dot(Vec3::Z).abs() > 0.999);
        // Looking along the axis, it still makes a plane.
        let top = Plane::facing(Vec3::ZERO, Vec3::Y, Vec3::Y, Vec3::X, Vec3::Z);
        assert!(top.radial.dot(top.axis).abs() < 1e-4 && top.radial.length() > 0.99);
        // A point is where the plane says.
        let l = pl.local(pl.origin + pl.radial * 2.0 + pl.axis * 5.0);
        assert!((l.x - 2.0).abs() < 1e-5 && (l.y - 5.0).abs() < 1e-5);
        let there = pl.frame().transform_point3(Vec3::new(0.0, 0.0, 0.0));
        assert!((there - pl.origin).length() < 1e-6);
    }

    #[test]
    fn a_lathe_spun_about_x_comes_out_there_and_closed() {
        let pl = Plane::facing(Vec3::new(0.0, 0.0, 1.0), Vec3::X, Vec3::Z, Vec3::X, Vec3::Y);
        let at = |r: f32, t: f32| CurvePt::at(pl.local(pl.origin + pl.radial * r + pl.axis * t), 0.0);
        let spec = Spec::Lathe { outline: vec![at(0.0, 0.0), at(1.0, 0.5), at(1.0, 2.0), at(0.0, 2.5)], params: lathe::Params { segments: 32, close_ends: true, sweep: std::f32::consts::TAU }, plane: pl };
        let s = spec.solid().unwrap();
        assert!(is_closed(&s.tris));
        assert!(s.volume() > 0.0);
        // It runs along X, through z = 1.
        let (lo, hi) = (s.pos.iter().map(|p| p.x).fold(f32::MAX, f32::min), s.pos.iter().map(|p| p.x).fold(f32::MIN, f32::max));
        assert!((hi - lo - 2.5).abs() < 1e-3, "{lo} to {hi}");
        let mid = s.pos.iter().fold(Vec3::ZERO, |a, p| a + *p) / s.pos.len() as f32;
        assert!((mid.z - 1.0).abs() < 0.05 && mid.y.abs() < 0.05);
    }

    /// A ball of radius 1 about the origin, spun about Y, as `boolean::run` takes it.
    fn ball() -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let pl = Plane { origin: Vec3::ZERO, axis: Vec3::Y, radial: Vec3::X };
        let outline = (0..=32).map(|i| {
            let a = std::f32::consts::PI * (i as f32 / 32.0 - 0.5);
            CurvePt::at(Vec3::new(a.cos(), a.sin(), 0.0), 0.0)
        }).collect();
        let s = Spec::Lathe { outline, params: lathe::Params { segments: 64, close_ends: true, sweep: std::f32::consts::TAU }, plane: pl }.solid().unwrap();
        (s.pos, s.tris)
    }

    fn boolean(a: &(Vec<Vec3>, Vec<[u32; 3]>), b: &crate::rings::Solid, op: crate::boolean::Op) -> crate::cutparts::Part {
        use crate::boolean::{Options, run};
        use crate::cutparts::Input;
        use crate::remesh::Ctl;
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let say = |_: f32| {};
        let ia = Input { pos: &a.0, tris: &a.1, mask: &[], hidden: &[], sets: &[] };
        let ib = Input { pos: &b.pos, tris: &b.tris, mask: &[], hidden: &[], sets: &[] };
        run(&ia, &ib, &Options { op, seam_set: 7 }, &Ctl { say: &say, cancel: &cancel }).unwrap().part
    }

    #[test]
    fn a_lathe_that_trims_turns_a_ball_down_to_its_profile_with_its_ends_capped() {
        let mut cv = Curve::default();
        cv.plane = Some(Plane { origin: Vec3::ZERO, axis: Vec3::Y, radial: Vec3::X });
        // A straight side at radius 0.5, longer than the ball, neither end on the axis.
        cv.lathe.pts = [(0.5, -2.0), (0.5, 2.0)].iter().map(|&(x, y)| CurvePt { sharp: true, ..CurvePt::at(Vec3::new(x, y, 0.0), 0.0) }).collect();
        cv.lathe.look.close_ends = false;
        cv.lathe.look.segments = 64;
        let Some(Spec::Lathe { params, .. }) = cv.lathe_spec() else { panic!() };
        assert!(!params.close_ends, "beside the model, the panel's choice stands");
        cv.with = With::Trim;
        let spec = cv.lathe_spec().unwrap();
        let Spec::Lathe { params, .. } = &spec else { panic!() };
        assert!(params.close_ends, "what trims is capped");
        let tool = spec.solid().unwrap();
        assert!(is_closed(&tool.tris));
        let part = boolean(&ball(), &tool, crate::boolean::Op::Intersect);
        assert!(is_closed(&part.tris));
        // Nothing is left wider than the profile, and the ball's poles are still there.
        let widest = part.pos.iter().map(|p| (p.x * p.x + p.z * p.z).sqrt()).fold(0.0f32, f32::max);
        let tallest = part.pos.iter().map(|p| p.y.abs()).fold(0.0f32, f32::max);
        assert!(widest < 0.51, "{widest}");
        assert!(tallest > 0.98, "{tallest}");
        // A ball through a cylinder of radius a leaves 4/3 pi (1 - (1 - a^2)^1.5).
        let want = 4.0 / 3.0 * std::f64::consts::PI * (1.0 - 0.75f64.powf(1.5));
        let got = crate::remesh::signed_volume(&part.pos, &part.tris);
        assert!((got - want).abs() < want * 0.04, "{got} against {want}");
    }

    #[test]
    fn a_trace_that_cuts_through_makes_a_hole_right_through_the_model() {
        let mut cv = Curve::default();
        cv.trace_plane = Some(Plane { origin: Vec3::ZERO, axis: Vec3::Y, radial: Vec3::X });
        cv.trace.pts = [(-0.3, -0.3), (0.3, -0.3), (0.3, 0.3), (-0.3, 0.3)].iter().map(|&(x, y)| CurvePt { sharp: true, ..CurvePt::at(Vec3::new(x, y, 0.0), 0.0) }).collect();
        cv.trace.look.puff = 0.5;
        let depth = 2.0 * 3f32.sqrt() * 1.1;
        let Some(Spec::Trace { params, .. }) = cv.trace_spec(1.0, depth) else { panic!() };
        assert!((params.thickness - cv.trace.look.radius).abs() < 1e-6 && params.puff == 0.5, "beside the model, Thickness and Puff stand");
        cv.with = With::Cut;
        let spec = cv.trace_spec(1.0, depth).unwrap();
        let Spec::Trace { params, .. } = &spec else { panic!() };
        assert!(params.thickness == depth && params.straight, "through is as deep as asked and straight-sided");
        let tool = spec.solid().unwrap();
        assert!(is_closed(&tool.tris));
        let part = boolean(&ball(), &tool, crate::boolean::Op::Subtract);
        assert!(is_closed(&part.tris));
        // The hole's sides are even triangles, not slivers from one face of the ball to the other.
        let longest = |pos: &[Vec3], tris: &[[u32; 3]]| tris.iter().map(|t| (0..3).map(|e| pos[t[e] as usize].distance(pos[t[(e + 1) % 3] as usize])).fold(0.0, f32::max)).fold(0.0, f32::max);
        let b = ball();
        let (cut, was) = (longest(&part.pos, &part.tris), longest(&b.0, &b.1));
        assert!(cut <= was * 1.01, "an edge {cut} long, the ball's longest {was}");
        // No clay is left inside the outline, front to back, and the ball round it is still there.
        assert!(!part.pos.iter().any(|p| p.x.abs() < 0.28 && p.y.abs() < 0.28), "clay left in the hole");
        assert!(part.pos.iter().any(|p| p.z > 0.9) && part.pos.iter().any(|p| p.x > 0.95));
        // Off, it cuts only as deep as Thickness.
        cv.through = false;
        let Some(Spec::Trace { params, .. }) = cv.trace_spec(1.0, depth) else { panic!() };
        assert!((params.thickness - cv.trace.look.radius).abs() < 1e-6);
    }

}
