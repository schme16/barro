//! `BARRO_BENCH=<level> BARRO_BENCH_LAYERS=<frames>`: before its strokes, the bench makes three sculpt layers on the model (the first
//! reaching every point, the second the upper half, the third a cap), lets the points follow, then drags the first layer's strength up
//! from 0 to 200 per cent over that many frames through the real frame, lets go, and says what the frames cost the window (and what was sent
//! to the card), how many frames the points took to follow once it was let go, and what a layer weighs. The strokes that follow land on the
//! top layer, so their brush ms are the brush with three layers in the model.

use egui::Context;
use glam::Vec3;

use super::BarroApp;
use crate::layerpanel::{Action, Phase as Drag};
use crate::sculptlayers as sl;

pub struct LayersBench {
    frames: usize,
    phase: Phase,
    times: Vec<f32>,
    uploads: f32,
    after: Vec<f32>,
    ready: Vec<f32>,
    prep: usize,
    /// With `BARRO_BENCH_LAYERS_LEVELS`: the steps to take instead of the drag, and where it is in them.
    steps: Vec<Step>,
    at: usize,
    waited: u32,
    first: Option<f64>,
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Level(crate::app::levels::Op),
    Remesh,
    Decimate,
    Undo,
}

enum Phase {
    /// `BARRO_BENCH_LAYERS_LEVELS`: the level, remesh and decimate steps with layers on, and undoing them.
    Steps,
    Make,
    Follow(usize),
    Pause(u32),
    Drag(usize),
    Release,
}

fn pct(v: &mut [f32], p: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    v[((v.len() - 1) as f32 * p).round() as usize]
}

impl LayersBench {
    pub fn from_env() -> Option<LayersBench> {
        let frames: usize = std::env::var("BARRO_BENCH_LAYERS").ok()?.parse().ok()?;
        let steps = if std::env::var_os("BARRO_BENCH_LAYERS_LEVELS").is_some() {
            use crate::app::levels::Op;
            vec![Step::Level(Op::Subdivide), Step::Level(Op::Lower), Step::Level(Op::Raise), Step::Remesh, Step::Undo, Step::Undo, Step::Undo, Step::Undo, Step::Decimate, Step::Undo]
        } else {
            Vec::new()
        };
        (frames > 0).then(|| LayersBench { frames, phase: Phase::Make, times: Vec::new(), uploads: 0.0, after: Vec::new(), ready: Vec::new(), prep: 0, steps, at: 0, waited: 0, first: None })
    }
}

impl BarroApp {
    /// How many layers the model has, how far the points are from base plus layers, and what the first layer's offsets add up to.
    fn layers_check(&self) -> (usize, f32, f64) {
        let Some(s) = sl::stack(&self.mesh) else { return (0, 0.0, 0.0) };
        let effs = s.effs();
        let worst = (0..self.mesh.pos.len()).step_by(7).map(|v| (sl::shown(&self.mesh, &effs, v) - self.mesh.pos[v]).length()).fold(0.0f32, f32::max);
        let sum: f64 = self.mesh.layers.channel(1).values.iter().map(|&x| x as f64).sum();
        (s.list.len(), worst, sum)
    }

    /// Called once a frame by the bench. True while the layers' parts are still going (the strokes wait).
    pub(super) fn layers_bench_step(&mut self, ctx: &Context) -> bool {
        let Some(mut b) = self.layers_bench.take() else { return false };
        match b.phase {
            Phase::Make => {
                let n = self.mesh.pos.len();
                let t = std::time::Instant::now();
                for k in 0..3 {
                    sl::add_layer(&mut self.mesh);
                    let base: Vec<Vec3> = if k == 0 { self.mesh.pos.clone() } else { Vec::new() };
                    let _ = base;
                    let pos = self.mesh.pos.clone();
                    let c = &mut self.mesh.layers.channel_mut(k + 1).values;
                    for v in 0..n {
                        let p = pos[v];
                        let inside = match k {
                            0 => true,
                            1 => p.y > 0.0,
                            _ => p.distance(Vec3::Z) < 0.5,
                        };
                        if inside {
                            let bump = 0.5 + 0.5 * (24.0 * (p.x + 2.0 * p.y + 3.0 * p.z + k as f32)).sin();
                            c[v * 3 + 2] = 0.012 * bump;
                        }
                    }
                    self.mesh.layers.renew(k + 1);
                }
                println!("layers: three layers made on {} points in {:.0} ms; a layer weighs {:.1} MB, the base {:.1} MB", n, t.elapsed().as_secs_f32() * 1000.0, n as f32 * 12.0 / 1e6, n as f32 * 12.0 / 1e6);
                let pages = sl::reach_all(&self.mesh);
                self.layers_follow(pages);
                b.phase = Phase::Follow(0);
            }
            Phase::Follow(k) => {
                if !self.layers.busy() {
                    println!("layers: the points followed in {k} frames");
                    b.phase = Phase::Pause(30);
                } else {
                    b.phase = Phase::Follow(k + 1);
                }
            }
            Phase::Pause(0) => {
                println!("layers: before the drag the card draws the model in {:.2} ms (its own clock), {:.2} waited", self.stats.draw_gpu_ms.unwrap_or(0.0), self.stats.draw_ms);
                b.phase = if b.steps.is_empty() { Phase::Drag(0) } else { Phase::Steps };
            }
            Phase::Steps => {
                // A step is over when nothing is working and nothing is being sent to the card.
                let idle = !self.swapping() && !self.history.busy() && !self.layers.busy();
                if b.waited > 0 && !idle {
                    b.waited += 1;
                } else if b.waited > 0 {
                    if b.waited > 3 {
                        let what = b.steps[b.at - 1];
                        let (n, worst, sum) = self.layers_check();
                        let fingerprint = b.first.get_or_insert(sum);
                        println!("layers: after {what:?}: {n} layers on {} points, the points are within {worst:.2e} of base plus layers, the first layer's offsets sum to {sum:.4} (at the start {:.4})", self.mesh.pos.len(), *fingerprint);
                        b.waited = 0;
                    } else {
                        b.waited += 1;
                    }
                } else if b.at >= b.steps.len() {
                    println!("layers: the steps are done");
                    return false;
                } else {
                    if b.first.is_none() {
                        let (n, worst, sum) = self.layers_check();
                        println!("layers: at the start {n} layers on {} points, within {worst:.2e}, the first layer's offsets sum to {sum:.4}", self.mesh.pos.len());
                        b.first = Some(sum);
                    }
                    let step = b.steps[b.at];
                    b.at += 1;
                    let started = match step {
                        Step::Level(op) => self.levels_start(ctx, op),
                        Step::Remesh => self.remesh_start(ctx),
                        Step::Decimate => self.decimate_start(ctx),
                        Step::Undo => {
                            self.history.request(false);
                            true
                        }
                    };
                    if !started {
                        println!("layers: {step:?} wouldn't start");
                    }
                    b.waited = 1;
                }
            }
            Phase::Pause(n) => b.phase = Phase::Pause(n - 1),
            Phase::Drag(k) => {
                if k > 1 {
                    b.times.push(self.stats.work_ms);
                    if self.layers.card(&self.mesh).is_some() {
                        b.ready.push(self.stats.work_ms);
                    } else {
                        b.prep += 1;
                    }
                    b.uploads = b.uploads.max(self.stats.upload_bytes as f32 / 1e6);
                }
                if k >= b.frames {
                    let mut t = b.times.clone();
                    let mut f = std::mem::take(&mut self.layers.frame_ms);
                    println!("layers: of that, working the points out took median {:.2}, worst {:.2} ms a frame", pct(&mut f, 0.5), pct(&mut f, 1.0));
                    let mut r = b.ready.clone();
                    println!("layers: the card had the offsets after {} frames; in the {} frames after, the window's frame was median {:.2}, p95 {:.2}, worst {:.2} ms, the card's draw (waited) {:.2}, the card's own clock {:.2} ms", b.prep, r.len(), pct(&mut r, 0.5), pct(&mut r, 0.95), pct(&mut r, 1.0), self.stats.draw_ms, self.stats.draw_gpu_ms.unwrap_or(0.0));
                    println!("layers: dragged a strength over {} frames: window ms median {:.2}, p95 {:.2}, worst {:.2}; most sent to the card in a frame {:.1} MB", b.frames, pct(&mut t, 0.5), pct(&mut t, 0.95), pct(&mut t, 1.0), b.uploads);
                    self.layers_action(Action::Strength(0, 1.0, Drag::End));
                    b.phase = Phase::Release;
                    self.layers_bench = Some(b);
                    ctx.request_repaint();
                    return true;
                }
                let s = 2.0 * (k + 1) as f32 / b.frames as f32;
                self.layers_action(Action::Strength(0, s, if k == 0 { Drag::Start } else { Drag::Move }));
                self.stats.upload_bytes = 0;
                b.phase = Phase::Drag(k + 1);
            }
            Phase::Release => {
                b.after.push(self.stats.work_ms);
                if !self.layers.busy() {
                    let mut t = b.after.clone();
                    println!("layers: the points followed over {} frames after the drag: window ms median {:.2}, p95 {:.2}, worst {:.2}", t.len(), pct(&mut t, 0.5), pct(&mut t, 0.95), pct(&mut t, 1.0));
                    println!("layers: done");
                    return false;
                }
            }
        }
        self.layers_bench = Some(b);
        ctx.request_repaint();
        true
    }
}
