//! The skeleton in the window: joints put in the clay by clicking on it, the skin worked out on a worker, the rings that turn a joint
//! (`transform.rs` takes the drag; the card poses the clay while the pointer is down and the mesh takes the pose on release, as it does
//! for the mask pose), the Rest pose button, and the joints and bones drawn over the view, in Pose mode and nowhere else. The maths is in
//! `skeleton.rs`, GPU-free.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;

use egui::{Color32, Painter, Pos2, Rect, Stroke};
use glam::{Quat, Vec3};

use super::BarroApp;
use super::transform::Style;
use crate::gizmo::Space;
use crate::pose::{Session, Skin};
use crate::skeleton::{Moved, Skeleton, SkinJob, compute_skin, middle_under};
use crate::theme::{self, pal};

/// What the skin was worked out for: the joints' shape, and the mesh (its points and its triangles).
type Key = (u64, usize, usize);

struct Bound {
    skin: Arc<Skin>,
    key: Key,
    /// The points as they stood when the skin was made, for the rest pose.
    rest: Arc<Vec<Vec3>>,
}

struct Job {
    rx: Receiver<(Skin, Vec<Vec3>, f32)>,
    key: Key,
}

#[derive(Default)]
pub struct SkelState {
    pub skel: Skeleton,
    /// The object it belongs to (by its number in the Objects panel), once a joint is put in one.
    pub owner: Option<u64>,
    /// The next click on the model puts a joint there.
    pub adding: bool,
    bound: Option<Bound>,
    job: Option<Job>,
    /// How long the last skin took on the worker, and what it was made of, for the panel and the bench.
    pub bind_ms: Option<f32>,
    /// The joints a pose in hand will have moved when it lands (the history gets them with the clay's step), and what the step is called.
    pending: Option<(Moved, &'static str)>,
    /// What the pose in hand turns (the joint and the turn), so the joints can be drawn where it puts them.
    pub preview: Option<(usize, Quat)>,
}

impl SkelState {
    pub fn reset(&mut self) {
        *self = SkelState::default();
    }

    pub fn hold_moved(&mut self, moved: Moved, label: &'static str) {
        self.pending = Some((moved, label));
    }

    pub fn take_pending(&mut self) -> Option<(Moved, &'static str)> {
        self.pending.take()
    }

    pub fn working(&self) -> bool {
        self.job.is_some()
    }
}

/// How close to a joint, in points of the view, a click has to be to take it.
const GRAB: f32 = 13.0;

impl BarroApp {
    /// Whether the skeleton is the active object's (an empty one is anyone's).
    pub(super) fn skel_mine(&self) -> bool {
        let s = &self.gizmo.skel;
        s.skel.is_empty() || s.owner == Some(self.objs.current().id)
    }

    /// Whether the skeleton is in play: the gizmo is posing by bones, on the object the skeleton belongs to.
    pub(super) fn skel_shown(&self) -> bool {
        self.gizmo.on && self.gizmo.pose && self.gizmo.style == Style::Bones && self.skel_mine()
    }

    fn skel_key(&self) -> Key {
        (self.gizmo.skel.skel.shape_rev, self.mesh.pos.len(), Arc::as_ptr(&self.mesh.tris) as usize)
    }

    /// The skin, if it is worked out for the joints and the mesh as they stand.
    pub(super) fn skel_ready(&self) -> Option<(Arc<Skin>, Arc<Vec<Vec3>>)> {
        let b = self.gizmo.skel.bound.as_ref()?;
        (b.key == self.skel_key()).then(|| (b.skin.clone(), b.rest.clone()))
    }

    /// Starts working out the skin on a worker (every core, a page of points at a time); the window goes on drawing meanwhile.
    pub(super) fn skel_bind(&mut self) {
        if self.gizmo.skel.job.is_some() {
            return;
        }
        let segments = self.gizmo.skel.skel.segments();
        if segments.is_empty() {
            self.files.say("A bone needs two joints. Click the model to put one joint, then another, and they're joined.");
            return;
        }
        let key = self.skel_key();
        let job = SkinJob::of(&self.mesh, segments);
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let started = Instant::now();
            let skin = compute_skin(&job);
            let _ = tx.send((skin, job.pos, started.elapsed().as_secs_f32() * 1000.0));
        });
        self.gizmo.skel.job = Some(Job { rx, key });
        self.files.say("Working out how the clay follows the bones...");
    }

    /// Every frame: takes the skin when the worker has it.
    pub(super) fn skel_poll(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.gizmo.skel.job else { return };
        match job.rx.try_recv() {
            Ok((skin, pos, ms)) => {
                let key = job.key;
                self.gizmo.skel.job = None;
                if key == self.skel_key() {
                    self.gizmo.skel.bound = Some(Bound { skin: Arc::new(skin), key, rest: Arc::new(pos) });
                    self.gizmo.skel.skel.set_rest();
                    self.gizmo.skel.bind_ms = Some(ms);
                    self.files.say(format!("The skin is ready ({ms:.0} ms). Turn a joint with its rings."));
                } else {
                    self.files.say("The model or the joints changed while the skin was made. Turn a joint again to make it afresh.");
                }
                ctx.request_repaint();
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(60)),
            Err(_) => self.gizmo.skel.job = None,
        }
    }

    /// A press in the view while posing by bones, with no ring under it: puts a joint in the clay (when Add joints is on), or takes the one
    /// under the pointer. True when it did either.
    pub(super) fn skel_click(&mut self, rect: Rect, p: Pos2) -> bool {
        if !self.skel_mine() {
            self.files.say("This skeleton belongs to another object. Clear it (in the panel) to make one here.");
            return true;
        }
        let space = Space::new(&self.cam, rect);
        // A joint under the pointer is taken, so a chain can be carried on from it.
        let mut best: Option<(f32, usize)> = None;
        for (k, j) in self.gizmo.skel.skel.joints.iter().enumerate() {
            if let Some(s) = space.at(self.object.transform_point3(j.pos)) {
                let d = (s - p).length();
                if d <= GRAB && best.is_none_or(|(b, _)| d < b) {
                    best = Some((d, k));
                }
            }
        }
        if let Some((_, k)) = best {
            self.gizmo.skel.skel.selected = Some(k);
            return true;
        }
        if !self.gizmo.skel.adding {
            return false;
        }
        if self.gizmo_blocked_for_skeleton() {
            return true;
        }
        let (o, d) = self.ray(rect, p);
        let Some(at) = middle_under(&self.mesh, o, d) else {
            self.files.say("That's off the clay. Click the model to put a joint in the middle of it.");
            return true;
        };
        let eps = self.mesh.bounds().radius() * 0.01;
        let sel = self.gizmo.skel.skel.selected;
        match self.gizmo.skel.skel.add(at, sel, eps) {
            Some(_) => {
                self.gizmo.skel.owner = Some(self.objs.current().id);
                self.files.changed();
            }
            None => self.files.say(format!("That's as many bones as the card can pose ({}). Take a joint out first.", crate::pose::MAX_BONES)),
        }
        true
    }

    fn gizmo_blocked_for_skeleton(&mut self) -> bool {
        self.history.busy() || self.swapping() || !self.editable()
    }

    /// The Rest pose button: every joint goes home and the clay with it (what was sculpted since the skin was made stays). One undo step.
    pub(super) fn skel_rest(&mut self) {
        if self.gizmo_blocked_for_skeleton() || self.active.is_some() {
            return;
        }
        if !self.layers_gate(super::layerwork::Ask::Bake("Posing moves the points")) {
            return;
        }
        let Some((skin, rest)) = self.skel_ready() else {
            self.files.say("There's no pose to put back yet: the skin is made when you first turn a joint.");
            return;
        };
        if !self.gizmo.skel.skel.posed() {
            self.files.say("Already in the rest pose.");
            return;
        }
        let mats = self.gizmo.skel.skel.rest_matrices();
        let Some(mut session) = Session::begin_rest(&self.mesh, skin, rest, mats) else {
            self.files.say("The model has changed since the skin was made, so there's no rest pose to go back to. Turn a joint to make the skin afresh.");
            return;
        };
        let moved = self.gizmo.skel.skel.to_rest();
        self.gizmo.skel.hold_moved(moved, "Rest pose");
        session.release(&self.mesh);
        self.gizmo.hold(session);
    }

    /// Undo and redo of a pose by bones: the joints take their other side.
    pub(super) fn carry_out_skeleton(&mut self) {
        for m in std::mem::take(&mut self.dirty.skel) {
            self.gizmo.skel.skel.flip(&m);
        }
    }

    /// The skeleton as the project keeps it, when it is worth keeping, and which object (by its place in `order`) it belongs to.
    pub(super) fn skeleton_props(&self, order: &[usize]) -> Option<crate::skeleton::Props> {
        let s = &self.gizmo.skel;
        let owner = s.owner?;
        if s.skel.is_empty() {
            return None;
        }
        let place = order.iter().position(|&i| self.objs.list[i].id == owner)?;
        Some(s.skel.props(place))
    }

    /// A project was opened: its skeleton (if any) belongs to the object it was saved with.
    pub(super) fn skeleton_loaded(&mut self, props: Option<crate::skeleton::Props>) {
        self.gizmo.skel.reset();
        if let Some(p) = props.filter(|p| !p.joints.is_empty()) {
            let at = p.object.min(self.objs.list.len().saturating_sub(1));
            self.gizmo.skel.owner = self.objs.list.get(at).map(|o| o.id);
            self.gizmo.skel.skel = Skeleton::from_props(&p);
        }
    }

    /// The joints and bones over the view, where they are now (or where the pose in hand puts them), in Pose mode.
    pub(super) fn skel_paint(&self, painter: &Painter, space: &Space) {
        if !self.skel_shown() || self.gizmo.skel.skel.is_empty() {
            return;
        }
        let mut skel = self.gizmo.skel.skel.clone();
        if let Some((j, q)) = self.gizmo.skel.preview {
            skel.apply_turn(j, q);
        }
        let to = |p: Vec3| space.at(self.object.transform_point3(p));
        let accent = pal().accent;
        for (k, j) in skel.joints.iter().enumerate() {
            let Some(parent) = j.parent else { continue };
            if let (Some(a), Some(b)) = (to(skel.joints[parent].pos), to(j.pos)) {
                let lit = skel.selected == Some(parent);
                painter.line_segment([a, b], Stroke::new(5.0, Color32::from_black_alpha(150)));
                painter.line_segment([a, b], Stroke::new(2.8, if lit { pal().accent_hover } else { accent }));
            }
            let _ = k;
        }
        for (k, j) in skel.joints.iter().enumerate() {
            let Some(c) = to(j.pos) else { continue };
            let on = skel.selected == Some(k);
            painter.circle(c, if on { 7.5 } else { 5.5 }, if on { pal().accent_hover } else { Color32::from_gray(235) }, Stroke::new(1.6, Color32::from_black_alpha(190)));
            if j.parent.is_none() {
                painter.circle_stroke(c, 9.5, Stroke::new(1.2, accent.gamma_multiply(0.9)));
            }
        }
        if self.gizmo.skel.adding {
            painter.text(space.rect.center_top() + egui::vec2(0.0, 36.0), egui::Align2::CENTER_CENTER, "Click the model to put a joint in the middle of it (it joins the lit joint)", theme::medium(13.0), pal().accent_soft_text);
        }
    }

    /// The skeleton's controls, in the gizmo's panel.
    pub(super) fn skel_panel(&mut self, ui: &mut egui::Ui) {
        let mine = self.skel_mine();
        let (joints, bones) = (self.gizmo.skel.skel.joints.len(), self.gizmo.skel.skel.bone_joints().len());
        ui.horizontal(|ui| {
            let r = ui.selectable_label(self.gizmo.skel.adding, "Add joints").on_hover_text("Click the model to put a joint in the middle of the clay under the click (found by a ray through to the far side). It joins the lit joint with a bone; click a joint to carry on from it");
            if r.clicked() {
                self.gizmo.skel.adding = !self.gizmo.skel.adding;
            }
            if ui.add_enabled(self.gizmo.skel.skel.selected.is_some(), egui::Button::new("New chain")).on_hover_text("Let go of the lit joint, so the next one starts a chain of its own").clicked() {
                self.gizmo.skel.skel.selected = None;
            }
            if ui.add_enabled(self.gizmo.skel.skel.selected.is_some() && mine, egui::Button::new("Take out")).on_hover_text("Take the lit joint out (and its twin, with Mirror on); the joints below it join the one above").clicked()
                && let Some(j) = self.gizmo.skel.skel.selected
            {
                self.gizmo.skel.skel.remove(j);
                self.files.changed();
            }
        });
        ui.horizontal(|ui| {
            if ui.checkbox(&mut self.gizmo.skel.skel.mirror, "Mirror").on_hover_text("A joint left of the middle gets a twin on the right, and turning one turns the other the mirror way (across X)").changed() {
                self.gizmo.skel.skel.shape_rev += 1;
            }
            let posed = self.gizmo.skel.skel.posed();
            if ui.add_enabled(posed && mine, egui::Button::new("Rest pose")).on_hover_text("Put every joint, and the clay it moved, back as they were when the skin was made (one undo step)").clicked() {
                self.skel_rest();
            }
            if ui.add_enabled(joints > 0, egui::Button::new("Clear")).on_hover_text("Take the whole skeleton away (the clay stays as posed)").clicked() {
                self.gizmo.skel.reset();
            }
        });
        let status = if self.gizmo.skel.working() {
            "Working out the skin...".to_string()
        } else if self.skel_ready().is_some() {
            format!("{joints} joints, {bones} bones. Skin ready{}.", self.gizmo.skel.bind_ms.map_or(String::new(), |ms| format!(" ({ms:.0} ms)")))
        } else if joints == 0 {
            "No joints yet. Press Add joints, then click the model.".to_string()
        } else {
            format!("{joints} joints, {bones} bones. The skin is made when you first turn a joint.")
        };
        ui.label(egui::RichText::new(status).font(theme::medium(11.0)).color(pal().text_2));
        ui.label(egui::RichText::new("Turn a lit joint by its rings: the bones below it follow, and the clay with them. The mask is not used.").font(theme::medium(11.0)).color(pal().text_3));
    }
}
