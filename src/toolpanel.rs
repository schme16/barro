//! The brush panel: every brush in a rounded panel floating at the top left of the view, in Umber's
//! rail style, grouped by what it does to the clay. The brush in hand is always lit, and the panel
//! folds down to just its name when you want the room. The top bar keeps only what you reach for
//! mid-stroke (size, strength, symmetry), so adding a brush never widens it.

use egui::{Align2, Area, Id, Order, Rect, Sense, Slider, Stroke, Vec2};

use crate::brush::Tool;
use crate::theme::{self, pal};

/// What a group of brushes does, in the order the panel lists them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    Build,
    Shape,
    Carve,
    Move,
    Cut,
    Curves,
}

impl Group {
    pub const ALL: [Group; 6] = [Group::Build, Group::Shape, Group::Carve, Group::Move, Group::Cut, Group::Curves];

    pub fn name(self) -> &'static str {
        match self {
            Group::Build => "Build",
            Group::Shape => "Shape",
            Group::Carve => "Carve",
            Group::Move => "Move and mask",
            Group::Cut => "Cut",
            Group::Curves => "Curves",
        }
    }
}

impl Tool {
    /// Where the panel lists it. A new brush has to say, so it can't turn up nowhere.
    pub fn group(self) -> Group {
        match self {
            Tool::Draw | Tool::Clay | Tool::ClayBuildup | Tool::Inflate => Group::Build,
            Tool::Smooth | Tool::Flatten | Tool::Scrape | Tool::Polish | Tool::Pinch => Group::Shape,
            Tool::DamStandard | Tool::Crease => Group::Carve,
            Tool::Grab | Tool::ElasticGrab | Tool::SnakeHook | Tool::Mask | Tool::FaceSet | Tool::History => Group::Move,
            Tool::Cut => Group::Cut,
            Tool::Tube | Tool::Lathe => Group::Curves,
        }
    }

    /// The hover words: the name and key, then what it does and what Alt does with it.
    pub fn tip(self) -> String {
        let name = match self.key_label() {
            Some(key) => format!("{} ({key})", self.name()),
            None => self.name().to_string(),
        };
        let what = match self {
            Tool::Smooth => "Evens out bumps. Hold Shift with any brush to smooth",
            Tool::Mask => "Paints the mask, and masked clay stays put. Hold Ctrl with any brush to paint the mask; Ctrl+Alt rubs it out",
            Tool::DamStandard => "Cuts a channel along the stroke with a lip either side; hold Alt for a ridge",
            Tool::Crease => "A sharp line cut along the stroke; hold Alt to raise it",
            Tool::Grab => "Drags what was under the brush when the stroke began",
            Tool::ElasticGrab => "Drags a broad area the way rubber gives: the middle follows the pointer and the clay round it follows less and less, reaching about two rings out, with no pinching and no change in volume. For changing proportions, not detail",
            Tool::SnakeHook => "Pulls what's under the brush along as you go, drawing out a tendril: horns, tentacles, hair, branches. Best with Dynamic topology on, which makes the points a long pull needs; with it off the pull stops about three rings out",
            Tool::FaceSet => "Paints the current face set onto the triangles under the brush, to hide, mask or split them off as a part; hold Alt to take them out of any set. Right click a patch to pick its set",
            Tool::Tube => "Draws a curve on the model or in the air and builds a tube along it, with a radius and a profile for each point you can change afterwards: hair, ropes, hoses, jewellery, trim. Make it clay adds the tube as an object of its own",
            Tool::Lathe => "Draws a side outline and spins it about an axis into a closed surface with even triangles: vases, columns, bowls, helmets. Make it clay adds it as an object of its own",
            Tool::Cut => "Draws a lasso, a line or a box through the model along the way you look, and trims what's inside, slices it in two or splits it off as an object of its own; the hole is capped. Alt takes the other side. Choose which in the Cut menu or below",
            Tool::Scrape => "Planes off what stands above the plane under the brush and leaves hollows alone, for rock, armour and hair; hold Alt to fill hollows instead. Lock plane (at the panel's foot) holds the plane from where the stroke began",
            Tool::Polish => "Smooths without rounding creases or corners and without shrinking the shape",
            Tool::History => "Paints the points you pinned in the History panel back into place, with the brush's falloff and strength; masked clay stays put. Pin first, sculpt on, then brush back what you want to keep from before. It can't paint once a remesh or a new level has changed the shape",
            _ => "Hold Alt to work the other way",
        };
        format!("{name}. {what}")
    }
}

/// The face set the brush paints with, shown in the panel while the Face set brush is in hand.
pub struct SetInHand {
    pub current: u16,
    /// "New set" was clicked.
    pub new: bool,
}

/// What the panel remembers between frames.
pub struct Panel {
    /// Folded down to the brush in hand.
    pub folded: bool,
    /// How far right the panel reached last frame, from the view's left edge, so the pills sit clear of it.
    pub right: f32,
    /// Whether the pointer was over it, so the brush ring and a stroke stay off it.
    pub over: bool,
    /// How far down it reached last frame, from the view's top edge less the margin, so what sits under it can find its place.
    pub bottom: f32,
}

impl Default for Panel {
    fn default() -> Self {
        Panel { folded: false, right: 0.0, over: false, bottom: 0.0 }
    }
}

const WIDTH: f32 = 164.0;
/// The height of a row when the brushes go two to a row.
const TWO_ROW: f32 = 28.0;

impl Panel {
    /// Draws the panel at the top left of `vp`. `smooth` is Smooth's strength, which the panel
    /// keeps handy because Shift uses it with every brush; `lock_plane` is Scrape's, shown beside it
    /// while Scrape is in hand.
    pub fn show(&mut self, ctx: &egui::Context, vp: Rect, tool: &mut Tool, smooth: &mut f32, lock_plane: &mut bool, set: &mut SetInHand, cut: &mut crate::cuttool::CutTool) {
        let dock = crate::layout::dock(ctx);
        let row_h = dock.row();
        // On a short window the group names go, and the panel is just the brushes; shorter still and the brushes go two to a row.
        // What the panel measures when drawn: a row and its 2 points of spacing, a group's name and the room round it (22, or 6 with no names), the header, the frame, and the foot (the Shift smooths slider; the lock plane, set and cut rows add to it).
        let extra = 28.0 + 20.0 + 80.0 + if *tool == Tool::Scrape || *tool == Tool::FaceSet { 30.0 } else { 0.0 } + if *tool == Tool::Cut { 40.0 } else { 0.0 };
        let rows = Tool::ALL.len() as f32 * (row_h + 2.0);
        let tall = extra + rows + Group::ALL.len() as f32 * 22.0;
        let labels = vp.height() - 32.0 >= tall;
        let two = !labels && vp.height() - 32.0 < extra + rows + Group::ALL.len() as f32 * 6.0;
        let w = if two { WIDTH * 2.0 + 4.0 } else { WIDTH };
        let folded = self.folded;
        let (pivot, at) = dock.tools_pos(vp);
        let resp = Area::new(Id::unique("brush panel")).order(Order::Foreground).pivot(pivot).fixed_pos(at).show(ctx, |ui| {
            theme::panel_frame().show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.set_width(w);
                // The header: its name and a fold, or, folded, the brush in hand.
                let (head, r) = ui.allocate_exact_size(Vec2::new(w, 26.0), Sense::click());
                let r = r.on_hover_text(if folded { "Show every brush" } else { "Fold the panel down to the brush in hand" }).on_hover_cursor(egui::CursorIcon::PointingHand);
                let p = ui.painter();
                if folded {
                    let chip = head.shrink2(Vec2::new(0.0, 1.0));
                    p.rect_filled(chip, 6.0, if r.hovered() { pal().accent_hover } else { pal().accent });
                    p.text(chip.left_center() + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER, tool.name(), theme::medium(13.0), pal().on_accent);
                } else {
                    if r.hovered() {
                        p.rect_filled(head, 6.0, pal().hover);
                    }
                    p.text(head.left_center() + Vec2::new(6.0, 0.0), Align2::LEFT_CENTER, "BRUSHES", theme::semibold(10.5), pal().text_2);
                }
                let tip = head.right_center() - Vec2::new(12.0, 0.0);
                let (dx, dy) = (4.5, if folded { 2.5 } else { -2.5 });
                let col = if folded { pal().on_accent } else { pal().text_2 };
                let s = Stroke::new(1.5, col);
                p.line_segment([tip + Vec2::new(-dx, -dy), tip + Vec2::new(0.0, dy)], s);
                p.line_segment([tip + Vec2::new(0.0, dy), tip + Vec2::new(dx, -dy)], s);
                if r.clicked() {
                    self.folded = !self.folded;
                }
                if folded {
                    return;
                }
                if two {
                    // Two to a row, no group names, a hair of room where a group ended.
                    ui.spacing_mut().item_spacing.x = 4.0;
                    // Rows a little shorter than a large target so ten of them fit a short view; the row's own minimum height goes with it.
                    let short = row_h.min(TWO_ROW);
                    let (kept_x, kept_y) = (ui.spacing().item_spacing.x, ui.spacing().interact_size.y);
                    ui.spacing_mut().interact_size.y = short;
                    let mut line: Vec<Tool> = Vec::new();
                    for group in Group::ALL {
                        for t in Tool::ALL.into_iter().filter(|t| t.group() == group) {
                            line.push(t);
                        }
                    }
                    for pair in line.chunks(2) {
                        ui.horizontal(|ui| {
                            for t in pair {
                                if row(ui, *t, *tool == *t, short, (w - 4.0) / 2.0) {
                                    *tool = *t;
                                }
                            }
                        });
                    }
                    ui.spacing_mut().interact_size.y = kept_y;
                    ui.spacing_mut().item_spacing.x = kept_x;
                }
                for group in Group::ALL.into_iter().filter(|_| !two) {
                    if labels {
                        ui.add_space(6.0);
                        let (at, _) = ui.allocate_exact_size(Vec2::new(w, 14.0), Sense::hover());
                        ui.painter().text(at.left_center() + Vec2::new(6.0, 0.0), Align2::LEFT_CENTER, group.name().to_uppercase(), theme::semibold(9.5), pal().text_3);
                    } else {
                        ui.add_space(4.0);
                    }
                    for t in Tool::ALL.into_iter().filter(|t| t.group() == group) {
                        if row(ui, t, *tool == t, row_h, w) {
                            *tool = t;
                        }
                    }
                }
                ui.add_space(8.0);
                let (line, _) = ui.allocate_exact_size(Vec2::new(w, 1.0), Sense::hover());
                ui.painter().rect_filled(line, 0.0, pal().panel_line);
                ui.add_space(4.0);
                if *tool == Tool::Scrape {
                    ui.horizontal(|ui| {
                        ui.add_space(6.0);
                        ui.toggle_value(lock_plane, "Lock plane").on_hover_text("Hold the plane from where the stroke began, so a drag cuts one flat facet; off, the plane follows the surface under the brush");
                    });
                    ui.add_space(4.0);
                }
                if *tool == Tool::FaceSet {
                    ui.horizontal(|ui| {
                        ui.add_space(6.0);
                        crate::app::swatch(ui, set.current, 18.0);
                        let name = if set.current == 0 { "No set yet".to_string() } else { format!("Set {}", set.current) };
                        ui.label(egui::RichText::new(name).font(theme::medium(12.0)).color(pal().text));
                        if ui.small_button("New set").on_hover_text("Paint with a number nothing uses yet. Right click a patch to paint with its set instead").clicked() {
                            set.new = true;
                        }
                    });
                    ui.add_space(4.0);
                }
                if *tool == Tool::Cut {
                    cut.rows(ui);
                    ui.horizontal(|ui| {
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new("Alt takes the other side. More in the Cut menu").font(theme::medium(11.0)).color(pal().text_3));
                    });
                } else if matches!(*tool, Tool::Tube | Tool::Lathe) {
                    ui.horizontal(|ui| {
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new("Its settings are in the panel at the right").font(theme::medium(11.0)).color(pal().text_3));
                    });
                } else if *tool != Tool::Smooth {
                    ui.horizontal(|ui| {
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new("Shift smooths").font(theme::medium(11.5)).color(pal().text_2));
                    });
                    ui.spacing_mut().slider_width = w - 12.0;
                    ui.horizontal(|ui| {
                        ui.add_space(6.0);
                        ui.add(Slider::new(smooth, 0.0..=1.0).show_value(false)).on_hover_text("How hard Smooth works, including when you hold Shift with any brush");
                    });
                } else {
                    ui.horizontal(|ui| {
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new("Hold Shift with any brush to smooth").font(theme::medium(11.5)).color(pal().text_3));
                    });
                }
            });
        });
        let rect = resp.response.rect;
        self.right = rect.right() - vp.left();
        self.bottom = rect.bottom() - vp.top() - 16.0;
        self.over = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| rect.contains(p));
    }
}

/// One brush: its name, and its key on the right. True when it was clicked (on press, so a pen tap that slides a little still lands).
fn row(ui: &mut egui::Ui, tool: Tool, on: bool, height: f32, width: f32) -> bool {
    let (rect, r) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let r = r.on_hover_text(tool.tip()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let p = ui.painter();
    if on {
        p.rect_filled(rect, 6.0, if r.hovered() { pal().accent_hover } else { pal().accent });
    } else if r.hovered() {
        p.rect_filled(rect, 6.0, pal().hover);
    }
    let (name, key) = if on { (pal().on_accent, pal().on_accent.gamma_multiply(0.7)) } else { (pal().text, pal().text_3) };
    p.text(rect.left_center() + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER, tool.name(), theme::medium(13.0), name);
    if let Some(label) = tool.key_label() {
        p.text(rect.right_center() - Vec2::new(10.0, 0.0), Align2::RIGHT_CENTER, label, theme::mono(11.0), key);
    }
    r.is_pointer_button_down_on() && ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary)) || r.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_brush_has_its_own_key() {
        let keys: Vec<_> = Tool::ALL.iter().filter_map(|t| t.key()).collect();
        for (i, k) in keys.iter().enumerate() {
            assert!(!keys[..i].contains(k), "{k:?} picks two brushes");
        }
    }

    #[test]
    fn the_number_row_is_for_the_ten_most_used_and_letters_for_the_rest() {
        use egui::Key::*;
        let numbers = [Num1, Num2, Num3, Num4, Num5, Num6, Num7, Num8, Num9, Num0];
        for t in Tool::ALL {
            let Some(k) = t.key() else { continue };
            assert!(numbers.contains(&k) || k.name().len() == 1 && k.name().chars().all(|c| c.is_ascii_uppercase()), "{} has an odd key {k:?}", t.name());
            // The keys the view and the file already use are not a brush's.
            assert!(!matches!(k, X | M | S | W | F | D | F3 | Z | Y | I | O | N | Q | H | A | V), "{} takes {k:?}", t.name());
        }
    }

    #[test]
    fn the_panel_lists_every_brush_once() {
        let listed: usize = Group::ALL.iter().map(|g| Tool::ALL.iter().filter(|t| t.group() == *g).count()).sum();
        assert_eq!(listed, Tool::ALL.len());
        for g in Group::ALL {
            assert!(Tool::ALL.iter().any(|t| t.group() == g), "{} is empty", g.name());
        }
    }

    #[test]
    fn a_tip_names_the_brush_and_its_key() {
        for t in Tool::ALL {
            let tip = t.tip();
            assert!(tip.starts_with(t.name()));
            if let Some(k) = t.key_label() {
                assert!(tip.contains(&format!("({k})")));
            }
        }
    }
}
