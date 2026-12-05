//! The History panel: the steps undo keeps, as a timeline you can scrub, and the pin the History brush paints back from.
//!
//! It is the last card down the Layers side panel (in compact, a flyout at the foot of the view), folds down to one line, and lists the steps with a short name each. Dragging the
//! scrubber (or clicking a step) walks the model to that place, undoing or redoing a few steps a frame as they're
//! unpacked on the history worker, so the window shows whatever is ready and never waits (`History::goto`); a big step is
//! taken a slice of its points a frame. A topology step on the way (a remesh, a level) is rebuilt on the worker and streamed
//! to the card like a new level. Pins (up to four) are kept from here, and the History brush paints from the chosen one.

use std::time::{Duration, Instant};

use egui::{Align2, Area, Id, Order, Rect, Sense, Stroke, Vec2};

use super::BarroApp;
use crate::brush::Tool;
use crate::history::{PIN_MAX, size_text};
use crate::theme::{self, pal};

/// Its width as a flyout at the foot of the view, in compact; down the side panel it's a card's.
const WIDTH: f32 = 380.0;
const ROW: f32 = 22.0;
/// Rows shown at once before the list scrolls.
const ROWS: f32 = 5.0;
/// How long a line of words stays up.
const NOTE_FOR: Duration = Duration::from_secs(7);

/// What the panel remembers between frames.
pub struct Timeline {
    pub folded: bool,
    /// Whether the pointer was over it, so a stroke and the brush ring stay off it.
    pub over: bool,
    /// Its height last frame, for the cards under it down the side panel.
    pub height: f32,
    /// The scrubber is being dragged.
    dragging: bool,
    /// The place the list was last scrolled to follow, so it only follows when the place changes.
    followed: usize,
    note: Option<(String, Instant)>,
}

impl Default for Timeline {
    fn default() -> Self {
        Timeline { folded: true, over: false, height: 0.0, dragging: false, followed: usize::MAX, note: None }
    }
}

impl Timeline {
    /// A line of words over the view for a few seconds (why a pin or a brush stroke was refused).
    pub fn say(&mut self, words: impl Into<String>) {
        self.note = Some((words.into(), Instant::now()));
    }
}

/// The place along a scrubber `rect` wide that `x` falls on, among `len` steps (0 is before the first).
pub fn place_at(x: f32, rect: Rect, len: usize) -> usize {
    if len == 0 || rect.width() <= 0.0 {
        return 0;
    }
    (((x - rect.left()) / rect.width()).clamp(0.0, 1.0) * len as f32).round() as usize
}

/// Where along a scrubber a place sits (the inverse of [`place_at`]).
fn x_of(place: usize, rect: Rect, len: usize) -> f32 {
    if len == 0 { rect.left() } else { rect.left() + rect.width() * place as f32 / len as f32 }
}

impl BarroApp {
    /// What stops the model being walked about or pinned: a stroke or a worker has it.
    fn timeline_free(&self) -> bool {
        self.active.is_none() && !self.swapping() && !self.mask_tools.busy() && !self.sets.busy()
    }

    /// Once a frame: the card at the foot of the side panel's stack (or the flyout at the foot of the view), and the words over the
    /// view when there are some.
    pub(super) fn timeline_ui(&mut self, ctx: &egui::Context, vp: Rect) {
        let free = self.timeline_free();
        let busy = self.history.busy();
        let (len, at) = (self.history.len(), self.history.position());
        let goal = self.history.walking();
        let pins = self.history.pins();
        let folded = self.timeline.folded;
        let mut walk_to = None;
        let mut pin = false;
        let mut unpin = None;
        let mut choose = None;
        let mut fold = false;
        let mut dragging = self.timeline.dragging;
        let followed = self.timeline.followed;
        let brush_says = (self.tool == Tool::History).then(|| match pins.is_empty() {
            true => crate::history::PinWhy::NoPin,
            false => self.history.pin_points(true, &self.mesh).err().unwrap_or(crate::history::PinWhy::Unwanted),
        });
        // Down the side panel, under the pictures; in compact, over the foot of the view, opening upward.
        let side = crate::layout::side(ctx).is_some();
        let width = if side { crate::layout::CARD_W } else { WIDTH };
        let area = Area::new(Id::NULL.with("history panel")).order(Order::Foreground);
        let area = if side {
            let lift = self.screen.lifts[crate::layout::Card::History as usize];
            let (pivot, at) = crate::layout::stack_pos(ctx, vp, lift);
            area.pivot(pivot).fixed_pos(at)
        } else {
            area.anchor(Align2::CENTER_BOTTOM, [crate::layout::dock(ctx).strip_dx_in(ctx), -34.0])
        };
        let resp = area.show(ctx, |ui| {
            theme::panel_frame().show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.set_width(width);
                // The header: its name and how far along, and a fold.
                let (head, r) = ui.allocate_exact_size(Vec2::new(width, 26.0), Sense::click_and_drag());
                let r = r.on_hover_text(format!("{}{}", if folded { "Show the history: scrub back through your steps" } else { "Fold the history away" }, crate::layout::move_hint(ui.ctx()))).on_hover_cursor(egui::CursorIcon::PointingHand);
                crate::layout::card_drag(ui.ctx(), crate::layout::Card::History, &r);
                let p = ui.painter();
                if r.hovered() {
                    p.rect_filled(head, 6.0, pal().hover);
                }
                p.text(head.left_center() + Vec2::new(6.0, 0.0), Align2::LEFT_CENTER, "HISTORY", theme::semibold(10.5), pal().text_2);
                let words = if len == 0 { "no steps yet".to_string() } else if at == len { format!("{len} steps") } else { format!("step {at} of {len}") };
                p.text(head.right_center() - Vec2::new(30.0, 0.0), Align2::RIGHT_CENTER, words, theme::mono(11.0), if at < len { pal().accent } else { pal().text_3 });
                let tip = head.right_center() - Vec2::new(12.0, 0.0);
                let (dx, dy) = (4.5, if folded != side { 2.5 } else { -2.5 });
                let s = Stroke::new(1.5, pal().text_2);
                // At the foot of the view: open, the chevron points down (fold it), folded, up. Down the side panel, the other way.
                p.line_segment([tip + Vec2::new(-dx, dy), tip + Vec2::new(0.0, -dy)], s);
                p.line_segment([tip + Vec2::new(0.0, -dy), tip + Vec2::new(dx, dy)], s);
                if r.clicked() {
                    fold = true;
                }
                if folded {
                    return;
                }
                ui.add_space(4.0);
                // The scrubber: a tick for each step (when they are not too many), the pin, and a thumb at the place the
                // model is at (a ring where it is being taken, while it walks there).
                let (track, r) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::click_and_drag());
                let r = r.on_hover_text("Drag to undo and redo step by step. The model follows as fast as it can unpack the steps");
                let line = Rect::from_center_size(track.center(), Vec2::new(width - 20.0, 4.0));
                let (rail, p) = (line, ui.painter());
                p.rect_filled(rail, 2.0, pal().track);
                if len > 0 {
                    p.rect_filled(Rect::from_min_max(rail.left_top(), egui::pos2(x_of(at, rail, len), rail.bottom())), 2.0, pal().accent.gamma_multiply(0.55));
                }
                if len > 0 && len <= 120 {
                    for i in 0..=len {
                        let x = x_of(i, rail, len);
                        p.line_segment([egui::pos2(x, rail.center().y + 5.0), egui::pos2(x, rail.center().y + 8.0)], Stroke::new(1.0, pal().text_3.gamma_multiply(0.6)));
                    }
                }
                // A diamond over each pin: solid for the one the History brush paints from, an outline for the others.
                for pin in &pins {
                    let c = egui::pos2(x_of(pin.place.min(len), rail, len), rail.center().y - 9.0);
                    let d = 4.0;
                    let (fill, line) = if pin.selected { (pal().accent, Stroke::new(1.0, pal().panel)) } else { (pal().panel, Stroke::new(1.5, pal().accent)) };
                    p.add(egui::Shape::convex_polygon(vec![c + Vec2::new(0.0, d), c + Vec2::new(d, 0.0), c + Vec2::new(0.0, -d), c + Vec2::new(-d, 0.0)], fill, line));
                }
                let thumb = egui::pos2(x_of(at, rail, len), rail.center().y);
                p.circle_filled(thumb, 6.5, pal().accent);
                p.circle_stroke(thumb, 6.5, Stroke::new(1.5, pal().panel));
                if let Some(g) = goal.filter(|&g| g != at) {
                    p.circle_stroke(egui::pos2(x_of(g, rail, len), rail.center().y), 8.5, Stroke::new(1.5, pal().text));
                }
                if free && len > 0 && let Some(pt) = r.interact_pointer_pos().filter(|_| r.dragged() || r.clicked() || r.is_pointer_button_down_on()) {
                    walk_to = Some(place_at(pt.x, rail, len));
                }
                dragging = r.dragged() || r.is_pointer_button_down_on();
                // The step it is at, in words.
                ui.add_space(2.0);
                let here = if len == 0 { "Nothing to go back to yet".to_string() } else if at == 0 { "At the start, before every step".to_string() } else { format!("After step {at}: {}", self.history.name_at(at - 1)) };
                ui.horizontal(|ui| {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(here).font(theme::medium(12.0)).color(pal().text));
                });
                ui.add_space(4.0);
                // The steps, newest at the foot; the place the model is at is lit, and what was undone is dim.
                let rows = len + 1;
                let mut area = egui::ScrollArea::vertical().min_scrolled_height(ROW * ROWS).max_height(ROW * ROWS).auto_shrink([false, false]).id_salt("history rows");
                if followed != at {
                    // Keep the place in view: the list scrolls so it sits near the middle.
                    area = area.vertical_scroll_offset(((at as f32 - ROWS / 2.0 + 0.5) * ROW).max(0.0));
                }
                area.show_rows(ui, ROW, rows, |ui, range| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for place in range {
                        let (rect, r) = ui.allocate_exact_size(Vec2::new(width - 12.0, ROW), Sense::click());
                        let on = place == at;
                        let p = ui.painter();
                        if on {
                            p.rect_filled(rect, 6.0, if r.hovered() { pal().accent_hover } else { pal().accent });
                        } else if r.hovered() {
                            p.rect_filled(rect, 6.0, pal().hover);
                        }
                        let undone = place > at;
                        let ink = if on { pal().on_accent } else if undone { pal().text_3 } else { pal().text };
                        let num = if on { pal().on_accent.gamma_multiply(0.7) } else { pal().text_3 };
                        let name = if place == 0 { "Start" } else { self.history.name_at(place - 1) };
                        p.text(rect.left_center() + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER, if place == 0 { String::new() } else { place.to_string() }, theme::mono(11.0), num);
                        p.text(rect.left_center() + Vec2::new(46.0, 0.0), Align2::LEFT_CENTER, name, theme::medium(12.5), ink);
                        let here: Vec<String> = pins.iter().filter(|pin| pin.place == place).map(|pin| format!("pin {}", pin.number)).collect();
                        if !here.is_empty() {
                            p.text(rect.right_center() - Vec2::new(10.0, 0.0), Align2::RIGHT_CENTER, here.join(", "), theme::mono(10.5), if on { pal().on_accent } else { pal().accent });
                        }
                        if free && r.clicked() {
                            walk_to = Some(place);
                        }
                    }
                });
                ui.add_space(6.0);
                let (rule, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
                ui.painter().rect_filled(rule, 0.0, pal().panel_line);
                ui.add_space(4.0);
                // The pins: one button to take another, and a row for each kept.
                ui.horizontal(|ui| {
                    ui.add_space(6.0);
                    let b = ui.add_enabled(free && !busy, egui::Button::new("Pin this point")).on_hover_text(format!("Keep the model's points as they are now, to paint back later with the History brush (T). Up to {} are kept (the oldest goes for a new one), each packed and counted in undo's memory, and none saved with the project", PIN_MAX));
                    pin = b.clicked();
                    let words = if pins.is_empty() { "nothing pinned".to_string() } else { format!("{} of {} pins, {}", pins.len(), PIN_MAX, size_text(pins.iter().map(|p| p.bytes).sum())) };
                    ui.label(egui::RichText::new(words).font(theme::mono(11.0)).color(pal().text_3));
                });
                for pin in &pins {
                    ui.horizontal(|ui| {
                        ui.add_space(6.0);
                        let ink = if pin.fits { pal().text } else { pal().text_3 };
                        ui.label(egui::RichText::new(format!("pin {}", pin.number)).font(theme::mono(11.0)).color(if pin.selected { pal().accent } else { ink }));
                        // Short enough for a card's width: the step and its size, or that the model has changed shape since.
                        let (what, why) = if pin.fits { (format!("step {}, {}", pin.place, size_text(pin.bytes)), "Pinned after this step, and the memory it takes") } else { (format!("step {}, old shape", pin.place), "The mesh is not the one this pin was taken from (a remesh or a level since), so the History brush can't paint from it here") };
                        ui.label(egui::RichText::new(what).font(theme::mono(11.0)).color(pal().text_3)).on_hover_text(why);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add_enabled(free, egui::Button::new("Unpin").small()).on_hover_text("Let go of this pin and its memory").clicked() {
                                unpin = Some(pin.id);
                            }
                            if pin.selected {
                                ui.label(egui::RichText::new("in use").font(theme::mono(10.5)).color(pal().accent)).on_hover_text("The History brush paints from this pin");
                            } else if ui.add_enabled(pin.fits, egui::Button::new("Use").small()).on_hover_text("The History brush paints from this pin").clicked() {
                                choose = Some(pin.id);
                            }
                        });
                    });
                }
                if let Some(why) = brush_says.filter(|w| !w.words().is_empty()) {
                    ui.horizontal(|ui| {
                        ui.add_space(6.0);
                        ui.add(egui::Label::new(egui::RichText::new(why.words()).font(theme::medium(11.5)).color(pal().warn)).wrap());
                    });
                }
            });
        });
        let rect = resp.response.rect;
        self.timeline.height = if side { rect.height() } else { 0.0 };
        self.timeline.over = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| rect.contains(p));
        self.brushes.over |= self.timeline.over;
        self.timeline.dragging = dragging;
        // The list follows the place only while it's open, so it is already there when it opens.
        if !folded {
            self.timeline.followed = at;
        }
        if fold {
            self.timeline.folded = !self.timeline.folded;
        }
        if let Some(place) = walk_to
            && place != goal.unwrap_or(at)
        {
            self.history.goto(place);
            ctx.request_repaint();
        }
        if let Some(id) = unpin {
            self.history.unpin(id);
        }
        if let Some(id) = choose {
            self.history.select_pin(id);
        }
        if pin {
            match self.pin_now() {
                Ok(let_go) => {
                    let n = self.history.pin_info().map_or(0, |p| p.number);
                    let gone = if let_go > 0 { format!(" The oldest of the {PIN_MAX} went to make room.") } else { String::new() };
                    self.timeline.say(format!("Pinned this point as pin {n}. Press T for the History brush to paint it back.{gone}"));
                }
                Err(why) => self.timeline.say(why),
            }
        }
        self.timeline_note(ctx);
    }

    /// The words over the view, for a few seconds.
    fn timeline_note(&mut self, ctx: &egui::Context) {
        let Some((words, at)) = &self.timeline.note else { return };
        let left = NOTE_FOR.saturating_sub(at.elapsed());
        if left.is_zero() {
            self.timeline.note = None;
            return;
        }
        let words = words.clone();
        let p = pal();
        Area::new(Id::NULL.with("history note")).order(Order::Foreground).anchor(Align2::CENTER_TOP, [0.0, 56.0]).interactable(false).show(ctx, |ui| {
            egui::Frame::new().fill(p.panel).stroke(Stroke::new(1.0, p.panel_line)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.set_max_width(420.0);
                ui.add(egui::Label::new(egui::RichText::new(words).font(theme::medium(13.0)).color(p.text)).wrap());
            });
        });
        ctx.request_repaint_after(left);
    }

    /// Pins the model as it is: the pages the last save left alone are shared, so the window copies only what moved since, and the
    /// worker joins and packs them.
    pub(super) fn pin_now(&mut self) -> Result<usize, String> {
        self.history.can_pin(self.mesh.pos.len())?;
        let snap = self.files.pos_cache.snapshot(&self.mesh.pos);
        self.history.pin(snap)
    }

    /// The pin for a History stroke about to begin, or the words saying why there is none (shown, and the stroke not begun).
    pub(super) fn history_pin(&mut self) -> Option<std::sync::Arc<Vec<glam::Vec3>>> {
        match self.history.pin_points(true, &self.mesh) {
            Ok(points) => Some(points),
            Err(why) => {
                self.timeline.say(why.words());
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scrubber_maps_places_both_ways() {
        let rect = Rect::from_min_size(egui::pos2(10.0, 0.0), Vec2::new(200.0, 10.0));
        assert_eq!(place_at(10.0, rect, 50), 0);
        assert_eq!(place_at(210.0, rect, 50), 50);
        assert_eq!(place_at(-100.0, rect, 50), 0);
        assert_eq!(place_at(9000.0, rect, 50), 50);
        assert_eq!(place_at(110.0, rect, 50), 25);
        for place in [0, 1, 17, 49, 50] {
            assert_eq!(place_at(x_of(place, rect, 50), rect, 50), place);
        }
        assert_eq!(place_at(110.0, rect, 0), 0);
    }
}
