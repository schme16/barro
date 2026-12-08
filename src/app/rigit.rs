//! Rigging that explains itself: the Rig tool, its panel and its menu. **Rig it** reads the shape (a person, a four-legged animal, a bird, something
//! else), puts every joint in with no clicks and skins it; a shape it can't read gets the guided way (click the head, a hand, a foot). Then you pose by
//! grabbing the model itself: a hand, a foot or the head and drag, the hips to carry the body with its feet planted. Bones stay hidden unless asked for.
//! The maths is `rig.rs` (what it is, where the joints go), `rigik.rs` (what a drag does) and `rigpose.rs` (the pose library); the skin and the clay
//! are the skeleton's own (`skeleton.rs`, `pose.rs`), so a pose is one undo step and the card poses the clay while the pointer is down.

use crate::theme::Menus as _;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;

use egui::{Align2, Color32, Context, Pos2, Rect, RichText, Stroke};
use glam::Vec3;

use super::BarroApp;
use crate::brush::Tool;
use crate::gizmo::Space;
use crate::pose::{Deform, Session};
use crate::rig::{Kind, Probe, Structure, classify, place, place_from_clicks};
use crate::rigik::{Grab, Input};
use crate::rigpose::{Pose, library};
use crate::skeleton::Skeleton;
use crate::theme::{self, pal};

/// How close to a joint, in points of the view, a press has to be to take it while the bones are showing.
const GRAB: f32 = 14.0;

/// What the guided way asks for, in order.
const ASKS: [(&str, &str); 3] = [("Click the head", "Head"), ("Click a hand", "Hand"), ("Click a foot", "Foot")];

/// A drag in progress.
struct Dragging {
    grab: Grab,
    st: Structure,
    /// The pose when the pointer went down, and the pose now.
    start: Skeleton,
    now: Skeleton,
    /// Where on the clay the pointer took hold, in the object's space, and the plane through it facing the view that the pointer moves it in.
    anchor: Vec3,
    label: String,
    moved: bool,
}

/// What is under the pointer when nothing is held: the part that would be taken.
struct Hover {
    label: String,
    /// The joint to ring, in the object's space.
    at: Vec3,
}

/// The guided way: the clicks so far (in the object's space).
struct Guided {
    clicks: Vec<Vec3>,
}

/// A rigged model on its way to a file.
struct Export {
    rx: Receiver<Result<std::path::PathBuf, String>>,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct Saved {
    /// The first-use hint has been followed once, so it no longer shows.
    seen: bool,
    poses: Vec<Pose>,
}

#[derive(Default)]
pub struct RigUi {
    /// Draw the skeleton over the model (off: nobody needs to see bones to pose).
    pub bones: bool,
    guided: Option<Guided>,
    drag: Option<Dragging>,
    hover: Option<Hover>,
    /// What there was before Rig it, until the skin is made and the step goes into the history.
    pending: Option<(crate::rig::Snap, &'static str)>,
    saved: Saved,
    loaded: bool,
    name: String,
    pick: Option<Receiver<Option<std::path::PathBuf>>>,
    export_data: Option<ExportData>,
    export: Option<Export>,
    /// How long placing the joints took, and how long the skin did on its worker, for the bench and the status line.
    pub placed_ms: Option<f32>,
    asked: Option<Instant>,
    /// Why the last Rig it did not go through, or what it took the model for.
    pub note: Option<String>,
    /// For the captures and the bench: `BARRO_RIGIT=1` presses Rig it once the window has settled, `BARRO_RIGPOSE=Sit` then lays that library pose, `BARRO_RIGBONES=1` shows the bones.
    auto: Option<Auto>,
}

struct Auto {
    frames: u32,
    rigit: bool,
    pose: Option<String>,
}

struct ExportData {
    name: String,
    pos: Vec<Vec3>,
    tris: Arc<Vec<[u32; 3]>>,
    words: Arc<crate::pose::Skin>,
    skel: Skeleton,
    scale: f32,
    /// The model's sculpt layers, to go out as morph targets on the rig (`io::morph`); carried to the world on the worker.
    layers: Option<crate::io::morph::Source>,
}

fn config_file() -> Option<std::path::PathBuf> {
    crate::update::config_dir().map(|d| d.join("rig.json"))
}

impl RigUi {
    fn load(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        if let Some(text) = config_file().and_then(|f| std::fs::read_to_string(f).ok())
            && let Ok(saved) = serde_json::from_str::<Saved>(&text)
        {
            self.saved = saved;
        }
    }

    fn save(&self) {
        let Some(path) = config_file() else { return };
        if let Err(e) = crate::io::atomic::write(&path, false, |w| serde_json::to_writer_pretty(w, &self.saved).map_err(Into::into)) {
            log::warn!("couldn't save the rig settings: {e:#}");
        }
    }
}

/// What Rig it can be told a model is, with no reading of its shape: the button, and what it makes.
const PRESETS: [(Kind, &str, &str); 5] = [
    (Kind::Human, "Person", "Two legs, two arms, a spine and a head"),
    (Kind::FourLegged, "Four legs", "A dog, a cat or a horse: four legs, a spine, a head and a tail"),
    (Kind::Bird, "Bird", "Two legs, two wings and a head"),
    (Kind::Long, "Snake or worm", "A chain down the middle of a long body, however it curls: also an eel, a fish or a tentacle"),
    (Kind::ManyLimbs, "Spider or octopus", "A joint in the body and a chain down every limb: also an insect, a crab, a starfish or a hand"),
];

/// How a rig of this kind is posed, in a sentence.
fn how_to_pose(kind: Kind) -> &'static str {
    match kind {
        Kind::Long => "Drag the body anywhere along it to curl it there; the body behind stays put.",
        Kind::ManyLimbs => "Drag a limb anywhere along it to bend it there; the body and the other limbs stay put.",
        Kind::Other => "Drag along the spine to bend it.",
        Kind::None => "Drag a bone and the one above it bends after it, as an arm would.",
        _ => "Drag a hand, a foot or the head to pose it. Drag the hips to move the body.",
    }
}

/// What a grab is called in the history.
fn step_name(g: &Grab, st: &Structure) -> String {
    match g {
        Grab::Limb(i) => format!("Pose {}", st.limbs[*i].plain().to_lowercase()),
        Grab::Head => "Turn head".to_string(),
        Grab::Lean => "Lean".to_string(),
        Grab::Body => "Move body".to_string(),
        Grab::Chain(_) => match st.kind {
            Kind::Other => "Bend spine",
            Kind::Long => "Bend body",
            Kind::None => "Pose bones",
            Kind::ManyLimbs => "Pose limb",
            _ => "Pose tail",
        }
        .to_string(),
    }
}

impl BarroApp {
    /// Whether the model has a rig of Rig it's making (or one with roles in it): the skeleton is this object's and has what grabbing needs.
    pub(super) fn rigged(&self) -> bool {
        let s = &self.gizmo.skel;
        !s.skel.is_empty() && self.skel_mine()
    }

    /// Why the rig can't be posed right now, in words, or `None` when it can.
    fn rig_why_not(&mut self) -> Option<&'static str> {
        if self.history.busy() || self.swapping() {
            return Some("Wait a moment: the last step is still going in");
        }
        if self.rig.drag.is_some() || self.gizmo.posing() {
            return Some("Let go of the pose first");
        }
        if !self.editable() {
            return Some("This object can't be changed right now (it is locked, hidden or turned off)");
        }
        None
    }

    // -- Rig it ---------------------------------------------------------------------------------------------------------------

    /// **Rig it**: reads the shape and puts the skeleton in, or starts the guided way when it can't tell what it is.
    pub(super) fn rig_it(&mut self, ctx: &Context) {
        self.rig_it_as(ctx, None);
    }

    /// Rig it, as what it looks like (`None`) or as a kind chosen from the presets, which skips reading the shape.
    fn rig_it_as(&mut self, ctx: &Context, want: Option<Kind>) {
        self.tool = Tool::Rig;
        if let Some(why) = self.rig_why_not() {
            self.files.say(why);
            return;
        }
        if self.gizmo.skel.working() || self.rig.pending.is_some() {
            return;
        }
        if self.rigged() && self.gizmo.skel.skel.posed() {
            self.files.say("Press Rest first: Rig it reads the shape standing at rest");
            return;
        }
        let started = Instant::now();
        let probe = Probe::of(&self.mesh);
        let sampled = started.elapsed().as_secs_f32() * 1000.0;
        let kind = want.unwrap_or_else(|| classify(&probe, &self.mesh));
        let skel = if kind == Kind::Other { None } else { place(&self.mesh, &probe, kind) };
        log::info!("Rig it: sampled {} points in {:.1} ms, read and placed in {:.1} ms more", probe.pts.len(), sampled, started.elapsed().as_secs_f32() * 1000.0 - sampled);
        match skel {
            Some(skel) => {
                self.rig.placed_ms = Some(started.elapsed().as_secs_f32() * 1000.0);
                self.rig.asked = Some(started);
                self.rig.note = Some(format!("Rigged as {}. {}", kind.label(), how_to_pose(kind)));
                self.rig_install(ctx, skel, "Rig it");
            }
            None if want.is_some() => {
                self.files.say(format!("This shape doesn't fit {}: try another, Place in three clicks, or Put joints in yourself", kind.label()));
            }
            None => {
                self.rig.guided = Some(Guided { clicks: Vec::new() });
                self.rig.note = Some("I can't tell what this is from its shape. Click its head, a hand and a foot, and I'll place the rest.".to_string());
                self.files.say("I can't tell what this is from its shape: click its head, a hand and a foot");
            }
        }
        ctx.request_repaint();
    }

    /// Puts a freshly placed skeleton in and starts its skin; the history step is made when the skin is ready.
    fn rig_install(&mut self, ctx: &Context, skel: Skeleton, label: &'static str) {
        self.rig.guided = None;
        self.rig.pending = Some((self.rig_snap(), label));
        let s = &mut self.gizmo.skel;
        s.job = None;
        s.skel = skel;
        s.owner = Some(self.objs.current().id);
        s.bound = None;
        s.loaded = None;
        s.paint.stale();
        self.skel_bind();
        self.files.changed();
        ctx.request_repaint();
    }

    /// The guided way's last click: a person is placed from the head, a hand and a foot.
    fn rig_guided_done(&mut self, ctx: &Context, clicks: [Vec3; 3]) {
        match place_from_clicks(&self.mesh, clicks[0], clicks[1], clicks[2]) {
            Some(skel) => {
                self.rig.note = Some("Placed from your three clicks. Drag a hand, a foot or the head to pose it.".to_string());
                self.rig_install(ctx, skel, "Rig it by hand");
            }
            None => {
                self.rig.guided = None;
                self.files.say("That didn't give a body to place joints in. Try again, clicking the middle of the head, a hand and a foot");
            }
        }
    }

    /// Opens the skeleton's own editor (the gizmo's Pose, Bones), where joints are put in, moved, hung and split one at a time. Adding is on
    /// when there are none yet.
    pub(super) fn rig_by_hand(&mut self) {
        self.gizmo.on = true;
        self.gizmo.pose = true;
        self.gizmo.style = super::transform::Style::Bones;
        self.gizmo.skel.adding = self.gizmo.skel.skel.is_empty();
        self.files.say(if self.gizmo.skel.adding {
            "Click the clay to put a joint in the middle of it; each click chains on from the last. Done goes back to posing"
        } else {
            "Press a joint to light it, then drag it, hang it from another or split its bone. Done goes back to posing"
        });
    }

    /// The presets: Rig it as a person, four legs, a bird, a snake or a spider, for a shape it reads wrong or can't read. True when one was pressed.
    fn rig_presets(&mut self, ui: &mut egui::Ui, ctx: &Context, enabled: bool) -> bool {
        ui.label(RichText::new("Or rig it as").font(theme::medium(11.5)).color(pal().text_3));
        let mut pressed = false;
        ui.horizontal_wrapped(|ui| {
            for (kind, label, tip) in PRESETS {
                if ui.add_enabled(enabled, egui::Button::new(label).small()).on_hover_text(format!("{tip}. Ctrl+Z takes it back")).on_disabled_hover_text("Not while it is posed or being made: press Rest first").clicked() {
                    self.rig_it_as(ctx, Some(kind));
                    pressed = true;
                }
            }
        });
        pressed
    }

    /// Whether the joints are being edited (the gizmo's Bones) with the Rig tool in hand, so the Rig panel shows their controls.
    pub(super) fn rig_editing(&self) -> bool {
        self.tool == Tool::Rig && self.gizmo.on && self.gizmo.pose && self.gizmo.style == super::transform::Style::Bones
    }

    /// Takes the rig away (the clay stays as posed).
    fn rig_remove(&mut self) {
        if self.rig_why_not().is_some() || self.gizmo.skel.skel.is_empty() {
            return;
        }
        let before = self.rig_snap();
        self.gizmo.skel.reset();
        self.rig.pending = None;
        self.history.push_rig(before, "Remove rig");
        self.files.changed();
    }

    // -- once a frame ---------------------------------------------------------------------------------------------------------

    /// Every frame: puts Rig it into the history once its skin is ready, carries a drag along, and takes the file dialog's answer.
    pub(super) fn rig_frame(&mut self, ctx: &Context, rect: Rect) {
        self.rig.load();
        self.rig_auto(ctx);
        if self.rig.pending.is_some() {
            if self.skel_ready().is_some() {
                if let Some((before, label)) = self.rig.pending.take() {
                    self.history.push_rig(before, label);
                    if let Some(t) = self.rig.asked.take() {
                        let total = t.elapsed().as_secs_f32() * 1000.0;
                        log::info!("Rig it: {:.0} ms in all, joints placed in {:.0} ms", total, self.rig.placed_ms.unwrap_or(0.0));
                    }
                    if let Some(n) = self.rig.note.take() {
                        self.files.say(n);
                    }
                }
            } else if !self.gizmo.skel.working() {
                // The model changed under the skin, or it failed: nothing was made, so there is nothing to undo.
                self.rig.pending = None;
            }
        }
        // A rig whose skin no longer fits (the model was remeshed, or the project was opened with a skin that didn't) is skinned again, so the panel never waits on nothing.
        if self.tool == Tool::Rig && self.rigged() && self.skel_ready().is_none() && !self.gizmo.skel.working() && self.rig.drag.is_none() && !self.gizmo.posing() && self.rig.pending.is_none() && self.gizmo.skel.loaded_pending() {
            self.skel_bind();
        }
        self.rig_drag_frame(ctx, rect);
        self.rig_files(ctx);
        if self.rig.guided.is_some() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.rig.guided = None;
        }
    }

    /// The capture and bench hooks (see `RigUi::auto`).
    fn rig_auto(&mut self, ctx: &Context) {
        if self.rig.auto.is_none() {
            let rigit = std::env::var_os("BARRO_RIGIT").is_some();
            let pose = std::env::var("BARRO_RIGPOSE").ok();
            if std::env::var_os("BARRO_RIGBONES").is_some() {
                self.rig.bones = true;
            }
            self.rig.auto = Some(Auto { frames: 0, rigit: rigit || pose.is_some(), pose });
        }
        let Some(a) = self.rig.auto.as_mut() else { return };
        if !a.rigit {
            return;
        }
        a.frames += 1;
        let frames = a.frames;
        if frames == 12 {
            self.rig_it(ctx);
        }
        if frames > 12 && self.skel_ready().is_some() && self.rig.pending.is_none() && !self.gizmo.posing() {
            let pose = self.rig.auto.as_mut().and_then(|a| a.pose.take());
            if let Some(name) = pose {
                let kind = self.gizmo.skel.skel.kind;
                if let Some(d) = library(kind).iter().find(|d| d.name.eq_ignore_ascii_case(&name)) {
                    self.rig_pose(&d.pose());
                }
            }
            if let Some(a) = self.rig.auto.as_mut() {
                a.rigit = false;
            }
        }
        ctx.request_repaint();
    }

    // -- grabbing -------------------------------------------------------------------------------------------------------------

    /// What a point of the clay would take hold of: the bone that holds it most, and what that bone is for. `(grab, joint to ring, hit point)`.
    fn rig_grab_at(&self, rect: Rect, p: Pos2, skin: &crate::pose::Skin, st: &Structure) -> Option<(Grab, Vec3, Vec3)> {
        let s = &self.gizmo.skel.skel;
        // The bones, when they are showing, can be taken by their joints.
        if self.rig.bones {
            let space = Space::new(&self.cam, rect);
            let near = s.joints.iter().enumerate().filter_map(|(k, j)| space.at(self.object.transform_point3(j.pos)).map(|q| ((q - p).length(), k))).filter(|(d, _)| *d <= GRAB).min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, k)) = near {
                // The joint's own bone is the one that ends at it; a root joint takes the first bone from it.
                let j = if s.joints[k].parent.is_some() { k } else { s.joints.iter().position(|c| c.parent == Some(k))? };
                return Some((Grab::of(s, st, j)?, s.joints[k].pos, s.joints[k].pos));
            }
        }
        let (o, d) = self.ray(rect, p);
        let (t, tri) = self.mesh.raycast(o, d)?;
        let at = o + d * t;
        let corners = *self.mesh.tris.get(tri as usize)?;
        let v = corners.into_iter().min_by(|&a, &b| (self.mesh.pos[a as usize] - at).length_squared().total_cmp(&(self.mesh.pos[b as usize] - at).length_squared()))? as usize;
        let (ids, ws) = (skin.words.get(v * 2)?.to_le_bytes(), skin.words.get(v * 2 + 1)?.to_le_bytes());
        let best = (0..4).filter(|&k| ws[k] > 0).max_by_key(|&k| ws[k])?;
        let joint = *s.bone_joints().get(ids[best] as usize)?;
        let grab = Grab::of(s, st, joint)?;
        let ring = grab.handle(st).map_or(at, |h| s.joints[h].pos);
        Some((grab, ring, at))
    }

    /// A press in the view with the Rig tool in hand. True when the rig took it (a click for the guided way, or hold of a part of the body).
    pub(super) fn rig_press(&mut self, ctx: &Context, rect: Rect, p: Pos2) -> bool {
        if self.rig.guided.is_some() {
            let (o, d) = self.ray(rect, p);
            let Some(at) = crate::skeleton::middle_under(&self.mesh, o, d) else {
                self.files.say("That's off the model. Click the model itself");
                return true;
            };
            let mut g = self.rig.guided.take().expect("checked");
            g.clicks.push(at);
            if g.clicks.len() == 3 {
                self.rig_guided_done(ctx, [g.clicks[0], g.clicks[1], g.clicks[2]]);
            } else {
                self.rig.guided = Some(g);
            }
            return true;
        }
        if !self.rigged() {
            return false;
        }
        let Some((skin, _)) = self.skel_ready() else {
            if self.gizmo.skel.working() {
                self.files.say("Still working out how the clay follows the bones. A moment");
            }
            return false;
        };
        if let Some(why) = self.rig_why_not() {
            self.files.say(why);
            return true;
        }
        let st = Structure::of(&self.gizmo.skel.skel);
        let Some((grab, _, anchor)) = self.rig_grab_at(rect, p, &skin, &st) else { return false };
        if !self.layers_gate(super::layerwork::Ask::Bake("Posing moves the points")) {
            return true;
        }
        let Some(session) = Session::begin_skin(&self.mesh, skin) else {
            self.files.say("Nothing to pose: no point has a bone");
            return true;
        };
        self.gizmo.pose_label = "Pose";
        self.gizmo.session = Some(session);
        let start = self.gizmo.skel.skel.clone();
        let label = step_name(&grab, &st);
        self.rig.drag = Some(Dragging { grab, st, now: start.clone(), start, anchor, label, moved: false });
        ctx.request_repaint();
        true
    }

    /// Where the pointer is on the plane through `anchor` that faces the view, in the object's space.
    fn rig_on_plane(&self, rect: Rect, p: Pos2, anchor: Vec3) -> Vec3 {
        let (o, d) = self.ray(rect, p);
        let n = self.ocam().forward();
        let k = n.dot(d);
        if k.abs() < 1e-5 { anchor } else { o + d * (n.dot(anchor - o) / k) }
    }

    /// Carries a drag along: the pose it makes goes to the card while the pointer is down, and into the mesh (one undo step) when it is let go.
    fn rig_drag_frame(&mut self, ctx: &Context, rect: Rect) {
        let Some(mut d) = self.rig.drag.take() else { return };
        let (down, pos, escape) = ctx.input(|i| (i.pointer.button_down(egui::PointerButton::Primary), i.pointer.latest_pos(), i.key_pressed(egui::Key::Escape)));
        if escape || self.gizmo.session.is_none() {
            self.gizmo.session = None;
            return;
        }
        if let Some(p) = pos {
            let delta = self.rig_on_plane(rect, p, d.anchor) - d.anchor;
            if delta.length() > 1e-9 {
                d.now = d.grab.apply(&d.start, &d.st, Input { delta });
                let mats = d.now.matrices_from(&d.start);
                let blend = self.gizmo.skel.blend;
                if let Some(s) = self.gizmo.session_mut() {
                    s.set(Deform::Skin(mats, blend));
                }
                d.moved = true;
            }
        }
        if down {
            self.rig.drag = Some(d);
            ctx.request_repaint();
            return;
        }
        if !d.moved {
            self.gizmo.session = None;
            return;
        }
        let moved = d.now.moved_since(&d.start);
        self.gizmo.skel.skel = d.now;
        self.gizmo.skel.hold_moved(moved, d.label);
        if let Some(s) = self.gizmo.session_mut() {
            s.release(&self.mesh);
        }
        if !self.rig.saved.seen {
            self.rig.saved.seen = true;
            self.rig.save();
        }
        ctx.request_repaint();
    }

    // -- poses ----------------------------------------------------------------------------------------------------------------

    /// Goes to the pose `target` from the one the rig is in: the clay follows through the skin and it lands as one undo step.
    fn rig_go(&mut self, target: Skeleton, label: String) {
        let Some((skin, _)) = self.skel_ready() else { return };
        let cur = self.gizmo.skel.skel.clone();
        let moved = target.moved_since(&cur);
        if moved.is_empty() {
            self.files.say("It is already like that");
            return;
        }
        if !self.layers_gate(super::layerwork::Ask::Bake("Posing moves the points")) {
            return;
        }
        let Some(mut session) = Session::begin_skin(&self.mesh, skin) else { return };
        session.set(Deform::Skin(target.matrices_from(&cur), self.gizmo.skel.blend));
        self.gizmo.skel.skel = target;
        self.gizmo.skel.hold_moved(moved, label);
        session.release(&self.mesh);
        self.gizmo.hold(session);
    }

    /// The rig as it stands at rest, and what it is made of.
    fn rig_at_rest(&self) -> (Skeleton, Structure) {
        let mut base = self.gizmo.skel.skel.clone();
        base.to_rest();
        let st = Structure::of(&base);
        (base, st)
    }

    fn rig_pose(&mut self, pose: &Pose) {
        if self.rig_why_not().is_some() {
            return;
        }
        let (base, st) = self.rig_at_rest();
        let target = pose.apply(&base, &st);
        self.rig_go(target, format!("Pose: {}", pose.name.to_lowercase()));
    }

    /// Left for right: a raised left hand becomes a raised right one.
    fn rig_mirror(&mut self) {
        if self.rig_why_not().is_some() {
            return;
        }
        let (base, st) = self.rig_at_rest();
        let cur = self.gizmo.skel.skel.clone();
        let target = Pose::capture("Mirror", &cur, &st).mirrored().apply(&base, &st);
        self.rig_go(target, "Mirror pose".to_string());
    }

    fn rig_save_pose(&mut self) {
        let st = Structure::of(&self.gizmo.skel.skel);
        let name = if self.rig.name.trim().is_empty() { format!("Pose {}", self.rig.saved.poses.len() + 1) } else { self.rig.name.trim().to_string() };
        let pose = Pose::capture(&name, &self.gizmo.skel.skel, &st);
        self.rig.saved.poses.retain(|p| !(p.name == name && p.kind == pose.kind));
        self.rig.saved.poses.push(pose);
        self.rig.save();
        self.rig.name.clear();
        self.files.say(format!("Saved {name}. It is in Your poses, here and in the Rig menu"));
    }

    // -- the panel and the menu ------------------------------------------------------------------------------------------------

    /// Every control of the rig, in one place: the Rig panel shows it, and so does the Rig menu.
    fn rig_controls(&mut self, ui: &mut egui::Ui, ctx: &Context, in_menu: bool) {
        let p = pal();
        let small = |t: &str| RichText::new(t.to_string()).font(theme::medium(11.5)).color(p.text_3);
        let rigged = self.rigged();
        let working = self.gizmo.skel.working() || self.rig.pending.is_some();
        let ready = rigged && self.skel_ready().is_some();
        let why = self.rig_why_not();
        let posed = rigged && self.gizmo.skel.skel.posed();
        let kind = self.gizmo.skel.skel.kind;
        ui.label(RichText::new(if working { "Working out how the clay follows the bones...".to_string() } else if rigged && kind == Kind::None { "Rigged by hand".to_string() } else if rigged { format!("Rigged as {}", kind.label()) } else { "Not rigged yet".to_string() }).font(theme::medium(12.5)).color(p.text));
        // Editing the joints (Edit joints): their controls are here, in place of posing's, until Done.
        if !in_menu && self.rig_editing() {
            ui.label(RichText::new("Editing joints").font(theme::medium(13.0)).color(p.accent_soft_text));
            self.skel_panel(ui);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.gizmo.local, false, "World").on_hover_text("A lit joint's rings along the scene's X, Y and Z");
                ui.selectable_value(&mut self.gizmo.local, true, "Local").on_hover_text("A lit joint's rings along its bone");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(RichText::new("Done").font(theme::semibold(13.0))).on_hover_text("Back to posing by grabbing the model").clicked() {
                        self.gizmo.on = false;
                        self.gizmo.skel.adding = false;
                        self.gizmo.skel.hanging = false;
                    }
                });
            });
            return;
        }
        if self.rig.guided.is_some() {
            let n = self.rig.guided.as_ref().map_or(0, |g| g.clicks.len());
            ui.label(RichText::new(format!("Step {} of 3: {}", n + 1, ASKS[n.min(2)].0.to_lowercase())).font(theme::medium(13.0)).color(p.accent_soft_text));
            ui.horizontal(|ui| {
                if ui.button("Cancel").on_hover_text("Leave it unrigged (Esc does the same)").clicked() {
                    self.rig.guided = None;
                }
            });
            self.rig_presets(ui, ctx, true);
            if ui.button("Put joints in myself").on_hover_text("For any shape at all (a spider, an octopus, a tree): click the clay to put each joint in, chained one to the next").clicked() {
                self.rig.guided = None;
                self.rig_by_hand();
            }
            return;
        }
        ui.add_space(2.0);
        let rig_it = ui.add_enabled(why.is_none() && !working && !posed, egui::Button::new(RichText::new(if rigged { "Rig it again" } else { "Rig it" }).font(theme::semibold(13.5))).min_size(egui::vec2(120.0, 26.0)));
        let mut tip = rig_it.on_hover_text("Looks at the shape, works out what it is (a person, a four-legged animal, a bird, a snake or worm, or something else), puts every joint in and skins it, so you can pose it by grabbing it. Ctrl+Z takes it back");
        if let Some(w) = why.or(if posed { Some("Press Rest first: Rig it reads the shape standing at rest") } else { None }).or(if working { Some("Working on it") } else { None }) {
            tip = tip.on_disabled_hover_text(w);
        }
        if tip.clicked() {
            self.rig_it(ctx);
            if in_menu {
                ui.close();
            }
        }
        if self.rig_presets(ui, ctx, why.is_none() && !working && !posed) && in_menu {
            ui.close();
        }
        if ui.add_enabled(why.is_none() && !working && !posed, egui::Button::new("Place in three clicks...")).on_hover_text("Click the head, a hand and a foot, and the rest of the skeleton is placed from them. For a shape Rig it can't read, or when it got one wrong").on_disabled_hover_text(why.unwrap_or("Not while it is posed or being made: press Rest first")).clicked() {
            self.tool = Tool::Rig;
            self.rig.guided = Some(Guided { clicks: Vec::new() });
            if in_menu {
                ui.close();
            }
        }
        let (by_hand, by_hand_tip) = if rigged {
            ("Edit joints...", "Put joints in, drag them somewhere else, hang one from another, split a bone or take a joint out, for anything Rig it placed or you did")
        } else {
            ("Put joints in yourself...", "Any rig at all, for any shape (a spider, an octopus, a tree): click the clay to put each joint in, chained one to the next, then hang them and split bones as you like")
        };
        if ui.add_enabled(why.is_none() && !working, egui::Button::new(by_hand)).on_hover_text(by_hand_tip).on_disabled_hover_text(why.unwrap_or("Working on it")).clicked() {
            self.rig_by_hand();
            if in_menu {
                ui.close();
            }
        }
        if !rigged {
            ui.label(small("Nothing to set up first: press Rig it on a person, a four-legged animal, a bird, or a snake or worm. On anything else it asks you to click the head, a hand and a foot, or put the joints in yourself."));
            return;
        }
        ui.separator();
        let pose_why = if working || !ready { Some("The skin is still being made") } else { why };
        ui.label(RichText::new("Poses").font(theme::medium(12.0)).color(p.text_2));
        let defs = library(kind);
        if defs.is_empty() {
            ui.label(small(&format!("No ready poses for {}. {}", if kind == Kind::None { "a rig made by hand" } else { kind.label() }, how_to_pose(kind))));
        }
        ui.horizontal_wrapped(|ui| {
            for d in defs {
                if ui.add_enabled(pose_why.is_none(), egui::Button::new(d.name)).on_hover_text(d.tip).on_disabled_hover_text(pose_why.unwrap_or("")).clicked() {
                    self.rig_pose(&d.pose());
                    if in_menu {
                        ui.close();
                    }
                }
            }
        });
        let mine: Vec<(usize, Pose)> = self.rig.saved.poses.iter().cloned().enumerate().filter(|(_, p)| p.kind == kind.code()).collect();
        if !mine.is_empty() {
            ui.label(RichText::new("Your poses").font(theme::medium(12.0)).color(p.text_2));
            ui.horizontal_wrapped(|ui| {
                let mut gone = None;
                for (i, pose) in &mine {
                    let r = ui.add_enabled(pose_why.is_none(), egui::Button::new(&pose.name)).on_hover_text("A pose you saved: bends from rest, so it fits this model's proportions. Right click to delete it").on_disabled_hover_text(pose_why.unwrap_or(""));
                    if r.clicked() {
                        self.rig_pose(pose);
                    }
                    if r.secondary_clicked() {
                        gone = Some(*i);
                    }
                }
                if let Some(i) = gone {
                    self.rig.saved.poses.remove(i);
                    self.rig.save();
                }
            });
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(pose_why.is_none(), egui::Button::new("Mirror")).on_hover_text("Swaps the pose left for right: a raised left hand becomes a raised right one").on_disabled_hover_text(pose_why.unwrap_or("")).clicked() {
                self.rig_mirror();
            }
            let rest_why = if !posed { Some("Already at rest") } else { pose_why };
            if ui.add_enabled(rest_why.is_none(), egui::Button::new("Rest")).on_hover_text("Puts every joint, and the clay it moved, back as they were when it was rigged (one undo step). What you sculpted since stays").on_disabled_hover_text(rest_why.unwrap_or("")).clicked() {
                self.skel_rest();
            }
        });
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut self.rig.name).hint_text("Name this pose").desired_width(110.0));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui.add_enabled(ready, egui::Button::new("Save pose")).on_hover_text("Keeps the pose the model is in under this name, to lay on this model or another of the same kind. Saved poses stay between sessions").on_disabled_hover_text("The skin is still being made").clicked() || enter) && ready {
                self.rig_save_pose();
            }
        });
        ui.separator();
        ui.checkbox(&mut self.rig.bones, "Show bones").on_hover_text("Draw the skeleton over the model, and take a joint by its dot. Off: you grab the model itself");
        if ui.add_enabled(ready, egui::Button::new("Export rigged model (.glb)...")).on_hover_text("Writes the model at rest with its skeleton and skin (every bone, each point's weights, at most four a point), so it opens rigged in Blender and in game engines").on_disabled_hover_text("The skin is still being made").clicked() {
            self.rig_export(ctx);
            if in_menu {
                ui.close();
            }
        }
        if ui.add_enabled(why.is_none(), egui::Button::new("Remove rig")).on_hover_text("Takes the skeleton and skin away. The clay stays as it is posed. Ctrl+Z puts the rig back").on_disabled_hover_text(why.unwrap_or("")).clicked() {
            self.rig_remove();
            if in_menu {
                ui.close();
            }
        }
        if !in_menu {
            ui.label(small(&format!("{} Esc lets go.", how_to_pose(kind))));
        }
    }

    /// The Rig panel, at the right, while the Rig tool is in hand.
    pub(super) fn rig_ui(&mut self, ctx: &Context) {
        if self.tool != Tool::Rig {
            return;
        }
        egui::Window::new("Rig").collapsible(false).resizable(false).anchor(Align2::RIGHT_TOP, [-16.0 - crate::layout::right_in(ctx), 64.0]).show(ctx, |ui| {
            ui.set_width(if self.rig_editing() { 340.0 } else { 250.0 });
            self.rig_controls(ui, ctx, false);
        });
    }

    /// The Rig menu on the top bar.
    pub(super) fn rig_menu(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let on = self.rigged();
        let menu = ui.menu(if on { "Rig \u{2022}" } else { "Rig" }, |ui| {
            ui.set_min_width(240.0);
            self.rig_controls(ui, &ctx, true);
        });
        menu.response.on_hover_text("Rig a person, an animal, a bird or a snake in one press, then pose it by grabbing a hand, a foot or the head: poses to start from, mirror, rest, and an export that opens rigged in Blender");
    }

    // -- the view -------------------------------------------------------------------------------------------------------------

    /// What the Rig tool draws over the view: the guided way's prompts, what a press would take, the bones when asked for, and the first-use hint.
    pub(super) fn rig_paint(&mut self, ui: &egui::Ui, rect: Rect, hover: Option<Pos2>) {
        // Editing the joints, the skeleton draws them itself (`skeleton.rs`).
        if self.tool != Tool::Rig || self.rig_editing() {
            self.rig.hover = None;
            return;
        }
        let painter = ui.painter().with_clip_rect(rect);
        let p = pal();
        let space = Space::new(&self.cam, rect);
        let to = |q: Vec3| space.at(self.object.transform_point3(q));
        let pill = |text: &str, at: Pos2, align: Align2, strong: bool| {
            let galley = painter.layout_no_wrap(text.to_string(), theme::medium(if strong { 14.0 } else { 12.5 }), Color32::WHITE);
            let r = align.anchor_size(at, galley.size() + egui::vec2(16.0, 8.0));
            painter.rect_filled(r, 8.0, if strong { p.accent.gamma_multiply(0.92) } else { Color32::from_black_alpha(170) });
            painter.galley(r.min + egui::vec2(8.0, 4.0), galley, Color32::WHITE);
        };
        // The guided way: what to click next, and where the clicks went.
        if let Some(g) = &self.rig.guided {
            let n = g.clicks.len();
            pill(&format!("{} ({} of 3)", ASKS[n.min(2)].0, n + 1), rect.center_top() + egui::vec2(0.0, 44.0), Align2::CENTER_CENTER, true);
            for (k, &c) in g.clicks.iter().enumerate() {
                if let Some(q) = to(c) {
                    painter.circle(q, 7.0, p.accent, Stroke::new(2.0, Color32::WHITE));
                    painter.text(q + egui::vec2(11.0, -9.0), Align2::LEFT_BOTTOM, ASKS[k].1, theme::medium(12.0), Color32::WHITE);
                }
            }
            return;
        }
        if !self.rigged() {
            return;
        }
        let skel = match &self.rig.drag {
            Some(d) => d.now.clone(),
            None => self.gizmo.skel.skel.clone(),
        };
        if self.rig.bones {
            for j in &skel.joints {
                let Some(par) = j.parent else { continue };
                if let (Some(a), Some(b)) = (to(skel.joints[par].pos), to(j.pos)) {
                    painter.line_segment([a, b], Stroke::new(5.0, Color32::from_black_alpha(150)));
                    painter.line_segment([a, b], Stroke::new(2.6, p.accent));
                }
            }
            for j in &skel.joints {
                if let Some(c) = to(j.pos) {
                    painter.circle(c, 5.0, Color32::from_gray(235), Stroke::new(1.5, Color32::from_black_alpha(190)));
                }
            }
        }
        // What is under the pointer: ring the end that would follow, and name the part.
        self.rig.hover = None;
        if self.rig.drag.is_none()
            && !self.gizmo.posing()
            && let (Some(h), Some((skin, _))) = (hover, self.skel_ready())
            && !self.brushes.over
        {
            let st = Structure::of(&skel);
            if let Some((grab, ring, _)) = self.rig_grab_at(rect, h, &skin, &st) {
                self.rig.hover = Some(Hover { label: grab.plain(&st), at: ring });
            }
        }
        let (label, ring) = match (&self.rig.drag, &self.rig.hover) {
            (Some(d), _) => {
                let st = &d.st;
                let at = d.grab.handle(st).map(|h| d.now.joints[h].pos);
                (Some(d.grab.plain(st)), at)
            }
            (None, Some(h)) => (Some(h.label.clone()), Some(h.at)),
            _ => (None, None),
        };
        if let Some(c) = ring.and_then(to) {
            painter.circle_stroke(c, 12.0, Stroke::new(3.0, Color32::from_black_alpha(160)));
            painter.circle_stroke(c, 12.0, Stroke::new(1.8, Color32::WHITE));
        }
        if let (Some(text), Some(h)) = (label, hover.or(ui.input(|i| i.pointer.latest_pos()))) {
            pill(&text, h + egui::vec2(16.0, -18.0), Align2::LEFT_BOTTOM, false);
        }
        // The first-use hint, until a pose has been made once.
        if !self.rig.saved.seen && self.rig.drag.is_none() && self.skel_ready().is_some() {
            pill(how_to_pose(self.gizmo.skel.skel.kind), rect.center_top() + egui::vec2(0.0, 112.0), Align2::CENTER_CENTER, true);
        }
    }

    // -- export ---------------------------------------------------------------------------------------------------------------

    /// Asks where to write the rigged model, then writes it on a worker.
    fn rig_export(&mut self, ctx: &Context) {
        let Some((skin, rest)) = self.skel_ready() else { return };
        let name = self.objs.current().name.clone();
        let pos = if self.gizmo.skel.skel.posed() { (*rest).clone() } else { self.mesh.pos.clone() };
        self.rig.export_data = Some(ExportData { name: name.clone(), pos, tris: self.mesh.tris.clone(), words: skin, skel: self.gizmo.skel.skel.clone(), scale: self.print.unit.mm() * 0.001, layers: crate::io::morph::Source::of_mesh(&self.mesh) });
        let (tx, rx) = channel();
        let (ctx2, dir) = (ctx.clone(), self.files.dir.clone());
        std::thread::spawn(move || {
            let mut d = crate::dialog::file().set_title("Export rigged model").add_filter("glTF", &["glb"]).set_file_name(format!("{name}.glb"));
            if let Some(dir) = dir {
                d = d.set_directory(dir);
            }
            let _ = tx.send(d.save_file().map(|p| if p.extension().is_none() { p.with_extension("glb") } else { p }));
            ctx2.request_repaint();
        });
        self.rig.pick = Some(rx);
    }

    /// Writes a rigged glTF (the same code the Rig menu's Export uses), on a worker.
    pub(super) fn rig_write(&mut self, ctx: &Context, path: std::path::PathBuf) {
        let Some(data) = self.rig.export_data.take() else { return };
        let (tx, rx) = channel();
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let bones = crate::io::glbskin::bones_of(&data.skel);
            let progress = crate::io::Progress::default();
            // The sculpt layers go out as morph targets on the clay under them, so the points at rest lose what the layers add as they stand.
            let (mut pos, mut targets) = (data.pos, Vec::new());
            if let Some(m) = data.layers.as_ref().map(|l| l.morphs()).filter(|m| m.base.len() == pos.len()) {
                for (p, s) in pos.iter_mut().zip(m.shown_sum()) {
                    *p -= s;
                }
                targets = m.targets;
            }
            let done = crate::io::atomic::write(&path, false, |w| crate::io::glbskin::write(w, &data.name, &pos, &data.tris, &data.words.words, &bones, data.scale, &targets, &progress)).map(|_| path.clone()).map_err(|e| format!("{e:#}"));
            let _ = tx.send(done);
            ctx2.request_repaint();
        });
        self.rig.export = Some(Export { rx });
    }

    /// Takes the file dialog's answer, and the writer's.
    fn rig_files(&mut self, ctx: &Context) {
        if let Some(rx) = &self.rig.pick
            && let Ok(picked) = rx.try_recv()
        {
            self.rig.pick = None;
            match picked {
                Some(path) => {
                    self.files.dir = path.parent().map(std::path::Path::to_path_buf);
                    self.rig_write(ctx, path);
                }
                None => self.rig.export_data = None,
            }
        }
        if let Some(e) = &self.rig.export {
            match e.rx.try_recv() {
                Ok(Ok(path)) => {
                    self.rig.export = None;
                    self.files.say(format!("Exported the rigged model to {}", path.display()));
                }
                Ok(Err(why)) => {
                    self.rig.export = None;
                    self.files.problem = Some(format!("Couldn't export the rigged model: {why}"));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
                Err(_) => self.rig.export = None,
            }
        }
    }
}
