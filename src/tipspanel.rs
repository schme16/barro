//! The Tips and stamps panel: the library (`tips.rs`), dropping down from the bar along the top (in compact, the rail's flyout). Thumbnails you click to put a tip on the
//! brush in hand, a search box, groups, favourites, your own pictures and stamps (import, rename, move, delete), and the stamps the
//! Stamp brush lays, with a way to cut a new one from the model. It folds to its title and opens by itself when you pick the Stamp brush.
//! It draws and asks (`Act`); `app/tips.rs` does what is asked.

use crate::theme::Menus as _;
use crate::theme::ContextMenus as _;
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, channel};

use egui::{Align2, Area, Color32, Id, Order, Pos2, Rect, RichText, Sense, TextureHandle, TextureOptions, Vec2};

use crate::objpanel::chevron;
use crate::shape::{Stamp, TipId};
use crate::theme::{self, pal};
use crate::tips::{Category, Entry, Kind, Library, Source, generated};
use crate::vdm::Vdm;

const WIDTH: f32 = 248.0;
const TILE: f32 = 38.0;
const GAP: f32 = 4.0;
/// How many thumbnails are made in a frame, so opening the panel the first time doesn't hold a frame up.
const THUMBS_PER_FRAME: usize = 6;

/// What the panel asks the window to do.
#[derive(Debug, PartialEq)]
pub enum Act {
    /// Put this tip on the brush in hand (or, when `all` or it takes none, on every brush that takes one).
    UseTip(TipId, bool),
    /// Take the tip off (back to the round dab).
    NoTip(bool),
    /// Lay this stamp with the Stamp brush (the id in the library).
    UseStamp(String),
    ImportTip,
    ImportStamp,
    /// Start (or stop) picking a square of the model to keep as a stamp.
    CutStamp,
    ExportStamp(String),
}

/// What a worker read from a file.
pub enum Imported {
    Tip(Stamp, String),
    Stamp(Vdm, String),
    Nothing,
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Favourites,
    In(Category),
}

pub struct TipsPanel {
    pub folded: bool,
    pub over: bool,
    pub height: f32,
    pub lib: Library,
    pub kind: Kind,
    filter: Filter,
    search: String,
    /// A rename in progress: the id and what is typed so far.
    renaming: Option<(String, String)>,
    thumbs: HashMap<String, TextureHandle>,
    pending: Option<Receiver<Imported>>,
    /// Hung from the bar along the top (out of compact): where, and the panel isn't drawn at all while folded.
    pub place: Option<(Align2, Pos2)>,
    /// The last thing said, in the foot of the panel.
    pub note: Option<String>,
    /// How tall the body was last frame, to know when it needs to scroll.
    content: f32,
}

impl Default for TipsPanel {
    fn default() -> TipsPanel {
        TipsPanel::new(Library::load())
    }
}

impl TipsPanel {
    pub fn new(lib: Library) -> TipsPanel {
        TipsPanel { folded: true, over: false, height: 0.0, lib, kind: Kind::Tip, filter: Filter::All, search: String::new(), place: None, renaming: None, thumbs: HashMap::new(), pending: None, note: None, content: 0.0 }
    }

    /// Opens the panel on the stamps (the Stamp brush with none picked sends you here).
    pub fn show_stamps(&mut self) {
        self.folded = false;
        self.kind = Kind::Stamp;
        self.filter = Filter::All;
        self.search.clear();
    }

    pub fn show_tips(&mut self) {
        self.folded = false;
        self.kind = Kind::Tip;
    }

    /// Asks which picture or stamp to bring in, and reads it on a worker (the dialog and the reading both take longer than a frame).
    pub fn import(&mut self, kind: Kind, ctx: &egui::Context) {
        if self.pending.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = match kind {
                Kind::Tip => match crate::dialog::file().set_title("Bring in a picture for a tip").add_filter("Greyscale pictures (PNG, EXR, TIFF)", &["png", "exr", "tif", "tiff"]).pick_file() {
                    Some(path) => crate::tips::read_tip_file(&path).map_or_else(|e| Imported::Failed(format!("{e:#}")), |(s, n)| Imported::Tip(s, n)),
                    None => Imported::Nothing,
                },
                Kind::Stamp => match crate::dialog::file().set_title("Bring in a stamp").add_filter("Stamps (EXR with offsets in red, green and blue, or Barro's own)", &["exr", "bvdm"]).pick_file() {
                    Some(path) => crate::tips::read_stamp_file(&path).map_or_else(|e| Imported::Failed(format!("{e:#}")), |(v, n)| Imported::Stamp(v, n)),
                    None => Imported::Nothing,
                },
            };
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.pending = Some(rx);
        self.note = None;
    }

    /// Where an EXR for a stamp is wanted.
    pub fn export_stamp(&mut self, id: &str) -> Option<String> {
        let name = self.lib.get(id)?.name.clone();
        let data = match self.lib.stamp_data(id) {
            Ok(d) => d,
            Err(e) => return Some(format!("{e:#}")),
        };
        let picked = crate::dialog::file().set_title("Save the stamp as an EXR").set_file_name(format!("{name}.exr")).add_filter("EXR", &["exr"]).save_file()?;
        Some(match data.save_exr(&picked) {
            Ok(()) => format!("Saved {name} as {}", picked.display()),
            Err(e) => format!("{e:#}"),
        })
    }

    /// Picks up what a worker read: keeps it, and asks for it to be used.
    fn poll(&mut self) -> Vec<Act> {
        let Some(rx) = &self.pending else { return Vec::new() };
        let got = match rx.try_recv() {
            Ok(g) => g,
            Err(std::sync::mpsc::TryRecvError::Empty) => return Vec::new(),
            Err(_) => Imported::Nothing,
        };
        self.pending = None;
        match got {
            Imported::Tip(stamp, name) => match self.lib.add_tip(&stamp, &name) {
                Ok(id) => {
                    self.kind = Kind::Tip;
                    self.filter = Filter::In(Category::Mine);
                    self.note = Some(format!("Kept {name} in Mine"));
                    self.lib.get(&id).and_then(Entry::tip_id).map(|t| vec![Act::UseTip(t, false)]).unwrap_or_default()
                }
                Err(e) => {
                    self.note = Some(format!("{e:#}"));
                    Vec::new()
                }
            },
            Imported::Stamp(vdm, name) => match self.lib.add_stamp(&vdm, &name) {
                Ok(id) => {
                    self.kind = Kind::Stamp;
                    self.filter = Filter::In(Category::Mine);
                    self.note = Some(format!("Kept {name} in Mine"));
                    vec![Act::UseStamp(id)]
                }
                Err(e) => {
                    self.note = Some(format!("{e:#}"));
                    Vec::new()
                }
            },
            Imported::Nothing => Vec::new(),
            Imported::Failed(why) => {
                self.note = Some(why);
                Vec::new()
            }
        }
    }

    /// The picture of an entry for its tile, made the first time it is wanted.
    fn thumb(&mut self, ctx: &egui::Context, e: &Entry, budget: &mut usize) -> Option<egui::TextureId> {
        if let Some(t) = self.thumbs.get(&e.id) {
            return Some(t.id());
        }
        if *budget == 0 {
            ctx.request_repaint();
            return None;
        }
        *budget -= 1;
        let n = 48;
        let grey: Option<Vec<u8>> = match &e.source {
            Source::Made(m) => Some(m.stamp().thumb(n)),
            Source::Gen(g) => generated(g).map(|g| g.stamp().thumb(n)),
            Source::MadeStamp(s) => Some(Vdm::made(*s).thumb(n)),
            Source::File(p) => match e.kind {
                Kind::Tip => Stamp::load(p).ok().map(|s| s.thumb(n)),
                Kind::Stamp => Vdm::load(p).ok().map(|v| v.thumb(n)),
            },
        };
        // A file that can't be read gets a blank tile that says so (and isn't tried again every frame).
        let grey = grey.unwrap_or_else(|| vec![40; n * n]);
        let tex = ctx.load_texture(format!("tip {}", e.id), egui::ColorImage::from_gray([n, n], &grey), TextureOptions::LINEAR);
        let id = tex.id();
        self.thumbs.insert(e.id.clone(), tex);
        Some(id)
    }

    /// The panel. `lift` is how far up from the bottom the stack above it reaches; `picked` is the id of the tip on the brush in hand, `stamp` the one the Stamp brush lays,
    /// `tool_takes` whether the brush in hand takes a tip, and `cutting` whether a square of the model is being picked.
    pub fn show(&mut self, ctx: &egui::Context, vp: Rect, lift: f32, picked: Option<&TipId>, brush: &str, tool_takes: bool, cutting: bool) -> Vec<Act> {
        let mut out = self.poll();
        if self.place.is_some() && self.folded {
            self.over = false;
            self.height = 0.0;
            return out;
        }
        let folded = self.folded;
        let room = (vp.height() - lift - 150.0).max(170.0);
        let (pivot, at) = self.place.unwrap_or_else(|| crate::layout::dock(ctx).stack_pos(vp, lift));
        let summary = self.summary(picked);
        let resp = Area::new(Id::NULL.with("tips panel")).order(Order::Foreground).pivot(pivot).fixed_pos(at).show(ctx, |ui| {
            theme::panel_frame().show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(GAP, 3.0);
                ui.set_width(WIDTH);
                let (head, r) = ui.allocate_exact_size(Vec2::new(WIDTH, 26.0), Sense::click());
                let r = r
                    .on_hover_text(if folded { "Tips and stamps: a library of pictures for the brush to stamp, and stamps that lay a whole horn, ear or boss. Open it" } else { "Fold the library away" })
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                let p = ui.painter();
                if folded {
                    let chip = head.shrink2(Vec2::new(0.0, 1.0));
                    p.rect_filled(chip, 6.0, if r.hovered() { pal().accent_hover } else { pal().accent });
                    p.with_clip_rect(chip.shrink2(Vec2::new(8.0, 0.0))).text(chip.left_center() + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER, format!("Tips and stamps  ({summary})"), theme::medium(13.0), pal().on_accent);
                } else {
                    if r.hovered() {
                        p.rect_filled(head, 6.0, pal().hover);
                    }
                    p.text(head.left_center() + Vec2::new(6.0, 0.0), Align2::LEFT_CENTER, "TIPS AND STAMPS", theme::semibold(10.5), pal().text_2);
                }
                chevron(p, head.right_center() - Vec2::new(12.0, 0.0), folded, if folded { pal().on_accent } else { pal().text_2 });
                if r.clicked() {
                    self.folded = !self.folded;
                }
                if folded {
                    return;
                }
                if self.content > room {
                    egui::ScrollArea::vertical().max_height(room).auto_shrink([false, true]).show(ui, |ui| self.body(ui, ctx, picked, brush, tool_takes, cutting, &mut out));
                } else {
                    self.body(ui, ctx, picked, brush, tool_takes, cutting, &mut out);
                }
            });
        });
        let rect = resp.response.rect;
        self.height = rect.height();
        self.over = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| rect.contains(p));
        out
    }

    /// The folded panel's one line.
    pub fn summary(&self, picked: Option<&TipId>) -> String {
        match self.kind {
            Kind::Tip => picked.map_or_else(|| "round".to_string(), TipId::name),
            Kind::Stamp => self.lib.stamp.as_deref().and_then(|id| self.lib.get(id)).map_or_else(|| "no stamp".to_string(), |e| e.name.clone()),
        }
    }

    fn body(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, picked: Option<&TipId>, brush: &str, tool_takes: bool, cutting: bool, out: &mut Vec<Act>) {
        let top = ui.cursor().top();
        // Smaller rows than the window's (these are chips and tiles, not the big targets of a pen's tip).
        ui.spacing_mut().interact_size.y = 22.0;
        ui.spacing_mut().button_padding = Vec2::new(6.0, 2.0);
        // Tips or stamps.
        ui.horizontal(|ui| {
            for (k, name, tip) in [(Kind::Tip, "Tips", "Pictures a brush stamps in place of its round dab: pores, cracks, scales and more"), (Kind::Stamp, "Stamps", "Whole shapes the Stamp brush lays, sideways as well as up: horns, ears, bosses")] {
                if ui.selectable_label(self.kind == k, name).on_hover_text(tip).clicked() && self.kind != k {
                    self.kind = k;
                    self.filter = Filter::All;
                }
            }
            ui.add(egui::TextEdit::singleline(&mut self.search).hint_text(if self.kind == Kind::Tip { "Search tips" } else { "Search stamps" }).desired_width(f32::INFINITY)).on_hover_text("A word or two: skin, stone, cloth, metal, scales, rivets, timber...");
        });
        // Groups.
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let chip = |ui: &mut egui::Ui, f: Filter, name: &str, enough: bool, tip: &str, now: &mut Filter| {
                let r = ui.add_enabled(enough, egui::Button::selectable(*now == f, RichText::new(name).font(theme::medium(11.5)))).on_hover_text(tip);
                if r.clicked() {
                    *now = f;
                }
            };
            let mut now = self.filter;
            chip(ui, Filter::All, "All", true, "Everything", &mut now);
            let favs = self.lib.entries.iter().any(|e| e.kind == self.kind && self.lib.favourites.contains(&e.id));
            chip(ui, Filter::Favourites, "Favourites", favs, if favs { "The ones you've starred" } else { "Nothing starred yet. Hover a tile and click its star" }, &mut now);
            for c in Category::ALL {
                // Every group is always there (so the panel holds its shape): one with nothing in it is greyed and says why.
                let has = self.lib.entries.iter().any(|e| e.kind == self.kind && e.category == c);
                let what = if self.kind == Kind::Tip { "tips" } else { "stamps" };
                let why = if has { c.name().to_string() } else if c == Category::Mine { "Yours go here: bring in a picture or a stamp, or cut a stamp from the model".to_string() } else { format!("No {what} in {} yet: the stamps made in code are all in Shapes", c.name()) };
                chip(ui, Filter::In(c), c.name(), has, &why, &mut now);
            }
            self.filter = now;
        });
        // A rename in progress.
        if let Some((id, text)) = &mut self.renaming {
            let mut done = None;
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(text).desired_width(WIDTH - 90.0));
                r.request_focus();
                if ui.button("Rename").clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                    done = Some(true);
                }
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    done = Some(false);
                }
            });
            match done {
                Some(true) => {
                    let (id, text) = (id.clone(), text.clone());
                    self.renaming = None;
                    match self.lib.rename(&id, &text) {
                        Ok(new_id) => {
                            self.thumbs.remove(&id);
                            if self.kind == Kind::Stamp && self.lib.stamp.as_deref() == Some(new_id.as_str()) {
                                out.push(Act::UseStamp(new_id));
                            }
                        }
                        Err(e) => self.note = Some(format!("{e:#}")),
                    }
                }
                Some(false) => self.renaming = None,
                None => {}
            }
        }
        // The tiles.
        let shown: Vec<Entry> = self.lib.shown(self.kind, match self.filter { Filter::In(c) => Some(c), _ => None }, self.filter == Filter::Favourites, &self.search).into_iter().cloned().collect();
        let per_row = ((WIDTH + GAP) / (TILE + GAP)).floor().max(1.0) as usize;
        let mut budget = THUMBS_PER_FRAME;
        // Always five rows tall, so the panel (and everything above it) holds still while you search or change group.
        let rows_h = 5.0 * (TILE + GAP);
        egui::ScrollArea::vertical().id_salt("tip tiles").max_height(rows_h).auto_shrink([false, false]).show(ui, |ui| {
            ui.set_min_height(rows_h);
            if shown.is_empty() {
                let words = if !self.search.trim().is_empty() { format!("Nothing is called or about \"{}\". Try one word: skin, stone, cloth, metal, scales.", self.search.trim()) } else if self.filter == Filter::Favourites { "Nothing starred yet. Hover a tile and click its star.".to_string() } else if self.kind == Kind::Stamp { "No stamps here yet. Cut one from the model with the button below, or bring in an EXR.".to_string() } else { "Nothing here yet. Bring in a greyscale picture with the button below.".to_string() };
                ui.label(RichText::new(words).font(theme::medium(11.5)).color(pal().text_3));
            }
            for row in shown.chunks(per_row) {
                ui.horizontal(|ui| {
                    for e in row {
                        self.tile(ctx, ui, e, picked, &mut budget, out);
                    }
                });
            }
        });
        // Where it stands.
        let line = match self.kind {
            Kind::Tip => {
                let on = picked.map_or_else(|| "a round dab".to_string(), TipId::name);
                if tool_takes { format!("{brush} stamps {on}. Shift+click puts a tip on every brush that takes one.") } else { format!("{brush} has no tip, so a click puts it on every brush that takes one ({on} now on Draw).") }
            }
            Kind::Stamp => match self.lib.stamp.as_deref().and_then(|id| self.lib.get(id)) {
                Some(e) => format!("The Stamp brush lays {}. Press for one at the ring's size, or drag out from its middle to size and turn it.", e.name),
                None => "Pick a stamp, then press on the model with the Stamp brush.".to_string(),
            },
        };
        // Three lines of room whatever it says, so the panel doesn't jump when the words change length.
        ui.allocate_ui(Vec2::new(WIDTH, 42.0), |ui| {
            ui.set_min_size(Vec2::new(WIDTH, 42.0));
            ui.label(RichText::new(line).font(theme::medium(11.0)).color(pal().text_3));
        });
        if let Some(note) = &self.note {
            ui.label(RichText::new(note).font(theme::medium(11.0)).color(pal().warn));
        }
        // Buttons.
        ui.horizontal_wrapped(|ui| {
            let busy = self.pending.is_some();
            match self.kind {
                Kind::Tip => {
                    if ui.add_enabled(!busy, egui::Button::new("Bring in a picture...")).on_hover_text("A greyscale PNG, EXR or TIFF (16-bit and float keep their steps). White lays or takes the full amount, black leaves the clay alone. It is kept in Mine").clicked() {
                        out.push(Act::ImportTip);
                    }
                    if ui.button("Round (no tip)").on_hover_text("Back to the round dab and its falloff").clicked() {
                        out.push(Act::NoTip(ui.input(|i| i.modifiers.shift)));
                    }
                }
                Kind::Stamp => {
                    let r = ui.add(egui::Button::selectable(cutting, "Cut from the model")).on_hover_text("Click a square of the model (the size of the brush ring) to keep what stands out of it as a stamp: make a horn, an ear or a nose once and stamp it again. Esc stops");
                    if r.clicked() {
                        out.push(Act::CutStamp);
                    }
                    if ui.add_enabled(!busy, egui::Button::new("Bring in...")).on_hover_text("An EXR with the offsets in red (along), green (towards the top) and blue (out of the surface), or a Barro stamp file").clicked() {
                        out.push(Act::ImportStamp);
                    }
                }
            }
        });
        self.content = ui.min_rect().bottom() - top;
    }

    fn tile(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, e: &Entry, picked: Option<&TipId>, budget: &mut usize, out: &mut Vec<Act>) {
        let (rect, r) = ui.allocate_exact_size(Vec2::splat(TILE), Sense::click());
        let on = match e.kind {
            Kind::Tip => e.tip_id().as_ref() == picked && picked.is_some(),
            Kind::Stamp => self.lib.stamp.as_deref() == Some(e.id.as_str()),
        };
        let fav = self.lib.favourites.contains(&e.id);
        let tip = format!("{}\n{}", e.name, e.about);
        let r = r.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand);
        let tex = self.thumb(ctx, e, budget);
        let p = ui.painter();
        p.rect_filled(rect, 6.0, pal().well);
        if let Some(tex) = tex {
            p.image(tex, rect.shrink(2.0), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), if on { Color32::WHITE } else { Color32::from_gray(225) });
        }
        if on {
            p.rect_stroke(rect, 6.0, egui::Stroke::new(2.0, pal().accent), egui::StrokeKind::Inside);
        } else if r.hovered() {
            p.rect_stroke(rect, 6.0, egui::Stroke::new(1.0, pal().selected_line), egui::StrokeKind::Inside);
        }
        // The star: always there once it is on, and on hover otherwise.
        let star = Rect::from_min_size(rect.right_top() + Vec2::new(-16.0, 1.0), Vec2::splat(15.0));
        let star_hot = ui.rect_contains_pointer(star) && r.hovered();
        if fav || r.hovered() {
            let col = if fav { Color32::from_rgb(232, 190, 80) } else if star_hot { pal().text } else { pal().text_3 };
            p.text(star.center(), Align2::CENTER_CENTER, if fav { "\u{2605}" } else { "\u{2606}" }, theme::medium(13.0), col);
        }
        if r.clicked() {
            if star_hot {
                self.lib.toggle_favourite(&e.id);
            } else {
                let shift = ui.input(|i| i.modifiers.shift);
                match e.kind {
                    Kind::Tip => {
                        if let Some(t) = e.tip_id() {
                            out.push(Act::UseTip(t, shift));
                        }
                    }
                    Kind::Stamp => {
                        self.lib.select_stamp(Some(e.id.clone()));
                        out.push(Act::UseStamp(e.id.clone()));
                    }
                }
            }
        }
        let id = e.id.clone();
        r.context_menu_padded(|ui| {
            if ui.button(if fav { "Take off favourites" } else { "Favourite" }).clicked() {
                self.lib.toggle_favourite(&id);
                ui.close();
            }
            if e.is_yours() {
                ui.menu("Move to", |ui| {
                    for c in Category::ALL {
                        if ui.selectable_label(e.category == c, c.name()).clicked() {
                            self.lib.set_category(&id, c);
                            ui.close();
                        }
                    }
                });
                if ui.button("Rename...").clicked() {
                    self.renaming = Some((id.clone(), e.name.clone()));
                    ui.close();
                }
                if ui.button("Delete").on_hover_text("Takes its file out of your library").clicked() {
                    match self.lib.remove(&id) {
                        Ok(()) => {
                            self.thumbs.remove(&id);
                            self.note = Some(format!("Deleted {}", e.name));
                        }
                        Err(err) => self.note = Some(format!("{err:#}")),
                    }
                    ui.close();
                }
            } else {
                ui.add_enabled(false, egui::Button::new("Move, rename, delete")).on_disabled_hover_text("This one is made in code, so it is always here. Yours (brought in or cut from the model) can be moved, renamed and deleted");
            }
            if e.kind == Kind::Stamp && ui.button("Save as EXR...").on_hover_text("For other programs to read: red along, green towards the top, blue out of the surface").clicked() {
                out.push(Act::ExportStamp(id.clone()));
                ui.close();
            }
        });
    }
}
