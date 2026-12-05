//! `BARRO_BENCH=<level> BARRO_BENCH_POSE=<frames>`: before its strokes, the bench masks the lower part of the sphere (a soft
//! band across the middle; `BARRO_BENCH_POSE_ALL=1` leaves nothing masked, so every point moves), takes hold of the free clay as a
//! gizmo drag would, turns it a little more each frame for that many frames through the real frame (the card poses the clay itself),
//! lets go, and says what the press cost, what the worst, median and p95 frames cost while it turned (the window's own thread, and the
//! card's draw both waited for and by its own clock), and what the frames cost while the mesh took the pose a few pages at a time.

use std::time::Instant;

use egui::Context;
use glam::Vec3;

use super::BarroApp;
use crate::pose::{Op, Session};

pub struct PoseBench {
    frames: usize,
    all: bool,
    phase: Phase,
    times: Vec<f32>,
    waited: Vec<f32>,
    card: Vec<f32>,
    settle: Vec<f32>,
    steps: Vec<f32>,
    /// The window's frame without the card's wait (which only the bench's timing of the draw puts there).
    real: Vec<f32>,
    parts: Vec<(f32, f32, f32)>,
    uploads: f32,
}

enum Phase {
    Mask,
    Settle(u32),
    Turn(usize),
    /// The pose is let go and goes into the mesh; frames counted while it does.
    Release,
}

fn pct(v: &mut [f32], p: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    v[((v.len() - 1) as f32 * p).round() as usize]
}

impl PoseBench {
    pub fn from_env() -> Option<PoseBench> {
        let frames: usize = std::env::var("BARRO_BENCH_POSE").ok()?.parse().ok()?;
        (frames > 0).then(|| PoseBench { frames, all: std::env::var_os("BARRO_BENCH_POSE_ALL").is_some(), phase: Phase::Mask, times: Vec::new(), waited: Vec::new(), card: Vec::new(), settle: Vec::new(), steps: Vec::new(), real: Vec::new(), parts: Vec::new(), uploads: 0.0 })
    }
}

impl BarroApp {
    /// Called once a frame by the bench. True while the pose parts are still going (the strokes wait).
    pub(super) fn pose_bench_step(&mut self, ctx: &Context) -> bool {
        let Some(mut b) = self.pose_bench.take() else { return false };
        match b.phase {
            Phase::Mask => {
                if !b.all {
                    let n = self.mesh.pos.len();
                    self.mesh.mask.ensure(n);
                    for v in 0..n {
                        let y = self.mesh.pos[v].y;
                        self.mesh.mask.set(v, (0.5 - y * 2.5).clamp(0.0, 1.0));
                        self.dirty.note_mask(v as u32);
                    }
                }
                b.phase = Phase::Settle(20);
            }
            Phase::Settle(0) => {
                println!("pose: before it, the card draws the model in {:.2} ms (its own clock), {:.2} waited", self.stats.draw_gpu_ms.unwrap_or(0.0), self.stats.draw_ms);
                let t = Instant::now();
                let session = Session::begin(&self.mesh);
                let ms = t.elapsed().as_secs_f32() * 1000.0;
                match session {
                    Some(s) => {
                        println!("pose: pressed on a model of {} points: taking hold cost {:.2} ms on the window", self.mesh.pos.len(), ms);
                        self.gizmo.hold(s);
                        b.phase = Phase::Turn(0);
                    }
                    None => {
                        println!("pose: nothing free");
                        return false;
                    }
                }
            }
            Phase::Settle(n) => b.phase = Phase::Settle(n - 1),
            Phase::Turn(k) => {
                if k == 0 {
                    println!("pose: the frame the pose was pressed in cost the window {:.2} ms, with {:.1} MB sent to the card", self.stats.work_ms, self.stats.upload_bytes as f32 / 1e6);
                }
                if k > 1 {
                    // What the last frame cost the window's own thread, and the card.
                    b.times.push(self.stats.work_ms);
                    b.waited.push(self.stats.draw_ms);
                    b.card.push(self.stats.draw_gpu_ms.unwrap_or(0.0));
                    b.uploads = b.uploads.max(self.stats.upload_bytes as f32 / 1e6);
                }
                if k >= b.frames {
                    let (mut t, mut w, mut c) = (b.times.clone(), b.waited.clone(), b.card.clone());
                    println!(
                        "pose: turned {} frames: window ms median {:.2}, p95 {:.2}, worst {:.2}; card ms (its own clock) median {:.2}, worst {:.2}; waited draw ms median {:.2}; most sent to the card in a frame {:.1} MB",
                        b.frames,
                        pct(&mut t, 0.5),
                        pct(&mut t, 0.95),
                        pct(&mut t, 1.0),
                        pct(&mut c, 0.5),
                        pct(&mut c, 1.0),
                        pct(&mut w, 0.5),
                        b.uploads
                    );
                    if let Some(s) = self.gizmo.session_mut() {
                        s.release(&self.mesh);
                    }
                    b.phase = Phase::Release;
                    self.pose_bench = Some(b);
                    ctx.request_repaint();
                    return true;
                }
                let angle = 1.2 * (k + 1) as f32 / b.frames as f32;
                let op = Op { angle, axis: Vec3::Z, ..Op::none(Vec3::ZERO) };
                self.stats.upload_bytes = 0;
                if let Some(s) = self.gizmo.session_mut() {
                    s.set(op);
                }
                b.phase = Phase::Turn(k + 1);
            }
            Phase::Release => {
                b.settle.push(self.stats.work_ms);
                b.steps.push(self.pose_pace.last_ms.unwrap_or(0.0));
                b.real.push((self.stats.work_ms - self.stats.draw_ms).max(0.0));
                b.parts.push((self.stats.finish_ms, self.stats.draw_ms, self.stats.upload_bytes as f32 / 1048576.0));
                if !self.gizmo.posing() {
                    let mut t = b.settle.clone();
                    println!("pose: put into the mesh over {} frames: window ms median {:.2}, p95 {:.2}, worst {:.2}", t.len(), pct(&mut t, 0.5), pct(&mut t, 0.95), pct(&mut t, 1.0));
                    let mut r = b.real.clone();
                    println!("pose: the same without the card's wait: median {:.2}, p95 {:.2}, worst {:.2}", pct(&mut r, 0.5), pct(&mut r, 0.95), pct(&mut r, 1.0));
                    if std::env::var_os("BARRO_BENCH_POSE_FRAMES").is_some() {
                        println!("pose: release frames {:?}", b.settle.iter().map(|v| (v * 10.0).round() / 10.0).collect::<Vec<_>>());
                        println!("pose: release parts (finish ms, draw ms, MB sent) {:?}", b.parts.iter().map(|v| ((v.0 * 10.0).round() / 10.0, (v.1 * 10.0).round() / 10.0, (v.2 * 10.0).round() / 10.0)).collect::<Vec<_>>());
                        println!("pose: release steps  {:?}", b.steps.iter().map(|v| (v * 10.0).round() / 10.0).collect::<Vec<_>>());
                    }
                    println!("pose: done");
                    return false;
                }
            }
        }
        self.pose_bench = Some(b);
        ctx.request_repaint();
        true
    }
}
