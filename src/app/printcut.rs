//! The window's side of cutting a print apart and hollowing it (`printkey.rs` and `hollow.rs` are the work): the **Cut and key** panel (a plane
//! through the model, shown as a sheet in the view, that **Split here** cuts along into two objects, with pegs and sockets that go back
//! together if asked), the **Hollow** panel (a wall thickness, and drain holes clicked onto the surface), and what the two draw over the view.
//! The work is `printfix.rs`'s: a worker, one undo step, and the piece that comes off becomes an object.
//!
//! A split by a lasso, a line or a box is the Cut tool's, and it keys its split too when **Key the Cut tool's splits** is ticked here.

use crate::theme::Menus as _;
use egui::{Align2, Color32, Context, Pos2, Rect, RichText, Stroke};
use glam::{Quat, Vec3, Vec4};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use super::BarroApp;
use super::printfix::{FixOut, Given};
use crate::cutparts::{self, Fill, Input, Options, What};
use crate::hollow::{self, Drain};
use crate::connectors::Shape;
use crate::printfit::{self, CouponSpec, Fit, Printer};
use crate::printkey::{self, KeyOptions, KeyReport, MagnetOptions};
use crate::printlabel::{self, LabelOptions};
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

/// The magnets to pick from: width and thickness in millimetres.
pub(super) const MAGNETS: [(f32, f32); 4] = [(3.0, 2.0), (5.0, 2.0), (6.0, 3.0), (8.0, 3.0)];

/// What a split's keys came to, in a few words.
fn say_keys(r: &KeyReport) -> String {
    let plain = r.pegs - r.dowels;
    let many = |n: usize, one: &str, more: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {more}") };
    let mut parts = Vec::new();
    if plain > 0 {
        parts.push(many(plain, "connector", "connectors"));
    }
    if r.dowels > 0 {
        parts.push(many(r.dowels, "dowel", "dowels"));
    }
    if r.magnets > 0 {
        parts.push(many(r.magnets, "pair of magnet pockets", "pairs of magnet pockets"));
    }
    parts.join(", ")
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
    /// How far the connector is turned about its axis (a slide, the way it runs along the face), in degrees.
    turn_deg: f32,
    /// A dowel: a part of its own, with a hole for it in both sides.
    dowel: bool,
    /// The printer, and so the clearance to start from.
    pub(super) fit: Fit,
    magnets: bool,
    /// Which of `MAGNETS`, or `MAGNETS.len()` for the custom size.
    magnet: usize,
    magnet_mm: [f32; 2],
    glue_mm: f32,
    magnet_count: usize,
    hand_magnets: Vec<Vec3>,
    placing_magnet: bool,
    /// Number the two parts of a split (the text, then 1 and 2), sunk or raised.
    label: bool,
    label_text: String,
    label_raised: bool,
    label_depth_mm: f32,
    /// A test coupon being made on a worker.
    coupon_job: Option<Receiver<Result<(crate::mesh::SculptMesh, crate::io::snapshot::PageCache<Vec3>, Vec<f32>), String>>>,
    /// For the captures: make a coupon by itself after this many frames, and sink magnets into the underside.
    auto_coupon: Option<u32>,
    auto_under: Option<u32>,
    pub hollow_open: bool,
    wall_mm: f32,
    pub(super) drain_mm: f32,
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
    /// Joints that move (`joints.rs`).
    pub(super) joints: super::joints::JointsUi,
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
            turn_deg: 0.0,
            dowel: false,
            fit: Fit::default(),
            magnets: false,
            magnet: 1,
            magnet_mm: [6.0, 3.0],
            glue_mm: 0.1,
            magnet_count: 1,
            hand_magnets: Vec::new(),
            placing_magnet: false,
            label: false,
            label_text: String::new(),
            label_raised: false,
            label_depth_mm: 0.5,
            coupon_job: None,
            auto_coupon: None,
            auto_under: None,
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
            joints: Default::default(),
        }
    }
}

impl PrintCut {
    /// Whether a hollow asked for by the captures is still to come.
    pub fn hollowing(&self) -> bool {
        self.auto.is_some()
    }

    /// `BARRO_PRINTCUT=y50+keyed+size9+depth6+turn30+dowel+magnets+magnet2+coupon+under+fdm+hand` and `BARRO_HOLLOW=2+drains` open the panels with those settings, for the captures.
    pub fn from_env() -> PrintCut {
        let mut c = PrintCut::default();
        if let Ok(v) = std::env::var("BARRO_PRINTCUT") {
            c.open = true;
            for word in v.split('+') {
                match word {
                    "round" => c.shape = Shape::Round,
                    "keyed" => c.shape = Shape::Keyed,
                    "square" => c.shape = Shape::Square,
                    "hex" => c.shape = Shape::Hex,
                    "triangle" => c.shape = Shape::Triangle,
                    "frustum" => c.shape = Shape::Frustum,
                    "snap" => c.shape = Shape::Snap,
                    "dovetail" => c.shape = Shape::Dovetail,
                    "puzzle" => c.shape = Shape::Puzzle,
                    "dowel" => c.dowel = true,
                    "magnets" => {
                        c.magnets = true;
                        c.keys = false;
                    }
                    "fdm" => {
                        c.fit.printer = Printer::Fdm;
                        c.clearance_mm = c.fit.clearance();
                    }
                    "label" => c.label = true,
                    "raised" => c.label_raised = true,
                    "coupon" => c.auto_coupon = Some(40),
                    "under" => c.auto_under = Some(90),
                    w if w.starts_with("turn") => c.turn_deg = w[4..].parse().unwrap_or(0.0),
                    w if w.starts_with("size") => c.diameter_mm = w[4..].parse().unwrap_or(4.0),
                    w if w.starts_with("depth") => c.length_mm = w[5..].parse().unwrap_or(5.0),
                    w if w.starts_with("count") => c.count = w[5..].parse().unwrap_or(2),
                    w if w.starts_with("pairs") => c.magnet_count = w[5..].parse().unwrap_or(1),
                    w if w.starts_with("magnet") && w.len() > 6 => {
                        c.magnets = true;
                        c.magnet = w[6..].parse().unwrap_or(1);
                    }
                    "nokeys" => c.keys = false,
                    w if c.joints.word(w) => {}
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
        KeyOptions {
            shape: self.shape,
            radius: self.diameter_mm * 0.5 / mm,
            length: self.length_mm / mm,
            clearance: self.clearance_mm / mm,
            count: self.count,
            by_hand: self.hand.clone(),
            pegs_on_piece: self.on_piece,
            pegs: self.keys,
            turn: self.turn_deg.to_radians(),
            dowel: self.dowel && self.shape.can_dowel(),
            magnet: self.magnets.then(|| self.magnet_options(mm)),
        }
    }

    /// The magnet and its pocket, in the model's units.
    pub fn magnet_options(&self, mm: f32) -> MagnetOptions {
        let [d, t] = self.magnet_size();
        MagnetOptions { radius: d * 0.5 / mm, thickness: t / mm, glue: self.glue_mm / mm, count: self.magnet_count, by_hand: self.hand_magnets.clone() }
    }

    /// The magnet's width and thickness, in millimetres.
    fn magnet_size(&self) -> [f32; 2] {
        MAGNETS.get(self.magnet).map_or(self.magnet_mm, |m| [m.0, m.1])
    }

    /// The keys a split by the Cut tool is given, if it is to have any (a dowel is a part of its own, so a split of the Cut tool's has none).
    pub fn keys_for_cut(&self, mm: f32) -> Option<KeyOptions> {
        (self.key_cuts && (self.keys || self.magnets)).then(|| KeyOptions { dowel: false, ..self.key_options(mm) })
    }

    /// The connectors a split to fit gives each cut (none if the connectors and magnets are both off), and how far a peg stands out of its face in millimetres.
    pub(super) fn fit_keys(&self, mm: f32) -> (Option<KeyOptions>, f32) {
        let keyed = self.keys || self.magnets;
        let peg = if self.keys && !(self.dowel && self.shape.can_dowel()) { self.length_mm } else { 0.0 };
        (keyed.then(|| self.key_options(mm)), peg)
    }

    /// The connectors in a few words, for the panels that use them.
    pub(super) fn fit_summary(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.keys {
            let dowel = if self.dowel && self.shape.can_dowel() { " dowels" } else { "" };
            parts.push(format!("{}{dowel}, {} mm across, {} mm deep", self.shape.name().to_lowercase(), self.diameter_mm, self.length_mm));
        }
        if self.magnets {
            let [d, t] = self.magnet_size();
            parts.push(format!("{d} x {t} mm magnets"));
        }
        if parts.is_empty() {
            "none".to_string()
        } else {
            parts.join(", ")
        }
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
        if self.drain_press(rect, p) || self.plate_press(rect, p) {
            return true;
        }
        if !((self.printcut.placing || self.printcut.placing_magnet) && self.printcut.open) && !(self.printcut.placing_drain && self.printcut.hollow_open) {
            return false;
        }
        let (o, d) = self.ray(rect, p);
        let b = self.mesh.bounds();
        if self.printcut.placing || self.printcut.placing_magnet {
            let (point, n) = self.printcut.plane(b.min, b.max);
            let den = d.dot(n);
            if den.abs() > 1e-6 {
                let t = (point - o).dot(n) / den;
                let hit = o + d * t;
                if t > 0.0 && (hit - b.centre()).length() < b.radius() * 1.2 {
                    if self.printcut.placing_magnet {
                        self.printcut.hand_magnets.push(hit);
                    } else {
                        self.printcut.hand.push(hit);
                    }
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
        let old = self.object;
        self.object = pre * self.object;
        // A step of its own after the cut's, so undo turns it back before it joins the pieces.
        self.history.push_place(old, self.object, "Pull apart");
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
        if pc.open {
            let (point, n) = pc.plane(b.min, b.max);
            let u = n.any_orthonormal_vector();
            let radius = (pc.magnet_size()[0] * 0.5 + pc.glue_mm) / self.mm_per_unit();
            for h in &pc.hand_magnets {
                let _ = point;
                if let (Some(c), Some(e)) = (project(&vp, rect, to_world(*h)), project(&vp, rect, to_world(*h + u * radius))) {
                    painter.circle(c, c.distance(e).max(4.0), Color32::from_rgba_unmultiplied(90, 170, 255, 90), Stroke::new(2.0, Color32::from_rgb(90, 170, 255)));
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
        let menu = ui.menu(if self.check.busy() || self.fixes.busy() { "Print \u{2022}" } else { "Print" }, |ui| {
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
            if ui.button("Split to fit\u{2026}").on_hover_text("Give your printer's build volume and the model is cut into keyed parts that each fit it, away from thin parts and the borders of face sets").clicked() {
                self.splitfit.open = true;
                ui.close();
            }
            if ui.button("Plate\u{2026}").on_hover_text("Lay each part of a kit on its cut face (or its largest flat face), arrange them on your printer's build plate with a gap, and export one file for each plate").clicked() {
                self.plate.open = true;
                ui.close();
            }
            if ui.button("Base\u{2026}").on_hover_text("A round, oval, square or hex base for a miniature, with a bevel and a label, the figure sunk into it or standing on a peg").clicked() {
                self.bases.open = true;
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
        self.coupon_frame(ctx);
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
        // For the captures: by themselves after a few frames, once the model is in.
        let ready = self.can_fix().is_ok() && !self.mesh_new;
        let (mut coupon, mut under, mut label_under) = (false, false, false);
        let (lit, joint_n) = self.joint_counts();
        let mut joint_ask: Option<super::joints::JointAsk> = None;
        match self.printcut.joints.auto {
            Some((n, _)) if n > 0 => {
                self.printcut.joints.auto = self.printcut.joints.auto.map(|(n, a)| (n - 1, a));
                ctx.request_repaint();
            }
            Some((_, a)) if ready => {
                self.printcut.joints.auto = None;
                joint_ask = Some(a);
            }
            _ => {}
        }
        for (slot, fire) in [(&mut self.printcut.auto_coupon, &mut coupon), (&mut self.printcut.auto_under, &mut under)] {
            match *slot {
                Some(n) if n > 0 => {
                    *slot = Some(n - 1);
                    ctx.request_repaint();
                }
                Some(_) if ready => {
                    *slot = None;
                    *fire = true;
                }
                _ => {}
            }
        }
        let tool = self.tool == crate::brush::Tool::Cut;
        // Short enough to stay clear of the docks along the bottom right; the rest scrolls.
        let tall = (ctx.content_rect().height() - 330.0).max(240.0);
        egui::Window::new("Cut and key").open(&mut open).collapsible(false).resizable(false).vscroll(true).max_height(tall).anchor(Align2::RIGHT_TOP, [-16.0 - crate::layout::right_in(ctx), 64.0]).show(ctx, |ui| {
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
            ui.checkbox(&mut c.keys, "Connectors").on_hover_text("Pegs on one part and sockets a little bigger on the other, on the biggest flat face of the cut and well away from its edge");
            ui.add_enabled_ui(c.keys, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Shape");
                    egui::ComboBox::from_id_salt("connector shape").selected_text(c.shape.name()).show_ui(ui, |ui| {
                        for s in Shape::ALL {
                            ui.selectable_value(&mut c.shape, s, s.name()).on_hover_text(s.tip());
                        }
                    }).response.on_hover_text(c.shape.tip());
                    ui.add_enabled(c.shape.can_dowel(), egui::Checkbox::new(&mut c.dowel, "Dowel")).on_hover_text("A dowel is a part of its own, printed on its own, with a hole for it in both sides. It stands beside the model as a new object");
                });
                let dowel = c.dowel && c.shape.can_dowel();
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(!dowel, |ui| {
                        ui.label("Stands on");
                        egui::ComboBox::from_id_salt("peg side").selected_text(if c.on_piece { "the piece" } else { "the part that stays" }).show_ui(ui, |ui| {
                            ui.selectable_value(&mut c.on_piece, false, "the part that stays");
                            ui.selectable_value(&mut c.on_piece, true, "the piece");
                        });
                    });
                });
                ui.horizontal(|ui| {
                    ui.label(if c.shape.slide() { "Width" } else { "Size" });
                    ui.add(egui::DragValue::new(&mut c.diameter_mm).range(1.0..=30.0).speed(0.1).suffix(" mm")).on_hover_text("Across a round peg, the side of a square or triangle, across the flats of a hex; the width of a slide");
                    ui.label("Depth");
                    ui.add(egui::DragValue::new(&mut c.length_mm).range(1.0..=40.0).speed(0.1).suffix(" mm")).on_hover_text("How far it goes into the other part");
                    ui.label("Turn");
                    ui.add_enabled(c.shape != Shape::Round, egui::DragValue::new(&mut c.turn_deg).range(-180.0..=180.0).speed(1.0).suffix("\u{b0}")).on_hover_text("Turns it about its own middle; for a slide, the way it runs along the face");
                });
                ui.horizontal(|ui| {
                    ui.label("Clearance");
                    ui.add(egui::DragValue::new(&mut c.clearance_mm).range(0.0..=1.0).speed(0.01).suffix(" mm")).on_hover_text("How much bigger the socket is than the peg all round. Fit to the printer below sets it for your printer");
                    ui.label("Count");
                    ui.add_enabled(c.hand.is_empty(), egui::DragValue::new(&mut c.count).range(1..=8)).on_hover_text("How many are placed for you; none when you have placed some by hand");
                });
                ui.horizontal(|ui| {
                    if ui.toggle_value(&mut c.placing, "Place by hand").on_hover_text("Click on the sheet in the view where each one goes. The ones too near the edge of the cut face are dropped").clicked() {
                        c.placing_magnet = false;
                    }
                    if ui.add_enabled(!c.hand.is_empty(), egui::Button::new(format!("Clear {}", c.hand.len()))).clicked() {
                        c.hand.clear();
                    }
                });
            });
            egui::CollapsingHeader::new("Joints that move").default_open(c.joints.auto.is_some()).show(ui, |ui| {
                let (clearance, fdm) = (c.clearance_mm, c.fit.printer == Printer::Fdm);
                if let Some(a) = c.joints.section(ui, clearance, fdm, lit, joint_n) {
                    joint_ask = Some(a);
                }
            });
            egui::CollapsingHeader::new("Fit to the printer").default_open(c.auto_coupon.is_some()).show(ui, |ui| {
                ui.label(RichText::new("Pick your printer and the clearance follows. Print a coupon once to settle the last fraction.").color(p.text_2));
                let before = (c.fit.printer, c.fit.nozzle, c.fit.layer);
                ui.horizontal(|ui| {
                    for pr in Printer::ALL {
                        ui.selectable_value(&mut c.fit.printer, pr, pr.name());
                    }
                    if c.fit.printer == Printer::Fdm {
                        ui.label("Nozzle");
                        egui::ComboBox::from_id_salt("nozzle").selected_text(format!("{} mm", c.fit.nozzle)).show_ui(ui, |ui| {
                            for n in printfit::NOZZLES {
                                ui.selectable_value(&mut c.fit.nozzle, n, format!("{n} mm"));
                            }
                        });
                    } else {
                        ui.label("Layer");
                        egui::ComboBox::from_id_salt("layer").selected_text(format!("{} mm", c.fit.layer)).show_ui(ui, |ui| {
                            for n in printfit::LAYERS {
                                ui.selectable_value(&mut c.fit.layer, n, format!("{n} mm"));
                            }
                        });
                    }
                });
                if before != (c.fit.printer, c.fit.nozzle, c.fit.layer) {
                    c.clearance_mm = c.fit.clearance();
                }
                ui.label(RichText::new(format!("{:.2} mm all round for {}", c.fit.clearance(), c.fit.describe())).font(theme::mono(11.5)).color(p.text_2));
                if ui.add_enabled(c.coupon_job.is_none(), egui::Button::new("Make a test coupon")).on_hover_text("A plate of holes and a plate of pegs of this shape and size, at steps of 0.05 mm clearance, labelled. A new object to print once: press each peg into its hole, and the step that goes in with a push is your clearance").clicked() {
                    coupon = true;
                }
            });
            egui::CollapsingHeader::new("Magnet pockets").default_open(c.magnets || c.auto_under.is_some()).show(ui, |ui| {
                ui.checkbox(&mut c.magnets, "Sink magnets into both faces").on_hover_text("A pocket in each cut face at the same place, so the parts hold together. They are put clear of the connectors");
                ui.horizontal(|ui| {
                    ui.label("Magnet");
                    let name = |i: usize, c: &PrintCut| if i < MAGNETS.len() { format!("{} x {} mm", MAGNETS[i].0, MAGNETS[i].1) } else { format!("{} x {} mm (yours)", c.magnet_mm[0], c.magnet_mm[1]) };
                    egui::ComboBox::from_id_salt("magnet").selected_text(name(c.magnet, c)).show_ui(ui, |ui| {
                        for i in 0..=MAGNETS.len() {
                            let label = if i < MAGNETS.len() { name(i, c) } else { "Your own size".to_string() };
                            ui.selectable_value(&mut c.magnet, i, label);
                        }
                    });
                    if c.magnet >= MAGNETS.len() {
                        ui.add(egui::DragValue::new(&mut c.magnet_mm[0]).range(1.0..=30.0).speed(0.1).suffix(" mm"));
                        ui.label("x");
                        ui.add(egui::DragValue::new(&mut c.magnet_mm[1]).range(0.5..=20.0).speed(0.1).suffix(" mm"));
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Glue room");
                    ui.add(egui::DragValue::new(&mut c.glue_mm).range(0.0..=0.6).speed(0.01).suffix(" mm")).on_hover_text("The pocket is this much wider than the magnet, and this much deeper, so there is room for glue");
                    ui.label("Pairs");
                    ui.add_enabled(c.hand_magnets.is_empty(), egui::DragValue::new(&mut c.magnet_count).range(1..=8));
                });
                ui.horizontal(|ui| {
                    if ui.toggle_value(&mut c.placing_magnet, "Place by hand").on_hover_text("Click on the sheet in the view where each magnet goes").clicked() {
                        c.placing = false;
                    }
                    if ui.add_enabled(!c.hand_magnets.is_empty(), egui::Button::new(format!("Clear {}", c.hand_magnets.len()))).clicked() {
                        c.hand_magnets.clear();
                    }
                });
                if ui.add_enabled(can, egui::Button::new("Sink into the underside")).on_hover_text("No cut: pockets in the model's flat underside (a base's), at the same size, one undo step").clicked() {
                    under = true;
                }
            });
            egui::CollapsingHeader::new("Labels").default_open(c.label || c.auto_under.is_some()).show(ui, |ui| {
                ui.label(RichText::new("A number or a name in a cut face, as big as the face has room for, so a kit goes together the right way.").color(p.text_2));
                ui.checkbox(&mut c.label, "Number the two parts of a split").on_hover_text("The part that stays gets 1 and the piece 2, each on its cut face, clear of the connectors. Split to fit numbers all of its parts");
                ui.horizontal(|ui| {
                    ui.label("Text");
                    ui.add(egui::TextEdit::singleline(&mut c.label_text).desired_width(120.0).hint_text("before the number"));
                });
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut c.label_raised, false, "Sunk in");
                    ui.selectable_value(&mut c.label_raised, true, "Raised");
                    ui.add(egui::DragValue::new(&mut c.label_depth_mm).range(0.2..=2.0).speed(0.02).suffix(" mm"));
                });
                if ui.add_enabled(can && !c.label_text.trim().is_empty(), egui::Button::new("Label the underside")).on_hover_text("No cut: the text above, in the model's flat underside (a base's), clear of any magnet pockets. One undo step").clicked() {
                    label_under = true;
                }
            });
            ui.checkbox(&mut c.key_cuts, "Key the Cut tool's splits too").on_hover_text(if tool { "A lasso, line or box split with the Cut tool gets these connectors and magnet pockets (not dowels)" } else { "A lasso, line or box split with the Cut tool (set to Split) gets these connectors and magnet pockets (not dowels)" });
            ui.add_space(6.0);
            if ui.add_enabled(can, egui::Button::new("Split here")).on_hover_text("One undo step. The part that comes off is a new object").clicked() {
                split = true;
            }
        });
        if !open {
            self.printcut.open = false;
            self.printcut.placing = false;
            self.printcut.placing_magnet = false;
        }
        if split {
            let c = &self.printcut;
            let keys = (c.keys || c.magnets).then(|| c.key_options(mm));
            let label = c.label.then(|| (LabelOptions::in_mm(mm, c.label_raised, c.label_depth_mm), c.label_text.trim().to_string()));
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
                    let (out, extras, note) = match &keys {
                        Some(k) => match printkey::key_split(&out, k, cap_set, ctl) {
                            Ok(keyed) => {
                                let r = keyed.report;
                                let extra = if r.dropped > 0 { format!(", {} dropped", r.dropped) } else { String::new() };
                                let short = if r.shortened > 0 { format!(", {} shortened", r.shortened) } else { String::new() };
                                let extras: Vec<(String, cutparts::Part)> = keyed.dowels.into_iter().map(|d| ("dowels".to_string(), d)).collect();
                                (keyed.out, extras, format!(" with {}{extra}{short}", say_keys(&r)))
                            }
                            Err(Stop::Failed(why)) => (out, Vec::new(), format!(", no connectors: {why}")),
                            Err(e) => return Err(e),
                        },
                        None => (out, Vec::new(), String::new()),
                    };
                    let (mut main, mut piece, mut left_off) = (out.main, out.piece, 0);
                    if let (Some((lo, prefix)), true) = (&label, cap_set != 0) {
                        for (part, n) in [(Some(&mut main), 1), (piece.as_mut(), 2)] {
                            let Some(part) = part else { continue };
                            match printlabel::label_caps(part, &[cap_set], &format!("{prefix}{n}"), lo, ctl)? {
                                Some(l) => *part = l.part,
                                None => left_off += 1,
                            }
                        }
                    }
                    let note = if left_off > 0 { format!("{note}, {left_off} with no room for a label") } else { note };
                    Ok(FixOut { main, piece, extras, say: format!("Split in two{note}") })
                }),
            );
            self.printcut.hand.clear();
            self.printcut.hand_magnets.clear();
            self.printcut.placing = false;
            self.printcut.placing_magnet = false;
        }
        if let Some(ask) = joint_ask {
            use super::joints::{JointAsk, Place};
            let c = &self.printcut;
            let o = c.joints.options(mm, c.clearance_mm, c.fit.printer == Printer::Fdm);
            let j = c.joints.clone();
            let places = match ask {
                JointAsk::Here => vec![Place { point, normal, kind: o.kind, axis: None, name: String::new() }],
                JointAsk::Lit => self.joint_places(false, &j),
                JointAsk::All => self.joint_places(true, &j),
            };
            let o = crate::joints::JointOptions { at: if ask == JointAsk::Here { self.printcut.hand.first().copied() } else { None }, ..o };
            self.printcut.hand.clear();
            self.joint_start(ctx, places, o, mm);
        }
        if under {
            let m = self.printcut.magnet_options(mm);
            let m = MagnetOptions { by_hand: Vec::new(), ..m };
            self.fix_start(
                ctx,
                "Magnet pockets",
                "part",
                Box::new(move |g: &Given<'_>, ctl: &crate::remesh::Ctl<'_>| {
                    let s = g.scene;
                    let part = cutparts::Part { pos: s.pos.to_vec(), tris: s.tris.to_vec(), mask: g.mask.to_vec(), hidden: s.hidden.to_vec(), sets: s.sets.to_vec() };
                    let (part, count, dropped) = printkey::magnets_underneath(&part, &m, ctl)?;
                    let left = if dropped > 0 { format!(", {dropped} left out where it was too thin or near the edge") } else { String::new() };
                    Ok(FixOut { main: part, piece: None, extras: Vec::new(), say: format!("Magnet pockets: {count} sunk into the underside{left}") })
                }),
            );
        }
        if label_under {
            let lo = LabelOptions::in_mm(mm, self.printcut.label_raised, self.printcut.label_depth_mm);
            let text = self.printcut.label_text.trim().to_string();
            self.fix_start(
                ctx,
                "Label the underside",
                "part",
                Box::new(move |g: &Given<'_>, ctl: &crate::remesh::Ctl<'_>| {
                    let s = g.scene;
                    let part = cutparts::Part { pos: s.pos.to_vec(), tris: s.tris.to_vec(), mask: g.mask.to_vec(), hidden: s.hidden.to_vec(), sets: s.sets.to_vec() };
                    match printlabel::label_underside(&part, &text, &lo, ctl)? {
                        Some(l) => Ok(FixOut { main: l.part, piece: None, extras: Vec::new(), say: format!("Labelled the underside: {text}, {:.1} mm tall", l.height * mm) }),
                        None => Err(Stop::Failed("the model has no flat underside with room for that text".to_string())),
                    }
                }),
            );
        }
        if coupon {
            self.coupon_start(ctx, mm);
        }
    }

    /// Makes a fit coupon on a worker, from the shape, size and depth set here and the clearance as the second step.
    fn coupon_start(&mut self, ctx: &Context, mm: f32) {
        if self.printcut.coupon_job.is_some() {
            return;
        }
        let c = &self.printcut;
        let spec = CouponSpec { shape: c.shape, radius: c.diameter_mm * 0.5, length: c.length_mm, base: c.clearance_mm, turn: c.turn_deg.to_radians(), steps: 6 };
        let (tx, rx) = channel();
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                super::levels::pool().install(|| {
                    let cancel = std::sync::atomic::AtomicBool::new(false);
                    let (mut part, clearances) = printfit::coupon(&spec, &crate::remesh::Ctl { say: &|_| {}, cancel: &cancel }).map_err(|e| match e {
                        Stop::Failed(why) => why,
                        _ => "it was stopped".to_string(),
                    })?;
                    // Millimetres to the model's units.
                    for p in &mut part.pos {
                        *p /= mm;
                    }
                    let mesh = super::printfix::into_mesh(part);
                    let cache = crate::io::snapshot::PageCache::build(&mesh.pos);
                    Ok((mesh, cache, clearances))
                })
            }));
            let _ = tx.send(done.unwrap_or_else(|_| Err("something went wrong inside Barro while making it".to_string())));
            ctx2.request_repaint();
        });
        self.printcut.coupon_job = Some(rx);
        self.files.say("Making the test coupon\u{2026}");
    }

    /// Once a frame: takes a finished coupon and stands it beside the model as an object of its own.
    fn coupon_frame(&mut self, ctx: &Context) {
        let Some(rx) = &self.printcut.coupon_job else { return };
        match rx.try_recv() {
            Err(TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
            Err(TryRecvError::Disconnected) => self.printcut.coupon_job = None,
            Ok(result) => {
                self.printcut.coupon_job = None;
                match result {
                    Err(why) => self.files.problem = Some(format!("Couldn't make the test coupon: {why}.")),
                    Ok((mesh, cache, clearances)) => {
                        let b = self.mesh.bounds();
                        let slot = self.new_slot(mesh, cache);
                        let name = self.objs.unique_name("Fit coupon");
                        let at = self.objs.add(&name, slot);
                        let place = self.object.transform_point3(Vec3::new(b.max.x + b.radius() * 0.3, b.min.y, b.min.z));
                        // The same size as the model in hand, so it is millimetres alongside it.
                        let scale = self.object.matrix3.x_axis.length();
                        self.objs.list[at].transform = glam::Affine3A::from_scale_rotation_translation(Vec3::splat(scale), Quat::IDENTITY, place);
                        self.pending = Some(self.objs.list[at].id);
                        self.files.changed();
                        let list: Vec<String> = clearances.iter().map(|c| format!("{c:.2}")).collect();
                        self.files.say(format!("Fit coupon: holes and pegs at {} mm. Print it once; the pair that goes together with a push is your clearance", list.join(", ")));
                        ctx.request_repaint();
                    }
                }
            }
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
        egui::Window::new("Hollow").open(&mut open).collapsible(false).resizable(false).anchor(Align2::RIGHT_TOP, [-16.0 - crate::layout::right_in(ctx), 64.0]).show(ctx, |ui| {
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
            self.drain_section(ui, ctx);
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
                    Ok(FixOut { main: part, piece: None, extras: Vec::new(), say: format!("Hollowed to {wall_mm} mm{cavities}{holes}: {} voxel {:.2} mm, {:.0} ms", crate::io::group_digits(r.nodes), r.voxel * mm, r.field_ms + r.surface_ms + r.holes_ms) })
                }),
            );
            self.printcut.drains.clear();
            self.printcut.placing_drain = false;
            if auto && self.drains.auto_find.is_none() {
                self.printcut.hollow_open = false;
            }
        }
    }
}
