//! The window's side of subdivision levels: the **Levels** menu, D, Shift+D and Ctrl+D, the worker
//! that does the work (`multires.rs`) and the swap of the finished mesh into the window.
//!
//! A step is a topology change, so it takes the whole model to a new mesh. The worker takes the model as
//! the save does (the points in shared pages, so the window copies nothing), builds the new level,
//! and hands back the mesh plus both sides for `History::push_topology`, so it undoes. The window
//! swaps the mesh in, and the card gets it a slice a frame (`Renderer::pump_stream`) while the old
//! level stays on screen. Sculpting waits for both.

use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use egui::{Align2, Context, RichText};
use glam::Vec3;

use super::BarroApp;
use crate::history::MeshData;
use crate::io::Progress;
use crate::io::snapshot::PageCache;
use crate::mesh::SculptMesh;
use crate::multires::{self, Source};
use crate::theme::{self, pal};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Op {
    Subdivide,
    Raise,
    Lower,
}

/// What a finished step brings back.
struct Done {
    mesh: SculptMesh,
    pos_cache: PageCache<Vec3>,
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

/// "1.3M", "330k", "5.2M": a triangle count the way the menus say it.
pub(super) fn short_count(n: usize) -> String {
    if n >= 1_000_000 { format!("{:.1}M", n as f32 / 1e6) } else if n >= 1000 { format!("{}k", (n as f32 / 1000.0).round()) } else { n.to_string() }
}

impl BarroApp {
    /// What stops a step starting or sculpting going on: one under way, or the card still being sent the last.
    pub(super) fn swapping(&self) -> bool {
        self.levels.busy() || self.remesh.busy() || self.renderer.as_ref().is_some_and(|r| r.streaming())
    }

    /// Swaps in a mesh a worker built (a level, a remesh) and keeps both sides for undo; the card gets it a slice a frame.
    pub(super) fn adopt_mesh(&mut self, mesh: SculptMesh, pos_cache: PageCache<Vec3>, before: MeshData, after: MeshData) {
        let old = std::mem::replace(&mut self.mesh, mesh);
        // Letting go of a few hundred megabytes takes a moment; not the frame's.
        std::thread::spawn(move || drop(old));
        self.files.pos_cache = pos_cache;
        self.files.mask_cache = Default::default();
        self.mesh_new = true;
        self.stream_new = std::env::var_os("BARRO_NO_STREAM").is_none();
        self.dirty.begin(self.mesh.pos.len());
        self.active = None;
        self.mask_tools.reset();
        self.history.push_topology(before, after);
        self.files.changed();
    }

    /// Where the model stands: the level on screen and the top one, counting from 1.
    fn level_now(&self) -> (usize, usize) {
        self.mesh.multi.as_ref().map_or((1, 1), |m| (m.current + 1, m.top() + 1))
    }

    fn can_step(&self, op: Op) -> Result<(), &'static str> {
        if self.swapping() || self.history.busy() || self.mask_tools.busy() || self.active.is_some() {
            return Err("Wait for what's under way to finish");
        }
        let multi = self.mesh.multi.as_ref();
        match op {
            Op::Subdivide => {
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
        }
    }

    /// Starts a step on the worker, if one can start. Returns whether it did.
    pub(super) fn levels_start(&mut self, ctx: &Context, op: Op) -> bool {
        if self.can_step(op).is_err() {
            return false;
        }
        let (now, _) = self.level_now();
        let to = match op {
            Op::Subdivide | Op::Raise => now + 1,
            Op::Lower => now - 1,
        };
        let snap = self.snapshot();
        let adj = self.mesh.adj.clone();
        let multi = self.mesh.multi.clone();
        let progress = Progress::default();
        let (p, ctx2) = (progress.clone(), ctx.clone());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool().install(|| {
                    let t = Instant::now();
                    let scene = snap.into_scene();
                    let mask: Vec<f32> = scene.layers.iter().find(|l| l.name == crate::mask::LAYER).map(|l| l.values.clone()).unwrap_or_default();
                    let before = MeshData { pos: scene.pos.clone(), tris: scene.tris.clone(), mask: mask.clone(), hidden: scene.hidden.clone(), multi: multi.clone() };
                    let src = Source { pos: &scene.pos, tris: &scene.tris, adj: &adj, mask: &mask, hidden: &scene.hidden, multi: multi.as_ref() };
                    let say = |f: f32| {
                        p.set(f);
                        ctx2.request_repaint();
                    };
                    let mesh = match op {
                        Op::Subdivide => multires::subdivide(&src, &say),
                        Op::Raise => multires::raise(&src, &say),
                        Op::Lower => multires::lower(&src, &say),
                    }
                    .map_err(|e| format!("{e:#}"))?;
                    let after = MeshData::of(&mesh);
                    let pos_cache = PageCache::build(&mesh.pos);
                    Ok(Done { mesh, pos_cache, before, after, worker_ms: t.elapsed().as_secs_f32() * 1000.0 })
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
                    Err(why) => self.files.problem = Some(format!("Couldn't {} this model: {why}.\n\nIt's as it was.", if job.op == Op::Subdivide { "subdivide" } else { "change the level of" })),
                    Ok(done) => {
                        let swap = Instant::now();
                        let Done { mesh, pos_cache, before, after, worker_ms } = done;
                        self.adopt_mesh(mesh, pos_cache, before, after);
                        self.levels.last = Some(Timing { op: job.op, worker_ms, wall_ms: job.started.elapsed().as_secs_f32() * 1000.0, swap_ms: swap.elapsed().as_secs_f32() * 1000.0, tris: self.mesh.tris.len() });
                    }
                }
            }
        }
    }

    /// D steps up a level, Shift+D down, Ctrl+D subdivides (the same keys as ZBrush's).
    pub(super) fn levels_keys(&mut self, ctx: &Context) {
        let (divide, lower, raise) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::D),
                i.consume_key(egui::Modifiers::SHIFT, egui::Key::D),
                i.consume_key(egui::Modifiers::NONE, egui::Key::D),
            )
        });
        for (asked, op) in [(divide, Op::Subdivide), (lower, Op::Lower), (raise, Op::Raise)] {
            if asked {
                self.levels_start(ctx, op);
            }
        }
    }

    /// The **Levels** menu in the top bar.
    pub(super) fn levels_menu(&mut self, ui: &mut egui::Ui) {
        let (now, top) = self.level_now();
        let leveled = self.mesh.multi.is_some();
        let menu = ui.menu_button(if leveled { "Levels \u{2022}" } else { "Levels" }, |ui| {
            ui.label(RichText::new(format!("Level {now} of {top}, {} triangles", short_count(self.mesh.tris.len()))).color(pal().text_2));
            ui.separator();
            let after = short_count(self.mesh.tris.len() * 4);
            let lower_tip = "Step down to a lower level to make big changes. The detail above comes back with you when you step up (Shift+D)";
            let raise_tip = "Step up a level, with the detail you made there carried onto whatever you changed below (D)";
            let sub_tip = format!("Make a smoother level with four times the triangles ({after}), and keep this one to step back to (Ctrl+D)");
            let mut asked = None;
            for (op, name, tip) in [(Op::Lower, "Lower level".to_string(), lower_tip.to_string()), (Op::Raise, "Higher level".to_string(), raise_tip.to_string()), (Op::Subdivide, format!("Subdivide to {after} triangles"), sub_tip)] {
                let can = self.can_step(op);
                let button = ui.add_enabled(can.is_ok(), egui::Button::new(name));
                let button = match can {
                    Ok(()) => button.on_hover_text(tip),
                    Err(why) => button.on_disabled_hover_text(why),
                };
                if button.clicked() {
                    asked = Some(op);
                }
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
                Op::Subdivide => "Subdividing to",
                Op::Raise | Op::Lower => "Stepping to",
            };
            let text = format!("{what} level {}: {:.0}%", j.to, j.progress.get() * 100.0);
            egui::Area::new(egui::Id::unique("levels line")).anchor(Align2::LEFT_BOTTOM, [16.0, -84.0]).interactable(false).show(ctx, |ui| {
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
            egui::Area::new(egui::Id::unique("levels badge")).anchor(Align2::RIGHT_BOTTOM, [-16.0, -40.0]).interactable(false).show(ctx, |ui| {
                ui.label(RichText::new(text).font(theme::mono(11.0)).color(col));
            });
        }
    }
}
