//! The Objects panel: every object in the scene in a rounded panel floating at the bottom right of the view, in the
//! same Graphite look as the brush panel, and folding down to the active object's name the same way. Each row has an
//! eye (show or hide), a solo, a lock and a ghost; a click on the name makes the object the one the brushes work on,
//! a double click or a right click renames it. Nothing here changes the scene: it fills in what happened and the
//! window does it (`app/scene.rs`), so a switch that has to wait for a rebuild can say so.

use crate::theme::Menus as _;
use crate::theme::ContextMenus as _;
use egui::{Align2, Area, Color32, Id, Order, Pos2, Rect, Response, Sense, Stroke, Vec2};

use crate::objects::{Objects, Row, Show};
use crate::theme::{self, pal};

const WIDTH: f32 = crate::layout::CARD_W;
const ROW: f32 = 27.0;
const ICON: f32 = 24.0;
/// How far each folder an object is in sets it in.
const INDENT: f32 = 14.0;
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
    /// Pick reference pictures to add, as picture layers.
    AddPicture,
    /// Make a shape: as a new object, or (true) in the place of the one in hand.
    Shape(crate::primitives::Kind, bool),
    /// Ctrl+click on a row: that object is the second of a boolean with the one in hand.
    Second(usize),
    /// Open the Boolean panel, to join, subtract or intersect the object in hand with another.
    Boolean,
    /// A copy mirrored across the scene's X, Y or Z plane (the axis, then true), or the object's own (false).
    Mirror(usize, usize, bool),
    /// The picked objects joined into one mesh.
    Merge,
    /// Open the Boolean panel set to join the object in hand with this one, so the two become one watertight surface.
    JoinSurface(u64),
    /// Open the Fit lids panel, with this object (or the first that looks like an eye) as the eye the object in hand is fitted to.
    FitLids(Option<u64>),
    /// The picked objects (or the one in hand) into a new folder.
    Group,
    /// The folder goes and its objects stay.
    Ungroup(u64),
    /// Objects dragged: before this one (or to the end), into this folder (or out of every folder). With `carry`, the objects are a folder's, and
    /// it goes with its folders as they stand.
    Relocate { ids: Vec<u64>, before: Option<u64>, folder: Option<u64>, carry: Option<u64> },
    /// Something the file keeps changed (an eye, a lock, a name), so it is saved again.
    Changed,
}

/// What the buttons may do right now, each with the reason it may not (shown as its hover words).
#[derive(Clone, Copy, Default)]
pub struct Gates {
    /// Why another object can't be made the one in hand, a copy made or one deleted.
    pub switch: Option<&'static str>,
    /// Why a mirror can't start (something else is being built).
    pub compose: Option<&'static str>,
    /// Why the picked objects can't be merged.
    pub merge: Option<&'static str>,
}

/// Where a drag lands.
#[derive(Clone, Debug, PartialEq)]
pub enum Drop {
    /// Between rows, with a line at `y`: before this object (or at the end), in this folder (or out of every folder).
    Gap { before: Option<u64>, folder: Option<u64>, y: f32 },
    /// On a folder's own row: at the end of the folder.
    Into(u64),
}

/// A row as it was drawn: which, and the height it took.
#[derive(Clone, Copy, Debug)]
pub struct Spot {
    pub row: Row,
    pub top: f32,
    pub bottom: f32,
}

/// Works out where a drag at height `y` would land. `depth` is how many folders deep the pointer's side-to-side place says (0 at the left edge,
/// one more for each `INDENT` past the icons), which settles which folder a drop under the last object of nested folders means the end of.
/// `folder_drag` is the folder being dragged, which can't go inside itself.
pub fn drop_at(objs: &Objects, spots: &[Spot], y: f32, depth: usize, folder_drag: Option<u64>) -> Option<Drop> {
    let last = spots.last()?;
    let below = y >= last.bottom;
    let k = if below { spots.len() - 1 } else { spots.iter().position(|s| y < s.bottom).unwrap_or(0) };
    let s = spots[k];
    let frac = if below { 1.0 } else { ((y - s.top) / (s.bottom - s.top).max(1.0)).clamp(0.0, 1.0) };
    // The gap above row `k`: before its object (or its folder's first), in the folder it is in.
    let before_row = |k: usize| -> Drop {
        match spots[k].row {
            Row::Object(i) => Drop::Gap { before: Some(objs.list[i].id), folder: objs.chain(i).first().copied(), y: spots[k].top },
            Row::Folder(f) => Drop::Gap { before: objs.members(f).first().map(|&m| objs.list[m].id), folder: objs.folder(f).and_then(|f| f.parent), y: spots[k].top },
        }
    };
    let gap = |k: usize, after: bool| -> Drop {
        if !after {
            return before_row(k);
        }
        // An open folder's row is followed by what is in it, and that is where "after" it means.
        if matches!(spots[k].row, Row::Folder(f) if objs.folder(f).is_some_and(|f| f.open)) && k + 1 < spots.len() {
            return before_row(k + 1);
        }
        // The folders the row above the gap is in, the outermost first: a drop under it can mean the end of any of them that end here.
        let mut prev: Vec<u64> = match spots[k].row {
            Row::Object(i) => objs.chain(i),
            Row::Folder(f) => objs.ancestors(f),
        };
        prev.reverse();
        let natural = match spots.get(k + 1) {
            Some(_) => before_row(k + 1),
            None => Drop::Gap { before: None, folder: None, y: spots[k].bottom },
        };
        let Drop::Gap { before, folder: n, .. } = natural else { return natural };
        let mut around: Vec<u64> = n.map(|n| std::iter::once(n).chain(objs.ancestors(n)).collect()).unwrap_or_default();
        around.reverse();
        let shared = prev.iter().zip(&around).take_while(|(a, b)| a == b).count();
        if shared < around.len() || shared == prev.len() {
            return natural;
        }
        let at = depth.clamp(shared, prev.len());
        if at == shared { natural } else { Drop::Gap { before, folder: Some(prev[at - 1]), y: spots[k].bottom } }
    };
    let can_enter = |f: u64| folder_drag.is_none_or(|me| !objs.within(f, me));
    let drop = match s.row {
        Row::Folder(f) if !below && frac >= 0.25 && can_enter(f) => Drop::Into(f),
        _ => gap(k, frac >= 0.5),
    };
    // A folder doesn't go inside itself: it lands where it was, ahead of its own first object.
    if let (Some(me), Drop::Gap { folder: Some(g), .. }) = (folder_drag, &drop)
        && objs.within(*g, me)
    {
        let top = spots.iter().find(|s| s.row == Row::Folder(me)).map_or(s.top, |s| s.top);
        return Some(Drop::Gap { before: objs.members(me).first().map(|&m| objs.list[m].id), folder: objs.folder(me).and_then(|f| f.parent), y: top });
    }
    Some(drop)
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
    /// The object last clicked, where a Shift click picks a run from.
    anchor: Option<u64>,
    /// The folder whose name `editing` holds.
    editing_for: Option<u64>,
    /// Objects being dragged, and the name to show beside the pointer.
    drag: Option<(Vec<u64>, Option<u64>, String)>,
}

impl Default for Panel {
    fn default() -> Panel {
        Panel { folded: false, seen: 1, over: false, editing: String::new(), fresh: false, height: 0.0, anchor: None, editing_for: None, drag: None }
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

pub(crate) fn lock(p: &egui::Painter, c: Pos2, col: Color32, shut: bool) {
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

/// A row that wraps at the card's width, every line of it `indent` in from the card's edge.
fn wrapped_row(ui: &mut egui::Ui, indent: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.add_space(indent);
        ui.vertical(|ui| {
            ui.horizontal_wrapped(add);
        });
    });
}

pub(crate) fn chevron(p: &egui::Painter, tip: Pos2, folded: bool, col: Color32) {
    let (dx, dy) = (4.5, if folded { 2.5 } else { -2.5 });
    let s = Stroke::new(1.5, col);
    p.line_segment([tip + Vec2::new(-dx, -dy), tip + Vec2::new(0.0, dy)], s);
    p.line_segment([tip + Vec2::new(0.0, dy), tip + Vec2::new(dx, -dy)], s);
}

impl Panel {
    /// Draws the panel at the bottom right of `vp`, `lift` points clear of its bottom edge (the chords line sits there).
    /// `tris` is how many triangles object `i` has, for its hover words; `gates` say why a button can't do its work now, if it can't.
    pub fn show(&mut self, ctx: &egui::Context, vp: Rect, lift: f32, objs: &mut Objects, gates: Gates, tris: &dyn Fn(usize) -> usize) -> Vec<Action> {
        let busy = gates.switch;
        let mut out = Vec::new();
        let n = objs.len();
        if n > self.seen && self.seen == 1 {
            self.folded = false;
        }
        self.seen = n;
        let folded = self.folded;
        let (pivot, at) = crate::layout::stack_pos(ctx, vp, lift);
        let area = Area::new(Id::NULL.with("objects panel")).order(Order::Foreground).pivot(pivot).fixed_pos(at);
        let resp = area.show(ctx, |ui| {
            theme::panel_frame().show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.set_width(WIDTH);
                let (head, r) = ui.allocate_exact_size(Vec2::new(WIDTH, 26.0), Sense::click_and_drag());
                let r = r.on_hover_text(format!("{}{}", if folded { "The scene's objects: open the list. File > Import model adds another" } else { "Fold the panel down to the object in hand" }, crate::layout::move_hint(ui.ctx()))).on_hover_cursor(egui::CursorIcon::PointingHand);
                crate::layout::card_drag(ui.ctx(), crate::layout::Card::Objects, &r);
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
                let rows = objs.rows();
                let height = (rows.len().min(ROWS_SHOWN) as f32) * (ROW + 2.0);
                let mut spots: Vec<Spot> = Vec::with_capacity(rows.len());
                let scroll = egui::ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show(ui, |ui| {
                    ui.set_width(WIDTH);
                    for &row in &rows {
                        let rect = match row {
                            Row::Object(i) => self.row(ui, objs, i, gates, tris(i), &mut out),
                            Row::Folder(f) => self.folder_row(ui, objs, f, &mut out),
                        };
                        spots.push(Spot { row, top: rect.min.y, bottom: rect.max.y });
                    }
                });
                self.drag_frame(ui, objs, &spots, scroll.inner_rect, &mut out);
                ui.add_space(4.0);
                let (line, _) = ui.allocate_exact_size(Vec2::new(WIDTH, 1.0), Sense::hover());
                ui.painter().rect_filled(line, 0.0, pal().panel_line);
                ui.add_space(4.0);
                // The rows of buttons and words wrap at the card's width: one that ran on (Boolean... with two objects or more) pushed the card out over the view.
                wrapped_row(ui, 2.0, |ui| {
                    if ui.small_button("Import...").on_hover_text("Add an OBJ, STL or glTF model to the scene as a new object (File > Import model)").clicked() {
                        out.push(Action::Import);
                    }
                    let mut shape = None;
                    ui.add_enabled_ui(busy.is_none(), |ui| {
                        ui.menu("Add", |ui| {
                            crate::primitives::shape_menu(ui, &mut shape);
                            ui.separator();
                            if ui.button("Image reference...").on_hover_text("A picture to model against, as a layer under Pictures: lay it on the front, side or top view from its row").clicked() {
                                out.push(Action::AddPicture);
                                ui.close();
                            }
                        }).response.on_hover_text(busy.unwrap_or("Add a sphere, a rounded cube, a capsule, a cylinder, a torus, a plane or a starter figure (man, woman, child, dog, cat, bird) as a new object (Shift+A in the view puts it where the pointer is), or an image reference"));
                    });
                    if let Some((kind, replace)) = shape {
                        out.push(Action::Shape(kind, replace));
                    }
                    let a = objs.active;
                    if n > 1 && ui.small_button("Boolean...").on_hover_text("Join, subtract or intersect the object in hand with another one (with this open, Ctrl+click a row picks the other)").clicked() {
                        out.push(Action::Boolean);
                    }
                    if n > 1 && ui.small_button("Lids...").on_hover_text("Fit the lids of the object in hand to an eye: its clay inside the eye, or too near it, is pushed out to a clearance (the Fit lids panel; an object's right-click menu opens it for that eye)").clicked() {
                        out.push(Action::FitLids(None));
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
                ui.add_space(2.0);
                wrapped_row(ui, 2.0, |ui| {
                    let a = objs.active;
                    ui.add_enabled_ui(gates.compose.is_none(), |ui| {
                        ui.menu("Mirror", |ui| mirror_menu(ui, a, &mut out)).response.on_hover_text(gates.compose.unwrap_or("A mirror copy of the object in hand, as a new object, with its subdivision levels: across the scene's X, Y or Z plane (Ctrl+Shift+X, Y or Z), or the object's own (add Alt)")).on_disabled_hover_text(gates.compose.unwrap_or(""));
                    });
                    let picked = objs.selected.len();
                    let merge_tip = gates.merge.map(str::to_string).unwrap_or_else(|| format!("Join the {picked} picked objects into one mesh, keeping masks, hidden triangles, subdivision levels they share and a face set for each one (Ctrl+Shift+M)"));
                    if ui.add_enabled(gates.merge.is_none(), egui::Button::new("Merge").small()).on_hover_text(merge_tip).on_disabled_hover_text(gates.merge.unwrap_or("")).clicked() {
                        out.push(Action::Merge);
                    }
                    let group_tip = if picked > 0 { format!("Put the {picked} picked objects in a new folder") } else { "Put the object in hand in a new folder (Ctrl or Shift click picks more first)".to_string() };
                    if ui.small_button("Folder").on_hover_text(group_tip).clicked() {
                        out.push(Action::Group);
                    }
                    if picked == 2 && objs.selected.contains(&objs.current().id) {
                        let other = objs.targets().into_iter().find(|id| *id != objs.current().id);
                        let join = ui.add_enabled(other.is_some() && busy.is_none(), egui::Button::new("Join").small()).on_hover_text("Make the two picked objects one watertight surface with a boolean join (Merge keeps them as two surfaces in one mesh)").on_disabled_hover_text(busy.unwrap_or(""));
                        if let (true, Some(id)) = (join.clicked(), other) {
                            out.push(Action::JoinSurface(id));
                        }
                    }
                });
                if let Some(d) = objs.trash.last().filter(|d| d.deleted) {
                    ui.add_space(2.0);
                    wrapped_row(ui, 4.0, |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(format!("Deleted {}", d.object.name)).font(theme::medium(11.5)).color(pal().text_3)).truncate());
                        if ui.small_button("Bring back").clicked() {
                            out.push(Action::Restore);
                        }
                    });
                }
                if n > 1 {
                    ui.add_space(2.0);
                    egui::Frame::NONE.inner_margin(egui::Margin { left: 4, ..Default::default() }).show(ui, |ui| {
                        let hint = if objs.selected.len() > 1 { format!("{} picked: Merge, Mirror and Folder act on them", objs.selected.len()) } else { "Ctrl or Shift click picks several. Shift+Alt click works on one".to_string() };
                        ui.label(egui::RichText::new(hint).font(theme::medium(11.0)).color(pal().text_3));
                    });
                }
            });
        });
        let rect = resp.response.rect;
        self.height = rect.height();
        self.over = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| rect.contains(p));
        out
    }

    fn row(&mut self, ui: &mut egui::Ui, objs: &mut Objects, i: usize, gates: Gates, tris: usize, out: &mut Vec<Action>) -> Rect {
        let busy = gates.switch;
        let id = objs.list[i].id;
        let on = i == objs.active;
        let picked = objs.selected.contains(&id);
        let state = objs.show(i);
        let indent = INDENT * objs.chain(i).len() as f32;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(WIDTH, ROW), Sense::hover());
        let mut cell = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(rect.min + Vec2::new(indent, 0.0), rect.max)).layout(egui::Layout::left_to_right(egui::Align::Center)));
        cell.spacing_mut().item_spacing.x = 0.0;
        let row_rect = Rect::from_min_max(rect.min + Vec2::new(indent, 0.0), rect.max);
        if on {
            ui.painter().rect_filled(row_rect, 6.0, pal().accent_soft_bg);
            ui.painter().rect_stroke(row_rect, 6.0, Stroke::new(1.0, pal().accent_soft_line), egui::StrokeKind::Inside);
        } else if picked {
            ui.painter().rect_filled(row_rect, 6.0, pal().hover);
            ui.painter().rect_stroke(row_rect, 6.0, Stroke::new(1.0, pal().accent_soft_line), egui::StrokeKind::Inside);
        }
        let mut changed = false;
        // The name.
        let name_w = WIDTH - indent - ICON * 4.0 - 4.0;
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
            let (nrect, r) = cell.allocate_exact_size(Vec2::new(name_w, ROW), Sense::click_and_drag());
            let tip = format!("{}: {} triangles\nClick to work on it. Ctrl click picks more, Shift click a run. Drag to move it or put it in a folder. Double click or right click to rename", objs.list[i].name, crate::io::group_digits(tris));
            let r = r.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand);
            if r.hovered() && !on && !picked {
                ui.painter().rect_filled(nrect, 6.0, pal().hover);
            }
            let faint = matches!(state, Show::Hidden | Show::Ghost);
            let col = if on { pal().text } else if faint { pal().text_3 } else { pal().text_2 };
            let font = if on { theme::semibold(12.5) } else { theme::medium(12.5) };
            ui.painter().with_clip_rect(nrect).text(nrect.left_center() + Vec2::new(4.0, 0.0), Align2::LEFT_CENTER, &objs.list[i].name, font, col);
            if r.drag_started() {
                let ids = if picked { objs.targets() } else { vec![id] };
                let label = if ids.len() > 1 { format!("{} objects", ids.len()) } else { objs.list[i].name.clone() };
                self.drag = Some((ids, None, label));
            }
            let mods = ui.input(|k| k.modifiers);
            if r.double_clicked() {
                self.editing = objs.list[i].name.clone();
                self.fresh = true;
                objs.renaming = Some(id);
            } else if r.clicked() && mods.ctrl {
                objs.toggle_selected(id);
                self.anchor = Some(id);
                out.push(Action::Second(i));
            } else if r.clicked() && mods.shift {
                objs.select_range(self.anchor.unwrap_or(objs.current().id), id);
            } else if r.clicked() {
                objs.selected.clear();
                self.anchor = Some(id);
                if !on {
                    out.push(Action::Activate(i));
                }
            }
            r.context_menu_padded(|ui| {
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
                ui.add_enabled_ui(gates.compose.is_none(), |ui| {
                    ui.menu("Mirror", |ui| mirror_menu(ui, i, out)).response.on_disabled_hover_text(gates.compose.unwrap_or(""));
                });
                if ui.add_enabled(gates.merge.is_none(), egui::Button::new("Merge the picked objects")).on_disabled_hover_text(gates.merge.unwrap_or("")).clicked() {
                    out.push(Action::Merge);
                    ui.close();
                }
                let hand = objs.active;
                let lids_tip = format!("Pushes the clay of {} that is inside this object, or too near it, out to a set clearance, so its lids wrap this eye", objs.list[hand].name);
                if ui.add_enabled(i != hand, egui::Button::new(format!("Fit the lids of {} to this eye...", objs.list[hand].name))).on_hover_text(lids_tip).on_disabled_hover_text("The object in hand is the head: pick the eye's row").clicked() {
                    out.push(Action::FitLids(Some(id)));
                    ui.close();
                }
                if ui.button(if picked { "Put the picked objects in a folder" } else { "Put in a new folder" }).clicked() {
                    if !picked {
                        objs.selected = vec![id];
                    }
                    out.push(Action::Group);
                    ui.close();
                }
                if objs.list[i].folder.is_some() && ui.button("Take out of its folder").clicked() {
                    out.push(Action::Relocate { ids: vec![id], before: None, folder: None, carry: None });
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
        // The eye, first of the switches on the right, where the eye looks for them. Hidden by the solo of another object, or by its folder, is a different thing from hidden by hand, and the tip says which.
        let o = &objs.list[i];
        let by_folder = objs.hidden_by_folder(i);
        let eye_tip = if by_folder { "A folder it is in is hidden: show that folder to see this object" } else if state == Show::Hidden { "Show this object" } else { "Hide this object" };
        let shown = o.visible && !by_folder;
        if button(&mut cell, shown, true, eye_tip, |p, c, col| eye(p, c, col, shown)).clicked() && !by_folder {
            objs.list[i].visible = !o.visible;
            changed = true;
        }
        let o = &objs.list[i];
        let is_solo = o.solo;
        let locked_by_folder = objs.locked_by_folder(i) && !o.locked;
        let is_locked = objs.is_locked(i);
        let solo_by_folder = objs.solo_by_folder(i) && !is_solo;
        let ghost_by_folder = objs.ghost_by_folder(i) && !o.ghost;
        let is_ghost = objs.is_ghost(i);
        let many = cell.input(|k| k.modifiers.ctrl);
        let solo_tip = if solo_by_folder { "A folder it is in is soloed" } else if is_solo { "Stop soloing: show the others again" } else { "Solo: show only this object, the rest as ghosts (Ctrl adds to what's soloed)" };
        if button(&mut cell, is_solo || solo_by_folder, false, solo_tip, |p, c, col| solo(p, c, col)).clicked() && !solo_by_folder {
            objs.set_solo(i, !is_solo, many);
            changed = true;
        }
        let lock_tip = if locked_by_folder { "A folder it is in is locked: unlock that folder to work on this object" } else if is_locked { "Unlock: let brushes and edits change it again" } else { "Lock: no brush, mask, remesh or level change can touch it" };
        if button(&mut cell, is_locked, false, lock_tip, |p, c, col| lock(p, c, col, is_locked)).clicked() && !locked_by_folder {
            objs.list[i].locked = !objs.list[i].locked;
            changed = true;
        }
        let ghost_tip = if ghost_by_folder { "A folder it is in is ghosted: show that folder solid to work on this object" } else if is_ghost { "Show solid again" } else { "Ghost: draw it faint and out of the brush's reach, to sculpt against" };
        if button(&mut cell, is_ghost, false, ghost_tip, |p, c, col| ghost(p, c, col)).clicked() && !ghost_by_folder {
            objs.list[i].ghost = !is_ghost;
            changed = true;
        }
        if changed {
            out.push(Action::Changed);
        }
        rect
    }

    /// A folder's own row: an eye, solo and lock that work on every object in it, a chevron and its name (a click opens or closes it).
    fn folder_row(&mut self, ui: &mut egui::Ui, objs: &mut Objects, f: u64, out: &mut Vec<Action>) -> Rect {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(WIDTH, ROW), Sense::hover());
        let indent = INDENT * objs.depth(f) as f32;
        let mut cell = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(rect.min + Vec2::new(indent, 0.0), rect.max)).layout(egui::Layout::left_to_right(egui::Align::Center)));
        cell.spacing_mut().item_spacing.x = 0.0;
        let Some(fo) = objs.folder(f).cloned() else { return rect };
        let count = objs.members(f).len();
        // What a folder around this one says over it: its own switch is kept, but shows as the outer one's until that is let go.
        let around = objs.ancestors(f);
        let outer = |test: &dyn Fn(&crate::objects::Folder) -> bool| around.iter().any(|a| objs.folder(*a).is_some_and(test));
        let (hid, soloed, locked, ghosted) = (outer(&|x| !x.visible), outer(&|x| x.solo), outer(&|x| x.locked), outer(&|x| x.ghost));
        ui.painter().rect_filled(Rect::from_min_max(rect.min + Vec2::new(indent, 0.0), rect.max), 6.0, pal().hover.gamma_multiply(0.55));
        let mut changed = false;
        let name_w = WIDTH - indent - ICON * 4.0 - 4.0;
        if objs.renaming_folder == Some(f) {
            // A rename the window began (a folder just made) starts from the folder's name, selected so typing replaces it.
            if self.editing_for != Some(f) {
                self.editing_for = Some(f);
                self.editing = fo.name.clone();
                self.fresh = true;
            }
            let edit = egui::TextEdit::singleline(&mut self.editing).desired_width(name_w - 8.0).font(theme::medium(12.5));
            let r = cell.add_sized(Vec2::new(name_w, ROW - 6.0), edit);
            if std::mem::take(&mut self.fresh) {
                r.request_focus();
                // A new folder's name is asked for with its old one selected, so typing replaces it.
                if let Some(mut state) = egui::TextEdit::load_state(cell.ctx(), r.id) {
                    state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(self.editing.chars().count()))));
                    state.store(cell.ctx(), r.id);
                }
            }
            let enter = cell.input(|k| k.key_pressed(egui::Key::Enter));
            let escape = cell.input(|k| k.key_pressed(egui::Key::Escape));
            if escape {
                objs.renaming_folder = None;
                self.editing_for = None;
            } else if enter || r.lost_focus() {
                objs.rename_folder(f, &self.editing.clone());
                objs.renaming_folder = None;
                self.editing_for = None;
                changed = true;
            }
        } else {
            let (nrect, r) = cell.allocate_exact_size(Vec2::new(name_w, ROW), Sense::click_and_drag());
            let tip = format!("{}: {} objects\nClick to {} it. Drag to move the whole folder, or into another folder. Double click or right click to rename", fo.name, count, if fo.open { "close" } else { "open" });
            let r = r.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand);
            if r.hovered() {
                ui.painter().rect_filled(nrect, 6.0, pal().hover);
            }
            chevron(ui.painter(), nrect.left_center() + Vec2::new(9.0, 0.0), !fo.open, pal().text_2);
            let label = format!("{}  ({count})", fo.name);
            ui.painter().with_clip_rect(nrect).text(nrect.left_center() + Vec2::new(20.0, 0.0), Align2::LEFT_CENTER, label, theme::semibold(12.5), pal().text_2);
            if r.drag_started() {
                let ids: Vec<u64> = objs.members(f).iter().map(|&m| objs.list[m].id).collect();
                self.drag = Some((ids, Some(f), fo.name.clone()));
            }
            let mods = ui.input(|k| k.modifiers);
            if r.double_clicked() {
                self.editing = fo.name.clone();
                self.fresh = true;
                self.editing_for = Some(f);
                objs.renaming_folder = Some(f);
            } else if r.clicked() && (mods.ctrl || mods.shift) {
                // Picks all of its objects (Ctrl adds them to what's picked).
                let ids: Vec<u64> = objs.members(f).iter().map(|&m| objs.list[m].id).collect();
                if !mods.ctrl {
                    objs.selected.clear();
                }
                for id in ids {
                    if !objs.selected.contains(&id) {
                        objs.selected.push(id);
                    }
                }
            } else if r.clicked() {
                if let Some(x) = objs.folder_mut(f) {
                    x.open = !fo.open;
                }
                changed = true;
            }
            r.context_menu_padded(|ui| {
                if ui.button("Rename").clicked() {
                    self.editing = fo.name.clone();
                    self.fresh = true;
                    self.editing_for = Some(f);
                    objs.renaming_folder = Some(f);
                    ui.close();
                }
                if ui.button("Pick its objects").clicked() {
                    objs.selected = objs.members(f).iter().map(|&m| objs.list[m].id).collect();
                    ui.close();
                }
                if ui.button("Take the objects out and drop the folder").clicked() {
                    out.push(Action::Ungroup(f));
                    ui.close();
                }
            });
        }
        let shown = fo.visible && !hid;
        let eye_tip = if hid { "A folder around it is hidden: show that one to see what is in this one" } else if fo.visible { "Hide every object in this folder, and in the folders inside it" } else { "Show the folder's objects" };
        if button(&mut cell, shown, true, eye_tip, |p, c, col| eye(p, c, col, shown)).clicked() && !hid {
            if let Some(x) = objs.folder_mut(f) {
                x.visible = !fo.visible;
            }
            changed = true;
        }
        let solo_tip = if soloed { "A folder around it is soloed" } else if fo.solo { "Stop soloing the folder: show the others again" } else { "Solo the folder: show only its objects, the rest as ghosts" };
        if button(&mut cell, fo.solo || soloed, false, solo_tip, |p, c, col| solo(p, c, col)).clicked() && !soloed {
            if let Some(x) = objs.folder_mut(f) {
                x.solo = !fo.solo;
            }
            changed = true;
        }
        let lock_tip = if locked { "A folder around it is locked: unlock that one to work on what is in this one" } else if fo.locked { "Unlock the folder's objects" } else { "Lock every object in this folder: no brush, mask, remesh or level change can touch them" };
        if button(&mut cell, fo.locked || locked, false, lock_tip, |p, c, col| lock(p, c, col, fo.locked || locked)).clicked() && !locked {
            if let Some(x) = objs.folder_mut(f) {
                x.locked = !fo.locked;
            }
            changed = true;
        }
        let ghost_tip = if ghosted { "A folder around it is ghosted: show that one solid to work on what is in this one" } else if fo.ghost { "Show the folder's objects solid again" } else { "Ghost the folder: draw everything in it faint and out of the brush's reach, to sculpt against" };
        if button(&mut cell, fo.ghost || ghosted, false, ghost_tip, |p, c, col| ghost(p, c, col)).clicked() && !ghosted {
            if let Some(x) = objs.folder_mut(f) {
                x.ghost = !fo.ghost;
            }
            changed = true;
        }
        if changed {
            out.push(Action::Changed);
        }
        rect
    }

    /// While something is dragged: marks where it would land, shows what is being carried, and lets it go (or puts it back) on release.
    fn drag_frame(&mut self, ui: &mut egui::Ui, objs: &mut Objects, spots: &[Spot], area: Rect, out: &mut Vec<Action>) {
        let Some((ids, folder_drag, label)) = self.drag.clone() else { return };
        let ctx = ui.ctx().clone();
        let released = ctx.input(|k| k.pointer.any_released());
        let Some(p) = ctx.input(|k| k.pointer.latest_pos()) else {
            self.drag = None;
            return;
        };
        let over = area.expand2(Vec2::new(8.0, 14.0)).contains(p);
        let depth = ((p.x - area.min.x - ICON).max(0.0) / INDENT) as usize;
        let target = if over { drop_at(objs, spots, p.y, depth, folder_drag) } else { None };
        // The drop is shown: a line between the rows, or the folder's row lit.
        let painter = ui.painter().with_clip_rect(area.expand(6.0));
        match &target {
            Some(Drop::Gap { y, folder, .. }) => {
                let x0 = area.min.x + folder.map_or(0.0, |f| INDENT * (objs.depth(f) + 1) as f32);
                painter.line_segment([Pos2::new(x0 + 4.0, *y), Pos2::new(area.max.x - 4.0, *y)], Stroke::new(2.0, pal().accent));
            }
            Some(Drop::Into(f)) => {
                if let Some(s) = spots.iter().find(|s| s.row == Row::Folder(*f)) {
                    painter.rect_stroke(Rect::from_min_max(Pos2::new(area.min.x, s.top), Pos2::new(area.max.x, s.bottom)), 6.0, Stroke::new(2.0, pal().accent), egui::StrokeKind::Inside);
                }
            }
            None => {}
        }
        Area::new(Id::NULL.with("objects drag")).order(Order::Tooltip).fixed_pos(p + Vec2::new(14.0, 10.0)).interactable(false).show(&ctx, |ui| {
            theme::panel_frame().show(ui, |ui| {
                ui.label(egui::RichText::new(&label).font(theme::medium(12.0)).color(pal().text));
            });
        });
        ctx.set_cursor_icon(if target.is_some() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::NotAllowed });
        let cancelled = ctx.input(|k| k.key_pressed(egui::Key::Escape));
        if released || cancelled {
            self.drag = None;
            if let (true, false, Some(target)) = (released, cancelled, target) {
                let (before, folder) = match target {
                    Drop::Gap { before, folder, .. } => (before, folder),
                    Drop::Into(f) => (None, Some(f)),
                };
                // A folder dragged goes with what is in it, and lands inside the folder aimed at (or at the top).
                out.push(Action::Relocate { ids, before, folder, carry: folder_drag });
            }
        }
        ctx.request_repaint();
    }
}

/// Mirror's choices: across the scene's planes or the object's own.
fn mirror_menu(ui: &mut egui::Ui, i: usize, out: &mut Vec<Action>) {
    ui.label(egui::RichText::new("Across the scene's plane").font(theme::medium(11.0)).color(pal().text_3));
    for (axis, name) in ["X", "Y", "Z"].iter().enumerate() {
        if ui.button(*name).on_hover_text(format!("A copy standing where the object's mirror image would, across the plane square to the scene's {name} axis through the origin (Ctrl+Shift+{name})")).clicked() {
            out.push(Action::Mirror(i, axis, true));
            ui.close();
        }
    }
    ui.separator();
    ui.label(egui::RichText::new("Across the object's own plane").font(theme::medium(11.0)).color(pal().text_3));
    for (axis, name) in ["X", "Y", "Z"].iter().enumerate() {
        if ui.button(format!("{name} (own)")).on_hover_text(format!("A copy flipped across the plane square to the object's own {name} axis through its middle (its pivot), so it sits where it did and its far side is now the near one (Ctrl+Shift+Alt+{name})")).clicked() {
            out.push(Action::Mirror(i, axis, false));
            ui.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::Object;

    /// Body, then a folder "Face" with Head and Hat in it, then Ear and Eye loose: the rows as the panel draws them, 29 points each.
    fn scene() -> (Objects, Vec<Spot>, u64) {
        let mut o = Objects::new("Body");
        for n in ["Head", "Hat", "Ear", "Eye"] {
            let id = o.blank(n.to_string(), None);
            o.list.push(id);
        }
        let ids: Vec<u64> = [1, 2].iter().map(|&i| o.list[i].id).collect();
        let f = o.group(&ids, "Face").unwrap();
        let spots = o.rows().into_iter().enumerate().map(|(k, row)| Spot { row, top: k as f32 * 29.0, bottom: k as f32 * 29.0 + 27.0 }).collect();
        (o, spots, f)
    }

    fn id(o: &Objects, name: &str) -> u64 {
        o.list.iter().find(|x: &&Object| x.name == name).unwrap().id
    }

    #[test]
    fn dropping_on_the_top_half_of_a_row_goes_before_it_and_on_the_bottom_half_after_it() {
        let (o, spots, _) = scene();
        // Rows: 0 Body, 1 Face, 2 Head, 3 Hat, 4 Ear, 5 Eye.
        let before_ear = o.rows().iter().position(|r| *r == Row::Object(3)).unwrap();
        assert_eq!(before_ear, 4);
        let top = spots[4].top + 3.0;
        assert_eq!(drop_at(&o, &spots, top, 0, None), Some(Drop::Gap { before: Some(id(&o, "Ear")), folder: None, y: spots[4].top }));
        let low = spots[4].top + 20.0;
        assert_eq!(drop_at(&o, &spots, low, 0, None), Some(Drop::Gap { before: Some(id(&o, "Eye")), folder: None, y: spots[5].top }));
        // Under the last row: the end of the list.
        assert_eq!(drop_at(&o, &spots, 400.0, 0, None), Some(Drop::Gap { before: None, folder: None, y: spots[5].bottom }));
        assert_eq!(drop_at(&o, &[], 10.0, 0, None), None);
    }

    #[test]
    fn a_drop_between_the_objects_of_a_folder_is_in_the_folder() {
        let (o, spots, f) = scene();
        // Top half of Hat (row 3): before Hat, in Face.
        let y = spots[3].top + 3.0;
        assert_eq!(drop_at(&o, &spots, y, 0, None), Some(Drop::Gap { before: Some(id(&o, "Hat")), folder: Some(f), y: spots[3].top }));
        // Below Hat, the last of the folder: the folder's end if the pointer is over the set-in part, else the list at that place.
        let y = spots[3].top + 22.0;
        assert_eq!(drop_at(&o, &spots, y, 1, None), Some(Drop::Gap { before: Some(id(&o, "Ear")), folder: Some(f), y: spots[3].bottom }));
        assert_eq!(drop_at(&o, &spots, y, 0, None), Some(Drop::Gap { before: Some(id(&o, "Ear")), folder: None, y: spots[4].top }));
    }

    #[test]
    fn a_drop_on_a_folders_own_row_goes_into_it_except_at_its_very_top() {
        let (o, spots, f) = scene();
        assert_eq!(drop_at(&o, &spots, spots[1].top + 15.0, 0, None), Some(Drop::Into(f)));
        // The very top of the row is the gap above the folder (before its first object, out of every folder).
        assert_eq!(drop_at(&o, &spots, spots[1].top + 2.0, 0, None), Some(Drop::Gap { before: Some(id(&o, "Head")), folder: None, y: spots[1].top }));
    }

    #[test]
    fn a_folder_dragged_goes_into_another_but_never_into_itself() {
        let (mut o, _, f) = scene();
        let ids = vec![id(&o, "Ear"), id(&o, "Eye")];
        let g = o.group(&ids, "Ears").unwrap();
        let spots: Vec<Spot> = o.rows().into_iter().enumerate().map(|(k, row)| Spot { row, top: k as f32 * 29.0, bottom: k as f32 * 29.0 + 27.0 }).collect();
        // Rows: 0 Body, 1 Face, 2 Head, 3 Hat, 4 Ears, 5 Ear, 6 Eye. Dragging Ears over the middle of Face's row puts it inside Face.
        assert_eq!(drop_at(&o, &spots, spots[1].top + 15.0, 0, Some(g)), Some(Drop::Into(f)));
        // Over its own row, or a row inside it, it lands where it was.
        let home = Some(Drop::Gap { before: Some(id(&o, "Ear")), folder: None, y: spots[4].top });
        assert_eq!(drop_at(&o, &spots, spots[4].top + 15.0, 0, Some(g)), home);
        assert_eq!(drop_at(&o, &spots, spots[5].top + 3.0, 1, Some(g)), home);
    }

    /// Body, Face (Head, Hat, Ears (Ear, Eye)), Tail loose: the rows are 0 Body, 1 Face, 2 Head, 3 Hat, 4 Ears, 5 Ear, 6 Eye, 7 Tail.
    fn deep() -> (Objects, Vec<Spot>, u64, u64) {
        let mut o = Objects::new("Body");
        for n in ["Head", "Hat", "Ear", "Eye", "Tail"] {
            let id = o.blank(n.to_string(), None);
            o.list.push(id);
        }
        let ids: Vec<u64> = (1..5).map(|i| o.list[i].id).collect();
        let face = o.group(&ids, "Face").unwrap();
        let ears = o.group(&[o.list[3].id, o.list[4].id], "Ears").unwrap();
        let spots = o.rows().into_iter().enumerate().map(|(k, row)| Spot { row, top: k as f32 * 29.0, bottom: k as f32 * 29.0 + 27.0 }).collect();
        (o, spots, face, ears)
    }

    #[test]
    fn under_the_last_object_of_nested_folders_the_pointer_says_which_folder_is_meant() {
        let (o, spots, face, ears) = deep();
        let low = spots[6].top + 20.0;
        let tail = Some(id(&o, "Tail"));
        assert_eq!(drop_at(&o, &spots, low, 0, None), Some(Drop::Gap { before: tail, folder: None, y: spots[7].top }));
        assert_eq!(drop_at(&o, &spots, low, 1, None), Some(Drop::Gap { before: tail, folder: Some(face), y: spots[6].bottom }));
        assert_eq!(drop_at(&o, &spots, low, 2, None), Some(Drop::Gap { before: tail, folder: Some(ears), y: spots[6].bottom }));
        assert_eq!(drop_at(&o, &spots, low, 9, None), Some(Drop::Gap { before: tail, folder: Some(ears), y: spots[6].bottom }), "no deeper than the folders there are");
        // Between two objects of the inner folder, the pointer's place makes no difference.
        assert_eq!(drop_at(&o, &spots, spots[5].top + 20.0, 0, None), Some(Drop::Gap { before: Some(id(&o, "Eye")), folder: Some(ears), y: spots[6].top }));
    }

    #[test]
    fn a_drop_before_an_inner_folders_row_is_in_the_folder_around_it() {
        let (o, spots, face, _) = deep();
        let y = spots[4].top + 2.0;
        assert_eq!(drop_at(&o, &spots, y, 1, None), Some(Drop::Gap { before: Some(id(&o, "Ear")), folder: Some(face), y: spots[4].top }));
    }
}
