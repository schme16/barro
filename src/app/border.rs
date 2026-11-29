//! The window's side of polishing or creasing along a face set's border (`setborder.rs`): the panel the **Polish border...** and
//! **Crease border...** entries of the Face sets menu open, and the live preview under it.
//!
//! The preview is the clay itself: the border's moves are laid on the model as the sliders ask, and taken off again (each point goes
//! back to where it was) before the next are laid, so a slider moves the line a few thousand points at a time and nothing waits.
//! While the panel is open the brushes and the other operations hold still (the sets' `busy`), so what is on the clay is only the
//! preview. **Apply** keeps it as one undo step, **Cancel** puts every point back. Where a symmetry is on, the mirror image of the
//! border is worked the same way.

use egui::{Align2, Context, RichText};
use glam::Vec3;

use super::BarroApp;
use crate::brush::Step;
use crate::setborder::{self, Border, Mode, Params};
use crate::theme::{self, pal};

pub struct Tool {
    pub open: bool,
    pub mode: Mode,
    /// 0 to 1.
    pub strength: f32,
    /// Across, as a share of the model's radius (so it means the same on any model).
    pub width: f32,
    pub raise: bool,
    set: u16,
    border: Option<Border>,
    /// What's on the clay now: the points that moved and where each was, and the settings that put them there.
    laid: Vec<(u32, Vec3)>,
    laid_with: Option<(Params, String)>,
    radius: f32,
    /// How many points the preview moved, and how long it took to lay (ms).
    pub moved: usize,
    pub ms: f32,
    ids: Option<egui::Id>,
}

impl Default for Tool {
    fn default() -> Tool {
        Tool { open: false, mode: Mode::Polish, strength: 0.8, width: 0.02, raise: false, set: 0, border: None, laid: Vec::new(), laid_with: None, radius: 1.0, moved: 0, ms: 0.0, ids: None }
    }
}

impl Tool {
    /// Forgets everything (a new or opened model: the clay the preview was on is gone).
    pub fn reset(&mut self) {
        self.open = false;
        self.border = None;
        self.laid.clear();
        self.laid_with = None;
    }

    fn params(&self) -> Params {
        Params { mode: self.mode, strength: self.strength, width: self.width * self.radius, raise: self.raise }
    }
}

impl BarroApp {
    /// Opens the panel for the current set's border, in `mode` (the sliders keep what they were).
    pub(super) fn border_open(&mut self, mode: Mode) {
        let set = self.sets.current;
        let border = Border::of(&self.mesh, set);
        let b = &mut self.sets.border;
        b.mode = mode;
        b.set = set;
        b.radius = self.mesh.bounds().radius().max(1e-6);
        b.border = Some(border);
        b.laid.clear();
        b.laid_with = None;
        b.open = true;
        if mode == Mode::Crease && b.width < 0.01 {
            b.width = 0.03;
        }
        self.border_lay();
    }

    /// What the symmetry is, in a word, or nothing when it's off (the preview is laid again when it changes).
    fn sym_key(&self) -> String {
        if self.sym.is_on() { self.sym.label() } else { String::new() }
    }

    /// Puts every point the preview moved back where it was.
    fn border_lift(&mut self) {
        for (v, was) in std::mem::take(&mut self.sets.border.laid) {
            self.mesh.pos[v as usize] = was;
            self.dirty.note(v);
        }
        self.sets.border.laid_with = None;
    }

    /// Takes the old preview off the clay and lays the one the sliders ask for.
    fn border_lay(&mut self) {
        let started = std::time::Instant::now();
        self.border_lift();
        let b = &self.sets.border;
        let Some(border) = b.border.as_ref() else { return };
        let params = b.params();
        let mut moves = setborder::moves(&self.mesh, border, &params);
        let mirror = self.sym_key();
        if !mirror.is_empty() {
            let extra = setborder::mirrored(&self.mesh, &moves, &self.sym.copies_in(self.object));
            moves.extend(extra);
        }
        let mut laid = Vec::with_capacity(moves.len());
        for &(v, d) in &moves {
            laid.push((v, self.mesh.pos[v as usize]));
            self.mesh.pos[v as usize] += d;
            self.dirty.note(v);
        }
        let b = &mut self.sets.border;
        b.moved = laid.len();
        b.laid = laid;
        b.laid_with = Some((params, mirror));
        b.ms = started.elapsed().as_secs_f32() * 1000.0;
    }

    /// Keeps what's laid on the clay as one undo step and puts the panel away.
    fn border_keep(&mut self) {
        let b = &mut self.sets.border;
        let (name, laid) = (if b.mode == Mode::Polish { "Polish set border" } else { "Crease set border" }, std::mem::take(&mut b.laid));
        b.open = false;
        b.border = None;
        b.laid_with = None;
        if laid.is_empty() {
            return;
        }
        let step = Step { verts: laid.iter().map(|m| m.0).collect(), pos: laid.iter().map(|m| m.1).collect(), ..Step::default() };
        self.history.push(step, &self.mesh);
        self.history.label(name);
        self.files.changed();
    }

    /// Puts the clay back as it was and the panel away.
    pub(super) fn border_cancel(&mut self) {
        if self.sets.border.open {
            self.border_lift();
            self.sets.border.open = false;
            self.sets.border.border = None;
        }
    }

    /// Once a frame: lays the preview again when a slider moved, and draws the panel.
    pub(super) fn border_frame(&mut self, ctx: &Context) {
        if !self.sets.border.open {
            return;
        }
        let b = &self.sets.border;
        let wanted = (b.params(), self.sym_key());
        if b.laid_with.as_ref() != Some(&wanted) {
            self.border_lay();
        }
        self.border_ui(ctx);
    }

    fn border_ui(&mut self, ctx: &Context) {
        let p = pal();
        let id = *self.sets.border.ids.get_or_insert_with(|| egui::Id::unique("set border panel"));
        let (mut keep, mut cancel) = (false, false);
        let mut open = true;
        let title = if self.sets.border.mode == Mode::Polish { "Polish the set's border" } else { "Crease the set's border" };
        let mirrored = self.sym.is_on();
        egui::Window::new(title).id(id).open(&mut open).collapsible(false).resizable(false).anchor(Align2::RIGHT_TOP, [-16.0, 190.0]).show(ctx, |ui| {
            ui.set_width(300.0);
            let b = &mut self.sets.border;
            let empty = b.border.as_ref().is_none_or(|x| x.is_empty());
            let text = if b.mode == Mode::Polish { "Eases the zigzag of the border into a smooth line along the surface, each side keeping its shape." } else { "Cuts the border into the clay as a groove, as the Crease brush would along it." };
            ui.label(RichText::new(text).size(11.5).color(p.text_3));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut b.mode, Mode::Polish, "Polish").on_hover_text("Ease the line of the border");
                ui.selectable_value(&mut b.mode, Mode::Crease, "Crease").on_hover_text("Cut a groove along the border");
            });
            ui.add_space(4.0);
            egui::Grid::new("set border grid").num_columns(3).spacing([8.0, 6.0]).show(ui, |ui| {
                ui.label(RichText::new("Strength").color(p.text_2));
                ui.add(egui::Slider::new(&mut b.strength, 0.0..=1.0).show_value(false)).on_hover_text(if b.mode == Mode::Polish { "How far the line is eased: low goes a little way, full gives a smooth curve" } else { "How deep the groove is, up to half its width" });
                ui.label(RichText::new(format!("{:.0}%", b.strength * 100.0)).font(theme::mono(12.0)).color(p.text));
                ui.end_row();
                ui.label(RichText::new("Width").color(p.text_2));
                ui.add(egui::Slider::new(&mut b.width, 0.002..=0.2).logarithmic(true).show_value(false)).on_hover_text(if b.mode == Mode::Polish { "How far from the border the clay is taken along with it, fading out, in the model's own units" } else { "How wide the groove is across, in the model's own units" });
                ui.label(RichText::new(format!("{:.3}", b.width * b.radius)).font(theme::mono(12.0)).color(p.text));
                ui.end_row();
            });
            if b.mode == Mode::Crease {
                ui.checkbox(&mut b.raise, "Raise a ridge instead").on_hover_text("Stand the line up out of the clay instead of cutting it in");
            }
            ui.add_space(6.0);
            let line = if empty {
                "This set has no border: it meets nothing else".to_string()
            } else {
                format!("{} points along the border, {} moved{}", b.border.as_ref().map_or(0, |x| x.verts.len()), b.moved, if mirrored { " (mirrored too)" } else { "" })
            };
            ui.label(RichText::new(line).color(p.text_2));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                keep = ui.add_enabled(b.moved > 0, egui::Button::new("Apply")).on_hover_text("Keep it, as one undo step").clicked();
                cancel = ui.button("Cancel").on_hover_text("Put every point back and go back to sculpting").clicked();
            });
        });
        if keep {
            self.border_keep();
        } else if cancel || !open {
            self.border_cancel();
        }
    }
}
