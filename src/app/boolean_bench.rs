//! `BARRO_BENCH=<level> BARRO_BENCH_BOOL="subtract;blend:subtract:0.03;blend:subtract:0.1"`: before its strokes, the bench makes a copy of
//! the sphere and moves it a little (so the two overlap), then does each boolean on the two (`exact` words are `join`, `subtract` or
//! `intersect`; `blend:<word>:<radius>` is a blend whose radius is that fraction of the first's width), undoing each so every one starts
//! from the same two, and says what each cost: the worker's time, the triangles it made, what the window spent swapping the mesh in, and
//! the window's own thread time per frame while the worker ran and while the card was sent the new mesh.

use egui::Context;
use glam::Vec3;

use super::BarroApp;
use crate::boolean::Op;
use crate::history::MeshData;
use crate::io::snapshot::PageCache;

pub struct BooleanBench {
    variants: Vec<String>,
    next: usize,
    phase: Phase,
    made: bool,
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

fn op_of(word: &str) -> Op {
    match word {
        "subtract" => Op::Subtract,
        "intersect" => Op::Intersect,
        _ => Op::Join,
    }
}

impl BooleanBench {
    pub fn from_env() -> Option<BooleanBench> {
        let variants: Vec<String> = std::env::var("BARRO_BENCH_BOOL").ok()?.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        (!variants.is_empty()).then_some(BooleanBench { variants, next: 0, phase: Phase::Warm(20), made: false, working: Vec::new(), sending: Vec::new() })
    }
}

impl BarroApp {
    /// A copy of the object in hand, scaled about its middle and moved (in its own radii), as the second object.
    fn make_second(&mut self, scale: f32, by: Vec3, shape: Option<crate::primitives::Kind>) {
        let (r, c) = (self.mesh.bounds().radius(), self.mesh.bounds().centre());
        let mut mesh = match shape {
            Some(kind) => {
                let mut s = crate::primitives::Settings::starting(kind);
                (s.detail, s.level) = (std::env::var("BARRO_BOOL_DETAIL").ok().and_then(|d| d.parse().ok()).unwrap_or(48), 6);
                s.build()
            }
            None => MeshData::of(&self.mesh).into_mesh(),
        };
        let from = if shape.is_some() { Vec3::ZERO } else { c };
        let moved: Vec<Vec3> = mesh.pos.iter().map(|p| c + (*p - from) * scale + by * r).collect();
        mesh.set_positions(moved);
        let pos_cache = PageCache::build(&mesh.pos);
        let slot = self.new_slot(mesh, pos_cache);
        self.objs.push_parked("Second".to_string(), slot);
    }

    /// Called once a frame by the bench. True while the booleans are still going (the strokes wait).
    pub(super) fn boolean_bench_step(&mut self, ctx: &Context) -> bool {
        let Some(mut b) = self.boolean_bench.take() else { return false };
        let dt = self.stats.work_ms;
        let timing = self.boolean.last.take();
        match b.phase {
            Phase::Warm(0) => {
                if b.next >= b.variants.len() {
                    println!("boolean: done, {} of them", b.variants.len());
                    return false;
                }
                if !b.made {
                    self.make_second(1.0, Vec3::new(1.0, 0.15, 0.1), None);
                    b.made = true;
                }
                b.working.clear();
                b.sending.clear();
                let words: Vec<&str> = b.variants[b.next].split(':').collect();
                let width = self.mesh.bounds().radius() * 2.0;
                let (smooth, op, radius) = if words[0] == "blend" { (true, op_of(words.get(1).copied().unwrap_or("join")), words.get(2).and_then(|w| w.parse::<f32>().ok()).unwrap_or(0.05) * width) } else { (false, op_of(words[0]), 0.0) };
                let second = self.objs.list.iter().find(|o| o.name == "Second").map(|o| o.id);
                if let Some(id) = second {
                    self.boolean.pick(id);
                }
                self.boolean.set(op, smooth, radius, 0.0, false);
                self.boolean_ask(ctx);
                if self.boolean.busy() {
                    b.phase = Phase::Working;
                } else {
                    println!("boolean: {} wouldn't start", b.variants[b.next]);
                    return false;
                }
            }
            Phase::Warm(n) => b.phase = Phase::Warm(n - 1),
            Phase::Working => {
                if let Some(t) = timing {
                    b.sending.push(dt);
                    b.phase = Phase::Sending;
                    println!(
                        "boolean {} (voxel {:.4}, blend {:.1} voxels): {} -> {} triangles ({} crossing pairs, {} triangles split, {} on the seam, {} tries): worker {:.0} ms ({:.0} ms from the click), swap on the window {:.2} ms, {} frames while it worked (median {:.1}, p95 {:.1}, worst {:.1} ms)",
                        b.variants[b.next], self.boolean.size, self.boolean.radius / self.boolean.size, t.from, t.tris, t.pairs, t.split, t.seam_tris, t.tries, t.worker_ms, t.wall_ms, t.swap_ms, b.working.len(), pct(&mut b.working.clone(), 0.5), pct(&mut b.working.clone(), 0.95), pct(&mut b.working.clone(), 1.0)
                    );
                } else if !self.boolean.busy() || b.working.len() > 9000 {
                    println!("boolean {}: no result ({})", b.variants[b.next], if self.boolean.busy() { "gave up waiting" } else { "it was refused or failed" });
                    self.boolean.cancel();
                    b.next += 1;
                    b.phase = Phase::Warm(10);
                } else {
                    b.working.push(dt);
                }
            }
            Phase::Sending => {
                b.sending.push(dt);
                if !self.renderer.as_ref().is_some_and(|r| r.streaming()) {
                    let mut s = b.sending.clone();
                    println!("boolean:   sent to the card over {} frames: median {:.1}, p95 {:.1}, worst {:.1} ms", s.len(), pct(&mut s, 0.5), pct(&mut s, 0.95), pct(&mut s, 1.0));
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
        self.boolean_bench = Some(b);
        ctx.request_repaint();
        true
    }
}

/// `BARRO_BOOL=join`, `subtract`, `intersect` or `blend:subtract:0.05` (the radius a fraction of the width), with `BARRO_BOOL_SECOND=0.8,0.9,0.1,0`
/// (the second's scale, then where it sits in radii) and `BARRO_BOOL_SHAPE=cylinder` (a shape for the second, as in the Objects panel's **Add**; the first can be one too with `BARRO_SHAPE`): a few frames after the window opens it makes a second object and does that boolean,
/// so a capture can shoot the result (`scripts/captures/boolean.sh`).
pub struct Demo {
    words: String,
    second: (f32, Vec3),
    shape: Option<crate::primitives::Kind>,
    frames: u32,
    asked: bool,
}

impl Demo {
    pub fn from_env() -> Option<Demo> {
        let words = std::env::var("BARRO_BOOL").ok()?;
        let n: Vec<f32> = std::env::var("BARRO_BOOL_SECOND").unwrap_or_default().split(',').filter_map(|w| w.trim().parse().ok()).collect();
        let second = (n.first().copied().unwrap_or(0.8), Vec3::new(n.get(1).copied().unwrap_or(0.9), n.get(2).copied().unwrap_or(0.1), n.get(3).copied().unwrap_or(0.0)));
        let shape = std::env::var("BARRO_BOOL_SHAPE").ok().and_then(|n| crate::primitives::Kind::ALL.into_iter().find(|k| k.name().replace(' ', "").eq_ignore_ascii_case(n.trim())));
        Some(Demo { words, second, shape, frames: 0, asked: false })
    }
}

impl BarroApp {
    pub(super) fn boolean_demo(&mut self, ctx: &Context) {
        let Some(mut d) = self.boolean.demo.take() else { return };
        d.frames += 1;
        ctx.request_repaint();
        if d.frames < 30 || self.swapping() {
            self.boolean.demo = Some(d);
            return;
        }
        if !d.asked {
            if self.objs.len() == 1 {
                self.make_second(d.second.0, d.second.1, d.shape);
            }
            let mut words: Vec<&str> = d.words.split(':').collect();
            // `panel:blend:subtract:0.05` sets it all up and opens the panel, but doesn't do it.
            let panel = words[0] == "panel";
            if panel {
                words.remove(0);
            }
            let width = self.mesh.bounds().radius() * 2.0;
            let (smooth, op, radius) = if words[0] == "blend" { (true, op_of(words.get(1).copied().unwrap_or("join")), words.get(2).and_then(|w| w.parse::<f32>().ok()).unwrap_or(0.05) * width) } else { (false, op_of(words[0]), 0.0) };
            let id = self.objs.list.iter().find(|o| o.name == "Second").map(|o| o.id);
            if let Some(id) = id {
                self.boolean.pick(id);
            }
            self.boolean.set(op, smooth, radius, 0.0, false);
            if panel {
                self.boolean.open = true;
                return;
            }
            self.boolean_ask(ctx);
            d.asked = true;
            self.boolean.demo = Some(d);
        } else if self.boolean.busy() {
            self.boolean.demo = Some(d);
        }
    }
}
