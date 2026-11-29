//! `BARRO_BENCH=<level> BARRO_BENCH_POSE=<frames>`: before its strokes, the bench masks the lower part of the sphere (a soft
//! band across the middle; `BARRO_BENCH_POSE_ALL=1` leaves nothing masked, so every point moves), takes hold of the free clay as a
//! gizmo drag would, turns it a little more each frame for that many frames through the real frame (normals, bounds, the card), and
//! says what the press cost and what the worst, median and p95 frames cost while it turned.

use std::time::Instant;

use egui::Context;
use glam::Vec3;

use super::BarroApp;
use crate::pose::{Op, Session};

pub struct PoseBench {
    frames: usize,
    all: bool,
    phase: Phase,
    session: Option<Session>,
    times: Vec<f32>,
    apply: Vec<f32>,
}

enum Phase {
    Mask,
    Settle(u32),
    Turn(usize),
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
        (frames > 0).then(|| PoseBench { frames, all: std::env::var_os("BARRO_BENCH_POSE_ALL").is_some(), phase: Phase::Mask, session: None, times: Vec::new(), apply: Vec::new() })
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
                let t = Instant::now();
                let session = Session::begin(&self.mesh);
                let ms = t.elapsed().as_secs_f32() * 1000.0;
                match session {
                    Some(s) => {
                        println!("pose: pressed on {} points of {}: taking hold cost {:.1} ms on the window", s.len(), self.mesh.pos.len(), ms);
                        b.session = Some(s);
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
                if k > 0 {
                    // What the last frame cost the window's own thread, apply and all.
                    b.times.push(self.stats.work_ms);
                }
                if k >= b.frames {
                    let session = b.session.take().unwrap();
                    let (mut t, mut a) = (b.times.clone(), b.apply.clone());
                    println!(
                        "pose: turned {} frames: frame median {:.1}, p95 {:.1}, worst {:.1} ms; the apply alone (points, normals, bounds) median {:.1}, worst {:.1} ms; upload last frame {:.1} MB",
                        b.frames,
                        pct(&mut t, 0.5),
                        pct(&mut t, 0.95),
                        pct(&mut t, 1.0),
                        pct(&mut a, 0.5),
                        pct(&mut a, 1.0),
                        self.stats.upload_bytes as f32 / 1e6
                    );
                    let started = Instant::now();
                    let step = session.into_step();
                    self.keep_step(step);
                    self.history.label("Pose");
                    println!("pose: the undo step was handed over in {:.1} ms", started.elapsed().as_secs_f32() * 1000.0);
                    println!("pose: done");
                    return false;
                }
                let angle = 1.2 * (k + 1) as f32 / b.frames as f32;
                let op = Op { angle, axis: Vec3::Z, ..Op::none(Vec3::ZERO) };
                let started = Instant::now();
                let session = b.session.as_mut().unwrap();
                session.apply(&mut self.mesh, &op, &mut self.dirty);
                b.apply.push(started.elapsed().as_secs_f32() * 1000.0);
                b.phase = Phase::Turn(k + 1);
            }
        }
        self.pose_bench = Some(b);
        ctx.request_repaint();
        true
    }
}
