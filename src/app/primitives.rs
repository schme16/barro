//! The window's side of primitives (`primitives.rs`): starting one (File > New, the Objects panel's Add, Shift+A at the pointer), the
//! popover whose sliders rebuild it while they move, and "Make it clay", which ends the editing.
//!
//! A primitive is made on a worker, mesh, save pages and the undo side all at once, and swapped in the way any whole new mesh is
//! (`install_mesh`: the old one is let go of on a thread and the card is sent the new one a slice a frame), so a slider can be dragged
//! across a big shape and the view keeps turning. It stays *live* until something else touches the model: the first stroke, a mask, a
//! level step, a remesh, another object made active, an undo. That is the moment it becomes plain clay, and when it replaced an
//! object, the moment the replacing is put on the undo stack as one step (so undo brings the old object back).

use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

use egui::{Align2, Context, Pos2, RichText};
use glam::{Affine3A, Vec3};

use super::BarroApp;
use crate::keymap::Action;
use super::levels::{pool, short_count};
use crate::history::MeshData;
use crate::io::snapshot::PageCache;
use crate::mesh::SculptMesh;
use crate::primitives::{Kind, MAX_DETAIL, MAX_LEVEL, MIN_DETAIL, Settings};
use crate::theme::{self, pal};

/// Where a made primitive goes.
#[derive(Clone, PartialEq, Debug)]
pub enum Intent {
    /// The whole scene is replaced (File > New). `live` leaves it open to editing.
    Scene { live: bool },
    /// A new object next to the one in hand, at this place.
    Add { place: Vec3 },
    /// The object in hand is swapped for it, where it stands.
    Replace,
    /// The settings moved: the live primitive is made again.
    Rebuild,
    /// A copy of another object, made on the worker so a big one doesn't hold the window: its name, and whether it is shown, ghosted and where it stands.
    Copy { visible: bool, ghost: bool, transform: Affine3A },
}

/// What the worker brings back.
struct Made {
    mesh: SculptMesh,
    pos_cache: PageCache<Vec3>,
    /// The mesh as undo keeps it, and for a replacement the object it replaced.
    after: Option<MeshData>,
    before: Option<MeshData>,
}

struct Job {
    rx: Receiver<Result<Made, String>>,
    intent: Intent,
    /// What it is a shape of, or the copy's name.
    kind: Kind,
    name: String,
}

/// A primitive that is still being edited.
struct Live {
    kind: Kind,
    /// Whether it replaced an object (and so owes undo a step when it's done).
    replaced: bool,
    /// The object it is, once there is one.
    object: Option<u64>,
    before: Option<MeshData>,
    after: Option<MeshData>,
    /// How many steps undo held when it began: any more means something else changed the model.
    steps: usize,
}

/// The menu Shift+A opens at the pointer.
pub struct Menu {
    at: Pos2,
    /// Where the pointer is on the surface, and which way that faces.
    hit: Option<(Vec3, Vec3)>,
    /// Opened this frame, so the click that opened it doesn't close it.
    fresh: bool,
}

pub struct Prims {
    /// Each shape's own settings, kept for the next time.
    all: [Settings; Kind::EVERY.len()],
    live: Option<Live>,
    job: Option<Job>,
    /// The settings moved while a build was under way: one more is wanted when it's done.
    again: bool,
    pub menu: Option<Menu>,
    ids: Option<(egui::Id, egui::Id)>,
    /// `BARRO_SHAPE=<name>` opens with that shape live (the captures use it).
    startup: Option<Kind>,
    /// A recipe's shape (`recipe_play.rs`): where the next object made stands and what it is called.
    recipe_next: Option<(Affine3A, String)>,
}

impl Default for Prims {
    fn default() -> Prims {
        Prims { all: Kind::EVERY.map(Settings::starting), live: None, job: None, again: false, menu: None, ids: None, recipe_next: None, startup: std::env::var("BARRO_SHAPE").ok().and_then(|n| Kind::EVERY.into_iter().find(|k| k.name().eq_ignore_ascii_case(n.trim()))) }
    }
}

impl Prims {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// A new model or a file opened: whatever was being made goes.
    pub fn cancel(&mut self) {
        self.live = None;
        self.job = None;
        self.again = false;
    }

    fn settings(&self, kind: Kind) -> Settings {
        self.all[kind as usize]
    }

    /// What a recipe asks of a shape, kept as the shape's own numbers for the build that follows.
    fn set_settings(&mut self, s: Settings) {
        self.all[s.kind as usize] = s.fitted();
    }

    /// The same, for a scene in `unit`: a starter figure is a real size, so it takes as many units to the metre as the scene has.
    fn settings_in(&self, kind: Kind, unit: crate::units::Unit) -> Settings {
        Settings { per_m: 1000.0 / unit.mm(), ..self.settings(kind) }
    }
}

impl BarroApp {
    /// Starts a primitive: made on a worker, and swapped in when it's done.
    pub(super) fn prim_start(&mut self, ctx: &Context, kind: Kind, intent: Intent) {
        if self.prims.job.is_some() || self.switch_blocked().is_some() && !matches!(intent, Intent::Scene { .. }) {
            return;
        }
        if matches!(intent, Intent::Replace) && self.objs.why_not().is_some() {
            return;
        }
        // Something being edited is done with: the new one is what's in hand.
        self.prim_commit();
        self.prim_spawn(ctx, kind, intent);
    }

    fn prim_spawn(&mut self, ctx: &Context, kind: Kind, intent: Intent) {
        let settings = self.prims.settings_in(kind, self.print.unit);
        let replacing = (matches!(intent, Intent::Replace)).then(|| (self.snapshot_active(), self.mesh.multi.clone(), self.mesh.skin().cloned()));
        let ctx2 = ctx.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool().install(|| {
                    let mesh = settings.build();
                    let pos_cache = PageCache::build(&mesh.pos);
                    let after = Some(MeshData::of(&mesh));
                    let before = replacing.map(|(snap, multi, skin)| {
                        let scene = snap.into_scene();
                        let mask: Vec<f32> = scene.layers.iter().find(|l| l.name == crate::mask::LAYER).map(|l| l.values.clone()).unwrap_or_default();
                        MeshData { pos: scene.pos, tris: scene.tris, mask, colour: scene.colour, hidden: scene.hidden, sets: scene.sets, multi, layers: None, skin }
                    });
                    Ok(Made { mesh, pos_cache, after, before })
                })
            }));
            let done = done.unwrap_or_else(|_| Err("something went wrong inside Barro while making it".to_string()));
            let _ = tx.send(done);
            ctx2.request_repaint();
        });
        self.prims.job = Some(Job { rx, intent, kind, name: kind.name().to_string() });
    }

    /// A copy of object `i` as a new object, made on a worker (a big one takes a while to build its adjacency and pages).
    pub(super) fn prim_copy(&mut self, ctx: &Context, i: usize, name: String, visible: bool, ghost: bool, transform: Affine3A) {
        if self.prims.job.is_some() || i >= self.objs.len() {
            return;
        }
        let snap = self.snapshot_of(|_, k| k == i);
        let multi = if i == self.objs.active { self.mesh.multi.clone() } else { self.objs.list[i].parked.as_ref().and_then(|s| s.mesh.multi.clone()) };
        let ctx2 = ctx.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool().install(|| {
                    let scene = snap.into_scene();
                    let mask: Vec<f32> = scene.layers.iter().find(|l| l.name == crate::mask::LAYER).map(|l| l.values.clone()).unwrap_or_default();
                    let mesh = MeshData { pos: scene.pos, tris: scene.tris, mask, colour: scene.colour, hidden: scene.hidden, sets: scene.sets, multi, layers: None, skin: None }.into_mesh();
                    let pos_cache = PageCache::build(&mesh.pos);
                    Ok(Made { mesh, pos_cache, after: None, before: None })
                })
            }));
            let done = done.unwrap_or_else(|_| Err("something went wrong inside Barro while copying it".to_string()));
            let _ = tx.send(done);
            ctx2.request_repaint();
        });
        self.prims.job = Some(Job { rx, intent: Intent::Copy { visible, ghost, transform }, kind: Kind::Sphere, name });
    }

    /// Ends the editing of a primitive that's live: it is clay from here on.
    pub(super) fn prim_commit(&mut self) {
        let Some(live) = self.prims.live.take() else { return };
        self.prims.again = false;
        if live.replaced
            && let (Some(before), Some(after)) = (live.before, live.after)
        {
            self.history.push_topology(before, after);
            self.history.label(format!("Replace with {}", live.kind.name().to_lowercase()));
        }
        self.files.changed();
    }

    /// Whether the model is a primitive that can still be changed by its settings.
    fn prim_attached(&self) -> bool {
        self.prims.live.as_ref().is_some_and(|l| l.object == Some(self.objs.current().id) && self.pending.is_none())
    }

    /// Once a frame: takes a finished primitive, ends the editing when something else has touched the model, and draws the popover.
    pub(super) fn prim_frame(&mut self, ctx: &Context) {
        if let Some(kind) = self.prims.startup.take() {
            self.prim_new_scene(ctx, kind);
        }
        if let Some(live) = &self.prims.live
            && self.prim_attached()
        {
            let touched = self.active.is_some() || self.history.len() != live.steps || self.levels.busy() || self.remesh.busy() || self.decimate.busy() || self.retopo.busy() || self.sets.busy() || self.mask_tools.busy();
            if touched {
                self.prim_commit();
            }
        } else if let Some(live) = &self.prims.live
            && live.object.is_some_and(|id| self.objs.index_of(id).is_none())
        {
            // The object it was is gone.
            self.prims.live = None;
        } else if self.prims.live.as_ref().is_some_and(|l| l.object.is_some()) && self.pending.is_none() {
            // Another object was made active: this one is done.
            self.prim_commit();
        }
        if let Some(job) = &self.prims.job {
            match job.rx.try_recv() {
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(50)),
                Err(TryRecvError::Disconnected) => self.prims.job = None,
                Ok(result) => {
                    let Job { intent, kind, name, .. } = self.prims.job.take().unwrap();
                    match result {
                        Err(why) => self.files.problem = Some(format!("Couldn't make {}: {why}.", name.to_lowercase())),
                        Ok(made) => self.prim_arrived(ctx, intent, kind, name, made),
                    }
                }
            }
        }
        // The sliders moved while it was being made: once more, with where they are now.
        if self.prims.again && self.prims.job.is_none() && self.prim_attached() {
            self.prims.again = false;
            if let Some(kind) = self.prims.live.as_ref().map(|l| l.kind) {
                self.prim_spawn(ctx, kind, Intent::Rebuild);
            }
        }
        self.prim_ui(ctx);
    }

    fn prim_arrived(&mut self, ctx: &Context, intent: Intent, kind: Kind, name: String, made: Made) {
        let Made { mesh, pos_cache, after, before } = made;
        match intent {
            Intent::Rebuild => {
                // Dropped if it was made clay meanwhile.
                if self.prim_attached() {
                    self.install_mesh(mesh, pos_cache, true, false);
                    self.dyntopo.topo.stale();
                    if let Some(l) = &mut self.prims.live {
                        l.after = after;
                    }
                    self.files.changed();
                }
            }
            Intent::Replace => {
                self.install_mesh(mesh, pos_cache, true, false);
                self.dyntopo.topo.stale();
                self.level = 0;
                let name = self.objs.unique_name(kind.name());
                self.objs.current_mut().name = name;
                let steps = self.history.len();
                self.prims.live = Some(Live { kind, replaced: true, object: Some(self.objs.current().id), before, after, steps });
                self.files.changed();
            }
            Intent::Copy { visible, ghost, transform } => {
                let slot = self.new_slot(mesh, pos_cache);
                let at = self.objs.add(&name, slot);
                let before = self.pick_now();
                let o = &mut self.objs.list[at];
                (o.visible, o.ghost, o.transform) = (visible, ghost, transform);
                let id = o.id;
                self.pending = Some(id);
                self.note_added(vec![id], before);
                self.files.changed();
                ctx.request_repaint();
            }
            Intent::Add { place } => {
                let slot = self.new_slot(mesh, pos_cache);
                let at = self.objs.add(kind.name(), slot);
                // A recipe says where it stands (turned and scaled too) and what it is called, if that name is free.
                let wanted = self.prims.recipe_next.take();
                self.objs.list[at].transform = wanted.as_ref().map_or(Affine3A::from_translation(place), |w| w.0);
                if let Some((_, name)) = wanted
                    && self.objs.list.iter().all(|o| o.name != name)
                {
                    self.objs.list[at].name = name;
                }
                let id = self.objs.list[at].id;
                let before = self.pick_now();
                self.note_added(vec![id], before);
                // Everything in the scene in view, so the new one is never off the screen (a starter comes in at its real size, which can be well bigger than the model it is added beside).
                let b = self.scene_bounds();
                self.cam.frame(b.centre(), b.radius());
                // It is made the one in hand once the card has it; until then it is the one being edited, with nothing to commit.
                self.pending = Some(id);
                // A starter figure has no sliders to keep it live for.
                self.prims.live = kind.figure().is_none().then(|| Live { kind, replaced: false, object: Some(id), before: None, after, steps: 0 });
                self.files.changed();
                ctx.request_repaint();
            }
            Intent::Scene { live } => {
                self.install_mesh(mesh, pos_cache, true, true);
                self.level = if kind == Kind::Sphere && !live { self.prims.settings(kind).level } else { 0 };
                self.levels.cancel();
                self.remesh.cancel();
                self.decimate.cancel();
                self.retopo.cancel();
                self.history.clear();
                self.sets.reset();
                self.objs.reset(kind.name());
                self.pending = None;
                self.object = Affine3A::IDENTITY;
                if let Some(r) = &mut self.renderer {
                    r.clear_parked();
                }
                self.files.untitled();
                self.refs_clear();
                self.prims.live = (live && kind.figure().is_none()).then(|| Live { kind, replaced: false, object: Some(self.objs.current().id), before: None, after, steps: self.history.len() });
                // A recipe's first shape stands where it says and is called what it says.
                let placed = self.prims.recipe_next.take();
                if let Some((place, name)) = &placed {
                    self.object = *place;
                    let o = self.objs.current_mut();
                    o.transform = *place;
                    o.name = name.clone();
                }
                let b = if placed.is_some() { self.scene_bounds() } else { self.mesh.bounds() };
                self.cam.frame(b.centre(), b.radius());
            }
        }
    }

    /// File > New > a shape: the whole scene is the shape, and it stays live.
    pub(super) fn prim_new_scene(&mut self, ctx: &Context, kind: Kind) {
        self.prim_commit();
        self.prims.cancel();
        self.prim_spawn(ctx, kind, Intent::Scene { live: true });
    }

    /// A shape a recipe asks for, made the way the menus make one (`Intent::Add`, or File > New for the first), standing where it says and called what it says.
    pub(super) fn prim_recipe(&mut self, ctx: &Context, settings: Settings, transform: Affine3A, name: &str, new_scene: bool) -> Result<(), String> {
        if self.prims.busy() {
            return Err("another shape is still being made".to_string());
        }
        if !new_scene && let Some(why) = self.switch_blocked() {
            return Err(why.to_string());
        }
        self.prim_commit();
        self.prims.set_settings(settings);
        self.prims.recipe_next = Some((transform, name.to_string()));
        if new_scene {
            self.prims.cancel();
            self.prim_spawn(ctx, settings.kind, Intent::Scene { live: false });
        } else {
            self.prim_spawn(ctx, settings.kind, Intent::Add { place: Vec3::from(transform.translation) });
        }
        Ok(())
    }

    /// File > New > Sphere at a level: the sphere Barro starts with, made on a worker, with no popover.
    pub(super) fn prim_new_sphere(&mut self, ctx: &Context, level: u32) {
        self.prim_commit();
        self.prims.cancel();
        let s = &mut self.prims.all[Kind::Sphere as usize];
        *s = Settings { level, radius: 1.0, ..*s }.fitted();
        self.prim_spawn(ctx, Kind::Sphere, Intent::Scene { live: false });
    }

    /// What Shift+A asks: a menu of shapes at the pointer, if it is over the view.
    pub(super) fn prim_keys(&mut self, ctx: &Context) {
        let asked = self.keys.fired(ctx, Action::NewShape);
        if !asked || self.active.is_some() || self.nav.is_some() {
            return;
        }
        let Some(p) = ctx.input(|i| i.pointer.hover_pos()).filter(|p| self.view_rect.contains(*p)) else { return };
        let (origin, dir) = self.ray(self.view_rect, p);
        let hit = self.pick_object(origin, dir).map(|(i, t)| {
            let m = if i == self.objs.active { &self.mesh } else { &self.objs.list[i].parked.as_ref().expect("an object that isn't active is parked").mesh };
            let point = origin + dir * t;
            // Which way the surface faces there: found in the object's own space and turned into the scene's.
            let place = self.transform_of(i);
            let inv = place.inverse();
            let n = m.raycast(inv.transform_point3(origin), inv.transform_vector3(dir).normalize()).and_then(|(_, tri)| m.tris.get(tri as usize).copied()).map_or(-dir, |t| {
                let (a, b, c) = (m.pos[t[0] as usize], m.pos[t[1] as usize], m.pos[t[2] as usize]);
                let n = place.transform_vector3((b - a).cross(c - a)).normalize_or_zero();
                if n.dot(dir) > 0.0 { -n } else { n }
            });
            (point, n)
        });
        self.prims.menu = Some(Menu { at: p, hit, fresh: true });
    }

    /// What the Objects panel's Add or the pointer menu chose.
    pub(super) fn prim_chosen(&mut self, ctx: &Context, kind: Kind, replace: bool, hit: Option<(Vec3, Vec3)>) {
        if replace {
            if !self.layers_gate(super::layerwork::Ask::Bake("Replacing the model with a shape builds it again")) {
                return;
            }
            self.prim_start(ctx, kind, Intent::Replace);
        } else {
            // On the surface the pointer was over, standing on it; or at the middle of the scene.
            let place = hit.map_or(Vec3::ZERO, |(p, n)| p + n * self.prims.settings_in(kind, self.print.unit).support(n));
            self.prim_start(ctx, kind, Intent::Add { place });
        }
    }

    /// The pointer menu and the popover.
    fn prim_ui(&mut self, ctx: &Context) {
        let (menu_id, pop_id) = *self.prims.ids.get_or_insert_with(|| (egui::Id::unique("shape menu"), egui::Id::unique("primitive popover")));
        if let Some(menu) = &mut self.prims.menu {
            let mut chosen = None;
            let (at, hit) = (menu.at, menu.hit);
            let fresh = std::mem::take(&mut menu.fresh);
            let area = egui::Area::new(menu_id).order(egui::Order::Foreground).fixed_pos(at).show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.label(RichText::new(if hit.is_some() { "Add a shape here" } else { "Add a shape" }).color(pal().text_2));
                    crate::primitives::shape_menu(ui, &mut chosen);
                });
            });
            // A press on the menu or on its submenu (both are foreground layers) is a pick; one anywhere else closes it.
            let over_menu = ctx.input(|i| i.pointer.interact_pos()).and_then(|p| ctx.layer_id_at(p)).is_some_and(|l| l.order == egui::Order::Foreground);
            let _ = &area;
            let outside = !fresh && ctx.input(|i| i.pointer.any_pressed()) && !over_menu;
            if chosen.is_some() || outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.prims.menu = None;
            }
            if let Some((kind, replace)) = chosen {
                self.prim_chosen(ctx, kind, replace, hit);
            }
        }
        let Some(live) = &self.prims.live else { return };
        if !self.prim_attached() && !(live.object.is_some() && self.pending.is_some()) {
            return;
        }
        let kind = live.kind;
        let mut s = self.prims.settings(kind);
        let was = s;
        let mut clay = false;
        let p = pal();
        // The blobs' triangles come from the lattice, so the popover reads them off the mesh in hand rather than making the blob to count them.
        let blob_tris = self.mesh.tris.len();
        egui::Area::new(pop_id).anchor(Align2::LEFT_TOP, [214.0, 68.0]).show(ctx, |ui| {
            egui::Frame::new().fill(p.panel).stroke(egui::Stroke::new(1.0, p.panel_line)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
                ui.set_width(240.0);
                ui.label(RichText::new(kind.name()).font(theme::medium(14.0)).color(p.text));
                ui.add_space(4.0);
                settings_ui(ui, &mut s);
                ui.add_space(4.0);
                ui.label(RichText::new(format!("{} triangles", short_count(if kind == Kind::Blobs { blob_tris } else { s.triangles() }))).font(theme::mono(12.0)).color(p.text_2));
                ui.add_space(6.0);
                clay = ui.button("Make it clay").on_hover_text("Stop editing the shape and sculpt it. The first stroke does the same").clicked();
            });
        });
        if s != was {
            self.prims.all[kind as usize] = s;
            self.prims.again = true;
            ctx.request_repaint();
        }
        if clay {
            self.prim_commit();
        }
    }
}

/// A row: a name, a slider and its number.
fn row(ui: &mut egui::Ui, name: &str, value: &mut f32, range: std::ops::RangeInclusive<f32>, log: bool, tip: &str) {
    ui.horizontal(|ui| {
        ui.add_sized([74.0, 18.0], egui::Label::new(RichText::new(name).color(pal().text_2)));
        ui.add(egui::Slider::new(value, range).logarithmic(log).show_value(false)).on_hover_text(tip);
        ui.label(RichText::new(format!("{:.2}", *value)).font(theme::mono(12.0)).color(pal().text));
    });
}

fn count_row(ui: &mut egui::Ui, name: &str, value: &mut u32, range: std::ops::RangeInclusive<u32>, tip: &str) {
    ui.horizontal(|ui| {
        ui.add_sized([74.0, 18.0], egui::Label::new(RichText::new(name).color(pal().text_2)));
        ui.add(egui::Slider::new(value, range).show_value(false)).on_hover_text(tip);
        ui.label(RichText::new(value.to_string()).font(theme::mono(12.0)).color(pal().text));
    });
}

/// The sliders of a shape.
fn settings_ui(ui: &mut egui::Ui, s: &mut Settings) {
    let (lo, hi) = (0.05, 8.0);
    match s.kind {
        Kind::Sphere => {
            row(ui, "Radius", &mut s.radius, lo..=hi, true, "How big across, from the middle to the surface");
            count_row(ui, "Detail", &mut s.level, 2..=MAX_LEVEL, "How finely it is cut: each step is four times the triangles");
        }
        Kind::RoundedCube => {
            row(ui, "Width", &mut s.size.x, lo..=hi, true, "Across, left to right");
            row(ui, "Height", &mut s.size.y, lo..=hi, true, "Up and down");
            row(ui, "Depth", &mut s.size.z, lo..=hi, true, "Front to back");
            // What is shown is what the shape can have now; what was asked for is kept until the slider is touched (a thin box and back).
            let top = (s.size.min_element() * 0.5).max(0.01);
            let mut shown = s.rounding.min(top);
            let was = shown;
            row(ui, "Rounding", &mut shown, 0.0..=top, false, "How far the edges and corners are rounded off: none is a sharp box, all the way is a sphere");
            if shown != was {
                s.rounding = shown;
            }
        }
        Kind::Capsule => {
            row(ui, "Radius", &mut s.radius, lo..=hi, true, "How thick the tube is, and its round ends");
            let floor = s.radius * 2.0;
            let mut shown = s.size.y.max(floor);
            let was = shown;
            row(ui, "Height", &mut shown, floor..=(hi * 2.0).max(floor), true, "From the tip of one end to the tip of the other");
            if shown != was {
                s.size.y = shown;
            }
        }
        Kind::Cylinder => {
            row(ui, "Radius", &mut s.radius, lo..=hi, true, "How thick the tube is");
            row(ui, "Height", &mut s.size.y, lo..=hi * 2.0, true, "How tall");
            ui.checkbox(&mut s.caps, "Flat ends").on_hover_text("Off leaves it a tube you can see through");
        }
        Kind::Torus => {
            row(ui, "Radius", &mut s.radius, lo..=hi, true, "From the middle of the ring to the middle of its tube");
            let top = (s.radius * 0.99).max(0.02);
            let mut shown = s.thickness.clamp(0.01, top);
            let was = shown;
            row(ui, "Thickness", &mut shown, 0.01..=top, true, "The tube's own radius");
            if shown != was {
                s.thickness = shown;
            }
        }
        Kind::Plane => {
            row(ui, "Width", &mut s.size.x, lo..=hi * 2.0, true, "Left to right");
            row(ui, "Depth", &mut s.size.z, lo..=hi * 2.0, true, "Front to back");
        }
        Kind::Eye => {
            row(ui, "Radius", &mut s.radius, lo..=hi, true, "How big the eyeball is, from its middle to its surface");
            row(ui, "Iris", &mut s.iris, 5.0..=80.0, false, "How wide the iris is, as the angle in degrees from the front to its edge: 30 is a real eye's, more is a stylised one's");
            // The pupil is always inside the iris: what is shown is the pupil as the iris leaves room for it, and what was asked for is kept until the slider is touched.
            let top = (s.iris * 0.9).max(2.0);
            let mut shown = s.pupil.clamp(2.0, top);
            let was = shown;
            row(ui, "Pupil", &mut shown, 2.0..=top, false, "How wide the pupil is, as the angle in degrees from the front to its edge. It is always inside the iris");
            if shown != was {
                s.pupil = shown;
            }
            row(ui, "Iris dish", &mut s.dish, 0.0..=2.0, false, "How far the iris sinks: 0 follows the ball, 1 is flat across, more is hollow (a gentle dish is just over 1)");
            ui.label(RichText::new("Face sets: 1 sclera, 2 iris, 3 pupil. Mirror it across X for the other eye.").size(11.5).color(pal().text_3));
        }
        Kind::Cornea => {
            row(ui, "Radius", &mut s.radius, lo..=hi * 1.1, true, "The shell's radius: a few per cent more than the eye's, so it stands clear of the iris");
            row(ui, "Reach", &mut s.cap, 15.0..=180.0, false, "How far round from the front it goes, as the angle in degrees to its edge: 180 is a whole ball");
        }
        Kind::Blobs => blobs_ui(ui, s),
        _ => {
            ui.label(RichText::new("Made of parts, so there is nothing to slide. Isolate one in the Face sets panel, and remesh or subdivide it to change how fine it is.").size(11.5).color(pal().text_3));
        }
    }
    if s.kind == Kind::Blobs {
        count_row(ui, "Detail", &mut s.detail, crate::blobs::MIN_DETAIL..=MAX_DETAIL, "How many cells along the longest side of the blob, so how fine the mesh Make it clay gives you is. A ball thinner than half a cell makes the cells finer than this");
    } else if s.kind != Kind::Sphere && s.kind.figure().is_none() {
        count_row(ui, "Detail", &mut s.detail, MIN_DETAIL..=MAX_DETAIL, "How many quads along the longest side. They are all about the same size, so it is the same fineness all over");
    }
}

/// The balls of a blob: a row of buttons to pick one, and sliders for the one picked, then the blend that melts them together.
fn blobs_ui(ui: &mut egui::Ui, s: &mut Settings) {
    use crate::blobs::MAX_BALLS;
    let b = &mut s.blobs;
    *b = b.fitted();
    ui.horizontal_wrapped(|ui| {
        for i in 0..b.count {
            if ui.selectable_label(b.picked == i, (i + 1).to_string()).on_hover_text("Move this ball or capsule").clicked() {
                b.picked = i;
            }
        }
        if ui.add_enabled(b.count < MAX_BALLS, egui::Button::new("+")).on_hover_text("Another ball beside this one").clicked() {
            b.add();
        }
        if ui.add_enabled(b.count > 1, egui::Button::new("Remove")).on_hover_text("Take this ball away").clicked() {
            b.remove();
        }
    });
    let at = b.picked;
    let ball = &mut b.balls[at];
    let (lo, hi) = (-6.0, 6.0);
    let was = ball.is_capsule();
    let mut capsule = was;
    // Moving a ball carries its far end with it, so a capsule keeps its length and slope.
    let mut moved = ball.a;
    row(ui, if capsule { "Start X" } else { "X" }, &mut moved.x, lo..=hi, false, "Left to right");
    row(ui, if capsule { "Start Y" } else { "Y" }, &mut moved.y, lo..=hi, false, "Up and down");
    row(ui, if capsule { "Start Z" } else { "Z" }, &mut moved.z, lo..=hi, false, "Front to back");
    let by = moved - ball.a;
    ball.a += by;
    ball.b += by;
    row(ui, "Radius", &mut ball.radius, 0.05..=4.0, true, "How thick it is, from its middle (or its line) to its surface");
    ui.checkbox(&mut capsule, "Capsule").on_hover_text("A line of balls from one end to the other, with its own far end to move");
    if capsule != was {
        ball.b = if capsule { ball.a + Vec3::new(0.0, ball.radius * 2.5, 0.0) } else { ball.a };
    }
    if capsule {
        // The far end is moved by itself, kept off the start so it stays a capsule.
        let mut end = ball.b;
        row(ui, "End X", &mut end.x, lo..=hi, false, "Where the far end is, left to right");
        row(ui, "End Y", &mut end.y, lo..=hi, false, "Where the far end is, up and down");
        row(ui, "End Z", &mut end.z, lo..=hi, false, "Where the far end is, front to back");
        ball.b = if end == ball.a { end + Vec3::new(0.0, 0.01, 0.0) } else { end };
    }
    row(ui, "Blend", &mut b.blend, 0.0..=3.0, false, "How far the balls melt into each other: a neck fills where two surfaces are closer than this. None is a plain union with a crease");
    ui.label(RichText::new("Make it clay joins them into one mesh to sculpt.").size(11.5).color(pal().text_2));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_starter_added_to_a_scene_comes_in_at_its_real_height_in_the_scenes_unit() {
        use crate::units::Unit;
        let p = Prims::default();
        for (unit, per_m) in [(Unit::Mm, 1000.0), (Unit::Cm, 100.0), (Unit::M, 1.0)] {
            let s = p.settings_in(Kind::Child, unit);
            assert!((s.per_m - per_m).abs() < 1e-3);
            let b = s.build().bounds();
            let height = (b.max.y - b.min.y) / per_m;
            assert!((height - 1.15).abs() < 0.01, "{unit:?}: a child is {height} m tall");
        }
    }

    #[test]
    fn each_shape_remembers_its_own_numbers() {
        let mut p = Prims::default();
        let torus = p.settings(Kind::Torus);
        p.all[Kind::Capsule as usize].radius = 0.2;
        assert_eq!(p.settings(Kind::Torus), torus);
        assert_eq!(p.settings(Kind::Capsule).radius, 0.2);
        assert!(!p.busy());
    }

    #[test]
    fn the_starting_shapes_are_inside_what_the_sliders_allow() {
        for kind in Kind::ALL {
            let s = Settings::starting(kind);
            assert_eq!(s, s.fitted(), "{kind:?}");
            assert!(s.triangles() > 100 && s.triangles() < 100_000, "{kind:?}: {}", s.triangles());
        }
    }
}
