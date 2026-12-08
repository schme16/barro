//! The window's side of subdivision levels: the **Levels** menu, D, Shift+D and Ctrl+D, the worker
//! that does the work (`multires.rs`) and the swap of the finished mesh into the window.
//!
//! A step is a topology change, so it takes the whole model to a new mesh. The worker takes the model as
//! the save does (the points in shared pages, so the window copies nothing), builds the new level,
//! and hands back the mesh plus both sides for `History::push_topology`, so it undoes. The window
//! swaps the mesh in, and the card gets it a slice a frame (`Renderer::pump_stream`) while the old
//! level stays on screen. Sculpting waits for both.
//!
//! Deleting the levels above or below the one on screen changes no point, only what the model
//! remembers, so there is no mesh to swap or send: the worker makes the two sides for undo and the
//! window just takes the shorter stack.

use crate::theme::Menus as _;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use egui::{Align2, Context, RichText};
use glam::Vec3;

use super::BarroApp;
use crate::keymap::Action;
use crate::history::{self, MeshData};
use crate::io::Progress;
use crate::io::snapshot::PageCache;
use crate::mesh::SculptMesh;
use crate::multires::{self, Multires, Rule, Source};
use crate::theme::{self, pal};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Op {
    /// A smoother level above (Loop).
    Subdivide,
    /// A level above that keeps every point where it is.
    SubdivideSimple,
    Raise,
    Lower,
    /// Drop the levels above this one, and the detail in them.
    DeleteAbove,
    /// Drop the levels below this one, which becomes the lowest.
    DeleteBelow,
}

impl Op {
    fn deletes(self) -> bool {
        matches!(self, Op::DeleteAbove | Op::DeleteBelow)
    }

    fn subdivides(self) -> bool {
        matches!(self, Op::Subdivide | Op::SubdivideSimple)
    }

    /// What the History panel calls the step this made.
    fn step_name(self) -> &'static str {
        match self {
            Op::Subdivide => "Subdivide",
            Op::SubdivideSimple => "Subdivide, keeping the shape",
            Op::Raise => "Up a level",
            Op::Lower => "Down a level",
            Op::DeleteAbove => "Delete the levels above",
            Op::DeleteBelow => "Delete the levels below",
        }
    }
}

/// What a step made of the model.
enum Made {
    /// A new mesh to swap in and send to the card.
    Mesh(SculptMesh, PageCache<Vec3>),
    /// The same mesh with a different stack of levels (`None`: no levels left).
    Levels(Option<Arc<Multires>>),
}

/// What a finished step brings back.
struct Done {
    made: Made,
    before: MeshData,
    after: MeshData,
    /// How long the worker took, for the bench.
    worker_ms: f32,
}

struct Job {
    op: Op,
    /// The level number shown while it works (counting from 1).
    to: usize,
    progress: Progress,
    rx: Receiver<Result<Done, String>>,
    started: Instant,
}

#[derive(Default)]
pub struct Levels {
    job: Option<Job>,
    /// The last step's timings, for the bench: what the worker took and what the window took to swap it in.
    pub last: Option<Timing>,
}

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub op: Op,
    pub worker_ms: f32,
    pub wall_ms: f32,
    pub swap_ms: f32,
    pub tris: usize,
}

impl Levels {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// Drops a step under way (a new or opened model): the worker finishes for nothing.
    pub fn cancel(&mut self) {
        self.job = None;
    }
}

/// The pool the worker's maths runs on: half the cores, so the brush's own (the global pool) never waits behind it.
pub(super) fn pool() -> &'static rayon::ThreadPool {
    static POOL: OnceLock<rayon::ThreadPool> = OnceLock::new();
    POOL.get_or_init(|| {
        let n = (std::thread::available_parallelism().map_or(4, |n| n.get()) / 2).max(2);
        rayon::ThreadPoolBuilder::new().num_threads(n).thread_name(|i| format!("levels {i}")).build().expect("a thread pool for the levels worker")
    })
}

/// The painting of the mesh a step made. The surface is the same one cut finer or joined again, so the new triangles take their UVs from the old ones
/// and share the maps (`skincarry.rs`): nothing is baked, nothing is lost and it costs a few milliseconds, which is why a level step doesn't ask what to do with
/// the painting. Where that can't be done (empty slots closed up first, a step down from UVs a subdivision didn't make, or `BARRO_LEVELS_REBAKE=1` for the
/// bench) the old maps are baked onto the new triangles as a remesh does (`rebake.rs`).
#[allow(clippy::too_many_arguments)]
fn paint_level(old: &Arc<crate::skin::Skin>, op: Op, multi: Option<&Multires>, compacted: bool, pos: &[Vec3], tris: &[[u32; 3]], mesh: &mut SculptMesh, say: &(dyn Fn(f32) + Sync)) -> Result<(), crate::remesh::Stop> {
    // Where each triangle of the level on screen after the step was made, as that level remembers it.
    let made = |m: Option<&Multires>| m.and_then(|m| m.levels[m.current].made.clone());
    let carried = if compacted || std::env::var_os("BARRO_LEVELS_REBAKE").is_some() {
        None
    } else {
        match op {
            Op::Subdivide | Op::SubdivideSimple | Op::Raise => crate::skincarry::up(old, made(mesh.multi.as_deref()).as_deref().map(|v| v.as_slice()), &mesh.tris),
            Op::Lower => crate::skincarry::down(old, made(multi).as_deref().map(|v| v.as_slice()), &mesh.tris),
            Op::DeleteAbove | Op::DeleteBelow => None,
        }
    };
    match carried {
        Some(skin) => {
            mesh.skin = Some(Arc::new(skin));
            say(1.0);
            Ok(())
        }
        None => crate::rebake::keep(old, pos, tris, mesh, &std::sync::atomic::AtomicBool::new(false), say, 0.0, 1.0),
    }
}

/// "1.3M", "330k", "5.2M": a triangle count the way the menus say it.
pub(super) fn short_count(n: usize) -> String {
    if n >= 1_000_000 { format!("{:.1}M", n as f32 / 1e6) } else if n >= 1000 { format!("{}k", (n as f32 / 1000.0).round()) } else { n.to_string() }
}

impl BarroApp {
    /// What stops a step starting or sculpting going on: one under way, or the card still being sent the last.
    pub(super) fn swapping(&self) -> bool {
        self.levels.busy() || self.remesh.busy() || self.decimate.busy() || self.retopo.busy() || self.cut.busy() || self.boolean.busy() || self.lids.busy() || self.sets.busy() || self.gizmo.committing() || self.prims.busy() || self.renderer.as_ref().is_some_and(|r| r.streaming())
    }

    /// Puts a mesh a worker built in the model's place, as the whole model: the old one (and the save caches that held its points) are
    /// let go of on a thread, the card is told to take the new one a slice a frame (`stream`) and everything that knew the old one is reset.
    /// `blank` leaves nothing on screen until the new one is whole (a different model, not a changed one).
    pub(super) fn install_mesh(&mut self, mesh: SculptMesh, pos_cache: PageCache<Vec3>, stream: bool, blank: bool) {
        // The lines drawn on the old mesh go to the new one by where they ran (a different model has none).
        let carried = (!blank && !self.mesh.lines.is_empty()).then(|| crate::lines::refreshed(&self.mesh.lines, &self.mesh));
        let old = (std::mem::replace(&mut self.mesh, mesh), std::mem::replace(&mut self.files.pos_cache, pos_cache), std::mem::take(&mut self.files.mask_cache), std::mem::take(&mut self.files.layer_cache));
        // Letting go of a few hundred megabytes takes a moment, and while the memory is being given back to the system every frame that
        // asks for a fresh page waits behind it (a frame that sends the card its first slice went from 3 ms to 12): it is let go of on a
        // thread once the card has the new model (see `bury`).
        self.graveyard.push(Box::new(old));
        if let Some(c) = carried.filter(|_| self.mesh.lines.is_empty()) {
            self.lines_carry(c);
        }
        self.mesh_new = true;
        self.stream_new = stream && std::env::var_os("BARRO_NO_STREAM").is_none();
        self.stream_blank = self.stream_new && blank;
        self.dirty.begin(self.mesh.pos.len());
        self.active = None;
        if let Some(g) = &mut self.gpu {
            g.cancel();
        }
        self.mask_tools.reset();
    }

    /// Swaps in a mesh a worker built (a level, a remesh) and keeps both sides for undo; the card gets it a slice a frame.
    pub(super) fn adopt_mesh(&mut self, mesh: SculptMesh, pos_cache: PageCache<Vec3>, mut before: MeshData, after: MeshData) {
        // A step that builds the model again leaves the sculpt layers with the old one, baked: the points are shown where they are, so the
        // new mesh just has no layers, and the step's undo has them (a step that carries them itself has put them in `before`).
        if before.layers.is_none() && !self.mesh.layers.is_empty() {
            before.layers = Some(Arc::new(std::mem::take(&mut self.mesh.layers)));
        }
        // The painting stays with the old triangles, and the step's undo has it (`after` is the new mesh's own, which has none unless the step laid one).
        if before.skin.is_none() {
            before.skin = self.mesh.skin().cloned();
        }
        // The surface Umber was sent stays the sculpt's through the step, so strokes after it don't smear a painting brought back.
        let kept = self.umber_surface_kept();
        self.install_mesh(mesh, pos_cache, true, false);
        if kept {
            self.umber_follow();
        }
        self.history.push_topology(before, after);
        self.files.changed();
    }

    /// How many levels there are above and below the one on screen.
    fn multi_counts(&self) -> (usize, usize) {
        self.mesh.multi.as_ref().map_or((0, 0), |m| (m.top() - m.current, m.current))
    }

    /// What deleting levels would let go of, in bytes (the points of the level on screen stay).
    fn levels_freed(&self, op: Op) -> usize {
        let Some(m) = &self.mesh.multi else { return 0 };
        let cut = if op == Op::DeleteAbove { m.without_above() } else { m.without_below() };
        m.bytes().saturating_sub(cut.map_or(0, |c| c.bytes()))
    }

    /// Where the model stands: the level on screen and the top one, counting from 1.
    fn level_now(&self) -> (usize, usize) {
        self.mesh.multi.as_ref().map_or((1, 1), |m| (m.current + 1, m.top() + 1))
    }

    fn can_step(&self, op: Op) -> Result<(), &'static str> {
        if let Some(why) = self.objs.why_not() {
            return Err(why);
        }
        if self.swapping() || self.history.busy() || self.mask_tools.busy() || self.active.is_some() {
            return Err("Wait for what's under way to finish");
        }
        let multi = self.mesh.multi.as_ref();
        match op {
            Op::Subdivide | Op::SubdivideSimple => {
                if multi.is_some_and(|m| m.can_raise()) {
                    return Err("Step up to the top level to subdivide further");
                }
                if self.mesh.tris.len() * 4 > multires::MAX_TRIS {
                    return Err("Over 22 million triangles is more than Barro holds");
                }
                Ok(())
            }
            Op::Raise => if multi.is_some_and(|m| m.can_raise()) { Ok(()) } else { Err("This is the top level") },
            Op::Lower => if multi.is_some_and(|m| m.can_lower()) { Ok(()) } else { Err("This is the lowest level") },
            Op::DeleteAbove => if multi.is_some_and(|m| m.can_raise()) { Ok(()) } else { Err("There are no levels above this one") },
            Op::DeleteBelow => if multi.is_some_and(|m| m.can_lower()) { Ok(()) } else { Err("There are no levels below this one") },
        }
    }

    /// Starts a step on the worker, if one can start. Returns whether it did.
    pub(super) fn levels_start(&mut self, ctx: &Context, op: Op) -> bool {
        if self.can_step(op).is_err() || !self.layers_gate(super::layerwork::Ask::Carry) {
            return false;
        }
        let (now, _) = self.level_now();
        let to = match op {
            Op::Subdivide | Op::SubdivideSimple | Op::Raise => now + 1,
            Op::Lower => now - 1,
            Op::DeleteAbove | Op::DeleteBelow => now,
        };
        let snap = self.snapshot_active();
        let adj = self.mesh.adj.clone();
        let multi = self.mesh.multi.clone();
        // A painted model keeps its painting through a step (nothing asks: see `paint_level`).
        let keep = self.mesh.skin().cloned();
        let progress = Progress::default();
        let (p, ctx2) = (progress.clone(), ctx.clone());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool().install(|| {
                    let t = Instant::now();
                    let scene = snap.into_scene();
                    let mask: Vec<f32> = scene.layers.iter().find(|l| l.name == crate::mask::LAYER).map(|l| l.values.clone()).unwrap_or_default();
                    // The sculpt layers come across as the save has them (the window copied none of them).
                    let layers = crate::sculptlayers::layers_from_files(&scene.layers, scene.pos.len()).map(Arc::new);
                    let before = MeshData { pos: scene.pos.clone(), tris: scene.tris.clone(), mask: mask.clone(), colour: scene.colour.clone(), hidden: scene.hidden.clone(), sets: scene.sets.clone(), multi: multi.clone(), layers: layers.clone(), skin: None };
                    if op.deletes() {
                        // Not a point moves: the same mesh, with the levels it remembers cut down.
                        let m = multi.as_ref().ok_or("this model has no levels")?;
                        let cut = if op == Op::DeleteAbove { m.without_above() } else { m.without_below() }.map(Arc::new);
                        let after = MeshData { pos: scene.pos, tris: scene.tris.clone(), mask, colour: scene.colour.clone(), hidden: scene.hidden.clone(), sets: scene.sets.clone(), multi: cut.clone(), layers: layers.clone(), skin: None };
                        return Ok(Done { made: Made::Levels(cut), before, after, worker_ms: t.elapsed().as_secs_f32() * 1000.0 });
                    }
                    // Empty slots dynamic topology left are closed up first: a subdivision can't take a triangle with a corner twice.
                    // The layers don't go through that (they are baked into the clay for this one step, and undo has them).
                    let tidy = if multi.is_none() && op.subdivides() { crate::topo::compact(&scene.pos, &scene.tris, &scene.hidden, &scene.sets) } else { None };
                    let tidy_mask = tidy.as_ref().map(|c| crate::topo::compact_layer(&mask, &c.from)).unwrap_or_default();
                    let tidy_colour = tidy.as_ref().map(|c| crate::topo::compact_layer(&scene.colour, &c.from)).unwrap_or_default();
                    // The levels are worked out on the base (the clay under the layers), which for a model without layers is its points.
                    let carried = if tidy.is_some() { None } else { layers.clone() };
                    let base: Option<&[Vec3]> = carried.as_ref().map(|l| bytemuck::cast_slice(&l.channel(0).values));
                    let src = match &tidy {
                        Some(c) => Source { pos: &c.pos, tris: &c.tris, adj: &c.adj, mask: &tidy_mask, colour: &tidy_colour, hidden: &c.hidden, sets: &c.sets, multi: None },
                        None => Source { pos: base.unwrap_or(&scene.pos), tris: &scene.tris, adj: &adj, mask: &mask, colour: &scene.colour, hidden: &scene.hidden, sets: &scene.sets, multi: multi.as_ref() },
                    };
                    let say = |f: f32| {
                        p.set(f);
                        ctx2.request_repaint();
                    };
                    let mut mesh = match op {
                        Op::Subdivide => multires::subdivide(&src, &say),
                        Op::SubdivideSimple => multires::subdivide_with(&src, Rule::Simple, &say),
                        Op::Raise => multires::raise(&src, &say),
                        Op::Lower => multires::lower(&src, &say),
                        Op::DeleteAbove | Op::DeleteBelow => unreachable!("a delete returned above"),
                    }
                    .map_err(|e| format!("{e:#}"))?;
                    if let Some(l) = &carried {
                        match (op, multi.as_deref()) {
                            (Op::Subdivide | Op::SubdivideSimple, _) => crate::multilayers::subdivided(l, &mut mesh),
                            (Op::Raise, Some(old)) => crate::multilayers::raised(l, old, &mut mesh),
                            (Op::Lower, Some(old)) => crate::multilayers::lowered(l, old, &mut mesh),
                            _ => {}
                        }
                    }
                    if let Some(old) = &keep {
                        paint_level(old, op, multi.as_deref(), tidy.is_some(), &scene.pos, &scene.tris, &mut mesh, &|f| {
                            p.set(f);
                            ctx2.request_repaint();
                        })
                        .map_err(|e| match e {
                            crate::remesh::Stop::Failed(why) => format!("the painting couldn't be kept: {why}"),
                            crate::remesh::Stop::Cancelled => "stopped".to_string(),
                        })?;
                    }
                    let after = MeshData::of(&mesh);
                    let pos_cache = PageCache::build(&mesh.pos);
                    Ok(Done { made: Made::Mesh(mesh, pos_cache), before, after, worker_ms: t.elapsed().as_secs_f32() * 1000.0 })
                })
            }));
            let done = done.unwrap_or_else(|_| Err("something went wrong inside Barro while doing this; the model in the window is as it was".to_string()));
            let _ = tx.send(done);
            ctx2.request_repaint();
        });
        self.levels.job = Some(Job { op, to, progress, rx, started: Instant::now() });
        true
    }

    /// Once a frame: takes a finished step and swaps it in.
    pub(super) fn levels_frame(&mut self, ctx: &Context) {
        let Some(job) = &self.levels.job else { return };
        match job.rx.try_recv() {
            Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
            Err(TryRecvError::Disconnected) => self.levels.job = None,
            Ok(result) => {
                let job = self.levels.job.take().unwrap();
                match result {
                    Err(why) => self.files.problem = Some(format!("Couldn't {} this model: {why}.\n\nIt's as it was.", if job.op.subdivides() { "subdivide" } else if job.op.deletes() { "delete levels of" } else { "change the level of" })),
                    Ok(done) => {
                        let swap = Instant::now();
                        let Done { made, before, after, worker_ms } = done;
                        match made {
                            Made::Mesh(mesh, pos_cache) => {
                                self.adopt_mesh(mesh, pos_cache, before, after);
                                self.history.label(job.op.step_name());
                            }
                            Made::Levels(multi) => {
                                // The triangles are the ones it had, so the painting is on both sides.
                                let (mut before, mut after) = (before, after);
                                before.skin = self.mesh.skin().cloned();
                                after.skin = before.skin.clone();
                                self.mesh.multi = multi;
                                self.history.push_topology(before, after);
                                self.history.label(job.op.step_name());
                                self.files.changed();
                            }
                        }
                        self.levels.last = Some(Timing { op: job.op, worker_ms, wall_ms: job.started.elapsed().as_secs_f32() * 1000.0, swap_ms: swap.elapsed().as_secs_f32() * 1000.0, tris: self.mesh.tris.len() });
                    }
                }
            }
        }
    }

    /// The keys for the levels (the same as ZBrush's: D up, Shift+D down, Ctrl+D subdivide, Ctrl+Shift+D subdivide the simple way, unless you've changed them).
    pub(super) fn levels_keys(&mut self, ctx: &Context) {
        for (action, op) in [(Action::SubdivideSimple, Op::SubdivideSimple), (Action::Subdivide, Op::Subdivide), (Action::LevelDown, Op::Lower), (Action::LevelUp, Op::Raise)] {
            if self.keys.fired(ctx, action) {
                self.levels_start(ctx, op);
            }
        }
    }

    /// The **Levels** menu in the top bar.
    pub(super) fn levels_menu(&mut self, ui: &mut egui::Ui) {
        let (now, top) = self.level_now();
        let leveled = self.mesh.multi.is_some();
        let menu = ui.menu(if leveled { "Levels \u{2022}" } else { "Levels" }, |ui| {
            ui.label(RichText::new(format!("Level {now} of {top}, {} triangles", short_count(self.mesh.tris.len()))).color(pal().text_2));
            ui.separator();
            let after = short_count(self.mesh.tris.len() * 4);
            let lower_tip = crate::keymap::with_key("Step down to a lower level to make big changes. The detail above comes back with you when you step up", Action::LevelDown);
            let raise_tip = crate::keymap::with_key("Step up a level, with the detail you made there carried onto whatever you changed below", Action::LevelUp);
            let sub_tip = crate::keymap::with_key(&format!("Make a smoother level with four times the triangles ({after}), and keep this one to step back to"), Action::Subdivide);
            let simple_tip = format!("Make a level with four times the triangles ({after}) that keeps the shape: every point stays where it is and the new ones sit halfway along the edges, so nothing softens or shrinks{}", crate::keymap::paren(Action::SubdivideSimple));
            let steps = [
                (Op::Lower, "Lower level".to_string(), lower_tip),
                (Op::Raise, "Higher level".to_string(), raise_tip),
                (Op::Subdivide, format!("Subdivide to {after} triangles"), sub_tip),
                (Op::SubdivideSimple, format!("Simple subdivide to {after} triangles"), simple_tip),
            ];
            let mut asked = None;
            let mut one = |ui: &mut egui::Ui, this: &Self, op: Op, name: String, tip: String| {
                let can = this.can_step(op);
                let button = ui.add_enabled(can.is_ok(), egui::Button::new(name));
                let button = match can {
                    Ok(()) => button.on_hover_text(tip),
                    Err(why) => button.on_disabled_hover_text(why),
                };
                if button.clicked() {
                    asked = Some(op);
                }
            };
            for (op, name, tip) in steps {
                one(ui, self, op, name, tip);
            }
            ui.separator();
            let (above, below) = self.multi_counts();
            for (op, name, n, what) in [(Op::DeleteAbove, "Delete higher levels", above, "above"), (Op::DeleteBelow, "Delete lower levels", below, "below")] {
                let (them, hold) = if n == 1 { ("it", "it holds") } else { ("them", "they hold") };
                let which = if n == 1 { "level".to_string() } else { format!("{n} levels") };
                let extra = if op == Op::DeleteAbove { format!(", with the detail in {them},") } else { String::new() };
                let after = if op == Op::DeleteBelow { " This one becomes the lowest level." } else { "" };
                let tip = format!("Throw away the {which} {what} this one{extra} to free the memory {hold} ({}).{after} Undo brings {them} back", history::size_text(self.levels_freed(op)));
                one(ui, self, op, name.to_string(), tip);
            }
            if let Some(op) = asked {
                self.levels_start(&ui.ctx().clone(), op);
                ui.close();
            }
        });
        menu.response.on_hover_text("Subdivide the whole model and step between its levels: make big changes low, fine detail high, and the detail travels with you");
    }

    /// The line over the view: how far a step has got, or which level you're on.
    pub(super) fn levels_ui(&mut self, ctx: &Context) {
        let p = pal();
        if let Some(j) = &self.levels.job {
            let what = match j.op {
                Op::Subdivide | Op::SubdivideSimple => "Subdividing to",
                Op::Raise | Op::Lower => "Stepping to",
                Op::DeleteAbove | Op::DeleteBelow => "Deleting levels",
            };
            let text = if j.op.deletes() { format!("{what}...") } else { format!("{what} level {}: {:.0}%", j.to, j.progress.get() * 100.0) };
            crate::layout::note(ctx, egui::Area::new(egui::Id::unique("levels line")), -84.0).interactable(false).show(ctx, |ui| {
                egui::Frame::new().fill(p.panel).stroke(egui::Stroke::new(1.0, p.panel_line)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(text).font(theme::medium(13.0)).color(p.text)).extend());
                });
            });
        } else if self.renderer.as_ref().is_some_and(|r| r.streaming()) {
            ctx.request_repaint();
        }
        // Which level you're on, once the model has more than one.
        if let Some(m) = &self.mesh.multi {
            let text = format!("Level {} of {}", m.current + 1, m.top() + 1);
            let col = if m.can_raise() { p.accent } else { p.text_3 };
            egui::Area::new(egui::Id::unique("levels badge")).anchor(Align2::RIGHT_BOTTOM, [-16.0 - crate::layout::right_in(ctx), -40.0]).interactable(false).show(ctx, |ui| {
                ui.label(RichText::new(text).font(theme::mono(11.0)).color(col));
            });
        }
    }
}
