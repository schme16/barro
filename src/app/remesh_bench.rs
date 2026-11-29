//! `BARRO_BENCH=<level> BARRO_BENCH_REMESH=<size>,<size>,...`: before its strokes, the bench remeshes the sphere
//! at each voxel size (undoing each, so every one starts from the same model) and says what each cost: the
//! worker's time, the triangles it made, what the window spent swapping the mesh in, and the window's own
//! thread time per frame while the worker ran and while the card was sent the new mesh.

use egui::Context;

use super::BarroApp;

pub struct RemeshBench {
    sizes: Vec<f32>,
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

impl RemeshBench {
    pub fn from_env() -> Option<RemeshBench> {
        let sizes: Vec<f32> = std::env::var("BARRO_BENCH_REMESH").ok()?.split(',').filter_map(|s| s.trim().parse().ok()).collect();
        (!sizes.is_empty()).then_some(RemeshBench { sizes, next: 0, phase: Phase::Warm(20), working: Vec::new(), sending: Vec::new() })
    }
}

impl BarroApp {
    /// Called once a frame by the bench. True while the remeshes are still going (the strokes wait).
    pub(super) fn remesh_bench_step(&mut self, ctx: &Context) -> bool {
        let Some(mut b) = self.remesh_bench.take() else { return false };
        let dt = self.stats.work_ms;
        let timing = self.remesh.last.take();
        match b.phase {
            Phase::Warm(0) => {
                if b.next >= b.sizes.len() {
                    println!("remesh: done, {} sizes", b.sizes.len());
                    return false;
                }
                b.working.clear();
                b.sending.clear();
                self.remesh.set_size(b.sizes[b.next]);
                self.painting_keep_for_bench();
                println!("remesh: the model is {}", if self.mesh.skin().is_some() { "painted" } else { "plain clay" });
                if self.remesh_start(ctx) {
                    b.phase = Phase::Working;
                } else {
                    println!("remesh: {} wouldn't start", b.sizes[b.next]);
                    return false;
                }
            }
            Phase::Warm(n) => b.phase = Phase::Warm(n - 1),
            Phase::Working => {
                if let Some(t) = timing {
                    b.sending.push(dt);
                    b.phase = Phase::Sending;
                    println!("remesh: afterwards it is {}", if self.mesh.skin().is_some() { "painted" } else { "plain clay" });
                    println!(
                        "remesh: voxel {} -> {} triangles: worker {:.0} ms ({:.0} ms from the click), swap on the window {:.2} ms, {} frames while it worked (median {:.1}, p95 {:.1}, worst {:.1} ms)",
                        t.size, t.tris, t.worker_ms, t.wall_ms, t.swap_ms, b.working.len(), pct(&mut b.working.clone(), 0.5), pct(&mut b.working.clone(), 0.95), pct(&mut b.working.clone(), 1.0)
                    );
                } else if let Some(why) = self.files.problem.take() {
                    println!("remesh: it stopped: {why}");
                    return false;
                } else {
                    b.working.push(dt);
                }
            }
            Phase::Sending => {
                b.sending.push(dt);
                if !self.renderer.as_ref().is_some_and(|r| r.streaming()) {
                    let mut s = b.sending.clone();
                    println!("remesh:   sent to the card over {} frames: median {:.1}, p95 {:.1}, worst {:.1} ms", s.len(), pct(&mut s, 0.5), pct(&mut s, 0.95), pct(&mut s, 1.0));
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
        self.remesh_bench = Some(b);
        ctx.request_repaint();
        true
    }
}
