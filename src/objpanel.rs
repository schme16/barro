//! The Objects panel: every object in the scene in a rounded panel floating at the bottom right of the view, in the
//! same Graphite look as the brush panel, and folding down to the active object's name the same way. Each row has an
//! eye (show or hide), a solo, a lock and a ghost; a click on the name makes the object the one the brushes work on,
//! a double click or a right click renames it. Nothing here changes the scene: it fills in what happened and the
//! window does it (`app/scene.rs`), so a switch that has to wait for a rebuild can say so.

use egui::{Align2, Area, Color32, Id, Order, Pos2, Rect, Response, Sense, Stroke, Vec2};

use crate::objects::{Objects, Show};
use crate::theme::{self, pal};

const WIDTH: f32 = 248.0;
const ROW: f32 = 27.0;
const ICON: f32 = 24.0;
/// Rows shown before the list scrolls.
const ROWS_SHOWN: usize = 9;

/// What the panel asks the window to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Activate(usize),
    Delete(usize),
    Duplicate(usize),
    Move(usize, bool),
    /// Bring back the object that was deleted last.
    Restore,
    /// Pick a model file to add.
    Import,
    /// Make a shape: as a new object, or (true) in the place of the one in hand.
    Shape(crate::primitives::Kind, bool),
    /// Ctrl+click on a row: that object is the second of a boolean with the one in hand.
    Second(usize),
    /// Open the Boolean panel, to join, subtract or intersect the object in hand with another.
    Boolean,
    /// Something the file keeps changed (an eye, a lock, a name), so it is saved again.
    Changed,
}

/// What the panel remembers between frames.
pub struct Panel {
    /// Folded down to the object in hand. It starts folded, and opens by itself once there is a second object to list.
    pub folded: bool,
    seen: usize,
    /// Whether the pointer was over it, so the brush ring and a stroke stay off it.
    pub over: bool,
    /// The text being typed into a row that's being renamed.
    editing: String,
    /// A rename just began, so its box takes the focus once.
    fresh: bool,
    /// How tall the panel was drawn last, so the Layers panel can sit above it.
    pub height: f32,
}

impl Default for Panel {
    fn default() -> Panel {
        Panel { folded: true, seen: 1, over: false, editing: String::new(), fresh: false, height: 0.0 }
    }
}

/// An icon button: a soft chip and the accent colour while it's on, faint until the pointer is over it while it's off.
/// `plain` is for the eye, which is "on" when the object shows and so isn't drawn as a chip.
pub(crate) fn button(ui: &mut egui::Ui, on: bool, plain: bool, tip: &str, paint: impl FnOnce(&egui::Painter, Pos2, Color32)) -> Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(ICON), Sense::click());
    let r = r.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand);
    let p = ui.painter();
    if on && !plain {
        p.rect_filled(rect.shrink(1.0), 6.0, pal().accent_soft_bg);
    } else if r.hovered() {
        p.rect_filled(rect.shrink(1.0), 6.0, pal().hover);
    }
    let col = if plain { if on { pal().text_2 } else { pal().icon_off } } else if on { pal().accent_soft_text } else if r.hovered() { pal().text_2 } else { pal().icon_off };
    paint(p, rect.center(), col);
    r
}

/// The glyphs are drawn on a grid about 14 points across, scaled up to read at a glance.
const S: f32 = 1.3;

pub(crate) fn eye(p: &egui::Painter, c: Pos2, col: Color32, open: bool) {
    let s = Stroke::new(1.5, col);
    // The lid: two arcs meeting at the corners.
    let pts: Vec<Pos2> = (0..=16).map(|i| {
        let t = i as f32 / 16.0;
        c + Vec2::new(-7.0 + 14.0 * t, -4.2 * (std::f32::consts::PI * t).sin()) * S
    }).collect();
    let low: Vec<Pos2> = pts.iter().map(|q| Pos2::new(q.x, 2.0 * c.y - q.y)).collect();
    p.add(egui::Shape::line(pts, s));
    p.add(egui::Shape::line(low, s));
    p.circle_filled(c, 2.3 * S, col);
    if !open {
        p.line_segment([c + Vec2::new(-7.0, 6.0) * S, c + Vec2::new(7.0, -6.0) * S], Stroke::new(1.7, col));
    }
}

fn solo(p: &egui::Painter, c: Pos2, col: Color32) {
    p.circle_stroke(c, 6.0 * S, Stroke::new(1.5, col));
    p.circle_filled(c, 2.7 * S, col);
}

fn lock(p: &egui::Painter, c: Pos2, col: Color32, shut: bool) {
    let s = Stroke::new(1.6, col);
    let body = Rect::from_center_size(c + Vec2::new(0.0, 2.8 * S), Vec2::new(10.0, 7.0) * S);
    p.rect_filled(body, 2.0, col);
    // The shackle: shut, it sits on the body; open, it swings up and over to the right.
    let side = if shut { 0.0 } else { 2.6 * S };
    let top = body.min.y;
    let arch: Vec<Pos2> = (0..=10).map(|i| {
        let a = std::f32::consts::PI * i as f32 / 10.0;
        Pos2::new(c.x + side + 3.2 * S * a.cos(), top - if shut { 0.0 } else { 1.8 * S } - 3.4 * S * a.sin())
    }).collect();
    p.add(egui::Shape::line(arch, s));
    p.line_segment([Pos2::new(c.x + side + 3.2 * S, top - if shut { 0.0 } else { 1.8 * S }), Pos2::new(c.x + side + 3.2 * S, top)], s);
    if shut {
        p.line_segment([Pos2::new(c.x - 3.2 * S, top), Pos2::new(c.x - 3.2 * S, top - 0.2)], s);
    }
}

/// A little ghost: a rounded head and a wavy hem.
fn ghost(p: &egui::Painter, c: Pos2, col: Color32) {
    let s = Stroke::new(1.5, col);
    let mut pts: Vec<Pos2> = (0..=12).map(|i| {
        let a = std::f32::consts::PI * (1.0 + i as f32 / 12.0);
        c + Vec2::new(6.0 * a.cos(), -1.0 + 6.0 * a.sin()) * S
    }).collect();
    for (dx, dy) in [(6.0, 6.5), (3.0, 4.4), (0.0, 6.5), (-3.0, 4.4), (-6.0, 6.5)] {
        pts.push(c + Vec2::new(dx, dy) * S);
    }
    pts.push(pts[0]);
    p.add(egui::Shape::line(pts, s));
    p.circle_filled(c + Vec2::new(-2.2, -1.5) * S, 1.2, col);
    p.circle_filled(c + Vec2::new(2.2, -1.5) * S, 1.2, col);
}

pub(crate) fn chevron(p: &egui::Painter, tip: Pos2, folded: bool, col: Color32) {
    let (dx, dy) = (4.5, if folded { 2.5 } else { -2.5 });
    let s = Stroke::new(1.5, col);
    p.line_segment([tip + Vec2::new(-dx, -dy), tip + Vec2::new(0.0, dy)], s);
    p.line_segment([tip + Vec2::new(0.0, dy), tip + Vec2::new(dx, -dy)], s);
}

impl Panel {
    /// Draws the panel at the bottom right of `vp`, `lift` points clear of its bottom edge (the chords line sits there).
    /// `tris` is how many triangles object `i` has, for its hover words; `busy` says why a switch can't happen now, if it can't.
    pub fn show(&mut self, ctx: &egui::Context, vp: Rect, lift: f32, objs: &mut Objects, busy: Option<&'static str>, tris: &dyn Fn(usize) -> usize) -> Vec<Action> {
        let mut out = Vec::new();
        let n = objs.len();
        if n > self.seen && self.seen == 1 {
            self.folded = false;
        }
        self.seen = n;
        let folded = self.folded;
        let area = Area::new(Id::NULL.with("objects panel")).order(Order::Foreground).pivot(Align2::RIGHT_BOTTOM).fixed_pos(vp.right_bottom() - Vec2::new(16.0, lift));
        let resp = area.show(ctx, |ui| {
            theme::panel_frame().show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.set_width(WIDTH);
                let (head, r) = ui.allocate_exact_size(Vec2::new(WIDTH, 26.0), Sense::click());
                let r = r.on_hover_text(if folded { "The scene's objects: open the list. File > Import model adds another" } else { "Fold the panel down to the object in hand" }).on_hover_cursor(egui::CursorIcon::PointingHand);
                let p = ui.painter();
                if folded {
                    let chip = head.shrink2(Vec2::new(0.0, 1.0));
                    p.rect_filled(chip, 6.0, if r.hovered() { pal().accent_hover } else { pal().accent });
                    let name = if n > 1 { format!("{}  ({n} objects)", objs.current().name) } else { objs.current().name.clone() };
                    p.text(chip.left_center() + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER, name, theme::medium(13.0), pal().on_accent);
                } else {
                    if r.hovered() {
                        p.rect_filled(head, 6.0, pal().hover);
                    }
                    p.text(head.left_center() + Vec2::new(6.0, 0.0), Align2::LEFT_CENTER, "OBJECTS", theme::semibold(10.5), pal().text_2);
                    p.text(head.left_center() + Vec2::new(70.0, 0.0), Align2::LEFT_CENTER, n.to_string(), theme::mono(10.5), pal().text_3);
                }
                chevron(p, head.right_center() - Vec2::new(12.0, 0.0), folded, if folded { pal().on_accent } else { pal().text_2 });
                if r.clicked() {
                    self.folded = !self.folded;
                }
                if folded {
                    return;
                }
                let height = (n.min(ROWS_SHOWN) as f32) * (ROW + 2.0);
                egui::ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show(ui, |ui| {
                    ui.set_width(WIDTH);
                    for i in 0..n {
                        self.row(ui, objs, i, busy, tris(i), &mut out);
                    }
                });
                ui.add_space(4.0);
                let (line, _) = ui.allocate_exact_size(Vec2::new(WIDTH, 1.0), Sense::hover());
                ui.painter().rect_filled(line, 0.0, pal().panel_line);
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.add_space(2.0);
                    if ui.small_button("Import...").on_hover_text("Add an OBJ, STL or glTF model to the scene as a new object (File > Import model)").clicked() {
                        out.push(Action::Import);
                    }
                    let mut shape = None;
                    ui.add_enabled_ui(busy.is_none(), |ui| {
                        ui.menu_button("Add", |ui| crate::primitives::shape_menu(ui, &mut shape)).response.on_hover_text(busy.unwrap_or("Add a sphere, a rounded cube, a capsule, a cylinder, a torus, a plane or a starter figure (man, woman, child, dog, cat, bird) as a new object (Shift+A in the view puts it where the pointer is)"));
                    });
                    if let Some((kind, replace)) = shape {
                        out.push(Action::Shape(kind, replace));
                    }
                    let a = objs.active;
                    if n > 1 && ui.small_button("Boolean...").on_hover_text("Join, subtract or intersect the object in hand with another one (Ctrl+click a row picks the other)").clicked() {
                        out.push(Action::Boolean);
                    }
                    if ui.add_enabled(busy.is_none(), egui::Button::new("Duplicate").small()).on_hover_text(busy.unwrap_or("A copy of the object in hand, as a new object")).clicked() {
                        out.push(Action::Duplicate(a));
                    }
                    let only = n < 2;
                    let tip = if only { "A scene keeps at least one object" } else { busy.unwrap_or("Delete the object in hand (the last one deleted can be brought back from here)") };
                    if ui.add_enabled(busy.is_none() && !only, egui::Button::new("Delete").small()).on_hover_text(tip).clicked() {
                        out.push(Action::Delete(a));
                    }
                });
                if let Some(d) = &objs.trash {
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        ui.add_space(4.0);
                        ui.label(egui::RichText::new(format!("Deleted {}", d.object.name)).font(theme::medium(11.5)).color(pal().text_3));
                        if ui.small_button("Bring back").clicked() {
                            out.push(Action::Restore);
                        }
                    });
                }
                if n > 1 {
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        ui.add_space(4.0);
                        ui.label(egui::RichText::new("Shift+Alt click an object to work on it").font(theme::medium(11.0)).color(pal().text_3));
                    });
                }
            });
        });
        let rect = resp.response.rect;
        self.height = rect.height();
        self.over = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| rect.contains(p));
        out
    }

    fn row(&mut self, ui: &mut egui::Ui, objs: &mut Objects, i: usize, busy: Option<&'static str>, tris: usize, out: &mut Vec<Action>) {
        let id = objs.list[i].id;
        let on = i == objs.active;
        let state = objs.show(i);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(WIDTH, ROW), Sense::hover());
        let mut cell = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
        cell.spacing_mut().item_spacing.x = 0.0;
        if on {
            ui.painter().rect_filled(rect, 6.0, pal().accent_soft_bg);
            ui.painter().rect_stroke(rect, 6.0, Stroke::new(1.0, pal().accent_soft_line), egui::StrokeKind::Inside);
        }
        let mut changed = false;
        // The eye. Hidden by the solo of another object is a different thing from hidden by hand, and the tip says which.
        let o = &objs.list[i];
        let eye_tip = if state == Show::Hidden { "Show this object" } else { "Hide this object" };
        let shown = o.visible;
        if button(&mut cell, shown, true, eye_tip, |p, c, col| eye(p, c, col, shown)).clicked() {
            objs.list[i].visible = !shown;
            changed = true;
        }
        // The name.
        let name_w = WIDTH - ICON * 4.0 - 4.0;
        if objs.renaming == Some(id) {
            let edit = egui::TextEdit::singleline(&mut self.editing).desired_width(name_w - 8.0).font(theme::medium(12.5));
            let r = cell.add_sized(Vec2::new(name_w, ROW - 6.0), edit);
            if std::mem::take(&mut self.fresh) {
                r.request_focus();
            }
            let enter = cell.input(|k| k.key_pressed(egui::Key::Enter));
            let escape = cell.input(|k| k.key_pressed(egui::Key::Escape));
            if escape {
                objs.renaming = None;
            } else if enter || r.lost_focus() {
                objs.rename(i, &self.editing.clone());
                objs.renaming = None;
                changed = true;
            }
        } else {
            let (nrect, r) = cell.allocate_exact_size(Vec2::new(name_w, ROW), Sense::click());
            let tip = format!("{}: {} triangles\nClick to work on it. Double click or right click to rename", objs.list[i].name, crate::io::group_digits(tris));
            let r = r.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand);
            if r.hovered() && !on {
                ui.painter().rect_filled(nrect, 6.0, pal().hover);
            }
            let faint = matches!(state, Show::Hidden | Show::Ghost);
            let col = if on { pal().text } else if faint { pal().text_3 } else { pal().text_2 };
            let font = if on { theme::semibold(12.5) } else { theme::medium(12.5) };
            ui.painter().with_clip_rect(nrect).text(nrect.left_center() + Vec2::new(4.0, 0.0), Align2::LEFT_CENTER, &objs.list[i].name, font, col);
            if r.double_clicked() {
                self.editing = objs.list[i].name.clone();
                self.fresh = true;
                objs.renaming = Some(id);
            } else if r.clicked() && !on && ui.input(|i| i.modifiers.ctrl) {
                out.push(Action::Second(i));
            } else if r.clicked() && !on {
                out.push(Action::Activate(i));
            }
            r.context_menu(|ui| {
                if ui.button("Rename").clicked() {
                    self.editing = objs.list[i].name.clone();
                    self.fresh = true;
                    objs.renaming = Some(id);
                    ui.close();
                }
                if ui.add_enabled(busy.is_none(), egui::Button::new("Duplicate")).on_disabled_hover_text(busy.unwrap_or("")).clicked() {
                    out.push(Action::Duplicate(i));
                    ui.close();
                }
                if ui.add_enabled(i > 0, egui::Button::new("Move up")).clicked() {
                    out.push(Action::Move(i, false));
                    ui.close();
                }
                if ui.add_enabled(i + 1 < objs.len(), egui::Button::new("Move down")).clicked() {
                    out.push(Action::Move(i, true));
                    ui.close();
                }
                ui.separator();
                if ui.add_enabled(objs.len() > 1 && busy.is_none(), egui::Button::new("Delete")).on_disabled_hover_text(if objs.len() > 1 { busy.unwrap_or("") } else { "A scene keeps at least one object" }).clicked() {
                    out.push(Action::Delete(i));
                    ui.close();
                }
            });
        }
        let o = &objs.list[i];
        let (is_solo, is_locked, is_ghost) = (o.solo, o.locked, o.ghost);
        let many = cell.input(|k| k.modifiers.ctrl);
        let solo_tip = if is_solo { "Stop soloing: show the others again" } else { "Solo: show only this object, the rest as ghosts (Ctrl adds to what's soloed)" };
        if button(&mut cell, is_solo, false, solo_tip, |p, c, col| solo(p, c, col)).clicked() {
            objs.set_solo(i, !is_solo, many);
            changed = true;
        }
        let lock_tip = if is_locked { "Unlock: let brushes and edits change it again" } else { "Lock: no brush, mask, remesh or level change can touch it" };
        if button(&mut cell, is_locked, false, lock_tip, |p, c, col| lock(p, c, col, is_locked)).clicked() {
            objs.list[i].locked = !is_locked;
            changed = true;
        }
        let ghost_tip = if is_ghost { "Show solid again" } else { "Ghost: draw it faint and out of the brush's reach, to sculpt against" };
        if button(&mut cell, is_ghost, false, ghost_tip, |p, c, col| ghost(p, c, col)).clicked() {
            objs.list[i].ghost = !is_ghost;
            changed = true;
        }
        if changed {
            out.push(Action::Changed);
        }
    }
}
