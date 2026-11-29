//! `BARRO_BENCH=<level> BARRO_BENCH_DECIMATE=<per cent>,<per cent>,...`: before its strokes, the bench decimates the sphere
//! to each share (in per cent of its triangles), undoing each so every one starts from the same model, and says what each cost: the
//! worker's time, the triangles it made, what the window spent swapping the mesh in, and the window's own
//! thread time per frame while the worker ran and while the card was sent the new mesh. With `BARRO_BENCH_KEEP=1` the last one is left on and the Blender reply is written then.

use egui::Context;

use super::BarroApp;

pub struct DecimateBench {
    shares: Vec<f32>,
    next: usize,
    phase: Phase,
    working: Vec<f32>,
    sending: Vec<f32>,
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

impl DecimateBench {
    pub fn from_env() -> Option<DecimateBench> {
        let shares: Vec<f32> = std::env::var("BARRO_BENCH_DECIMATE").ok()?.split(',').filter_map(|s| s.trim().parse().ok()).collect();
        (!shares.is_empty()).then_some(DecimateBench { shares, next: 0, phase: Phase::Warm(20), working: Vec::new(), sending: Vec::new() })
    }
}

impl BarroApp {
    /// Called once a frame by the bench. True while the decimates are still going (the strokes wait).
    pub(super) fn decimate_bench_step(&mut self, ctx: &Context) -> bool {
        let Some(mut b) = self.decimate_bench.take() else { return false };
        let dt = self.stats.work_ms;
        let timing = self.decimate.last.take();
        match b.phase {
            Phase::Warm(0) => {
                if b.next >= b.shares.len() {
                    println!("decimate: done, {} shares", b.shares.len());
                    return false;
                }
                b.working.clear();
                b.sending.clear();
                self.decimate.percent = b.shares[b.next];
                if self.decimate_start(ctx) {
                    b.phase = Phase::Working;
                } else {
                    println!("decimate: {}% wouldn't start", b.shares[b.next]);
                    return false;
                }
            }
            Phase::Warm(n) => b.phase = Phase::Warm(n - 1),
            Phase::Working => {
                if let Some(t) = timing {
                    b.sending.push(dt);
                    b.phase = Phase::Sending;
                    println!(
                        "decimate: {} -> {} triangles: worker {:.0} ms ({:.0} ms from the click), swap on the window {:.2} ms, {} frames while it worked (median {:.1}, p95 {:.1}, worst {:.1} ms)",
                        t.from, t.tris, t.worker_ms, t.wall_ms, t.swap_ms, b.working.len(), pct(&mut b.working.clone(), 0.5), pct(&mut b.working.clone(), 0.95), pct(&mut b.working.clone(), 1.0)
                    );
                } else {
                    b.working.push(dt);
                }
            }
            Phase::Sending => {
                b.sending.push(dt);
                if !self.renderer.as_ref().is_some_and(|r| r.streaming()) {
                    let mut s = b.sending.clone();
                    println!("decimate:   sent to the card over {} frames: median {:.1}, p95 {:.1}, worst {:.1} ms", s.len(), pct(&mut s, 0.5), pct(&mut s, 0.95), pct(&mut s, 1.0));
                    // BARRO_BENCH_KEEP=1 leaves the last one on and writes the reply to Blender then (before the strokes move anything), for the Blender round
                    // trip's check of what a thinned model sends back.
                    if std::env::var_os("BARRO_BENCH_KEEP").is_some() && b.next + 1 >= b.shares.len() {
                        self.blender_bench_finish();
                        b.next += 1;
                        b.phase = Phase::Warm(0);
                    } else {
                        self.history.request(false);
                        b.phase = Phase::Undoing(10);
                    }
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
        self.decimate_bench = Some(b);
        ctx.request_repaint();
        true
    }
}
