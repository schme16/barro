//! The pen settings and the pen check: the pressure curves for strength and size, whether tilt
//! steers the tip, the stabiliser, and a live look at what the pen is sending (its pressure,
//! its lean and how often it reports) so a tablet that isn't working is seen at once.
//!
//! The settings are saved in the config folder as soon as they change. The button and the
//! popover sit over the view's top right, apart from the top bar.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Instant;

use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};

use crate::pen::{PenSample, PenStatus};
use crate::pencurve::{Curve, MAX_POINTS, Preset};
use crate::stabiliser;
use crate::theme::{self, pal};

/// What a person sets about their pen. Applies to every brush.
#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct PenPrefs {
    /// How hard the pen presses to how strongly the brush works.
    pub strength: Curve,
    /// How hard the pen presses to how wide the brush is (when `size_on`).
    pub size: Curve,
    /// Pressure changes the brush's size as well as its strength.
    pub size_on: bool,
    /// The way the pen leans turns the square tip and tilts Flatten's plane.
    pub tilt: bool,
    /// The string's length for the stabiliser, 0 (off) to 1.
    pub stabiliser: f32,
    /// With the stabiliser on, finishing the stroke to where the pen lifted.
    pub catch_up: bool,
    /// The pen's eraser end works the other way, as Alt does.
    pub eraser_inverts: bool,
}

impl Default for PenPrefs {
    fn default() -> Self {
        PenPrefs { strength: Curve::even(), size: Curve::even(), size_on: false, tilt: false, stabiliser: 0.0, catch_up: true, eraser_inverts: true }
    }
}

/// How lean has to be (0..1) before the pen counts as leaning at all.
pub const LEAN_MIN: f32 = 0.08;

impl PenPrefs {
    fn file() -> Option<PathBuf> {
        Some(crate::update::config_dir()?.join("pen.json"))
    }

    pub fn load() -> PenPrefs {
        let mut p: PenPrefs = PenPrefs::file().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        p.strength = p.strength.fixed();
        p.size = p.size.fixed();
        p.stabiliser = p.stabiliser.clamp(0.0, 1.0);
        p
    }

    /// What the window starts with: yours, or (when benching, so a bench is the same on any machine)
    /// the plain settings. `BARRO_STABILISER=<0..1>`, `BARRO_TILT=1` and `BARRO_PEN_STRENGTH=<preset>` and
    /// `BARRO_PEN_SIZE=<preset>` (`soft`, `firm`, ...) set those for a bench or a capture, and are never saved.
    pub fn from_env(bench: bool) -> PenPrefs {
        let mut p = if bench { PenPrefs::default() } else { PenPrefs::load() };
        if let Some(v) = std::env::var("BARRO_STABILISER").ok().and_then(|v| v.parse::<f32>().ok()) {
            p.stabiliser = v.clamp(0.0, 1.0);
        }
        if std::env::var_os("BARRO_TILT").is_some() {
            p.tilt = true;
        }
        if let Some(preset) = std::env::var("BARRO_PEN_STRENGTH").ok().and_then(|n| Preset::ALL.into_iter().find(|p| p.name().eq_ignore_ascii_case(&n))) {
            p.strength = preset.curve();
        }
        if let Some(preset) = std::env::var("BARRO_PEN_SIZE").ok().and_then(|n| Preset::ALL.into_iter().find(|p| p.name().eq_ignore_ascii_case(&n))) {
            p.size_on = true;
            p.size = preset.curve();
        }
        p
    }

    /// Saved at once whenever it changes. A failure is only logged.
    pub fn save(&self) {
        let Some(path) = PenPrefs::file() else { return };
        if let Err(e) = crate::io::atomic::write(&path, false, |w| serde_json::to_writer_pretty(w, self).map_err(Into::into)) {
            log::warn!("couldn't save the pen settings: {e:#}");
        }
    }

    /// The string's length in points, none with the stabiliser off.
    pub fn reach(&self) -> Option<f32> {
        stabiliser::reach(self.stabiliser)
    }

    /// The strength a dab presses with at this pressure.
    pub fn strength_at(&self, pressure: f32) -> f32 {
        self.strength.apply(pressure)
    }

    /// The share of the brush's size at this pressure (never quite nothing, so a stroke stays a line).
    pub fn size_at(&self, pressure: f32) -> f32 {
        if self.size_on { self.size.apply(pressure).max(0.03) } else { 1.0 }
    }
}

/// The pen's last few seconds, for the pen check.
pub struct Meter {
    /// When, how hard, and whether touching, newest last (on the pen's own clock).
    trace: VecDeque<(f64, f32, bool)>,
    /// The harder presses, to say how far this pen goes.
    peak: f32,
    /// How many readings have come in.
    count: u64,
    /// When the last reading came in, by this machine's clock.
    last: Option<Instant>,
    /// Readings a second, from the last stretch of them.
    rate: f32,
}

/// How much history the check keeps and draws.
const SPAN: f64 = 4.0;

impl Default for Meter {
    fn default() -> Self {
        Meter { trace: VecDeque::new(), peak: 0.0, count: 0, last: None, rate: 0.0 }
    }
}

impl Meter {
    /// Takes in the readings a frame brought, oldest first.
    pub fn feed(&mut self, readings: &[PenSample], now: Instant) {
        let Some(newest) = readings.last() else { return };
        for r in readings {
            self.trace.push_back((r.t, r.pressure, r.touching));
            if r.touching {
                self.peak = self.peak.max(r.pressure);
            }
        }
        self.count += readings.len() as u64;
        self.last = Some(now);
        while self.trace.front().is_some_and(|f| newest.t - f.0 > SPAN) {
            self.trace.pop_front();
        }
        // A rate over the last half second of readings (or fewer, when there haven't been that many).
        let recent: Vec<f64> = self.trace.iter().rev().take_while(|r| newest.t - r.0 <= 0.5).map(|r| r.0).collect();
        if recent.len() >= 3 {
            let span = recent[0] - recent[recent.len() - 1];
            if span > 0.0 {
                self.rate = ((recent.len() - 1) as f64 / span) as f32;
            }
        }
    }

    /// Readings a second, while readings are coming in (none once they stop).
    pub fn rate(&self, now: Instant) -> Option<f32> {
        self.last.filter(|l| (now - *l).as_secs_f32() < 0.6).map(|_| self.rate).filter(|r| *r > 0.0)
    }

    /// The hardest the pen has pressed since it was last cleared.
    pub fn peak(&self) -> f32 {
        self.peak
    }

    pub fn clear(&mut self) {
        self.peak = 0.0;
    }

    #[cfg(test)]
    pub fn count(&self) -> u64 {
        self.count
    }

    /// The trace as (seconds ago, pressure, touching), oldest first, `ago` counting from when the
    /// last reading came in (so it slides along as the pen goes quiet).
    pub fn points(&self, now: Instant) -> Vec<(f32, f32, bool)> {
        let Some(last) = self.last else { return Vec::new() };
        let quiet = (now - last).as_secs_f64();
        let newest = self.trace.back().map_or(0.0, |r| r.0);
        self.trace.iter().map(|r| ((quiet + newest - r.0) as f32, r.1, r.2)).filter(|r| r.0 <= SPAN as f32).collect()
    }
}

/// What the popover changed this frame.
#[derive(Default)]
pub struct Changes {
    /// A setting changed, so they are to be saved.
    pub prefs: bool,
}

/// The popover, hung from the top bar's **Pen** button (`button` is where that is): the pen check,
/// the two curves, tilt and the stabiliser. `open` goes false when it is closed (Escape, or a
/// click elsewhere).
pub fn popover(ctx: &egui::Context, button: Rect, open: &mut bool, prefs: &mut PenPrefs, status: &PenStatus, meter: &mut Meter) -> Changes {
    // Under the button, kept on the screen.
    let width = 312.0 + 28.0;
    let at = Pos2::new(button.left().min(ctx.content_rect().right() - width - 8.0).max(8.0), button.bottom() + 6.0);
    let mut changes = Changes::default();
    let before = prefs.clone();
    let now = Instant::now();
    let shown = egui::Area::new(egui::Id::NULL.with("pen popover")).order(egui::Order::Foreground).pivot(Align2::LEFT_TOP).fixed_pos(at).show(ctx, |ui| {
        theme::panel_frame().inner_margin(egui::Margin::same(14)).show(ui, |ui| {
            ui.set_width(312.0);
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            check(ui, status, meter, now);
            ui.separator();
            curves(ui, prefs, status);
            ui.separator();
            lean_and_string(ui, prefs);
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(*prefs != PenPrefs::default(), egui::Button::new("Reset pen settings")).clicked() {
                    *prefs = PenPrefs::default();
                }
            });
        });
    });
    changes.prefs = *prefs != before;
    // A click anywhere else closes it (the button toggles it itself), and so does Escape.
    let inside = shown.response.rect.expand(4.0);
    let away = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !inside.contains(p) && !button.contains(p)));
    if away || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        *open = false;
    }
    changes
}

/// The pen check: what the pen is, and what it is sending right now.
fn check(ui: &mut egui::Ui, status: &PenStatus, meter: &mut Meter, now: Instant) {
    ui.label(egui::RichText::new("Pen check").font(theme::semibold(14.0)).color(pal().text));
    let name = match (&status.device, &status.problem) {
        (Some(name), None) => format!("{name}, {} pressure levels", status.levels),
        (Some(name), Some(why)) => format!("{name}: {why}"),
        (None, Some(why)) => format!("No pen found: {why}"),
        (None, None) => "Looking for a pen".to_owned(),
    };
    let colour = if status.problem.is_some() { pal().warn } else { pal().text_2 };
    ui.label(egui::RichText::new(name).font(theme::mono(11.0)).color(colour));
    if status.device.is_none() && status.problem.is_some() {
        ui.label(egui::RichText::new("A mouse works as it always did. If your tablet is plugged in, touch the pen to it; on X11 its driver has to report pressure (a Huion needs its driver or libinput's tablet support).").font(theme::medium(11.5)).color(pal().text_3));
    }
    let s = status.sample;
    let lit = status.active;
    let state = if !lit {
        "out of range"
    } else if s.eraser && s.touching {
        "eraser pressed"
    } else if s.touching {
        "pressed"
    } else {
        "hovering"
    };
    ui.horizontal(|ui| {
        // Pressure, as a bar with the hardest press so far marked on it.
        let (rect, _) = ui.allocate_exact_size(Vec2::new(176.0, 18.0), Sense::hover());
        let p = ui.painter();
        p.rect(rect, 5.0, pal().well, Stroke::new(1.0, pal().track), StrokeKind::Inside);
        let level = if lit { s.pressure.clamp(0.0, 1.0) } else { 0.0 };
        if level > 0.0 {
            p.rect_filled(Rect::from_min_size(rect.min + Vec2::splat(1.0), Vec2::new((rect.width() - 2.0) * level, rect.height() - 2.0)), 4.0, pal().accent);
        }
        if meter.peak() > 0.0 {
            let x = rect.min.x + 1.0 + (rect.width() - 2.0) * meter.peak();
            p.line_segment([Pos2::new(x, rect.min.y + 2.0), Pos2::new(x, rect.max.y - 2.0)], Stroke::new(2.0, pal().text));
        }
        ui.label(egui::RichText::new(format!("{:>3.0}%", level * 100.0)).font(theme::mono(12.0)).color(pal().text));
    });
    ui.label(egui::RichText::new(format!("{state}; the white mark is the hardest press so far ({:.0}%)", meter.peak() * 100.0)).font(theme::medium(11.5)).color(pal().text_3));
    ui.horizontal(|ui| {
        tilt_dial(ui, if lit { s.tilt } else { [0.0, 0.0] }, lit);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            let rate = match meter.rate(now) {
                Some(r) => format!("{r:.0} readings a second"),
                None => "no readings coming in".to_owned(),
            };
            ui.label(egui::RichText::new(rate).font(theme::mono(12.0)).color(pal().text));
            let lean = if lit && (s.tilt[0] != 0.0 || s.tilt[1] != 0.0) { format!("lean {:+.2} across, {:+.2} down", s.tilt[0], s.tilt[1]) } else { "no lean reported".to_owned() };
            ui.label(egui::RichText::new(lean).font(theme::mono(11.0)).color(pal().text_3));
            if ui.small_button("Clear the mark").clicked() {
                meter.clear();
            }
        });
    });
    trace(ui, meter, now);
}

/// The pen's lean as a dot on a cross: centre is upright, the edge is lying flat.
fn tilt_dial(ui: &mut egui::Ui, tilt: [f32; 2], lit: bool) {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
    r.on_hover_text("Which way the pen leans. Right and down on the dial are right and towards you on the tablet");
    let p = ui.painter();
    let c = rect.center();
    let rad = rect.width() / 2.0 - 2.0;
    p.circle(c, rad, pal().well, Stroke::new(1.0, pal().track));
    p.line_segment([Pos2::new(c.x - rad, c.y), Pos2::new(c.x + rad, c.y)], Stroke::new(1.0, pal().track));
    p.line_segment([Pos2::new(c.x, c.y - rad), Pos2::new(c.x, c.y + rad)], Stroke::new(1.0, pal().track));
    if lit {
        let v = Vec2::new(tilt[0], tilt[1]);
        let v = if v.length() > 1.0 { v.normalized() } else { v };
        p.line_segment([c, c + v * rad], Stroke::new(1.5, pal().accent));
        p.circle_filled(c + v * rad, 4.0, pal().accent);
    }
}

/// The last few seconds of pressure as a line, so a drop to nothing in the middle of a press (a
/// pen losing contact) shows as a notch, marked in the warning colour.
fn trace(ui: &mut egui::Ui, meter: &Meter, now: Instant) {
    let (rect, r) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 56.0), Sense::hover());
    r.on_hover_text("Pressure over the last four seconds. A press that drops to nothing in the middle, in red, is a pen or driver losing contact");
    let p = ui.painter_at(rect);
    p.rect(rect, 6.0, pal().well, Stroke::new(1.0, pal().track), StrokeKind::Inside);
    let inner = rect.shrink2(Vec2::new(6.0, 6.0));
    let pts = meter.points(now);
    if pts.is_empty() {
        p.text(rect.center(), Align2::CENTER_CENTER, "Touch the pen to the tablet", theme::medium(11.5), pal().text_3);
        return;
    }
    let at = |ago: f32, v: f32| Pos2::new(inner.right() - inner.width() * (ago / SPAN as f32), inner.bottom() - inner.height() * v);
    let line: Vec<Pos2> = pts.iter().map(|&(ago, v, _)| at(ago, v)).collect();
    p.add(egui::Shape::line(line, Stroke::new(1.5, pal().accent)));
    // A touching reading with no pressure that has pressed before it is a dropout.
    for w in pts.windows(2) {
        if w[1].2 && w[1].1 <= 0.0 && w[0].2 && w[0].1 > 0.05 {
            p.circle_filled(at(w[1].0, 0.0), 3.0, pal().warn);
        }
    }
}

/// Both pressure curves, side by side, with their shapes to pick from.
fn curves(ui: &mut egui::Ui, prefs: &mut PenPrefs, status: &PenStatus) {
    let live = (status.active && status.sample.touching).then_some(status.sample.pressure);
    ui.label(egui::RichText::new("Pressure").font(theme::semibold(14.0)).color(pal().text));
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(140.0);
            ui.allocate_ui_with_layout(Vec2::new(140.0, 32.0), egui::Layout::left_to_right(egui::Align::Center), |ui| ui.label(egui::RichText::new("Strength").font(theme::medium(12.0)).color(pal().text_2)));
            curve_editor(ui, 140.0, &mut prefs.strength, live);
            shape_menu(ui, "strength shape", &mut prefs.strength);
        });
        ui.vertical(|ui| {
            ui.set_width(140.0);
            ui.allocate_ui_with_layout(Vec2::new(140.0, 32.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.checkbox(&mut prefs.size_on, egui::RichText::new("Size").font(theme::medium(12.0))).on_hover_text("Press harder for a wider brush. Off, the brush stays the size you set");
            });
            ui.add_enabled_ui(prefs.size_on, |ui| {
                curve_editor(ui, 140.0, &mut prefs.size, live);
                shape_menu(ui, "size shape", &mut prefs.size);
            });
        });
    });
    ui.label(egui::RichText::new("Drag a point to bend the curve. Click the line to add one, double-click a point to take it out.").font(theme::medium(11.5)).color(pal().text_3));
}

fn shape_menu(ui: &mut egui::Ui, id: &str, curve: &mut Curve) {
    let name = Preset::of_curve(curve).map_or("Custom", Preset::name);
    egui::ComboBox::from_id_salt(id).selected_text(name).width(138.0).show_ui(ui, |ui| {
        for preset in Preset::ALL {
            if ui.selectable_label(Preset::of_curve(curve) == Some(preset), preset.name()).on_hover_text(preset.about()).clicked() {
                *curve = preset.curve();
            }
        }
    });
}

/// Tilt and the stabiliser.
fn lean_and_string(ui: &mut egui::Ui, prefs: &mut PenPrefs) {
    ui.label(egui::RichText::new("Pen").font(theme::semibold(14.0)).color(pal().text));
    ui.checkbox(&mut prefs.tilt, "Tilt steers the tip").on_hover_text("Where the pen leans turns Clay buildup's square tip and tilts the plane Flatten presses to, and the ring shows the lean (a short line along the clay). Needs a pen that reports tilt");
    ui.checkbox(&mut prefs.eraser_inverts, "The eraser end works the other way").on_hover_text("Flip the pen over and the brush digs where it built, as with Alt");
    ui.horizontal(|ui| {
        ui.label("Stabiliser");
        let mut v = prefs.stabiliser;
        let r = ui.add(egui::Slider::new(&mut v, 0.0..=1.0).show_value(false)).on_hover_text("The brush trails the pen on a string, so a shaky hand still draws a smooth line. More is steadier, and lags further behind");
        if r.changed() {
            prefs.stabiliser = v;
        }
        ui.label(egui::RichText::new(if prefs.reach().is_none() { "Off".to_owned() } else { format!("{:.0}%", prefs.stabiliser * 100.0) }).font(theme::mono(11.0)).color(pal().text_3));
    });
    if prefs.reach().is_some() {
        ui.checkbox(&mut prefs.catch_up, "Catch up at the end").on_hover_text("When the pen lifts, finish the stroke to where the pen is, rather than where the string left the brush");
    }
}

/// A curve you can drag: the pen's pressure across, what it does up. `live` puts a dot on the
/// curve at the pen's pressure now. Dragging a point bends it; a click on the line adds one
/// (up to `MAX_POINTS`); a double-click on a point takes it out.
pub fn curve_editor(ui: &mut egui::Ui, side: f32, curve: &mut Curve, live: Option<f32>) -> bool {
    curve_editor_for(ui, side, curve, live, &Axes::PRESSURE)
}

/// What a curve editor's two directions mean, and so what it says about them.
pub struct Axes {
    /// Written at the bottom right of the box.
    pub label: &'static str,
    /// The hover words, before the number of points.
    pub hint: &'static str,
    /// A faint straight line from corner to corner to compare the curve with.
    pub diagonal: bool,
}

impl Axes {
    pub const PRESSURE: Axes = Axes { label: "pressure", hint: "Pressure across, what it does up.", diagonal: true };
}

/// `curve_editor` for any pair of directions: the pen's pressure, or (for a brush's falloff) how far from the middle of the dab.
pub fn curve_editor_for(ui: &mut egui::Ui, side: f32, curve: &mut Curve, live: Option<f32>, axes: &Axes) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(side), Sense::click_and_drag());
    let inner = rect.shrink(10.0);
    let to_screen = |x: f32, y: f32| Pos2::new(inner.left() + inner.width() * x, inner.bottom() - inner.height() * y);
    let from_screen = |p: Pos2| (((p.x - inner.left()) / inner.width()).clamp(0.0, 1.0), ((inner.bottom() - p.y) / inner.height()).clamp(0.0, 1.0));
    let id = resp.id.with("held");
    let mut held: Option<usize> = ui.data(|d| d.get_temp(id));
    let mut changed = false;
    let reach = 10.0;
    let nearest = |curve: &Curve, p: Pos2| curve.points.iter().enumerate().map(|(i, c)| (i, to_screen(c[0], c[1]).distance(p))).filter(|(_, d)| *d <= reach).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, _)| i);

    if let Some(p) = resp.interact_pointer_pos() {
        if resp.drag_started() || resp.clicked() && held.is_none() {
            held = nearest(curve, p);
            if held.is_none() && resp.drag_started() {
                // Pressing on the line itself picks up a new point there.
                let (x, y) = from_screen(p);
                if (curve.apply(x) - y).abs() * inner.height() < reach {
                    held = curve.add(x, curve.apply(x));
                    changed = true;
                }
            }
        }
        if resp.double_clicked()
            && let Some(i) = nearest(curve, p)
            && curve.remove(i)
        {
            held = None;
            changed = true;
        }
        if resp.dragged()
            && let Some(i) = held
        {
            let (x, y) = from_screen(p);
            let before = curve.points[i];
            curve.move_to(i, x, y);
            changed |= curve.points[i] != before;
        }
    }
    if !resp.dragged() {
        held = None;
    }
    ui.data_mut(|d| d.insert_temp(id, held));

    let hovered = resp.hover_pos().and_then(|p| nearest(curve, p));
    let p = ui.painter_at(rect.expand(2.0));
    p.rect(rect, CornerRadius::same(8), pal().well, Stroke::new(1.0, pal().track), StrokeKind::Inside);
    for k in 1..4 {
        let f = k as f32 / 4.0;
        p.line_segment([to_screen(f, 0.0), to_screen(f, 1.0)], Stroke::new(1.0, pal().grid));
        p.line_segment([to_screen(0.0, f), to_screen(1.0, f)], Stroke::new(1.0, pal().grid));
    }
    if axes.diagonal {
        p.line_segment([to_screen(0.0, 0.0), to_screen(1.0, 1.0)], Stroke::new(1.0, pal().track));
    }
    let line: Vec<Pos2> = (0..=48).map(|i| i as f32 / 48.0).map(|x| to_screen(x, curve.apply(x))).collect();
    p.add(egui::Shape::line(line, Stroke::new(2.0, pal().accent)));
    if let Some(x) = live {
        let at = to_screen(x.clamp(0.0, 1.0), curve.apply(x));
        p.line_segment([to_screen(x.clamp(0.0, 1.0), 0.0), at], Stroke::new(1.0, pal().text_3));
        p.circle_filled(at, 4.5, pal().text);
    }
    for (i, c) in curve.points.iter().enumerate() {
        let on = held == Some(i) || hovered == Some(i);
        let at = to_screen(c[0], c[1]);
        p.circle(at, if on { 6.0 } else { 4.5 }, if on { pal().accent } else { pal().panel }, Stroke::new(2.0, pal().accent));
    }
    p.text(Pos2::new(rect.right() - 6.0, rect.bottom() - 12.0), Align2::RIGHT_BOTTOM, axes.label, theme::mono(9.0), pal().text_3);
    resp.on_hover_text(format!("{} {} of {MAX_POINTS} points", axes.hint, curve.points.len()));
    changed
}

/// The ring for a pen: where it is, drawn as an ellipse squashed across the lean when tilt steers.
pub fn ring_points(centre: Pos2, radius: f32, tilt: [f32; 2]) -> Vec<Pos2> {
    let lean = Vec2::new(tilt[0], tilt[1]);
    let l = lean.length().min(1.0);
    let (axis, squash) = if l > LEAN_MIN { (lean / lean.length(), 1.0 - 0.45 * l) } else { (Vec2::X, 1.0) };
    let perp = Vec2::new(-axis.y, axis.x);
    (0..64)
        .map(|i| {
            let a = i as f32 / 64.0 * std::f32::consts::TAU;
            centre + axis * (a.cos() * radius * squash) + perp * (a.sin() * radius)
        })
        .collect()
}

/// A colour for the stabiliser's string over the view.
pub fn string_colour() -> Color32 {
    pal().accent
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(t: f64, pressure: f32, touching: bool) -> PenSample {
        PenSample { pressure, touching, t, ..Default::default() }
    }

    #[test]
    fn the_rate_is_readings_over_time() {
        let mut m = Meter::default();
        let now = Instant::now();
        // 200 readings a second for a quarter of a second.
        let rs: Vec<PenSample> = (1..=50).map(|i| sample(10.0 + i as f64 * 0.005, 0.5, true)).collect();
        m.feed(&rs, now);
        let r = m.rate(now).unwrap();
        assert!((r - 200.0).abs() < 2.0, "{r}");
        assert_eq!(m.count(), 50);
        // Quiet for a second: no rate.
        assert!(m.rate(now + std::time::Duration::from_secs(1)).is_none());
    }

    #[test]
    fn the_peak_is_the_hardest_press_and_hovering_doesnt_count() {
        let mut m = Meter::default();
        let now = Instant::now();
        m.feed(&[sample(1.0, 0.9, false), sample(1.01, 0.4, true), sample(1.02, 0.7, true)], now);
        assert_eq!(m.peak(), 0.7);
        m.clear();
        assert_eq!(m.peak(), 0.0);
    }

    #[test]
    fn the_trace_forgets_what_is_older_than_it_shows() {
        let mut m = Meter::default();
        let now = Instant::now();
        m.feed(&[sample(1.0, 0.5, true)], now);
        m.feed(&[sample(10.0, 0.6, true)], now);
        let pts = m.points(now);
        assert_eq!(pts.len(), 1);
        assert!(pts[0].0 < 0.01);
        // Half a second later with nothing new, the same point has slid back that far.
        let later = m.points(now + std::time::Duration::from_millis(500));
        assert!((later[0].0 - 0.5).abs() < 0.01);
    }

    #[test]
    fn size_is_untouched_until_it_is_turned_on() {
        let mut p = PenPrefs::default();
        p.size = Preset::Firm.curve();
        assert_eq!(p.size_at(0.2), 1.0);
        p.size_on = true;
        assert!(p.size_at(0.2) < 0.2);
        // Never down to nothing.
        p.size = Preset::Firm.curve();
        assert!(p.size_at(0.0) >= 0.03);
    }

    #[test]
    fn settings_round_trip_and_old_files_get_the_rest_from_the_defaults() {
        let mut p = PenPrefs::default();
        p.strength = Preset::Soft.curve();
        p.stabiliser = 0.4;
        p.tilt = true;
        let back: PenPrefs = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(p, back);
        let sparse: PenPrefs = serde_json::from_str(r#"{"stabiliser": 0.25}"#).unwrap();
        assert_eq!(sparse.stabiliser, 0.25);
        assert!(sparse.catch_up && sparse.strength.is_even());
        assert_eq!(sparse.reach(), Some(20.0));
    }

    #[test]
    fn the_ring_squashes_across_the_lean() {
        let upright = ring_points(Pos2::ZERO, 10.0, [0.0, 0.0]);
        assert!(upright.iter().all(|p| (p.to_vec2().length() - 10.0).abs() < 1e-3));
        let leaning = ring_points(Pos2::ZERO, 10.0, [1.0, 0.0]);
        let across = leaning.iter().map(|p| p.x.abs()).fold(0.0, f32::max);
        let along = leaning.iter().map(|p| p.y.abs()).fold(0.0, f32::max);
        assert!(across < 6.0 && (along - 10.0).abs() < 0.1, "{across} {along}");
    }
}
