//! `BARRO_BENCH=<level> BARRO_BENCH_LEVELS=<n>`: before its strokes, the bench subdivides n times, steps
//! down n levels and back up n, and says what each step cost: the worker's time, what the window
//! spent swapping the mesh in, and what the window's thread spent on the frames while the worker ran and while the
//! card was being sent the new level. The strokes then run on the top level, so the brush numbers are the
//! ones of a model that carries its levels. `BARRO_NO_STREAM=1` sends the whole new level in one
//! frame, as a topology swap used to, to compare.

use std::time::Instant;

use egui::Context;

use super::BarroApp;
use super::levels::Op;

pub struct LevelsBench {
    plan: Vec<Op>,
    next: usize,
    phase: Phase,
    last: Option<Instant>,
    /// Frame times while the worker ran, and from the frame that swapped the mesh in until the card had all of it.
    working: Vec<f32>,
    sending: Vec<f32>,
    started: Instant,
}

enum Phase {
    Warm(u32),
    Working,
    Sending,
    Rest(u32),
}

fn pct(v: &mut [f32], p: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    v[((v.len() - 1) as f32 * p).round() as usize]
}

impl LevelsBench {
    pub fn from_env() -> Option<LevelsBench> {
        let n: usize = std::env::var("BARRO_BENCH_LEVELS").ok()?.parse().ok()?;
        let plan = [(n, Op::Subdivide), (n, Op::Lower), (n, Op::Raise)].into_iter().flat_map(|(k, op)| std::iter::repeat_n(op, k)).collect();
        Some(LevelsBench { plan, next: 0, phase: Phase::Warm(20), last: None, working: Vec::new(), sending: Vec::new(), started: Instant::now() })
    }
}

impl BarroApp {
    /// Called once a frame by the bench. True while the level steps are still going (the strokes wait).
    pub(super) fn levels_bench_step(&mut self, ctx: &Context) -> bool {
        let Some(mut b) = self.levels_bench.take() else { return false };
        let now = Instant::now();
        b.last = Some(now);
        // What the window's thread spent on this frame: under the hidden display frames never come faster than about 32 ms, so the gap between them says nothing.
        let dt = self.stats.work_ms;
        let timing = self.levels.last.take();
        match b.phase {
            Phase::Warm(0) | Phase::Rest(0) => {
                if b.next >= b.plan.len() {
                    println!("levels: done, {} steps, now level {} of {}", b.plan.len(), self.mesh.multi.as_ref().map_or(1, |m| m.current + 1), self.mesh.multi.as_ref().map_or(1, |m| m.top() + 1));
                    return false;
                }
                b.working.clear();
                b.sending.clear();
                b.started = now;
                let op = b.plan[b.next];
                if self.levels_start(ctx, op) {
                    b.phase = Phase::Working;
                } else {
                    println!("levels: {op:?} wouldn't start");
                    return false;
                }
            }
            Phase::Warm(n) => b.phase = Phase::Warm(n - 1),
            Phase::Rest(n) => b.phase = Phase::Rest(n - 1),
            Phase::Working => {
                if let Some(t) = timing {
                    // This frame swapped the mesh in; with streaming off it also sent all of it.
                    b.sending.push(dt);
                    b.phase = Phase::Sending;
                    let streaming = self.renderer.as_ref().is_some_and(|r| r.streaming());
                    println!("levels: {:?} -> {} triangles{}: worker {:.0} ms ({:.0} ms from the click), swap on the window {:.2} ms, {} frames while it worked (median {:.1}, worst {:.1} ms)", t.op, t.tris, if self.mesh.skin().is_some() { ", painted" } else { "" }, t.worker_ms, t.wall_ms, t.swap_ms, b.working.len(), pct(&mut b.working.clone(), 0.5), pct(&mut b.working.clone(), 1.0));
                    let _ = streaming;
                } else {
                    b.working.push(dt);
                }
            }
            Phase::Sending => {
                if self.renderer.as_ref().is_some_and(|r| r.streaming()) {
                    b.sending.push(dt);
                } else {
                    b.sending.push(dt);
                    let mut s = b.sending.clone();
                    println!("levels:   sent to the card over {} frames in {:.0} ms: median {:.1}, p95 {:.1}, worst {:.1} ms", s.len(), (now - b.started).as_secs_f32() * 1000.0, pct(&mut s, 0.5), pct(&mut s, 0.95), pct(&mut s, 1.0));
                    b.next += 1;
                    b.phase = Phase::Rest(10);
                }
            }
        }
        self.levels_bench = Some(b);
        ctx.request_repaint();
        true
    }
}
