//! `BARRO_BENCH=<level> BARRO_BENCH_CURVE=tube200,lathe64`: before its strokes, the bench draws a tube of that many points (a spiral round the
//! sphere, each with its own radius) and a lathe of that many segments (a vase), and says what each cost: the first preview (the build on
//! the worker and the time to the card), then a point dragged round for 240 frames, each preview following it (each build's worker time, and
//! the window's own thread time per frame), then **Make it clay** (the time to the new object and the window's frames while it went in). It
//! closes the window when it's done.

use std::time::Instant;

use egui::Context;
use glam::Vec3;

use super::BarroApp;
use super::curve::Plane;
use crate::brush::Tool;
use crate::curve::CurvePt;

#[derive(Clone, Copy, PartialEq)]
enum Job {
    Tube(usize),
    Lathe(u32),
}

pub struct CurveBench {
    jobs: Vec<Job>,
    at: usize,
    phase: Phase,
    started: Instant,
    frames: Vec<f32>,
    builds: Vec<f32>,
    seen: u32,
    objects: usize,
}

enum Phase {
    Warm(u32),
    First,
    Drag(u32),
    Settle,
    Make,
}

/// Frames the drag takes: the point moves a little each one.
const DRAG_FRAMES: u32 = 240;

fn pct(v: &[f32], p: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let mut v = v.to_vec();
    v.sort_by(f32::total_cmp);
    v[((v.len() - 1) as f32 * p).round() as usize]
}

impl CurveBench {
    pub fn from_env() -> Option<CurveBench> {
        let jobs: Vec<Job> = std::env::var("BARRO_BENCH_CURVE")
            .ok()?
            .split(',')
            .filter_map(|s| {
                let s = s.trim();
                s.strip_prefix("tube").and_then(|n| n.parse().ok()).map(Job::Tube).or_else(|| s.strip_prefix("lathe").and_then(|n| n.parse().ok()).map(Job::Lathe))
            })
            .collect();
        (!jobs.is_empty()).then_some(CurveBench { jobs, at: 0, phase: Phase::Warm(20), started: Instant::now(), frames: Vec::new(), builds: Vec::new(), seen: 0, objects: 0 })
    }

    fn say_frames(&self, what: &str) {
        println!("curve: {what}: {} frames, window ms median {:.1}, p95 {:.1}, worst {:.1}", self.frames.len(), pct(&self.frames, 0.5), pct(&self.frames, 0.95), pct(&self.frames, 1.0));
    }
}

/// A spiral of `n` points round a sphere of radius `r`, from the top to the bottom, each with a radius of its own.
fn spiral(n: usize, r: f32, thick: f32) -> Vec<CurvePt> {
    (0..n)
        .map(|i| {
            let t = i as f32 / (n - 1) as f32;
            let (a, h) = (t * std::f32::consts::TAU * 3.0, 1.0 - 2.0 * t);
            let ring = (1.0 - h * h).max(0.0).sqrt();
            CurvePt::at(Vec3::new(a.cos() * ring, h, a.sin() * ring) * r, thick * (1.0 + 0.6 * (t * 17.0).sin()))
        })
        .collect()
}

impl BarroApp {
    /// Called once a frame by the bench. True while it's going (the strokes wait).
    pub(super) fn curve_bench_step(&mut self, ctx: &Context) -> bool {
        let Some(mut b) = self.curve_bench.take() else { return false };
        let dt = self.stats.work_ms;
        let job = b.jobs[b.at];
        match b.phase {
            Phase::Warm(0) => {
                match job {
                    Job::Tube(n) => {
                        self.tool = Tool::Tube;
                        self.curve.tube.pts = spiral(n.max(2), 1.15, 0.03);
                        println!("curve: a tube of {n} points on a sphere of {} triangles", self.mesh.tris.len());
                    }
                    Job::Lathe(segments) => {
                        self.tool = Tool::Lathe;
                        self.curve.lathe.look.segments = segments;
                        let pl = Plane::facing(Vec3::ZERO, Vec3::Y, Vec3::Z, Vec3::X, Vec3::Y);
                        self.curve.plane = Some(pl);
                        let outline = [(0.0, -1.2), (0.7, -1.15), (1.0, -0.6), (0.8, 0.0), (0.45, 0.4), (0.6, 0.9), (0.85, 1.2), (0.8, 1.25)];
                        self.curve.lathe.pts = outline.iter().map(|&(x, y)| CurvePt::at(pl.origin + pl.radial * x + pl.axis * y, 0.0)).collect();
                        println!("curve: a lathe of {segments} segments and {} points", self.curve.lathe.pts.len());
                    }
                }
                b.started = Instant::now();
                b.phase = Phase::First;
            }
            Phase::Warm(n) => b.phase = Phase::Warm(n - 1),
            Phase::First => {
                b.frames.push(dt);
                if self.curve_settled() {
                    let t = self.curve.last.unwrap();
                    println!("curve: first preview: {:.0} ms from drawing (the build itself {:.2} ms on the worker, {} triangles)", b.started.elapsed().as_secs_f32() * 1000.0, t.worker_ms, t.tris);
                    b.say_frames("the window while the first preview went");
                    b.frames.clear();
                    b.seen = t.worker_ms.to_bits();
                    b.phase = Phase::Drag(0);
                }
            }
            Phase::Drag(k) => {
                b.frames.push(dt);
                let t = k as f32 / DRAG_FRAMES as f32 * std::f32::consts::TAU;
                match job {
                    Job::Tube(n) => {
                        // The middle point goes round in a small circle.
                        let i = n / 2;
                        let base = spiral(n.max(2), 1.15, 0.03)[i].p;
                        self.curve.tube.pts[i].p = base + Vec3::new(t.cos() * 0.15, t.sin() * 0.15, 0.0);
                    }
                    Job::Lathe(_) => {
                        let pl = self.curve.plane.unwrap();
                        let (x, y) = (0.8 + t.cos() * 0.2, 0.0 + t.sin() * 0.2);
                        self.curve.lathe.pts[3].p = pl.origin + pl.radial * x + pl.axis * y;
                    }
                }
                if let Some(l) = self.curve.last.filter(|l| l.worker_ms.to_bits() != b.seen) {
                    b.seen = l.worker_ms.to_bits();
                    b.builds.push(l.worker_ms);
                }
                b.phase = if k >= DRAG_FRAMES { Phase::Settle } else { Phase::Drag(k + 1) };
            }
            Phase::Settle => {
                b.frames.push(dt);
                if self.curve_settled() {
                    if let Some(l) = self.curve.last.filter(|l| l.worker_ms.to_bits() != b.seen) {
                        b.builds.push(l.worker_ms);
                    }
                    println!("curve: dragging a point: {} previews built, worker ms median {:.2}, worst {:.2}", b.builds.len(), pct(&b.builds, 0.5), pct(&b.builds, 1.0));
                    b.say_frames("the window while the preview followed the point");
                    b.frames.clear();
                    b.started = Instant::now();
                    b.objects = self.objs.len();
                    self.curve_make(ctx);
                    b.phase = Phase::Make;
                }
            }
            Phase::Make => {
                b.frames.push(dt);
                if self.pending.is_none() && self.objs.len() > b.objects && !self.renderer.as_ref().is_some_and(|r| r.streaming()) {
                    println!("curve: Make it clay: {:.0} ms to the new object, now {} objects", b.started.elapsed().as_secs_f32() * 1000.0, self.objs.len());
                    b.say_frames("the window while it was made and sent to the card");
                    b.at += 1;
                    if b.at >= b.jobs.len() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        return true;
                    }
                    // The next one starts from the first object's tool again.
                    b.frames.clear();
                    b.builds.clear();
                    b.phase = Phase::Warm(20);
                }
            }
        }
        self.curve_bench = Some(b);
        ctx.request_repaint();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::curve::{Spec, build};
    use crate::rings::{End, Profile};
    use crate::{lathe, tube};

    fn tube_spec(n: usize, detail: u32, profile: Profile) -> Spec {
        Spec::Tube { pts: spiral(n, 1.15, 0.03), params: tube::Params { profile, detail, start: End::Round, end: End::Round, up: Vec3::Y, closed: false, taper: 0.0 }, copies: vec![glam::Affine3A::IDENTITY] }
    }

    fn lathe_spec(segments: u32) -> Spec {
        let pl = Plane::facing(Vec3::ZERO, Vec3::Y, Vec3::Z, Vec3::X, Vec3::Y);
        let outline = [(0.0, -1.2), (0.7, -1.15), (1.0, -0.6), (0.8, 0.0), (0.45, 0.4), (0.6, 0.9), (0.85, 1.2), (0.8, 1.25)];
        Spec::Lathe { outline: outline.iter().map(|&(x, y)| CurvePt::at(Vec3::new(x, y, 0.0), 0.0)).collect(), params: lathe::Params { segments, close_ends: true, sweep: std::f32::consts::TAU }, plane: pl }
    }

    /// Times the surface and the whole build (the surface and the mesh made of it), without a window:
    /// `cargo test --release curve_timing -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn curve_timing() {
        let time = |name: &str, spec: Spec| {
            let best = |f: &dyn Fn() -> usize| {
                let mut ms = f32::MAX;
                let mut tris = 0;
                for _ in 0..7 {
                    let t = Instant::now();
                    tris = f();
                    ms = ms.min(t.elapsed().as_secs_f32() * 1000.0);
                }
                (ms, tris)
            };
            let (solid_ms, tris) = best(&|| spec.solid().unwrap().tris.len());
            let (full_ms, _) = best(&|| build(spec.clone()).ok().unwrap().tris_len());
            println!("{name}: {tris} triangles, the surface {solid_ms:.2} ms, with the mesh {full_ms:.2} ms");
        };
        time("tube, 200 points, detail 24", tube_spec(200, 24, Profile::Round));
        time("tube, 200 points, detail 64", tube_spec(200, 64, Profile::Round));
        time("tube, 200 points, flat", tube_spec(200, 24, Profile::Flat));
        time("tube, 20 points, detail 24", tube_spec(20, 24, Profile::Round));
        time("lathe, 64 segments", lathe_spec(64));
        time("lathe, 256 segments", lathe_spec(256));
    }
}
