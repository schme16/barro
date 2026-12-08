//! The window's side of quad retopology: its section of the **Remesh** menu (how many quads, how much finer each face set is wanted, what the loops follow),
//! the worker (`retopo.rs`), the pill that says how far along it is and lets you stop it, and the swap of the finished mesh into the window (the same one
//! decimate and a remesh use, so it undoes, and the card gets it a slice a frame).
//!
//! The mesh that comes back is triangles, with each quad kept as a pair of them. The pairing is remembered here for as long as the model keeps the
//! triangles it was made with ([`BarroApp::quad_pairs`]): a sculpt stroke only moves points, so it lasts through sculpting, and any step that changes
//! the triangles (dynamic topology, a remesh, an undo past it) leaves it behind. A quad export or a wireframe asks for it there.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use egui::{Context, RichText};
use glam::Vec3;

use super::BarroApp;
use super::levels::{pool, short_count};
use crate::history::MeshData;
use crate::io::Progress;
use crate::io::snapshot::PageCache;
use crate::mesh::SculptMesh;
use crate::remesh::{Ctl, Stop};
use crate::retopo::{self, Input, Options};
use crate::theme::{self, pal};

/// What a finished retopology brings back.
pub struct Done {
    mesh: SculptMesh,
    pos_cache: PageCache<Vec3>,
    before: MeshData,
    after: MeshData,
    pair: Arc<Vec<u32>>,
    worker_ms: f32,
    from: usize,
    asked: usize,
    stats: retopo::Stats,
}

struct Job {
    asked: usize,
    progress: Progress,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<Done, Stop>>,
    started: Instant,
}

pub struct Retopo {
    job: Option<Job>,
    /// How many quads to end with.
    pub quads: usize,
    /// How much finer each face set is wanted, by set number (0 is the part that is in none), when it isn't 1.
    pub density: Vec<(u16, f32)>,
    /// How much finer under the mask: 1 is no difference.
    pub mask_density: f32,
    pub follow_sets: bool,
    pub follow_creases: bool,
    pub crease: f32,
    pub curvature: bool,
    /// Loops follow the guide lines drawn on the model (the Lines tool).
    pub follow_guides: bool,
    /// Asking whether to drop the levels before going on.
    confirm: bool,
    /// What the last one did, said for a few seconds after it lands.
    said: Option<(Instant, String)>,
    ids: Option<(egui::Id, egui::Id)>,
    /// The pairing of the last one's triangles, with the triangles it goes with.
    pairs: Option<(Arc<Vec<[u32; 3]>>, Arc<Vec<u32>>)>,
    /// The last one's timings, for the bench.
    pub last: Option<Timing>,
}

impl Default for Retopo {
    fn default() -> Retopo {
        let o = Options::default();
        Retopo { job: None, quads: 2000, density: Vec::new(), mask_density: 1.0, follow_sets: o.follow_sets, follow_creases: o.follow_creases, crease: o.crease_deg, curvature: o.curvature, follow_guides: true, confirm: false, said: None, ids: None, pairs: None, last: None }
    }
}

#[derive(Clone, Copy, Debug)]
#[allow(dead_code)] // for a bench, as decimate's is
pub struct Timing {
    pub from: usize,
    pub tris: usize,
    pub worker_ms: f32,
    pub wall_ms: f32,
    pub swap_ms: f32,
}

impl Retopo {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// Drops one under way (a new or opened model): the worker is told to stop.
    pub fn cancel(&mut self) {
        if let Some(j) = self.job.take() {
            j.cancel.store(true, Ordering::Relaxed);
        }
        self.confirm = false;
        self.said = None;
        self.pairs = None;
    }

    fn factor(&self, set: u16) -> f32 {
        self.density.iter().find(|(s, _)| *s == set).map_or(1.0, |d| d.1)
    }

    fn set_factor(&mut self, set: u16, f: f32) {
        self.density.retain(|(s, _)| *s != set);
        if (f - 1.0).abs() > 1e-3 {
            self.density.push((set, f));
        }
    }
}

impl BarroApp {
    /// What stops a retopology starting.
    fn can_retopo(&self) -> Result<(), &'static str> {
        if let Some(why) = self.objs.why_not() {
            return Err(why);
        }
        if self.swapping() || self.history.busy() || self.mask_tools.busy() || self.active.is_some() {
            return Err("Wait for what's under way to finish");
        }
        if self.mesh.tris.len() < 64 {
            return Err("There are too few triangles to make quads from");
        }
        Ok(())
    }

    /// The quads the chosen count comes to for this model (never more than it can make quads from).
    fn retopo_target(&self) -> usize {
        self.retopo.quads.clamp(24, retopo::most_quads(self.mesh.tris.len()).max(24))
    }

    /// The quads of the last retopology, while the model still has the triangles it made: the pairing of triangles (see `retopo::Quadded::pair`) and the
    /// quads it reads as, four points each. Nothing once the triangles have changed. For a quad export or a wireframe.
    #[allow(dead_code)] // a quad export or a wireframe asks for it; tested in `retopo.rs`
    pub(super) fn quad_pairs(&self) -> Option<(Arc<Vec<u32>>, Vec<[u32; 4]>)> {
        let (tris, pair) = self.retopo.pairs.as_ref()?;
        (Arc::ptr_eq(tris, &self.mesh.tris) || **tris == *self.mesh.tris).then(|| (pair.clone(), retopo::quads_of(&self.mesh.tris, pair)))
    }

    /// Asks for a retopology: after saying what it drops, if the model has levels.
    pub(super) fn retopo_ask(&mut self, ctx: &Context) {
        if self.can_retopo().is_err() || self.painting_ask(super::skinwork::Pending::Retopo) {
            return;
        }
        if self.mesh.multi.is_some() {
            self.retopo.confirm = true;
        } else {
            self.retopo_start(ctx);
        }
    }

    /// Starts it on a worker. Returns whether it did.
    pub(super) fn retopo_start(&mut self, ctx: &Context) -> bool {
        self.retopo.confirm = false;
        if self.can_retopo().is_err() || !self.layers_gate(super::layerwork::Ask::Carry) {
            return false;
        }
        let asked = self.retopo_target();
        let opts = Options { target: asked, density: self.retopo.density.clone(), mask_density: self.retopo.mask_density, follow_sets: self.retopo.follow_sets, follow_creases: self.retopo.follow_creases, crease_deg: self.retopo.crease, curvature: self.retopo.curvature, guides: self.guide_polylines() };
        let snap = self.snapshot_active();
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
                    let out = retopo::quadrangulate(&Input { pos: &scene.pos, tris: &scene.tris, mask: &mask, hidden: &scene.hidden, sets: &scene.sets }, &opts, &Ctl { say: &say, cancel: &c })?;
                    // The mask and colour go across by where each new point stands on the old surface; hidden bits by the old triangle nearest each new one;
                    // face sets by the votes the retopology made (so a border is a loop of edges).
                    let mask_after = if mask.is_empty() { Vec::new() } else { crate::remesh::carry(&mask, &scene.tris, &out.source) };
                    let colour_after = Arc::new(crate::colour::carry_remesh(&scene.colour, &scene.tris, &out.source));
                    let sets_after = if out.sets.iter().all(|&s| s == 0) { Vec::new() } else { out.sets.clone() };
                    let hidden_after = crate::hide::gather_bits(&scene.hidden, &out.tri_from);
                    let hidden_after = if hidden_after.iter().all(|&w| w == 0) { Vec::new() } else { hidden_after };
                    let (from, stats, pair) = (out.from_tris, out.stats, Arc::new(out.pair));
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
                    Ok(Done { mesh, pos_cache, before, after, pair, worker_ms: t.elapsed().as_secs_f32() * 1000.0, from, asked, stats })
                })
            }));
            let done = done.unwrap_or_else(|_| Err(Stop::Failed("something went wrong inside Barro while doing this".to_string())));
            let _ = tx.send(done);
            ctx2.request_repaint();
        });
        self.retopo.job = Some(Job { asked, progress, cancel, rx, started: Instant::now() });
        true
    }

    /// Once a frame: takes a finished retopology and swaps it in, and draws the pill and the question.
    pub(super) fn retopo_frame(&mut self, ctx: &Context) {
        if let Some(job) = &self.retopo.job {
            match job.rx.try_recv() {
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
                Err(TryRecvError::Disconnected) => self.retopo.job = None,
                Ok(result) => {
                    let job = self.retopo.job.take().unwrap();
                    match result {
                        Err(Stop::Cancelled) => {}
                        Err(Stop::Failed(why)) => self.files.problem = Some(format!("Couldn't make quads of this model: {why}.\n\nIt's as it was.")),
                        Ok(done) => {
                            let swap = Instant::now();
                            let Done { mesh, pos_cache, before, after, pair, worker_ms, from, asked, stats } = done;
                            let tris = mesh.tris.clone();
                            self.adopt_mesh(mesh, pos_cache, before, after);
                            self.history.label("Quad retopology");
                            self.retopo.pairs = Some((tris, pair));
                            let n = self.mesh.tris.len();
                            self.retopo.last = Some(Timing { from, tris: n, worker_ms, wall_ms: job.started.elapsed().as_secs_f32() * 1000.0, swap_ms: swap.elapsed().as_secs_f32() * 1000.0 });
                            let share = stats.quads as f32 / (stats.quads + stats.loose).max(1) as f32 * 100.0;
                            let mut say = format!("Quads: {} of {} triangles remade as {} quads and {} triangles ({share:.0}% quads)", short_count(from), short_count(n), short_count(stats.quads), short_count(stats.loose));
                            let faces = stats.quads + stats.loose;
                            if faces as f32 > asked as f32 * 1.3 || (faces as f32) < asked as f32 * 0.75 {
                                say += &format!(". {} asked for; the lattice landed at {}", short_count(asked), short_count(faces));
                            }
                            self.retopo.said = Some((Instant::now(), say));
                        }
                    }
                }
            }
        }
        self.retopo_ui(ctx);
    }

    /// The section of the **Remesh** menu.
    pub(super) fn retopo_menu(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.label(RichText::new("Quad retopology").color(pal().text_2)).on_hover_text("Remake the model as clean quads at a low count, for a game: the loops follow face set borders, sharp edges and the way the surface bends. The quads are kept as pairs of triangles");
        let now = self.mesh.tris.len();
        let most = retopo::most_quads(now).max(24);
        let mut quads = self.retopo_target();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Quads").color(pal().text_2));
            let r = ui.add(egui::DragValue::new(&mut quads).range(24..=most).speed((most as f32 / 400.0).max(1.0)).custom_formatter(|n, _| short_count(n as usize)).custom_parser(super::decimate::count_from));
            if r.changed() {
                self.retopo.quads = quads;
            }
            ui.label(RichText::new(format!("about, from {} triangles now", short_count(now))).color(pal().text_2));
        });
        ui.checkbox(&mut self.retopo.follow_sets, "Loops follow face set borders").on_hover_text("An eye, a mouth, a seam painted as a face set gets a ring of edges along its border, so it can be animated or painted on its own");
        ui.checkbox(&mut self.retopo.follow_creases, "Loops follow sharp edges").on_hover_text("Where the surface folds by more than the angle, the quads' edges run along the fold and a corner stays a corner");
        if self.retopo.follow_creases {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Sharper than").color(pal().text_2));
                ui.add(egui::Slider::new(&mut self.retopo.crease, 10.0..=90.0).show_value(false)).on_hover_text("How sharp a fold has to be to count as an edge to follow");
                ui.label(RichText::new(format!("{:.0}\u{b0}", self.retopo.crease)).font(theme::mono(12.0)).color(pal().text));
            });
        }
        let guides = self.lines_count(crate::lines::Purpose::Guide);
        ui.add_enabled(guides > 0, egui::Checkbox::new(&mut self.retopo.follow_guides, if guides > 0 { format!("Follow guide lines ({guides})") } else { "Follow guide lines".to_string() }))
            .on_hover_text("An edge loop runs along each guide line drawn on the model with the Lines tool, so the quads follow a mouth, an eye or a crease you chose. With no lines drawn, this is off: pick the Lines tool, Guide, and drag on the model");
        ui.checkbox(&mut self.retopo.curvature, "Lean along the curve").on_hover_text("Where a limb or a ring bends one way more than the other, the quads' rows run round it and along it, as an animator would cut it");
        if !self.mesh.mask.is_empty() {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Finer under the mask").color(pal().text_2));
                ui.add(egui::DragValue::new(&mut self.retopo.mask_density).range(1.0..=4.0).speed(0.02).fixed_decimals(1).suffix("\u{d7}")).on_hover_text("How many times as many quads across the masked clay has: 2 is four times the quads in the same area");
            });
        }
        let sets = crate::faceset::tally(self.mesh.sets.ids());
        if !sets.is_empty() {
            ui.label(RichText::new("Density by face set").color(pal().text_2)).on_hover_text("Quads across, compared with the rest: 2 is twice as many quads across, four times as many in the same area. Faces round an eye or a mouth want more than a cheek");
            for id in std::iter::once(0u16).chain(sets.iter().map(|s| s.0)).take(13) {
                let mut f = self.retopo.factor(id);
                ui.horizontal(|ui| {
                    let [r, g, b] = crate::faceset::colour_of(id);
                    let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                    if id != 0 {
                        ui.painter().circle_filled(dot.center(), 4.5, egui::Color32::from_rgb(r, g, b));
                    }
                    ui.label(RichText::new(if id == 0 { "No set".to_string() } else { format!("Set {id}") }).color(pal().text_2));
                    if ui.add(egui::DragValue::new(&mut f).range(0.25..=4.0).speed(0.02).fixed_decimals(2).suffix("\u{d7}")).changed() {
                        self.retopo.set_factor(id, f);
                    }
                });
            }
        }
        if let Some(m) = &self.mesh.multi {
            ui.label(RichText::new(format!("Drops the {} subdivision levels (undo brings them back)", m.top() + 1)).color(pal().text_3));
        }
        let can = self.can_retopo();
        let button = ui.add_enabled(can.is_ok(), egui::Button::new(format!("Make {} quads", short_count(self.retopo_target()))));
        let button = match can {
            Ok(()) => button.on_hover_text("Remake the model as quads. It works on its own while you go on looking, and undo puts the model back"),
            Err(why) => button.on_disabled_hover_text(why),
        };
        if button.clicked() {
            self.retopo_ask(&ui.ctx().clone());
            ui.close();
        }
    }

    /// The pill over the view while it works, the line that says what it did, and the question about levels.
    fn retopo_ui(&mut self, ctx: &Context) {
        let p = pal();
        let (pill_id, said_id) = *self.retopo.ids.get_or_insert_with(|| (egui::Id::unique("retopo pill"), egui::Id::unique("retopo said")));
        let frame = || egui::Frame::new().fill(p.panel).stroke(egui::Stroke::new(1.0, p.panel_line)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8));
        if let Some(j) = &self.retopo.job {
            let text = format!("Making {} quads: {:.0}%", short_count(j.asked), j.progress.get() * 100.0);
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
                self.retopo.cancel();
            }
        } else if let Some((at, text)) = &self.retopo.said {
            if at.elapsed() > Duration::from_secs(8) {
                self.retopo.said = None;
            } else {
                let text = text.clone();
                crate::layout::note(ctx, egui::Area::new(said_id), -84.0).interactable(false).show(ctx, |ui| {
                    frame().show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(text).font(theme::medium(13.0)).color(p.text)).extend());
                    });
                });
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }
        if self.retopo.confirm {
            let levels = self.mesh.multi.as_ref().map_or(0, |m| m.top() + 1);
            let mut answer = None;
            crate::modal::Modal::new("Quad retopology drops the levels").show(ctx, |ui| {
                ui.label(format!("This model has {levels} subdivision levels. Making quads builds one new mesh, so the levels go and what's on screen is all that's left."));
                ui.label(RichText::new("Undo brings them back.").color(p.text_2));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Make quads").clicked() {
                        answer = Some(true);
                    }
                    if ui.button("Keep the levels").clicked() {
                        answer = Some(false);
                    }
                });
            });
            match answer {
                Some(true) => {
                    self.retopo_start(ctx);
                }
                Some(false) => self.retopo.confirm = false,
                None => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_density_of_one_is_not_remembered() {
        let mut r = Retopo::default();
        r.set_factor(3, 2.0);
        assert_eq!(r.factor(3), 2.0);
        assert_eq!(r.factor(4), 1.0);
        r.set_factor(3, 1.0);
        assert!(r.density.is_empty());
    }
}
