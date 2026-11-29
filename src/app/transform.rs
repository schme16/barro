//! The gizmo in the window: the arrows, rings and boxes drawn over the view, taking a press on one, the drag that follows, the little panel
//! with its pivot and its numbers, and the two things it changes. In **Object** mode a drag sets the object's placement in the scene
//! (undone as a step of its own); in **Pose** mode the same drag moves, turns or stretches the clay the mask leaves free, about the pivot,
//! with the mask's softness as the bend (`pose.rs`), and is one undo step when it lets go. The maths is in `gizmo.rs`, GPU-free.

use std::time::Instant;

use egui::{Align2, Area, Color32, Context, Id, Order, Pos2, Rect, Shape, Stroke, Vec2};
use glam::{Affine3A, Quat, Vec3};

use super::{BarroApp, scene};
use crate::gizmo::{self, Delta, Drag, Gizmo, Handle, Snap, Space};
use crate::history::{place_bits, place_from_bits};
use crate::pose::{self, Op, Session};
use crate::theme::{self, pal};

/// Where the gizmo stands.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pivot {
    /// The object's own origin: where its placement sits, the middle of a fresh sphere.
    Object,
    /// The middle of the box round the object.
    Bounds,
    /// The middle of the underside of that box.
    Bottom,
    /// The middle of the clay the mask holds.
    Held,
    /// The middle of the clay the mask leaves free (what a pose moves).
    Free,
    /// The scene's origin.
    World,
    /// A spot on the clay, picked with a click: it stays on the clay as the object moves.
    OnClay,
    /// A spot picked with a click anywhere in the view, on the clay or off it, that stays where it is in the scene.
    Placed,
}

impl Pivot {
    pub const ALL: [Pivot; 8] = [Pivot::Object, Pivot::Bounds, Pivot::Bottom, Pivot::Held, Pivot::Free, Pivot::World, Pivot::OnClay, Pivot::Placed];

    pub fn name(self) -> &'static str {
        match self {
            Pivot::Object => "Object centre",
            Pivot::Bounds => "Middle of the box",
            Pivot::Bottom => "Bottom of the box",
            Pivot::Held => "Middle of the masked clay",
            Pivot::Free => "Middle of the free clay",
            Pivot::World => "Scene origin",
            Pivot::OnClay => "A point on the clay",
            Pivot::Placed => "A placed point",
        }
    }

    pub fn tip(self) -> &'static str {
        match self {
            Pivot::Object => "The object's own origin, where its placement sits (the middle of a new sphere)",
            Pivot::Bounds => "The middle of the box round the object, as it stands in the scene",
            Pivot::Bottom => "The middle of the underside of that box: turn a figure about its feet",
            Pivot::Held => "The middle of the clay the mask holds",
            Pivot::Free => "The middle of the clay the mask leaves free, which is what a pose moves",
            Pivot::World => "The scene's own origin",
            Pivot::OnClay => "A spot on the clay: click the model to put it there. It stays on the clay when the object moves (a shoulder, an elbow)",
            Pivot::Placed => "A spot you click anywhere in the view, on the clay or off it. It stays where it is in the scene",
        }
    }
}

/// A drag that has begun.
enum Live {
    Object { drag: Drag, before: Affine3A, pivot: Vec3, gizmo: Gizmo },
    Pose { drag: Drag, gizmo: Gizmo, last: Op },
}

/// The numbers typed into the panel, kept between frames.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Numbers {
    shift: Vec3,
    /// Degrees about each axis.
    turn: Vec3,
    stretch: Vec3,
    /// The object's scale.
    scale: f32,
}

impl Default for Numbers {
    fn default() -> Numbers {
        Numbers { shift: Vec3::ZERO, turn: Vec3::ZERO, stretch: Vec3::ONE, scale: 1.0 }
    }
}

pub struct State {
    pub on: bool,
    /// Pose the clay through the mask, rather than place the object.
    pub pose: bool,
    /// Axes follow the object's own turn, rather than the scene's.
    pub local: bool,
    pub pivot: Pivot,
    /// The next click in the view puts the pivot where it lands.
    pub arming: bool,
    /// On the clay (the object's own space) and placed (the scene's).
    clay: Option<Vec3>,
    placed: Option<Vec3>,
    live: Option<Live>,
    /// The pose in hand, from the press until the mesh holds it: the card draws it while the pointer is down, then the window puts it into
    /// the mesh a few pages a frame (see `pose.rs`).
    session: Option<Session>,
    /// The handle under the pointer, for it to light up.
    hover: Option<Handle>,
    /// Whether the pointer was over the panel, so a stroke and the ring stay off it.
    pub over: bool,
    /// The middle of the masked or the free clay, for the mask and the view it was found in.
    centre: Option<(u32, u64, bool, Option<Vec3>)>,
    /// The object before a number was typed in, till it's let go (one undo step for a whole edit).
    editing: Option<Affine3A>,
    nums: Numbers,
    /// What the last pose drag cost the window, for the bench and the stats.
    pub pose_ms: f32,
    /// `BARRO_GIZMO_LOG`: say where the handles are on the screen (see `from_env`).
    log: bool,
    logged: String,
    /// `nopanel` in `BARRO_GIZMO`: the panel is left off, for captures of the gizmo alone.
    no_panel: bool,
}

impl State {
    /// `BARRO_GIZMO=pose+free` (any of `pose`, `local`, `object`, `bounds`, `bottom`, `held`, `free`, `world`, `placed=x,y,z`) opens with the gizmo on and set so, for
    /// captures and benches; `BARRO_GIZMO_LOG=1` also logs where its handles are on the screen, so a capture script can reach them.
    pub fn from_env() -> State {
        let mut g = State::default();
        g.log = std::env::var_os("BARRO_GIZMO_LOG").is_some();
        let Ok(spec) = std::env::var("BARRO_GIZMO") else { return g };
        g.on = true;
        for word in spec.split('+') {
            match word {
                "pose" => g.pose = true,
                "local" => g.local = true,
                "nopanel" => g.no_panel = true,
                "object" => g.pivot = Pivot::Object,
                "bounds" => g.pivot = Pivot::Bounds,
                "bottom" => g.pivot = Pivot::Bottom,
                "held" => g.pivot = Pivot::Held,
                "free" => g.pivot = Pivot::Free,
                "world" => g.pivot = Pivot::World,
                w if w.starts_with("placed=") => {
                    let v: Vec<f32> = w[7..].split(',').filter_map(|n| n.parse().ok()).collect();
                    if let [x, y, z] = v[..] {
                        g.pivot = Pivot::Placed;
                        g.placed = Some(Vec3::new(x, y, z));
                    }
                }
                _ => {}
            }
        }
        g
    }

    pub fn live_is_none(&self) -> bool {
        self.live.is_none()
    }

    /// Whether a pose is being put into the mesh after the pointer was let go: sculpting, undo and a new drag wait for it.
    pub fn committing(&self) -> bool {
        self.session.as_ref().is_some_and(Session::committing)
    }

    /// Whether a pose is in hand (dragged or settling), so the mesh isn't yet where the card draws it.
    pub fn posing(&self) -> bool {
        self.session.is_some()
    }

    /// The pose the card is to draw on the active object, and how many of its points are in the mesh already.
    pub fn on_card(&self) -> Option<(Op, u32)> {
        self.session.as_ref().map(Session::on_card)
    }

    /// How much of the pose in hand each point gets, for the card (see `Session::weights`).
    pub fn pose_weights(&self) -> Option<(u64, &[f32])> {
        self.session.as_ref().map(Session::weights)
    }

    pub fn session_mut(&mut self) -> Option<&mut Session> {
        self.session.as_mut()
    }

    /// Hands a pose over to be shown by the card and put into the mesh (the bench's way in).
    pub fn hold(&mut self, session: Session) {
        self.session = Some(session);
    }

    /// A new model or a file opened: nothing from the old one carries over.
    pub fn reset(&mut self) {
        self.live = None;
        self.session = None;
        self.clay = None;
        self.placed = None;
        self.editing = None;
        self.arming = false;
        self.centre = None;
    }
}

impl Default for State {
    fn default() -> State {
        State { on: false, pose: false, local: false, pivot: Pivot::Bounds, arming: false, clay: None, placed: None, live: None, session: None, hover: None, over: false, centre: None, editing: None, nums: Numbers::default(), pose_ms: 0.0, log: false, logged: String::new(), no_panel: false }
    }
}

const AXIS: [Color32; 3] = [Color32::from_rgb(0xd9, 0x7a, 0x60), Color32::from_rgb(0x9c, 0xb8, 0x6e), Color32::from_rgb(0x6f, 0x9d, 0xd0)];
const AXIS_NAME: [&str; 3] = ["X", "Y", "Z"];

fn lit(c: Color32, on: bool) -> Color32 {
    if on { pal().accent_hover } else { c }
}

fn handle_name(h: Handle, pose: bool) -> &'static str {
    match h {
        Handle::Move(_) | Handle::Plane(_) => "Move",
        Handle::Turn(_) => "Turn",
        Handle::Scale(_) | Handle::Uniform => {
            if pose { "Stretch" } else { "Scale" }
        }
    }
}

/// How the pose's release is paced: the milliseconds its last slice took, and how many times that a frame cost.
#[derive(Default)]
pub(super) struct PosePace {
    pub(super) last_ms: Option<f32>,
    cost: Option<f32>,
    /// Frames still to leave the mirror planes' cuts alone after a pose landed.
    pub(super) quiet: u8,
}

impl BarroApp {
    /// Where the pivot is in the scene right now.
    pub(super) fn pivot_world(&mut self) -> Vec3 {
        let b = scene::placed_bounds(&self.mesh, self.object);
        let middle = b.centre();
        match self.gizmo.pivot {
            Pivot::Object => self.object.translation.into(),
            Pivot::Bounds => middle,
            Pivot::Bottom => Vec3::new(middle.x, b.min.y, middle.z),
            Pivot::Held | Pivot::Free => {
                let free = self.gizmo.pivot == Pivot::Free;
                let key = (self.mesh.mask.epoch(), self.rev, free);
                let found = match self.gizmo.centre {
                    Some((e, r, f, c)) if (e, r, f) == key => c,
                    _ => {
                        let c = pose::centroid(&self.mesh, free);
                        self.gizmo.centre = Some((key.0, key.1, key.2, c));
                        c
                    }
                };
                found.map_or(middle, |c| self.object.transform_point3(c))
            }
            Pivot::World => Vec3::ZERO,
            Pivot::OnClay => self.gizmo.clay.map_or(middle, |c| self.object.transform_point3(c)),
            Pivot::Placed => self.gizmo.placed.unwrap_or(middle),
        }
    }

    /// The gizmo as it stands: at the pivot, or (while the object is being moved) carried along with the object, or (while the clay is
    /// being posed) held where the drag began.
    fn current_gizmo(&mut self, space: &Space) -> Gizmo {
        match &self.gizmo.live {
            Some(Live::Object { gizmo, before, .. }) => {
                let carried = self.object * before.inverse();
                Gizmo { pivot: carried.transform_point3(gizmo.pivot), axes: gizmo::axes(self.object, self.gizmo.local), len: gizmo.len }
            }
            Some(Live::Pose { gizmo, .. }) => *gizmo,
            None => {
                let pivot = self.pivot_world();
                Gizmo::new(space, pivot, gizmo::axes(self.object, self.gizmo.local))
            }
        }
    }

    /// Why a gizmo drag can't begin right now, if it can't.
    fn gizmo_blocked(&mut self) -> bool {
        if self.history.busy() || self.swapping() || self.remesh_holding() || self.active.is_some() {
            return true;
        }
        !self.editable()
    }

    /// A press in the view with the gizmo on: takes a handle, or puts the pivot down when that's what the click is for. True when the
    /// gizmo took it (the stroke and the view's turning leave it alone).
    pub(super) fn gizmo_press(&mut self, rect: Rect, p: Pos2) -> bool {
        if !self.gizmo.on || self.gizmo.over || self.gizmo.live.is_some() {
            return false;
        }
        if self.gizmo.arming {
            self.place_pivot(rect, p);
            return true;
        }
        let space = Space::new(&self.cam, rect);
        let g = self.current_gizmo(&space);
        let Some(handle) = g.pick(&space, p) else { return false };
        if self.gizmo_blocked() {
            return true;
        }
        let drag = Drag::begin(&space, g, handle, p);
        if self.gizmo.pose {
            if !self.layers_gate(super::layerwork::Ask::Other("Posing moves every point the mask leaves free")) {
                return true;
            }
            let started = Instant::now();
            match Session::begin(&self.mesh) {
                Some(session) => {
                    self.gizmo.pose_ms = started.elapsed().as_secs_f32() * 1000.0;
                    let last = Op::none(Vec3::ZERO);
                    self.gizmo.session = Some(session);
                    self.gizmo.live = Some(Live::Pose { drag, gizmo: g, last });
                }
                None => self.files.say("Everything is masked, so there's nothing free to pose. Clear the mask, or paint it away from the part to move (Ctrl and drag; Alt rubs it out)."),
            }
        } else {
            self.gizmo.live = Some(Live::Object { drag, before: self.object, pivot: g.pivot, gizmo: g });
        }
        true
    }

    /// Puts the pivot where a click landed: on the clay, or (for a placed point) anywhere the view's plane through the old pivot reaches.
    fn place_pivot(&mut self, rect: Rect, p: Pos2) {
        let hit = self.hit(rect, p);
        match self.gizmo.pivot {
            Pivot::OnClay => match hit {
                Some(h) => self.gizmo.clay = Some(h),
                None => {
                    self.files.say("That's off the clay. Click the model to put the pivot on it, or pick A placed point to put one anywhere.");
                    return;
                }
            },
            _ => {
                let at = match hit {
                    Some(h) => self.object.transform_point3(h),
                    None => {
                        let (o, d) = self.world_ray(rect, p);
                        let through = self.pivot_world();
                        let n = self.cam.forward();
                        let k = n.dot(d);
                        if k.abs() < 1e-4 { through } else { o + d * (n.dot(through - o) / k) }
                    }
                };
                self.gizmo.placed = Some(at);
            }
        }
        self.gizmo.arming = false;
    }

    /// Every frame: a pose that was let go goes into the mesh a few pages at a time (about 2 ms of the window's frame), while the card goes
    /// on drawing it from the old points until each page of the new ones is sent. Done, it is one undo step.
    pub(super) fn pose_tick(&mut self, ctx: &Context) {
        if self.pose_pace.quiet > 0 {
            self.pose_pace.quiet -= 1;
            ctx.request_repaint();
        }
        if !self.gizmo.committing() {
            return;
        }
        // What a frame has for the pose. A frame's whole cost is about a multiple of its slice (the pages the slice made go to the card, and
        // the card draws them), a multiple that differs from stage to stage, so it is read off the last frame and the slice is what a frame
        // that is no longer than the window's (up to `RELEASE_FRAME_MAX_MS`) can hold, a margin left over. Until the window has seen
        // enough frames to say how long they are, the slice stays the 2 ms it was.
        let last = self.pose_pace.last_ms.take();
        let budget = match (self.frame_clock.interval_ms(), last) {
            (Some(interval), Some(ms)) if ms > 0.2 => {
                let cost = ((self.stats.work_ms - self.stats.draw_ms) / ms).max(1.0);
                let cost = self.pose_pace.cost.map_or(cost, |c| c * 0.5 + cost * 0.5);
                self.pose_pace.cost = Some(cost);
                (crate::frameclock::slice_budget_ms(interval.min(crate::pose::RELEASE_FRAME_MAX_MS), 0.0) / cost).clamp(crate::frameclock::slice_budget_ms(0.0, 0.0), crate::pose::RELEASE_BUDGET_MAX_MS)
            }
            _ => crate::frameclock::slice_budget_ms(0.0, 0.0),
        };
        let started = std::time::Instant::now();
        let done = self.gizmo.session.as_mut().and_then(|s| s.step(&mut self.mesh, &mut self.dirty, std::time::Duration::from_secs_f32(budget / 1000.0)));
        self.pose_pace.last_ms = Some(started.elapsed().as_secs_f32() * 1000.0);
        match done {
            Some(step) => {
                self.gizmo.session = None;
                // The frame the pose lands in has its last slice and the undo step to do; the mirror planes' cuts wait two frames for the next.
                self.pose_pace = PosePace { quiet: 2, ..PosePace::default() };
                self.keep_step(step);
                self.history.label("Pose");
            }
            None => {}
        }
        ctx.request_repaint();
    }

    /// Every frame with the gizmo on: carries a drag along, and lets it go (or puts it back) when it should.
    pub(super) fn gizmo_frame(&mut self, ctx: &Context, rect: Rect) {
        if !self.gizmo.on {
            self.gizmo.over = false;
            // Put away mid-drag: what's been done stays, as one step.
            match self.gizmo.live.take() {
                Some(Live::Object { before, drag, .. }) if before != self.object => self.history.push_place(before, self.object, handle_name(drag.handle, false)),
                Some(Live::Pose { last, .. }) if !last.is_none() => {
                    if let Some(session) = self.gizmo.session.take() {
                        let step = session.finish(&mut self.mesh, &mut self.dirty);
                        self.keep_step(step);
                        self.history.label("Pose");
                    }
                }
                Some(Live::Pose { .. }) => self.gizmo.session = None,
                _ => {}
            }
            return;
        }
        let (down, pos, mods, escape) = ctx.input(|i| (i.pointer.button_down(egui::PointerButton::Primary), i.pointer.latest_pos(), i.modifiers, i.key_pressed(egui::Key::Escape)));
        if escape && self.gizmo.arming {
            self.gizmo.arming = false;
        }
        let Some(live) = self.gizmo.live.take() else { return };
        let space = Space::new(&self.cam, rect);
        match live {
            Live::Object { drag, before, pivot, gizmo } => {
                if escape {
                    self.object = before;
                    return;
                }
                if let Some(p) = pos {
                    let snap = Snap { on: mods.ctrl, grid: gizmo::nice_grid(gizmo.len) };
                    let delta = drag.solve(&space, p, snap);
                    self.object = delta.placed(before, pivot, delta.whole(drag.handle));
                    self.rev += 1;
                }
                if down {
                    self.gizmo.live = Some(Live::Object { drag, before, pivot, gizmo });
                    ctx.request_repaint();
                } else if before != self.object {
                    self.history.push_place(before, self.object, handle_name(drag.handle, false));
                    self.files.changed();
                }
            }
            Live::Pose { drag, gizmo, mut last } => {
                let started = Instant::now();
                if escape {
                    // The mesh hasn't moved: letting go of the pose is all it takes.
                    self.gizmo.session = None;
                    return;
                }
                if let Some(p) = pos {
                    let snap = Snap { on: mods.ctrl, grid: gizmo::nice_grid(gizmo.len) };
                    let delta = drag.solve(&space, p, snap);
                    let op = gizmo::pose_op(&gizmo, &delta, drag.handle, self.object);
                    if op != last {
                        if let Some(session) = &mut self.gizmo.session {
                            session.set(op);
                        }
                        last = op;
                    }
                }
                self.gizmo.pose_ms = started.elapsed().as_secs_f32() * 1000.0;
                if down {
                    self.gizmo.live = Some(Live::Pose { drag, gizmo, last });
                    ctx.request_repaint();
                } else if !last.is_none() {
                    // The card has been showing it; the points go into the mesh a few pages a frame from here.
                    if let Some(session) = &mut self.gizmo.session {
                        session.release(&self.mesh);
                    }
                    ctx.request_repaint();
                } else {
                    self.gizmo.session = None;
                }
            }
        }
    }

    /// The pose the panel's numbers describe, applied to the free clay as one undo step.
    fn pose_by_numbers(&mut self) {
        if !self.layers_gate(super::layerwork::Ask::Other("Posing moves every point the mask leaves free")) {
            return;
        }
        if self.gizmo_blocked() {
            return;
        }
        let n = self.gizmo.nums;
        let pivot = self.pivot_world();
        let axes = gizmo::axes(self.object, self.gizmo.local);
        let about = |k: usize, deg: f32| Quat::from_axis_angle(axes[k], deg.to_radians());
        let turn = about(2, n.turn.z) * about(1, n.turn.y) * about(0, n.turn.x);
        let (axis, angle) = turn.to_axis_angle();
        let delta = Delta { shift: n.shift, axis, angle, stretch: n.stretch };
        let g = Gizmo { pivot, axes, len: 1.0 };
        let op = gizmo::pose_op(&g, &delta, Handle::Uniform, self.object);
        if op.is_none() {
            return;
        }
        let Some(mut session) = Session::begin(&self.mesh) else {
            self.files.say("Everything is masked, so there's nothing free to pose.");
            return;
        };
        session.set(op);
        let step = session.finish(&mut self.mesh, &mut self.dirty);
        self.keep_step(step);
        self.history.label("Pose");
        self.gizmo.nums = Numbers { scale: self.gizmo.nums.scale, ..Numbers::default() };
    }

    /// The gizmo over the view, and what a drag is saying beside the pointer.
    pub(super) fn gizmo_paint(&mut self, ui: &egui::Ui, rect: Rect, hover: Option<Pos2>) {
        if !self.gizmo.on {
            return;
        }
        let space = Space::new(&self.cam, rect);
        let g = self.current_gizmo(&space);
        let painter = ui.painter().with_clip_rect(rect);
        let active = match &self.gizmo.live {
            Some(Live::Object { drag, .. }) | Some(Live::Pose { drag, .. }) => Some(drag.handle),
            None => None,
        };
        self.gizmo.hover = if active.is_none() && !self.gizmo.over && !self.gizmo.arming { hover.and_then(|p| g.pick(&space, p)) } else { None };
        if self.gizmo.log && active.is_none() {
            let at = |p: Vec3| space.at(p).map_or("-,-".to_string(), |q| format!("{:.0},{:.0}", q.x, q.y));
            let (_, tip) = (g.arrow(0).0, g.pivot + g.axes[0] * g.len * 0.92);
            // A spot on each ring half way between two arrows and facing the camera, clear of everything else.
            let spot = |i: usize| {
                let ring = g.ring(i, 72);
                [9, 27, 45, 63].into_iter().map(|k| ring[k]).find(|p| (*p - g.pivot).dot(space.cam.towards_eye(g.pivot)) > 0.0).unwrap_or(ring[9])
            };
            let line = format!("GIZMO centre {} movex {} movey {} plane {} ring {} ringz {} box {} arcz {}", at(g.pivot), at(tip), at(g.pivot + g.axes[1] * g.len * 0.92), at((g.plane(2)[0] + g.plane(2)[2]) * 0.5), at(spot(1)), at(spot(2)), at(g.box_at(0)), (9..=27).step_by(2).map(|k| at(g.ring(2, 72)[k])).collect::<Vec<_>>().join(";"));
            if self.gizmo.logged != line {
                eprintln!("{line}");
                self.gizmo.logged = line;
            }
        }
        let lit_handle = active.or(self.gizmo.hover);
        paint(&painter, &space, &g, lit_handle, active.is_some(), self.gizmo.pose);
        if let Some(c) = space.at(g.pivot) {
            // Where the pivot is, when it's somewhere you chose.
            if matches!(self.gizmo.pivot, Pivot::OnClay | Pivot::Placed) {
                painter.circle(c, 6.0, Color32::TRANSPARENT, Stroke::new(1.6, pal().accent));
            }
        }
        if let (Some(h), Some(p)) = (active, hover.or_else(|| ui.ctx().input(|i| i.pointer.latest_pos()))) {
            let words = self.drag_words(h);
            let galley = painter.layout_no_wrap(words, theme::mono(12.0), pal().text);
            let at = p + Vec2::new(18.0, 18.0);
            let r = Rect::from_min_size(at, galley.size()).expand2(Vec2::new(8.0, 4.0));
            painter.rect(r, 6.0, pal().panel, Stroke::new(1.0, pal().panel_line), egui::StrokeKind::Inside);
            painter.galley(at, galley, pal().text);
        }
        if self.gizmo.arming {
            painter.text(rect.center_top() + Vec2::new(0.0, 36.0), Align2::CENTER_CENTER, if self.gizmo.pivot == Pivot::OnClay { "Click the model to put the pivot there (Esc to leave it)" } else { "Click anywhere to put the pivot there (Esc to leave it)" }, theme::medium(13.0), pal().accent_soft_text);
        }
    }

    /// What the drag in hand has done so far, in words.
    fn drag_words(&self, h: Handle) -> String {
        match &self.gizmo.live {
            Some(Live::Object { before, .. }) => match h {
                Handle::Move(_) | Handle::Plane(_) => {
                    let t = Vec3::from(self.object.translation) - Vec3::from(before.translation);
                    format!("Move {:.3}, {:.3}, {:.3}", t.x, t.y, t.z)
                }
                Handle::Turn(_) => {
                    let unit = |m: &Affine3A| Quat::from_mat3a(&(m.matrix3 * (1.0 / m.matrix3.x_axis.length().max(1e-9)))).normalize();
                    let (_, a) = (unit(&self.object) * unit(before).inverse()).to_axis_angle();
                    format!("Turn {:.1} degrees", if a > std::f32::consts::PI { a - std::f32::consts::TAU } else { a }.to_degrees())
                }
                _ => format!("Scale {:.3}", self.object.matrix3.x_axis.length() / before.matrix3.x_axis.length()),
            },
            Some(Live::Pose { last, .. }) => match h {
                Handle::Move(_) | Handle::Plane(_) => format!("Pose: move {:.3}, {:.3}, {:.3}", last.shift.x, last.shift.y, last.shift.z),
                Handle::Turn(_) => format!("Pose: turn {:.1} degrees", last.angle.to_degrees()),
                _ => format!("Pose: stretch {:.2}, {:.2}, {:.2}", last.stretch.x, last.stretch.y, last.stretch.z),
            },
            None => String::new(),
        }
    }

    /// The panel at the bottom middle: object or pose, the pivot, the axes, and numbers to type.
    pub(super) fn gizmo_panel(&mut self, ctx: &Context, rect: Rect) {
        if !self.gizmo.on || self.gizmo.no_panel {
            self.gizmo.over = false;
            return;
        }
        let area = Area::new(Id::NULL.with("gizmo panel")).order(Order::Foreground).pivot(Align2::CENTER_BOTTOM).fixed_pos(rect.center_bottom() - Vec2::new(0.0, 40.0));
        let resp = area.show(ctx, |ui| {
            theme::panel_frame().show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 5.0);
                ui.set_width(372.0);
                ui.set_max_width(372.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("GIZMO").font(theme::semibold(10.5)).color(pal().text_2));
                    ui.selectable_value(&mut self.gizmo.pose, false, "Object").on_hover_text("Move, turn and scale the whole object in the scene. Brushes and symmetry follow it (Shift+B switches)");
                    ui.selectable_value(&mut self.gizmo.pose, true, "Pose").on_hover_text("Move, turn and stretch the clay the mask leaves free, about the pivot. The mask's soft edge is the bend (Shift+B switches)");
                    ui.add_space(6.0);
                    ui.selectable_value(&mut self.gizmo.local, false, "World").on_hover_text("The gizmo's axes along the scene's X, Y and Z");
                    ui.selectable_value(&mut self.gizmo.local, true, "Local").on_hover_text("The gizmo's axes along the object's own X, Y and Z, wherever it is turned to");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Done").on_hover_text("Put the gizmo away (B)").clicked() {
                            self.gizmo.on = false;
                        }
                    });
                });
                ui.horizontal(|ui| {
                    ui.label("Pivot");
                    egui::ComboBox::from_id_salt("gizmo pivot").selected_text(self.gizmo.pivot.name()).width(210.0).show_ui(ui, |ui| {
                        for p in Pivot::ALL {
                            if ui.selectable_value(&mut self.gizmo.pivot, p, p.name()).on_hover_text(p.tip()).clicked() {
                                self.gizmo.arming = matches!(p, Pivot::OnClay | Pivot::Placed);
                            }
                        }
                    });
                    if matches!(self.gizmo.pivot, Pivot::OnClay | Pivot::Placed) {
                        let t = if self.gizmo.arming { "Click the view" } else { "Pick again" };
                        if ui.selectable_label(self.gizmo.arming, t).on_hover_text("Click, then click the view to put the pivot there").clicked() {
                            self.gizmo.arming = !self.gizmo.arming;
                        }
                    }
                });
                if self.gizmo.pose { self.pose_numbers(ui) } else { self.object_numbers(ui) }
                ui.label(egui::RichText::new(format!("Hold Ctrl to snap: a grid of {}, 15 degrees, tenths of scale. Esc puts a drag back.", trim(gizmo::nice_grid(gizmo::SIZE_PX * self.cam.world_per_point(self.cam.distance, rect.height()))))).font(theme::medium(11.0)).color(pal().text_3));
            });
        });
        self.gizmo.over = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| resp.response.rect.contains(p));
    }

    /// The object's own numbers: where it is, how it's turned and how big. One edit (a drag on a number, or a typed one) is one undo step.
    fn object_numbers(&mut self, ui: &mut egui::Ui) {
        let locked = self.objs.why_not().is_some();
        if self.gizmo.editing.is_none() {
            let m = self.object;
            let (_, q, _) = m.to_scale_rotation_translation();
            let (x, y, z) = q.to_euler(glam::EulerRot::XYZ);
            self.gizmo.nums.shift = m.translation.into();
            // Rounded to what's shown, with a zero added so a turn of nothing reads 0 and not -0.
            self.gizmo.nums.turn = (Vec3::new(x, y, z) * (180.0 / std::f32::consts::PI) * 1000.0).round() / 1000.0 + Vec3::ZERO;
            self.gizmo.nums.scale = m.matrix3.x_axis.length();
        }
        let mut n = self.gizmo.nums;
        let (mut changed, mut busy) = (false, false);
        {
            let mut row = |ui: &mut egui::Ui, label: &str, v: &mut Vec3, speed: f32, unit: &str| {
                ui.horizontal(|ui| {
                    ui.add_sized([52.0, 18.0], egui::Label::new(egui::RichText::new(label).font(theme::medium(12.0)).color(pal().text_2)));
                    for (k, a) in [&mut v.x, &mut v.y, &mut v.z].into_iter().enumerate() {
                        let r = ui.add_enabled(!locked, egui::DragValue::new(a).speed(speed).fixed_decimals(3).suffix(unit)).on_hover_text(format!("{label} {}", AXIS_NAME[k]));
                        changed |= r.changed();
                        busy |= r.dragged() || r.has_focus();
                    }
                });
            };
            row(ui, "Move", &mut n.shift, 0.01, "");
            row(ui, "Turn", &mut n.turn, 0.5, "\u{b0}");
        }
        ui.horizontal(|ui| {
            ui.add_sized([52.0, 18.0], egui::Label::new(egui::RichText::new("Scale").font(theme::medium(12.0)).color(pal().text_2)));
            let r = ui.add_enabled(!locked, egui::DragValue::new(&mut n.scale).speed(0.005).range(1e-3..=1e3).fixed_decimals(3)).on_hover_text("One scale for the whole object");
            changed |= r.changed();
            busy |= r.dragged() || r.has_focus();
            if ui.add_enabled(!locked && self.object != Affine3A::IDENTITY, egui::Button::new("Put back")).on_hover_text("Back at the scene's origin, unturned and full size (one undo step)").clicked() {
                self.gizmo.editing = None;
                let old = self.object;
                self.object = Affine3A::IDENTITY;
                self.history.push_place(old, self.object, "Put back");
                self.files.changed();
                self.rev += 1;
            }
        });
        if changed && !locked {
            if self.gizmo.editing.is_none() {
                self.gizmo.editing = Some(self.object);
            }
            self.gizmo.nums = n;
            let q = Quat::from_euler(glam::EulerRot::XYZ, n.turn.x.to_radians(), n.turn.y.to_radians(), n.turn.z.to_radians());
            self.object = Affine3A::from_scale_rotation_translation(Vec3::splat(n.scale.clamp(1e-3, 1e3)), q, n.shift);
            self.rev += 1;
        }
        if !busy && let Some(old) = self.gizmo.editing.take() {
            if old != self.object {
                self.history.push_place(old, self.object, "Place");
                self.files.changed();
            }
        }
    }

    /// The numbers for a pose, which is done with the button, as one step.
    fn pose_numbers(&mut self, ui: &mut egui::Ui) {
        let mut n = self.gizmo.nums;
        let row = |ui: &mut egui::Ui, label: &str, v: &mut Vec3, speed: f32, unit: &str| {
            ui.horizontal(|ui| {
                ui.add_sized([52.0, 18.0], egui::Label::new(egui::RichText::new(label).font(theme::medium(12.0)).color(pal().text_2)));
                for (k, a) in [&mut v.x, &mut v.y, &mut v.z].into_iter().enumerate() {
                    ui.add(egui::DragValue::new(a).speed(speed).fixed_decimals(3).suffix(unit)).on_hover_text(format!("{label} {}", AXIS_NAME[k]));
                }
            });
        };
        row(ui, "Move", &mut n.shift, 0.01, "");
        row(ui, "Turn", &mut n.turn, 0.5, "\u{b0}");
        row(ui, "Stretch", &mut n.stretch, 0.01, "");
        self.gizmo.nums = n;
        let free = !self.mesh.mask.is_empty();
        ui.horizontal(|ui| {
            let can = self.gizmo.nums != Numbers { scale: self.gizmo.nums.scale, ..Numbers::default() };
            if ui.add_enabled(can, egui::Button::new("Pose it")).on_hover_text("Do the move, turn and stretch above to the free clay, about the pivot, as one undo step").clicked() {
                self.pose_by_numbers();
            }
            if ui.add_enabled(can, egui::Button::new("Clear")).clicked() {
                self.gizmo.nums = Numbers { scale: self.gizmo.nums.scale, ..Numbers::default() };
            }
        });
        ui.label(egui::RichText::new(if free { "Masked clay holds; free clay follows, softer where the mask is." } else { "Nothing is masked, so all of it follows. Paint a mask (Ctrl and drag) to hold part still." }).font(theme::medium(11.0)).color(pal().text_3));
    }

    /// What undo and redo did to the object's place (a step that moved the object), carried out here since the placement lives in the window.
    pub(super) fn carry_out_place(&mut self) {
        if self.dirty.place == [0; 12] {
            return;
        }
        let bits = place_bits(self.object);
        let now: [u32; 12] = std::array::from_fn(|i| bits[i] ^ self.dirty.place[i]);
        self.object = place_from_bits(now);
        self.dirty.place = [0; 12];
        self.rev += 1;
        self.drawn = None;
    }
}

/// `0.1` rather than `0.100000`.
fn trim(x: f32) -> String {
    let s = format!("{x:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Draws the gizmo: back halves of the rings faint, the planes, the arrows with heads, the boxes, and the middle. The handle that's
/// lit (under the pointer or being dragged) goes brass, and while one is being dragged the others step back.
fn paint(p: &egui::Painter, s: &Space, g: &Gizmo, lit_handle: Option<Handle>, dragging: bool, pose: bool) {
    let Some(c) = s.at(g.pivot) else { return };
    let towards = s.cam.towards_eye(g.pivot);
    let fade = |col: Color32, h: Handle| if dragging && lit_handle != Some(h) { col.gamma_multiply(0.35) } else { col };
    // Rings first, so arrows and boxes sit over them.
    for i in 0..3 {
        let h = Handle::Turn(i);
        let on = lit_handle == Some(h);
        let col = fade(lit(AXIS[i], on), h);
        let pts = g.ring(i, 72);
        for k in 0..pts.len() {
            let (a, b) = (pts[k], pts[(k + 1) % pts.len()]);
            let front = ((a + b) * 0.5 - g.pivot).dot(towards) >= 0.0;
            if let (Some(a), Some(b)) = (s.at(a), s.at(b)) {
                let w = if on { 3.4 } else { 2.0 };
                p.line_segment([a, b], Stroke::new(w, if front { col } else { col.gamma_multiply(0.3) }));
            }
        }
    }
    for i in 0..3 {
        let h = Handle::Plane(i);
        let on = lit_handle == Some(h);
        let q = g.plane(i);
        if let (Some(a), Some(b), Some(cc), Some(d)) = (s.at(q[0]), s.at(q[1]), s.at(q[2]), s.at(q[3])) {
            let col = fade(lit(AXIS[i], on), h);
            p.add(Shape::convex_polygon(vec![a, b, cc, d], col.gamma_multiply(if on { 0.6 } else { 0.28 }), Stroke::new(1.2, col.gamma_multiply(0.9))));
        }
    }
    for i in 0..3 {
        let h = Handle::Move(i);
        let on = lit_handle == Some(h);
        let col = fade(lit(AXIS[i], on), h);
        let (a, z) = g.arrow(i);
        if let (Some(a), Some(z)) = (s.at(a), s.at(z)) {
            let v = z - a;
            if v.length() > 1.0 {
                let u = v / v.length();
                let n = Vec2::new(-u.y, u.x);
                let neck = z - u * 14.0;
                p.line_segment([a, neck], Stroke::new(if on { 4.0 } else { 2.6 }, col));
                p.add(Shape::convex_polygon(vec![z + u * 4.0, neck + n * 5.5, neck - n * 5.5], col, Stroke::NONE));
                // Which axis it is, a little past the head.
                p.text(z + u * 16.0, Align2::CENTER_CENTER, AXIS_NAME[i], theme::medium(11.0), col.gamma_multiply(0.85));
            }
        }
        let h = Handle::Scale(i);
        let on = lit_handle == Some(h);
        if let Some(b) = s.at(g.box_at(i)) {
            let col = fade(lit(AXIS[i], on), h);
            let r = Rect::from_center_size(b, Vec2::splat(if on { 13.0 } else { 10.0 }));
            p.rect(r, 2.0, col, Stroke::new(1.2, pal().ground), egui::StrokeKind::Outside);
        }
    }
    let on = lit_handle == Some(Handle::Uniform);
    let r = Rect::from_center_size(c, Vec2::splat(if on { 18.0 } else { 15.0 }));
    p.rect(r, 4.0, if on { pal().accent_hover } else { pal().text_2 }, Stroke::new(1.5, pal().ground), egui::StrokeKind::Outside);
    p.circle_filled(c, 2.0, pal().ground);
    if pose {
        // A pose works on the clay, not the object: a brass ring round the middle says so.
        p.circle_stroke(c, 12.0, Stroke::new(1.4, pal().accent.gamma_multiply(0.8)));
    }
}
