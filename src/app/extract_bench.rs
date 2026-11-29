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
    builds: Vec<f32>,
    seen: u32,
}

enum Phase {
    Warm(u32),
    First,
    Drag(u32),
    Settle,
    Make,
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
        (!thicks.is_empty()).then_some(ExtractBench { thicks, phase: Phase::Warm(20), started: Instant::now(), frames: Vec::new(), builds: Vec::new(), seen: 0 })
    }

    fn say_frames(&self, what: &str) {
        println!("extract: {what}: {} frames, window ms median {:.1}, p95 {:.1}, worst {:.1}", self.frames.len(), pct(&self.frames, 0.5), pct(&self.frames, 0.95), pct(&self.frames, 1.0));
    }
}

impl BarroApp {
    /// Called once a frame by the bench. True while it's going (the strokes wait).
    pub(super) fn extract_bench_step(&mut self, ctx: &Context) -> bool {
        let Some(mut b) = self.extract_bench.take() else { return false };
        let dt = self.stats.work_ms;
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
            Phase::Warm(n) => b.phase = Phase::Warm(n - 1),
            Phase::First => {
                b.frames.push(dt);
                if self.extract.settled() {
                    let t = self.extract.last.unwrap();
                    println!("extract: copy and first preview: {:.0} ms from opening (the build itself {:.0} ms on the worker, {:.0} ms with the wait, for {} triangles from {} picked, {} rows)", b.started.elapsed().as_secs_f32() * 1000.0, t.worker_ms, t.wall_ms, t.tris, t.picked, t.rows);
                    b.say_frames("while the copy and the first preview went");
                    b.frames.clear();
                    b.seen = self.extract.last.map_or(0, |t| t.worker_ms.to_bits());
                    b.phase = Phase::Drag(0);
                }
            }
            Phase::Drag(k) => {
                b.frames.push(dt);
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
                b.frames.push(dt);
                if self.extract.settled() {
                    if let Some(l) = self.extract.last.filter(|l| l.worker_ms.to_bits() != b.seen) {
                        b.builds.push(l.worker_ms);
                    }
                    println!("extract: dragging the thickness from {} to {}: {} previews built, worker ms median {:.0}, worst {:.0}", b.thicks[0], b.thicks.last().unwrap(), b.builds.len(), pct(&b.builds, 0.5), pct(&b.builds, 1.0));
                    b.say_frames("the window while the preview followed the drag");
                    b.frames.clear();
                    b.started = Instant::now();
                    self.extract_make(ctx);
                    b.phase = Phase::Make;
                }
            }
            Phase::Make => {
                b.frames.push(dt);
                if !self.extract.open && self.pending.is_none() && !self.renderer.as_ref().is_some_and(|r| r.streaming()) {
                    println!("extract: Make it: {:.0} ms to the new object, now {} objects", b.started.elapsed().as_secs_f32() * 1000.0, self.objs.len());
                    b.say_frames("the window while it was made and sent to the card");
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return true;
                }
            }
        }
        self.extract_bench = Some(b);
        ctx.request_repaint();
        true
    }
}
