//! The window's side of cutting a print apart and hollowing it (`printkey.rs` and `hollow.rs` are the work): the **Cut and key** panel (a plane
//! through the model, shown as a sheet in the view, that **Split here** cuts along into two objects, with pegs and sockets that go back
//! together if asked), the **Hollow** panel (a wall thickness, and drain holes clicked onto the surface), and what the two draw over the view.
//! The work is `printfix.rs`'s: a worker, one undo step, and the piece that comes off becomes an object.
//!
//! A split by a lasso, a line or a box is the Cut tool's, and it keys its split too when **Key the Cut tool's splits** is ticked here.

use egui::{Align2, Color32, Context, Pos2, Rect, RichText, Stroke};
use glam::{Quat, Vec3, Vec4};

use super::BarroApp;
use super::printfix::{FixOut, Given};
use crate::cutparts::{self, Fill, Input, Options, What};
use crate::hollow::{self, Drain};
use crate::printkey::{self, KeyOptions, Shape};
use crate::remesh::Stop;
use crate::theme::{self, pal};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    const ALL: [Axis; 3] = [Axis::Y, Axis::X, Axis::Z];

    fn name(self) -> &'static str {
        match self {
            Axis::X => "Across (x)",
            Axis::Y => "Height (y)",
            Axis::Z => "Depth (z)",
        }
    }

    fn unit(self) -> Vec3 {
        match self {
            Axis::X => Vec3::X,
            Axis::Y => Vec3::Y,
            Axis::Z => Vec3::Z,
        }
    }

    /// The two axes across it, which the tilts turn about.
    fn across(self) -> (Vec3, Vec3) {
        match self {
            Axis::X => (Vec3::Y, Vec3::Z),
            Axis::Y => (Vec3::X, Vec3::Z),
            Axis::Z => (Vec3::X, Vec3::Y),
        }
    }
}

pub struct PrintCut {
    pub open: bool,
    axis: Axis,
    /// Where the plane is along the axis, from the model's one end (0) to the other (1).
    at: f32,
    tilt: [f32; 2],
    flip: bool,
    keys: bool,
    shape: Shape,
    diameter_mm: f32,
    length_mm: f32,
    clearance_mm: f32,
    count: usize,
    /// Pegs placed by hand, in the object's own space.
    hand: Vec<Vec3>,
    placing: bool,
    on_piece: bool,
    /// Whether the Cut tool's splits are keyed too.
    key_cuts: bool,
    pub hollow_open: bool,
    wall_mm: f32,
    drain_mm: f32,
    drains: Vec<Drain>,
    placing_drain: bool,
    /// For the captures: do it by itself after this many frames, and (for a split) put the parts side by side with their faces up.
    auto: Option<(u32, bool)>,
    pub apart: bool,
    /// For the captures: how far to turn the view about its own x after pulling apart, in degrees.
    view_tilt: f32,
    auto_drains: bool,
    /// Where the last split's plane was, in the object's own space.
    last_plane: Option<(Vec3, Vec3)>,
}

impl Default for PrintCut {
    fn default() -> PrintCut {
        PrintCut {
            open: false,
            axis: Axis::Y,
            at: 0.5,
            tilt: [0.0; 2],
            flip: false,
            keys: true,
            shape: Shape::Round,
            diameter_mm: 4.0,
            length_mm: 5.0,
            clearance_mm: 0.15,
            count: 2,
            hand: Vec::new(),
            placing: false,
            on_piece: false,
            key_cuts: false,
            hollow_open: false,
            wall_mm: 2.0,
            drain_mm: 3.0,
            drains: Vec::new(),
            placing_drain: false,
            auto: None,
            apart: false,
            view_tilt: 0.0,
            auto_drains: false,
            last_plane: None,
        }
    }
}

impl PrintCut {
    /// `BARRO_PRINTCUT=y50+keyed+hand` and `BARRO_HOLLOW=2+drains` open the panels with those settings, for the captures.
    pub fn from_env() -> PrintCut {
        let mut c = PrintCut::default();
        if let Ok(v) = std::env::var("BARRO_PRINTCUT") {
            c.open = true;
            for word in v.split('+') {
                match word {
                    "keyed" => c.shape = Shape::Keyed,
                    "nokeys" => c.keys = false,
                    "piece" => c.on_piece = true,
                    "go" => c.auto = Some((40, true)),
                    "apart" => c.apart = true,
                    w if w.starts_with("tilt") => c.view_tilt = w[4..].parse().unwrap_or(0.0),
                    w if w.starts_with('x') || w.starts_with('y') || w.starts_with('z') => {
                        c.axis = match &w[..1] {
                            "x" => Axis::X,
                            "z" => Axis::Z,
                            _ => Axis::Y,
                        };
                        if let Ok(n) = w[1..].parse::<f32>() {
                            c.at = (n / 100.0).clamp(0.0, 1.0);
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Ok(v) = std::env::var("BARRO_HOLLOW") {
            c.hollow_open = true;
            for word in v.split('+') {
                if let Ok(n) = word.parse::<f32>() {
                    c.wall_mm = n;
                }
                if word == "go" {
                    c.auto = Some((40, false));
                }
                if word == "drains" {
                    c.auto_drains = true;
                }
            }
        }
        c
    }

    /// The options the keys are made with, in the model's units (`mm` is how many millimetres one of them is).
    pub fn key_options(&self, mm: f32) -> KeyOptions {
        KeyOptions { shape: self.shape, radius: self.diameter_mm * 0.5 / mm, length: self.length_mm / mm, clearance: self.clearance_mm / mm, count: self.count, by_hand: self.hand.clone(), pegs_on_piece: self.on_piece }
    }

    /// The keys a split by the Cut tool is given, if it is to have any.
    pub fn keys_for_cut(&self, mm: f32) -> Option<KeyOptions> {
        self.key_cuts.then(|| self.key_options(mm))
    }

    /// The plane as a point on it and the way it faces (the side it faces is the part that stays), in the object's own space.
    fn plane(&self, lo: Vec3, hi: Vec3) -> (Vec3, Vec3) {
        let a = self.axis.unit();
        let (p, q) = self.axis.across();
        let n = Quat::from_axis_angle(p, self.tilt[0].to_radians()) * Quat::from_axis_angle(q, self.tilt[1].to_radians()) * a;
        let centre = (lo + hi) * 0.5;
        let along = (hi - lo).dot(a.abs());
        let point = centre + a * ((self.at - 0.5) * along);
        (point, if self.flip { -n } else { n })
    }
}

fn project(vp: &glam::Mat4, rect: Rect, w: Vec3) -> Option<Pos2> {
    let c = *vp * Vec4::new(w.x, w.y, w.z, 1.0);
    (c.w > 1e-6).then(|| Pos2::new(rect.min.x + (c.x / c.w * 0.5 + 0.5) * rect.width(), rect.min.y + (0.5 - c.y / c.w * 0.5) * rect.height()))
}

impl BarroApp {
    /// A click in the view while a place is being picked (a peg, or a drain hole). Returns whether it took the click.
    pub(super) fn printcut_press(&mut self, rect: Rect, p: Pos2) -> bool {
        if !(self.printcut.placing && self.printcut.open) && !(self.printcut.placing_drain && self.printcut.hollow_open) {
            return false;
        }
        let (o, d) = self.ray(rect, p);
        let b = self.mesh.bounds();
        if self.printcut.placing {
            let (point, n) = self.printcut.plane(b.min, b.max);
            let den = d.dot(n);
            if den.abs() > 1e-6 {
                let t = (point - o).dot(n) / den;
                let hit = o + d * t;
                if t > 0.0 && (hit - b.centre()).length() < b.radius() * 1.2 {
                    self.printcut.hand.push(hit);
                }
            }
        } else if let Some((_, tri)) = self.mesh.raycast(o, d) {
            let [a, bb, c] = self.mesh.tris[tri as usize].map(|v| self.mesh.pos[v as usize]);
            let mut n = (bb - a).cross(c - a).normalize_or_zero();
            if n.dot(d) > 0.0 {
                n = -n;
            }
            if let Some((t, _)) = self.mesh.raycast(o, d) {
                self.printcut.drains.push(Drain { at: o + d * t, normal: n });
            }
        }
        true
    }

    /// After a split, for the captures: the part in hand turned over beside the piece so both cut faces look up.
    pub(super) fn pull_apart(&mut self) {
        let Some((point, normal)) = self.printcut.last_plane else { return };
        let c = self.object.transform_point3(point);
        let n = self.object.transform_vector3(normal).normalize_or_zero();
        // The way across the view, to the left, so the part in hand lands clear of the panels on the right.
        let right = self.cam.view().inverse().x_axis.truncate();
        let side = (right - n * right.dot(n)).normalize_or_zero();
        let radius = self.mesh.bounds().radius() * self.object.matrix3.x_axis.length();
        let pre = glam::Affine3A::from_translation(c - side * radius * 2.4) * glam::Affine3A::from_axis_angle(side.cross(n).normalize_or_zero(), std::f32::consts::PI) * glam::Affine3A::from_translation(-c);
        self.object = pre * self.object;
        self.cam.frame(c - side * radius * 1.2, radius * 2.4);
        if self.printcut.view_tilt != 0.0 {
            self.cam.rot = (Quat::from_axis_angle(right, self.printcut.view_tilt.to_radians()) * self.cam.rot).normalize();
        }
        self.printcut.open = false;
        self.drawn = None;
    }

    /// The plane and the places picked, drawn over the view.
    pub(super) fn printcut_paint(&self, painter: &egui::Painter, rect: Rect) {
        let pc = &self.printcut;
        let aspect = rect.width() / rect.height().max(1.0);
        let vp = self.cam.projection(aspect) * self.cam.view();
        let to_world = |p: Vec3| self.object.transform_point3(p);
        let b = self.mesh.bounds();
        if pc.open {
            let (point, n) = pc.plane(b.min, b.max);
            let u = n.any_orthonormal_vector();
            let v = n.cross(u);
            let r = b.radius() * 1.15;
            let quad: Vec<Pos2> = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].iter().filter_map(|&(x, y)| project(&vp, rect, to_world(point + u * (x * r) + v * (y * r)))).collect();
            if quad.len() == 4 {
                let a = pal().accent;
                painter.add(egui::Shape::convex_polygon(quad.clone(), Color32::from_rgba_unmultiplied(a.r(), a.g(), a.b(), 38), Stroke::new(1.5, a)));
                // An arrow on the way it faces: the side that stays.
                if let (Some(from), Some(to)) = (project(&vp, rect, to_world(point)), project(&vp, rect, to_world(point + n * r * 0.35))) {
                    painter.arrow(from, to - from, Stroke::new(2.0, a));
                }
            }
            let radius = pc.diameter_mm * 0.5 / self.mm_per_unit();
            for h in &pc.hand {
                let on = *h - n * (*h - point).dot(n);
                let _ = on;
                if let (Some(c), Some(e)) = (project(&vp, rect, to_world(*h)), project(&vp, rect, to_world(*h + u * radius))) {
                    painter.circle(c, c.distance(e).max(4.0), Color32::from_rgba_unmultiplied(255, 200, 60, 90), Stroke::new(2.0, Color32::from_rgb(255, 200, 60)));
                }
            }
        }
        if pc.hollow_open {
            let radius = pc.drain_mm * 0.5 / self.mm_per_unit();
            for d in &pc.drains {
                let u = d.normal.any_orthonormal_vector();
                if let (Some(c), Some(e)) = (project(&vp, rect, to_world(d.at)), project(&vp, rect, to_world(d.at + u * radius))) {
                    let r = c.distance(e).max(5.0);
                    painter.circle(c, r, Color32::from_black_alpha(150), Stroke::new(2.0, pal().accent));
                    painter.circle_filled(c, 1.5, pal().accent);
                }
            }
        }
    }

    /// The Print menu: the check, the cut and key panel, hollowing, and the size the model is shown in.
    pub(super) fn print_menu(&mut self, ui: &mut egui::Ui) {
        let menu = ui.menu_button(if self.check.busy() || self.fixes.busy() { "Print \u{2022}" } else { "Print" }, |ui| {
            if ui.button("Print check\u{2026}").on_hover_text("Holes, edges that don't close, flipped and crossing triangles and thin walls, painted on the model with fixes where they're safe").clicked() {
                self.check.open = true;
                ui.close();
            }
            if ui.button("Cut and key\u{2026}").on_hover_text("Split the print along a plane into two objects, with pegs and sockets that put it back together").clicked() {
                self.printcut.open = true;
                self.printcut.hollow_open = false;
                ui.close();
            }
            if ui.button("Hollow\u{2026}").on_hover_text("A shell of an even wall, with drain holes").clicked() {
                self.printcut.hollow_open = true;
                self.printcut.open = false;
                ui.close();
            }
            ui.separator();
            self.units_menu(ui);
        });
        menu.response.on_hover_text("Getting the model ready to print: checks and fixes, cutting it apart with keys, hollowing, and its size");
    }

    /// Once a frame: the two panels.
    pub(super) fn printcut_frame(&mut self, ctx: &Context) {
        let mut now = None;
        if let Some((left, split)) = self.printcut.auto {
            if left > 0 {
                self.printcut.auto = Some((left - 1, split));
                ctx.request_repaint();
            } else if self.can_fix().is_ok() && !self.mesh_new {
                self.printcut.auto = None;
                now = Some(split);
            }
        }
        self.printcut_panel(ctx, now == Some(true));
        self.hollow_panel(ctx, now == Some(false));
    }

    fn printcut_panel(&mut self, ctx: &Context, auto: bool) {
        if !self.printcut.open {
            return;
        }
        let p = pal();
        let mm = self.mm_per_unit();
        let b = self.mesh.bounds();
        let (point, normal) = self.printcut.plane(b.min, b.max);
        let along = (b.max - b.min).dot(self.printcut.axis.unit().abs()) * mm;
        let can = self.can_fix().is_ok();
        let mut open = true;
        let mut split = auto;
        let tool = self.tool == crate::brush::Tool::Cut;
        egui::Window::new("Cut and key").open(&mut open).collapsible(false).resizable(false).anchor(Align2::RIGHT_TOP, [-16.0, 64.0]).show(ctx, |ui| {
            ui.set_min_width(320.0);
            let c = &mut self.printcut;
            ui.label(RichText::new("Split the print along a plane into two objects, with pegs and sockets that put it back together.").color(p.text_2));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Plane across");
                for a in Axis::ALL {
                    ui.selectable_value(&mut c.axis, a, a.name());
                }
            });
            ui.horizontal(|ui| {
                ui.label("Position");
                ui.add(egui::Slider::new(&mut c.at, 0.0..=1.0).show_value(false));
                ui.label(RichText::new(format!("{:.1} of {:.1} mm", c.at * along, along)).font(theme::mono(11.5)).color(p.text_2));
            });
            ui.horizontal(|ui| {
                ui.label("Tilt");
                ui.add(egui::Slider::new(&mut c.tilt[0], -45.0..=45.0).suffix("\u{b0}").integer());
                ui.add(egui::Slider::new(&mut c.tilt[1], -45.0..=45.0).suffix("\u{b0}").integer());
            });
            ui.checkbox(&mut c.flip, "Keep the other side in hand").on_hover_text("The arrow points to the part that stays the object in hand; the other side comes off as a new object");
            ui.separator();
            ui.checkbox(&mut c.keys, "Pegs and sockets").on_hover_text("Pegs on one part, sockets a little bigger on the other, on the biggest flat face of the cut and well away from its edge");
            ui.add_enabled_ui(c.keys, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Shape");
                    for s in Shape::ALL {
                        ui.selectable_value(&mut c.shape, s, s.name()).on_hover_text(if s == Shape::Keyed { "Round with a flat side, so the parts only go together one way" } else { "A plain round peg" });
                    }
                    ui.label("on");
                    egui::ComboBox::from_id_salt("peg side").selected_text(if c.on_piece { "the piece" } else { "the part that stays" }).show_ui(ui, |ui| {
                        ui.selectable_value(&mut c.on_piece, false, "the part that stays");
                        ui.selectable_value(&mut c.on_piece, true, "the piece");
                    });
                });
                ui.horizontal(|ui| {
                    ui.label("Across");
                    ui.add(egui::DragValue::new(&mut c.diameter_mm).range(1.0..=30.0).speed(0.1).suffix(" mm"));
                    ui.label("Long");
                    ui.add(egui::DragValue::new(&mut c.length_mm).range(1.0..=40.0).speed(0.1).suffix(" mm"));
                });
                ui.horizontal(|ui| {
                    ui.label("Clearance");
                    ui.add(egui::DragValue::new(&mut c.clearance_mm).range(0.0..=1.0).speed(0.01).suffix(" mm")).on_hover_text("How much bigger the socket is than the peg all round. 0.15 mm suits resin; FDM wants more");
                    ui.label("Pegs");
                    ui.add_enabled(c.hand.is_empty(), egui::DragValue::new(&mut c.count).range(1..=8)).on_hover_text("How many are placed for you; none when you have placed some by hand");
                });
                ui.horizontal(|ui| {
                    ui.toggle_value(&mut c.placing, "Place by hand").on_hover_text("Click on the sheet in the view where each peg goes. The ones too near the edge of the cut face are dropped");
                    if ui.add_enabled(!c.hand.is_empty(), egui::Button::new(format!("Clear {}", c.hand.len()))).clicked() {
                        c.hand.clear();
                    }
                });
            });
            ui.checkbox(&mut c.key_cuts, "Key the Cut tool's splits too").on_hover_text(if tool { "A lasso, line or box split with the Cut tool gets pegs and sockets with these settings" } else { "A lasso, line or box split with the Cut tool (set to Split) gets pegs and sockets with these settings" });
            ui.add_space(6.0);
            if ui.add_enabled(can, egui::Button::new("Split here")).on_hover_text("One undo step. The part that comes off is a new object").clicked() {
                split = true;
            }
        });
        if !open {
            self.printcut.open = false;
            self.printcut.placing = false;
        }
        if split {
            let c = &self.printcut;
            let keys = c.keys.then(|| c.key_options(mm));
            let reach = b.radius() * 1.5;
            self.printcut.last_plane = Some((point, normal));
            self.fix_start(
                ctx,
                "Split for printing",
                "part",
                Box::new(move |g: &Given<'_>, ctl: &crate::remesh::Ctl<'_>| {
                    let s = g.scene;
                    let vol = printkey::plane_volume(point, normal, reach).ok_or_else(|| Stop::Failed("that plane has no direction".to_string()))?;
                    let top = s.sets.iter().copied().max().unwrap_or(0);
                    let cap_set = if top < u16::MAX { top + 1 } else { 0 };
                    let opts = Options { what: What::Split, remove_inside: true, fill: Fill::Even, spread: 1.0, cap_set, visible_only: false, cap_open: false };
                    let out = cutparts::run(&Input { pos: &s.pos, tris: &s.tris, mask: g.mask, hidden: &s.hidden, sets: &s.sets }, &[vol], &opts, ctl)?;
                    let (out, note) = match &keys {
                        Some(k) => match printkey::key_split(&out, k, cap_set, ctl) {
                            Ok((o, r)) => {
                                let extra = if r.dropped > 0 { format!(", {} dropped", r.dropped) } else { String::new() };
                                let short = if r.shortened > 0 { format!(", {} shortened", r.shortened) } else { String::new() };
                                (o, format!(" with {}{extra}{short}", if r.pegs == 1 { "1 peg".to_string() } else { format!("{} pegs", r.pegs) }))
                            }
                            Err(Stop::Failed(why)) => (out, format!(", no pegs: {why}")),
                            Err(e) => return Err(e),
                        },
                        None => (out, String::new()),
                    };
                    Ok(FixOut { main: out.main, piece: out.piece, say: format!("Split in two{note}") })
                }),
            );
            self.printcut.hand.clear();
            self.printcut.placing = false;
        }
    }

    fn hollow_panel(&mut self, ctx: &Context, auto: bool) {
        if !self.printcut.hollow_open {
            return;
        }
        let p = pal();
        let mm = self.mm_per_unit();
        let can = self.can_fix().is_ok();
        let size = {
            let b = self.mesh.bounds();
            (b.max - b.min) * mm
        };
        let mut open = true;
        let mut go = auto;
        let mut lowest = std::mem::take(&mut self.printcut.auto_drains) && !self.mesh.pos.is_empty();
        egui::Window::new("Hollow").open(&mut open).collapsible(false).resizable(false).anchor(Align2::RIGHT_TOP, [-16.0, 64.0]).show(ctx, |ui| {
            ui.set_min_width(320.0);
            let c = &mut self.printcut;
            ui.label(RichText::new("Make the model a shell of an even wall, and punch drain holes so the resin can get out.").color(p.text_2));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Wall");
                ui.add(egui::DragValue::new(&mut c.wall_mm).range(0.4..=20.0).speed(0.05).suffix(" mm")).on_hover_text("1.5 to 2 mm for resin");
                ui.label("Drain holes");
                ui.add(egui::DragValue::new(&mut c.drain_mm).range(0.8..=10.0).speed(0.05).suffix(" mm across"));
            });
            ui.horizontal(|ui| {
                ui.toggle_value(&mut c.placing_drain, "Place holes").on_hover_text("Click on the surface where each hole goes: one at the lowest point to drain, and one high up to let air in");
                if ui.button("Lowest point").on_hover_text("A hole at the model's lowest point, standing as it is in the view").clicked() {
                    lowest = true;
                }
                if ui.add_enabled(!c.drains.is_empty(), egui::Button::new(format!("Clear {}", c.drains.len()))).clicked() {
                    c.drains.clear();
                }
            });
            ui.label(RichText::new(format!("{} holes. The model is {:.0} \u{d7} {:.0} \u{d7} {:.0} mm and has to be closed: run the print check first.", c.drains.len(), size.x, size.y, size.z)).font(theme::medium(11.5)).color(p.text_3));
            ui.add_space(6.0);
            if ui.add_enabled(can, egui::Button::new("Hollow")).on_hover_text("One undo step. Works on a copy and swaps it in; a model with levels drops them (undo brings them back)").clicked() {
                go = true;
            }
        });
        if !open {
            self.printcut.hollow_open = false;
            self.printcut.placing_drain = false;
        }
        if lowest {
            let m = self.object;
            let low = (0..self.mesh.pos.len()).min_by(|&a, &b| m.transform_point3(self.mesh.pos[a]).y.total_cmp(&m.transform_point3(self.mesh.pos[b]).y));
            if let Some(v) = low {
                let n = self.mesh.nrm[v];
                self.printcut.drains.push(Drain { at: self.mesh.pos[v], normal: n });
            }
            if auto {
                // The captures also want one high up, to let the air in.
                let high = (0..self.mesh.pos.len()).max_by(|&a, &b| m.transform_point3(self.mesh.pos[a]).y.total_cmp(&m.transform_point3(self.mesh.pos[b]).y));
                if let Some(v) = high {
                    let n = self.mesh.nrm[v];
                    self.printcut.drains.push(Drain { at: self.mesh.pos[v], normal: n });
                }
            }
        }
        if go {
            let wall = self.printcut.wall_mm / mm;
            let holes = self.printcut.drains.clone();
            let hole_radius = self.printcut.drain_mm * 0.5 / mm;
            let wall_mm = self.printcut.wall_mm;
            self.fix_start(
                ctx,
                "Hollow",
                "",
                Box::new(move |g: &Given<'_>, ctl: &crate::remesh::Ctl<'_>| {
                    let s = g.scene;
                    let (part, r) = hollow::hollow(&Input { pos: &s.pos, tris: &s.tris, mask: g.mask, hidden: &[], sets: &[] }, &hollow::Options { wall, voxel: None, holes, hole_radius }, ctl)?;
                    let holes = if r.holes > 0 { format!(", {} drain holes", r.holes) } else { ", no drain holes yet".to_string() };
                    let cavities = if r.cavities > 1 { format!(" in {} cavities", r.cavities) } else { String::new() };
                    Ok(FixOut { main: part, piece: None, say: format!("Hollowed to {wall_mm} mm{cavities}{holes}: {} voxel {:.2} mm, {:.0} ms", crate::io::group_digits(r.nodes), r.voxel * mm, r.field_ms + r.surface_ms + r.holes_ms) })
                }),
            );
            self.printcut.drains.clear();
            self.printcut.placing_drain = false;
            if auto {
                self.printcut.hollow_open = false;
            }
        }
    }
}
