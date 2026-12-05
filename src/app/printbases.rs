//! The window's side of **Base** (`printbase.rs` is the work): the panel (shape, size from the sizes minis come in or your own, thickness and
//! bevel, how the figure stays on, a label, a magnet pocket), an outline of the base drawn under the figure as it is set, and the worker that
//! makes it. One undo step: the figure with its base joined (or with sockets in its feet), and, with a peg, the base as a new object.

use std::sync::Arc;

use egui::{Align2, Color32, Context, Pos2, Rect, RichText, Stroke};
use glam::{Vec2, Vec3};

use super::BarroApp;
use super::printcut::MAGNETS;
use super::printfix::{FixOut, Given};
use crate::cutparts::Part;
use crate::printbase::{self, BaseOptions, BaseShape, BaseSpec, Hold, LabelAt, RimLabel, SIZES_MM};
use crate::printkey::MagnetOptions;
use crate::printlabel::LabelOptions;
use crate::remesh::Ctl;
use crate::theme::pal;

pub struct Bases {
    pub open: bool,
    shape: BaseShape,
    /// An index into `SIZES_MM`, or `SIZES_MM.len()` for the size typed in.
    size: usize,
    custom_mm: f32,
    stretch: f32,
    height_mm: f32,
    bevel_mm: f32,
    peg: bool,
    sink_mm: f32,
    peg_mm: f32,
    peg_len_mm: f32,
    peg_count: usize,
    clearance_mm: f32,
    label: bool,
    text: String,
    raised: bool,
    depth_mm: f32,
    underneath: bool,
    magnet: bool,
    magnet_pick: usize,
    glue_mm: f32,
    /// Where the figure's feet are, worked out when the model last changed: the lowest y, the middle of the feet and how wide they are.
    foot: Option<(Arc<Vec<[u32; 3]>>, usize, (f32, Vec2, Vec2))>,
    frames: usize,
    /// For the captures: make the base after this many frames.
    auto: Option<u32>,
}

impl Default for Bases {
    fn default() -> Bases {
        Bases {
            open: false,
            shape: BaseShape::Round,
            size: 3,
            custom_mm: 35.0,
            stretch: 1.7,
            height_mm: 4.0,
            bevel_mm: 0.8,
            peg: false,
            sink_mm: 1.0,
            peg_mm: 2.0,
            peg_len_mm: 3.5,
            peg_count: 1,
            clearance_mm: 0.15,
            label: true,
            text: "A1".to_string(),
            raised: false,
            depth_mm: 0.4,
            underneath: false,
            magnet: false,
            magnet_pick: 1,
            glue_mm: 0.1,
            foot: None,
            frames: 0,
            auto: None,
        }
    }
}

impl Bases {
    /// `BARRO_PRINTBASE=oval40+peg+label=ORC7+raised+magnet+under+hex+square+sink2+go`: opens the panel with those settings, for the captures.
    pub fn from_env() -> Bases {
        let mut b = Bases::default();
        let Ok(v) = std::env::var("BARRO_PRINTBASE") else { return b };
        b.open = true;
        for word in v.split('+') {
            if let Some(t) = word.strip_prefix("label=") {
                b.label = true;
                b.text = t.replace('_', " ");
                continue;
            }
            let (name, number) = word.split_at(word.find(|c: char| c.is_ascii_digit()).unwrap_or(word.len()));
            let n: Option<f32> = number.parse().ok();
            match name {
                "round" | "oval" | "square" | "hex" => {
                    b.shape = match name {
                        "oval" => BaseShape::Oval,
                        "square" => BaseShape::Square,
                        "hex" => BaseShape::Hex,
                        _ => BaseShape::Round,
                    };
                    if let Some(n) = n {
                        b.size = SIZES_MM.iter().position(|s| (*s - n).abs() < 0.01).unwrap_or(SIZES_MM.len());
                        b.custom_mm = n;
                    }
                }
                "peg" => b.peg = true,
                "pegd" => b.peg_mm = n.unwrap_or(2.0),
                "pegl" => b.peg_len_mm = n.unwrap_or(3.5),
                "sunk" => b.peg = false,
                "sink" => b.sink_mm = n.unwrap_or(1.0),
                "thick" => b.height_mm = n.unwrap_or(4.0),
                "raised" => b.raised = true,
                "nolabel" => b.label = false,
                "under" => b.underneath = true,
                "magnet" => b.magnet = true,
                "go" => b.auto = Some(40),
                _ => {}
            }
        }
        b
    }

    fn width_mm(&self) -> f32 {
        SIZES_MM.get(self.size).copied().unwrap_or(self.custom_mm)
    }

    fn spec(&self, mm: f32) -> BaseSpec {
        BaseSpec { shape: self.shape, width: self.width_mm() / mm, stretch: self.stretch, height: self.height_mm / mm, bevel: self.bevel_mm / mm }
    }

    fn options(&self, mm: f32) -> BaseOptions {
        let hold = if self.peg { Hold::Peg { radius: self.peg_mm * 0.5 / mm, length: self.peg_len_mm / mm, clearance: self.clearance_mm / mm, count: self.peg_count } } else { Hold::Sunk(self.sink_mm / mm) };
        let label = self.label.then(|| RimLabel { text: self.text.clone(), raised: self.raised, depth: self.depth_mm / mm, at: if self.underneath { LabelAt::Underneath } else { LabelAt::Rim } });
        let (d, t) = MAGNETS.get(self.magnet_pick).copied().unwrap_or((6.0, 3.0));
        let magnet = self.magnet.then(|| MagnetOptions { radius: d * 0.5 / mm, thickness: t / mm, glue: self.glue_mm / mm, count: 1, by_hand: Vec::new() });
        BaseOptions { spec: self.spec(mm), hold, label, magnet, text: LabelOptions::in_mm(mm, self.raised, self.depth_mm) }
    }
}

impl BarroApp {
    /// Once a frame: the captures' steps, the figure's footprint, and the panel.
    pub(super) fn bases_frame(&mut self, ctx: &Context) {
        if !self.bases.open {
            return;
        }
        if let Some(n) = self.bases.auto {
            if n > 0 {
                self.bases.auto = Some(n - 1);
                ctx.request_repaint();
            } else if self.can_fix().is_ok() && !self.mesh_new {
                self.bases.auto = None;
                self.bases_make(ctx);
            }
        }
        // The footprint is read again now and then (the points move as you sculpt) and whenever the triangles change.
        self.bases.frames += 1;
        let stale = match &self.bases.foot {
            Some((t, at, _)) => !Arc::ptr_eq(t, &self.mesh.tris) || self.bases.frames.saturating_sub(*at) > 30,
            None => true,
        };
        if stale && !self.mesh_new && self.active.is_none() {
            let f = printbase::footprint_of(&self.mesh.pos);
            self.bases.foot = f.map(|f| (self.mesh.tris.clone(), self.bases.frames, f));
        }
        self.bases_panel(ctx);
    }

    fn bases_make(&mut self, ctx: &Context) {
        let mm = self.mm_per_unit();
        let o = self.bases.options(mm);
        let peg = self.bases.peg;
        // The panel is done with: the outline it draws would be under the base that is there now.
        self.bases.open = false;
        self.fix_start(
            ctx,
            "Add a base",
            "base",
            Box::new(move |g: &Given<'_>, ctl: &Ctl<'_>| {
                let s = g.scene;
                let part = Part { pos: s.pos.to_vec(), tris: s.tris.to_vec(), mask: g.mask.to_vec(), hidden: s.hidden.to_vec(), sets: s.sets.to_vec() };
                let made = printbase::add_base(&part, &o, ctl)?;
                let r = &made.report;
                let mut say = if peg { format!("Base made, with {} peg{} into the feet", r.pegs, if r.pegs == 1 { "" } else { "s" }) } else { "Base joined to the figure".to_string() };
                if r.magnets > 0 {
                    say += &format!(", {} magnet pocket{} underneath", r.magnets, if r.magnets == 1 { "" } else { "s" });
                }
                if r.label == Some(true) {
                    say += ", labelled";
                }
                if r.overhang {
                    say += ". The feet are wider than the base";
                }
                for why in &r.why {
                    say += &format!(". {why}");
                }
                let extras: Vec<(String, Part)> = made.base.into_iter().map(|b| ("base".to_string(), b)).collect();
                Ok(FixOut { main: made.figure, piece: None, extras, say })
            }),
        );
    }

    fn bases_panel(&mut self, ctx: &Context) {
        let p = pal();
        let mm = self.mm_per_unit();
        let can = self.can_fix().is_ok();
        let mut open = true;
        let mut make = false;
        let foot = self.bases.foot.as_ref().map(|f| f.2);
        let tall = (ctx.content_rect().height() - 330.0).max(240.0);
        egui::Window::new("Base").open(&mut open).collapsible(false).resizable(false).vscroll(true).max_height(tall).anchor(Align2::RIGHT_TOP, [-crate::layout::right_in(ctx) + if self.printcut.open { -372.0 } else { -16.0 }, 64.0]).show(ctx, |ui| {
            ui.set_min_width(330.0);
            let b = &mut self.bases;
            ui.label(RichText::new("A base for a miniature, under the figure's feet, with a bevel and a label. The figure goes into it or stands on a peg.").color(p.text_2));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                for s in BaseShape::ALL {
                    ui.selectable_value(&mut b.shape, s, s.name()).on_hover_text(s.tip());
                }
            });
            ui.horizontal(|ui| {
                ui.label("Size");
                for (i, s) in SIZES_MM.iter().enumerate() {
                    ui.selectable_value(&mut b.size, i, format!("{s}"));
                }
                ui.selectable_value(&mut b.size, SIZES_MM.len(), "Own");
                ui.label(RichText::new("mm").color(p.text_2));
            });
            ui.horizontal(|ui| {
                if b.size >= SIZES_MM.len() {
                    ui.add(egui::DragValue::new(&mut b.custom_mm).range(5.0..=300.0).speed(0.2).suffix(" mm"));
                }
                if b.shape == BaseShape::Oval {
                    ui.label("Stretch");
                    ui.add(egui::DragValue::new(&mut b.stretch).range(1.0..=3.0).speed(0.01).suffix(" x"));
                }
            });
            ui.horizontal(|ui| {
                ui.label("Thick");
                ui.add(egui::DragValue::new(&mut b.height_mm).range(1.0..=20.0).speed(0.05).suffix(" mm"));
                ui.label("Bevel");
                ui.add(egui::DragValue::new(&mut b.bevel_mm).range(0.0..=3.0).speed(0.02).suffix(" mm")).on_hover_text("The slope on the top edge, and a third of it on the foot");
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.selectable_value(&mut b.peg, false, "Sunk into the base").on_hover_text("The feet go a set depth into the base and are joined to it: one part");
                ui.selectable_value(&mut b.peg, true, "On a peg").on_hover_text("The figure stands on the base with a peg up into each foot. A socket is cut in the figure, grown by the clearance; the base is a part of its own");
            });
            if b.peg {
                ui.horizontal(|ui| {
                    ui.label("Peg");
                    ui.add(egui::DragValue::new(&mut b.peg_mm).range(1.0..=10.0).speed(0.05).suffix(" mm"));
                    ui.label("Length");
                    ui.add(egui::DragValue::new(&mut b.peg_len_mm).range(1.0..=20.0).speed(0.1).suffix(" mm"));
                });
                ui.horizontal(|ui| {
                    ui.label("Clearance");
                    ui.add(egui::DragValue::new(&mut b.clearance_mm).range(0.0..=0.6).speed(0.01).suffix(" mm"));
                    ui.label("Pegs");
                    ui.add(egui::DragValue::new(&mut b.peg_count).range(1..=3));
                });
            } else {
                ui.horizontal(|ui| {
                    ui.label("Sunk in by");
                    ui.add(egui::DragValue::new(&mut b.sink_mm).range(0.0..=10.0).speed(0.05).suffix(" mm")).on_hover_text("How far the lowest point of the figure goes into the base's top");
                });
            }
            ui.separator();
            ui.checkbox(&mut b.label, "Label").on_hover_text("Text from the stroke font, wrapped round the rim, or under the base");
            ui.add_enabled_ui(b.label, |ui| {
                ui.add(egui::TextEdit::singleline(&mut b.text).desired_width(200.0));
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut b.underneath, false, "On the rim");
                    ui.selectable_value(&mut b.underneath, true, "Underneath");
                    ui.selectable_value(&mut b.raised, false, "Sunk in");
                    ui.selectable_value(&mut b.raised, true, "Raised");
                });
            });
            ui.checkbox(&mut b.magnet, "Magnet pocket underneath").on_hover_text("A pocket in the flat underside, clear of the label, with room for glue");
            ui.add_enabled_ui(b.magnet, |ui| {
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("base magnet").selected_text(format!("{} x {} mm", MAGNETS[b.magnet_pick].0, MAGNETS[b.magnet_pick].1)).show_ui(ui, |ui| {
                        for (i, m) in MAGNETS.iter().enumerate() {
                            ui.selectable_value(&mut b.magnet_pick, i, format!("{} x {} mm", m.0, m.1));
                        }
                    });
                    ui.label("Glue room");
                    ui.add(egui::DragValue::new(&mut b.glue_mm).range(0.0..=0.6).speed(0.01).suffix(" mm"));
                });
            });
            if let Some((_, _, size)) = foot {
                let spec = b.spec(mm);
                if !printbase::fits_on(&spec, size) {
                    ui.label(RichText::new(format!("The feet are {:.0} x {:.0} mm: wider than this base.", size.x * mm, size.y * mm)).color(p.accent));
                }
            }
            ui.add_space(6.0);
            if ui.add_enabled(can && foot.is_some(), egui::Button::new(if b.peg { "Make the base" } else { "Add the base" })).on_hover_text("One undo step").clicked() {
                make = true;
            }
        });
        if !open {
            self.bases.open = false;
        }
        if make {
            self.bases_make(ctx);
        }
    }

    /// The base's outline under the figure, at the size it will be.
    pub(super) fn bases_paint(&self, painter: &egui::Painter, rect: Rect) {
        let b = &self.bases;
        let (Some((_, _, (low, centre, _))), true) = (&b.foot, b.open) else { return };
        let mm = self.mm_per_unit();
        let spec = b.spec(mm);
        let top = low + if b.peg { 0.0 } else { b.sink_mm / mm };
        let aspect = rect.width() / rect.height().max(1.0);
        let vp = self.cam.projection(aspect) * self.cam.view();
        let project = |w: Vec3| -> Option<Pos2> {
            let c = vp * glam::Vec4::new(w.x, w.y, w.z, 1.0);
            (c.w > 1e-6).then(|| Pos2::new(rect.min.x + (c.x / c.w * 0.5 + 0.5) * rect.width(), rect.min.y + (0.5 - c.y / c.w * 0.5) * rect.height()))
        };
        let ring = printbase::outline(&spec);
        let at = |p: Vec2, y: f32| self.object.transform_point3(Vec3::new(centre.x + p.x, y, centre.y + p.y));
        let a = pal().accent;
        let upper: Vec<Pos2> = ring.iter().filter_map(|p| project(at(*p, top))).collect();
        let lower: Vec<Pos2> = ring.iter().filter_map(|p| project(at(*p, top - spec.height))).collect();
        if upper.len() == ring.len() {
            painter.add(egui::Shape::convex_polygon(upper.clone(), Color32::from_rgba_unmultiplied(a.r(), a.g(), a.b(), 40), Stroke::new(1.5, a)));
        }
        if lower.len() == ring.len() {
            painter.add(egui::Shape::closed_line(lower, Stroke::new(1.0, a)));
        }
    }
}
