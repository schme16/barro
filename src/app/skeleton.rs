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
use crate::pose::{Blend, Session, Skin};
use crate::skeleton::{Moved, Skeleton, SkinJob, SkinParams, SkinState, SkinStore, SkinSwap, WeightXor, compute_skin, middle_under};
use crate::theme::{self, pal};

/// What the skin was worked out for: the joints' shape, and the mesh (its points and its triangles).
type Key = (u64, u64, usize, usize);

pub(super) struct Bound {
    pub(super) skin: Arc<Skin>,
    key: Key,
    /// The points as they stood when the skin was made, for the rest pose.
    rest: Arc<Vec<Vec3>>,
    /// Which skin this is (a new one each time it is worked out or taken up), so a weight stroke in the history only goes back onto the skin it was made on.
    pub(super) epoch: u64,
    /// One bit a point: set once anything but a pose by bones has moved it since the skin was made, so Rest pose puts the rest back exactly
    /// on the others (see `Session::begin_rest`).
    sculpted: Arc<Vec<u64>>,
    /// One bit a point, set where the weight brush has been (empty: nowhere): Remake skin asks before dropping it, or lays it over the new skin.
    pub(super) painted: Arc<Vec<u64>>,
}

impl Bound {
    fn is_painted(&self) -> bool {
        self.painted.iter().any(|&w| w != 0)
    }

    fn state(&self, params: SkinParams, joints: u64) -> SkinState {
        SkinState { epoch: self.epoch, skin: self.skin.clone(), rest: self.rest.clone(), sculpted: self.sculpted.clone(), painted: self.painted.clone(), params, joints }
    }

    /// A skin just made, or taken up from a file (`sculpted` None: what has been done to the clay since is unknown, so every point counts as sculpted).
    fn new(skin: Arc<Skin>, key: Key, rest: Arc<Vec<Vec3>>, sculpted: Option<Arc<Vec<u64>>>, painted: Arc<Vec<u64>>) -> Bound {
        static EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let sculpted = sculpted.unwrap_or_else(|| Arc::new(vec![u64::MAX; rest.len().div_ceil(64)]));
        Bound { skin, key, rest, epoch: EPOCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed), sculpted, painted }
    }
}

/// A joint being dragged: which, and where it (and its twin) stood, for Escape.
pub(super) struct JointDrag {
    pub joint: usize,
    pub from: Vec<(usize, Vec3)>,
    /// The pointer has moved far enough to count as a drag, not a click.
    pub moved: bool,
    pub start: Pos2,
}

pub(super) struct Job {
    rx: Receiver<(Skin, Vec<Vec3>, f32)>,
    key: Key,
    /// The skin this one replaces, when it was painted on and the painting is to be laid over the new one (its words, where it was painted, how many bones it had).
    keep: Option<(Arc<Skin>, Arc<Vec<u64>>, usize)>,
}

#[derive(Default)]
pub struct SkelState {
    pub skel: Skeleton,
    /// The object it belongs to (by its number in the Objects panel), once a joint is put in one.
    pub owner: Option<u64>,
    /// The next click on the model puts a joint there.
    pub adding: bool,
    /// The next joint pressed is the one the lit joint hangs from (the lit joint itself: it hangs from nothing).
    pub hanging: bool,
    /// How the bones' turns are blended where a point follows more than one (dual quaternions by default: they keep the volume of a shoulder).
    pub blend: Blend,
    /// Every joint's name is written beside it.
    pub names: bool,
    /// How the skin is worked out (along the surface or through the air, how much it is smoothed, how tight the blend between bones is).
    pub params: SkinParams,
    /// What the captures last heard of where the joints are (`BARRO_JOINT_LOG`).
    logged: std::cell::RefCell<String>,
    /// A joint being dragged to somewhere else.
    pub(super) drag: Option<JointDrag>,
    /// The skin and rest shape a project was opened with, taken up once the object they belong to is the one in hand.
    pub(super) loaded: Option<Arc<SkinStore>>,
    /// The weight view and the weight brush (`skinpaint.rs`).
    pub paint: super::skinpaint::Paint,
    pub(super) bound: Option<Bound>,
    pub(super) job: Option<Job>,
    /// How long the last skin took on the worker, and what it was made of, for the panel and the bench.
    pub bind_ms: Option<f32>,
    /// The joints a pose in hand will have moved when it lands (the history gets them with the clay's step), and what the step is called.
    pending: Option<(Moved, String)>,
    /// What the pose in hand turns (the joint and the turn), so the joints can be drawn where it puts them.
    pub preview: Option<(usize, Quat)>,
    /// A new skin would drop weight painting: the question is up. Once answered, `remake` says what to do (true: keep the painting) and the skin is made.
    pub asking: bool,
    remake: Option<bool>,
    /// The question was answered Cancel for the skin as it stood then, so it isn't asked again until something changes.
    declined: Option<Key>,
    /// The skeleton as it was before an edit still in hand (a joint being dragged, a name being typed, a roll being dragged), and what its
    /// undo step will be called. It goes into the history once nothing is held (`skel_edit_settle`).
    edit: Option<(crate::rig::Snap, &'static str)>,
}

impl SkelState {
    pub fn reset(&mut self) {
        // What was chosen for how it is worked out and shown stays; the joints and the skin go.
        let (blend, params, names) = (self.blend, self.params, self.names);
        let paint = std::mem::take(&mut self.paint);
        *self = SkelState { blend, params, names, paint: paint.keep_choices(), ..SkelState::default() };
    }

    pub fn hold_moved(&mut self, moved: Moved, label: impl Into<String>) {
        self.pending = Some((moved, label.into()));
    }

    pub fn pending_pose(&self) -> Option<&str> {
        self.pending.as_ref().map(|p| p.1.as_str())
    }

    pub fn take_pending(&mut self) -> Option<(Moved, String)> {
        self.pending.take()
    }

    /// Undo or redo of a weight stroke: each point named takes its other words, and the weight view works its numbers out again.
    pub fn carry_out_weights(&mut self, xor: &crate::skeleton::WeightXor, key: Key) {
        if let Some(sw) = &xor.swap {
            // Remake skin taken back (or done again): the skin on either side, with how it was worked out; it fits the joints when they stand where they did.
            let Some(now) = self.bound.as_ref().map(|b| b.epoch) else { return };
            let to = if now == sw.b.epoch { &sw.a } else if now == sw.a.epoch { &sw.b } else { return };
            self.params = to.params;
            let fits = self.skel.shape_hash() == to.joints;
            let key = if fits { (self.skel.shape_rev, self.params.stamp(), key.2, key.3) } else { (u64::MAX, 0, 0, 0) };
            self.bound = Some(Bound { skin: to.skin.clone(), key, rest: to.rest.clone(), epoch: to.epoch, sculpted: to.sculpted.clone(), painted: to.painted.clone() });
            self.paint.stale();
            return;
        }
        // A stroke made on a skin that has since been worked out again has nothing to go back onto.
        let Some(bound) = self.bound.as_mut().filter(|b| b.epoch == xor.epoch) else { return };
        let skin = Arc::make_mut(&mut bound.skin);
        for &(v, x) in &xor.words {
            if let Some(w) = skin.words.get_mut(v as usize * 2..v as usize * 2 + 2) {
                w[0] ^= x[0];
                w[1] ^= x[1];
            }
        }
        self.paint.stale();
    }

    /// Whether no skin from a file is waiting to be taken up (`skel_adopt`), so a missing skin means it has to be made.
    pub fn loaded_pending(&self) -> bool {
        self.loaded.is_none()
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

    pub(super) fn skel_key(&self) -> Key {
        (self.gizmo.skel.skel.shape_rev, self.gizmo.skel.params.stamp(), self.mesh.pos.len(), Arc::as_ptr(&self.mesh.tris) as usize)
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
        // A skin worked out afresh drops what the weight brush did: ask first, and say it can be taken back.
        let painted = self.gizmo.skel.bound.as_ref().is_some_and(|b| b.is_painted());
        let mut keep = None;
        if painted {
            let Some(k) = self.gizmo.skel.remake.take() else {
                self.gizmo.skel.asking = self.gizmo.skel.declined != Some(self.skel_key());
                return;
            };
            if k && let Some(b) = self.gizmo.skel.bound.as_ref() {
                keep = Some((b.skin.clone(), b.painted.clone(), segments.len()));
            }
        }
        self.gizmo.skel.asking = false;
        let key = self.skel_key();
        let job = SkinJob::with(&self.mesh, segments, self.gizmo.skel.params);
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let started = Instant::now();
            let skin = compute_skin(&job);
            let _ = tx.send((skin, job.pos, started.elapsed().as_secs_f32() * 1000.0));
        });
        self.gizmo.skel.job = Some(Job { rx, key, keep });
        self.files.say("Working out how the clay follows the bones...");
    }

    /// Every frame: takes the skin when the worker has it.
    pub(super) fn skel_poll(&mut self, ctx: &egui::Context) {
        self.skel_adopt();
        self.skel_ask(ctx);
        let Some(job) = &self.gizmo.skel.job else { return };
        match job.rx.try_recv() {
            Ok((mut skin, pos, ms)) => {
                let key = job.key;
                let keep = job.keep.clone();
                self.gizmo.skel.job = None;
                if key == self.skel_key() {
                    // What was painted goes back on, point by point, when the bones are the same ones (a skin of other bones means nothing to a number).
                    let n = self.mesh.pos.len();
                    let mut painted = Arc::new(Vec::new());
                    let mut kept = 0usize;
                    if let Some((old, bits, _)) = keep.filter(|(old, _, bones)| old.words.len() == skin.words.len() && *bones == self.gizmo.skel.skel.segments().len()) {
                        for v in 0..n {
                            if bits.get(v / 64).is_some_and(|w| w >> (v % 64) & 1 != 0) {
                                skin.words[v * 2..v * 2 + 2].copy_from_slice(&old.words[v * 2..v * 2 + 2]);
                                kept += 1;
                            }
                        }
                        painted = bits;
                    }
                    let before = self.gizmo.skel.bound.as_ref().filter(|b| b.is_painted()).map(|b| b.state(self.gizmo.skel.params, self.gizmo.skel.skel.shape_hash()));
                    let bound = Bound::new(Arc::new(skin), key, Arc::new(pos), Some(Arc::new(vec![0; n.div_ceil(64)])), painted);
                    self.gizmo.skel.skel.set_rest();
                    if let Some(a) = before {
                        // The old skin is held by the history, so Ctrl+Z gives the painting back.
                        let b = bound.state(self.gizmo.skel.params, self.gizmo.skel.skel.shape_hash());
                        self.history.push_weights(WeightXor { epoch: a.epoch, words: Vec::new(), swap: Some(Arc::new(SkinSwap { a, b })) }, "Remake skin");
                    }
                    self.gizmo.skel.bound = Some(bound);
                    self.gizmo.skel.paint.stale();
                    self.gizmo.skel.bind_ms = Some(ms);
                    self.files.changed();
                    let said = if kept > 0 { format!(" Your weight painting ({kept} points) is kept." ) } else { String::new() };
                    self.files.say(format!("The skin is ready ({ms:.0} ms).{said} Turn a joint with its rings."));
                } else {
                    self.files.say("The model or the joints changed while the skin was made. Turn a joint again to make it afresh.");
                }
                ctx.request_repaint();
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(60)),
            Err(_) => self.gizmo.skel.job = None,
        }
    }

    /// The question Remake skin asks when it would drop weight painting: keep it (laid over the new skin), drop it, or leave things as they are.
    fn skel_ask(&mut self, ctx: &egui::Context) {
        if !self.gizmo.skel.asking {
            return;
        }
        let mut answer = None;
        crate::modal::Modal::new("Make the skin again?").show(ctx, |ui| {
            ui.set_max_width(340.0);
            ui.label("You've painted weights on this skin. A new skin would replace them with the ones worked out from the joints.");
            ui.label("Keeping them lays what you painted over the new skin, point by point (it only fits when the joints are the same bones). Either way, Ctrl+Z gives the old skin back.");
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("Make it again, keep my painting").clicked() {
                    answer = Some(Some(true));
                }
                if ui.button("Drop my painting").clicked() {
                    answer = Some(Some(false));
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(None);
                }
            });
        });
        match answer {
            Some(Some(keep)) => {
                self.gizmo.skel.remake = Some(keep);
                self.skel_bind();
            }
            Some(None) => {
                self.gizmo.skel.asking = false;
                self.gizmo.skel.declined = Some(self.skel_key());
            }
            None => {}
        }
    }

    /// A project was opened with a skin: it is taken up (with the rest shape it was saved with) once the skeleton's object is the one in hand and has
    /// the points it was made for, and dropped when it hasn't.
    fn skel_adopt(&mut self) {
        if self.gizmo.skel.loaded.is_none() || !self.skel_mine() || self.gizmo.skel.skel.is_empty() {
            return;
        }
        let Some(store) = self.gizmo.skel.loaded.take() else { return };
        let n = self.mesh.pos.len();
        if store.skin.words.len() != n * 2 {
            self.files.say("The skin saved with this project doesn't fit the model any more, so it will be made afresh when you first turn a joint.");
            return;
        }
        // Saved only when the joints were posed; otherwise the shape as it stands is the rest.
        // Then nothing has been sculpted since, either; when they were posed, the marks saved with them say which points were (none saved: all of them).
        let (rest, sculpted) = if store.rest.len() == n {
            (store.rest.clone(), Some(store.sculpted.clone()).filter(|b| b.len() == n.div_ceil(64)))
        } else {
            (Arc::new(self.mesh.pos.clone()), Some(Arc::new(vec![0; n.div_ceil(64)])))
        };
        let key = self.skel_key();
        self.gizmo.skel.bound = Some(Bound::new(store.skin.clone(), key, rest, sculpted, store.painted.clone()));
        self.gizmo.skel.paint.stale();
    }

    /// Points something other than a pose by bones has moved: Rest pose keeps what was done to them.
    pub(super) fn skel_sculpted(&mut self, verts: &[u32]) {
        let Some(b) = self.gizmo.skel.bound.as_mut() else { return };
        let bits = Arc::make_mut(&mut b.sculpted);
        for &v in verts {
            if let Some(w) = bits.get_mut(v as usize / 64) {
                *w |= 1 << (v % 64);
            }
        }
    }

    /// The skin as it stands, to be held with a project, with the rest shape when the joints are away from their rest.
    pub(super) fn skel_store(&self) -> Option<Arc<SkinStore>> {
        let b = self.gizmo.skel.bound.as_ref().filter(|b| b.key == self.skel_key())?;
        let posed = self.gizmo.skel.skel.posed();
        let (rest, sculpted) = if posed { (b.rest.clone(), b.sculpted.clone()) } else { (Arc::new(Vec::new()), Arc::new(Vec::new())) };
        Some(Arc::new(SkinStore { skin: b.skin.clone(), rest, sculpted, painted: b.painted.clone() }))
    }

    /// The rig as it stands (the skeleton, its object and its skin), for the history step that Rig it, Remove rig and undo of them keep.
    pub(super) fn rig_snap(&self) -> crate::rig::Snap {
        let s = &self.gizmo.skel;
        crate::rig::Snap { skel: s.skel.clone(), owner: s.owner, skin: s.bound.as_ref().map(|b| (b.skin.clone(), b.rest.clone())) }
    }

    /// A joint edit begins: the skeleton as it stands is kept for its undo step. Only the first of a run is kept, so a drag or a name typed is one step.
    fn skel_edit_begin(&mut self, label: &'static str) {
        if self.gizmo.skel.edit.is_none() {
            self.gizmo.skel.edit = Some((self.rig_snap(), label));
        }
    }

    /// Once a frame, before the scene's undo looks for new steps: an edit in hand becomes its step once nothing is held.
    pub(super) fn skel_edit_settle(&mut self, ctx: &egui::Context) {
        if self.gizmo.skel.edit.is_none() || self.gizmo.skel.drag.is_some() || ctx.input(|i| i.pointer.any_down()) || ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        if let Some((before, label)) = self.gizmo.skel.edit.take() {
            self.skel_push(before, label);
        }
    }

    /// One undo step for an edit of the joints, with the skeleton as it was before (nothing when the edit changed nothing).
    fn skel_push(&mut self, before: crate::rig::Snap, label: &str) {
        let s = &self.gizmo.skel;
        if before.skel.joints == s.skel.joints && before.skel.mirror == s.skel.mirror && before.owner == s.owner {
            return;
        }
        self.history.push_rig(before, label);
    }

    /// Puts a rig in the window's place and hands back the one it replaced (undo and redo of Rig it swap the two). A skin that was being worked out is let go.
    pub(super) fn rig_swap(&mut self, snap: crate::rig::Snap) -> crate::rig::Snap {
        let was = self.rig_snap();
        let s = &mut self.gizmo.skel;
        s.job = None;
        s.drag = None;
        s.edit = None;
        s.skel = snap.skel;
        s.skel.selected = s.skel.selected.filter(|&j| j < s.skel.joints.len());
        s.owner = snap.owner;
        s.bound = None;
        s.loaded = None;
        s.preview = None;
        s.pending = None;
        s.paint.stale();
        let key = self.skel_key();
        if let Some((skin, rest)) = snap.skin {
            self.gizmo.skel.bound = Some(Bound::new(skin, key, rest, None, Arc::new(Vec::new())));
        }
        was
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
        if self.gizmo.skel.hanging {
            self.gizmo.skel.hanging = false;
            let (Some((_, k)), Some(j)) = (best, self.gizmo.skel.skel.selected) else {
                self.files.say("Nothing hung: press a joint's dot to hang the lit joint from it");
                return best.is_some();
            };
            let before = self.rig_snap();
            let parent = (k != j).then_some(k);
            if self.gizmo.skel.skel.reparent(j, parent) {
                self.skel_push(before, "Hang joint");
                self.files.changed();
            } else {
                self.files.say("It can't hang from a joint below it: that would make a loop");
            }
            return true;
        }
        if let Some((_, k)) = best {
            self.gizmo.skel.skel.selected = Some(k);
            if !self.gizmo.skel.paint.on() && !self.gizmo_blocked_for_skeleton() {
                // Held, it drags the joint: it goes to the middle of the clay under the pointer, as a click would put it.
                let s = &self.gizmo.skel.skel;
                let mut from = vec![(k, s.joints[k].pos)];
                if let Some(t) = s.joints[k].twin.filter(|_| s.mirror) {
                    from.push((t, s.joints[t].pos));
                }
                self.gizmo.skel.drag = Some(JointDrag { joint: k, from, moved: false, start: p });
            }
            return true;
        }
        if self.gizmo.skel.paint.on() {
            return self.skel_paint_press(rect, p);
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
        let before = self.rig_snap();
        match self.gizmo.skel.skel.add(at, sel, eps) {
            Some(_) => {
                self.gizmo.skel.owner = Some(self.objs.current().id);
                self.skel_push(before, "Add joint");
                self.files.changed();
            }
            None => self.files.say(format!("That's as many bones as the card can pose ({}). Take a joint out first.", crate::pose::MAX_BONES)),
        }
        true
    }

    /// Every frame with the gizmo on: carries a joint's drag along (the joint follows the pointer to the middle of the clay under it), and lets it go.
    pub(super) fn skel_drag_frame(&mut self, ctx: &egui::Context, rect: Rect) {
        self.skel_paint_frame(ctx, rect);
        let Some(mut d) = self.gizmo.skel.drag.take() else { return };
        let (down, pos, escape) = ctx.input(|i| (i.pointer.button_down(egui::PointerButton::Primary), i.pointer.latest_pos(), i.key_pressed(egui::Key::Escape)));
        if escape || !self.skel_shown() {
            let s = &mut self.gizmo.skel.skel;
            if d.moved {
                for &(k, p) in &d.from {
                    s.joints[k].pos = p;
                    s.joints[k].rest = p;
                }
                s.shape_rev += 1;
            }
            return;
        }
        if let Some(p) = pos {
            if !d.moved && (p - d.start).length() > 4.0 {
                if self.gizmo.skel.skel.posed() {
                    self.files.say("A joint can't be moved while the model is posed. Press Rest pose first, then drag it.");
                    return;
                }
                d.moved = true;
                self.skel_edit_begin("Move joint");
            }
            if d.moved && !self.skel_holding() {
                let (o, dir) = self.ray(rect, p);
                if let Some(at) = middle_under(&self.mesh, o, dir)
                    && self.gizmo.skel.skel.move_joint(d.joint, at)
                {
                    ctx.request_repaint();
                }
            }
        }
        if down {
            self.gizmo.skel.drag = Some(d);
            ctx.request_repaint();
        } else if d.moved {
            self.files.changed();
        }
    }

    /// Whether a pose is in hand or going into the mesh (a joint can't be moved then).
    fn skel_holding(&self) -> bool {
        self.gizmo.posing()
    }

    pub(super) fn gizmo_blocked_for_skeleton(&mut self) -> bool {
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
        let sculpted = self.gizmo.skel.bound.as_ref().map(|b| b.sculpted.clone()).unwrap_or_default();
        let Some(mut session) = Session::begin_rest(&self.mesh, skin, rest, sculpted, mats, self.gizmo.skel.blend) else {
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
        for w in std::mem::take(&mut self.dirty.weights) {
            let key = self.skel_key();
            self.gizmo.skel.carry_out_weights(&w, key);
            self.files.changed();
        }
    }

    /// Undo and redo of Rig it and Remove rig: the skeleton and skin on the step's side swap with the window's. `bringing` picks the ones that bring a skeleton in
    /// (the others take it away); the two calls either side of `carry_out_skeleton` keep a rig and the poses after it in their order.
    pub(super) fn carry_out_rig(&mut self, bringing: bool) {
        let (now, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.dirty.rig).into_iter().partition(|e| e.0.lock().ok().and_then(|g| g.as_ref().map(|s| !s.skel.is_empty())).unwrap_or(false) == bringing);
        self.dirty.rig = later;
        for e in now {
            let other = e.0.lock().ok().and_then(|mut g| g.take());
            if let Some(other) = other {
                let was = self.rig_swap(other);
                if let Ok(mut g) = e.0.lock() {
                    *g = Some(was);
                }
            }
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
        let mut props = s.skel.props(place);
        // The skin goes with the project only while it is the active object's and fits (the one in hand is the one the points are of).
        props.skin = if self.objs.current().id == owner { self.skel_store() } else { s.loaded.clone() };
        Some(props)
    }

    /// A project was opened: its skeleton (if any) belongs to the object it was saved with.
    pub(super) fn skeleton_loaded(&mut self, props: Option<crate::skeleton::Props>) {
        self.gizmo.skel.reset();
        if let Some(p) = props.filter(|p| !p.joints.is_empty()) {
            let at = p.object.min(self.objs.list.len().saturating_sub(1));
            self.gizmo.skel.owner = self.objs.list.get(at).map(|o| o.id);
            self.gizmo.skel.skel = Skeleton::from_props(&p);
            self.gizmo.skel.loaded = p.skin.clone();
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
        if std::env::var_os("BARRO_JOINT_LOG").is_some() {
            let line = skel.joints.iter().enumerate().map(|(k, j)| to(j.pos).map_or(format!("{k}:-"), |p| format!("{k}:{:.0},{:.0}", p.x, p.y))).collect::<Vec<_>>().join(" ");
            if *self.gizmo.skel.logged.borrow() != line {
                eprintln!("JOINTS {line}");
                *self.gizmo.skel.logged.borrow_mut() = line;
            }
        }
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
            if on || self.gizmo.skel.names {
                let name = skel.auto_name(k);
                let at = c + egui::vec2(10.0, -9.0);
                let galley = painter.layout_no_wrap(name, theme::medium(12.0), Color32::WHITE);
                painter.rect_filled(Rect::from_min_size(at - egui::vec2(3.0, 1.0), galley.size() + egui::vec2(6.0, 2.0)), 3.0, Color32::from_black_alpha(160));
                painter.galley(at, galley, Color32::WHITE);
            }
        }
        if self.gizmo.skel.adding {
            painter.text(space.rect.center_top() + egui::vec2(0.0, 36.0), egui::Align2::CENTER_CENTER, "Click the model to put a joint in the middle of it (it joins the lit joint)", theme::medium(13.0), pal().accent_soft_text);
        }
    }

    /// The weight view and brush's controls.
    fn skel_weights_panel(&mut self, ui: &mut egui::Ui) {
        let mine = self.skel_mine();
        let ready = self.skel_ready().is_some();
        ui.horizontal(|ui| {
            let r = ui.checkbox(&mut self.gizmo.skel.paint.view, "Show weights").on_hover_text("Tint the clay by how much of one bone each point follows: blue none, red all. Without the brush it is the bone under the pointer; with it, the lit joint's");
            if r.changed() && self.gizmo.skel.paint.view && !ready && mine {
                self.skel_bind();
            }
            ui.add_enabled_ui(self.gizmo.skel.paint.view, |ui| {
                ui.checkbox(&mut self.gizmo.skel.paint.brush, "Brush").on_hover_text("Press and drag on the clay to give the lit joint's bone more of each point it passes over (Take away turns it round). The other bones give way, along the surface");
            });
        });
        if self.gizmo.skel.paint.on() {
            ui.horizontal(|ui| {
                let remove = &mut self.gizmo.skel.paint.remove;
                ui.selectable_value(remove, false, "Add");
                ui.selectable_value(remove, true, "Take away");
                ui.label("Size");
                ui.add(egui::DragValue::new(&mut self.gizmo.skel.paint.radius).range(6.0..=200.0).speed(0.5).suffix(" pt")).on_hover_text("The brush's radius in points of the view");
                ui.label("Strength");
                ui.add(egui::DragValue::new(&mut self.gizmo.skel.paint.strength).range(0.02..=1.0).speed(0.005).fixed_decimals(2)).on_hover_text("How much of a share one dab moves at the brush's middle");
            });
            ui.horizontal(|ui| {
                ui.label("Bone");
                let names: Vec<(usize, String)> = self.gizmo.skel.skel.bone_joints().into_iter().map(|j| (j, self.gizmo.skel.skel.auto_name(j))).collect();
                let lit = self.gizmo.skel.skel.selected;
                let shown = lit.and_then(|j| names.iter().find(|n| n.0 == j)).map_or("(light a joint)".to_string(), |n| n.1.clone());
                egui::ComboBox::from_id_salt("weight bone").selected_text(shown).width(150.0).show_ui(ui, |ui| {
                    for (j, name) in &names {
                        if ui.selectable_label(lit == Some(*j), name).clicked() {
                            self.gizmo.skel.skel.selected = Some(*j);
                        }
                    }
                });
            });
        } else if self.gizmo.skel.paint.view {
            ui.label(egui::RichText::new(if ready { "Move the pointer over the clay: it shows the bone there." } else { "Working out the skin..." }).font(theme::medium(11.0)).color(pal().text_3));
        }
    }

    /// The lit joint's name and roll.
    fn skel_joint_panel(&mut self, ui: &mut egui::Ui) {
        let Some(j) = self.gizmo.skel.skel.selected.filter(|&j| j < self.gizmo.skel.skel.joints.len()) else {
            ui.label(egui::RichText::new("Click a joint to light it. Drag a lit or unlit joint to move it (it goes to the middle of the clay under the pointer).").font(theme::medium(11.0)).color(pal().text_3));
            return;
        };
        let auto = {
            let mut s = self.gizmo.skel.skel.clone();
            s.joints[j].name.clear();
            s.auto_name(j)
        };
        let mut name = self.gizmo.skel.skel.joints[j].name.clone();
        ui.horizontal(|ui| {
            ui.label("Name");
            let r = ui.add(egui::TextEdit::singleline(&mut name).hint_text(auto).desired_width(150.0)).on_hover_text("What this joint is called. Left empty it is named from where it sits (shoulder.L, knee.R); with Mirror on the twin gets the other side's name");
            if r.changed() {
                self.skel_edit_begin("Rename joint");
                self.gizmo.skel.skel.rename(j, &name);
                self.files.changed();
            }
            let mut deg = self.gizmo.skel.skel.joints[j].roll.to_degrees();
            ui.label("Roll");
            if ui.add(egui::DragValue::new(&mut deg).speed(0.5).range(-180.0..=180.0).suffix("\u{b0}")).on_hover_text("Turns the joint's own frame about its bone: with Local on, its rings stand in that frame").changed() {
                self.skel_edit_begin("Roll joint");
                self.gizmo.skel.skel.set_roll(j, deg.to_radians());
                self.files.changed();
            }
        });
        ui.label(egui::RichText::new("Drag a joint to move it, and Local puts its rings along its bone. Moving needs the rest pose.").font(theme::medium(11.0)).color(pal().text_3));
    }

    /// The skeleton's controls, in the gizmo's panel.
    pub(super) fn skel_panel(&mut self, ui: &mut egui::Ui) {
        let mine = self.skel_mine();
        let (joints, bones) = (self.gizmo.skel.skel.joints.len(), self.gizmo.skel.skel.bone_joints().len());
        ui.horizontal_wrapped(|ui| {
            let r = ui.selectable_label(self.gizmo.skel.adding, "Add joints").on_hover_text("Click the model to put a joint in the middle of the clay under the click (found by a ray through to the far side). It joins the lit joint with a bone; click a joint to carry on from it");
            if r.clicked() {
                self.gizmo.skel.adding = !self.gizmo.skel.adding;
                self.gizmo.skel.hanging = false;
            }
            if ui.add_enabled(self.gizmo.skel.skel.selected.is_some(), egui::Button::new("New chain")).on_hover_text("Let go of the lit joint, so the next one starts a chain of its own").clicked() {
                self.gizmo.skel.skel.selected = None;
            }
            let lit = self.gizmo.skel.skel.selected;
            let r = ui.add_enabled(lit.is_some() && mine, egui::Button::selectable(self.gizmo.skel.hanging, "Hang from...")).on_hover_text("Then press another joint: the lit one hangs from it (its twin from that one's twin, with Mirror on). Press the lit joint itself to let it hang from nothing").on_disabled_hover_text("Press a joint first");
            if r.clicked() {
                self.gizmo.skel.hanging = !self.gizmo.skel.hanging;
                self.gizmo.skel.adding = false;
            }
            let posed = self.gizmo.skel.skel.posed();
            let can_split = mine && !posed && lit.is_some_and(|j| self.gizmo.skel.skel.joints[j].parent.is_some());
            if ui.add_enabled(can_split, egui::Button::new("Split bone")).on_hover_text("Put a joint in halfway along the lit joint's bone, so it bends there too").on_disabled_hover_text(if posed { "Press Rest pose first" } else { "Press a joint that has a bone (not a root)" }).clicked()
                && let Some(j) = lit
            {
                let before = self.rig_snap();
                if self.gizmo.skel.skel.split(j).is_some() {
                    self.skel_push(before, "Split bone");
                    self.files.changed();
                } else {
                    self.files.say(format!("That's as many bones as the card can pose ({}). Take a joint out first.", crate::pose::MAX_BONES));
                }
            }
        });
        ui.horizontal(|ui| {
            if ui.add_enabled(self.gizmo.skel.skel.selected.is_some() && mine, egui::Button::new("Take out")).on_hover_text("Take the lit joint out (and its twin, with Mirror on); the joints below it join the one above").clicked()
                && let Some(j) = self.gizmo.skel.skel.selected
            {
                let before = self.rig_snap();
                self.gizmo.skel.skel.remove(j);
                self.skel_push(before, "Take joint out");
                self.files.changed();
            }
        });
        ui.horizontal(|ui| {
            let mut mirror = self.gizmo.skel.skel.mirror;
            if ui.checkbox(&mut mirror, "Mirror").on_hover_text("A joint left of the middle gets a twin on the right, and turning one turns the other the mirror way (across X)").changed() {
                let before = self.rig_snap();
                self.gizmo.skel.skel.mirror = mirror;
                self.gizmo.skel.skel.shape_rev += 1;
                self.skel_push(before, if mirror { "Mirror on" } else { "Mirror off" });
            }
            let posed = self.gizmo.skel.skel.posed();
            if ui.add_enabled(posed && mine, egui::Button::new("Rest pose")).on_hover_text("Put every joint, and the clay it moved, back as they were when the skin was made (one undo step)").clicked() {
                self.skel_rest();
            }
            if ui.add_enabled(joints > 0, egui::Button::new("Clear")).on_hover_text("Take the whole skeleton away (the clay stays as posed)").clicked() {
                let before = self.rig_snap();
                self.gizmo.skel.reset();
                self.skel_push(before, "Clear skeleton");
                self.files.changed();
            }
        });
        ui.horizontal(|ui| {
            let mut dual = self.gizmo.skel.blend == Blend::Dual;
            if ui.checkbox(&mut dual, "Keep volume").on_hover_text("Blend the bones' turns as dual quaternions: a raised arm doesn't pinch the chest or shrink the shoulder. Off is linear blend skinning (the matrices averaged), which does").changed() {
                self.gizmo.skel.blend = if dual { Blend::Dual } else { Blend::Linear };
            }
            ui.checkbox(&mut self.gizmo.skel.names, "Names").on_hover_text("Write each joint's name beside it");
        });
        let mut remake = false;
        egui::CollapsingHeader::new(egui::RichText::new("Skin").font(theme::medium(12.0)).color(pal().text_2)).default_open(false).show(ui, |ui| {
            let p = &mut self.gizmo.skel.params;
            ui.horizontal(|ui| {
                remake |= ui.checkbox(&mut p.geodesic, "Along the surface").on_hover_text("Measure how far each point is from a bone along the clay, not through the air, so a hand held against a thigh doesn't take the thigh's weight, with face sets or without").changed();
            });
            ui.horizontal(|ui| {
                ui.label("Smooth");
                let mut s = p.smooth as u32;
                remake |= ui.add(egui::Slider::new(&mut s, 0..=8)).on_hover_text("How many times each point's shares are averaged with its neighbours' (0 leaves them as measured)").changed();
                p.smooth = s as u8;
            });
            ui.horizontal(|ui| {
                ui.label("Blend");
                remake |= ui.add(egui::Slider::new(&mut p.blend, 0.05..=0.8).fixed_decimals(2)).on_hover_text("How wide the blend between two bones is, as a share of the clay's thickness: small is a tight hinge, large is soft").changed();
            });
            ui.horizontal(|ui| {
                if ui.add_enabled(joints > 0 && mine, egui::Button::new("Remake skin")).on_hover_text("Work the skin out again. If you have painted weights it asks first whether to keep them; Ctrl+Z gives the old skin back").clicked() {
                    remake = true;
                }
            });
        });
        if remake && joints > 0 && mine {
            self.gizmo.skel.skel.shape_rev += 1;
            if !self.gizmo.posing() {
                self.skel_bind();
            }
        }
        egui::CollapsingHeader::new(egui::RichText::new("Weights").font(theme::medium(12.0)).color(pal().text_2)).default_open(false).show(ui, |ui| self.skel_weights_panel(ui));
        egui::CollapsingHeader::new(egui::RichText::new("Joint").font(theme::medium(12.0)).color(pal().text_2)).default_open(false).show(ui, |ui| self.skel_joint_panel(ui));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn state(epoch: u64, word: u32, params: SkinParams, joints: u64) -> SkinState {
        SkinState { epoch, skin: Arc::new(Skin { words: vec![word; 4] }), rest: Arc::new(vec![Vec3::ZERO; 2]), sculpted: Arc::new(vec![0]), painted: Arc::new(vec![if epoch == 1 { 3 } else { 0 }]), params, joints }
    }

    #[test]
    fn taking_back_remake_skin_brings_the_painted_skin_and_its_settings_back_and_redo_the_new_one() {
        let mut s = SkelState::default();
        s.skel.add(Vec3::ZERO, None, 0.01);
        let (old, new) = (SkinParams { smooth: 1, ..SkinParams::default() }, SkinParams { smooth: 5, ..SkinParams::default() });
        let hash = s.skel.shape_hash();
        let swap = Arc::new(SkinSwap { a: state(1, 7, old, hash), b: state(2, 9, new, hash) });
        let xor = WeightXor { epoch: 1, words: Vec::new(), swap: Some(swap.clone()) };
        s.params = new;
        let b = &swap.b;
        s.bound = Some(Bound { skin: b.skin.clone(), key: (0, 0, 2, 0), rest: b.rest.clone(), epoch: 2, sculpted: b.sculpted.clone(), painted: b.painted.clone() });
        s.carry_out_weights(&xor, (0, 0, 2, 5));
        let got = s.bound.as_ref().unwrap();
        assert_eq!((got.epoch, got.skin.words[0], got.is_painted(), s.params.smooth), (1, 7, true, 1), "undo: the painted skin and how it was made");
        assert_eq!(got.key, (s.skel.shape_rev, old.stamp(), 2, 5), "and it fits the joints, which haven't moved");
        s.carry_out_weights(&xor, (0, 0, 2, 5));
        let got = s.bound.as_ref().unwrap();
        assert_eq!((got.epoch, got.skin.words[0], got.is_painted(), s.params.smooth), (2, 9, false, 5), "redo: the new one");
        // Joints moved since: the skin comes back but is known not to fit, so it isn't posed with.
        s.skel.joints[0].rest = Vec3::X;
        s.carry_out_weights(&xor, (0, 0, 2, 5));
        assert_eq!(s.bound.as_ref().unwrap().key.0, u64::MAX);
    }
}
