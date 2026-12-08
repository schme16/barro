//! The window's side of decimate: its section of the **Remesh** menu (how many triangles to keep, whether sharp edges
//! and the mask are held), the worker (`decimate.rs`), the pill that says how far along it is and lets you stop it, and the
//! swap of the finished mesh into the window (the same one a remesh uses, so it undoes and the card gets it a slice a frame).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use egui::{Context, RichText};
use glam::Vec3;

use super::BarroApp;
use super::levels::{pool, short_count};
use crate::decimate::{self, Input, MaskUse, Options, Target};
use crate::history::MeshData;
use crate::io::Progress;
use crate::io::snapshot::PageCache;
use crate::mesh::SculptMesh;
use crate::remesh::{Ctl, Stop};
use crate::theme::{self, pal};

/// What a finished decimate brings back.
pub struct Done {
    mesh: SculptMesh,
    pos_cache: PageCache<Vec3>,
    before: MeshData,
    after: MeshData,
    worker_ms: f32,
    from: usize,
    asked: usize,
}

struct Job {
    asked: usize,
    progress: Progress,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<Done, Stop>>,
    started: Instant,
}

pub struct Decimate {
    job: Option<Job>,
    /// How much of the model's triangles to keep, in per cent.
    pub percent: f32,
    pub features: bool,
    pub crease: f32,
    pub mask: MaskUse,
    /// Asking whether to drop the levels before going on.
    confirm: bool,
    /// What the last one did, said for a few seconds after it lands.
    said: Option<(Instant, String)>,
    ids: Option<(egui::Id, egui::Id)>,
    /// The last one's timings, for the bench.
    pub last: Option<Timing>,
}

impl Default for Decimate {
    fn default() -> Decimate {
        Decimate { job: None, percent: 25.0, features: true, crease: 35.0, mask: MaskUse::Ignore, confirm: false, said: None, ids: None, last: None }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub from: usize,
    pub tris: usize,
    pub worker_ms: f32,
    pub wall_ms: f32,
    pub swap_ms: f32,
}

impl Decimate {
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
    }
}

/// How the menu says a share: "10%", "0.5%".
fn percent_text(p: f32) -> String {
    if p >= 10.0 { format!("{p:.0}%") } else if p >= 1.0 { format!("{p:.1}%") } else { format!("{p:.2}%") }
}

/// A triangle count typed the way the menu says it: "328k", "1.2M", or plain "328000".
pub(super) fn count_from(text: &str) -> Option<f64> {
    let t = text.trim().to_ascii_lowercase();
    let (digits, scale) = if let Some(d) = t.strip_suffix('k') { (d, 1e3) } else if let Some(d) = t.strip_suffix('m') { (d, 1e6) } else { (t.as_str(), 1.0) };
    digits.trim().parse::<f64>().ok().map(|v| v * scale)
}

impl BarroApp {
    /// What stops a decimate starting.
    fn can_decimate(&self) -> Result<(), &'static str> {
        if let Some(why) = self.objs.why_not() {
            return Err(why);
        }
        if self.swapping() || self.history.busy() || self.mask_tools.busy() || self.active.is_some() {
            return Err("Wait for what's under way to finish");
        }
        if self.mesh.tris.len() < 64 {
            return Err("There are too few triangles to take any away");
        }
        Ok(())
    }

    /// The triangles the chosen share comes to.
    fn decimate_target(&self) -> usize {
        Target::Percent(self.decimate.percent).resolve(self.mesh.tris.len())
    }

    /// Asks for a decimate: after saying what it drops, if the model has levels.
    pub(super) fn decimate_ask(&mut self, ctx: &Context) {
        if self.can_decimate().is_err() || self.painting_ask(super::skinwork::Pending::Decimate) {
            return;
        }
        if self.mesh.multi.is_some() {
            self.decimate.confirm = true;
        } else {
            self.decimate_start(ctx);
        }
    }

    /// Starts it on a worker. Returns whether it did.
    pub(super) fn decimate_start(&mut self, ctx: &Context) -> bool {
        self.decimate.confirm = false;
        if self.can_decimate().is_err() || !self.layers_gate(super::layerwork::Ask::Carry) {
            return false;
        }
        let asked = self.decimate_target();
        let opts = Options { target: Target::Tris(asked), features: self.decimate.features, crease_deg: self.decimate.crease, mask: self.decimate.mask };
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
                    let out = decimate::decimate(&Input { pos: &scene.pos, tris: &scene.tris, mask: &mask, hidden: &scene.hidden, sets: &scene.sets }, &opts, &Ctl { say: &say, cancel: &c })?;
                    // The mask goes across by where each new point stands on the old surface; face sets and hidden bits by the old
                    // triangle each new one is (a collapse only takes triangles away, so those are exact).
                    let mask_after = if mask.is_empty() { Vec::new() } else { crate::remesh::carry(&mask, &scene.tris, &out.source) };
                    let colour_after = Arc::new(crate::colour::carry_remesh(&scene.colour, &scene.tris, &out.source));
                    let sets_after = crate::faceset::gather_ids(&scene.sets, &out.tri_from);
                    let sets_after = if sets_after.iter().all(|&s| s == 0) { Vec::new() } else { sets_after };
                    let hidden_after = crate::hide::gather_bits(&scene.hidden, &out.tri_from);
                    let hidden_after = if hidden_after.iter().all(|&w| w == 0) { Vec::new() } else { hidden_after };
                    let from = out.from_tris;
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
                    Ok(Done { mesh, pos_cache, before, after, worker_ms: t.elapsed().as_secs_f32() * 1000.0, from, asked })
                })
            }));
            let done = done.unwrap_or_else(|_| Err(Stop::Failed("something went wrong inside Barro while doing this".to_string())));
            let _ = tx.send(done);
            ctx2.request_repaint();
        });
        self.decimate.job = Some(Job { asked, progress, cancel, rx, started: Instant::now() });
        true
    }

    /// Once a frame: takes a finished decimate and swaps it in, and draws the pill and the question.
    pub(super) fn decimate_frame(&mut self, ctx: &Context) {
        if let Some(job) = &self.decimate.job {
            match job.rx.try_recv() {
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
                Err(TryRecvError::Disconnected) => self.decimate.job = None,
                Ok(result) => {
                    let job = self.decimate.job.take().unwrap();
                    match result {
                        Err(Stop::Cancelled) => {}
                        Err(Stop::Failed(why)) => self.files.problem = Some(format!("Couldn't decimate this model: {why}.\n\nIt's as it was.")),
                        Ok(done) => {
                            let swap = Instant::now();
                            let Done { mesh, pos_cache, before, after, worker_ms, from, asked } = done;
                            self.adopt_mesh(mesh, pos_cache, before, after);
                            self.history.label("Decimate");
                            let tris = self.mesh.tris.len();
                            self.decimate.last = Some(Timing { from, tris, worker_ms, wall_ms: job.started.elapsed().as_secs_f32() * 1000.0, swap_ms: swap.elapsed().as_secs_f32() * 1000.0 });
                            let mut say = format!("Decimated: {} down to {} triangles", short_count(from), short_count(tris));
                            if tris as f32 > asked as f32 * 1.05 + 8.0 {
                                say += &format!(". The sharp edges and the mask held it above the {} asked for", short_count(asked));
                            }
                            self.decimate.said = Some((Instant::now(), say));
                        }
                    }
                }
            }
        }
        self.decimate_ui(ctx);
    }

    /// The section of the **Remesh** menu.
    pub(super) fn decimate_menu(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.label(RichText::new("Decimate").color(pal().text_2)).on_hover_text("Take triangles away and keep the shape, for printing and game engines. Sharp edges stay sharp");
        let now = self.mesh.tris.len();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Keep").color(pal().text_2));
            ui.add(egui::Slider::new(&mut self.decimate.percent, 0.5..=100.0).logarithmic(true).show_value(false)).on_hover_text("How much of the model's triangles are left");
            ui.label(RichText::new(percent_text(self.decimate.percent)).font(theme::mono(12.0)).color(pal().text));
        });
        let mut count = self.decimate_target();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Triangles").color(pal().text_2));
            let r = ui.add(egui::DragValue::new(&mut count).range(8.min(now)..=now.max(8)).speed((now as f32 / 400.0).max(1.0)).custom_formatter(|n, _| short_count(n as usize)).custom_parser(count_from));
            if r.changed() && now > 0 {
                self.decimate.percent = (count as f32 / now as f32 * 100.0).clamp(0.5, 100.0);
            }
            ui.label(RichText::new(format!("from {} now", short_count(now))).color(pal().text_2));
        });
        ui.checkbox(&mut self.decimate.features, "Keep sharp edges").on_hover_text("Edges where the surface folds, the borders of face sets and of what's hidden, and the rims of holes keep their shape, so a corner stays a corner. Off is a plain quadric collapse, which rounds them off");
        if self.decimate.features {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Sharper than").color(pal().text_2));
                ui.add(egui::Slider::new(&mut self.decimate.crease, 10.0..=90.0).show_value(false)).on_hover_text("How sharp a fold has to be to count as an edge to keep");
                ui.label(RichText::new(format!("{:.0}\u{b0}", self.decimate.crease)).font(theme::mono(12.0)).color(pal().text));
            });
        }
        if !self.mesh.mask.is_empty() {
            let name = |m: MaskUse| match m {
                MaskUse::Ignore => "Doesn't matter",
                MaskUse::Keep => "Leave masked clay as it is",
                MaskUse::Only => "Only thin masked clay",
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new("Mask").color(pal().text_2));
                egui::ComboBox::from_id_salt("decimate mask").selected_text(name(self.decimate.mask)).show_ui(ui, |ui| {
                    for m in [MaskUse::Ignore, MaskUse::Keep, MaskUse::Only] {
                        ui.selectable_value(&mut self.decimate.mask, m, name(m));
                    }
                });
            });
        }
        if let Some(m) = &self.mesh.multi {
            ui.label(RichText::new(format!("Drops the {} subdivision levels (undo brings them back)", m.top() + 1)).color(pal().text_3));
        }
        let can = self.can_decimate();
        let button = ui.add_enabled(can.is_ok(), egui::Button::new(format!("Decimate to {}", short_count(self.decimate_target()))));
        let button = match can {
            Ok(()) => button.on_hover_text("Take triangles away until this many are left. It works on its own while you go on looking, and undo puts them back"),
            Err(why) => button.on_disabled_hover_text(why),
        };
        if button.clicked() {
            self.decimate_ask(&ui.ctx().clone());
            ui.close();
        }
    }

    /// The pill over the view while it works, the line that says what it did, and the question about levels.
    fn decimate_ui(&mut self, ctx: &Context) {
        let p = pal();
        let (pill_id, said_id) = *self.decimate.ids.get_or_insert_with(|| (egui::Id::unique("decimate pill"), egui::Id::unique("decimate said")));
        let frame = || egui::Frame::new().fill(p.panel).stroke(egui::Stroke::new(1.0, p.panel_line)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8));
        if let Some(j) = &self.decimate.job {
            let text = format!("Decimating to {}: {:.0}%", short_count(j.asked), j.progress.get() * 100.0);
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
                self.decimate.cancel();
            }
        } else if let Some((at, text)) = &self.decimate.said {
            if at.elapsed() > Duration::from_secs(8) {
                self.decimate.said = None;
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
        if self.decimate.confirm {
            let levels = self.mesh.multi.as_ref().map_or(0, |m| m.top() + 1);
            let mut answer = None;
            crate::modal::Modal::new("Decimate drops the levels").show(ctx, |ui| {
                ui.label(format!("This model has {levels} subdivision levels. Decimating makes one new mesh, so the levels go and what's on screen is all that's left."));
                ui.label(RichText::new("Undo brings them back.").color(p.text_2));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Decimate").clicked() {
                        answer = Some(true);
                    }
                    if ui.button("Keep the levels").clicked() {
                        answer = Some(false);
                    }
                });
            });
            match answer {
                Some(true) => {
                    self.decimate_start(ctx);
                }
                Some(false) => self.decimate.confirm = false,
                None => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_count_reads_the_way_the_menu_says_it() {
        assert_eq!(count_from("328k"), Some(328_000.0));
        assert_eq!(count_from(" 1.2M "), Some(1_200_000.0));
        assert_eq!(count_from("5000"), Some(5000.0));
        assert_eq!(count_from("lots"), None);
    }

    #[test]
    fn a_share_reads_as_a_count_and_stays_sensible() {
        assert_eq!(Target::Percent(10.0).resolve(5_242_880), 524_288);
        assert_eq!(Target::Percent(0.0).resolve(1000), 8);
        assert_eq!(Target::Tris(5_000_000).resolve(1000), 1000);
        assert_eq!(percent_text(25.0), "25%");
        assert_eq!(percent_text(0.5), "0.50%");
    }
}
