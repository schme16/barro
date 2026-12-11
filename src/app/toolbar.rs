//! The bar for the brush in hand, under the top bar: its name, Size and Strength, what only it takes (Scrape's Lock plane, the face
//! set Face set paints, what Cut does and draws), Shift smooths, and two drop-downs, **Falloff** and **Tips and stamps**, that hang
//! from it over the view. What's here changes with the brush; what's on the top bar doesn't.

use egui::{Align2, Pos2, Rect, RichText, Sense, Vec2};

use super::BarroApp;
use crate::brush::Tool;
use crate::layout::Flyout;
use crate::theme::{self, pal};

/// The bar's height.
pub const HEIGHT: f32 = 40.0;

/// Where a drop-down hangs and which: kept from the frame the bar was drawn for the panel to read.
pub struct Drops {
    pub falloff: Rect,
    pub tips: Rect,
}

impl Default for Drops {
    fn default() -> Drops {
        Drops { falloff: Rect::NOTHING, tips: Rect::NOTHING }
    }
}

impl Drops {
    /// The top left a drop-down hung from `button` takes: just under the bar, lined up with the button.
    pub fn under(button: Rect) -> (Align2, Pos2) {
        (Align2::LEFT_TOP, Pos2::new(button.left(), button.bottom() + 10.0))
    }
}

impl BarroApp {
    pub(super) fn tool_bar(&mut self, ui: &mut egui::Ui) {
        let compact = self.screen.dock.compact;
        if compact {
            ui.spacing_mut().slider_width = 64.0;
            ui.spacing_mut().item_spacing.x = 6.0;
        }
        let tool = self.tool;
        self.drops = Drops::default();
        // Both open means the library was just opened some other way (its key, a stamp wanted): the falloff gives way.
        if !compact && self.shapes.open && !self.tips.panel.folded {
            self.shapes.open = false;
        }
        ui.horizontal_centered(|ui| {
            ui.label(RichText::new(tool.name()).font(theme::semibold(14.0)).color(pal().text)).on_hover_text(tool.tip());
            ui.add_space(12.0);
            let size_label = ui.add(egui::Label::new("Size").sense(Sense::click()));
            self.size_switch(ui, size_label);
            ui.label("Strength");
            let own = format!("How hard {} works. Every brush keeps its own strength. Hold {} and drag up and down on the model to change it.", tool.name(), crate::keymap::hints(crate::keymap::Action::Adjust));
            ui.add(egui::Slider::new(&mut self.strengths[tool as usize], 0.0..=1.0).show_value(false)).on_hover_text(own);
            // Which way the brush works. Alt flips it for a stroke, so the other way is always a key away.
            if tool.digs() {
                divider(ui);
                let dig = self.shapes.of(tool).dig;
                let (add, sub) = match tool {
                    Tool::Inflate => ("Inflate", "Deflate"),
                    Tool::Crease | Tool::Seam | Tool::DamStandard => ("Cut in", "Raise"),
                    _ => ("Add", "Dig"),
                };
                // The line brushes cut in as they come, so their first way is the cut.
                let first_digs = matches!(tool, Tool::Crease | Tool::Seam | Tool::DamStandard);
                if ui.selectable_label(!dig, add).on_hover_text(format!("{} the way it comes: {}. Hold Alt for the other way for a stroke", tool.name(), if first_digs { "cutting in" } else if tool == Tool::Inflate { "swelling" } else { "building up" })).clicked() {
                    self.shapes.put_dig(tool, false);
                }
                if ui.selectable_label(dig, sub).on_hover_text(format!("{} the other way round: {}, for craters, dents and hollows. Hold Alt to go back for a stroke", tool.name(), if first_digs { "raising a ridge" } else if tool == Tool::Inflate { "shrinking" } else { "pressing in" })).clicked() {
                    self.shapes.put_dig(tool, true);
                }
            }
            divider(ui);
            // What only this brush takes.
            match tool {
                Tool::Scrape => {
                    ui.toggle_value(&mut self.lock_plane, "Lock plane").on_hover_text("Hold the plane from where the stroke began, so a drag cuts one flat facet; off, the plane follows the surface under the brush");
                    ui.toggle_value(&mut self.trim, "Trim").on_hover_text("Hold the plane from where the stroke began and take the clay that stands above it down onto it, never past: the middle of the tip lands on the plane and the rim blends, so one pass leaves a crisp flat facet whose edge is where the plane leaves the clay. Clay below the plane is left alone");
                    divider(ui);
                }
                Tool::Flatten => {
                    ui.toggle_value(&mut self.trim, "Trim").on_hover_text("Hold the plane from where the stroke began and take the clay that stands above it down onto it, never past: the middle of the tip lands on the plane and the rim blends, so one pass leaves a crisp flat facet whose edge is where the plane leaves the clay. Clay below the plane is left alone");
                    divider(ui);
                }
                Tool::Paint => {
                    let mut c = self.paint;
                    ui.color_edit_button_srgb(&mut c).on_hover_text("The colour the brush paints");
                    self.paint = c;
                    if ui.button("Fill").on_hover_text("Paint all of the model this colour, except where it is masked (mask a patch first, or invert the mask, to fill only that)").clicked() {
                        self.paint_fill(Some(self.paint));
                    }
                    if ui.add_enabled(!self.mesh.colour.is_empty(), egui::Button::new("Clear")).on_hover_text("Rub all the paint off, except where it is masked").clicked() {
                        self.paint_fill(None);
                    }
                    divider(ui);
                }
                Tool::FaceSet => {
                    super::swatch(ui, self.sets.current, 18.0);
                    let name = if self.sets.current == 0 { "No set yet".to_string() } else { format!("Set {}", self.sets.current) };
                    ui.label(RichText::new(name).font(theme::medium(12.0)).color(pal().text));
                    if ui.button("New set").on_hover_text("Paint with a number nothing uses yet. Right click a patch to paint with its set instead").clicked() {
                        self.sets.current = self.next_set();
                    }
                    divider(ui);
                }
                Tool::Cut => {
                    self.cut.tool.bar(ui);
                    ui.label(RichText::new("Alt takes the other side. More in the Cut menu").font(theme::medium(11.0)).color(pal().text_3));
                    return;
                }
                Tool::Lines => {
                    self.lines_bar(ui);
                    return;
                }
                Tool::Tube | Tool::Lathe | Tool::Trace | Tool::Rig => {
                    ui.label(RichText::new(if tool == Tool::Rig { "Its panel is at the right" } else { "Its settings are in the panel at the right" }).font(theme::medium(11.0)).color(pal().text_3));
                    return;
                }
                _ => {}
            }
            // Shift smooths with every brush, so how hard is always at hand.
            if tool == Tool::Smooth {
                ui.label(RichText::new("Hold Shift with any brush to smooth").font(theme::medium(11.5)).color(pal().text_3));
            } else {
                ui.label("Shift smooths");
                ui.add(egui::Slider::new(&mut self.strengths[Tool::Smooth as usize], 0.0..=1.0).show_value(false)).on_hover_text("How hard Smooth works, including when you hold Shift with any brush");
            }
            divider(ui);
            // The drop-downs. Opening one puts the other away; in compact they open the rail's flyout instead.
            let summary = super::brushshape::shape_summary(self.shapes.of(tool), tool);
            let open = if compact { self.screen.flyout == Some(Flyout::Shape) } else { self.shapes.open };
            let r = drop_button(ui, open, &format!("Falloff  {summary}")).on_hover_text("Falloff: how the brush fades from the middle to the rim, and the tip it stamps");
            self.drops.falloff = r.rect;
            if r.clicked() {
                if compact {
                    self.screen.flyout = if open { None } else { Some(Flyout::Shape) };
                } else {
                    self.shapes.open = !open;
                    self.tips.panel.folded = true;
                }
            }
            let picked = self.shapes.tip_of(tool).map(|t| t.id.clone()).or_else(|| (!tool.takes_tip()).then(|| self.shapes.tip_of(Tool::Draw).map(|t| t.id.clone())).flatten());
            let words = self.tips.panel.summary(picked.as_ref());
            let open = if compact { self.screen.flyout == Some(Flyout::Tips) } else { !self.tips.panel.folded };
            let r = drop_button(ui, open, &format!("Tips and stamps  {words}")).on_hover_text("A library of pictures for the brush to stamp, and stamps that lay a whole horn, ear or boss");
            self.drops.tips = r.rect;
            if r.clicked() {
                if compact {
                    self.screen.flyout = if open { None } else { Some(Flyout::Tips) };
                } else {
                    self.tips.panel.folded = open;
                    self.shapes.open = false;
                }
            }
        });
        // A brush with no falloff or tip on the bar (Cut, the curves, Rig) puts its drop-downs away.
        if !compact {
            if self.drops.falloff == Rect::NOTHING {
                self.shapes.open = false;
            }
            if self.drops.tips == Rect::NOTHING {
                self.tips.panel.folded = true;
            }
        }
    }

    /// A drop-down from the bar goes away at a press anywhere but on it or its button (a list open from inside it aside).
    pub(super) fn drops_close(&mut self, ctx: &egui::Context) {
        if self.screen.dock.compact || !ctx.input(|i| i.pointer.any_pressed()) || egui::Popup::is_any_open(ctx) {
            return;
        }
        let Some(p) = ctx.input(|i| i.pointer.interact_pos()) else { return };
        if self.shapes.open && !self.shapes.over && !self.drops.falloff.contains(p) {
            self.shapes.open = false;
        }
        if !self.tips.panel.folded && !self.tips.panel.over && !self.drops.tips.contains(p) && !self.tips.cutting {
            self.tips.panel.folded = true;
        }
    }
}

/// A button that opens a drop-down: its words and a chevron, lit while it's open.
fn drop_button(ui: &mut egui::Ui, open: bool, words: &str) -> egui::Response {
    let r = ui.add(egui::Button::selectable(open, format!("{words}     ")));
    let col = if open { pal().on_accent } else { pal().text_2 };
    crate::objpanel::chevron(ui.painter(), r.rect.right_center() - Vec2::new(12.0, 0.0), !open, col);
    r
}

/// A thin upright line between the bar's groups.
fn divider(ui: &mut egui::Ui) {
    ui.add_space(4.0);
    let (r, _) = ui.allocate_exact_size(Vec2::new(1.0, 20.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, pal().panel_line);
    ui.add_space(4.0);
}
