//! `BARRO_BENCH=<level> BARRO_BENCH_CUT="trim,lasso,flat;trim,line;split,lasso"`: before its strokes, the bench makes each cut
//! (words as `BARRO_CUT` has them: what to do, what to draw, what goes over the hole) through the middle of the sphere, undoing each
//! so every one starts from the same model, and says what each cost: the worker's time, the triangles it made and capped, what the
//! window spent swapping the mesh in, and the window's own thread time per frame while the worker ran and while the card was sent
//! the new mesh.

use egui::{Context, Rect};
use glam::Vec2;

use super::BarroApp;
use crate::cuttool::{CutTool, Drawn, Outline};

pub struct CutBench {
    variants: Vec<String>,
    next: usize,
    phase: Phase,
    working: Vec<f32>,
    sending: Vec<f32>,
    /// The same frames without the wait for the card (the bench times each draw, which makes the window wait for it).
    sending_free: Vec<f32>,
}

enum Phase {
    Warm(u32),
    Working,
    Sending,
    Undoing(u32),
}

fn pct(v: &mut [f32], p: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    v[((v.len() - 1) as f32 * p).round() as usize]
}

impl CutBench {
    pub fn from_env() -> Option<CutBench> {
        let variants: Vec<String> = std::env::var("BARRO_BENCH_CUT").ok()?.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        (!variants.is_empty()).then_some(CutBench { variants, next: 0, phase: Phase::Warm(20), working: Vec::new(), sending: Vec::new(), sending_free: Vec::new() })
    }
}

/// An outline of that kind through the middle of the view: a blob about a third of the sphere across, a line down the middle, or a box.
fn outline_through_the_middle(kind: Outline, rect: Rect) -> Drawn {
    let c = Vec2::new(rect.center().x, rect.center().y);
    let r = rect.width().min(rect.height()) * 0.19;
    let points = match kind {
        Outline::Lasso => (0..24).map(|i| {
            let a = std::f32::consts::TAU * i as f32 / 24.0;
            c + Vec2::new(a.cos(), a.sin()) * r * (1.0 + 0.25 * (a * 3.0).sin())
        }).collect(),
        Outline::Line => vec![c + Vec2::new(0.0, -r * 2.0), c + Vec2::new(0.0, r * 2.0)],
        Outline::Box => vec![c - Vec2::splat(r), c + Vec2::splat(r)],
    };
    Drawn { outline: kind, points }
}

impl BarroApp {
    /// Called once a frame by the bench. True while the cuts are still going (the strokes wait).
    pub(super) fn cut_bench_step(&mut self, ctx: &Context, rect: Rect) -> bool {
        let Some(mut b) = self.cut_bench.take() else { return false };
        let dt = self.stats.work_ms;
        let free = (dt - self.stats.waited_ms).max(0.0);
        let timing = self.cut.last.take();
        match b.phase {
            Phase::Warm(0) => {
                if b.next >= b.variants.len() {
                    println!("cut: done, {} cuts", b.variants.len());
                    return false;
                }
                b.working.clear();
                b.sending.clear();
                b.sending_free.clear();
                self.cut.tool = CutTool::from_words(&b.variants[b.next]);
                let drawn = outline_through_the_middle(self.cut.tool.outline, rect);
                self.cut_drawn(ctx, rect, drawn, false);
                if self.cut.busy() {
                    b.phase = Phase::Working;
                } else {
                    println!("cut: {} wouldn't start", b.variants[b.next]);
                    return false;
                }
            }
            Phase::Warm(n) => b.phase = Phase::Warm(n - 1),
            Phase::Working => {
                if let Some(t) = timing {
                    b.sending.push(dt);
                    b.sending_free.push(free);
                    b.phase = Phase::Sending;
                    println!(
                        "cut {}: {} -> {} triangles ({} cut, {} caps of {} triangles): worker {:.0} ms ({:.0} ms from the release), swap on the window {:.2} ms, {} frames while it worked (median {:.1}, p95 {:.1}, worst {:.1} ms)",
                        b.variants[b.next], t.from, t.tris, t.cut, t.caps, t.cap_tris, t.worker_ms, t.wall_ms, t.swap_ms, b.working.len(), pct(&mut b.working.clone(), 0.5), pct(&mut b.working.clone(), 0.95), pct(&mut b.working.clone(), 1.0)
                    );
                } else if !self.cut.busy() || b.working.len() > 6000 {
                    // It ended without a result (an outline that took in nothing or all of it, or a worker that failed), or it never ends:
                    // say so and go on, so a bench never hangs holding the card.
                    println!("cut {}: no result ({})", b.variants[b.next], if self.cut.busy() { "gave up waiting" } else { "the cut was refused or failed" });
                    self.cut.cancel();
                    b.next += 1;
                    b.phase = Phase::Warm(10);
                } else {
                    b.working.push(dt);
                }
            }
            Phase::Sending => {
                b.sending.push(dt);
                b.sending_free.push(free);
                if !self.renderer.as_ref().is_some_and(|r| r.streaming()) {
                    let mut s = b.sending.clone();
                    let mut f = b.sending_free.clone();
                    println!("cut:   sent to the card over {} frames: median {:.1}, p95 {:.1}, worst {:.1} ms; without the wait for the card median {:.1}, p95 {:.1}, worst {:.1} ms", s.len(), pct(&mut s, 0.5), pct(&mut s, 0.95), pct(&mut s, 1.0), pct(&mut f, 0.5), pct(&mut f, 0.95), pct(&mut f, 1.0));
                    self.history.request(false);
                    b.phase = Phase::Undoing(10);
                }
            }
            Phase::Undoing(n) => {
                if n > 0 || self.history.busy() || self.swapping() {
                    b.phase = Phase::Undoing(n.saturating_sub(1));
                } else {
                    b.next += 1;
                    b.phase = Phase::Warm(10);
                }
            }
        }
        self.cut_bench = Some(b);
        ctx.request_repaint();
        true
    }
}
