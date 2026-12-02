//! The pinboard: the project's reference pictures, a card in the Layers side panel under Objects and Layers (in compact, the rail's
//! flyout), in the same Graphite look and folding down the same way. A picture is a layer's row: its eye and lock (once it's laid on a
//! view), a thumbnail, its name and the view it's on. A click picks it and its settings show under the rows, to lay it on the front,
//! side or top view or take it off; a double click looks at it large (zoom with the wheel, pan by dragging, a double click fits it).
//! The Objects card's **Add > Image reference...** adds one too.
//! Nothing here reads a file or touches the card: what needs doing (add, paste, remove, move in the view) is handed back as an [`Action`]
//! and the window does it (`app/refwork.rs`), so the panel is only ever a way of asking.

use crate::theme::ContextMenus as _;
use std::collections::HashMap;

use egui::{Align2, Area, Color32, Id, Order, Pos2, Rect, Sense, TextureHandle, TextureOptions, Vec2};

use crate::objpanel::chevron;
use crate::refpics::{Book, Face, Picture};
use crate::theme::{self, pal};

const WIDTH: f32 = crate::layout::CARD_W;
const GAP: f32 = 6.0;
/// A picture's row, and its thumbnail's width.
const ROW_H: f32 = 34.0;
const THUMB_W: f32 = 40.0;
/// How wide a thumbnail's texture is made, in pixels: twice a tile, so it is sharp on a high-density screen.
const THUMB_PX: u32 = 160;

/// What the panel asks the window to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Pick picture files to add.
    Add,
    /// Add the picture on the clipboard.
    Paste,
    Remove(u32),
    /// Keep pictures inside the project (true) or linked by their paths.
    Inside(bool),
    /// Drag in the view to move this picture (or stop, with `None`).
    Moving(Option<u32>),
    /// Lay this picture on a plane (or take it off, with `None`).
    Lay(u32, Option<Face>),
    /// Something about a placement changed, so the project has unsaved work.
    Edited,
    /// Read this picture again from its path.
    Reread(u32),
}

/// What the window tells the panel it can't do just now, and what it is doing.
pub struct State {
    /// Why nothing can be added now (a read is under way, the pinboard is full).
    pub why_not_add: Option<&'static str>,
    pub moving: Option<u32>,
    /// How many pictures are being read.
    pub reading: usize,
}

/// A picture looked at large.
struct Large {
    id: u32,
    texture: Option<(usize, TextureHandle)>,
    /// How much bigger than fitting the window it is shown, and where its middle is, in the window's own points from its centre.
    zoom: f32,
    pan: Vec2,
}

pub struct Panel {
    /// Folded down to its title. It opens by itself when the first picture arrives.
    pub folded: bool,
    /// Whether the pointer was over the panel or the large view, so the brush ring and a stroke stay off them.
    pub over: bool,
    /// The panel's height last frame, for what sits above it.
    pub height: f32,
    pub selected: Option<u32>,
    large: Option<Large>,
    thumbs: HashMap<u32, (usize, TextureHandle)>,
    seen: usize,
    /// How tall the panel's body was drawn last frame (before any scrolling).
    content: f32,
}

impl Default for Panel {
    fn default() -> Panel {
        Panel { folded: false, over: false, height: 0.0, selected: None, large: None, thumbs: HashMap::new(), seen: 0, content: 0.0 }
    }
}

/// The picture's letter on the plane it is laid on.
fn face_letter(f: Face) -> &'static str {
    match f {
        Face::Front => "F",
        Face::Side => "S",
        Face::Top => "T",
    }
}

fn fit(inside: Rect, aspect: f32) -> Rect {
    let (w, h) = if inside.width() / inside.height().max(1.0) > aspect { (inside.height() * aspect, inside.height()) } else { (inside.width(), inside.width() / aspect.max(1e-3)) };
    Rect::from_center_size(inside.center(), Vec2::new(w, h))
}

impl Panel {
    /// Makes this picture the one the controls show and opens it large.
    pub fn look_at(&mut self, id: u32) {
        self.selected = Some(id);
        self.large = Some(Large { id, texture: None, zoom: 1.0, pan: Vec2::ZERO });
    }

    pub fn large_open(&self) -> bool {
        self.large.is_some()
    }

    fn thumb(&mut self, ctx: &egui::Context, p: &Picture) -> Option<egui::TextureId> {
        let img = p.image.as_ref()?;
        let key = std::sync::Arc::as_ptr(img) as usize;
        if self.thumbs.get(&p.id).is_none_or(|(k, _)| *k != key) {
            let k = img.mip_for(THUMB_PX);
            let (w, h) = img.mip_size(k);
            let tex = ctx.load_texture(format!("pin {}", p.id), egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &img.mips[k]), TextureOptions::LINEAR);
            self.thumbs.insert(p.id, (key, tex));
        }
        self.thumbs.get(&p.id).map(|(_, t)| t.id())
    }

    /// Draws the panel and the large view. `reach` is the model's radius, which sets how far the size and offset sliders go.
    pub fn show(&mut self, ctx: &egui::Context, vp: Rect, lift: f32, book: &mut Book, reach: f32, state: &State) -> Vec<Action> {
        let mut out = Vec::new();
        let n = book.list.len();
        if n > self.seen && self.seen == 0 {
            self.folded = false;
        }
        self.seen = n;
        self.thumbs.retain(|id, _| book.get(*id).is_some());
        if self.selected.is_some_and(|s| book.get(s).is_none()) {
            self.selected = None;
        }
        if self.large.as_ref().is_some_and(|l| book.get(l.id).is_none()) {
            self.large = None;
        }
        let folded = self.folded;
        // Over the Layers and Objects panels at the bottom right; the gizmo and the corner card sit above, so it gets what room is between.
        // In the side panel it has the rest of the panel's height under the cards above it.
        let room = crate::layout::side(ctx).map_or(vp.height() - lift - 210.0, |side| side.height() - (lift - 30.0) - 80.0).max(150.0);
        let (pivot, at) = crate::layout::stack_pos(ctx, vp, lift);
        let area = Area::new(Id::NULL.with("pinboard")).order(Order::Foreground).pivot(pivot).fixed_pos(at);
        let resp = area.show(ctx, |ui| {
            theme::panel_frame().show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(GAP, 2.0);
                ui.set_width(WIDTH);
                let (head, r) = ui.allocate_exact_size(Vec2::new(WIDTH, 26.0), Sense::click_and_drag());
                let r = r
                    .on_hover_text(format!("{}{}", if folded { "Reference pictures: a pinboard to keep them on, and a way to lay one on the front, side or top view to model against. Open it" } else { "Fold the pinboard down" }, crate::layout::move_hint(ui.ctx())))
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                crate::layout::card_drag(ui.ctx(), crate::layout::Card::Pictures, &r);
                let p = ui.painter();
                if folded {
                    let chip = head.shrink2(Vec2::new(0.0, 1.0));
                    p.rect_filled(chip, 6.0, if r.hovered() { pal().accent_hover } else { pal().accent });
                    let name = if n == 0 { "Pictures".to_string() } else { format!("Pictures  ({n})") };
                    p.with_clip_rect(chip.shrink2(Vec2::new(8.0, 0.0))).text(chip.left_center() + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER, name, theme::medium(13.0), pal().on_accent);
                } else {
                    if r.hovered() {
                        p.rect_filled(head, 6.0, pal().hover);
                    }
                    p.text(head.left_center() + Vec2::new(6.0, 0.0), Align2::LEFT_CENTER, "PICTURES", theme::semibold(10.5), pal().text_2);
                    p.text(head.left_center() + Vec2::new(70.0, 0.0), Align2::LEFT_CENTER, n.to_string(), theme::mono(10.5), pal().text_3);
                }
                chevron(p, head.right_center() - Vec2::new(12.0, 0.0), folded, if folded { pal().on_accent } else { pal().text_2 });
                if r.clicked() {
                    self.folded = !self.folded;
                }
                if folded {
                    return;
                }
                // Scrolls only when what it holds is taller than the room it has (known from the last frame), so a short panel is not a scroll area at all.
                if self.content > room {
                    egui::ScrollArea::vertical().max_height(room).auto_shrink([false, true]).show(ui, |ui| self.body(ui, book, reach, state, &mut out));
                } else {
                    self.body(ui, book, reach, state, &mut out);
                }
            });
        });
        let rect = resp.response.rect;
        self.height = rect.height();
        let mut over = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| rect.contains(p));
        over |= self.large_view(ctx, vp, book);
        self.over = over;
        out
    }

    fn body(&mut self, ui: &mut egui::Ui, book: &mut Book, reach: f32, state: &State, out: &mut Vec<Action>) {
        let ctx = ui.ctx().clone();
        let top = ui.cursor().top();
        if book.is_empty() {
            ui.add_space(2.0);
            ui.label(egui::RichText::new("Drop PNG or JPEG pictures here, paste one (Ctrl+V), or press Add. Lay one on the front, side or top view and model against it.").font(theme::medium(11.5)).color(pal().text_3));
            ui.add_space(4.0);
        } else {
            // One row a picture, like a layer: its eye, a thumbnail, its name, the view it's laid on and its lock.
            let ids: Vec<u32> = book.list.iter().map(|p| p.id).collect();
            for id in ids {
                self.row(&ctx, ui, book, id, out);
            }
            ui.add_space(2.0);
        }
        // The controls of the picked picture.
        if let Some(id) = self.selected
            && let Some(pic) = book.get_mut(id)
        {
            let (line, _) = ui.allocate_exact_size(Vec2::new(WIDTH, 1.0), Sense::hover());
            ui.painter().rect_filled(line, 0.0, pal().panel_line);
            ui.add_space(2.0);
            Self::controls(ui, pic, reach, state, out);
        }
        let (line, _) = ui.allocate_exact_size(Vec2::new(WIDTH, 1.0), Sense::hover());
        ui.painter().rect_filled(line, 0.0, pal().panel_line);
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let why = state.why_not_add.or(if state.reading > 0 { Some("Reading a picture; one moment") } else { None });
            if ui.add_enabled(why.is_none(), egui::Button::new("Add").small()).on_hover_text("Pick PNG or JPEG pictures to put on the pinboard (you can also drop them on the window)").on_disabled_hover_text(why.unwrap_or("")).clicked() {
                out.push(Action::Add);
            }
            if ui.add_enabled(why.is_none(), egui::Button::new("Paste").small()).on_hover_text("Put the picture on the clipboard on the pinboard (Ctrl+V)").on_disabled_hover_text(why.unwrap_or("")).clicked() {
                out.push(Action::Paste);
            }
            if state.reading > 0 {
                ui.label(egui::RichText::new("reading...").font(theme::mono(10.5)).color(pal().text_3));
            }
        });
        if !book.is_empty() {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Saved").font(theme::medium(11.5)).color(pal().text_3));
                let inside = book.inside;
                if ui.selectable_label(inside, "inside the project").on_hover_text("Each picture's file is kept in the project file, so it opens anywhere. Pasted pictures always go inside").clicked() && !inside {
                    out.push(Action::Inside(true));
                }
                if ui.selectable_label(!inside, "linked").on_hover_text("Only each picture's path is kept: the project stays small and follows edits to the file, but if the file moves the picture shows as missing").clicked() && inside {
                    out.push(Action::Inside(false));
                }
            });
        }
        self.content = ui.min_rect().bottom() - top;
    }

    fn row(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, book: &mut Book, id: u32, out: &mut Vec<Action>) {
        let picked = self.selected == Some(id);
        let (rect, r) = ui.allocate_exact_size(Vec2::new(WIDTH, ROW_H), Sense::click());
        let Some(pic) = book.get(id) else { return };
        let tip = match (&pic.problem, &pic.image) {
            (Some(why), _) => format!("{}\nCan't show it: {why}", pic.name),
            (None, None) => format!("{}\nBeing read", pic.name),
            _ => format!("{}\nClick for its settings, double-click to look at it large. Right click for more", pic.name),
        };
        let r = r.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand);
        let tex = self.thumb(ctx, pic);
        let p = ui.painter().clone();
        if picked {
            p.rect_filled(rect, 6.0, pal().accent_soft_bg);
        } else if r.hovered() {
            p.rect_filled(rect, 6.0, pal().hover);
        }
        // The eye and the lock work on the picture as laid on a view; one only on the pinboard has neither yet.
        let laid = pic.place.as_ref().map(|pl| (pl.face, pl.shown, pl.locked));
        let mut cell = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
        cell.spacing_mut().item_spacing.x = 4.0;
        let eye_tip = if laid.is_some() { "Show or hide it on the view (it stays where it is)" } else { "It isn't laid on a view yet: right click it, or pick a view in its settings" };
        if crate::objpanel::button(&mut cell, laid.is_some_and(|l| l.1), true, eye_tip, |p, c, col| crate::objpanel::eye(p, c, col, laid.is_some_and(|l| l.1))).clicked()
            && let Some(pl) = book.get_mut(id).and_then(|p| p.place.as_mut())
        {
            pl.shown = !pl.shown;
            out.push(Action::Edited);
        }
        let Some(pic) = book.get(id) else { return };
        let (thumb, _) = cell.allocate_exact_size(Vec2::new(THUMB_W, ROW_H - 6.0), Sense::hover());
        p.rect_filled(thumb, 4.0, pal().well);
        if let (Some(tex), Some(img)) = (tex, &pic.image) {
            p.image(tex, fit(thumb.shrink(1.0), img.aspect()), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        } else if pic.problem.is_some() {
            p.text(thumb.center(), Align2::CENTER_CENTER, "!", theme::semibold(12.0), pal().warn);
        } else {
            p.text(thumb.center(), Align2::CENTER_CENTER, "...", theme::mono(11.0), pal().text_3);
        }
        // The name, then at the right the view it's laid on and the lock.
        let right = 2.0 * 24.0 + 6.0;
        let name_rect = Rect::from_min_max(Pos2::new(thumb.right() + 8.0, rect.top()), Pos2::new(rect.right() - right, rect.bottom()));
        let col = if pic.problem.is_some() { pal().warn } else if picked { pal().accent_soft_text } else { pal().text };
        p.with_clip_rect(name_rect).text(name_rect.left_center(), Align2::LEFT_CENTER, &pic.name, theme::medium(12.5), col);
        let mut tail = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(Pos2::new(rect.right() - right, rect.top()), rect.max)).layout(egui::Layout::right_to_left(egui::Align::Center)));
        tail.spacing_mut().item_spacing.x = 2.0;
        let lock_tip = if laid.is_some() { "Keep it where it is: the sliders and the drag in the view leave it alone" } else { "Laid on a view, it can be locked where it is" };
        if crate::objpanel::button(&mut tail, laid.is_some_and(|l| l.2), false, lock_tip, |p, c, col| crate::objpanel::lock(p, c, col, laid.is_some_and(|l| l.2))).clicked()
            && let Some(pl) = book.get_mut(id).and_then(|p| p.place.as_mut())
        {
            pl.locked = !pl.locked;
            out.push(Action::Edited);
        }
        let (chip, cr) = tail.allocate_exact_size(Vec2::new(22.0, 18.0), Sense::hover());
        let (letter, on) = laid.map_or(("-", false), |l| (face_letter(l.0), l.1));
        p.rect_filled(chip, 4.0, if on { pal().accent } else { pal().raised });
        p.text(chip.center(), Align2::CENTER_CENTER, letter, theme::semibold(10.0), if on { pal().on_accent } else { pal().text_3 });
        cr.on_hover_text(laid.map_or("On the pinboard only, not laid on a view".to_string(), |l| format!("Laid on the {} view", l.0.name().to_lowercase())));
        let Some(pic) = book.get(id) else { return };
        if r.double_clicked() {
            self.look_at(id);
        } else if r.clicked() {
            self.selected = if picked { None } else { Some(id) };
        }
        r.context_menu_padded(|ui| {
            if ui.button("Look at it large").clicked() {
                self.look_at(id);
                ui.close();
            }
            ui.separator();
            for f in Face::ALL {
                if ui.add_enabled(pic.image.is_some(), egui::Button::new(format!("Lay on the {} view", f.name().to_lowercase()))).on_disabled_hover_text("There's no picture to lay: it couldn't be read").clicked() {
                    self.selected = Some(id);
                    out.push(Action::Lay(id, Some(f)));
                    ui.close();
                }
            }
            if ui.add_enabled(pic.place.is_some(), egui::Button::new("Take it off the view")).on_disabled_hover_text("It isn't laid on a view").clicked() {
                out.push(Action::Lay(id, None));
                ui.close();
            }
            if pic.path.is_some() && ui.button("Read it again from its file").clicked() {
                out.push(Action::Reread(id));
                ui.close();
            }
            ui.separator();
            if ui.button("Remove from the pinboard").clicked() {
                out.push(Action::Remove(id));
                ui.close();
            }
        });
    }

    fn controls(ui: &mut egui::Ui, pic: &mut Picture, reach: f32, state: &State, out: &mut Vec<Action>) {
        let id = pic.id;
        let can_place = pic.image.is_some();
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(&pic.name).font(theme::semibold(12.0)).color(pal().text));
        });
        let current = pic.place.as_ref().map(|p| p.face);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Lay on").font(theme::medium(11.5)).color(pal().text_3));
            if ui.selectable_label(current.is_none(), "none").on_hover_text("Keep it on the pinboard only").clicked() && current.is_some() {
                out.push(Action::Lay(id, None));
            }
            for f in Face::ALL {
                let tip = match f {
                    Face::Front => "Behind (or over) the model when you look at it from the front. Shows while the camera looks along that axis, and fades as it turns away",
                    Face::Side => "The same, seen from the side (the right)",
                    Face::Top => "The same, seen from above",
                };
                let r = ui.add_enabled(can_place, egui::Button::selectable(current == Some(f), f.name())).on_hover_text(tip).on_disabled_hover_text("It couldn't be read, so there's nothing to lay");
                if r.clicked() && current != Some(f) {
                    out.push(Action::Lay(id, Some(f)));
                }
            }
        });
        let Some(pl) = pic.place.as_mut() else {
            if pic.problem.is_some() {
                ui.label(egui::RichText::new(pic.problem.as_deref().unwrap_or("")).font(theme::medium(11.0)).color(pal().warn));
                if pic.path.is_some() && ui.small_button("Read it again").on_hover_text("Try its file again (after finding it, or putting it back)").clicked() {
                    out.push(Action::Reread(id));
                }
            }
            return;
        };
        let locked = pl.locked;
        let why = "Locked: unlock it to change this";
        let mut edited = false;
        ui.add_enabled_ui(!locked, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Opacity").font(theme::medium(11.5)).color(pal().text_3));
                let mut pc = pl.opacity * 100.0;
                if ui.add(egui::Slider::new(&mut pc, 0.0..=100.0).suffix("%").integer().show_value(true)).on_hover_text("How much of the picture shows when you look straight at it").on_disabled_hover_text(why).changed() {
                    pl.opacity = pc / 100.0;
                    edited = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Size").font(theme::medium(11.5)).color(pal().text_3));
                let (lo, hi) = ((reach * 0.1).max(1e-3), (reach * 40.0).max(1.0));
                if ui.add(egui::Slider::new(&mut pl.width, lo..=hi).logarithmic(true).show_value(true).custom_formatter(|v, _| format!("{v:.2}"))).on_hover_text("How wide the picture is, in the model's units").on_disabled_hover_text(why).changed() {
                    edited = true;
                }
            });
            ui.horizontal(|ui| {
                let speed = (reach * 0.004).max(1e-4);
                for (k, (label, tip)) in [("across", "Slide it across its plane"), ("up", "Slide it up its plane"), ("depth", "Slide it along the axis, towards or away from the camera (it shows larger or smaller in a perspective view)")].into_iter().enumerate() {
                    ui.label(egui::RichText::new(label).font(theme::medium(11.0)).color(pal().text_3));
                    if ui.add(egui::DragValue::new(&mut pl.offset[k]).speed(speed).max_decimals(2)).on_hover_text(tip).on_disabled_hover_text(why).changed() {
                        edited = true;
                    }
                }
            });
        });
        ui.horizontal_wrapped(|ui| {
            let mut chip = |ui: &mut egui::Ui, on: &mut bool, label: &str, tip: &str, gated: bool| {
                let r = ui.add_enabled(!(locked && gated), egui::Button::selectable(*on, label)).on_hover_text(tip).on_disabled_hover_text(why);
                if r.clicked() {
                    *on = !*on;
                    edited = true;
                }
            };
            chip(ui, &mut pl.shown, "Show", "Show or hide it on the view (it stays where it is)", false);
            chip(ui, &mut pl.flip, "Flip", "Turn it over left to right", true);
            chip(ui, &mut pl.in_front, "Over model", "Draw it over the model instead of behind it", true);
            chip(ui, &mut pl.both_ends, "Both ends", "Also show it from the far end of its axis, turned round like tracing paper (otherwise only from the end it faces)", true);
            chip(ui, &mut pl.locked, "Lock", "Keep it where it is: the sliders and the drag in the view leave it alone", false);
        });
        ui.horizontal(|ui| {
            let moving = state.moving == Some(id);
            let r = ui.add_enabled(!locked, egui::Button::selectable(moving, "Move in the view").small()).on_hover_text("Drag in the view to slide the picture, and Ctrl+drag to resize it. Click again (or press Esc) to stop").on_disabled_hover_text(why);
            if r.clicked() {
                out.push(Action::Moving(if moving { None } else { Some(id) }));
            }
            if ui.small_button("Remove").on_hover_text("Take it off the pinboard (the file isn't touched)").clicked() {
                out.push(Action::Remove(id));
            }
        });
        if edited {
            out.push(Action::Edited);
        }
    }

    /// The large view: a floating window over the middle of the view. Returns whether the pointer is over it.
    fn large_view(&mut self, ctx: &egui::Context, vp: Rect, book: &Book) -> bool {
        let Some(l) = self.large.as_mut() else { return false };
        let Some(pic) = book.get(l.id) else { return false };
        // A little left of the middle and no wider than reaches the pinboard, so the controls stay in reach while a picture is looked at.
        let size = Vec2::new((vp.width() * 0.56).clamp(360.0, 1400.0), (vp.height() * 0.8).clamp(300.0, 1100.0)).min(vp.size() - Vec2::splat(24.0));
        let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut over = false;
        let area = Area::new(Id::NULL.with("pinboard large")).order(Order::Foreground).pivot(Align2::CENTER_CENTER).fixed_pos(vp.center() - Vec2::new(vp.width() * 0.05, 0.0)).sense(Sense::click_and_drag());
        let resp = area.show(ctx, |ui| {
            theme::panel_frame().show(ui, |ui| {
                ui.set_min_size(size);
                ui.set_max_size(size);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(&pic.name).font(theme::semibold(13.0)).color(pal().text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close").on_hover_text("Close the large view (Esc)").clicked() {
                            close = true;
                        }
                        if ui.button("Fit").on_hover_text("Fit the picture to the window (or double click it)").clicked() {
                            l.zoom = 1.0;
                            l.pan = Vec2::ZERO;
                        }
                        let (w, h) = pic.image.as_ref().map_or((0, 0), |i| (i.w, i.h));
                        ui.label(egui::RichText::new(format!("{w} x {h}   {:.0}%", l.zoom * 100.0)).font(theme::mono(11.0)).color(pal().text_3));
                    });
                });
                let (area_rect, r) = ui.allocate_exact_size(Vec2::new(size.x, size.y - 40.0), Sense::click_and_drag());
                ui.painter().rect_filled(area_rect, 8.0, pal().well);
                let Some(img) = pic.image.as_ref() else {
                    ui.painter().text(area_rect.center(), Align2::CENTER_CENTER, pic.problem.as_deref().unwrap_or("Being read..."), theme::medium(13.0), pal().text_3);
                    return;
                };
                let key = std::sync::Arc::as_ptr(img) as usize;
                if l.texture.as_ref().is_none_or(|(k, _)| *k != key) {
                    let tex = ctx.load_texture(format!("pin large {}", pic.id), egui::ColorImage::from_rgba_unmultiplied([img.w as usize, img.h as usize], img.rgba()), TextureOptions::LINEAR);
                    l.texture = Some((key, tex));
                }
                let base = fit(area_rect.shrink(6.0), img.aspect());
                if r.hovered() {
                    let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
                    if scroll != 0.0
                        && let Some(at) = r.hover_pos()
                    {
                        // Zoom about the pointer: the point of the picture under it stays under it.
                        let before = l.zoom;
                        l.zoom = (l.zoom * (scroll / 600.0).exp()).clamp(0.2, 16.0);
                        let k = l.zoom / before;
                        let from_middle = at - area_rect.center();
                        l.pan = from_middle - (from_middle - l.pan) * k;
                    }
                }
                if r.dragged() {
                    l.pan += r.drag_delta();
                }
                if r.double_clicked() {
                    l.zoom = 1.0;
                    l.pan = Vec2::ZERO;
                }
                let shown = Rect::from_center_size(area_rect.center() + l.pan, base.size() * l.zoom);
                if let Some((_, tex)) = &l.texture {
                    ui.painter().with_clip_rect(area_rect).image(tex.id(), shown, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                }
                if r.hovered() {
                    ctx.set_cursor_icon(if r.dragged() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
                }
            });
        });
        let rect = resp.response.rect;
        over |= ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| rect.contains(p));
        if close {
            self.large = None;
        }
        over
    }
}
