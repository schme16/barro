//! The Layers panel: the sculpt layers (`sculptlayers.rs`) in a rounded panel floating at the bottom right of the view, above the
//! Objects panel, in the same Graphite look and folding down the same way. Each row has an eye, a name (a click makes it the layer
//! the strokes land on, a double click or a right click renames it) and a strength slider that goes from 0 to 200 per cent with a
//! mark at 100; the base sits at the bottom as the row strokes land on when no layer is wanted. Nothing here changes the model: it
//! says what was asked and the window does it (`app/layerwork.rs`), so a change that has to wait can say why.

use crate::theme::ContextMenus as _;
use egui::{Align2, Area, Color32, Id, Order, Pos2, Rect, Sense, Stroke, Vec2};

use crate::objpanel::{button, chevron, eye};
use crate::sculptlayers::{MAX_LAYERS, MAX_STRENGTH, Stack};
use crate::theme::{self, pal};

const WIDTH: f32 = crate::layout::CARD_W;
const ROW: f32 = 27.0;
const ROWS_SHOWN: usize = 8;
/// A drag this close to 100 per cent lands on it.
const MAGNET: f32 = 0.04;

/// Where a slider drag is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Start,
    Move,
    End,
}

/// What the panel asks the window to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Strokes land on this layer (or, with `None`, on the base).
    Select(Option<usize>),
    Strength(usize, f32, Phase),
    Visible(usize),
    Rename(usize, String),
    Add,
    Delete(usize),
    MergeDown(usize),
    Move(usize, bool),
    /// Fold every layer into the clay.
    Bake,
}

pub struct Panel {
    /// Folded down to the layer in hand. It opens by itself when the first layer is made.
    pub folded: bool,
    /// Whether the pointer was over it, so the brush ring and a stroke stay off it.
    pub over: bool,
    /// Its height last frame, for the pinboard that sits above it.
    pub height: f32,
    renaming: Option<usize>,
    editing: String,
    fresh: bool,
}

impl Default for Panel {
    fn default() -> Panel {
        Panel { folded: false, over: false, height: 0.0, renaming: None, editing: String::new(), fresh: false }
    }
}

/// The text for a strength: "100%".
pub fn percent(s: f32) -> String {
    format!("{}%", (s * 100.0).round() as i32)
}

impl Panel {
    /// `busy` is why nothing can change now (a step under way), `lift` how far above the view's bottom edge the panel sits.
    pub fn show(&mut self, ctx: &egui::Context, vp: Rect, lift: f32, stack: Option<&Stack>, busy: Option<&'static str>) -> Vec<Action> {
        let mut out = Vec::new();
        let empty = Stack::default();
        let st = stack.unwrap_or(&empty);
        let n = st.list.len();
        let folded = self.folded;
        let (pivot, at) = crate::layout::stack_pos(ctx, vp, lift);
        let area = Area::new(Id::NULL.with("layers panel")).order(Order::Foreground).pivot(pivot).fixed_pos(at);
        let resp = area.show(ctx, |ui| {
            theme::panel_frame().show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.set_width(WIDTH);
                let (head, r) = ui.allocate_exact_size(Vec2::new(WIDTH, 26.0), Sense::click_and_drag());
                let r = r.on_hover_text(format!("{}{}", if folded { "Sculpt layers: displacement you can turn up, down or off, and each goes out in a .glb as a morph target. Open the list" } else { "Fold the panel down" }, crate::layout::move_hint(ui.ctx()))).on_hover_cursor(egui::CursorIcon::PointingHand);
                crate::layout::card_drag(ui.ctx(), crate::layout::Card::Layers, &r);
                let p = ui.painter();
                if folded {
                    let chip = head.shrink2(Vec2::new(0.0, 1.0));
                    p.rect_filled(chip, 6.0, if r.hovered() { pal().accent_hover } else { pal().accent });
                    let name = match st.active.and_then(|a| st.list.get(a)) {
                        Some(l) => format!("Layers  ({n}), on {}", l.name),
                        None if n > 0 => format!("Layers  ({n}), on the base"),
                        None => "Layers".to_string(),
                    };
                    p.with_clip_rect(chip.shrink2(Vec2::new(8.0, 0.0))).text(chip.left_center() + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER, name, theme::medium(13.0), pal().on_accent);
                } else {
                    if r.hovered() {
                        p.rect_filled(head, 6.0, pal().hover);
                    }
                    p.text(head.left_center() + Vec2::new(6.0, 0.0), Align2::LEFT_CENTER, "LAYERS", theme::semibold(10.5), pal().text_2);
                    p.text(head.left_center() + Vec2::new(58.0, 0.0), Align2::LEFT_CENTER, n.to_string(), theme::mono(10.5), pal().text_3);
                }
                chevron(p, head.right_center() - Vec2::new(12.0, 0.0), folded, if folded { pal().on_accent } else { pal().text_2 });
                if r.clicked() {
                    self.folded = !self.folded;
                }
                if folded {
                    return;
                }
                if n == 0 {
                    ui.add_space(2.0);
                    ui.label(egui::RichText::new("No layers yet. Add one and the strokes land on it, so you can turn the detail up, down, past full or off.").font(theme::medium(11.5)).color(pal().text_3));
                    ui.add_space(4.0);
                } else {
                    let height = (n.min(ROWS_SHOWN) as f32) * (ROW + 2.0);
                    egui::ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show(ui, |ui| {
                        ui.set_width(WIDTH);
                        // The top layer first, as a stack is drawn.
                        for i in (0..n).rev() {
                            self.row(ui, st, i, busy, &mut out);
                        }
                    });
                    self.base_row(ui, st, &mut out);
                    ui.add_space(4.0);
                }
                let (line, _) = ui.allocate_exact_size(Vec2::new(WIDTH, 1.0), Sense::hover());
                ui.painter().rect_filled(line, 0.0, pal().panel_line);
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.add_space(2.0);
                    let full = n >= MAX_LAYERS;
                    let why_add = if full { Some("A model holds up to 16 layers") } else { busy };
                    if ui.add_enabled(why_add.is_none(), egui::Button::new("Add").small()).on_hover_text("A new layer on top: the strokes land on it").on_disabled_hover_text(why_add.unwrap_or("")).clicked() {
                        out.push(Action::Add);
                    }
                    let a = st.active;
                    let why_merge = match (a, busy) {
                        (_, Some(b)) => Some(b),
                        (None, _) => Some("Pick the layer to merge: the base has nothing under it"),
                        (Some(0), _) => Some("The bottom layer has nothing under it to merge into"),
                        _ => None,
                    };
                    if ui.add_enabled(why_merge.is_none(), egui::Button::new("Merge down").small()).on_hover_text("Join this layer to the one under it, as they look now").on_disabled_hover_text(why_merge.unwrap_or("")).clicked() {
                        out.push(Action::MergeDown(a.unwrap_or(0)));
                    }
                    let why_del = match (a, busy) {
                        (_, Some(b)) => Some(b),
                        (None, _) => Some("Pick the layer to delete; the base stays"),
                        _ => None,
                    };
                    if ui.add_enabled(why_del.is_none(), egui::Button::new("Delete").small()).on_hover_text("Take this layer away (undo brings it back)").on_disabled_hover_text(why_del.unwrap_or("")).clicked() {
                        out.push(Action::Delete(a.unwrap_or(0)));
                    }
                    let why_bake = if n == 0 { Some("There are no layers to bake") } else { busy };
                    if ui.add_enabled(why_bake.is_none(), egui::Button::new("Bake").small()).on_hover_text("Fold every layer into the clay as it looks now, so nothing is left to turn up or down").on_disabled_hover_text(why_bake.unwrap_or("")).clicked() {
                        out.push(Action::Bake);
                    }
                });
            });
        });
        let rect = resp.response.rect;
        self.height = rect.height();
        self.over = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| rect.contains(p));
        out
    }

    fn base_row(&mut self, ui: &mut egui::Ui, st: &Stack, out: &mut Vec<Action>) {
        let on = st.active.is_none();
        let (rect, r) = ui.allocate_exact_size(Vec2::new(WIDTH, ROW), Sense::click());
        let r = r.on_hover_text("The clay under every layer. Strokes land here when you pick it, and the layers go with the surface").on_hover_cursor(egui::CursorIcon::PointingHand);
        let p = ui.painter();
        if on {
            p.rect_filled(rect, 6.0, pal().accent_soft_bg);
            p.rect_stroke(rect, 6.0, Stroke::new(1.0, pal().accent_soft_line), egui::StrokeKind::Inside);
        } else if r.hovered() {
            p.rect_filled(rect, 6.0, pal().hover);
        }
        p.text(rect.left_center() + Vec2::new(30.0, 0.0), Align2::LEFT_CENTER, "Base", if on { theme::semibold(12.5) } else { theme::medium(12.5) }, if on { pal().text } else { pal().text_2 });
        if r.clicked() {
            out.push(Action::Select(None));
        }
    }

    fn row(&mut self, ui: &mut egui::Ui, st: &Stack, i: usize, busy: Option<&'static str>, out: &mut Vec<Action>) {
        let l = &st.list[i];
        let on = st.active == Some(i);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(WIDTH, ROW), Sense::hover());
        let mut cell = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
        cell.spacing_mut().item_spacing.x = 0.0;
        if on {
            ui.painter().rect_filled(rect, 6.0, pal().accent_soft_bg);
            ui.painter().rect_stroke(rect, 6.0, Stroke::new(1.0, pal().accent_soft_line), egui::StrokeKind::Inside);
        }
        let shown = l.visible;
        if button(&mut cell, shown, true, if shown { "Turn this layer off (its detail stays, and comes back when you turn it on)" } else { "Turn this layer on" }, |p, c, col| eye(p, c, col, shown)).clicked() {
            out.push(Action::Visible(i));
        }
        let name_w = 84.0;
        if self.renaming == Some(i) {
            let edit = egui::TextEdit::singleline(&mut self.editing).desired_width(name_w - 8.0).font(theme::medium(12.5));
            let r = cell.add_sized(Vec2::new(name_w, ROW - 6.0), edit);
            if std::mem::take(&mut self.fresh) {
                r.request_focus();
            }
            let enter = cell.input(|k| k.key_pressed(egui::Key::Enter));
            let escape = cell.input(|k| k.key_pressed(egui::Key::Escape));
            if escape {
                self.renaming = None;
            } else if enter || r.lost_focus() {
                out.push(Action::Rename(i, self.editing.trim().to_string()));
                self.renaming = None;
            }
        } else {
            let (nrect, r) = cell.allocate_exact_size(Vec2::new(name_w, ROW), Sense::click());
            let r = r.on_hover_text(format!("{}\nClick to sculpt on it. Double click or right click to rename. A .glb export has it as a morph target (blend shape) of this name", l.name)).on_hover_cursor(egui::CursorIcon::PointingHand);
            if r.hovered() && !on {
                ui.painter().rect_filled(nrect, 6.0, pal().hover);
            }
            let col = if !shown { pal().text_3 } else if on { pal().text } else { pal().text_2 };
            let font = if on { theme::semibold(12.5) } else { theme::medium(12.5) };
            ui.painter().with_clip_rect(nrect).text(nrect.left_center() + Vec2::new(4.0, 0.0), Align2::LEFT_CENTER, &l.name, font, col);
            if r.double_clicked() {
                self.editing = l.name.clone();
                self.fresh = true;
                self.renaming = Some(i);
            } else if r.clicked() && !on {
                out.push(Action::Select(Some(i)));
            }
            r.context_menu_padded(|ui| {
                if ui.button("Rename").clicked() {
                    self.editing = l.name.clone();
                    self.fresh = true;
                    self.renaming = Some(i);
                    ui.close();
                }
                let why = |ok: bool, no: &'static str| if let Some(b) = busy { Some(b) } else if ok { None } else { Some(no) };
                for (label, act, w) in [
                    ("Move up", Action::Move(i, true), why(i + 1 < st.list.len(), "Already the top layer")),
                    ("Move down", Action::Move(i, false), why(i > 0, "Already the bottom layer")),
                    ("Merge down", Action::MergeDown(i), why(i > 0, "The bottom layer has nothing under it to merge into")),
                    ("Delete", Action::Delete(i), why(true, "")),
                ] {
                    if ui.add_enabled(w.is_none(), egui::Button::new(label)).on_disabled_hover_text(w.unwrap_or("")).clicked() {
                        out.push(act);
                        ui.close();
                    }
                }
            });
        }
        // The strength: a bar from 0 to 200 per cent with a mark at 100.
        let (srect, r) = cell.allocate_exact_size(Vec2::new(WIDTH - ICON_W - name_w - 40.0, ROW), Sense::click_and_drag());
        let r = r.on_hover_text("How far this layer is turned up: 0 is off, 100 is as sculpted, up to 200. Double click for 100").on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        let track = Rect::from_center_size(srect.center(), Vec2::new(srect.width() - 6.0, 6.0));
        let p = ui.painter();
        p.rect_filled(track, 3.0, pal().track);
        let fill = Rect::from_min_max(track.min, Pos2::new(track.min.x + track.width() * (l.strength / MAX_STRENGTH).clamp(0.0, 1.0), track.max.y));
        p.rect_filled(fill, 3.0, if shown { pal().accent } else { pal().icon_off });
        let mark = track.min.x + track.width() * 0.5;
        p.line_segment([Pos2::new(mark, track.min.y - 3.0), Pos2::new(mark, track.max.y + 3.0)], Stroke::new(1.0, pal().text_3));
        let knob = Pos2::new(fill.max.x, track.center().y);
        p.circle_filled(knob, if r.hovered() || r.dragged() { 6.0 } else { 5.0 }, if shown { pal().on_accent } else { pal().text_3 });
        p.circle_stroke(knob, if r.hovered() || r.dragged() { 6.0 } else { 5.0 }, Stroke::new(1.0, pal().accent));
        let value_at = |x: f32| {
            let s = ((x - track.min.x) / track.width()).clamp(0.0, 1.0) * MAX_STRENGTH;
            if (s - 1.0).abs() < MAGNET { 1.0 } else { s }
        };
        if busy.is_none() {
            if r.drag_started() {
                if let Some(x) = r.interact_pointer_pos().map(|p| p.x) {
                    out.push(Action::Strength(i, value_at(x), Phase::Start));
                }
            } else if r.dragged() {
                if let Some(x) = r.interact_pointer_pos().map(|p| p.x) {
                    out.push(Action::Strength(i, value_at(x), Phase::Move));
                }
            }
            if r.drag_stopped() {
                out.push(Action::Strength(i, l.strength, Phase::End));
            } else if r.double_clicked() {
                out.push(Action::Strength(i, 1.0, Phase::Start));
                out.push(Action::Strength(i, 1.0, Phase::End));
            } else if r.clicked() && !r.dragged() {
                if let Some(x) = r.interact_pointer_pos().map(|p| p.x) {
                    out.push(Action::Strength(i, value_at(x), Phase::Start));
                    out.push(Action::Strength(i, value_at(x), Phase::End));
                }
            }
        }
        let txt: Color32 = if shown { pal().text_2 } else { pal().text_3 };
        cell.painter().text(Pos2::new(rect.max.x - 4.0, rect.center().y), Align2::RIGHT_CENTER, percent(l.strength), theme::mono(10.5), txt);
    }
}

const ICON_W: f32 = 24.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strengths_read_as_per_cent() {
        assert_eq!(percent(1.0), "100%");
        assert_eq!(percent(0.5), "50%");
        assert_eq!(percent(2.0), "200%");
    }
}
