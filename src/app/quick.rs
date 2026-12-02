//! The quick menu and the screen settings, as the app uses them: what a pick does, what the ring is told each frame and the View menu's
//! **Screen and pen** (`radial.rs` is the ring itself, `layout.rs` the layout).

use crate::theme::Menus as _;
use std::time::{Duration, Instant};

use egui::{Color32, Context, Id, LayerId, Order, Rect, Vec2};

use super::BarroApp;
use crate::mask_ui::Ask;
use crate::radial::{self, Action};
use crate::theme::{self, pal};

/// How long the line saying what a pick did stays up.
const SAID: Duration = Duration::from_millis(1100);

impl BarroApp {
    /// Once a frame, last: the ring's input, what a pick does, the ring itself, and the settings' saving.
    pub(super) fn quick_frame(&mut self, ctx: &Context, rect: Rect, ask: bool) {
        let now = Instant::now();
        let typing = ctx.egui_wants_keyboard_input();
        let (pointer, pressed, released, escape, key, any_down) = ctx.input(|i| (i.pointer.latest_pos(), i.pointer.button_pressed(egui::PointerButton::Primary), i.pointer.button_released(egui::PointerButton::Primary), i.key_pressed(egui::Key::Escape), false, i.pointer.any_down()));
        // Where it may open: over the view, off every panel, with no stroke, turn or adjustment going.
        let free = !(self.brushes.over || self.objpanel.over || self.layers.panel.over || self.refs.panel.over || self.timeline.over || self.camui.gizmo.over || self.corner.over)
            && self.active.is_none()
            && self.nav.is_none()
            && !self.adjust.active()
            && !self.mask_tools.dragging()
            && !self.history.busy();
        let may_open = pointer.filter(|p| rect.contains(*p) && free);
        let input = radial::Input { key: (key || self.keys.held_key(ctx, crate::keymap::Action::QuickMenu)) && !typing, barrel: self.keys.held_pen(crate::keymap::Action::QuickMenu), ask, pointer, primary_pressed: pressed, primary_released: released, escape, now, may_open, view: rect };
        if let Some(action) = self.quick.update(&input) {
            let said = self.quick_apply(action);
            self.quick_said = Some((said, now));
        }
        if self.quick.active() {
            let (tool, sym) = (self.tool, self.sym.is_on());
            self.quick.paint(ctx, pointer, &|a| match a {
                Action::Brush(t) => t == tool,
                Action::Symmetry => sym,
                _ => false,
            }, self.tool.name());
            ctx.request_repaint();
        }
        if let Some((text, at)) = &self.quick_said {
            let age = now.duration_since(*at);
            if age < SAID {
                let fade = 1.0 - age.as_secs_f32() / SAID.as_secs_f32();
                let p = ctx.layer_painter(LayerId::new(Order::Foreground, Id::NULL.with("quick said")));
                let spot = rect.center_bottom() - Vec2::new(0.0, 96.0);
                let galley = p.layout_no_wrap(text.clone(), theme::medium(13.0), pal().text.gamma_multiply(fade.clamp(0.0, 1.0)));
                let box_ = Rect::from_center_size(spot, galley.size() + Vec2::new(24.0, 12.0));
                p.rect_filled(box_, 12.0, pal().panel.gamma_multiply(fade.clamp(0.0, 1.0)));
                p.galley(box_.center() - galley.size() / 2.0, galley, Color32::WHITE);
                ctx.request_repaint_after(Duration::from_millis(40));
            } else {
                self.quick_said = None;
            }
        }
        if self.quick.editor(ctx) {
            // A setting that changed is kept when the pointer lets go.
        }
        if !any_down {
            if std::mem::take(&mut self.quick.dirty) {
                self.quick.prefs.save();
            }
            if std::mem::take(&mut self.screen.dirty) {
                self.screen.prefs.save();
            }
        }
    }

    /// What a place on the ring does. The words it returns say what happened, shown a moment where the pen is working.
    fn quick_apply(&mut self, action: Action) -> String {
        let (lo, hi) = self.size_range();
        match action {
            Action::Brush(t) => {
                self.tool = t;
                format!("{} in hand", t.name())
            }
            Action::Bigger => {
                self.radius = (self.radius * 1.25).clamp(lo, hi);
                "Bigger".to_owned()
            }
            Action::Smaller => {
                self.radius = (self.radius / 1.25).clamp(lo, hi);
                "Smaller".to_owned()
            }
            Action::Stronger | Action::Softer => {
                let s = &mut self.strengths[self.tool as usize];
                *s = (*s + if action == Action::Stronger { 0.1 } else { -0.1 }).clamp(0.0, 1.0);
                format!("{} strength {}%", self.tool.name(), (*s * 100.0).round() as i32)
            }
            Action::Undo => {
                if !self.curve_undo(false) {
                    self.undo(false);
                }
                "Undo".to_owned()
            }
            Action::Redo => {
                if !self.curve_undo(true) {
                    self.undo(true);
                }
                "Redo".to_owned()
            }
            Action::MaskInvert => {
                self.mask_ask(Ask::Invert);
                "Mask inverted".to_owned()
            }
            Action::Library => {
                self.tips_toggle();
                if self.tips.panel.folded { "Tips and stamps away".to_owned() } else { "Tips and stamps".to_owned() }
            }
            Action::Symmetry => {
                if self.sym.is_on() {
                    self.sym.off();
                    "Symmetry off".to_owned()
                } else {
                    self.sym.mirror[0] = true;
                    "Mirror X on".to_owned()
                }
            }
        }
    }

    /// **View > Screen and pen**: the scale, the hand, compact, large targets, and the quick menu's settings.
    pub(super) fn screen_menu(&mut self, ui: &mut egui::Ui) {
        let menu = ui.menu("Screen and pen", |ui| {
            ui.set_min_width(260.0);
            self.screen.menu(ui);
            ui.separator();
            ui.label(egui::RichText::new("Quick menu").font(theme::medium(11.5)).color(pal().text_3));
            if ui.button("Its key and pen button...").on_hover_text("Hold a pen button, or the backtick key, to open it. Change which in Keys and navigation").clicked() {
                self.keysui.open = true;
                ui.close();
            }
            if ui.button("Choose what is on it").on_hover_text("Twelve places round the pen: brushes, size, strength, undo, mask, symmetry").clicked() {
                self.quick.editing = true;
                ui.close();
            }
            if ui.button("Open it now").on_hover_text("For a pen with no button: open it here, then tap one").clicked() {
                self.quick_ask = true;
                ui.close();
            }
        });
        menu.response.on_hover_text("How big everything is, which side the panels dock on for your pen hand, compact panels and large targets, and the quick menu on the pen's button");
    }
}
