//! `BARRO_BENCH=<level> BARRO_BENCH_OPEN=<file>,<file>... BARRO_BENCH_NEW=<level>,...`: before its strokes, the bench
//! opens each file and makes each new sphere, and says what the window's thread spent on the frames while a file was read,
//! on the one that swapped the model in, and on the ones that sent it to the card (a slice a frame). `BARRO_NO_STREAM=1`
//! sends all of it in the swap frame, as opening used to, to compare.

use std::path::PathBuf;
use std::time::Instant;

use egui::Context;

use super::BarroApp;

enum Step {
    Open(PathBuf),
    New(u32),
}

pub struct OpenBench {
    plan: Vec<Step>,
    next: usize,
    phase: Phase,
    /// Frame times while the file was read, and from the frame that swapped the model in until the card had all of it.
    working: Vec<f32>,
    sending: Vec<f32>,
    started: Instant,
}

enum Phase {
    Warm(u32),
    Working,
    Sending,
}

fn pct(v: &mut [f32], p: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    v[((v.len() - 1) as f32 * p).round() as usize]
}

impl OpenBench {
    pub fn from_env() -> Option<OpenBench> {
        let mut plan: Vec<Step> = Vec::new();
        if let Ok(v) = std::env::var("BARRO_BENCH_OPEN") {
            plan.extend(v.split(',').filter(|p| !p.is_empty()).map(|p| Step::Open(PathBuf::from(p))));
        }
        if let Ok(v) = std::env::var("BARRO_BENCH_NEW") {
            plan.extend(v.split(',').filter_map(|l| l.trim().parse().ok()).map(Step::New));
        }
        (!plan.is_empty()).then(|| OpenBench { plan, next: 0, phase: Phase::Warm(20), working: Vec::new(), sending: Vec::new(), started: Instant::now() })
    }
}

impl BarroApp {
    /// Called once a frame by the bench. True while the opens are still going (the strokes wait).
    pub(super) fn open_bench_step(&mut self, ctx: &Context) -> bool {
        let Some(mut b) = self.open_bench.take() else { return false };
        // What the window's thread spent on this frame: under the hidden display frames never come faster than about 32 ms.
        let dt = self.stats.work_ms;
        match b.phase {
            Phase::Warm(0) => {
                if b.next >= b.plan.len() {
                    println!("open: done, {} steps", b.plan.len());
                    return false;
                }
                b.working.clear();
                b.sending.clear();
                b.started = Instant::now();
                match &b.plan[b.next] {
                    Step::Open(path) => self.start_open(ctx, path.clone(), false),
                    Step::New(level) => self.new_sphere(*level, true),
                }
                b.phase = Phase::Working;
            }
            Phase::Warm(n) => b.phase = Phase::Warm(n - 1),
            Phase::Working => {
                // An open is working while its job is; a new sphere is in the very next frame.
                let swapped = match &b.plan[b.next] {
                    Step::Open(_) => !self.files.working(),
                    Step::New(_) => true,
                };
                if swapped {
                    let name = match &b.plan[b.next] {
                        Step::Open(p) => format!("opened {}", p.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned())),
                        Step::New(l) => format!("new sphere, level {l}"),
                    };
                    println!("open: {name} -> {} triangles: {:.0} ms from the start, swap frame {dt:.1} ms, {} frames while it was read (median {:.1}, worst {:.1} ms)", self.mesh.tris.len(), b.started.elapsed().as_secs_f32() * 1000.0, b.working.len(), pct(&mut b.working.clone(), 0.5), pct(&mut b.working.clone(), 1.0));
                    b.sending.push(dt);
                    b.phase = Phase::Sending;
                } else {
                    b.working.push(dt);
                }
            }
            Phase::Sending => {
                if self.renderer.as_ref().is_some_and(|r| r.streaming()) {
                    b.sending.push(dt);
                } else {
                    let mut s = b.sending.clone();
                    println!("open:   frames from the swap until the card had it all: {} in {:.0} ms: median {:.1}, p95 {:.1}, worst {:.1} ms", s.len(), b.started.elapsed().as_secs_f32() * 1000.0, pct(&mut s, 0.5), pct(&mut s, 0.95), pct(&mut s, 1.0));
                    b.next += 1;
                    b.phase = Phase::Warm(10);
                }
            }
        }
        self.open_bench = Some(b);
        ctx.request_repaint();
        true
    }
}
