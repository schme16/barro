//! The window where keys and navigation are changed, and the small first-run choice of how to move about.
//!
//! The window lists every action in the key table (`keymap.rs`) with its key and its pen button, searchable by what you'd call
//! it, and changes one by listening: click a key, press the new one. A key another action has isn't given away
//! quietly: the row says whose it is and offers to swap. Only the page and its words are here; what a key does and how a
//! drag moves the view are in `keymap.rs` and `navpreset.rs`.

use crate::keymap::{Action, Chord, Def, GROUPS, Input, KeyMap, Kind, Mods, PenButton, Refusal};
use crate::navpreset::Preset;
use crate::theme::{self, pal};
use egui::{Align2, Pos2, Rect, RichText, Sense, Stroke, Vec2};

/// Which cell of a row is listening.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Column {
    Key,
    Pen,
}

/// A press that another action has, waiting to hear whether to swap.
#[derive(Clone, Copy)]
struct Pending {
    action: Action,
    input: Input,
    other: Action,
}

/// The window's state.
#[derive(Default)]
pub struct Panel {
    pub open: bool,
    search: String,
    capture: Option<(Action, Column)>,
    /// The last key (a pad key or a pen button) heard as the frame began, for a row that is listening.
    heard: Option<Input>,
    pending: Option<Pending>,
    /// What the last change said, for the line at the foot.
    note: Option<String>,
    /// The button for the quick menu's places was pressed (the app opens that window).
    pub wants_quick: bool,
}

impl Panel {
    /// Whether a row is waiting for a key, so the shortcuts stand aside.
    pub fn listening(&self) -> bool {
        self.open && self.capture.is_some()
    }

    /// Notes the pad keys and pen buttons pressed this frame, for a row that is listening to take.
    pub fn hear(&mut self, pad: &[(u8, Mods)], pen: &[PenButton]) {
        if !self.listening() {
            self.heard = None;
            return;
        }
        if let Some((p, m)) = pad.last() {
            self.heard = Some(Input::Key(Chord::pad(*p, *m)));
        }
        if let Some(b) = pen.last() {
            self.heard = Some(Input::Pen(*b));
        }
    }

    /// What a listening row heard this frame: a key from egui's events (Escape stops listening), or what `hear` kept.
    fn poll(&mut self, ctx: &egui::Context, column: Column) -> Option<Input> {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.capture = None;
            self.heard = None;
            return None;
        }
        if let Some(h) = self.heard.take() {
            return match (column, h) {
                (Column::Key, Input::Key(_)) | (Column::Pen, Input::Pen(_)) => Some(h),
                _ => None,
            };
        }
        if column == Column::Key {
            return ctx.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } => Some(Input::Key(Chord::with(*key, Mods::of(modifiers)))),
                    _ => None,
                })
            });
        }
        None
    }

    /// The window. Returns true when something changed that is to be saved.
    pub fn show(&mut self, ctx: &egui::Context, keys: &mut KeyMap, pen_name: Option<&str>, quick: &[String]) -> bool {
        if !self.open {
            self.capture = None;
            self.pending = None;
            return false;
        }
        let mut changed = false;
        let mut open = true;
        egui::Window::new("Keys and navigation").open(&mut open).collapsible(false).default_size([760.0, 700.0]).default_pos([230.0, 64.0]).show(ctx, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            ui.label(RichText::new("How you move about").font(theme::semibold(14.0)).color(pal().text));
            ui.horizontal(|ui| {
                for p in Preset::ALL {
                    if chip(ui, p, keys.preset == Some(p)) {
                        keys.set_preset(p);
                        changed = true;
                        self.note = Some(format!("Moving about the {} way, and the pen buttons set to suit it.", p.name()));
                    }
                }
            });
            let shown = keys.preset.unwrap_or(Preset::Barro);
            ui.label(RichText::new(shown.about()).font(theme::medium(11.5)).color(pal().text_2));
            egui::Grid::new("how").num_columns(4).spacing([14.0, 2.0]).show(ui, |ui| {
                for (n, (what, how)) in shown.how().into_iter().enumerate() {
                    ui.label(RichText::new(what).font(theme::mono(10.5)).color(pal().text_3));
                    ui.label(RichText::new(how).font(theme::medium(11.5)).color(pal().text));
                    if n % 2 == 1 {
                        ui.end_row();
                    }
                }
            });
            ui.add_space(4.0);
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(RichText::new("Every key").font(theme::semibold(14.0)).color(pal().text));
                ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("Search: brush, undo, hide, Ctrl+Z...").desired_width(240.0));
                if ui.add_enabled(keys.any_changed(), egui::Button::new("Reset all")).on_hover_text("Puts every key and pen button back the way Barro comes").clicked() {
                    keys.reset_all();
                    self.capture = None;
                    self.pending = None;
                    changed = true;
                    self.note = Some("Every key is back as it came.".to_string());
                }
            });
            ui.label(RichText::new(match pen_name {
                Some(name) => format!("Click a key, then press the new one (Escape stops). Click a pen button cell and press a button on {name}; a tablet's own keys work the same way, and if they send keystrokes, press them in the key cell."),
                None => "Click a key, then press the new one (Escape stops). The pen button cells take the buttons on your pen and the keys on your tablet once a pen is found.".to_string(),
            }).font(theme::medium(11.5)).color(pal().text_3));
            let height = (ui.available_height() - 52.0).max(160.0);
            egui::ScrollArea::vertical().max_height(height).auto_shrink([false, false]).show(ui, |ui| {
                let query = self.search.trim().to_lowercase();
                let mut any = false;
                for g in GROUPS {
                    let rows: Vec<&Def> = crate::keymap::defs().iter().filter(|d| d.group == g && !matches!(d.action, crate::keymap::Action::Tool(t) if !t.in_window()) && matches(d, &query, keys)).collect();
                    if rows.is_empty() {
                        continue;
                    }
                    any = true;
                    ui.add_space(6.0);
                    ui.label(RichText::new(g).font(theme::medium(12.0)).color(pal().text_3));
                    for d in rows {
                        changed |= self.row(ui, ctx, keys, d);
                    }
                }
                if !any {
                    ui.add_space(12.0);
                    ui.label(RichText::new(format!("Nothing is called \u{201c}{}\u{201d}. Try a plainer word, like brush, mask, view or save.", self.search.trim())).color(pal().text_2));
                }
                if query_allows_quick(&self.search) {
                    ui.add_space(8.0);
                    ui.label(RichText::new("Quick menu places").font(theme::medium(12.0)).color(pal().text_3));
                    ui.label(RichText::new(format!("Twelve places round the pen, from the top clockwise: {}.", quick.join(", "))).font(theme::medium(11.5)).color(pal().text_2));
                    if ui.add(egui::Button::new("Choose what is on it").fill(pal().raised)).on_hover_text("Twelve places: brushes, size, strength, undo, mask, symmetry").clicked() {
                        self.wants_quick = true;
                    }
                }
                ui.add_space(10.0);
                ui.label(RichText::new("These always do the same").font(theme::medium(12.0)).color(pal().text_3));
                for (key, what) in crate::keymap::FIXED {
                    ui.horizontal(|ui| {
                        ui.allocate_ui_with_layout(Vec2::new(150.0, 18.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.set_min_width(150.0);
                            ui.label(RichText::new(key).font(theme::mono(11.5)).color(pal().text_2));
                        });
                        ui.label(RichText::new(what).font(theme::medium(11.5)).color(pal().text_3));
                    });
                }
            });
            if let Some(note) = &self.note {
                ui.label(RichText::new(note).font(theme::medium(11.5)).color(pal().text_2));
            }
        });
        if !open {
            self.open = false;
        }
        changed
    }

    /// One action: its name, its key and pen button cells, and a reset when you've changed it.
    fn row(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, keys: &mut KeyMap, d: &Def) -> bool {
        let mut changed = false;
        let bind = keys.bind(d.action);
        ui.horizontal(|ui| {
            let name = ui.allocate_ui_with_layout(Vec2::new(268.0, 22.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_min_size(Vec2::new(268.0, 22.0));
                ui.add(egui::Label::new(RichText::new(&d.name).font(theme::medium(12.5)).color(pal().text)).truncate().sense(Sense::hover()))
            });
            name.inner.on_hover_text(format!("{}{}", d.about, if d.kind == Kind::Hold { ". It is held down, not pressed" } else { "" }));
            for column in [Column::Key, Column::Pen] {
                let listening = self.capture == Some((d.action, column));
                let text = if listening {
                    if column == Column::Key { "Press a key...".to_string() } else { "Press a button...".to_string() }
                } else if column == Column::Key {
                    if bind.keys.is_empty() { "none".to_string() } else { bind.keys.iter().map(Chord::label).collect::<Vec<_>>().join(" or ") }
                } else if bind.pen.is_empty() {
                    "none".to_string()
                } else {
                    bind.pen.iter().map(PenButton::label).collect::<Vec<_>>().join(", ")
                };
                let empty = !listening && (if column == Column::Key { bind.keys.is_empty() } else { bind.pen.is_empty() });
                let colour = if listening { pal().on_accent } else if empty { pal().text_3 } else { pal().text };
                let mut button = egui::Button::new(RichText::new(text).font(theme::mono(11.5)).color(colour)).min_size(Vec2::new(if column == Column::Key { 150.0 } else { 118.0 }, 22.0)).fill(pal().well).stroke(Stroke::new(1.0, pal().panel_line));
                if listening {
                    button = button.fill(pal().accent);
                }
                let tip = if column == Column::Key { "Click, then press the key you want. Click again to stop" } else { "Click, then press a button on the pen or a key on the tablet. Click again to stop" };
                let r = ui.add(button).on_hover_text(tip);
                if r.secondary_clicked() || r.middle_clicked() {
                    keys.clear(d.action, column == Column::Pen);
                    changed = true;
                } else if r.clicked() {
                    self.capture = if listening { None } else { Some((d.action, column)) };
                    self.pending = None;
                    self.heard = None;
                }
            }
            if keys.is_changed(d.action) && ui.small_button("Reset").on_hover_text("Puts this one back the way Barro comes. Right click a key to take it off").clicked() {
                keys.reset(d.action);
                changed = true;
                self.note = Some(format!("{} is back as it came.", d.name));
            }
        });
        // What the listening cell heard.
        if let Some((action, column)) = self.capture.filter(|(a, _)| *a == d.action)
            && let Some(input) = self.poll(ctx, column)
        {
            match keys.check(action, input) {
                Ok(()) => {
                    let _ = keys.assign(action, input);
                    self.capture = None;
                    changed = true;
                    self.note = Some(format!("{} is now {}.", d.name, input_label(input)));
                }
                Err(Refusal::Taken(other)) => {
                    self.pending = Some(Pending { action, input, other });
                    self.capture = None;
                }
                Err(Refusal::Reserved(why)) => {
                    self.note = Some(format!("{} can't be used: {why}.", input_label(input)));
                    self.capture = None;
                }
                Err(Refusal::NotHeldable) => {
                    self.note = Some(format!("{} is held down, and a number pad key can't be held here. Pick another key.", d.name));
                    self.capture = None;
                }
            }
        }
        if let Some(p) = self.pending.filter(|p| p.action == d.action) {
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.label(RichText::new(format!("{} already does \u{201c}{}\u{201d}.", input_label(p.input), p.other.name())).color(pal().warn).font(theme::medium(12.0)));
                if ui.add(egui::Button::new(format!("Swap: {} gets {}", short(p.other.def()), swap_gives(keys, p))).fill(pal().raised)).on_hover_text("Both keep a key, so nothing is left without one").clicked() {
                    if keys.swap(p.action, p.input).is_ok() {
                        changed = true;
                        self.note = Some(format!("{} and {} swapped.", d.name, p.other.name()));
                    }
                    self.pending = None;
                }
                if ui.add(egui::Button::new("Leave it").fill(pal().raised)).clicked() {
                    self.pending = None;
                    self.note = Some(format!("{} stays as it was.", d.name));
                }
            });
        }
        changed
    }
}

/// Whether the search leaves the quick menu's places in (they aren't keys, so a search for a key leaves them out, and "quick" or "places" brings them).
fn query_allows_quick(search: &str) -> bool {
    let q = search.trim().to_lowercase();
    q.is_empty() || ["quick", "menu", "places", "ring", "radial"].iter().any(|w| w.starts_with(q.split_whitespace().next().unwrap_or("")))
}

/// A name short enough for a button.
fn short(d: &Def) -> String {
    let n = &d.name;
    if n.chars().count() <= 22 { n.clone() } else { format!("{}...", n.chars().take(20).collect::<String>().trim_end()) }
}

/// What the other action would be given by a swap, as words.
fn swap_gives(keys: &KeyMap, p: Pending) -> String {
    let mine = keys.bind(p.action);
    match p.input {
        Input::Key(_) => mine.keys.first().map(Chord::label).unwrap_or_else(|| "no key".to_string()),
        Input::Pen(_) => mine.pen.first().map(PenButton::label).unwrap_or_else(|| "no button".to_string()),
    }
}

fn input_label(i: Input) -> String {
    match i {
        Input::Key(c) => c.label(),
        Input::Pen(p) => p.label(),
    }
}

/// Whether a row answers the search: every word of it begins a word in the action's name, group, id, words, line about it or key (so "pen" finds the pen buttons and not Open).
fn matches(d: &Def, query: &str, keys: &KeyMap) -> bool {
    if query.is_empty() {
        return true;
    }
    let bind = keys.bind(d.action);
    let hay = format!("{} {} {} {} {} {}", d.name, d.group, d.id, d.about, d.words, bind.keys.iter().map(Chord::label).chain(bind.pen.iter().map(PenButton::label)).collect::<Vec<_>>().join(" ")).to_lowercase();
    let tokens: Vec<&str> = hay.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).collect();
    query.split(|c: char| c.is_whitespace() || c == '+').filter(|w| !w.is_empty()).all(|w| tokens.iter().any(|t| t.starts_with(w)))
}

/// The first-run choice: a strip along the foot of the view, which leaves the model in sight and never blocks a click on it.
/// Returns the preset picked.
pub fn chooser(ctx: &egui::Context) -> Option<Preset> {
    let mut picked = None;
    egui::Area::new(egui::Id::NULL.with("first run: how do you move about")).order(egui::Order::Foreground).anchor(Align2::CENTER_BOTTOM, [0.0, -44.0]).show(ctx, |ui| {
        theme::panel_frame().inner_margin(egui::Margin::same(14)).show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(10.0, 6.0);
            ui.label(RichText::new("How do you like to move about the model?").font(theme::semibold(15.0)).color(pal().text));
            ui.label(RichText::new("Pick the program you know. You can change it, and any key, in File > Keys and navigation (F1).").font(theme::medium(12.0)).color(pal().text_2));
            ui.add_space(2.0);
            ui.horizontal_top(|ui| {
                for p in Preset::ALL {
                    if card(ui, p, false, Vec2::new(214.0, 236.0)) {
                        picked = Some(p);
                    }
                }
            });
        });
    });
    picked
}

/// One preset as a small button with its picture, for the window. True when it is clicked.
fn chip(ui: &mut egui::Ui, preset: Preset, on: bool) -> bool {
    let (rect, r) = ui.allocate_exact_size(Vec2::new(150.0, 36.0), Sense::click());
    let r = r.on_hover_text(preset.about()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let p = ui.painter();
    let fill = if on { pal().accent_soft_bg } else if r.hovered() { pal().hover } else { pal().raised };
    p.rect_filled(rect, 8.0, fill);
    p.rect_stroke(rect, 8.0, Stroke::new(if on { 1.5 } else { 1.0 }, if on { pal().accent } else { pal().panel_line }), egui::StrokeKind::Inside);
    glyph(p, Rect::from_min_size(rect.min + Vec2::new(6.0, 4.0), Vec2::splat(28.0)), preset);
    p.text(rect.min + Vec2::new(44.0, 18.0), Align2::LEFT_CENTER, preset.name(), theme::semibold(13.0), pal().text);
    r.clicked()
}

/// One preset as a card with a small picture of how it turns the view. True when it is clicked.
fn card(ui: &mut egui::Ui, preset: Preset, on: bool, size: Vec2) -> bool {
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
    let p = ui.painter();
    let fill = if on { pal().accent_soft_bg } else if r.hovered() { pal().hover } else { pal().raised };
    p.rect_filled(rect, 10.0, fill);
    p.rect_stroke(rect, 10.0, Stroke::new(if on { 1.5 } else { 1.0 }, if on { pal().accent } else { pal().panel_line }), egui::StrokeKind::Inside);
    glyph(p, Rect::from_min_size(rect.min + Vec2::new(10.0, 10.0), Vec2::new(46.0, 46.0)), preset);
    p.text(rect.min + Vec2::new(64.0, 14.0), Align2::LEFT_TOP, preset.name(), theme::semibold(14.0), pal().text);
    p.text(rect.min + Vec2::new(64.0, 34.0), Align2::LEFT_TOP, if on { "In use" } else { "" }, theme::medium(11.0), pal().accent);
    let galley = p.layout(preset.about().to_string(), theme::medium(11.0), pal().text_2, size.x - 20.0);
    let below = rect.min + Vec2::new(10.0, 62.0);
    let h = galley.size().y;
    p.galley(below, galley, pal().text_2);
    let mut y = below.y + h + 6.0;
    for (what, how) in preset.how() {
        p.text(Pos2::new(rect.min.x + 10.0, y), Align2::LEFT_TOP, what, theme::mono(10.0), pal().text_3);
        let g = p.layout(how.to_string(), theme::medium(10.5), pal().text, size.x - 64.0);
        let gh = g.size().y;
        p.galley(Pos2::new(rect.min.x + 54.0, y), g, pal().text);
        y += gh.max(13.0) + 2.0;
        if y > rect.max.y - 10.0 {
            break;
        }
    }
    r.clicked()
}

/// A small picture of the gesture: a mouse with the button that turns lit, a dotted patch of empty space, or fingers.
fn glyph(p: &egui::Painter, area: Rect, preset: Preset) {
    let lit = pal().accent;
    // Drawn for 46 points, scaled to the room it is given.
    let k = area.height() / 46.0;
    let line = Stroke::new(1.3 * k.max(0.8), pal().text_2);
    let c = area.center();
    match preset {
        Preset::Barro | Preset::Blender => {
            let body = Rect::from_center_size(c, Vec2::new(26.0, 40.0) * k);
            p.rect_stroke(body, 12.0 * k, line, egui::StrokeKind::Inside);
            let top = body.min.y + 16.0 * k;
            p.line_segment([Pos2::new(body.min.x, top), Pos2::new(body.max.x, top)], line);
            p.line_segment([Pos2::new(c.x - 4.0 * k, body.min.y), Pos2::new(c.x - 4.0 * k, top)], line);
            p.line_segment([Pos2::new(c.x + 4.0 * k, body.min.y), Pos2::new(c.x + 4.0 * k, top)], line);
            // Barro turns on the right button, Blender on the wheel.
            let part = if preset == Preset::Barro {
                Rect::from_min_max(Pos2::new(c.x + 4.5 * k, body.min.y + 1.5 * k), Pos2::new(body.max.x - 1.5 * k, top - 0.5 * k))
            } else {
                Rect::from_min_max(Pos2::new(c.x - 3.5 * k, body.min.y + 1.5 * k), Pos2::new(c.x + 3.5 * k, top - 0.5 * k))
            };
            p.rect_filled(part, 3.0 * k, lit);
        }
        Preset::ZBrush => {
            let patch = Rect::from_center_size(c, Vec2::splat(40.0 * k));
            let dash = Stroke::new(1.3 * k.max(0.8), pal().text_3);
            for s in egui::Shape::dashed_line(&[patch.left_top(), patch.right_top(), patch.right_bottom(), patch.left_bottom(), patch.left_top()], dash, 4.0 * k, 3.0 * k) {
                p.add(s);
            }
            p.arrow(c + Vec2::new(-10.0, 8.0) * k, Vec2::new(18.0, -14.0) * k, Stroke::new(2.0 * k.max(0.8), lit));
        }
        Preset::Nomad => {
            p.line_segment([c + Vec2::new(-9.0, 6.0) * k, c + Vec2::new(9.0, -6.0) * k], line);
            for d in [Vec2::new(-9.0, 6.0), Vec2::new(9.0, -6.0)] {
                p.circle_filled(c + d * k, 7.0 * k, lit);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def_of(action: Action) -> &'static Def {
        crate::keymap::def(action)
    }

    #[test]
    fn search_finds_what_a_person_would_call_it() {
        let keys = KeyMap::default();
        // The plain words people use, each of which has to find the action it is for.
        for (said, action) in [
            ("undo", Action::Undo),
            ("symmetry", Action::MirrorX),
            ("unhide", Action::ShowAll),
            ("shortcuts", Action::Keys),
            ("pressure", Action::Adjust),
            ("front", Action::ViewFront),
            ("ctrl z", Action::Undo),
            ("brush clay", Action::Tool(crate::brush::Tool::Clay)),
            ("pen button", Action::NavOrbit),
            ("skeleton", Action::Tool(crate::brush::Tool::Rig)),
            ("armature", Action::Tool(crate::brush::Tool::Rig)),
            ("bones", Action::Tool(crate::brush::Tool::Rig)),
            ("pose", Action::Tool(crate::brush::Tool::Rig)),
            ("rig it", Action::Tool(crate::brush::Tool::Rig)),
        ] {
            assert!(matches(def_of(action), said, &keys), "{said:?} doesn't find {}", action.name());
        }
        assert!(!matches(def_of(Action::Undo), "wireframe", &keys));
        // A word has to begin a word: "pen" is the pen buttons, not Open.
        assert!(!matches(def_of(Action::Open), "pen", &keys));
        assert!(matches(def_of(Action::Undo), "", &keys));
    }

    #[test]
    fn a_key_you_gave_away_is_found_by_its_new_name() {
        let mut keys = KeyMap::default();
        keys.assign(Action::Wire, Input::Key(Chord::with(egui::Key::W, Mods::ALT))).unwrap();
        assert!(matches(def_of(Action::Wire), "alt+w", &keys));
        assert!(!matches(def_of(Action::Wire), "alt+w", &KeyMap::default()));
    }
}
