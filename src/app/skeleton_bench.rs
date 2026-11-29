//! `BARRO_BENCH=<level> BARRO_BENCH_SKEL=<frames>`: before its strokes, the bench swaps the sphere for the starter man, subdivides it
//! `BARRO_BENCH_SKEL_LEVELS` times (3 by default: about three million points, as many as a level 9 sphere), puts the person's skeleton in it
//! (`skeleton::human_rig`), works out the skin on the worker and says how long that took, takes hold of the bones as a drag on a ring does, turns
//! both shoulders a little more each frame for that many frames through the real frame (the card poses the clay by the bones: the window's
//! median, p95 and worst, and the card's own clock), lets go and says what the frames cost while the mesh took the pose a few pages at a time,
//! then does the same for the Rest pose button. `BARRO_BENCH=3` keeps the sphere it starts from small.

use std::time::Instant;

use egui::Context;
use glam::Quat;

use super::BarroApp;
use super::levels::Op;
use crate::pose::{Deform, Session};
use crate::skeleton::human_rig;
use crate::starters::{self, Figure};

pub struct SkelBench {
    frames: usize,
    levels: usize,
    phase: Phase,
    started: Instant,
    working: Vec<f32>,
    times: Vec<f32>,
    card: Vec<f32>,
    settle: Vec<f32>,
    real: Vec<f32>,
    uploads: f32,
    joint: usize,
    /// `BARRO_BENCH_SKEL_RIGIT=1`: the person is rigged by Rig it (not by `human_rig`) and the drag is a hand taken by grabbing it (two-bone IK), not a ring turned.
    rigit: Option<Ik>,
}

/// The grab being timed: the pose when it began, the rig's parts and what is taken.
struct Ik {
    start: crate::skeleton::Skeleton,
    st: crate::rig::Structure,
    grab: crate::rigik::Grab,
}

enum Phase {
    Install(u32),
    /// Subdividing: how many are done, and where the next is (0 to ask for, 1 with the worker, 2 being sent to the card).
    Levels(usize, u8),
    Rest(u32),
    Rig,
    Bind,
    Press,
    Turn(usize),
    Release,
    Back(u32),
    Return,
    /// With `BARRO_BENCH_SKEL_JOINTS=1`: a ball joint at every joint of the rig, on the worker; the frames it costs the window meanwhile.
    Joints(Instant, u32),
}

/// Where the hand has been dragged to, `t` of the way (0 to 1): up and out in front of the shoulder.
fn ik_delta(t: f32) -> glam::Vec3 {
    glam::Vec3::new(-0.1, 0.45, 0.35) * t
}

fn pct(v: &mut [f32], p: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    v[((v.len() - 1) as f32 * p).round() as usize]
}

impl SkelBench {
    pub fn from_env() -> Option<SkelBench> {
        let frames: usize = std::env::var("BARRO_BENCH_SKEL").ok()?.parse().ok()?;
        let levels = std::env::var("BARRO_BENCH_SKEL_LEVELS").ok().and_then(|n| n.parse().ok()).unwrap_or(3);
        (frames > 0).then(|| SkelBench { frames, levels, phase: Phase::Install(5), started: Instant::now(), working: Vec::new(), times: Vec::new(), card: Vec::new(), settle: Vec::new(), real: Vec::new(), uploads: 0.0, joint: 0, rigit: None })
    }
}

impl BarroApp {
    /// Called once a frame by the bench. True while the skeleton parts are still going (the strokes wait).
    pub(super) fn skel_bench_step(&mut self, ctx: &Context) -> bool {
        let Some(mut b) = self.skel_bench.take() else { return false };
        match b.phase {
            Phase::Install(0) => {
                let mesh = starters::build(Figure::Male);
                let cache = crate::io::snapshot::PageCache::build(&mesh.pos);
                self.install_mesh(mesh, cache, false, true);
                println!("skeleton: the starter man, {} points", self.mesh.pos.len());
                b.phase = Phase::Levels(0, 0);
            }
            Phase::Install(n) => b.phase = Phase::Install(n - 1),
            Phase::Levels(done, stage) => {
                if done >= b.levels {
                    b.phase = Phase::Rest(20);
                } else if stage == 0 {
                    if self.levels_start(ctx, Op::Subdivide) {
                        b.started = Instant::now();
                        b.phase = Phase::Levels(done, 1);
                    }
                } else if stage == 1 {
                    // Waiting for the worker's mesh to be swapped in.
                    if self.levels.last.take().is_some() {
                        b.phase = Phase::Levels(done, 2);
                    }
                } else if !self.renderer.as_ref().is_some_and(|r| r.streaming()) {
                    println!("skeleton: subdivided to {} points in {:.0} ms", self.mesh.pos.len(), b.started.elapsed().as_secs_f32() * 1000.0);
                    b.phase = Phase::Levels(done + 1, 0);
                }
            }
            Phase::Rest(0) => b.phase = Phase::Rig,
            Phase::Rest(n) => b.phase = Phase::Rest(n - 1),
            Phase::Rig => {
                // BARRO_BENCH_SKEL_BLEND=linear|dual, BARRO_BENCH_SKEL_GEO=0|1 and BARRO_BENCH_SKEL_SMOOTH=<passes> pick how it is skinned and blended.
                if let Ok(b) = std::env::var("BARRO_BENCH_SKEL_BLEND") {
                    self.gizmo.skel.blend = if b == "linear" { crate::pose::Blend::Linear } else { crate::pose::Blend::Dual };
                }
                if let Ok(g) = std::env::var("BARRO_BENCH_SKEL_GEO") {
                    self.gizmo.skel.params.geodesic = g != "0";
                }
                if let Some(n) = std::env::var("BARRO_BENCH_SKEL_SMOOTH").ok().and_then(|n| n.parse().ok()) {
                    self.gizmo.skel.params.smooth = n;
                }
                println!("skeleton: {:?} blending, skin {} with {} rounds of smoothing", self.gizmo.skel.blend, if self.gizmo.skel.params.geodesic { "along the surface" } else { "through the air" }, self.gizmo.skel.params.smooth);
                if std::env::var_os("BARRO_BENCH_SKEL_RIGIT").is_some() {
                    // Rig it: reads the shape, places the joints, starts the skin on its worker.
                    b.started = Instant::now();
                    self.rig_it(ctx);
                    println!("skeleton: Rig it read the shape and placed {} joints in {:.1} ms on the window", self.gizmo.skel.skel.joints.len(), b.started.elapsed().as_secs_f32() * 1000.0);
                    let st = crate::rig::Structure::of(&self.gizmo.skel.skel);
                    let arm = st.limbs.iter().position(|l| l.part == crate::rig::Part::Arm && l.side == 1).expect("a person has a left arm");
                    b.rigit = Some(Ik { start: self.gizmo.skel.skel.clone(), st, grab: crate::rigik::Grab::Limb(arm) });
                    b.phase = Phase::Bind;
                    self.skel_bench = Some(b);
                    ctx.request_repaint();
                    return true;
                }
                self.gizmo.skel.skel = human_rig(&self.mesh);
                self.gizmo.skel.owner = Some(self.objs.current().id);
                // Both shoulders: the left one is placed, mirror made the right.
                b.joint = 4;
                self.gizmo.skel.skel.selected = Some(b.joint);
                self.gizmo.on = true;
                self.gizmo.pose = true;
                self.gizmo.style = super::transform::Style::Bones;
                println!("skeleton: {} joints, {} bones", self.gizmo.skel.skel.joints.len(), self.gizmo.skel.skel.bone_joints().len());
                b.started = Instant::now();
                self.skel_bind();
                b.phase = Phase::Bind;
            }
            Phase::Bind => {
                if self.skel_ready().is_some() {
                    let mut w = b.working.clone();
                    println!(
                        "skeleton: the skin of {} points took {:.0} ms on the worker ({:.0} ms from the click); the window's frames meanwhile: median {:.2}, worst {:.2} ms",
                        self.mesh.pos.len(),
                        self.gizmo.skel.bind_ms.unwrap_or(0.0),
                        b.started.elapsed().as_secs_f32() * 1000.0,
                        pct(&mut w, 0.5),
                        pct(&mut w, 1.0)
                    );
                    println!("skeleton: before it, the card draws the model in {:.2} ms (its own clock), {:.2} waited", self.stats.draw_gpu_ms.unwrap_or(0.0), self.stats.draw_ms);
                    b.phase = Phase::Press;
                } else {
                    b.working.push(self.stats.work_ms);
                }
            }
            Phase::Press => {
                let (skin, _) = self.skel_ready().expect("the skin is ready");
                let t = Instant::now();
                let session = Session::begin_skin(&self.mesh, skin).expect("points with bones");
                println!("skeleton: pressed on a ring: taking hold cost {:.2} ms on the window", t.elapsed().as_secs_f32() * 1000.0);
                self.gizmo.hold(session);
                b.phase = Phase::Turn(0);
            }
            Phase::Turn(k) => {
                if k == 0 {
                    println!("skeleton: the frame the pose was pressed in cost the window {:.2} ms, with {:.1} MB sent to the card", self.stats.work_ms, self.stats.upload_bytes as f32 / 1e6);
                }
                if k > 1 {
                    b.times.push(self.stats.work_ms);
                    b.card.push(self.stats.draw_gpu_ms.unwrap_or(0.0));
                    b.uploads = b.uploads.max(self.stats.upload_bytes as f32 / 1e6);
                }
                if k >= b.frames {
                    let (mut t, mut c) = (b.times.clone(), b.card.clone());
                    println!(
                        "skeleton: turned {} frames: window ms median {:.2}, p95 {:.2}, worst {:.2}; card ms (its own clock) median {:.2}, worst {:.2}; most sent to the card in a frame {:.1} MB",
                        b.frames,
                        pct(&mut t, 0.5),
                        pct(&mut t, 0.95),
                        pct(&mut t, 1.0),
                        pct(&mut c, 0.5),
                        pct(&mut c, 1.0),
                        b.uploads
                    );
                    if let Some(ik) = &b.rigit {
                        let now = ik.grab.apply(&ik.start, &ik.st, crate::rigik::Input { delta: ik_delta(1.0) });
                        let moved = now.moved_since(&ik.start);
                        self.gizmo.skel.skel = now;
                        self.gizmo.skel.hold_moved(moved, "Pose arm");
                    } else {
                        let q = Quat::from_rotation_z(1.0);
                        let moved = self.gizmo.skel.skel.apply_turn(b.joint, q);
                        self.gizmo.skel.hold_moved(moved, "Pose bones");
                    }
                    if let Some(s) = self.gizmo.session_mut() {
                        s.release(&self.mesh);
                    }
                    b.settle.clear();
                    b.real.clear();
                    b.phase = Phase::Release;
                    self.skel_bench = Some(b);
                    ctx.request_repaint();
                    return true;
                }
                let q = Quat::from_rotation_z(1.0 * (k + 1) as f32 / b.frames as f32);
                self.stats.upload_bytes = 0;
                // By ring: the turn's matrices. By grabbing: the IK pose for how far the hand has been dragged, as the real drag works it out each frame.
                let mats = match &b.rigit {
                    Some(ik) => ik.grab.apply(&ik.start, &ik.st, crate::rigik::Input { delta: ik_delta((k + 1) as f32 / b.frames as f32) }).matrices_from(&ik.start),
                    None => self.gizmo.skel.skel.turn_matrices(b.joint, q),
                };
                let blend = self.gizmo.skel.blend;
                if let Some(s) = self.gizmo.session_mut() {
                    s.set(Deform::Skin(mats, blend));
                }
                b.phase = Phase::Turn(k + 1);
            }
            Phase::Release => {
                b.settle.push(self.stats.work_ms);
                b.real.push((self.stats.work_ms - self.stats.draw_ms).max(0.0));
                if !self.gizmo.posing() {
                    let (mut t, mut r) = (b.settle.clone(), b.real.clone());
                    println!("skeleton: put into the mesh over {} frames: window ms median {:.2}, p95 {:.2}, worst {:.2}", t.len(), pct(&mut t, 0.5), pct(&mut t, 0.95), pct(&mut t, 1.0));
                    println!("skeleton: the same without the card's wait: median {:.2}, p95 {:.2}, worst {:.2}", pct(&mut r, 0.5), pct(&mut r, 0.95), pct(&mut r, 1.0));
                    b.phase = Phase::Back(30);
                }
            }
            Phase::Back(0) => {
                b.settle.clear();
                b.real.clear();
                self.skel_rest();
                if !self.gizmo.posing() {
                    println!("skeleton: the rest pose wouldn't start");
                    return false;
                }
                b.phase = Phase::Return;
            }
            Phase::Back(n) => b.phase = Phase::Back(n - 1),
            Phase::Joints(at, frames) => {
                b.settle.push(self.stats.work_ms);
                if frames > 5 && !self.fixes.busy() && !self.swapping() {
                    let mut t = b.settle.clone();
                    println!("joints: ball joints at every joint of the rig on {} points: {:.0} ms to the end, {} frames, window ms median {:.2}, p95 {:.2}, worst {:.2} ({} objects)", self.mesh.pos.len(), at.elapsed().as_secs_f32() * 1000.0, t.len(), pct(&mut t, 0.5), pct(&mut t, 0.95), pct(&mut t, 1.0), self.objs.list.len());
                    if let Some(why) = &self.files.problem {
                        println!("joints: it said: {}", why.replace('\n', " "));
                    }
                    if let Some((label, worker, whole)) = &self.fixes.last {
                        println!("joints: {label}: worker {worker:.0} ms, whole {whole:.0} ms");
                    }
                    return false;
                }
                b.phase = Phase::Joints(at, frames + 1);
            }
            Phase::Return => {
                b.settle.push(self.stats.work_ms);
                b.real.push((self.stats.work_ms - self.stats.draw_ms).max(0.0));
                if !self.gizmo.posing() {
                    let (mut t, mut r) = (b.settle.clone(), b.real.clone());
                    println!("skeleton: rest pose over {} frames: window ms median {:.2}, p95 {:.2}, worst {:.2}; without the card's wait worst {:.2}", t.len(), pct(&mut t, 0.5), pct(&mut t, 0.95), pct(&mut t, 1.0), pct(&mut r, 1.0));
                    if std::env::var_os("BARRO_BENCH_SKEL_JOINTS").is_some() {
                        b.settle.clear();
                        b.phase = Phase::Joints(Instant::now(), 0);
                        self.joint_bench_start(ctx);
                    } else {
                        println!("skeleton: done (the history holds {} steps)", self.history.len());
                        return false;
                    }
                }
            }
        }
        self.skel_bench = Some(b);
        ctx.request_repaint();
        true
    }
}
