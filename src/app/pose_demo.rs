//! `BARRO_POSE_DEMO=<kind>:<axis>:<degrees>:<frames>` for the captures: after the window is up it poses by itself, as a drag on a ring would (the
//! card poses the clay each frame, then the pose is let go and put into the mesh a few pages a frame), so a video shows the real path.
//! `kind` is `bend`, `twist` or `bones<joint number>` (the joint of the skeleton `BARRO_RIG=1` puts in a starter figure); `axis` is `x`, `y` or `z`.
//! `BARRO_MASK_FREE=x>0.72` (an axis, `>` or `<`, a number in the clay's own units) leaves only that part of the clay free, with a soft edge,
//! for the bend and the twist. `BARRO_POSE_DEMO_WAIT=<frames>` holds it off that long (default 40), `BARRO_POSE_DEMO_GO=<file>` holds it off until that file exists, and
//! `BARRO_POSE_HOLD=<frames>` keeps the pose on the card that long before letting go (default 20). It says `half way`, `held` and `done` in the log.

use egui::Context;
use glam::{Quat, Vec3};

use super::BarroApp;
use super::transform::Style;
use crate::pose::{Bend, Deform, Session, Twist};

pub struct PoseDemo {
    kind: String,
    axis: Vec3,
    degrees: f32,
    frames: usize,
    hold: usize,
    wait: usize,
    step: usize,
    phase: u8,
    /// What was worked out when it took hold.
    bend: Option<(Vec3, Vec3, f32)>,
    toward: Vec3,
    joint: usize,
}

impl PoseDemo {
    pub fn from_env() -> Option<PoseDemo> {
        let spec = std::env::var("BARRO_POSE_DEMO").ok()?;
        let mut it = spec.split(':');
        let kind = it.next()?.to_string();
        let axis = match it.next()? {
            "x" => Vec3::X,
            "y" => Vec3::Y,
            _ => Vec3::Z,
        };
        let degrees: f32 = it.next()?.parse().ok()?;
        let frames: usize = it.next().and_then(|f| f.parse().ok()).unwrap_or(45);
        let env = |n: &str, d: usize| std::env::var(n).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let joint = kind.strip_prefix("bones").and_then(|j| j.parse().ok()).unwrap_or(0);
        Some(PoseDemo { kind, axis, degrees, frames, hold: env("BARRO_POSE_HOLD", 20), wait: env("BARRO_POSE_DEMO_WAIT", 40), step: 0, phase: 0, bend: None, toward: Vec3::Y, joint })
    }
}

/// `x>0.72`: the clay with that is left free, softly.
fn mask_free(app: &mut BarroApp, spec: &str) {
    let (axis, rest) = spec.split_at(1);
    let (above, value) = (rest.starts_with('>'), rest[1..].parse::<f32>().unwrap_or(0.0));
    let k = match axis {
        "x" => 0,
        "y" => 1,
        _ => 2,
    };
    let n = app.mesh.pos.len();
    app.mesh.mask.ensure(n);
    let band = 0.05;
    for v in 0..n {
        let d = (app.mesh.pos[v][k] - value) * if above { 1.0 } else { -1.0 };
        let t = (d / band * 0.5 + 0.5).clamp(0.0, 1.0);
        app.mesh.mask.set(v, 1.0 - t * t * (3.0 - 2.0 * t));
        app.dirty.note_mask(v as u32);
    }
}

impl BarroApp {
    pub(super) fn pose_demo_tick(&mut self, ctx: &Context) {
        let Some(mut d) = self.pose_demo.take() else { return };
        ctx.request_repaint();
        // BARRO_POSE_DEMO_GO=<file>: stays off until the capture's steps make that file (so a shot of it before posing is possible).
        if std::env::var_os("BARRO_POSE_DEMO_GO").is_some_and(|f| !std::path::Path::new(&f).exists()) {
            self.pose_demo = Some(d);
            return;
        }
        if d.wait > 0 {
            d.wait -= 1;
            if d.wait == 0 {
                d.phase = 1;
            }
            self.pose_demo = Some(d);
            return;
        }
        match d.phase {
            // Set up: the mask, the gizmo, and (by bones) the skin.
            1 => {
                if let Ok(spec) = std::env::var("BARRO_MASK_FREE") {
                    mask_free(self, &spec);
                }
                self.gizmo.on = true;
                self.gizmo.pose = true;
                if d.kind == "bend" || d.kind == "twist" {
                    self.gizmo.style = if d.kind == "bend" { Style::Bend } else { Style::Twist };
                    self.gizmo.pivot = super::transform::Pivot::Edge;
                    d.phase = 2;
                } else {
                    self.gizmo.style = Style::Bones;
                    if self.gizmo.skel.skel.is_empty() {
                        self.gizmo.skel.skel = crate::skeleton::human_rig(&self.mesh);
                        self.gizmo.skel.owner = Some(self.objs.current().id);
                    }
                    self.gizmo.skel.skel.selected = Some(d.joint);
                    self.skel_bind();
                    d.phase = 3;
                }
            }
            3 => {
                if self.skel_ready().is_some() {
                    d.phase = 2;
                }
            }
            // Take hold.
            2 => {
                let session = match d.kind.as_str() {
                    "bend" | "twist" => Session::begin(&self.mesh),
                    _ => self.skel_ready().and_then(|(skin, _)| Session::begin_skin(&self.mesh, skin)),
                };
                let Some(session) = session else {
                    println!("pose demo: nothing to pose");
                    return;
                };
                if d.kind == "bend" || d.kind == "twist" {
                    let pivot = crate::pose::edge_centre(&self.mesh).unwrap_or(Vec3::ZERO);
                    let toward = crate::pose::centroid(&self.mesh, true).map_or(d.axis, |c| c - pivot);
                    if d.kind == "bend" {
                        let limb = (toward - d.axis * toward.dot(d.axis)).normalize_or(d.axis.any_orthonormal_vector());
                        let length = session.reach(&self.mesh, pivot, limb).max(1e-4);
                        d.bend = Some((pivot, limb, length));
                    } else {
                        let along = if toward.dot(d.axis) < 0.0 { -d.axis } else { d.axis };
                        let length = session.reach(&self.mesh, pivot, along).max(1e-4);
                        d.bend = Some((pivot, along, length));
                    }
                    d.toward = toward;
                }
                self.gizmo.hold(session);
                d.phase = 4;
            }
            // Turn it a little more each frame, hold, let go.
            4 => {
                let k = d.step as f32 / d.frames as f32;
                let angle = (d.degrees * k.min(1.0)).to_radians();
                let deform = match (d.kind.as_str(), d.bend) {
                    ("bend", Some((pivot, limb, length))) => Deform::Bend(Bend { pivot, axis: d.axis, limb, angle, length }),
                    ("twist", Some((pivot, along, length))) => Deform::Twist(Twist { pivot, axis: along, angle, length }),
                    _ => {
                        let q = Quat::from_axis_angle(d.axis, angle);
                        self.gizmo.skel.preview = Some((d.joint, q));
                        Deform::Skin(self.gizmo.skel.skel.turn_matrices(d.joint, q), self.gizmo.skel.blend)
                    }
                };
                if let Some(s) = self.gizmo.session_mut() {
                    s.set(deform);
                }
                d.step += 1;
                // The capture's steps wait for these lines in the log.
                if d.step == d.frames / 2 {
                    println!("pose demo: half way");
                } else if d.step == d.frames {
                    println!("pose demo: held");
                }
                if d.step > d.frames + d.hold {
                    if d.kind.starts_with("bones") {
                        self.gizmo.skel.preview = None;
                        let moved = self.gizmo.skel.skel.apply_turn(d.joint, Quat::from_axis_angle(d.axis, d.degrees.to_radians()));
                        self.gizmo.skel.hold_moved(moved, "Pose bones");
                    }
                    if let Some(s) = self.gizmo.session_mut() {
                        s.release(&self.mesh);
                    }
                    d.phase = 5;
                }
            }
            _ => {
                if !self.gizmo.posing() {
                    println!("pose demo: done");
                    return;
                }
            }
        }
        self.pose_demo = Some(d);
    }
}
