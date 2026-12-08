//! The brush panel: every brush in a rounded panel floating at the top left of the view, in Umber's
//! rail style, grouped by what it does to the clay. The brush in hand is always lit, and the panel
//! folds down to just its name when you want the room. The top bar keeps only what you reach for
//! mid-stroke (size, strength, symmetry), so adding a brush never widens it.

use egui::{Align2, Area, Id, Order, Rect, Sense, Stroke, Vec2};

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
    Rig,
}

impl Group {
    pub const ALL: [Group; 7] = [Group::Build, Group::Shape, Group::Carve, Group::Move, Group::Cut, Group::Curves, Group::Rig];

    pub fn name(self) -> &'static str {
        match self {
            Group::Build => "Build",
            Group::Shape => "Shape",
            Group::Carve => "Carve",
            Group::Move => "Move, mask and paint",
            Group::Cut => "Cut",
            Group::Curves => "Curves",
            Group::Rig => "Rig",
        }
    }
}

impl Tool {
    /// Where the panel lists it. A new brush has to say, so it can't turn up nowhere.
    pub fn group(self) -> Group {
        match self {
            Tool::Draw | Tool::Clay | Tool::ClayBuildup | Tool::Inflate => Group::Build,
            Tool::Smooth | Tool::Flatten | Tool::Scrape | Tool::Polish | Tool::Pinch => Group::Shape,
            Tool::DamStandard | Tool::Crease | Tool::Seam | Tool::Stamp => Group::Carve,
            Tool::Grab | Tool::ElasticGrab | Tool::SnakeHook | Tool::Mask | Tool::Paint | Tool::FaceSet | Tool::History => Group::Move,
            Tool::Cut => Group::Cut,
            Tool::Tube | Tool::Lathe | Tool::Trace | Tool::Lines => Group::Curves,
            Tool::Rig => Group::Rig,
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
            Tool::Paint => "Paints colour on the clay for blocking out a model's colours: pick the colour in the bar at the top, and Fill puts it on all of the clay the mask leaves free. Hold Alt to rub it off. Masked clay isn't painted. The colour goes out in a .glb for Umber to bake",
            Tool::DamStandard => "Cuts a channel along the stroke with a lip either side; hold Alt for a ridge",
            Tool::Crease => "A sharp line cut along the stroke; hold Alt to raise it",
            Tool::Seam => "A seam along the stroke: a narrow groove with a puffed lip either side, for plush and felt; hold Alt for a piped ridge. Pick a stitch tip on Draw to sew along it",
            Tool::Stamp => "Lays a whole stamp, a horn, an ear or a boss, sideways as well as up: press for one at the ring's size, or drag out from its middle to size and turn it. Pick one in the Tips and stamps panel; hold Alt to press it in",
            Tool::Grab => "Drags what was under the brush when the stroke began",
            Tool::ElasticGrab => "Drags a broad area the way rubber gives: the middle follows the pointer and the clay round it follows less and less, reaching about two rings out, with no pinching and no change in volume. For changing proportions, not detail",
            Tool::SnakeHook => "Pulls what's under the brush along as you go, drawing out a tendril: horns, tentacles, hair, branches. Best with Dynamic topology on, which makes the points a long pull needs; with it off the pull stops about three rings out",
            Tool::FaceSet => "Paints the current face set onto the triangles under the brush, to hide, mask or split them off as a part; hold Alt to take them out of any set. Right click a patch to pick its set",
            Tool::Tube => "Draws a curve on the model or in the air and builds a tube along it, with a radius and a profile for each point you can change afterwards: hair, ropes, hoses, jewellery, trim. Make it clay adds the tube as an object of its own",
            Tool::Trace => "Draws an outline round something, a picture laid on a view most often, and makes it a slab of clay with a rounded edge, as thick as you like: a silhouette to sculpt from, for shapes a lathe can't spin. Make it clay adds it as an object of its own",
            Tool::Lathe => "Draws a side outline and spins it about an axis into a closed surface with even triangles: vases, columns, bowls, helmets. Make it clay adds it as an object of its own",
            Tool::Lines => "Draws lines on the model that follow its edges: a guide, which Quad retopology runs a loop of quads along (round a mouth or an eye), or a seam, which the bake export cuts the UVs along. Drag to draw, or click points and press Enter; Alt+click a line takes it away",
            Tool::Rig => "Poses the model like a puppet. Press Rig it in the panel at the right and it works out what this is (a person, an animal, a bird...), puts a skeleton in and skins it. Then drag a hand, a foot or the head and the arm, leg or neck follows; drag the hips to move the whole body with the feet planted. Nothing sculpts while it is in hand",
            Tool::Cut => "Draws a lasso, a line or a box through the model along the way you look, and trims what's inside, slices it in two or splits it off as an object of its own; the hole is capped. Alt takes the other side. Choose which in the Cut menu or below",
            Tool::Scrape => "Planes off what stands above the plane under the brush and leaves hollows alone, for rock, armour and hair; hold Alt to fill hollows instead. Lock plane (at the panel's foot) holds the plane from where the stroke began, and Trim takes what stands above that plane down onto it and no further, for a crisp flat facet",
            Tool::Polish => "Smooths without rounding creases or corners and without shrinking the shape",
            Tool::History => "Paints the points you pinned in the History panel back into place, with the brush's falloff and strength; masked clay stays put. Pin first, sculpt on, then brush back what you want to keep from before. It can't paint once a remesh or a new level has changed the shape",
            _ => "Hold Alt to work the other way",
        };
        format!("{name}. {what}")
    }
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
    /// Draws the panel at the top left of `vp`. What the brush in hand takes (Shift smooths, Lock plane, the cut's kind) is in the
    /// bar along the top (`app/toolbar.rs`).
    pub fn show(&mut self, ctx: &egui::Context, vp: Rect, tool: &mut Tool) {
        let dock = crate::layout::dock(ctx);
        let row_h = dock.row();
        // On a short window the group names go, and the panel is just the brushes; shorter still and the brushes go two to a row.
        // What the panel measures when drawn: a row and its 2 points of spacing, a group's name and the room round it (22, or 6 with no names), the header, the frame, and a little room at the foot.
        let extra = 28.0 + 20.0 + 16.0;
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
                        for t in Tool::ALL.into_iter().filter(|t| t.group() == group && t.in_window()) {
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
                    for t in Tool::ALL.into_iter().filter(|t| t.group() == group && t.in_window()) {
                        if row(ui, t, *tool == t, row_h, w) {
                            *tool = t;
                        }
                    }
                }
                ui.add_space(4.0);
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
    fn the_panel_lists_every_brush_once() {
        let listed: usize = Group::ALL.iter().map(|g| Tool::ALL.iter().filter(|t| t.group() == *g).count()).sum();
        assert_eq!(listed, Tool::ALL.len());
        assert!(!Tool::Paint.in_window(), "Paint is for scripts and agents only for now");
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
