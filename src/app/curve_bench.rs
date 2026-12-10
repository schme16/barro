//! `BARRO_BENCH=<level> BARRO_BENCH_CURVE=tube200,lathe64`: before its strokes, the bench draws a tube of that many points (a spiral round the
//! sphere, each with its own radius) and a lathe of that many segments (a vase), and says what each cost: the first preview (the build on
//! the worker and the time to the card), then a point dragged round for 240 frames, each preview following it (each build's worker time, and
//! the window's own thread time per frame), then **Make it clay** (the time to the new object and the window's frames while it went in). It
//! closes the window when it's done. After each **Make it clay** it presses Undo and says whether the curve came back in hand to edit,
//! then Undo again and whether the curve lost its last point (the curve's points are in the scene's one timeline, so the next Undo walks
//! back through them), then Redo and whether the point came back, then Redo once more and whether it went back to being clay. `BARRO_BENCH_CURVE_WITH=join` (or `cut`, `trim`) makes each one with the clay in hand,
//! so the one Undo takes the join back as well.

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
    with: super::curve::With,
    /// The points the curve had when it was made clay.
    points: usize,
    /// The triangles of the clay in hand before it was made (a joined one's undo has to give them back).
    tris: usize,
}

enum Phase {
    Warm(u32),
    First,
    Drag(u32),
    Settle,
    /// One more point is put down, as a click would, so the timeline has a last change to take back.
    Extra(u32),
    Make,
    Undo(u32),
    UndoAgain(u32),
    RedoPoint(u32),
    Redo(u32),
}

/// Frames an undo or a redo may take before the bench says it didn't come.
const UNDO_FRAMES: u32 = 600;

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
        use super::curve::With;
        let with = match std::env::var("BARRO_BENCH_CURVE_WITH").as_deref() {
            Ok("join") => With::Join,
            Ok("cut") => With::Cut,
            Ok("trim") => With::Trim,
            _ => With::Beside,
        };
        (!jobs.is_empty()).then_some(CurveBench { jobs, at: 0, phase: Phase::Warm(20), started: Instant::now(), frames: Vec::new(), builds: Vec::new(), seen: 0, objects: 0, with, points: 0, tris: 0 })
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
                // A choice made before the curve, so it is a step before the points and the undo after Make it clay reaches the points first.
                self.curve.with = b.with;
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
                    // One more point, the way a click puts one down.
                    match job {
                        Job::Tube(_) => {
                            let last = self.curve.tube.pts.last().map_or(Vec3::ZERO, |p| p.p);
                            self.curve.tube.pts.push(CurvePt::at(last + Vec3::new(0.0, -0.05, 0.0), 0.03));
                        }
                        Job::Lathe(_) => {
                            let pl = self.curve.plane.unwrap();
                            self.curve.lathe.pts.push(CurvePt::at(pl.origin + pl.radial * 0.7 + pl.axis * 1.3, 0.0));
                        }
                    }
                    b.phase = Phase::Extra(0);
                }
            }
            Phase::Extra(k) => {
                // A few frames, for the timeline to note the point, and the preview to catch up.
                b.frames.push(dt);
                if k >= 3 && self.curve_settled() {
                    b.frames.clear();
                    b.started = Instant::now();
                    b.objects = self.objs.len();
                    b.tris = self.mesh.tris.len();
                    b.points = match job {
                        Job::Tube(_) => self.curve.tube.pts.len(),
                        Job::Lathe(_) => self.curve.lathe.pts.len(),
                    };
                    self.curve_make(ctx);
                    b.phase = Phase::Make;
                } else {
                    b.phase = Phase::Extra(k + 1);
                }
            }
            Phase::Make => {
                b.frames.push(dt);
                // Beside, the new object is one more and taken in hand; joined, it is used up once the boolean is in.
                let joined = b.with != super::curve::With::Beside;
                let made = if joined { self.objs.len() == b.objects && self.curve_made_joined().is_some() && !self.boolean.busy() && self.history.ready() } else { self.pending.is_none() && self.objs.len() > b.objects };
                if made && !self.renderer.as_ref().is_some_and(|r| r.streaming()) {
                    println!("curve: Make it clay: {:.0} ms to the new object, now {} objects", b.started.elapsed().as_secs_f32() * 1000.0, self.objs.len());
                    b.say_frames("the window while it was made and sent to the card");
                    self.undo(false);
                    b.phase = Phase::Undo(0);
                }
            }
            Phase::Undo(k) => {
                let (tool, pts) = match job {
                    Job::Tube(_) => (Tool::Tube, self.curve.tube.pts.len()),
                    Job::Lathe(_) => (Tool::Lathe, self.curve.lathe.pts.len()),
                };
                let settled = self.objs.journal.pressed().is_none() && self.pending.is_none() && self.history.ready() && !self.boolean.busy();
                if settled && (self.tool == tool || k >= UNDO_FRAMES) {
                    let tris = self.mesh.tris.len();
                    let ok = self.tool == tool && pts == b.points && self.objs.len() == b.objects && tris == b.tris;
                    println!("curve: Undo after Make it clay: {} ({:?} in hand, {pts} of {} points, {} objects of {}, the clay {tris} triangles of {})", if ok { "back to editing the curve" } else { "FAILED" }, self.tool, b.points, self.objs.len(), b.objects, b.tris);
                    self.undo(false);
                    b.phase = Phase::UndoAgain(0);
                } else {
                    b.phase = Phase::Undo(k + 1);
                }
            }
            Phase::UndoAgain(k) => {
                let (tool, pts) = match job {
                    Job::Tube(_) => (Tool::Tube, self.curve.tube.pts.len()),
                    Job::Lathe(_) => (Tool::Lathe, self.curve.lathe.pts.len()),
                };
                let settled = self.objs.journal.pressed().is_none() && self.pending.is_none() && self.history.ready() && !self.boolean.busy();
                if settled && k >= 3 {
                    let ok = self.tool == tool && pts + 1 == b.points && self.objs.len() == b.objects;
                    println!("curve: Undo again: {} ({:?} in hand, {pts} of {} points, {} objects of {})", if ok { "the curve lost its last point" } else { "FAILED" }, self.tool, b.points, self.objs.len(), b.objects);
                    self.undo(true);
                    b.phase = Phase::RedoPoint(0);
                } else {
                    b.phase = Phase::UndoAgain(k + 1);
                }
            }
            Phase::RedoPoint(k) => {
                let (tool, pts) = match job {
                    Job::Tube(_) => (Tool::Tube, self.curve.tube.pts.len()),
                    Job::Lathe(_) => (Tool::Lathe, self.curve.lathe.pts.len()),
                };
                let settled = self.objs.journal.pressed().is_none() && self.pending.is_none() && self.history.ready() && !self.boolean.busy();
                if settled && k >= 3 {
                    let ok = self.tool == tool && pts == b.points && self.objs.len() == b.objects;
                    println!("curve: Redo of that point: {} ({:?} in hand, {pts} of {} points, {} objects of {})", if ok { "the point is back" } else { "FAILED" }, self.tool, b.points, self.objs.len(), b.objects);
                    self.undo(true);
                    b.phase = Phase::Redo(0);
                } else {
                    b.phase = Phase::RedoPoint(k + 1);
                }
            }
            Phase::Redo(k) => {
                let pts = match job {
                    Job::Tube(_) => self.curve.tube.pts.len(),
                    Job::Lathe(_) => self.curve.lathe.pts.len(),
                };
                let joined = b.with != super::curve::With::Beside;
                let settled = self.objs.journal.pressed().is_none() && self.pending.is_none() && self.history.ready() && !self.boolean.busy();
                let back = if joined { self.objs.len() == b.objects } else { self.objs.len() > b.objects };
                if settled && ((back && self.tool == Tool::Draw) || k >= UNDO_FRAMES) {
                    let ok = back && self.tool == Tool::Draw && pts == 0;
                    println!("curve: Redo: {} ({:?} in hand, {pts} points left, {} objects)", if ok { "clay again" } else { "FAILED" }, self.tool, self.objs.len());
                    b.at += 1;
                    if b.at >= b.jobs.len() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        return true;
                    }
                    // The next one starts from the first object's tool again.
                    b.frames.clear();
                    b.builds.clear();
                    b.phase = Phase::Warm(20);
                } else {
                    b.phase = Phase::Redo(k + 1);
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
