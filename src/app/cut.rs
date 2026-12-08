//! The window's side of cutting: the **Cut** menu, what a drag in the view does while the Cut tool is in hand, the worker that
//! makes the cut (`cutparts.rs`), the pill that says how far along it is, and the swap of the result into the window (the same
//! swap a remesh uses, so it undoes in one step and the card gets it a slice a frame).

use crate::theme::Menus as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use egui::{Context, RichText};
use glam::{Mat4, Vec2, Vec3};

use super::BarroApp;
use super::levels::{pool, short_count};
use crate::brush::Tool;
use crate::cut::Volume;
use crate::cutparts::{self, Fill, Input, Options, Part, What};
use crate::cuttool::{CutTool, Drawn};
use crate::history::MeshData;
use crate::io::Progress;
use crate::io::snapshot::PageCache;
use crate::mesh::SculptMesh;
use crate::remesh::{Ctl, Stop};
use crate::theme::{self, pal};

/// What a finished cut brings back.
struct Done {
    mesh: SculptMesh,
    pos_cache: PageCache<Vec3>,
    before: MeshData,
    after: MeshData,
    piece: Option<(SculptMesh, PageCache<Vec3>)>,
    report: cutparts::Report,
    worker_ms: f32,
    /// What keying the split did or why it didn't (empty when it wasn't asked to).
    note: String,
}

/// What was drawn and how it's to be cut, with the camera as it was when the outline was let go.
#[derive(Clone)]
struct Request {
    what: What,
    drawn: Drawn,
    remove_inside: bool,
    fill: Fill,
    spread: f32,
    cap_set: u16,
    visible_only: bool,
    cap_open: bool,
    /// Pegs and sockets for a split (see `printkey.rs`).
    keys: Option<crate::printkey::KeyOptions>,
    view: Mat4,
    view_proj: Mat4,
    origin: Vec2,
    size: Vec2,
    /// A model matrix for each outline to cut (one, or one for each copy of a symmetry).
    models: Vec<Mat4>,
}

struct Job {
    what: What,
    drawn_with: &'static str,
    progress: Progress,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<Done, Stop>>,
    started: Instant,
}

/// The last cut's numbers, for the bench.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub from: usize,
    pub tris: usize,
    pub cut: usize,
    pub caps: usize,
    pub cap_tris: usize,
    pub worker_ms: f32,
    pub wall_ms: f32,
    pub swap_ms: f32,
}

pub struct Cut {
    pub tool: CutTool,
    job: Option<Job>,
    /// Asking whether to drop the levels before cutting.
    confirm: Option<Request>,
    said: Option<(Instant, String)>,
    ids: Option<(egui::Id, egui::Id)>,
    pub last: Option<Timing>,
}

impl Default for Cut {
    fn default() -> Cut {
        Cut { tool: CutTool::from_env(), job: None, confirm: None, said: None, ids: None, last: None }
    }
}

impl Cut {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// Drops one under way (a new or opened model): the worker is told to stop.
    pub fn cancel(&mut self) {
        if let Some(j) = self.job.take() {
            j.cancel.store(true, Ordering::Relaxed);
        }
        self.tool.cancel();
        self.confirm = None;
        self.said = None;
    }
}

impl BarroApp {
    /// What stops a cut starting.
    pub(super) fn can_cut(&self) -> Result<(), &'static str> {
        if let Some(why) = self.objs.why_not() {
            return Err(why);
        }
        if self.swapping() || self.history.busy() || self.mask_tools.busy() || self.active.is_some() {
            return Err("Wait for what's under way to finish");
        }
        if self.mesh.tris.len() < 4 {
            return Err("There's too little of the model to cut");
        }
        Ok(())
    }

    /// An outline was let go in the view: asks for the cut (after saying what it drops, if the model has levels).
    pub(super) fn cut_drawn(&mut self, ctx: &Context, rect: egui::Rect, drawn: Drawn, alt: bool) {
        if let Err(why) = self.can_cut() {
            self.files.say(why);
            return;
        }
        // The camera as the object sees it (its own units), like the mask's box; a symmetry copy then acts through the object's frame.
        let cam = self.ocam();
        let aspect = rect.width() / rect.height().max(1.0);
        let view = cam.view();
        let t = &self.cut.tool;
        let frame = self.object;
        let models: Vec<Mat4> = if t.mirror && self.sym.is_on() { self.sym.copies(frame).iter().map(|c| Mat4::from(frame.inverse() * c.inverse() * frame)).collect() } else { vec![Mat4::IDENTITY] };
        let keys = if t.what == What::Split && t.fill != Fill::Open { self.printcut.keys_for_cut(self.mm_per_unit()) } else { None };
        let own = (t.own_set || keys.is_some()) && t.fill != Fill::Open;
        let top = self.mesh.sets.highest();
        let req = Request {
            what: t.what,
            drawn,
            remove_inside: t.removing_inside(alt),
            fill: t.fill,
            spread: t.spread,
            cap_set: if own && top < u16::MAX { top + 1 } else { 0 },
            visible_only: t.visible_only,
            cap_open: t.cap_open,
            keys,
            view,
            view_proj: cam.projection(aspect) * view,
            origin: Vec2::new(rect.min.x, rect.min.y),
            size: Vec2::new(rect.width(), rect.height()),
            models,
        };
        if self.mesh.multi.is_some() {
            self.cut.confirm = Some(req);
        } else {
            self.cut_start(ctx, req);
        }
    }

    fn cut_start(&mut self, ctx: &Context, req: Request) {
        self.cut.confirm = None;
        if self.can_cut().is_err() || !self.layers_gate(super::layerwork::Ask::Carry) {
            return;
        }
        let snap = self.snapshot_active();
        let multi = self.mesh.multi.clone();
        // A cut keeps the painting of a painted model, on the part left and on the piece (baked onto the new triangles, as a remesh does).
        let keep = self.mesh.skin().cloned();
        let share = if keep.is_some() { 0.5 } else { 0.95 };
        let progress = Progress::default();
        let cancel = Arc::new(AtomicBool::new(false));
        let (p, c, ctx2) = (progress.clone(), cancel.clone(), ctx.clone());
        let (tx, rx) = channel();
        let (what, drawn_with) = (req.what, req.drawn.outline.with_a());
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
                    let reach = (req.size.x.max(req.size.y) * 12.0) as f64;
                    let volumes: Vec<Volume> = req.models.iter().filter_map(|m| Some(Volume::new(req.view, req.view_proj, *m, req.origin, req.size, req.drawn.polygon(reach)?))).collect();
                    if volumes.is_empty() {
                        return Err(Stop::Failed("the outline has no area".to_string()));
                    }
                    let opts = Options { what: req.what, remove_inside: req.remove_inside, fill: req.fill, spread: req.spread, cap_set: req.cap_set, visible_only: req.visible_only, cap_open: req.cap_open };
                    let out = cutparts::run(&Input { pos: &scene.pos, tris: &scene.tris, mask: &mask, hidden: &scene.hidden, sets: &scene.sets }, &volumes, &opts, &Ctl { say: &say, cancel: &c })?;
                    let mut note = String::new();
                    let out = match (&req.keys, out.piece.is_some() && req.cap_set != 0) {
                        (Some(k), true) => match crate::printkey::key_split(&out, k, req.cap_set, &Ctl { say: &say, cancel: &c }) {
                            Ok(keyed) => {
                                let r = keyed.report;
                                let (pegs, magnets) = (r.pegs, r.magnets);
                                let many = |n: usize, one: &str, more: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {more}") };
                                let mut parts = Vec::new();
                                if pegs > 0 {
                                    parts.push(many(pegs, "connector", "connectors"));
                                }
                                if magnets > 0 {
                                    parts.push(many(magnets, "pair of magnet pockets", "pairs of magnet pockets"));
                                }
                                note = format!(", with {}", parts.join(", "));
                                keyed.out
                            }
                            Err(Stop::Failed(why)) => {
                                note = format!(", no connectors: {why}");
                                out
                            }
                            Err(e) => return Err(e),
                        },
                        _ => out,
                    };
                    let mut mesh = into_mesh(out.main);
                    let mut piece = out.piece.map(into_mesh);
                    // The colour goes across by the nearest place on the model as it was.
                    for m in std::iter::once(&mut mesh).chain(piece.as_mut()) {
                        let colour = crate::colour::carry_nearest(&[(&scene.pos, &scene.tris, &scene.colour)], &m.pos);
                        if !colour.is_empty() {
                            m.colour.install(colour);
                        }
                    }
                    if let Some(old) = &keep {
                        let baker = crate::rebake::Rebaker::new(old, &scene.pos, &scene.tris)?;
                        let paint = |m: &mut SculptMesh, from: f32, to: f32| -> Result<(), Stop> {
                            let scaled = |f: f32| {
                                p.set(from + (to - from) * f);
                                ctx2.request_repaint();
                            };
                            m.skin = Some(Arc::new(baker.bake(&m.pos, &m.tris, &Ctl { say: &scaled, cancel: &c })?));
                            Ok(())
                        };
                        let parts = 1 + piece.is_some() as usize;
                        paint(&mut mesh, 0.5, 0.5 + 0.48 / parts as f32)?;
                        if let Some(m) = &mut piece {
                            paint(m, 0.5 + 0.48 / parts as f32, 0.98)?;
                        }
                    }
                    let after = MeshData::of(&mesh);
                    let pos_cache = PageCache::build(&mesh.pos);
                    let piece = piece.map(|m| {
                        let cache = PageCache::build(&m.pos);
                        (m, cache)
                    });
                    p.set(1.0);
                    Ok(Done { mesh, pos_cache, before, after, piece, report: out.report, worker_ms: t.elapsed().as_secs_f32() * 1000.0, note })
                })
            }));
            let done = done.unwrap_or_else(|_| Err(Stop::Failed("something went wrong inside Barro while doing this".to_string())));
            let _ = tx.send(done);
            ctx2.request_repaint();
        });
        self.cut.job = Some(Job { what, drawn_with, progress, cancel, rx, started: Instant::now() });
    }

    /// Once a frame: takes a finished cut and swaps it in, and draws the pill and the question about levels.
    pub(super) fn cut_frame(&mut self, ctx: &Context) {
        if let Some(job) = &self.cut.job {
            match job.rx.try_recv() {
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
                Err(TryRecvError::Disconnected) => self.cut.job = None,
                Ok(result) => {
                    let job = self.cut.job.take().unwrap();
                    match result {
                        Err(Stop::Cancelled) => {}
                        // An outline that takes in nothing, or all of it, is said in a line and not made a fuss of.
                        Err(Stop::Failed(why)) if why.starts_with("the outline") => self.files.say(format!("Nothing was cut: {why}")),
                        Err(Stop::Failed(why)) => self.files.problem = Some(format!("Couldn't cut this model: {why}.\n\nIt's as it was.")),
                        Ok(done) => self.cut_land(done, &job),
                    }
                }
            }
        }
        self.cut_ui(ctx);
    }

    fn cut_land(&mut self, done: Done, job: &Job) {
        let swap = Instant::now();
        let Done { mesh, pos_cache, before, after, piece, report, worker_ms, note } = done;
        let name = format!("{} part", self.objs.current().name);
        let parent = self.objs.current().id;
        self.adopt_mesh(mesh, pos_cache, before, after);
        let step_name = match job.what {
            What::Trim => "Trim",
            What::Slice => "Slice",
            What::Split => "Split off",
        };
        self.history.label(format!("{step_name} with {}", job.drawn_with));
        if let Some((piece, piece_cache)) = piece {
            // The new object is part of that step: undo takes it away and redo brings it back (`splitlink.rs`).
            let step = self.history.newest();
            let id = self.add_piece(&name, piece, piece_cache);
            if let Some(step) = step {
                self.splits.add(parent, step, id);
            }
        }
        let tris = self.mesh.tris.len();
        self.cut.last = Some(Timing { from: report.from, tris, cut: report.cut, caps: report.caps, cap_tris: report.cap_tris, worker_ms, wall_ms: job.started.elapsed().as_secs_f32() * 1000.0, swap_ms: swap.elapsed().as_secs_f32() * 1000.0 });
        let verb = match job.what {
            What::Trim => "Trimmed",
            What::Slice => "Sliced",
            What::Split => "Split off",
        };
        let mut say = format!("{verb}: {} triangles down to {}", short_count(report.from), short_count(tris));
        if report.caps > 0 {
            say += &format!(", {} {} capped", report.caps, if report.caps == 1 { "hole" } else { "holes" });
        }
        say += &note;
        if report.left_open > 0 {
            say += &format!("; {} {} left open against the model's own edge (Cap open surfaces too closes {})", report.left_open, if report.left_open == 1 { "hole" } else { "holes" }, if report.left_open == 1 { "it" } else { "them" });
        }
        self.cut.said = Some((Instant::now(), say));
    }

    /// The pill over the view while it works, the line that says what it did, and the question about levels.
    fn cut_ui(&mut self, ctx: &Context) {
        let p = pal();
        let (pill_id, said_id) = *self.cut.ids.get_or_insert_with(|| (egui::Id::unique("cut pill"), egui::Id::unique("cut said")));
        let frame = || egui::Frame::new().fill(p.panel).stroke(egui::Stroke::new(1.0, p.panel_line)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8));
        if let Some(j) = &self.cut.job {
            let verb = match j.what {
                What::Trim => "Trimming",
                What::Slice => "Slicing",
                What::Split => "Splitting off",
            };
            let text = format!("{verb}: {:.0}%", j.progress.get() * 100.0);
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
                self.cut.cancel();
            }
        } else if let Some((at, text)) = &self.cut.said {
            if at.elapsed() > Duration::from_secs(8) {
                self.cut.said = None;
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
        if self.cut.confirm.is_some() {
            let levels = self.mesh.multi.as_ref().map_or(0, |m| m.top() + 1);
            let mut answer = None;
            crate::modal::Modal::new("Cutting drops the levels").show(ctx, |ui| {
                ui.label(format!("This model has {levels} subdivision levels. A cut makes a new mesh, so the levels go and what's on screen is all that's left."));
                ui.label(RichText::new("Undo brings them back.").color(p.text_2));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Cut").clicked() {
                        answer = Some(true);
                    }
                    if ui.button("Keep the levels").clicked() {
                        answer = Some(false);
                    }
                });
            });
            match answer {
                Some(true) => {
                    if let Some(req) = self.cut.confirm.take() {
                        self.cut_start(ctx, req);
                    }
                }
                Some(false) => self.cut.confirm = None,
                None => {}
            }
        }
    }

    /// The **Cut** menu: what to do, what to draw, and what goes over the hole.
    pub(super) fn cut_menu(&mut self, ui: &mut egui::Ui) {
        let on = self.tool == Tool::Cut;
        let menu = ui.menu(if on { "Cut \u{2022}" } else { "Cut" }, |ui| {
            ui.label(RichText::new("Cut through the model along the way you look").color(pal().text_2));
            let t = &mut self.cut.tool;
            ui.horizontal(|ui| {
                for w in What::ALL {
                    ui.selectable_value(&mut t.what, w, w.name()).on_hover_text(w.tip());
                }
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("With a").color(pal().text_2));
                for o in crate::cuttool::Outline::ALL {
                    ui.selectable_value(&mut t.outline, o, o.name()).on_hover_text(o.tip());
                }
            });
            if t.what != What::Slice {
                let what = if t.what == What::Trim { "Takes away" } else { "Takes off" };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(what).color(pal().text_2));
                    ui.selectable_value(&mut t.inside, true, "the inside").on_hover_text("What's inside the outline (for a line, the side to the right of the way you drag). Alt, as you let go, takes the other");
                    ui.selectable_value(&mut t.inside, false, "the outside").on_hover_text("Everything but what's inside the outline");
                });
            }
            ui.checkbox(&mut t.visible_only, "Only what shows").on_hover_text("Cut only the surface the camera sees (the front faces, with nothing in front of them). The back of the model, and anything behind a fold, is left as it was, and the hole is capped where the cut stops");
            ui.separator();
            ui.label(RichText::new("The hole").color(pal().text_2));
            for f in Fill::ALL {
                ui.radio_value(&mut t.fill, f, f.name()).on_hover_text(f.tip());
            }
            if t.fill == Fill::Even {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Points").color(pal().text_2));
                    ui.add(egui::Slider::new(&mut t.spread, 0.5..=3.0).show_value(false)).on_hover_text("How far apart the cap's inner points are, against the hole's own edges. Smaller makes more, finer triangles");
                });
            }
            if t.fill != Fill::Open {
                ui.checkbox(&mut t.cap_open, "Cap open surfaces too").on_hover_text("When the cut runs out against the model's own open edge (a cloth's border, a bowl's rim), close the hole there as well. Off, those holes are left open and the line that says what was cut tells you so");
                ui.checkbox(&mut t.own_set, "Cap in a face set of its own").on_hover_text("The cap's triangles get their own face set, so you can hide, mask or work on the cap alone");
            }
            ui.separator();
            let mirrors = self.sym.is_on();
            ui.add_enabled(mirrors, egui::Checkbox::new(&mut self.cut.tool.mirror, "Cut the mirror image too")).on_hover_text(if mirrors { format!("Cuts the same outline mirrored by the symmetry that's on ({})", self.sym.label()) } else { "Turn a symmetry on in the Symmetry menu to cut its mirror image too".to_string() });
            ui.add_space(4.0);
            let can = self.can_cut();
            let b = ui.add_enabled(can.is_ok() || on, egui::Button::new(if on { "Cut tool in hand (L)" } else { "Pick the Cut tool (L)" }));
            if b.clicked() {
                self.tool = Tool::Cut;
                ui.close();
            }
        });
        menu.response.on_hover_text("Trim, slice or split the model with a lasso, a line or a box drawn through it, and cap the hole");
    }
}

fn into_mesh(p: Part) -> SculptMesh {
    MeshData { pos: p.pos, tris: Arc::new(p.tris), mask: p.mask, colour: Default::default(), hidden: Arc::new(p.hidden), sets: Arc::new(p.sets), multi: None, layers: None, skin: None }.into_mesh()
}
