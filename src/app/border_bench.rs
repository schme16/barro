//! `BARRO_BENCH=<level> BARRO_BENCH_BORDER=polish` (or `crease`): the bench opens the Polish (or Crease) border panel on face set 3 (the bench
//! paints eight sets), waits for the first preview, then drags the Width slider from a narrow setting to a wide one and says what the window's
//! own thread spent in each frame while the preview followed, and how long it took to settle. It closes the window when it's done.

use std::time::Instant;

use egui::Context;

use super::BarroApp;
use crate::setborder::Mode;

pub struct BorderBench {
    mode: Mode,
    phase: Phase,
    started: Instant,
    frames: Vec<f32>,
}

enum Phase {
    Warm(u32),
    First,
    Drag(u32),
    Settle,
}

const DRAG_FRAMES: u32 = 240;
const NARROW: f32 = 0.005;

impl BorderBench {
    pub fn from_env() -> Option<BorderBench> {
        let mode = match std::env::var("BARRO_BENCH_BORDER").ok()?.as_str() {
            "crease" => Mode::Crease,
            _ => Mode::Polish,
        };
        Some(BorderBench { mode, phase: Phase::Warm(24), started: Instant::now(), frames: Vec::new() })
    }

    fn say(&self, what: &str) {
        let mut v = self.frames.clone();
        v.sort_by(f32::total_cmp);
        let at = |p: f32| v.get(((v.len().max(1) - 1) as f32 * p).round() as usize).copied().unwrap_or(0.0);
        println!("border: {what}: {} frames, window ms median {:.1}, p95 {:.1}, worst {:.1}", v.len(), at(0.5), at(0.95), at(1.0));
    }
}

impl BarroApp {
    /// Called once a frame by the bench. True while it's going (the strokes wait).
    pub(super) fn border_bench_step(&mut self, ctx: &Context) -> bool {
        let Some(mut b) = self.border_bench.take() else { return false };
        // What the thread did without waiting for the card to finish the draw (which the bench makes it do, to time it).
        let dt = (self.stats.work_ms - self.stats.waited_ms).max(0.0);
        let wide = if b.mode == Mode::Polish { 0.05 } else { 0.1 };
        match b.phase {
            Phase::Warm(0) => {
                self.sets.current = 3;
                self.sets.border.width = NARROW;
                self.border_open(b.mode);
                self.sets.border.width = NARROW;
                b.started = Instant::now();
                b.phase = Phase::First;
                println!("border: {} triangles, set 3, {:?}", self.mesh.tris.len(), b.mode);
            }
            Phase::Warm(n) => b.phase = Phase::Warm(n - 1),
            Phase::First => {
                b.frames.push(dt);
                if self.sets.border.settled_for_bench() {
                    println!("border: opened to the first preview in {:.0} ms ({} points moved, {:.0} ms on the worker)", b.started.elapsed().as_secs_f32() * 1000.0, self.sets.border.moved, self.sets.border.ms);
                    b.say("the window while the model was copied and the first preview laid");
                    b.frames.clear();
                    b.phase = Phase::Drag(0);
                }
            }
            Phase::Drag(k) => {
                b.frames.push(dt);
                let t = k as f32 / DRAG_FRAMES as f32;
                self.sets.border.width = NARROW + (wide - NARROW) * t;
                b.phase = if k >= DRAG_FRAMES { Phase::Settle } else { Phase::Drag(k + 1) };
            }
            Phase::Settle => {
                b.frames.push(dt);
                if self.sets.border.settled_for_bench() {
                    println!("border: dragging the width from {NARROW} to {wide}: now {} points moved, the last preview took {:.0} ms on the worker", self.sets.border.moved, self.sets.border.ms);
                    b.say("the window while the preview followed the drag");
                    self.border_cancel();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return true;
                }
            }
        }
        self.border_bench = Some(b);
        ctx.request_repaint();
        true
    }
}
