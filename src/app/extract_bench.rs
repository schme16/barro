//! `BARRO_BENCH=<level> BARRO_BENCH_EXTRACT=<thickness>,<thickness>,...`: before its strokes, the bench masks a quarter of the sphere (the
//! part with x and y above zero), opens the extract panel and says what it cost: the copy and the first preview, then a drag of the
//! thickness from the first number to the last (each build's worker time, and the window's own thread time per frame while the
//! preview followed), then **Make it** (the time to the new object, and the window's frames while it went in). The thicknesses are shares of the
//! model's radius, so `0.02,0.1` drags from a thin plate to a thick one. It closes the window when it's done.

use std::time::Instant;

use egui::Context;

use super::BarroApp;

pub struct ExtractBench {
    thicks: Vec<f32>,
    phase: Phase,
    started: Instant,
    frames: Vec<f32>,
    /// The same frames without the wait for the card.
    free: Vec<f32>,
    builds: Vec<f32>,
    seen: u32,
    /// The card's time for a frame (the whole view, in ms), with only the model and then with the preview over it.
    card_model: Vec<f32>,
    card_preview: Vec<f32>,
    card_end: Vec<f32>,
    card_end_bare: Vec<f32>,
    saved: Option<(u64, glam::Mat4)>,
}

enum Phase {
    Warm(u32),
    /// Frames of the card's own time with the preview on screen (the view is drawn afresh each one).
    Card(u32),
    /// The same at the end of the drag, with the thicker shell.
    CardEnd(u32),
    First,
    Drag(u32),
    Settle,
    Make,
    /// Undo, then redo, with some frames after each for the shell to go and come back.
    Undo(u32),
    Redo(u32),
}

/// Frames the drag takes: the pointer moves a little each one.
const DRAG_FRAMES: u32 = 240;

fn pct(v: &[f32], p: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let mut v = v.to_vec();
    v.sort_by(f32::total_cmp);
    v[((v.len() - 1) as f32 * p).round() as usize]
}

impl ExtractBench {
    pub fn from_env() -> Option<ExtractBench> {
        let thicks: Vec<f32> = std::env::var("BARRO_BENCH_EXTRACT").ok()?.split(',').filter_map(|s| s.trim().parse().ok()).collect();
        (!thicks.is_empty()).then_some(ExtractBench { thicks, phase: Phase::Warm(24), started: Instant::now(), frames: Vec::new(), free: Vec::new(), builds: Vec::new(), seen: 0, card_model: Vec::new(), card_preview: Vec::new(), card_end: Vec::new(), card_end_bare: Vec::new(), saved: None })
    }

    fn push(&mut self, work: f32, free: f32) {
        self.frames.push(work);
        self.free.push(free);
    }

    fn say_frames(&self, what: &str) {
        println!("extract: {what}: {} frames, window ms median {:.1}, p95 {:.1}, worst {:.1}; without the wait for the card (it is timed, so the window waits for it) median {:.1}, p95 {:.1}, worst {:.1}", self.frames.len(), pct(&self.frames, 0.5), pct(&self.frames, 0.95), pct(&self.frames, 1.0), pct(&self.free, 0.5), pct(&self.free, 0.95), pct(&self.free, 1.0));
    }
}

impl BarroApp {
    /// Called once a frame by the bench. True while it's going (the strokes wait).
    pub(super) fn extract_bench_step(&mut self, ctx: &Context) -> bool {
        let Some(mut b) = self.extract_bench.take() else { return false };
        let dt = self.stats.work_ms;
        // What the thread did without waiting for the card to finish the draw (which the bench makes it do, to time it).
        let free = (dt - self.stats.waited_ms).max(0.0);
        match b.phase {
            Phase::Warm(0) => {
                // A quarter of the sphere: the points with x and y above zero.
                let n = self.mesh.pos.len();
                self.mesh.mask.ensure(n);
                for v in 0..n {
                    let p = self.mesh.pos[v];
                    self.mesh.mask.set(v, if p.x > 0.0 && p.y > 0.0 { 1.0 } else { 0.0 });
                }
                self.extract.thick = b.thicks[0];
                self.extract_open();
                b.started = Instant::now();
                b.phase = Phase::First;
                println!("extract: {} triangles, a quarter masked", self.mesh.tris.len());
            }
            Phase::Warm(n) => {
                // The model on its own: the view is drawn afresh each frame, and the card says how long it took.
                self.drawn = None;
                b.card_model.extend(self.stats.draw_gpu_ms.filter(|_| n < 12));
                b.phase = Phase::Warm(n - 1);
            }
            Phase::Card(0) => {
                println!("extract: the card's time for the view: the model alone median {:.2} ms (worst {:.2}), with the 2.7M-triangle preview over it median {:.2} ms (worst {:.2})", pct(&b.card_model, 0.5), pct(&b.card_model, 1.0), pct(&b.card_preview, 0.5), pct(&b.card_preview, 1.0));
                b.frames.clear();
                b.free.clear();
                b.seen = self.extract.last.map_or(0, |t| t.worker_ms.to_bits());
                b.phase = Phase::Drag(0);
            }
            Phase::Card(n) => {
                self.drawn = None;
                b.card_preview.extend(self.stats.draw_gpu_ms.filter(|_| n < 8));
                b.phase = Phase::Card(n - 1);
            }
            Phase::First => {
                b.push(dt, free);
                if self.extract.settled() {
                    let t = self.extract.last.unwrap();
                    println!("extract: copy and first preview: {:.0} ms from opening (the build itself {:.0} ms on the worker, {:.0} ms with the wait, for {} triangles from {} picked, {} rows)", b.started.elapsed().as_secs_f32() * 1000.0, t.worker_ms, t.wall_ms, t.tris, t.picked, t.rows);
                    b.say_frames("while the copy and the first preview went");
                    b.frames.clear();
                    b.free.clear();
                    b.phase = Phase::Card(12);
                }
            }
            Phase::Drag(k) => {
                b.push(dt, free);
                let t = k as f32 / DRAG_FRAMES as f32;
                let (a, z) = (b.thicks[0], *b.thicks.last().unwrap());
                self.extract.thick = a + (z - a) * t;
                if let Some(l) = self.extract.last.filter(|l| l.worker_ms.to_bits() != b.seen) {
                    b.seen = l.worker_ms.to_bits();
                    b.builds.push(l.worker_ms);
                }
                b.phase = if k >= DRAG_FRAMES { Phase::Settle } else { Phase::Drag(k + 1) };
            }
            Phase::Settle => {
                b.push(dt, free);
                if self.extract.settled() {
                    if let Some(l) = self.extract.last.filter(|l| l.worker_ms.to_bits() != b.seen) {
                        b.builds.push(l.worker_ms);
                    }
                    println!("extract: dragging the thickness from {} to {}: {} previews built, worker ms median {:.0}, worst {:.0}", b.thicks[0], b.thicks.last().unwrap(), b.builds.len(), pct(&b.builds, 0.5), pct(&b.builds, 1.0));
                    b.say_frames("the window while the preview followed the drag");
                    b.frames.clear();
                    b.free.clear();
                    b.phase = Phase::CardEnd(14);
                }
            }
            Phase::CardEnd(0) => {
                if let (Some(p), Some(r)) = (b.saved.take(), self.renderer.as_mut()) {
                    r.preview = Some(p);
                }
                println!("extract: the card's time for the view with the thickest shell over it: median {:.2} ms (worst {:.2}); the model alone then: median {:.2} ms", pct(&b.card_end, 0.5), pct(&b.card_end, 1.0), pct(&b.card_end_bare, 0.5));
                b.started = Instant::now();
                self.extract_make(ctx);
                b.phase = Phase::Make;
            }
            Phase::CardEnd(n) => {
                self.drawn = None;
                if n == 9 {
                    b.saved = self.renderer.as_mut().and_then(|r| r.preview.take());
                }
                if n >= 10 && n < 14 {
                    b.card_end.extend(self.stats.draw_gpu_ms);
                } else if n <= 8 && n >= 2 {
                    b.card_end_bare.extend(self.stats.draw_gpu_ms);
                }
                b.phase = Phase::CardEnd(n - 1);
            }
            Phase::Make => {
                b.push(dt, free);
                if !self.extract.open && self.pending.is_none() && !self.renderer.as_ref().is_some_and(|r| r.streaming()) {
                    println!("extract: Make it: {:.0} ms to the new object, now {} objects", b.started.elapsed().as_secs_f32() * 1000.0, self.objs.len());
                    b.say_frames("the window while it was made and sent to the card");
                    b.frames.clear();
                    b.free.clear();
                    self.history.request(false);
                    b.phase = Phase::Undo(12);
                }
            }
            Phase::Undo(0) => {
                b.push(dt, free);
                println!("extract: undo: {} objects (one step takes the shell away again)", self.objs.len());
                self.history.request(true);
                b.phase = Phase::Redo(12);
            }
            Phase::Undo(n) => {
                b.push(dt, free);
                b.phase = Phase::Undo(n - 1);
            }
            Phase::Redo(0) => {
                b.push(dt, free);
                println!("extract: redo: {} objects", self.objs.len());
                b.say_frames("the window while the shell went and came back");
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return true;
            }
            Phase::Redo(n) => {
                b.push(dt, free);
                b.phase = Phase::Redo(n - 1);
            }
        }
        self.extract_bench = Some(b);
        ctx.request_repaint();
        true
    }
}
