//! The window's side of the print fixes that change the model: a worker makes the new mesh from a copy of the one in hand (close holes,
//! thicken, mask thin parts, split and key, hollow), the pill says how far along it is and lets you stop it, and the result is swapped in as
//! one undo step, the same swap a remesh uses, so the card gets it a slice a frame. A piece that comes off becomes an object of its own, taken
//! away by the same undo.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use egui::{Context, RichText};
use glam::Vec3;

use super::BarroApp;
use super::levels::pool;
use crate::cutparts::Part;
use crate::history::MeshData;
use crate::io::snapshot::PageCache;
use crate::io::{Progress, Scene};
use crate::mesh::SculptMesh;
use crate::remesh::{Ctl, Stop};
use crate::theme::{self, pal};

/// What a worker's fix hands back: the part that stays, the piece that comes off if any, and the line to say.
pub(super) struct FixOut {
    pub main: Part,
    pub piece: Option<Part>,
    /// More objects that are new (dowels, the parts of a split to fit, a base): each with what it is called after the object it came with.
    pub extras: Vec<(String, Part)>,
    pub say: String,
}

/// What a worker is given: the object's mesh as it stands, and the mask by point (or empty).
pub(super) struct Given<'a> {
    pub scene: &'a Scene,
    pub mask: &'a [f32],
}

pub(super) type Work = Box<dyn FnOnce(&Given<'_>, &Ctl<'_>) -> Result<FixOut, Stop> + Send>;

struct Done {
    mesh: SculptMesh,
    pos_cache: PageCache<Vec3>,
    before: MeshData,
    after: MeshData,
    piece: Option<(SculptMesh, PageCache<Vec3>)>,
    extras: Vec<(String, SculptMesh, PageCache<Vec3>)>,
    say: String,
    worker_ms: f32,
}

struct Job {
    label: String,
    progress: Progress,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<Done, Stop>>,
    started: Instant,
}

#[derive(Default)]
pub struct Fixes {
    job: Option<Job>,
    id: Option<egui::Id>,
    /// What a piece that comes off is called (after the object it came from).
    piece_name: String,
    /// The last fix's numbers, for the bench: its name, the worker's time and the whole of it.
    pub last: Option<(String, f32, f32)>,
}

impl Fixes {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    pub fn cancel(&mut self) {
        if let Some(j) = self.job.take() {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }
}

pub(super) fn into_mesh(p: Part) -> SculptMesh {
    MeshData { pos: p.pos, tris: Arc::new(p.tris), mask: p.mask, colour: Default::default(), hidden: Arc::new(p.hidden), sets: Arc::new(p.sets), multi: None, layers: None, skin: None }.into_mesh()
}

impl BarroApp {
    /// What stops a fix starting.
    pub(super) fn can_fix(&self) -> Result<(), &'static str> {
        if let Some(why) = self.objs.why_not() {
            return Err(why);
        }
        if self.swapping() || self.history.busy() || self.mask_tools.busy() || self.active.is_some() || self.fixes.busy() || self.remesh.busy() || self.cut.busy() {
            return Err("Wait for what's under way to finish");
        }
        if self.mesh.tris.len() < 4 {
            return Err("There's too little of the model for that");
        }
        Ok(())
    }

    /// Starts `work` on a worker, over a copy of the object in hand. `piece` names the object a piece that comes off becomes.
    pub(super) fn fix_start(&mut self, ctx: &Context, label: &str, piece: &str, work: Work) {
        self.fix_start_painted(ctx, label, piece, work, None);
    }

    /// The same, and with `keep` (the painting of a painted model, when it was to be kept) every part the work makes of the model, as the object in hand and as
    /// the objects whose names start with "part", is baked a painting from it onto a map the size it needs (`skincarry::bake_piece`). The rest (dowels) are
    /// plain. One undo gives back the model and its painting, as it does after a cut (`adopt_mesh`).
    pub(super) fn fix_start_painted(&mut self, ctx: &Context, label: &str, piece: &str, work: Work, keep: Option<Arc<crate::skin::Skin>>) {
        if let Err(why) = self.can_fix() {
            self.files.say(why);
            return;
        }
        let snap = self.snapshot_active();
        let multi = self.mesh.multi.clone();
        let progress = Progress::default();
        let cancel = Arc::new(AtomicBool::new(false));
        let (p, c, ctx2) = (progress.clone(), cancel.clone(), ctx.clone());
        let (tx, rx) = channel();
        let _ = piece;
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool().install(|| {
                    let t = Instant::now();
                    let scene = snap.into_scene();
                    let mask: Vec<f32> = scene.layers.iter().find(|l| l.name == crate::mask::LAYER).map(|l| l.values.clone()).unwrap_or_default();
                    let before = MeshData { pos: scene.pos.clone(), tris: scene.tris.clone(), mask: mask.clone(), colour: scene.colour.clone(), hidden: scene.hidden.clone(), sets: scene.sets.clone(), multi, layers: None, skin: None };
                    // The work has the first half of the bar when the parts are to be painted after it, and all but a sliver when not.
                    let share = if keep.is_some() { 0.5 } else { 0.95 };
                    let say = |f: f32| {
                        p.set(f * share);
                        ctx2.request_repaint();
                    };
                    let out = work(&Given { scene: &scene, mask: &mask }, &Ctl { say: &say, cancel: &c })?;
                    let mut mesh = into_mesh(out.main);
                    let mut piece = out.piece.map(into_mesh);
                    let mut extras: Vec<(String, SculptMesh)> = out.extras.into_iter().map(|(name, p)| (name, into_mesh(p))).collect();
                    // The colour goes across by the nearest place on the model as it was.
                    for m in std::iter::once(&mut mesh).chain(extras.iter_mut().map(|e| &mut e.1)) {
                        let colour = crate::colour::carry_nearest(&[(&scene.pos, &scene.tris, &scene.colour)], &m.pos);
                        if !colour.is_empty() {
                            m.colour.install(colour);
                        }
                    }
                    if let Some(old) = &keep {
                        let baker = crate::rebake::Rebaker::new(old, &scene.pos, &scene.tris)?;
                        let mut painted: Vec<&mut SculptMesh> = std::iter::once(&mut mesh).chain(piece.as_mut()).chain(extras.iter_mut().filter(|(n, _)| n.starts_with("part")).map(|(_, m)| m)).collect();
                        let n = painted.len() as f32;
                        for (i, m) in painted.iter_mut().enumerate() {
                            let scaled = |f: f32| {
                                p.set(0.5 + 0.45 * (i as f32 + f) / n);
                                ctx2.request_repaint();
                            };
                            crate::skincarry::bake_piece(&baker, m, &Ctl { say: &scaled, cancel: &c })?;
                        }
                    }
                    let after = MeshData::of(&mesh);
                    let pos_cache = PageCache::build(&mesh.pos);
                    let piece = piece.map(|m| {
                        let cache = PageCache::build(&m.pos);
                        (m, cache)
                    });
                    let extras = extras.into_iter().map(|(name, m)| {
                        let cache = PageCache::build(&m.pos);
                        (name, m, cache)
                    }).collect();
                    p.set(1.0);
                    Ok(Done { mesh, pos_cache, before, after, piece, extras, say: out.say, worker_ms: t.elapsed().as_secs_f32() * 1000.0 })
                })
            }));
            let done = done.unwrap_or_else(|_| Err(Stop::Failed("something went wrong inside Barro while doing this".to_string())));
            let _ = tx.send(done);
            ctx2.request_repaint();
        });
        self.fixes.job = Some(Job { label: label.to_string(), progress, cancel, rx, started: Instant::now() });
        self.fixes.piece_name = piece.to_string();
    }

    /// Once a frame: takes a finished fix and swaps it in, and draws the pill while one works.
    pub(super) fn fix_frame(&mut self, ctx: &Context) {
        let Some(job) = &self.fixes.job else { return };
        match job.rx.try_recv() {
            Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
            Err(TryRecvError::Disconnected) => self.fixes.job = None,
            Ok(result) => {
                let job = self.fixes.job.take().unwrap();
                match result {
                    Err(Stop::Cancelled) => {}
                    // Nothing to do is a line, not a fault.
                    Err(Stop::Failed(why)) if why.starts_with("no ") || why.starts_with("nothing") => self.files.say(format!("Nothing was changed: {why}")),
                    Err(Stop::Failed(why)) => self.files.problem = Some(format!("Couldn't {}: {why}.\n\nIt's as it was.", job.label.to_lowercase())),
                    Ok(done) => self.fix_land(done, &job),
                }
            }
        }
        let Some(j) = &self.fixes.job else { return };
        let p = pal();
        let id = *self.fixes.id.get_or_insert_with(|| egui::Id::unique("print fix pill"));
        let text = format!("{}: {:.0}%", j.label, j.progress.get() * 100.0);
        let mut stop = false;
        crate::layout::note(ctx, egui::Area::new(id), -84.0).show(ctx, |ui| {
            egui::Frame::new().fill(p.panel).stroke(egui::Stroke::new(1.0, p.panel_line)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(RichText::new(text).font(theme::medium(13.0)).color(p.text)).extend());
                    if ui.small_button("Stop").clicked() {
                        stop = true;
                    }
                });
            });
        });
        if stop {
            self.fixes.cancel();
        }
    }

    fn fix_land(&mut self, done: Done, job: &Job) {
        let Done { mesh, pos_cache, before, after, piece, extras, say, worker_ms } = done;
        let name = format!("{} {}", self.objs.current().name, self.fixes.piece_name);
        let parent = self.objs.current().id;
        let base = self.objs.current().name.clone();
        self.adopt_mesh(mesh, pos_cache, before, after);
        self.history.label(job.label.clone());
        if let Some((piece, piece_cache)) = piece {
            // The new object is part of that step: undo takes it away and redo brings it back (`splitlink.rs`).
            let step = self.history.newest();
            let id = self.add_piece(&name, piece, piece_cache);
            if let Some(step) = step {
                self.splits.add(parent, step, id);
            }
        }
        // Where each part's middle is, if the parts are to be spread (`printsplit.rs`).
        let spread = std::mem::take(&mut self.splitfit.spread_next);
        let mut middles: Vec<(Option<u64>, Vec3)> = vec![(None, self.mesh.bounds().centre())];
        for (suffix, mesh, cache) in extras {
            // Taken away and brought back with the step, like the piece.
            let step = self.history.newest();
            let centre = mesh.bounds().centre();
            let id = self.add_piece(&format!("{base} {suffix}"), mesh, cache);
            if suffix.starts_with("part") {
                middles.push((Some(id), centre));
            }
            if let Some(step) = step {
                self.splits.add(parent, step, id);
            }
        }
        if spread {
            self.splitfit_spread(&middles);
        }
        if self.printcut.apart {
            self.pull_apart();
        }
        self.fixes.last = Some((job.label.clone(), worker_ms, job.started.elapsed().as_secs_f32() * 1000.0));
        // What a check found was of the model as it was.
        self.check_clear();
        self.files.say(say);
    }
}
