//! The window's side of **Plate** (`printplate.rs` is the work): each part of a kit laid on its cut face (or its largest flat face, or one you pick),
//! turned to the least room it takes, and packed onto the build plate of a printer from the Split to fit list, with a gap between parts and
//! more plates if they don't all fit. The parts are moved where they land (**Put back** or Undo takes them back, and both are undone in turn), the plates are drawn on the floor, and
//! **Export plates** writes one STL or 3MF for each through the export dialog.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use egui::{Align2, Color32, Context, Pos2, Rect, RichText, Stroke};
use glam::{Affine3A, Vec3, Vec4};

use super::BarroApp;
use super::levels::pool;
use super::printsplit::PRESETS;
use crate::io::{Format, Progress};
use crate::printplate::{self, Item, Layout, Options, Rule};
use crate::remesh::{Ctl, Stop};
use crate::theme::{self, pal};

pub(super) struct Laid {
    /// The objects laid out (by their ids, in the order of the layout), and their names.
    ids: Vec<u64>,
    names: Vec<String>,
    layout: Layout,
    /// The plate in the scene's units, and how far apart plates are along x.
    plate: [f32; 2],
    pitch: f32,
}

/// Where the parts stood and what the plate held, as an undo of laying out or putting back keeps it (`sceneundo.rs`); swapped with the window's.
pub(super) struct PlateSide {
    places: Vec<(u64, Affine3A)>,
    laid: Option<Laid>,
    before: Vec<(u64, Affine3A)>,
}

type Made = Result<(Vec<u64>, Vec<String>, Layout), Stop>;

pub struct PlateUi {
    pub open: bool,
    /// An index into `PRESETS`, or `PRESETS.len()` for the size typed in.
    preset: usize,
    custom_mm: [f32; 2],
    spacing_mm: f32,
    margin_mm: f32,
    rule: Rule,
    /// A face picked for the object in hand: the way it faces, in the object's own space, by object id.
    picks: HashMap<u64, Vec3>,
    picking: bool,
    job: Option<(Receiver<Made>, Progress)>,
    laid: Option<Laid>,
    /// Where each object stood before the layout, to put them back.
    before: Vec<(u64, Affine3A)>,
    /// The next export writes a file for each plate.
    pub export_plates: bool,
    /// For the captures: lay out after this many frames.
    auto: Option<u32>,
    pub last_ms: Option<f32>,
}

impl Default for PlateUi {
    fn default() -> PlateUi {
        PlateUi { open: false, preset: 0, custom_mm: [220.0, 220.0], spacing_mm: 3.0, margin_mm: 5.0, rule: Rule::CutFace, picks: HashMap::new(), picking: false, job: None, laid: None, before: Vec::new(), export_plates: false, auto: None, last_ms: None }
    }
}

impl PlateUi {
    /// `BARRO_PLATE=prusa+largest+spacing5+go` opens the panel on a printer (a word of its name, or `120x120`), the largest-face rule and a gap, and lays out, for the captures.
    pub fn from_env() -> PlateUi {
        let mut p = PlateUi::default();
        if let Ok(v) = std::env::var("BARRO_PLATE") {
            p.open = true;
            for word in v.split('+') {
                match word {
                    "go" => p.auto = Some(40),
                    "largest" => p.rule = Rule::Largest,
                    w if w.starts_with("spacing") => p.spacing_mm = w[7..].parse().unwrap_or(3.0),
                    w if w.contains('x') && w.chars().next().is_some_and(|c| c.is_ascii_digit()) => {
                        let n: Vec<f32> = w.split('x').filter_map(|v| v.parse().ok()).collect();
                        if n.len() == 2 {
                            p.custom_mm = [n[0], n[1]];
                            p.preset = PRESETS.len();
                        }
                    }
                    w => {
                        if let Some(i) = PRESETS.iter().position(|(name, _)| name.to_lowercase().contains(w)) {
                            p.preset = i;
                        }
                    }
                }
            }
        }
        p
    }

    fn plate_mm(&self) -> [f32; 2] {
        match PRESETS.get(self.preset) {
            Some((_, v)) => [v[0], v[1]],
            None => self.custom_mm,
        }
    }
}

impl BarroApp {
    /// A click in the view while a face is being picked for the object in hand. Returns whether it took the click.
    pub(super) fn plate_press(&mut self, rect: Rect, p: Pos2) -> bool {
        if !self.plate.picking || !self.plate.open {
            return false;
        }
        let (o, d) = self.ray(rect, p);
        if let Some((_, tri)) = self.mesh.raycast(o, d) {
            let [a, b, c] = self.mesh.tris[tri as usize].map(|v| self.mesh.pos[v as usize]);
            let mut n = (b - a).cross(c - a).normalize_or_zero();
            // The way out of the surface, towards the viewer.
            if n.dot(d) > 0.0 {
                n = -n;
            }
            let id = self.objs.current().id;
            self.plate.picks.insert(id, n);
            self.files.say("That face goes down on the plate");
        }
        self.plate.picking = false;
        true
    }

    /// The objects that are laid out: those that go into an export, by place in the list.
    fn plate_objects(&self) -> Vec<usize> {
        let v: Vec<usize> = (0..self.objs.len()).filter(|&i| self.objs.exported(i)).collect();
        if v.is_empty() { vec![self.objs.active] } else { v }
    }

    fn plate_start(&mut self, ctx: &Context) {
        if self.plate.job.is_some() {
            return;
        }
        if let Err(why) = self.can_fix() {
            self.files.say(why);
            return;
        }
        let order = self.plate_objects();
        let ids: Vec<u64> = order.iter().map(|&i| self.objs.list[i].id).collect();
        let picks: Vec<Option<Vec3>> = ids.iter().map(|id| self.plate.picks.get(id).copied()).collect();
        let unit = self.print.unit.mm();
        let mm = self.plate.plate_mm();
        let o = Options { plate: [mm[0] / unit, mm[1] / unit], spacing: self.plate.spacing_mm / unit, margin: self.plate.margin_mm / unit, bed: 0.1 / unit, rule: self.plate.rule };
        let snap = self.snapshot_of(|o, i| o.exported(i));
        let progress = Progress::default();
        let (p, ctx2) = (progress.clone(), ctx.clone());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool().install(|| {
                    let scene = snap.into_scene();
                    let all: Vec<&crate::io::Scene> = std::iter::once(&scene).chain(scene.more.iter()).collect();
                    let names: Vec<String> = all.iter().enumerate().map(|(k, s)| if k == 0 && !s.props.name.is_empty() { s.props.name.clone() } else { s.name.clone() }).collect();
                    let items: Vec<Item> = all
                        .iter()
                        .enumerate()
                        .map(|(k, s)| Item { name: names[k].clone(), pos: &s.pos, tris: &s.tris, sets: &s.sets, transform: Affine3A::from_cols_array(&s.props.transform), pick: picks.get(k).copied().flatten() })
                        .collect();
                    let say = |f: f32| {
                        p.set(f);
                        ctx2.request_repaint();
                    };
                    let cancel = std::sync::atomic::AtomicBool::new(false);
                    let layout = printplate::lay_out(&items, &o, &Ctl { say: &say, cancel: &cancel })?;
                    Ok((ids, names, layout))
                })
            }));
            let done: Made = done.unwrap_or_else(|_| Err(Stop::Failed("something went wrong inside Barro while doing this".to_string())));
            let _ = tx.send(done);
            ctx2.request_repaint();
        });
        self.plate.job = Some((rx, progress));
    }

    /// Moves each object to where the layout put it, keeping where it stood to put it back. Gives where each stood just before.
    fn plate_apply(&mut self) -> Vec<(u64, Affine3A)> {
        let Some(l) = &self.plate.laid else { return Vec::new() };
        self.objs.current_mut().transform = self.object;
        let mut before = Vec::new();
        let moves: Vec<(u64, Affine3A)> = l.ids.iter().copied().zip(l.layout.items.iter().map(|p| p.transform)).collect();
        for (id, t) in moves {
            let Some(i) = self.objs.index_of(id) else { continue };
            before.push((id, self.objs.list[i].transform));
            self.objs.list[i].transform = t;
            if i == self.objs.active {
                self.object = t;
            }
        }
        let first = self.plate.before.is_empty();
        if first {
            self.plate.before.clone_from(&before);
        }
        self.drawn = None;
        self.files.changed();
        let l = self.plate.laid.as_ref().unwrap();
        self.cam.frame(Vec3::new((l.layout.plates as f32 - 1.0) * l.pitch * 0.5, 0.0, 0.0), ((l.layout.plates as f32 - 1.0) * l.pitch + l.plate[0]) * 0.55);
        // The first time, from above, so the plates on the floor can be seen.
        if first {
            let right = self.cam.view().inverse().x_axis.truncate();
            self.cam.rot = (glam::Quat::from_axis_angle(right, -45f32.to_radians()) * self.cam.rot).normalize();
        }
        before
    }

    /// Sets the parts where they stood before the layout. One undo puts them on the plate again.
    fn plate_put_back(&mut self) {
        self.objs.current_mut().transform = self.object;
        let before = std::mem::take(&mut self.plate.before);
        let mut places = Vec::new();
        for &(id, t) in &before {
            if let Some(i) = self.objs.index_of(id) {
                places.push((id, self.objs.list[i].transform));
                self.objs.list[i].transform = t;
                if i == self.objs.active {
                    self.object = t;
                }
            }
        }
        let laid = self.plate.laid.take();
        self.scene_note(super::sceneundo::Side::Plate(PlateSide { places, laid, before }));
        self.drawn = None;
        self.files.changed();
    }

    /// Undo or redo of a layout or a Put back: the parts and the plate take what `side` holds, and it takes what they had.
    pub(super) fn plate_swap(&mut self, side: &mut PlateSide) {
        self.objs.current_mut().transform = self.object;
        for (id, t) in &mut side.places {
            if let Some(i) = self.objs.index_of(*id) {
                std::mem::swap(&mut self.objs.list[i].transform, t);
                if i == self.objs.active {
                    self.object = self.objs.list[i].transform;
                }
            }
        }
        std::mem::swap(&mut side.laid, &mut self.plate.laid);
        std::mem::swap(&mut side.before, &mut self.plate.before);
        self.rev += 1;
    }

    /// The groups of objects in the export about to be written, by place in what it holds, and how far each plate is from the first.
    pub(super) fn plate_groups(&mut self, order: &[usize]) -> Option<(Vec<Vec<usize>>, Vec<f32>)> {
        if !std::mem::take(&mut self.plate.export_plates) {
            return None;
        }
        let l = self.plate.laid.as_ref()?;
        let mut groups: Vec<Vec<usize>> = vec![Vec::new(); l.layout.plates];
        for (k, &i) in order.iter().enumerate() {
            let id = self.objs.list[i].id;
            if let Some(at) = l.ids.iter().position(|&x| x == id) {
                groups[l.layout.items[at].plate].push(k);
            }
        }
        let shift = (0..l.layout.plates).map(|k| k as f32 * l.pitch).collect();
        Some((groups, shift))
    }

    pub(super) fn plate_frame(&mut self, ctx: &Context) {
        if let Some((rx, _)) = &self.plate.job {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
                Err(TryRecvError::Disconnected) => self.plate.job = None,
                Ok(result) => {
                    self.plate.job = None;
                    match result {
                        Err(Stop::Cancelled) => {}
                        Err(Stop::Failed(why)) => self.files.problem = Some(format!("Couldn't lay the parts out: {why}.")),
                        Ok((ids, names, layout)) => {
                            let unit = self.print.unit.mm();
                            let mm = self.plate.plate_mm();
                            let plate = [mm[0] / unit, mm[1] / unit];
                            let big = layout.items.iter().filter(|p| !p.fits).count();
                            self.plate.last_ms = Some(layout.ms);
                            let n = layout.plates;
                            self.files.say(format!(
                                "{} laid on {n} {}{}",
                                if ids.len() == 1 { "1 part".to_string() } else { format!("{} parts", ids.len()) },
                                if n == 1 { "plate" } else { "plates" },
                                if big > 0 { format!("; {big} too big for a plate") } else { String::new() }
                            ));
                            let was = (self.plate.laid.take(), self.plate.before.clone());
                            self.plate.laid = Some(Laid { ids, names, layout, plate, pitch: plate[0] * 1.25 });
                            let places = self.plate_apply();
                            self.scene_note(super::sceneundo::Side::Plate(PlateSide { places, laid: was.0, before: was.1 }));
                        }
                    }
                }
            }
        }
        if let Some(left) = self.plate.auto {
            if left > 0 {
                self.plate.auto = Some(left - 1);
                ctx.request_repaint();
            } else if self.can_fix().is_ok() && !self.mesh_new && self.objs.many() {
                self.plate.auto = None;
                self.plate_start(ctx);
            }
        }
        if self.plate.export_plates && self.print.export.is_none() && !self.picking_a_file() {
            self.plate.export_plates = false;
        }
        self.plate_panel(ctx);
    }

    fn plate_panel(&mut self, ctx: &Context) {
        if !self.plate.open {
            return;
        }
        let p = pal();
        let mut open = true;
        let (mut go, mut back, mut export) = (false, false, None);
        let can = self.can_fix().is_ok();
        let busy = self.plate.job.as_ref().map(|j| j.1.get());
        egui::Window::new("Plate").open(&mut open).collapsible(false).resizable(false).anchor(Align2::RIGHT_TOP, [-16.0 - crate::layout::right_in(ctx), 64.0]).show(ctx, |ui| {
            ui.set_min_width(340.0);
            ui.label(RichText::new("Lay each part on a face and fit them on the build plate, ready to slice.").color(p.text_2));
            ui.add_space(4.0);
            let names: Vec<String> = PRESETS.iter().map(|(n, v)| format!("{n}, {:.0} x {:.0}", v[0], v[1])).collect();
            ui.horizontal(|ui| {
                ui.label("Printer");
                let shown = if self.plate.preset < PRESETS.len() { names[self.plate.preset].clone() } else { "Your own size".to_string() };
                egui::ComboBox::from_id_salt("plate printer").selected_text(shown).width(250.0).show_ui(ui, |ui| {
                    for (i, n) in names.iter().enumerate() {
                        ui.selectable_value(&mut self.plate.preset, i, n);
                    }
                    ui.selectable_value(&mut self.plate.preset, PRESETS.len(), "Your own size");
                });
            });
            if self.plate.preset >= PRESETS.len() {
                ui.horizontal(|ui| {
                    ui.label("Plate");
                    ui.add(egui::DragValue::new(&mut self.plate.custom_mm[0]).range(20.0..=2000.0).suffix(" mm"));
                    ui.label("\u{d7}");
                    ui.add(egui::DragValue::new(&mut self.plate.custom_mm[1]).range(20.0..=2000.0).suffix(" mm"));
                });
            }
            ui.horizontal(|ui| {
                ui.label("Gap");
                ui.add(egui::DragValue::new(&mut self.plate.spacing_mm).range(0.0..=30.0).speed(0.1).suffix(" mm")).on_hover_text("Between parts. Resin can take 2; FDM wants 3 to 5 for skirts and brims");
                ui.label("Edge");
                ui.add(egui::DragValue::new(&mut self.plate.margin_mm).range(0.0..=30.0).speed(0.1).suffix(" mm")).on_hover_text("Kept clear all round the plate");
            });
            ui.horizontal(|ui| {
                ui.label("Lay it on");
                ui.selectable_value(&mut self.plate.rule, Rule::CutFace, "Its cut face").on_hover_text("The face a cut left, if it can rest on the plate. A cut face with pegs standing out of it can't, so that part takes its largest flat face");
                ui.selectable_value(&mut self.plate.rule, Rule::Largest, "Its largest flat face");
            });
            ui.horizontal(|ui| {
                let on = self.plate.picking;
                if ui.selectable_label(on, "Pick a face\u{2026}").on_hover_text("Then click on the object in hand: that face goes down on the plate, whatever it is").clicked() {
                    self.plate.picking = !on;
                }
                let id = self.objs.current().id;
                if ui.add_enabled(self.plate.picks.contains_key(&id), egui::Button::new("Forget it")).clicked() {
                    self.plate.picks.remove(&id);
                }
                if !self.plate.picks.is_empty() {
                    ui.label(RichText::new(format!("{} picked", self.plate.picks.len())).font(theme::medium(11.5)).color(p.text_3));
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(can && busy.is_none(), egui::Button::new(if self.plate.laid.is_some() { "Lay out again" } else { "Lay out" })).on_hover_text("Moves each part (the dowels too) onto the plate. Works out where on a worker; Put back, or Undo, sets them as they were").clicked() {
                    go = true;
                }
                if ui.add_enabled(!self.plate.before.is_empty(), egui::Button::new("Put back")).clicked() {
                    back = true;
                }
                if let Some(f) = busy {
                    ui.label(RichText::new(format!("{:.0}%", f * 100.0)).font(theme::mono(12.0)).color(p.text_2));
                }
            });
            if let Some(l) = &self.plate.laid {
                ui.add_space(4.0);
                ui.separator();
                let n = l.layout.plates;
                ui.label(RichText::new(format!("{} {} of {:.0} x {:.0} mm", n, if n == 1 { "plate" } else { "plates" }, self.plate.plate_mm()[0], self.plate.plate_mm()[1])).font(theme::semibold(12.5)).color(p.text));
                for k in 0..n {
                    let on: Vec<&str> = l.layout.items.iter().enumerate().filter(|(_, it)| it.plate == k).map(|(i, _)| l.names[i].as_str()).collect();
                    ui.label(RichText::new(format!("Plate {}: {} ({:.0}% full)", k + 1, on.join(", "), l.layout.used[k] * 100.0)).font(theme::medium(11.5)).color(p.text_2));
                }
                for (it, name) in l.layout.items.iter().zip(&l.names) {
                    let col = if it.fits { p.text_3 } else { p.warn };
                    ui.label(RichText::new(format!("{name}: {} ({:.0} x {:.0} mm){}", it.how, it.footprint.x * self.print.unit.mm(), it.footprint.y * self.print.unit.mm(), if it.fits { "" } else { ", too big for a plate" })).font(theme::medium(11.0)).color(col));
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("Export plates as STL\u{2026}").on_hover_text("One file for each plate, named after the file you choose with the plate's number").clicked() {
                        export = Some(Format::Stl);
                    }
                    if ui.button("3MF\u{2026}").clicked() {
                        export = Some(Format::Threemf);
                    }
                });
                if let Some(ms) = self.plate.last_ms {
                    ui.label(RichText::new(format!("Laid out in {ms:.0} ms")).font(theme::mono(11.0)).color(p.text_3));
                }
            }
        });
        if !open {
            self.plate.open = false;
            self.plate.picking = false;
        }
        if go {
            self.plate_start(ctx);
        }
        if back {
            self.plate_put_back();
        }
        if let Some(f) = export {
            self.plate.export_plates = true;
            self.export_options_open(f);
        }
    }

    /// The plates drawn on the floor, each with its number.
    pub(super) fn plate_paint(&self, painter: &egui::Painter, rect: Rect) {
        let Some(l) = &self.plate.laid else { return };
        if !self.plate.open {
            return;
        }
        let aspect = rect.width() / rect.height().max(1.0);
        let vp = self.cam.projection(aspect) * self.cam.view();
        let project = |w: Vec3| -> Option<Pos2> {
            let c = vp * Vec4::new(w.x, w.y, w.z, 1.0);
            (c.w > 1e-6).then(|| Pos2::new(rect.min.x + (c.x / c.w * 0.5 + 0.5) * rect.width(), rect.min.y + (0.5 - c.y / c.w * 0.5) * rect.height()))
        };
        let a = pal().accent;
        for k in 0..l.layout.plates {
            let cx = k as f32 * l.pitch;
            let (hw, hd) = (l.plate[0] * 0.5, l.plate[1] * 0.5);
            let quad: Vec<Pos2> = [(-hw, -hd), (hw, -hd), (hw, hd), (-hw, hd)].iter().filter_map(|&(x, z)| project(Vec3::new(cx + x, 0.0, z))).collect();
            if quad.len() == 4 {
                painter.add(egui::Shape::convex_polygon(quad.clone(), Color32::from_rgba_unmultiplied(a.r(), a.g(), a.b(), 26), Stroke::new(1.5, a)));
            }
            if let Some(at) = project(Vec3::new(cx - hw, 0.0, hd)) {
                painter.text(at + egui::vec2(4.0, 4.0), Align2::LEFT_TOP, format!("Plate {}", k + 1), theme::medium(13.0), a);
            }
        }
    }
}
