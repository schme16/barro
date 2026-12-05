//! The window's side of joints that move (`joints.rs` is the work): the **Joints that move** part of the **Cut and key** panel, and the worker that
//! cuts a ball joint or a hinge into the model, along the panel's plane, at the skeleton's lit joint, or at every joint it has. The parts come
//! back as objects in place (one undo step, the same swap a split uses, `printfix.rs`).

use egui::{RichText, Ui};
use glam::Vec3;

use super::BarroApp;
use super::printfix::{FixOut, Given};
use crate::cutparts::{Input, Part};
use crate::joints::{self, JointOptions, JointReport, Kind};
use crate::remesh::{Ctl, Stop};
use crate::theme::pal;

/// Which part gets the socket.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Socket {
    #[default]
    Auto,
    Stays,
    Piece,
}

/// What the panel was asked to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum JointAsk {
    /// Along the panel's plane.
    Here,
    /// At the skeleton's lit joint.
    Lit,
    /// At every joint of the skeleton that has a bone either side of it.
    All,
}

#[derive(Clone)]
pub struct JointsUi {
    pub kind: Kind,
    /// Across the ball, or the hinge's barrel, in millimetres.
    pub size_mm: f32,
    /// How far the part with the ball is pulled back so it can turn.
    pub swing_mm: f32,
    /// How much tighter than the printer's clearance the gap is (the joint grips more, turns stiffer).
    pub tighter_mm: f32,
    pub stop_deg: f32,
    pub turn_deg: f32,
    pub socket: Socket,
    /// With every joint: a hinge at the elbows and knees, a ball everywhere else.
    pub hinges_at_limbs: bool,
    /// For the captures: do it by itself after this many frames.
    pub auto: Option<(u32, JointAsk)>,
}

impl Default for JointsUi {
    fn default() -> JointsUi {
        JointsUi { kind: Kind::Ball, size_mm: 8.0, swing_mm: 0.0, tighter_mm: 0.0, stop_deg: 40.0, turn_deg: 0.0, socket: Socket::Auto, hinges_at_limbs: true, auto: None }
    }
}

impl JointsUi {
    /// `ball`, `hinge`, `jsize6`, `jswing2`, `jtight0.05`, `jstop60`, `jturn90`, `jpiece`, `jstays`, `jgo` (here), `jlit`, `jall`.
    pub fn word(&mut self, w: &str) -> bool {
        match w {
            "ball" => self.kind = Kind::Ball,
            "hinge" => self.kind = Kind::Hinge,
            "jpiece" => self.socket = Socket::Piece,
            "jstays" => self.socket = Socket::Stays,
            "jgo" => self.auto = Some((60, JointAsk::Here)),
            "jlit" => self.auto = Some((90, JointAsk::Lit)),
            _ if w.starts_with("jall") => self.auto = Some((w[4..].parse().unwrap_or(90), JointAsk::All)),
            _ if w.starts_with("jsize") => self.size_mm = w[5..].parse().unwrap_or(self.size_mm),
            _ if w.starts_with("jswing") => self.swing_mm = w[6..].parse().unwrap_or(self.swing_mm),
            _ if w.starts_with("jtight") => self.tighter_mm = w[6..].parse().unwrap_or(self.tighter_mm),
            _ if w.starts_with("jstop") => self.stop_deg = w[5..].parse().unwrap_or(self.stop_deg),
            _ if w.starts_with("jturn") => self.turn_deg = w[5..].parse().unwrap_or(self.turn_deg),
            _ => return false,
        }
        true
    }

    /// The joint's options in the model's units (`mm` is how many millimetres one of them is), for a printer with this clearance.
    pub fn options(&self, mm: f32, clearance_mm: f32, fdm: bool) -> JointOptions {
        JointOptions {
            kind: self.kind,
            radius: self.size_mm * 0.5 / mm,
            gap: JointOptions::gap_for(clearance_mm, self.tighter_mm) / mm,
            swing_room: self.swing_mm / mm,
            fdm,
            stop: self.stop_deg.to_radians(),
            turn: self.turn_deg.to_radians(),
            axis: None,
            socket_on_piece: match self.socket {
                Socket::Auto => None,
                Socket::Stays => Some(false),
                Socket::Piece => Some(true),
            },
            at: None,
            min_radius: 1.2 / mm,
        }
    }

    /// The part of the panel. `lit` is whether the skeleton has a joint lit, `joints` how many it has that a bone runs either side of.
    pub fn section(&mut self, ui: &mut Ui, clearance_mm: f32, fdm: bool, lit: bool, joints: usize) -> Option<JointAsk> {
        let p = pal();
        let mut ask = None;
        ui.label(RichText::new("A ball in a socket, or a hinge, cut where a limb meets the body, with a gap so it turns as printed.").color(p.text_2));
        ui.horizontal(|ui| {
            for k in Kind::ALL {
                ui.selectable_value(&mut self.kind, k, k.name());
            }
        });
        ui.horizontal(|ui| {
            ui.label(if self.kind == Kind::Ball { "Ball" } else { "Barrel" });
            ui.add(egui::DragValue::new(&mut self.size_mm).range(2.4..=40.0).speed(0.1).suffix(" mm")).on_hover_text("Across the ball, or the hinge's barrel. It is made smaller if the cut face or the parts behind it are too small");
            ui.label("Swing room");
            ui.add(egui::DragValue::new(&mut self.swing_mm).range(0.0..=30.0).speed(0.05).suffix(" mm").custom_formatter(|v, _| if v < 1e-6 { "auto".to_string() } else { format!("{v:.2} mm") }).custom_parser(|t| t.trim().trim_end_matches("mm").trim().parse::<f64>().ok().or(Some(0.0)))).on_hover_text("The part with the ball is pulled back from the cut by this much, so it has room to turn. Auto pulls it back just far enough to turn 25\u{b0}: the wider the part, the more that is");
        });
        ui.horizontal(|ui| {
            ui.label("Tighter by");
            ui.add(egui::DragValue::new(&mut self.tighter_mm).range(0.0..=0.5).speed(0.005).fixed_decimals(2).suffix(" mm")).on_hover_text("Taken off the gap your printer's clearance gives (Fit to the printer, below): a smaller gap grips harder and turns stiffer. Never less than a quarter of the clearance");
            let gap = JointOptions::gap_for(clearance_mm, self.tighter_mm);
            ui.label(RichText::new(format!("gap {gap:.2} mm")).font(crate::theme::mono(11.5)).color(p.text_2));
        });
        if self.kind == Kind::Hinge {
            ui.horizontal(|ui| {
                ui.label("Stops");
                let limit = if fdm { 45.0 } else { 80.0 };
                ui.add(egui::DragValue::new(&mut self.stop_deg).range(5.0..=limit).speed(1.0).suffix("\u{b0}")).on_hover_text("How far it turns each way from straight before the stops meet (45\u{b0} at most for an FDM printer, so the wedge doesn't overhang)");
                ui.label("Turn");
                ui.add(egui::DragValue::new(&mut self.turn_deg).range(-180.0..=180.0).speed(1.0).suffix("\u{b0}")).on_hover_text("Turns the hinge's axis about the cut, to the way the limb should bend");
            });
        }
        ui.horizontal(|ui| {
            ui.label("Socket in");
            egui::ComboBox::from_id_salt("joint socket").selected_text(match self.socket {
                Socket::Auto => "the part with more room",
                Socket::Stays => "the part that stays",
                Socket::Piece => "the piece",
            }).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.socket, Socket::Auto, "the part with more room");
                ui.selectable_value(&mut self.socket, Socket::Stays, "the part that stays");
                ui.selectable_value(&mut self.socket, Socket::Piece, "the piece");
            });
        });
        ui.label(RichText::new(if fdm { "FDM: the socket's roof is a cone and the ball stands on one, so nothing inside overhangs more than 45\u{b0}. Print with the socket's opening towards the bed." } else { "Resin: the socket is round. Print the joint tilted, with a drain, and flush the gap clear of uncured resin." }).font(crate::theme::medium(11.0)).color(p.text_3));
        ui.horizontal(|ui| {
            if ui.button("Cut a joint here").on_hover_text("Along the plane above, at the place you put by hand if you did (Connectors > Place by hand), else the roomiest place on the cut face. One undo step; the piece is a new object").clicked() {
                ask = Some(JointAsk::Here);
            }
            if ui.add_enabled(lit, egui::Button::new("At the lit joint")).on_hover_text("Cut across the lit joint's bone, through the joint (light one with the bone gizmo)").clicked() {
                ask = Some(JointAsk::Lit);
            }
            if ui.add_enabled(joints > 0, egui::Button::new(format!("At all {joints} joints"))).on_hover_text("Cut the figure into parts at every joint of its skeleton, each with a joint, as objects").clicked() {
                ask = Some(JointAsk::All);
            }
        });
        ui.add_enabled(joints > 0, egui::Checkbox::new(&mut self.hinges_at_limbs, "Hinges at elbows and knees")).on_hover_text("With all the joints: a hinge at each elbow and knee, a ball joint everywhere else");
        ask
    }
}

/// A place to cut: where, which way (towards the part that stays), what kind, and what to call it in the line said.
pub struct Place {
    pub point: Vec3,
    pub normal: Vec3,
    pub kind: Kind,
    /// A hinge's axis along the cut (the object's own x for a limb, so it bends forwards and back).
    pub axis: Option<Vec3>,
    pub name: String,
}

fn say_one(r: &JointReport, mm: f32) -> String {
    let kind = if r.kind == Kind::Ball { "ball joint" } else { "hinge" };
    let size = if r.shrunk { format!(", made {:.1} mm across to fit", r.radius * 2.0 * mm) } else { String::new() };
    format!("{kind} {:.1} mm across, {:.2} mm gap, turns about {:.0}\u{b0} each way{size}", r.radius * 2.0 * mm, r.gap * mm, r.swing_deg)
}

impl BarroApp {
    /// The places the skeleton's joints are cut: where each joint is, with the plane across its bone (through where the bones meet, along
    /// their mean direction), facing the way the parent is (that part stays; the limb comes off).
    pub(super) fn joint_places(&self, all: bool, ui: &JointsUi) -> Vec<Place> {
        let s = &self.gizmo.skel.skel;
        if s.is_empty() || !self.skel_mine() {
            return Vec::new();
        }
        let place = |j: usize| -> Option<Place> {
            let me = s.joints[j].pos;
            let into = s.joints[j].parent.map(|p| (me - s.joints[p].pos).normalize_or_zero());
            let kids: Vec<Vec3> = (0..s.joints.len()).filter(|&k| s.joints[k].parent == Some(j)).map(|k| (s.joints[k].pos - me).normalize_or_zero()).collect();
            let out = (!kids.is_empty()).then(|| kids.iter().fold(Vec3::ZERO, |a, k| a + *k).normalize_or_zero());
            // Across the limb a little way along from the joint, square to the bone that leaves it (the cut through the joint itself would
            // slice the body's side and the limb's top at a slant): the ball sits at the cut, a third of a bone from the joint.
            let (dir, at) = match (out, into) {
                (Some(b), _) => {
                    let near = (0..s.joints.len()).filter(|&k| s.joints[k].parent == Some(j)).map(|k| s.joints[k].pos.distance(me)).fold(f32::MAX, f32::min);
                    (b, me + b * near * 0.3)
                }
                (None, Some(a)) => (a, me),
                _ => return None,
            };
            let name = s.auto_name(j);
            let hinge = ui.hinges_at_limbs && (name.starts_with("elbow") || name.starts_with("knee"));
            let kind = if all { if hinge { Kind::Hinge } else { Kind::Ball } } else { ui.kind };
            Some(Place { point: at, normal: -dir, kind, axis: (hinge || !all).then_some(Vec3::X), name })
        };
        if all {
            self.joint_candidates().into_iter().filter_map(place).collect()
        } else {
            s.selected.and_then(place).into_iter().collect()
        }
    }

    /// The joints that are cut with all of them: those a bone runs either side of, on the limbs (named with a side) and the neck, never the spine
    /// (a cut across the chest would slice the arms with it).
    fn joint_candidates(&self) -> Vec<usize> {
        let s = &self.gizmo.skel.skel;
        (0..s.joints.len())
            .filter(|&j| s.joints[j].parent.is_some() && s.joints.iter().any(|k| k.parent == Some(j)))
            .filter(|&j| {
                let n = s.auto_name(j);
                n.ends_with(".L") || n.ends_with(".R") || n == "neck"
            })
            .collect()
    }

    /// How many joints the skeleton has that bones run either side of, and whether one is lit.
    pub(super) fn joint_counts(&self) -> (bool, usize) {
        let s = &self.gizmo.skel.skel;
        if s.is_empty() || !self.skel_mine() {
            return (false, 0);
        }
        let n = self.joint_candidates().len();
        (s.selected.is_some_and(|j| s.joints[j].parent.is_some() || s.joints.iter().any(|k| k.parent == Some(j))), n)
    }

    /// For the bench: a ball joint at every joint of the rig, as the panel's **At all joints** does.
    pub(super) fn joint_bench_start(&mut self, ctx: &egui::Context) {
        // The bench's man is in metres, and a bench joint is a handful of millimetres.
        let mm = 1000.0;
        let j = JointsUi { size_mm: 40.0, swing_mm: 10.0, ..self.printcut.joints.clone() };
        let places = self.joint_places(true, &j);
        let o = j.options(mm, 0.2, true);
        self.joint_start(ctx, places, o, mm);
    }

    /// Cuts the joints on a worker, one for each place.
    pub(super) fn joint_start(&mut self, ctx: &egui::Context, places: Vec<Place>, o: JointOptions, mm: f32) {
        if places.is_empty() {
            self.files.say("There's no joint to cut at: put a skeleton in (the bone gizmo) and light a joint, or use the plane.");
            return;
        }
        let reach = self.mesh.bounds().radius() * 1.5;
        self.fix_start(
            ctx,
            "Joints for printing",
            "part",
            Box::new(move |g: &Given<'_>, ctl: &Ctl<'_>| {
                let s = g.scene;
                let whole = Part { pos: s.pos.to_vec(), tris: s.tris.to_vec(), mask: g.mask.to_vec(), hidden: s.hidden.to_vec(), sets: s.sets.to_vec() };
                cut_all(whole, &places, &o, reach, mm, ctl)
            }),
        );
    }
}

/// Cuts a joint at each place into whichever part the place is in (the first part is the one the work began with; each cut adds the piece
/// that came off). A place that can't be done is left out and said.
pub(super) fn cut_all(whole: Part, places: &[Place], o: &JointOptions, reach: f32, mm: f32, ctl: &Ctl) -> Result<FixOut, Stop> {
    let mut parts = vec![whole];
    let (mut done, mut skipped, mut last): (usize, Vec<String>, Option<JointReport>) = (0, Vec::new(), None);
    // The joints whose cut face is wide and turns hardly at all, with how far it does turn.
    let mut wide: Vec<String> = Vec::new();
    for (i, pl) in places.iter().enumerate() {
        // The part nearest the place.
        let near = |p: &Part| p.pos.iter().map(|q| q.distance_squared(pl.point)).fold(f32::MAX, f32::min);
        let Some(at) = (0..parts.len()).min_by(|&a, &b| near(&parts[a]).total_cmp(&near(&parts[b]))) else { break };
        let say = |f: f32| (ctl.say)((i as f32 + f) / places.len() as f32);
        let sub = Ctl { say: &say, cancel: ctl.cancel };
        let opts = JointOptions { kind: pl.kind, axis: pl.axis.or(o.axis), ..o.clone() };
        let p = &parts[at];
        match joints::cut_joint(&Input { pos: &p.pos, tris: &p.tris, mask: &p.mask, hidden: &p.hidden, sets: &p.sets }, pl.point, pl.normal, reach, &opts, &sub) {
            Ok(j) => {
                done += 1;
                if j.report.wide_cap {
                    wide.push(format!("{} ({:.0}\u{b0})", if pl.name.is_empty() { "a joint" } else { &pl.name }, j.report.swing_deg));
                }
                last = Some(j.report);
                parts[at] = j.out.main;
                parts.extend(j.out.piece);
            }
            Err(Stop::Failed(why)) => skipped.push(if pl.name.is_empty() { why } else { format!("{}: {why}", pl.name) }),
            Err(e) => return Err(e),
        }
    }
    if done == 0 {
        return Err(Stop::Failed(skipped.first().cloned().unwrap_or_else(|| "no joint could be cut".to_string())));
    }
    let mut it = parts.into_iter();
    let main = it.next().expect("the part the work began with");
    let piece = it.next();
    let extras: Vec<(String, Part)> = it.map(|p| ("part".to_string(), p)).collect();
    let how = match (done, &last) {
        (1, Some(r)) => format!("Joint cut: {}", say_one(r, mm)),
        _ => format!("{done} joints cut, {} parts", extras.len() + 2),
    };
    let note = last.as_ref().map_or("", |r| r.note);
    let skip = if skipped.is_empty() { String::new() } else { format!("; left out: {}", skipped.join(", ")) };
    let skip = if wide.is_empty() { skip } else { format!("{skip}. The cut face is wide at {}, so it hardly turns: a limb held against the body is cut with it. Undo, pose it out from the body (or cut the joint a little further down the limb), and cut again", wide.join(", ")) };
    Ok(FixOut { main, piece, extras, say: format!("{how}{skip}{}{note}", if note.is_empty() { "" } else { ". " }) })
}
