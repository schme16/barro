//! The window's side of how the model stands on the plate (`printorient.rs` is the work): the bottom of the **Print check** panel, with a printer
//! kind. For FDM, **Overhangs** are painted on the clay by how far past an angle they lean, and **Suggest a way to stand it** tries turns on a
//! worker and offers the best three, each a click to turn the model to. For resin, **Look for islands and cups** slices the model on a worker, and
//! the islands (a piece of a layer on nothing) and suction cups (a hollow open towards the screen) are painted and stepped to.
//!
//! Everything is about the way the model stands in the view now: up is up on screen, the plate is the floor. Turn the model and the overhangs
//! are looked at again by themselves; the islands and cups say they were found for another way up. Nothing here runs in the sculpting loop.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

use egui::{Color32, Context, RichText, Sense, Vec2};
use glam::{Affine3A, Quat, Vec3};

use super::BarroApp;
use super::levels::pool;
use crate::io::Progress;
use crate::printcheck::Place;
use crate::printfit::Printer;
use crate::printorient::{self, LayerOptions, Layers, Overhang, Search};
use crate::remesh::{Ctl, Stop};
use crate::theme::{self, pal};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum OKind {
    Overhang,
    Islands,
    Cups,
}

impl OKind {
    fn bit(self) -> u32 {
        match self {
            OKind::Overhang => printorient::SHOW_OVERHANG,
            OKind::Islands => printorient::SHOW_ISLANDS,
            OKind::Cups => printorient::SHOW_CUPS,
        }
    }

    fn slot(self) -> u8 {
        match self {
            OKind::Overhang => printorient::SLOT_OVER + 20,
            OKind::Islands => printorient::SLOT_ISLAND,
            OKind::Cups => printorient::SLOT_CUP,
        }
    }
}

/// What a worker brings back, with the model and the way up it was made for.
struct Made<T> {
    what: T,
    tris: Arc<Vec<[u32; 3]>>,
    up: Vec3,
    to_mm: f32,
}

enum Out {
    Over(Made<Overhang>),
    Search(Made<Search>),
    Layers(Made<Layers>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Work {
    Over,
    Search,
    Layers,
}

struct Job {
    work: Work,
    progress: Progress,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<Out, Stop>>,
}

pub struct Orient {
    /// Resin rather than FDM.
    resin: bool,
    angle: f32,
    /// Which of the three show on the model.
    shown: u32,
    /// The overhang tint is on (and kept up to date as the model turns).
    want_over: bool,
    job: Option<Job>,
    over: Option<Made<Overhang>>,
    search: Option<Made<Search>>,
    layers: Option<Made<Layers>>,
    step: Option<(OKind, usize)>,
    /// A slider moved: look again once it is let go.
    again: bool,
    /// For the captures: open the panel, run these, step to this once it is found.
    pub env: bool,
    auto: Vec<Work>,
    auto_step: Option<OKind>,
    auto_turn: Option<usize>,
    /// For the captures: lie the model on its back at the start (a turn about x, in degrees).
    tilt: Option<f32>,
    /// And how far to turn the camera about its own x to look from below (degrees).
    look: Option<f32>,
    /// The last run's numbers, for the bench.
    pub last: Option<(&'static str, f32)>,
}

impl Default for Orient {
    fn default() -> Orient {
        Orient { resin: false, angle: 45.0, shown: printorient::SHOW_OVERHANG | printorient::SHOW_ISLANDS | printorient::SHOW_CUPS, want_over: false, job: None, over: None, search: None, layers: None, step: None, again: false, env: false, auto: Vec::new(), auto_step: None, auto_turn: None, tilt: None, look: None, last: None }
    }
}

impl Orient {
    /// `BARRO_ORIENT=fdm+over+search+angle50+step` or `resin+layers+step=cups`, with `turn1` to take the first suggestion, opens the Print check on these, for the captures.
    pub fn from_env() -> Orient {
        let mut o = Orient::default();
        if let Ok(v) = std::env::var("BARRO_ORIENT") {
            o.env = v.split('+').any(|w| matches!(w, "fdm" | "resin" | "over" | "search" | "layers" | "step"));
            for word in v.split('+') {
                match word {
                    "resin" => o.resin = true,
                    "fdm" => o.resin = false,
                    "over" => {
                        o.want_over = true;
                        o.auto_step = o.auto_step.or(Some(OKind::Overhang));
                    }
                    "search" => o.auto.push(Work::Search),
                    "layers" => o.auto.push(Work::Layers),
                    "step" | "step=over" => o.auto_step = Some(OKind::Overhang),
                    "step=islands" => o.auto_step = Some(OKind::Islands),
                    "step=cups" => o.auto_step = Some(OKind::Cups),
                    w if w.starts_with("look") => o.look = w[4..].parse().ok(),
                    w if w.starts_with("tilt") => o.tilt = w[4..].parse().ok(),
                    w if w.starts_with("angle") => o.angle = w[5..].parse().unwrap_or(45.0),
                    w if w.starts_with("turn") => o.auto_turn = w[4..].parse::<usize>().ok().map(|n| n.saturating_sub(1)),
                    _ => {}
                }
            }
        }
        o
    }

    pub(super) fn step_clear(&mut self) {
        self.step = None;
    }

    fn places(&self, k: OKind) -> Option<Vec<&Place>> {
        match k {
            OKind::Overhang => self.over.as_ref().map(|m| m.what.places.iter().collect()),
            OKind::Islands => self.layers.as_ref().map(|m| m.what.islands.iter().map(|i| &i.place).collect()),
            OKind::Cups => self.layers.as_ref().map(|m| m.what.cups.iter().map(|c| &c.place).collect()),
        }
    }

    /// The place the view is stepped to.
    pub(super) fn marker(&self) -> Option<&Place> {
        let (k, i) = self.step?;
        self.places(k)?.get(i).copied()
    }

    /// The bits of what is found and on, for the card.
    pub(super) fn bits(&self) -> Option<u32> {
        let mut b = 0;
        if self.over.is_some() {
            b |= self.shown & printorient::SHOW_OVERHANG;
        }
        if self.layers.is_some() {
            b |= self.shown & (printorient::SHOW_ISLANDS | printorient::SHOW_CUPS);
        }
        (self.over.is_some() || self.layers.is_some()).then_some(b)
    }
}

/// What a point's slot is worth when two things want it: the print check's marks over a wall's heat over an overhang's.
fn rank(slot: u8) -> u8 {
    match slot {
        0 => 0,
        printorient::SLOT_ISLAND | printorient::SLOT_CUP => 4,
        241..=244 => 3,
        1..=200 => 2,
        _ => 1,
    }
}

fn merge(parts: &[&Arc<Vec<u8>>]) -> Arc<Vec<u8>> {
    if parts.len() == 1 {
        return parts[0].clone();
    }
    let n = parts.iter().map(|p| p.len()).max().unwrap_or(0);
    Arc::new((0..n).map(|i| parts.iter().filter_map(|p| p.get(i).copied()).max_by_key(|&s| rank(s)).unwrap_or(0)).collect())
}

impl BarroApp {
    /// The way up on screen, in the model's own space.
    fn up_in_model(&self) -> Vec3 {
        (self.object.matrix3.inverse() * Vec3::Y).normalize_or_zero()
    }

    /// Paints the clay from whatever the print check and these have found (and takes the paint off when there is none).
    pub(super) fn heat_update(&mut self) {
        let mut parts: Vec<Arc<Vec<u8>>> = Vec::new();
        if let Some(d) = self.check_tint() {
            parts.push(d);
        }
        if let Some(m) = &self.orient.over {
            parts.push(Arc::new(m.what.tint.clone()));
        }
        if let Some(m) = &self.orient.layers {
            parts.push(Arc::new(m.what.tint.clone()));
        }
        if parts.is_empty() {
            if self.mesh.heat.is_some() && !self.splitfit.tinting() {
                self.mesh.heat = None;
                self.restream();
            }
            return;
        }
        let refs: Vec<&Arc<Vec<u8>>> = parts.iter().collect();
        self.mesh.heat = Some(merge(&refs));
        self.restream();
    }

    /// Forgets what was found for another model, and for another way up (the overhangs are looked at again by themselves).
    fn orient_keep_honest(&mut self, ctx: &Context) {
        let tris = self.mesh.tris.clone();
        let up = self.up_in_model();
        let mut changed = false;
        let o = &mut self.orient;
        if o.over.as_ref().is_some_and(|m| !Arc::ptr_eq(&m.tris, &tris)) {
            o.over = None;
            changed = true;
        }
        if o.layers.as_ref().is_some_and(|m| !Arc::ptr_eq(&m.tris, &tris)) {
            o.layers = None;
            changed = true;
        }
        if o.search.as_ref().is_some_and(|m| !Arc::ptr_eq(&m.tris, &tris)) {
            o.search = None;
        }
        // Turned: the islands and cups were for another way up.
        if o.layers.as_ref().is_some_and(|m| m.up.dot(up) < 0.9999) {
            o.layers = None;
            changed = true;
        }
        if o.search.as_ref().is_some_and(|m| m.up.dot(up) < 0.9999) {
            o.search = None;
        }
        if o.step.is_some_and(|(k, i)| o.places(k).is_none_or(|p| i >= p.len())) {
            o.step = None;
        }
        if changed {
            self.heat_update();
        }
        // The overhangs: looked at again as the model turns or the angle moves, once the mouse is up.
        let o = &self.orient;
        let stale = o.over.as_ref().is_some_and(|m| m.up.dot(up) < 0.9999 || (m.what.angle - o.angle).abs() > 0.01);
        let wanted = o.want_over && (o.over.is_none() || stale);
        if wanted && o.job.is_none() && !ctx.input(|i| i.pointer.any_down()) && self.orient_can().is_ok() {
            self.orient_start(ctx, Work::Over);
        }
    }

    fn orient_can(&self) -> Result<(), &'static str> {
        if self.swapping() || self.history.busy() || self.mask_tools.busy() || self.active.is_some() || self.fixes.busy() {
            return Err("Wait for what's under way to finish");
        }
        if self.mesh.tris.len() < 4 {
            return Err("There's too little of the model to look at");
        }
        Ok(())
    }

    /// The layer height of the printer chosen under Fit to the printer (a resin printer's own; half the nozzle for FDM), and the grid the layers are looked at on.
    fn orient_grain(&self) -> (f32, f32) {
        let fit = &self.printcut.fit;
        let layer = if self.orient.resin {
            if fit.printer == Printer::Resin { fit.layer } else { 0.05 }
        } else {
            fit.nozzle * 0.5
        };
        (layer, (layer * 4.0).clamp(0.1, 0.4))
    }

    fn orient_start(&mut self, ctx: &Context, work: Work) {
        if self.orient.job.is_some() {
            return;
        }
        if let Err(why) = self.orient_can() {
            self.files.say(why);
            return;
        }
        let snap = self.snapshot_active();
        let to_mm = self.mm_per_unit();
        let up = self.up_in_model();
        let angle = self.orient.angle;
        let (layer_mm, pitch_mm) = self.orient_grain();
        let progress = Progress::default();
        let cancel = Arc::new(AtomicBool::new(false));
        let (p, c, ctx2) = (progress.clone(), cancel.clone(), ctx.clone());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool().install(|| {
                    let scene = snap.into_scene();
                    let say = |f: f32| {
                        p.set(f);
                        ctx2.request_repaint();
                    };
                    let ctl = Ctl { say: &say, cancel: &c };
                    let bed = 0.25 / to_mm;
                    let tris = scene.tris.clone();
                    Ok(match work {
                        Work::Over => Out::Over(Made { what: printorient::overhang(&scene.pos, &scene.tris, up, angle, bed, to_mm), tris, up, to_mm }),
                        Work::Search => Out::Search(Made { what: printorient::search_orientation(&scene.pos, &scene.tris, up, angle, bed, &ctl)?, tris, up, to_mm }),
                        Work::Layers => {
                            // The layers are the printer's own (the Fit to the printer panel's layer height for resin, half the nozzle for FDM), and the grid
                            // across them a quarter as fine as a layer is thick, so a feature a layer or two thick isn't lost between cells.
                            let o = LayerOptions { up, pitch: pitch_mm / to_mm, layer: layer_mm / to_mm, max_columns: 1_000_000, max_layers: 6000, max_cells: 1_200_000_000, to_mm };
                            Out::Layers(Made { what: printorient::layers(&scene.pos, &scene.tris, &o, &ctl)?, tris, up, to_mm })
                        }
                    })
                })
            }));
            let done = done.unwrap_or_else(|_| Err(Stop::Failed("something went wrong inside Barro while doing this".to_string())));
            let _ = tx.send(done);
            ctx2.request_repaint();
        });
        self.orient.job = Some(Job { work, progress, cancel, rx });
    }

    /// Once a frame, with the print check: takes a finished job, keeps what was found honest, runs what the captures asked for.
    pub(super) fn orient_frame(&mut self, ctx: &Context) {
        if self.orient.env && !self.check.open {
            self.check.open = true;
        }
        if self.orient.tilt.is_some() && !self.mesh_new && !self.mesh.pos.is_empty() {
            let deg = self.orient.tilt.take().unwrap_or(0.0);
            let c = self.object.transform_point3(self.mesh.bounds().centre());
            self.object = Affine3A::from_translation(c) * Affine3A::from_rotation_x(deg.to_radians()) * Affine3A::from_translation(-c) * self.object;
            self.drawn = None;
        }
        if let Some(deg) = self.orient.look.take() {
            let right = self.cam.view().inverse().x_axis.truncate();
            self.cam.rot = (Quat::from_axis_angle(right, deg.to_radians()) * self.cam.rot).normalize();
        }
        if let Some(job) = &self.orient.job {
            match job.rx.try_recv() {
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
                Err(TryRecvError::Disconnected) => self.orient.job = None,
                Ok(result) => {
                    let job = self.orient.job.take().unwrap();
                    match result {
                        Err(Stop::Cancelled) => {}
                        Err(Stop::Failed(why)) => self.files.problem = Some(format!("Couldn't look at how it stands: {why}.")),
                        Ok(out) => {
                            let same = |t: &Arc<Vec<[u32; 3]>>| Arc::ptr_eq(t, &self.mesh.tris);
                            match out {
                                Out::Over(m) if same(&m.tris) => {
                                    self.orient.last = Some(("overhang tint", m.what.ms));
                                    self.orient.over = Some(m);
                                    self.heat_update();
                                    if self.orient.auto_step == Some(OKind::Overhang) {
                                        self.orient.auto_step = None;
                                        self.orient_step(OKind::Overhang, true);
                                    }
                                }
                                Out::Search(m) if same(&m.tris) => {
                                    self.orient.last = Some(("orientation search", m.what.ms));
                                    let n = m.what.best.len();
                                    self.files.say(if n == 0 { "It already stands about as well as it can".to_string() } else { format!("{n} better ways to stand it, tried {} turns", m.what.tried) });
                                    self.orient.search = Some(m);
                                    if let Some(i) = self.orient.auto_turn.take() {
                                        self.orient_turn(i);
                                    }
                                }
                                Out::Layers(m) if same(&m.tris) => {
                                    self.orient.last = Some(("islands and cups", m.what.ms));
                                    self.files.say(format!("{} islands and {} suction cups, looked at in {:.0} ms", m.what.islands.len(), m.what.cups.len(), m.what.ms));
                                    self.orient.layers = Some(m);
                                    self.heat_update();
                                    if let Some(k) = self.orient.auto_step.take_if(|k| *k != OKind::Overhang) {
                                        self.orient_step(k, true);
                                    }
                                }
                                _ => {}
                            }
                            let _ = job;
                        }
                    }
                }
            }
        }
        self.orient_keep_honest(ctx);
        if self.orient.job.is_none() && self.orient_can().is_ok() && !self.mesh_new {
            if let Some(w) = self.orient.auto.first().copied() {
                self.orient.auto.remove(0);
                self.orient_start(ctx, w);
            }
        }
    }

    /// Steps the view to the next (or the one before) of a kind.
    fn orient_step(&mut self, kind: OKind, forward: bool) {
        let Some(list) = self.orient.places(kind) else { return };
        let n = list.len();
        if n == 0 {
            return;
        }
        let next = match self.orient.step {
            Some((k, i)) if k == kind => if forward { (i + 1) % n } else { (i + n - 1) % n },
            _ => 0,
        };
        let place = list[next].clone();
        self.orient.step = Some((kind, next));
        self.orient.shown |= kind.bit();
        self.check_step_clear();
        self.drawn = None;
        let scale = self.object.matrix3.x_axis.length();
        let at = self.object.transform_point3(place.at);
        let model = self.mesh.bounds().radius() * scale;
        self.cam.frame(at, (place.size * scale * 3.0).max(model * 0.4).min(model));
    }

    /// Turns the model to the `i`th suggestion: about its middle, so that way is up. One undo step.
    fn orient_turn(&mut self, i: usize) {
        let Some(up) = self.orient.search.as_ref().and_then(|m| m.what.best.get(i)).map(|c| c.up) else { return };
        let old = self.object;
        let now = (old.matrix3 * up).normalize_or_zero();
        let q = Quat::from_rotation_arc(now, Vec3::Y);
        let c = old.transform_point3(self.mesh.bounds().centre());
        self.object = Affine3A::from_translation(c) * Affine3A::from_quat(q) * Affine3A::from_translation(-c) * old;
        self.history.push_place(old, self.object, "Turn to print");
        self.cam.frame(c, self.mesh.bounds().radius() * self.object.matrix3.x_axis.length() * 1.1);
        self.drawn = None;
        self.files.changed();
        self.files.say("Turned to the way suggested: undo puts it back");
    }

    /// The bottom of the Print check panel.
    pub(super) fn orient_section(&mut self, ui: &mut egui::Ui, ctx: &Context) {
        let p = pal();
        ui.add_space(4.0);
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(RichText::new("How it stands").font(theme::semibold(12.5)).color(p.text));
            let resin = self.orient.resin;
            if ui.selectable_label(!resin, "FDM").on_hover_text("Overhangs and a better way to stand the part").clicked() && resin {
                self.orient.resin = false;
            }
            if ui.selectable_label(resin, "Resin").on_hover_text("Islands and suction cups for the way the part stands").clicked() && !resin {
                self.orient.resin = true;
            }
        });
        ui.label(RichText::new("The way it stands in the view: up is up on screen and the plate is the floor.").font(theme::medium(11.5)).color(p.text_3));
        let busy = self.orient.job.as_ref().map(|j| (j.work, j.progress.get()));
        if !self.orient.resin {
            self.orient_row(ui, OKind::Overhang, "Overhangs", "Faces leaning out past the angle below, from pale orange just past it to deep red for a flat ceiling. A face lying on the plate isn't one");
            ui.horizontal(|ui| {
                ui.label("Past");
                let before = self.orient.angle;
                let slider = ui.add(egui::Slider::new(&mut self.orient.angle, 20.0..=80.0).suffix(" degrees").integer()).on_hover_text("From upright: 45 is what most FDM printers manage without support. Flatter than this needs it");
                if self.orient.angle != before {
                    self.orient.again = true;
                }
                if self.orient.again && !ui.input(|i| i.pointer.any_down()) && !slider.dragged() {
                    self.orient.again = false;
                    self.orient.search = None;
                }
            });
            ui.horizontal(|ui| {
                let idle = self.orient.job.is_none();
                if ui.add_enabled(idle, egui::Button::new("Suggest a way to stand it")).on_hover_text("Tries turns of the model on a worker: what needs support, and how much of that rests on the model itself and leaves marks. Shows the best three").clicked() {
                    self.orient_start(ctx, Work::Search);
                }
                if let Some((Work::Search, f)) = busy {
                    ui.label(RichText::new(format!("Trying {:.0}%", f * 100.0)).font(theme::mono(12.0)).color(p.text_2));
                    if ui.small_button("Stop").clicked() {
                        self.orient_stop();
                    }
                }
            });
            let mut turn = None;
            if let Some(m) = &self.orient.search {
                let s = &m.what;
                ui.label(RichText::new(format!("As it stands: {:.1}% needs support, {:.1}% of the surface on the model itself", s.now.over * 100.0, s.now.contact * 100.0)).font(theme::medium(11.5)).color(p.text_3));
                if s.best.is_empty() {
                    ui.label(RichText::new("Nothing tried does better: it stands about as well as it can.").color(p.text_2));
                }
                for (i, c) in s.best.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{}. {}", i + 1, c.how)).color(p.text));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Turn to this").on_hover_text("Turns the model about its middle so this way is up. One undo step").clicked() {
                                turn = Some(i);
                            }
                            ui.label(RichText::new(format!("{:.1}% over, {:.1}% on it", c.over * 100.0, c.contact * 100.0)).font(theme::mono(11.5)).color(p.text_2));
                        });
                    });
                }
                ui.label(RichText::new(format!("{} turns tried in {:.0} ms", s.tried, s.ms)).font(theme::mono(11.0)).color(p.text_3));
            }
            if let Some(i) = turn {
                self.orient_turn(i);
            }
        } else {
            ui.horizontal(|ui| {
                let idle = self.orient.job.is_none();
                if ui.add_enabled(idle, egui::Button::new("Look for islands and cups")).on_hover_text("Slices the model on a worker, layer by layer, for the way it stands. It has to be closed").clicked() {
                    self.orient_start(ctx, Work::Layers);
                }
                if let Some((Work::Layers, f)) = busy {
                    ui.label(RichText::new(format!("Slicing {:.0}%", f * 100.0)).font(theme::mono(12.0)).color(p.text_2));
                    if ui.small_button("Stop").clicked() {
                        self.orient_stop();
                    }
                }
            });
            self.orient_row(ui, OKind::Islands, "Islands", "A piece of a layer that sits on nothing in the layer before: it would be printed in mid-air, so it needs a support. Painted where it starts");
            self.orient_row(ui, OKind::Cups, "Suction cups", "A hollow shut all round and underneath but open towards the screen: the screen seals it and the part is pulled as it peels. Tilt the part, or give the hollow a way for air to get in");
            if let Some(m) = &self.orient.layers {
                let l = &m.what;
                ui.label(RichText::new(format!("Looked at in {:.2} mm layers on a {:.2} mm grid, {} x {} columns and layers, {:.0} ms ({:.0} for the rays up each column, {:.0} for the layers)", l.layer * m.to_mm, l.pitch * m.to_mm, crate::io::group_digits(l.columns), l.layers, l.ms, l.rays_ms, l.layers_ms)).font(theme::mono(11.0)).color(p.text_3));
            } else if self.orient.job.is_none() {
                ui.label(RichText::new("Press the button to look for islands and cups.").font(theme::medium(11.5)).color(p.text_3));
            }
        }
        if let Some(pl) = self.orient.marker() {
            ui.label(RichText::new(pl.what.clone()).font(theme::medium(12.0)).color(p.accent));
        }
    }

    fn orient_stop(&mut self) {
        if let Some(j) = self.orient.job.take() {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// One kind's row: the swatch, whether it shows, its name, how many there are and stepping through them.
    fn orient_row(&mut self, ui: &mut egui::Ui, kind: OKind, name: &str, about: &str) {
        let p = pal();
        let places = self.orient.places(kind);
        let found = places.is_some();
        let n = match kind {
            OKind::Overhang => self.orient.over.as_ref().map_or(0, |m| m.what.patches),
            _ => places.as_ref().map_or(0, |v| v.len()),
        };
        let total = places.as_ref().map_or(0, |v| v.len());
        let mut step = None;
        let mut over_on = self.orient.want_over;
        let mut show_on = self.orient.shown & kind.bit() != 0;
        ui.horizontal(|ui| {
            let (sw, _) = ui.allocate_exact_size(Vec2::new(12.0, 12.0), Sense::hover());
            let [r, g, b] = printorient::colour_of(kind.slot());
            ui.painter().rect_filled(sw, 3.0, Color32::from_rgb(r, g, b));
            if kind == OKind::Overhang {
                ui.checkbox(&mut over_on, "").on_hover_text("Show the overhangs on the model, looked at again as you turn it");
            } else {
                ui.checkbox(&mut show_on, "").on_hover_text("Show it on the model");
            }
            let label = ui.label(RichText::new(name).color(if found && n == 0 { p.text_3 } else { p.text })).on_hover_text(about);
            ui.add_space((118.0 - label.rect.width()).max(0.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if found && n > 0 {
                    let here = self.orient.step.filter(|(k, _)| *k == kind).map(|(_, i)| i + 1);
                    if ui.small_button("\u{25b6}").on_hover_text("Show me the next").clicked() {
                        step = Some(true);
                    }
                    if ui.small_button("\u{25c0}").on_hover_text("Show me the one before").clicked() {
                        step = Some(false);
                    }
                    ui.label(RichText::new(match here {
                        Some(i) => format!("{i} of {total}"),
                        None => "Show me".to_string(),
                    }).font(theme::mono(11.5)).color(p.text_2));
                }
                let text = if !found { "-".to_string() } else if n == 0 { "none".to_string() } else { n.to_string() };
                ui.label(RichText::new(text).font(theme::mono(12.0)).color(if found && n > 0 { p.warn } else { p.text_3 }));
            });
        });
        if kind == OKind::Overhang {
            if over_on != self.orient.want_over {
                self.orient.want_over = over_on;
                if !over_on {
                    self.orient.over = None;
                    if self.orient.step.is_some_and(|(k, _)| k == OKind::Overhang) {
                        self.orient.step = None;
                    }
                    self.heat_update();
                }
            }
        } else if show_on != (self.orient.shown & kind.bit() != 0) {
            self.orient.shown ^= kind.bit();
            self.drawn = None;
        }
        if let Some(f) = step {
            self.orient_step(kind, f);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stronger_thing_wins_a_point_two_want() {
        let walls = Arc::new(vec![0, 50, 0, 120, 0]);
        let over = Arc::new(vec![210, 215, 0, 230, 0]);
        let marks = Arc::new(vec![0, 0, 0, 244, 246]);
        let m = merge(&[&walls, &over, &marks]);
        // A wall's heat beats an overhang's, a mark beats a heat, and what only one has stays.
        assert_eq!(*m, vec![210, 50, 0, 244, 246]);
        assert!(Arc::ptr_eq(&merge(&[&walls]), &walls), "one source is used as it is");
    }
}
