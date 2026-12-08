//! The window's side of the voxel remesh: the **Remesh** menu and its size slider, V held and dragged on
//! the model, Ctrl+R, the worker (`remesh.rs`), the pill that says how far along it is and lets you stop it, and
//! the swap of the finished mesh into the window (the same one a new level uses, so it undoes and the card gets it
//! a slice a frame).
//!
//! While the size is being set (the slider held, or V held) the voxel grid is drawn on the clay by the shader,
//! lined up with the lattice the remesh samples, so what you see is what the cells will be.

use crate::theme::Menus as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use egui::{Context, RichText};
use glam::Vec3;

use super::BarroApp;
use crate::keymap::Action;
use super::levels::{pool, short_count};
use crate::history::MeshData;
use crate::io::Progress;
use crate::io::snapshot::PageCache;
use crate::mesh::SculptMesh;
use crate::multires::MAX_TRIS;
use crate::remesh::{self, Ctl, Stop};
use crate::theme::{self, pal};

/// What a finished remesh brings back.
pub struct Done {
    mesh: SculptMesh,
    pos_cache: PageCache<Vec3>,
    before: MeshData,
    after: MeshData,
    worker_ms: f32,
}

struct Job {
    size: f32,
    progress: Progress,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<Done, Stop>>,
    started: Instant,
    /// Made with Keep sharp edges: when it lands the shading is split at the edges too, if it wasn't already (`sharp_shading`).
    sharp: bool,
}

/// The smooth angle a remesh with Keep sharp edges turns on when it is Off. The edges are put back, but shaded from points averaged across them over
/// uneven triangles they came out as wavy bands along each edge, which read as ripples in the clay (task 165). 40 degrees is what a printed part uses.
const SHARP_SHADING: f32 = 40.0;

#[derive(Default)]
pub struct Remesh {
    job: Option<Job>,
    /// The voxel size, in the model's own units. Starts from what the model has until you move it.
    size: f32,
    chosen: bool,
    /// The surface area the size is turned into a triangle count with, and when it was last worked out.
    area: f32,
    area_at: Option<(Instant, usize)>,
    /// The slider or V is being held this frame, so the grid shows.
    sizing: bool,
    /// Asking whether to drop the levels before going on.
    confirm: bool,
    /// Keep the old surface's sharp edges and corners instead of rounding them to the voxel size (`remesh::remesh_opts`).
    sharp: bool,
    /// The pill's and the size line's ids, made once so a click on the pill's button lands on the same area it pressed.
    ids: Option<(egui::Id, egui::Id)>,
    /// The last remesh's timings, for the bench.
    pub last: Option<Timing>,
}

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub size: f32,
    pub worker_ms: f32,
    pub wall_ms: f32,
    pub swap_ms: f32,
    pub tris: usize,
}

impl Remesh {
    /// A remesh that starts with Keep sharp edges set as given.
    pub fn with_sharp(sharp: bool) -> Remesh {
        Remesh { sharp, ..Default::default() }
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// Drops one under way (a new or opened model): the worker is told to stop.
    pub fn cancel(&mut self) {
        if let Some(j) = self.job.take() {
            j.cancel.store(true, Ordering::Relaxed);
        }
        self.confirm = false;
    }

    /// Sets the voxel size (the bench's way in, and a recipe's).
    pub fn set_size(&mut self, size: f32) {
        self.size = size;
        self.chosen = true;
    }

    /// Ticks or clears Keep sharp edges (a recipe's way in).
    pub fn set_sharp(&mut self, on: bool) {
        self.sharp = on;
    }

    /// The size whose grid to draw on the clay, while it's being set.
    pub fn grid(&self) -> Option<f32> {
        (self.sizing && self.size > 0.0).then_some(self.size)
    }
}

/// A voxel size said the way the menu says it: "0.0123".
fn size_text(size: f32) -> String {
    if size >= 1.0 { format!("{size:.2}") } else if size >= 0.1 { format!("{size:.3}") } else { format!("{size:.4}") }
}

impl BarroApp {
    /// What stops a remesh starting.
    fn can_remesh(&self) -> Result<(), &'static str> {
        if let Some(why) = self.objs.why_not() {
            return Err(why);
        }
        if self.swapping() || self.history.busy() || self.mask_tools.busy() || self.active.is_some() {
            return Err("Wait for what's under way to finish");
        }
        Ok(())
    }

    /// Works out the surface area (a sample of it, on a dense mesh) when it's missing or a second old, and the size the model starts at.
    fn remesh_area(&mut self) {
        let fresh = self.remesh.area_at.is_some_and(|(at, n)| n == self.mesh.tris.len() && at.elapsed() < Duration::from_secs(1));
        if !fresh {
            self.remesh.area = remesh::area_estimate(&self.mesh.pos, &self.mesh.tris);
            self.remesh.area_at = Some((Instant::now(), self.mesh.tris.len()));
        }
        if !self.remesh.chosen || self.remesh.size <= 0.0 {
            self.remesh.size = remesh::size_for(self.remesh.area, self.mesh.tris.len().clamp(50_000, 1_000_000));
        }
    }

    /// The sizes the slider runs between: the finest that stays under what Barro holds, and a model's width in a few voxels.
    fn remesh_range(&self) -> (f32, f32) {
        let finest = remesh::size_for(self.remesh.area, MAX_TRIS / 2);
        let widest = (self.mesh.bounds().radius() * 2.0 / 6.0).max(finest * 2.0);
        (finest, widest)
    }

    /// Asks for a remesh at the chosen size: after saying what it drops, if the model has levels.
    pub(super) fn remesh_ask(&mut self, ctx: &Context) {
        if self.can_remesh().is_err() || self.painting_ask(super::skinwork::Pending::Remesh) {
            return;
        }
        if self.mesh.multi.is_some() {
            self.remesh.confirm = true;
        } else {
            self.remesh_start(ctx);
        }
    }

    /// Starts the remesh on a worker, at `self.remesh.size`. Returns whether it did.
    pub(super) fn remesh_start(&mut self, ctx: &Context) -> bool {
        self.remesh.confirm = false;
        if self.can_remesh().is_err() || !self.layers_gate(super::layerwork::Ask::Carry) {
            return false;
        }
        self.remesh_area();
        let size = self.remesh.size;
        let sharp = self.remesh.sharp;
        if remesh::estimate_tris(self.remesh.area, size) > MAX_TRIS {
            self.files.problem = Some(format!("A voxel size of {} would make over {} million triangles, more than Barro holds.\n\nTry a bigger one.", size_text(size), MAX_TRIS / 1_000_000));
            return false;
        }
        let snap = self.snapshot_active();
        let adj = self.mesh.adj.clone();
        let multi = self.mesh.multi.clone();
        let keep = self.painting_kept();
        let share = if keep.is_some() { 0.45 } else { 0.95 };
        let progress = Progress::default();
        let cancel = Arc::new(AtomicBool::new(false));
        let (p, c, ctx2) = (progress.clone(), cancel.clone(), ctx.clone());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool().install(|| {
                    let t = Instant::now();
                    let scene = snap.into_scene();
                    let mask: Vec<f32> = scene.layers.iter().find(|l| l.name == crate::mask::LAYER).map(|l| l.values.clone()).unwrap_or_default();
                    let before = MeshData { pos: scene.pos.clone(), tris: scene.tris.clone(), mask: mask.clone(), colour: scene.colour.clone(), hidden: scene.hidden.clone(), sets: scene.sets.clone(), multi, layers: None, skin: None };
                    let say = |f: f32| {
                        p.set(f * share);
                        ctx2.request_repaint();
                    };
                    let out = remesh::remesh_opts(&scene.pos, &scene.tris, &adj, size, remesh::Sign::from_env(), sharp, &Ctl { say: &say, cancel: &c })?;
                    // What goes across by where each new point sits on the old surface: the mask and the colour (`remesh::carry`); the face sets go by `faceset::carry_remesh`.
                    let mask_after = if mask.is_empty() { Vec::new() } else { remesh::carry(&mask, &scene.tris, &out.source) };
                    let colour_after = Arc::new(crate::colour::carry_remesh(&scene.colour, &scene.tris, &out.source));
                    // The face sets by the old triangle most of each new one's corners sit nearest.
                    let sets_after = crate::faceset::carry_remesh(&scene.sets, &out.tris, &out.source);
                    // What was hidden stays hidden, by the same old triangles (`hide::carry_remesh`).
                    let hidden_after = crate::hide::carry_remesh(&scene.hidden, &out.tris, &out.source);
                    let mut mesh = MeshData { pos: out.pos, tris: Arc::new(out.tris), mask: mask_after, colour: colour_after, hidden: Arc::new(hidden_after), sets: Arc::new(sets_after), multi: None, layers: None, skin: None }.into_mesh();
                    // A painted model keeps its painting: the old maps are baked onto the new triangles.
                    if let Some(old) = &keep {
                        crate::rebake::keep(old, &scene.pos, &scene.tris, &mut mesh, &c, &|f| {
                            p.set(f);
                            ctx2.request_repaint();
                        }, 0.45, 0.98)?;
                    }
                    let after = MeshData::of(&mesh);
                    let pos_cache = PageCache::build(&mesh.pos);
                    p.set(1.0);
                    Ok(Done { mesh, pos_cache, before, after, worker_ms: t.elapsed().as_secs_f32() * 1000.0 })
                })
            }));
            let done = done.unwrap_or_else(|_| Err(Stop::Failed("something went wrong inside Barro while doing this".to_string())));
            let _ = tx.send(done);
            ctx2.request_repaint();
        });
        self.remesh.job = Some(Job { size, progress, cancel, rx, started: Instant::now(), sharp });
        true
    }

    /// Once a frame: takes a finished remesh and swaps it in, sets the size from V held, and draws the pill and the question.
    pub(super) fn remesh_frame(&mut self, ctx: &Context) {
        self.remesh.sizing = false;
        self.remesh_hold(ctx);
        if let Some(job) = &self.remesh.job {
            match job.rx.try_recv() {
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
                Err(TryRecvError::Disconnected) => self.remesh.job = None,
                Ok(result) => {
                    let job = self.remesh.job.take().unwrap();
                    match result {
                        Err(Stop::Cancelled) => {}
                        Err(Stop::Failed(why)) => self.files.problem = Some(format!("Couldn't remesh this model: {why}.\n\nIt's as it was.")),
                        Ok(done) => {
                            let swap = Instant::now();
                            let Done { mesh, pos_cache, before, after, worker_ms } = done;
                            self.adopt_mesh(mesh, pos_cache, before, after);
                            self.history.label("Remesh");
                            if job.sharp {
                                self.sharp_shading();
                            }
                            self.remesh.last = Some(Timing { size: job.size, worker_ms, wall_ms: job.started.elapsed().as_secs_f32() * 1000.0, swap_ms: swap.elapsed().as_secs_f32() * 1000.0, tris: self.mesh.tris.len() });
                        }
                    }
                }
            }
        }
        self.remesh_ui(ctx);
    }

    /// After a remesh with Keep sharp edges: turns the smooth angle on if it is Off, so the edges are shaded sharp as well as shaped sharp, and says so
    /// (it is one setting for every model, in View).
    fn sharp_shading(&mut self) {
        if crate::smooth::angle() < crate::smooth::OFF || !crate::smooth::set_angle(SHARP_SHADING) {
            return;
        }
        self.smooth_changed();
        crate::smooth::save();
        self.files.say(format!("Smooth angle set to {SHARP_SHADING:.0} degrees so the sharp edges are shaded sharp too (View > Smooth angle)"));
    }

    /// V held shows the grid; dragging on the model with it held sets the size (right is bigger, as the voxels are on the clay).
    fn remesh_hold(&mut self, ctx: &Context) {
        if ctx.egui_wants_keyboard_input() || self.remesh.busy() {
            return;
        }
        let (drag, at) = ctx.input(|i| (i.pointer.button_down(egui::PointerButton::Primary).then(|| i.pointer.delta().x), i.pointer.latest_pos()));
        if !self.keys.held(ctx, Action::RemeshSize) {
            return;
        }
        self.remesh_area();
        self.remesh.sizing = true;
        if let (Some(dx), Some(at)) = (drag, at)
            && dx != 0.0
            && at.y > 52.0
        {
            let (finest, widest) = self.remesh_range();
            self.remesh.size = (self.remesh.size * (dx * 0.006).exp()).clamp(finest, widest);
            self.remesh.chosen = true;
        }
    }

    /// Whether V is held, so a press on the model sets the size and doesn't start a stroke.
    pub(super) fn remesh_holding(&self) -> bool {
        self.remesh.sizing
    }

    /// Ctrl+R remeshes at the chosen size (Blender's key for it too), unless you've changed it.
    pub(super) fn remesh_keys(&mut self, ctx: &Context) {
        if self.keys.fired(ctx, Action::Remesh) {
            self.remesh_area();
            self.remesh_ask(ctx);
        }
    }

    /// The **Remesh** menu in the top bar.
    pub(super) fn remesh_menu(&mut self, ui: &mut egui::Ui) {
        let menu = ui.menu(if self.remesh.busy() || self.decimate.busy() || self.retopo.busy() || self.dyntopo.settings.on { "Remesh \u{2022}" } else { "Remesh" }, |ui| {
            self.remesh_area();
            let (finest, widest) = self.remesh_range();
            ui.set_min_width(280.0);
            ui.label(RichText::new("Voxel size").color(pal().text_2));
            ui.horizontal(|ui| {
                let r = ui.add(egui::Slider::new(&mut self.remesh.size, finest..=widest).logarithmic(true).show_value(false)).on_hover_text("Hold this to see the voxels on the clay: the model is rebuilt from cells this big (V held and dragged on the model sets it too)");
                if r.changed() {
                    self.remesh.chosen = true;
                }
                if r.dragged() || r.is_pointer_button_down_on() {
                    self.remesh.sizing = true;
                }
                ui.label(RichText::new(size_text(self.remesh.size)).font(theme::mono(12.0)).color(pal().text));
            });
            let est = remesh::estimate_tris(self.remesh.area, self.remesh.size);
            ui.label(RichText::new(format!("About {} triangles, from {} now", short_count(est), short_count(self.mesh.tris.len()))).color(pal().text_2));
            if let Some(m) = &self.mesh.multi {
                ui.label(RichText::new(format!("Drops the {} subdivision levels (undo brings them back)", m.top() + 1)).color(pal().text_3));
            }
            if !self.mesh.mask.is_empty() {
                ui.label(RichText::new("Keeps the mask").color(pal().text_3));
            }
            ui.checkbox(&mut self.remesh.sharp, "Keep sharp edges").on_hover_text("Put each new point where the old surface's edges and corners are, not at the middle of its voxel, so a crease or a corner stays crisp through the remesh (an eyelid, a lip line, a hard-edged prop). Smooth surfaces come out the same. A little slower");
            ui.separator();
            let can = self.can_remesh();
            let button = ui.add_enabled(can.is_ok(), egui::Button::new("Remesh now"));
            let button = match can {
                Ok(()) => button.on_hover_text(format!("Rebuild the whole model as one even mesh at this voxel size{}", crate::keymap::paren(Action::Remesh))),
                Err(why) => button.on_disabled_hover_text(why),
            };
            if button.clicked() {
                self.remesh_ask(&ui.ctx().clone());
                ui.close();
            }
            self.decimate_menu(ui);
            self.retopo_menu(ui);
            self.dyntopo_menu(ui);
        });
        menu.response.on_hover_text("Rebuild the model as one even mesh of voxels: after big changes, or to fix a stretched one");
    }

    /// The pill over the view while it works, the line that names the size while it's set, and the question about levels.
    fn remesh_ui(&mut self, ctx: &Context) {
        let p = pal();
        let (pill_id, size_id) = *self.remesh.ids.get_or_insert_with(|| (egui::Id::unique("remesh pill"), egui::Id::unique("remesh size")));
        let frame = || egui::Frame::new().fill(p.panel).stroke(egui::Stroke::new(1.0, p.panel_line)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8));
        if let Some(j) = &self.remesh.job {
            let text = format!("Remeshing at {}: {:.0}%", size_text(j.size), j.progress.get() * 100.0);
            let mut stop = false;
            crate::layout::note(ctx, egui::Area::new(pill_id), -84.0).show(ctx, |ui| {
                frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(egui::Label::new(RichText::new(text).font(theme::medium(13.0)).color(p.text)).extend());
                        stop = ui.button("Cancel").on_hover_text("Stop, and keep the model as it is").clicked();
                    });
                });
            });
            if stop {
                self.remesh.cancel();
            }
        } else if self.remesh.sizing && self.remesh.size > 0.0 {
            let est = remesh::estimate_tris(self.remesh.area, self.remesh.size);
            let text = format!("Voxel size {} \u{b7} about {} triangles \u{b7} {} remeshes", size_text(self.remesh.size), short_count(est), crate::keymap::hints(Action::Remesh));
            crate::layout::note(ctx, egui::Area::new(size_id), -84.0).interactable(false).show(ctx, |ui| {
                frame().show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(text).font(theme::medium(13.0)).color(p.text)).extend());
                });
            });
        }
        if self.remesh.confirm {
            let levels = self.mesh.multi.as_ref().map_or(0, |m| m.top() + 1);
            let mut answer = None;
            crate::modal::Modal::new("Remesh drops the levels").show(ctx, |ui| {
                ui.label(format!("This model has {levels} subdivision levels. A remesh makes one new mesh, so the levels go and what's on screen is all that's left."));
                ui.label(RichText::new("Undo brings them back.").color(p.text_2));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Remesh").clicked() {
                        answer = Some(true);
                    }
                    if ui.button("Keep the levels").clicked() {
                        answer = Some(false);
                    }
                });
            });
            match answer {
                Some(true) => {
                    self.remesh_start(ctx);
                }
                Some(false) => self.remesh.confirm = false,
                None => {}
            }
        }
    }
}
