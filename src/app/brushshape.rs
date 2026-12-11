//! How each brush fades and what it stamps, in the window: a small panel under the brush panel with the
//! falloff (a shape to start from and a curve to drag) and the tip, kept for each brush and saved as soon
//! as it changes. The maths is in `shape.rs`; the stroke gets a copy as it begins.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

use egui::{Align2, Area, Id, Order, Rect, RichText, Sense, Vec2};

use super::BarroApp;
use crate::brush::Tool;
use crate::pencurve::Curve;
use crate::penprefs::{Axes, curve_editor_for};
use crate::shape::{Falloff, Made, Profile, Shape, Spin, Tip, TipId, USUAL_GAP, WIDEST_GAP};
use crate::theme::{self, pal};

/// What is saved for one brush.
#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct Saved {
    falloff: Vec<[f32; 2]>,
    tip: Option<String>,
    spin: Spin,
    taper: f32,
    /// The gap between dabs in radii (0: the usual).
    spacing: f32,
    /// It digs in (works the other way) without Alt.
    dig: bool,
    /// Round and Rough, 0 to 1.
    round: f32,
    rough: f32,
    /// Edge, 0 to 1.
    edge: f32,
}

/// Every brush's shape, and the panel's own state.
pub struct Shapes {
    per: Vec<Shape>,
    /// The panel is unfolded.
    pub open: bool,
    /// The pointer is over the panel, so the brush ring and a stroke stay off it.
    pub over: bool,
    /// A picture being chosen and read on a worker: for which brush, and what it found.
    pending: Option<(Tool, Receiver<anyhow::Result<Option<Tip>>>)>,
    /// What went wrong with the last picture, in plain words.
    note: Option<String>,
    /// The tip list's "Browse the library" was pressed (the window opens the Tips and stamps panel).
    pub browse: bool,
}

impl Default for Shapes {
    fn default() -> Self {
        Shapes { per: vec![Shape::default(); Tool::ALL.len()], open: false, over: false, pending: None, note: None, browse: false }
    }
}

const WIDTH: f32 = 164.0;

impl Shapes {
    fn file() -> Option<PathBuf> {
        Some(crate::update::config_dir()?.join("brush-shapes.json"))
    }

    /// What the window starts with: yours, or (when benching, so a bench is the same on any machine) every brush plain.
    /// `BARRO_FALLOFF=<smooth|hard|sphere|linear|sharp|flat>` sets every brush's falloff, `BARRO_TIP=<name or path to a PNG>` gives the
    /// stamping brushes a tip, `BARRO_TIP_SPIN=view` keeps it square to the view and `BARRO_TIP_GAP=<radii>` spaces the dabs, `BARRO_ROUND`, `BARRO_ROUGH` and `BARRO_EDGE` (0 to 1) set Round, Rough and Edge (a stitch tip
    /// is spaced as it is picked, so this is for another tip or another gap); none of these is saved.
    pub fn from_env(bench: bool) -> Shapes {
        let mut s = if bench { Shapes::default() } else { Shapes::load() };
        if let Some(p) = std::env::var("BARRO_FALLOFF").ok().and_then(|n| Profile::ALL.into_iter().find(|p| format!("{p:?}").eq_ignore_ascii_case(&n) || p.name().eq_ignore_ascii_case(&n))) {
            for shape in &mut s.per {
                shape.falloff = Falloff::of(p);
            }
        }
        if let Some(id) = std::env::var("BARRO_TIP").ok().and_then(|n| TipId::parse(&n)) {
            match Tip::load(id) {
                Ok(tip) => {
                    let gap = crate::tips::suggested_gap(&tip.id);
                    for t in Tool::ALL.into_iter().filter(|t| t.takes_tip()) {
                        s.per[t as usize].tip = Some(tip.clone());
                        s.per[t as usize].spacing = gap;
                    }
                }
                Err(e) => log::warn!("BARRO_TIP: {e:#}"),
            }
        }
        for (key, which) in [("BARRO_ROUND", 0), ("BARRO_ROUGH", 1), ("BARRO_EDGE", 2)] {
            if let Some(v) = std::env::var(key).ok().and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite()) {
                for shape in &mut s.per {
                    *[&mut shape.round, &mut shape.rough, &mut shape.edge][which] = v.clamp(0.0, 1.0);
                }
            }
        }
        if std::env::var("BARRO_TIP_SPIN").is_ok_and(|v| v.eq_ignore_ascii_case("view")) {
            for shape in &mut s.per {
                shape.spin = Spin::View;
            }
        }
        if let Some(gap) = std::env::var("BARRO_TIP_GAP").ok().and_then(|v| v.parse::<f32>().ok()) {
            for shape in &mut s.per {
                shape.spacing = gap.clamp(0.0, WIDEST_GAP);
            }
        }
        s
    }

    fn load() -> Shapes {
        Shapes::decode(&Shapes::file().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default())
    }

    /// The shapes a file holds, each put right (a curve out of range, a picture that has gone, a brush that no longer exists: the usual instead).
    fn decode(saved: &BTreeMap<String, Saved>) -> Shapes {
        let mut s = Shapes::default();
        for t in Tool::ALL {
            let Some(v) = saved.get(t.name()) else { continue };
            let shape = &mut s.per[t as usize];
            if v.falloff.len() >= 2 {
                shape.falloff = Falloff::new(Curve { points: v.falloff.clone() });
            }
            shape.spin = v.spin;
            shape.dig = v.dig && t.digs();
            shape.round = if v.round.is_finite() { v.round.clamp(0.0, 1.0) } else { 0.0 };
            shape.rough = if v.rough.is_finite() { v.rough.clamp(0.0, 1.0) } else { 0.0 };
            shape.edge = if v.edge.is_finite() { v.edge.clamp(0.0, 1.0) } else { 0.0 };
            shape.taper = if t == Tool::SnakeHook && v.taper.is_finite() { v.taper.clamp(0.0, 1.0) } else { 0.0 };
            shape.spacing = if v.spacing.is_finite() { v.spacing.clamp(0.0, WIDEST_GAP) } else { 0.0 };
            if t.takes_tip()
                && let Some(id) = v.tip.as_deref().and_then(TipId::parse)
            {
                match Tip::load(id) {
                    Ok(tip) => shape.tip = Some(tip),
                    Err(e) => log::warn!("{}'s tip: {e:#}", t.name()),
                }
            }
        }
        s
    }

    /// What goes in the file: only what isn't the usual.
    fn encode(&self) -> BTreeMap<String, Saved> {
        let plain = Shape::default();
        Tool::ALL
            .into_iter()
            .filter_map(|t| {
                let shape = &self.per[t as usize];
                let tip = shape.tip.as_ref().map(|t| t.id.text());
                (shape.falloff != plain.falloff || tip.is_some() || shape.spin != plain.spin || shape.taper != plain.taper || shape.spacing != plain.spacing || shape.dig || shape.round > 0.0 || shape.rough > 0.0 || shape.edge > 0.0).then(|| (t.name().to_string(), Saved { falloff: shape.falloff.curve.points.clone(), tip, spin: shape.spin, taper: shape.taper, spacing: shape.spacing, dig: shape.dig, round: shape.round, rough: shape.rough, edge: shape.edge }))
            })
            .collect()
    }

    /// Saved at once whenever it changes. A failure is only logged.
    fn save(&self) {
        let Some(path) = Shapes::file() else { return };
        let saved = self.encode();
        if let Err(e) = crate::io::atomic::write(&path, false, |w| serde_json::to_writer_pretty(w, &saved).map_err(Into::into)) {
            log::warn!("couldn't save the brush shapes: {e:#}");
        }
    }

    /// Puts `tip` (or the round dab, with none) on `tool`, or on every brush that takes a tip when `all` is set or `tool` takes none. Saved at once.
    /// A tip made to be laid as a row of marks (a stitch) sets the brush's spacing to its own; leaving one for a tip that isn't takes the spacing off again,
    /// while a spacing you set yourself stays through the other tips.
    pub fn put_tip(&mut self, tool: Tool, tip: Option<Tip>, all: bool) {
        self.set_tip(tool, tip, all);
        self.save();
    }

    /// Sets `tool` to dig in (or build up) without Alt. Saved at once.
    pub fn put_dig(&mut self, tool: Tool, dig: bool) {
        if tool.digs() && self.per[tool as usize].dig != dig {
            self.per[tool as usize].dig = dig;
            self.save();
        }
    }

    /// `put_tip` without the saving.
    fn set_tip(&mut self, tool: Tool, tip: Option<Tip>, all: bool) {
        let gap = tip.as_ref().map_or(0.0, |t| crate::tips::suggested_gap(&t.id));
        for t in Tool::ALL.into_iter().filter(|t| t.takes_tip()) {
            if t == tool || all || !tool.takes_tip() {
                let shape = &mut self.per[t as usize];
                let was = shape.tip.as_ref().map_or(0.0, |t| crate::tips::suggested_gap(&t.id));
                if gap > 0.0 || was > 0.0 {
                    shape.spacing = gap;
                }
                shape.tip = tip.clone();
            }
        }
    }

    /// Every brush's shape, in the order of `Tool::ALL`, for the scene's undo to keep.
    pub fn all(&self) -> &[Shape] {
        &self.per
    }

    /// Puts every brush's shape back as an undo or a redo had it, and saves them as they are now.
    pub fn put_all(&mut self, per: &[Shape]) {
        if per.len() == self.per.len() && self.per != per {
            self.per = per.to_vec();
            self.save();
        }
    }

    /// How `tool` weighs a dab.
    pub fn of(&self, tool: Tool) -> &Shape {
        &self.per[tool as usize]
    }

    /// The tip `tool` stamps, if it takes one and has one.
    pub fn tip_of(&self, tool: Tool) -> Option<&Tip> {
        self.per[tool as usize].tip.as_ref().filter(|_| tool.takes_tip())
    }

    /// Picks up a picture the worker has read.
    fn poll(&mut self) {
        let Some((tool, rx)) = &self.pending else { return };
        let tool = *tool;
        match rx.try_recv() {
            Ok(Ok(Some(tip))) => {
                self.per[tool as usize].tip = Some(tip);
                self.note = None;
                self.pending = None;
                self.save();
            }
            Ok(Ok(None)) => self.pending = None,
            Ok(Err(e)) => {
                self.note = Some(format!("{e:#}"));
                self.pending = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(_) => self.pending = None,
        }
    }

    /// Asks which picture to use, on a worker (the dialog and the reading both take longer than a frame).
    fn choose_picture(&mut self, tool: Tool) {
        if self.pending.is_some() {
            return;
        }
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let picked = crate::dialog::file().set_title("Pick a picture for the tip").add_filter("PNG picture", &["png"]).pick_file();
            let _ = tx.send(match picked {
                Some(path) => Tip::load(TipId::File(path)).map(Some),
                None => Ok(None),
            });
        });
        self.pending = Some((tool, rx));
        self.note = None;
    }
}

impl BarroApp {
    /// The brush's falloff and tip: a drop-down from the bar along the top, or in compact the rail's flyout.
    pub(super) fn shape_panel(&mut self, ctx: &egui::Context, vp: Rect) {
        self.shapes.poll();
        let dock = crate::layout::dock(ctx);
        if !dock.compact && !self.shapes.open {
            return;
        }
        let tool = self.tool;
        let stamps = self.shapes.tip_of(tool).is_some();
        let mut changed = false;
        let mut choose = false;
        let mut browse = false;
        let (open, summary) = (self.shapes.open, shape_summary(self.shapes.of(tool), tool));
        let (pivot, pos) = if dock.compact { dock.tools_pos_below(vp, 0.0) } else { super::toolbar::Drops::under(self.drops.falloff) };
        let note = self.shapes.note.clone();
        let busy = self.shapes.pending.is_some();
        let resp = Area::new(Id::NULL.with("brush shape panel")).order(Order::Foreground).pivot(pivot).fixed_pos(pos).show(ctx, |ui| {
            theme::panel_frame().show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.set_width(WIDTH);
                let (head, r) = ui.allocate_exact_size(Vec2::new(WIDTH, 24.0), Sense::click());
                let r = r.on_hover_text("Falloff: how the brush fades from the middle to the rim. Tip: a picture the brush stamps in place of a round dab").on_hover_cursor(egui::CursorIcon::PointingHand);
                if r.hovered() {
                    ui.painter().rect_filled(head, 6.0, pal().hover);
                }
                ui.painter().text(head.left_center() + Vec2::new(6.0, 0.0), Align2::LEFT_CENTER, "FALLOFF AND TIP", theme::semibold(10.5), pal().text_2);
                ui.painter().text(head.right_center() - Vec2::new(6.0, 0.0), Align2::RIGHT_CENTER, if open { "-" } else { "+" }, theme::mono(12.0), pal().text_3);
                if !open {
                    ui.horizontal(|ui| {
                        ui.add_space(6.0);
                        ui.label(RichText::new(summary).font(theme::medium(11.5)).color(pal().text_3));
                    });
                }
                if r.clicked() {
                    self.shapes.open = !self.shapes.open;
                }
                if !open {
                    return;
                }
                let shape = &mut self.shapes.per[tool as usize];
                if tool.takes_falloff() {
                    ui.label(RichText::new("Falloff").font(theme::medium(12.0)).color(pal().text_2));
                    let name = shape.falloff.profile().map_or("Custom", Profile::name);
                    egui::ComboBox::from_id_salt("falloff shape").selected_text(name).width(WIDTH - 12.0).show_ui(ui, |ui| {
                        for p in Profile::ALL {
                            if ui.selectable_label(shape.falloff.profile() == Some(p), p.name()).on_hover_text(p.about()).clicked() {
                                shape.falloff = Falloff::of(p);
                                changed = true;
                            }
                        }
                    });
                    ui.add_enabled_ui(!stamps, |ui| {
                        let mut curve = shape.falloff.curve.clone();
                        let axes = Axes { label: "from the middle", hint: "How far from the middle of the dab across, how strongly the brush works there up.", diagonal: false };
                        if curve_editor_for(ui, 140.0, &mut curve, None, &axes) {
                            shape.falloff = Falloff::new(curve);
                            changed = true;
                        }
                    });
                    let words = if stamps { "The tip sets the shape, so this is for when it's off." } else { "Drag a point to bend the curve. Click the line to add one, double-click a point to take it out." };
                    ui.label(RichText::new(words).font(theme::medium(11.0)).color(pal().text_3));
                    ui.add_enabled_ui(!stamps, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Round").font(theme::medium(12.0)).color(pal().text_2));
                            ui.add_space(ui.available_width() - 104.0);
                            let r = ui.add(egui::Slider::new(&mut shape.round, 0.0..=1.0).show_value(false)).on_hover_text("Draws the falloff towards a round bowl (or dome): with a hard circle and Dig, a crater with a rounder, deeper-looking floor");
                            changed |= r.changed();
                        });
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Rough").font(theme::medium(12.0)).color(pal().text_2));
                            ui.add_space(ui.available_width() - 104.0);
                            let r = ui.add(egui::Slider::new(&mut shape.rough, 0.0..=1.0).show_value(false)).on_hover_text("Breaks the dab up with a grainy noise: rough crater floors and ragged rims, rock, bark. The grain is fixed to the clay, so going over a spot again roughens it more");
                            changed |= r.changed();
                        });
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Edge").font(theme::medium(12.0)).color(pal().text_2));
                            ui.add_space(ui.available_width() - 104.0);
                            let r = ui.add(egui::Slider::new(&mut shape.edge, 0.0..=1.0).show_value(false)).on_hover_text("Makes the dab's outline ragged: the rim is pulled in, more in some places than others, so a crater or a chip isn't a perfect circle. It stays inside the ring");
                            changed |= r.changed();
                        });
                    });
                } else {
                    ui.label(RichText::new(if tool == Tool::ElasticGrab { "Elastic grab has its own spring, so no falloff to set." } else if tool == Tool::Stamp { "A stamp is its own shape, so no falloff to set. Pick one in Tips and stamps." } else { "This brush cuts its own shape, so no falloff to set." }).font(theme::medium(11.0)).color(pal().text_3));
                }
                if tool.takes_tip() {
                    ui.add_space(4.0);
                    ui.label(RichText::new("Tip").font(theme::medium(12.0)).color(pal().text_2));
                    let name = shape.tip.as_ref().map_or_else(|| "None (round)".to_string(), |t| t.id.name());
                    egui::ComboBox::from_id_salt("tip pick").selected_text(name).width(WIDTH - 12.0).show_ui(ui, |ui| {
                        if ui.selectable_label(shape.tip.is_none(), "None (round)").on_hover_text("A round dab, shaped by the falloff").clicked() {
                            shape.tip = None;
                            changed = true;
                        }
                        for m in Made::ALL {
                            let on = shape.tip.as_ref().is_some_and(|t| t.id == TipId::Made(m));
                            if ui.selectable_label(on, m.name()).on_hover_text(m.about()).clicked() {
                                shape.tip = Some(Tip::made(m));
                                changed = true;
                            }
                        }
                        ui.separator();
                        if ui.button("Browse the library...").on_hover_text("Over forty more tips with thumbnails, groups, search and favourites, in the Tips and stamps panel").clicked() {
                            browse = true;
                        }
                        if ui.add_enabled(!busy, egui::Button::new("Open a picture...")).on_hover_text("A greyscale PNG: white lays or takes the full amount, black leaves the clay alone").clicked() {
                            choose = true;
                        }
                    });
                    if shape.tip.is_some() {
                        let mut spin = shape.spin;
                        egui::ComboBox::from_id_salt("tip spin").selected_text(spin.name()).width(WIDTH - 12.0).show_ui(ui, |ui| {
                            for s in [Spin::Stroke, Spin::View] {
                                ui.selectable_value(&mut spin, s, s.name());
                            }
                        });
                        if spin != shape.spin {
                            shape.spin = spin;
                            changed = true;
                        }
                    }
                    if !tool.drags() {
                        // 0 is the usual, which the slider shows as its least: dabs 0.15 radii apart run into a line.
                        let mut gap = shape.gap();
                        let resp = ui.add(egui::Slider::new(&mut gap, USUAL_GAP..=WIDEST_GAP).text("Spacing").custom_formatter(|v, _| if v <= USUAL_GAP as f64 + 1e-6 { "Line".to_string() } else { format!("{v:.1} r") }).custom_parser(|t| t.trim().trim_end_matches('r').trim().parse::<f64>().ok())).on_hover_text("How far apart the dabs are laid along the stroke, in radii. A line at the least; wider and a tip comes out as a row of separate marks, each turned to follow the stroke (stitches, rivets, beads)");
                        if resp.changed() {
                            shape.spacing = if gap <= USUAL_GAP + 1e-4 { 0.0 } else { gap };
                            changed = true;
                        }
                    }
                    if let Some(note) = &note {
                        ui.label(RichText::new(note).font(theme::medium(11.0)).color(pal().warn));
                    }
                }
                if tool == Tool::SnakeHook {
                    ui.add_space(4.0);
                    ui.label(RichText::new("Taper").font(theme::medium(12.0)).color(pal().text_2));
                    let mut taper = shape.taper;
                    ui.spacing_mut().slider_width = WIDTH - 60.0;
                    ui.add(egui::Slider::new(&mut taper, 0.0..=1.0).custom_formatter(|v, _| format!("{:.0}%", v * 100.0))).on_hover_text("How much the hook narrows as you pull, so a tuft of hair, a horn or a thorn comes to a point. 0 keeps it as wide as it began; 100% narrows it to a tenth by three radii out");
                    if taper != shape.taper {
                        shape.taper = taper;
                        changed = true;
                    }
                }
            });
        });
        self.shapes.over = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| resp.response.rect.contains(p));
        if choose {
            self.shapes.choose_picture(tool);
        }
        self.shapes.browse |= browse;
        if changed {
            self.shapes.save();
        }
    }
}

/// "Smooth, no tip": the folded panel's one line.
pub(super) fn shape_summary(shape: &Shape, tool: Tool) -> String {
    let mut fall = if !tool.takes_falloff() { "Own shape".to_string() } else { shape.falloff.profile().map_or("Custom falloff", Profile::name).to_string() };
    if tool.takes_falloff() && shape.round > 0.0 {
        fall += ", round";
    }
    if tool.takes_falloff() && shape.rough > 0.0 {
        fall += ", rough";
    }
    if tool.takes_falloff() && shape.edge > 0.0 {
        fall += ", ragged";
    }
    match (&shape.tip, tool.takes_tip()) {
        (Some(t), true) if shape.spacing > USUAL_GAP => format!("{fall}, {}, every {:.1} r", t.id.name(), shape.gap()),
        (Some(t), true) => format!("{fall}, {}", t.id.name()),
        _ if tool == Tool::SnakeHook && shape.taper > 0.0 => format!("{fall}, taper {:.0}%", shape.taper * 100.0),
        _ => fall,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_brush_set_to_dig_is_saved_and_comes_back_and_one_with_no_other_way_never_digs() {
        let mut s = Shapes::default();
        s.per[Tool::Draw as usize].dig = true;
        s.per[Tool::Smooth as usize].dig = true;
        let back = Shapes::decode(&serde_json::from_str(&serde_json::to_string(&s.encode()).unwrap()).unwrap());
        assert!(back.of(Tool::Draw).dig);
        assert!(!back.of(Tool::Clay).dig && !back.of(Tool::Smooth).dig);
        let mut s = Shapes::default();
        s.per[Tool::Mask as usize].dig = true;
        assert!(Shapes::decode(&s.encode()).of(Tool::Mask).dig == false);
    }

    #[test]
    fn round_and_rough_are_saved_and_come_back_and_bend_the_weight() {
        let mut s = Shapes::default();
        s.per[Tool::Draw as usize].falloff = Falloff::of(Profile::Hard);
        s.per[Tool::Draw as usize].round = 0.5;
        s.per[Tool::Draw as usize].rough = 0.3;
        s.per[Tool::Draw as usize].edge = 0.8;
        let back = Shapes::decode(&serde_json::from_str(&serde_json::to_string(&s.encode()).unwrap()).unwrap());
        let shape = back.of(Tool::Draw);
        assert_eq!((shape.round, shape.rough, shape.edge), (0.5, 0.3, 0.8));
        let w = shape.weighing();
        // Halfway between a hard circle and a sphere at 0.95 of the way out, and the plain falloff is untouched.
        let want = Profile::Hard.at(0.95) + (Profile::Sphere.at(0.95) - Profile::Hard.at(0.95)) * 0.5;
        assert!((w.at(0.95) - want).abs() < 1e-5);
        assert_eq!(shape.falloff.at(0.95), Profile::Hard.at(0.95));
        // The grain takes off at most the rough, and something somewhere.
        let g: Vec<f32> = (0..400).map(|i| w.grain(glam::Vec3::new(i as f32 * 0.013, (i % 7) as f32 * 0.05, 0.2), 0.3)).collect();
        assert!(g.iter().all(|&g| (0.7 - 1e-5..=1.0).contains(&g)));
        assert!(g.iter().cloned().fold(1.0, f32::min) < 0.9);
        assert_eq!(shape.falloff.grain(glam::Vec3::ONE, 0.3), 1.0);
        // Edge only ever pulls the rim in, by up to its share, and somewhere it does.
        let t: Vec<f32> = (0..400).map(|i| w.ragged(0.8, glam::Vec3::new(i as f32 * 0.013, (i % 7) as f32 * 0.05, 0.2), 0.3)).collect();
        assert!(t.iter().all(|&t| (0.8..=0.8 / (1.0 - 0.8 * crate::shape::EDGE_PULL) + 1e-5).contains(&t)));
        assert!(t.iter().cloned().fold(0.0, f32::max) > 0.9);
        assert_eq!(shape.falloff.ragged(0.8, glam::Vec3::ONE, 0.3), 0.8);
    }

    #[test]
    fn a_hard_circle_is_full_strength_nearly_to_the_rim_and_a_soft_one_isnt() {
        assert_eq!(Profile::Hard.at(0.0), 1.0);
        assert_eq!(Profile::Hard.at(0.85), 1.0);
        assert!(Profile::Hard.at(0.95) > 0.2 && Profile::Hard.at(0.95) < 0.8);
        assert_eq!(Profile::Hard.at(1.0), 0.0);
        assert!(Profile::Smooth.at(0.5) < 0.6);
        assert_eq!(Falloff::of(Profile::Hard).profile(), Some(Profile::Hard));
    }

    #[test]
    fn only_what_isnt_the_usual_is_saved_and_it_comes_back() {
        let mut s = Shapes::default();
        assert!(s.encode().is_empty());
        s.per[Tool::Draw as usize].falloff = Falloff::of(Profile::Sharp);
        let mut curve = Profile::Linear.curve();
        curve.move_to(3, 0.4, 0.9);
        s.per[Tool::Clay as usize].falloff = Falloff::new(curve.clone());
        s.per[Tool::Clay as usize].tip = Some(Tip::made(Made::Star));
        s.per[Tool::Clay as usize].spin = Spin::View;
        s.per[Tool::SnakeHook as usize].taper = 0.6;
        let text = serde_json::to_string(&s.encode()).unwrap();
        let back = Shapes::decode(&serde_json::from_str(&text).unwrap());
        assert_eq!(back.of(Tool::Draw).falloff.profile(), Some(Profile::Sharp));
        assert_eq!(back.of(Tool::Clay).falloff.curve, curve);
        assert_eq!(back.of(Tool::Clay).tip.as_ref().map(|t| t.id.clone()), Some(TipId::Made(Made::Star)));
        assert_eq!(back.of(Tool::Clay).spin, Spin::View);
        assert_eq!(back.of(Tool::Smooth).falloff.profile(), Some(Profile::Smooth));
        assert_eq!(back.of(Tool::SnakeHook).taper, 0.6);
        assert_eq!(back.of(Tool::Draw).taper, 0.0);
        // A taper written against another brush, or out of range, is not believed.
        let odd: BTreeMap<String, Saved> = serde_json::from_str(r#"{"Draw": {"taper": 0.5}, "Snake hook": {"taper": 7.0}}"#).unwrap();
        let odd = Shapes::decode(&odd);
        assert_eq!((odd.of(Tool::Draw).taper, odd.of(Tool::SnakeHook).taper), (0.0, 1.0));
        assert_eq!(text.matches("falloff").count(), 3, "{text}");
    }

    #[test]
    fn a_spacing_is_saved_with_the_brush_and_comes_back_and_an_old_file_has_none() {
        let mut s = Shapes::default();
        s.per[Tool::Draw as usize].tip = Some(Tip::load(TipId::Gen("runstitch")).unwrap());
        s.per[Tool::Draw as usize].spacing = 2.0;
        s.per[Tool::Inflate as usize].spacing = 0.7;
        let text = serde_json::to_string(&s.encode()).unwrap();
        let back = Shapes::decode(&serde_json::from_str(&text).unwrap());
        assert_eq!(back.of(Tool::Draw).spacing, 2.0);
        assert_eq!(back.of(Tool::Draw).tip.as_ref().map(|t| t.id.clone()), Some(TipId::Gen("runstitch")));
        assert_eq!(back.of(Tool::Inflate).spacing, 0.7, "a spacing with no tip is kept too");
        assert_eq!(back.of(Tool::Clay).spacing, 0.0);
        assert_eq!(text.matches("spacing").count(), 2, "{text}");
        // A file from before spacing existed, and one with nonsense in it.
        let old: BTreeMap<String, Saved> = serde_json::from_str(r#"{"Draw": {"tip": "star"}, "Clay": {"spacing": 99.0}, "Smooth": {"spacing": -3.0}}"#).unwrap();
        let s = Shapes::decode(&old);
        assert_eq!(s.of(Tool::Draw).spacing, 0.0);
        assert_eq!(s.of(Tool::Clay).spacing, WIDEST_GAP);
        assert_eq!(s.of(Tool::Smooth).spacing, 0.0);
    }

    #[test]
    fn picking_a_stitch_spaces_the_brush_and_leaving_it_takes_the_spacing_off_but_yours_stays() {
        let mut s = Shapes::default();
        let stitch = Tip::load(TipId::Gen("runstitch")).unwrap();
        s.set_tip(Tool::Draw, Some(stitch), false);
        assert_eq!(s.of(Tool::Draw).spacing, 2.0);
        assert_eq!(s.of(Tool::Clay).spacing, 0.0, "only the brush asked");
        s.set_tip(Tool::Draw, Some(Tip::made(Made::Star)), false);
        assert_eq!(s.of(Tool::Draw).spacing, 0.0, "a tip that is laid as a line has no gap");
        s.per[Tool::Draw as usize].spacing = 0.8;
        s.set_tip(Tool::Draw, Some(Tip::load(TipId::Gen("pores")).unwrap()), false);
        assert_eq!(s.of(Tool::Draw).spacing, 0.8, "a gap you set yourself stays");
    }

    #[test]
    fn a_file_with_odd_things_in_it_gives_the_usual() {
        let odd: BTreeMap<String, Saved> = serde_json::from_str(r#"{"Draw": {"falloff": [[0.3, 7.0], [0.2, -1.0]], "tip": "/no/such/picture.png"}, "Smooth": {"tip": "star"}, "Gone": {}}"#).unwrap();
        let s = Shapes::decode(&odd);
        // Out of range, out of order: put right, and still a falloff that runs from the middle to the rim.
        let f = &s.of(Tool::Draw).falloff;
        assert!(f.at(0.0) >= 0.0 && f.at(1.0) <= 1.0 && f.at(0.5).is_finite());
        assert!(s.of(Tool::Draw).tip.is_none(), "a picture that isn't there isn't a tip");
        assert!(s.of(Tool::Smooth).tip.is_some());
    }
}
