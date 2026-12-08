//! The quick menu: a ring of twelve things you reach for most, opened at the pen's tip so nothing needs the top bar or a panel.
//!
//! Hold the button on the pen's barrel, or hold the backtick key (`) (both are in the key table, `keymap.rs`, so either can be changed), and the ring opens round the pen. **Flick**: move the pen the
//! way of the thing you want and let go (the button, or the pen's tip lifting): which one is the direction alone, never how far,
//! so it is a movement of the wrist and not an aim. A tap, no movement, leaves it open to aim at one and tap it; Escape or a tap on
//! the middle puts it away. The ring's twelve places are yours to change (View > Screen and pen > Quick menu), kept in `radial.json`.
//!
//! This is the state machine and the picture; what each pick does is the app's (`app/quick.rs`).

use std::time::{Duration, Instant};

use egui::{Align2, Color32, Context, Id, LayerId, Order, Pos2, Rect, Stroke, StrokeKind, Vec2};
use serde::{Deserialize, Serialize};

use crate::brush::Tool;
use crate::theme::{self, pal};

/// The key that is held. Every letter is a brush's or a command's by now, so it is the one under the escape key.
pub const KEY: egui::Key = egui::Key::Backtick;

pub const SLOTS: usize = 12;
/// The pointer has to go this far from where the ring opened (points) before it has chosen anything.
const DEAD: f32 = 16.0;
/// The ring's reach across and down, to the middle of a chip, and a chip's size.
const REACH: Vec2 = Vec2::new(200.0, 140.0);
const CHIP: Vec2 = Vec2::new(74.0, 28.0);
/// A press of the key or button let go within this long, with the pen still, leaves the ring open.
const TAP: Duration = Duration::from_millis(350);

/// What a place on the ring does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Brush(Tool),
    Bigger,
    Smaller,
    Stronger,
    Softer,
    Undo,
    Redo,
    MaskInvert,
    Symmetry,
    /// The Tips and stamps panel, open or folded away.
    Library,
}

impl Action {
    /// Every one a place can be given: the brushes, then the rest.
    pub fn all() -> Vec<Action> {
        let mut v: Vec<Action> = Tool::ALL.into_iter().filter(|t| t.in_window()).map(Action::Brush).collect();
        v.extend([Action::Bigger, Action::Smaller, Action::Stronger, Action::Softer, Action::Undo, Action::Redo, Action::MaskInvert, Action::Symmetry, Action::Library]);
        v
    }

    pub fn name(self) -> &'static str {
        match self {
            Action::Brush(t) => t.name(),
            Action::Bigger => "Bigger",
            Action::Smaller => "Smaller",
            Action::Stronger => "Stronger",
            Action::Softer => "Softer",
            Action::Undo => "Undo",
            Action::Redo => "Redo",
            Action::MaskInvert => "Invert mask",
            Action::Symmetry => "Symmetry",
            Action::Library => "Tips and stamps",
        }
    }

    /// What it does, for the hover words in the settings.
    pub fn tip(self) -> &'static str {
        match self {
            Action::Brush(_) => "Take this brush",
            Action::Bigger => "Make the brush a little bigger",
            Action::Smaller => "Make the brush a little smaller",
            Action::Stronger => "Make the brush stronger",
            Action::Softer => "Make the brush gentler",
            Action::Undo => "Undo the last step",
            Action::Redo => "Redo the step undone",
            Action::MaskInvert => "Swap what is masked and what is free",
            Action::Symmetry => "Put mirroring on or off",
            Action::Library => "Open the library of tips and stamps, or fold it away",
        }
    }

    /// Its name as kept in the file: the brush's own name, or the word for the rest.
    pub fn id(self) -> &'static str {
        match self {
            Action::Brush(t) => t.name(),
            other => other.name(),
        }
    }

    pub fn parse(id: &str) -> Option<Action> {
        Action::all().into_iter().find(|a| a.id().eq_ignore_ascii_case(id))
    }
}

/// What is kept between runs.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Prefs {
    /// The twelve places from the top, clockwise: a name from `Action::id`, or nothing for an empty place.
    pub slots: Vec<Option<String>>,
}

impl Default for Prefs {
    fn default() -> Prefs {
        use Action::*;
        let usual = [
            Brush(Tool::Draw),
            Brush(Tool::Clay),
            Stronger,
            Bigger,
            Library,
            Brush(Tool::Stamp),
            Symmetry,
            Undo,
            Softer,
            Smaller,
            Brush(Tool::Grab),
            Brush(Tool::Smooth),
        ];
        Prefs { slots: usual.iter().map(|a| Some(a.id().to_owned())).collect() }
    }
}

impl Prefs {
    fn file() -> Option<std::path::PathBuf> {
        Some(crate::update::config_dir()?.join("radial.json"))
    }

    pub fn load() -> Prefs {
        let mut p: Prefs = Prefs::file().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        p.slots.resize(SLOTS, None);
        p
    }

    /// Yours, or the usual when benching so a bench is the same anywhere. `BARRO_RADIAL=<name>,<name>,...` sets the places from the top for a capture (never saved).
    pub fn from_env(bench: bool) -> Prefs {
        let mut p = if bench { Prefs::default() } else { Prefs::load() };
        if let Ok(list) = std::env::var("BARRO_RADIAL") {
            for (i, name) in list.split(',').enumerate().take(SLOTS) {
                p.slots[i] = Action::parse(name.trim()).map(|a| a.id().to_owned());
            }
        }
        p
    }

    pub fn save(&self) {
        let Some(path) = Prefs::file() else { return };
        if let Err(e) = crate::io::atomic::write(&path, false, |w| serde_json::to_writer_pretty(w, self).map_err(Into::into)) {
            log::warn!("couldn't save the quick menu: {e:#}");
        }
    }

    pub fn action(&self, slot: usize) -> Option<Action> {
        self.slots.get(slot)?.as_deref().and_then(Action::parse)
    }
}

/// Which place a movement of `v` (points, down is positive) points at, if it has gone far enough to point at any: the angle clockwise
/// from straight up, in twelfths of a turn.
pub fn slot_of(v: Vec2) -> Option<usize> {
    if v.length() < DEAD {
        return None;
    }
    let turn = v.x.atan2(-v.y).rem_euclid(std::f32::consts::TAU) / std::f32::consts::TAU;
    Some((turn * SLOTS as f32).round() as usize % SLOTS)
}

/// Where the middle of place `slot` is from the ring's centre: on the line out from it at the place's angle, where it meets the
/// ellipse the chips sit on, so a chip is in the direction that picks it.
pub fn slot_at(slot: usize) -> Vec2 {
    let a = slot as f32 / SLOTS as f32 * std::f32::consts::TAU;
    let dir = Vec2::new(a.sin(), -a.cos());
    let t = 1.0 / ((dir.x / REACH.x).powi(2) + (dir.y / REACH.y).powi(2)).sqrt();
    dir * t
}

/// Where the ring's centre goes for a pen at `at` in a view `view`: at the pen, unless that would put a chip off the edge.
pub fn centre_for(at: Pos2, view: Rect) -> Pos2 {
    let half = REACH + CHIP / 2.0 + Vec2::splat(6.0);
    // Room under the ring too, for the line that says what a pick will do.
    let inner = Rect::from_min_max(view.min + half, view.max - half - Vec2::new(0.0, 40.0));
    if inner.width() <= 0.0 || inner.height() <= 0.0 {
        return view.center();
    }
    Pos2::new(at.x.clamp(inner.min.x, inner.max.x), at.y.clamp(inner.min.y, inner.max.y))
}

/// What the app tells it each frame.
pub struct Input {
    /// The backtick is down, and the barrel button is (and the barrel counts).
    pub key: bool,
    pub barrel: bool,
    /// The quick-menu button on the rail was pressed: open it, left open.
    pub ask: bool,
    pub pointer: Option<Pos2>,
    pub primary_pressed: bool,
    pub primary_released: bool,
    pub escape: bool,
    pub now: Instant,
    /// Where it may open: the pointer over the view with no stroke going, or None.
    pub may_open: Option<Pos2>,
    pub view: Rect,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum By {
    Key,
    Barrel,
    Asked,
}

struct Open {
    /// Where the pen was: the choice is the way it has gone from here.
    origin: Pos2,
    /// Where the ring is drawn.
    centre: Pos2,
    by: By,
    /// Left open for a tap to choose.
    sticky: bool,
    since: Instant,
    /// The pen went far enough to choose something.
    chose: bool,
    /// The pen's tip went down after it opened: lifting it is a pick.
    touched: bool,
}

#[derive(Default)]
pub struct Radial {
    open: Option<Open>,
    pub prefs: Prefs,
    was_key: bool,
    was_barrel: bool,
    /// When it last closed: what the let-go would do (a click on the menu, the context menu) is let go by.
    closed_at: Option<Instant>,
    /// The settings window is up.
    pub editing: bool,
    pub dirty: bool,
}

impl Radial {
    pub fn new(prefs: Prefs) -> Radial {
        Radial { prefs, ..Radial::default() }
    }

    /// The ring is up: the stroke, the view's turning and the usual ring all stand aside.
    pub fn active(&self) -> bool {
        self.open.is_some()
    }

    /// Up, or only just away: a right click that the barrel button's let-go made isn't for the model.
    pub fn busy(&self, now: Instant) -> bool {
        self.open.is_some() || self.closed_at.is_some_and(|t| now.duration_since(t) < Duration::from_millis(300))
    }

    /// The place the pen points at now, while it is up.
    pub fn pointing(&self, pointer: Option<Pos2>) -> Option<usize> {
        let o = self.open.as_ref()?;
        let from = if o.sticky { o.centre } else { o.origin };
        slot_of(pointer? - from)
    }

    /// Runs the machine for a frame. Returns the action chosen, if one was.
    pub fn update(&mut self, i: &Input) -> Option<Action> {
        let barrel = i.barrel;
        let opener = if i.key { Some(By::Key) } else if barrel { Some(By::Barrel) } else { None };
        let rising = (i.key && !self.was_key) || (barrel && !self.was_barrel);
        self.was_key = i.key;
        self.was_barrel = barrel;

        let Some(o) = self.open.as_mut() else {
            if let (true, Some(by), Some(at)) = (rising, opener, i.may_open) {
                self.open = Some(Open { origin: at, centre: centre_for(at, i.view), by, sticky: false, since: i.now, chose: false, touched: false });
            } else if i.ask {
                let at = i.pointer.filter(|p| i.view.contains(*p)).unwrap_or(i.view.center());
                self.open = Some(Open { origin: at, centre: centre_for(at, i.view), by: By::Asked, sticky: true, since: i.now, chose: false, touched: false });
            }
            return None;
        };

        if i.escape {
            return self.close(i.now, None);
        }
        let from = if o.sticky { o.centre } else { o.origin };
        let slot = i.pointer.and_then(|p| slot_of(p - from));
        o.chose |= slot.is_some();
        o.touched |= i.primary_pressed;
        let (sticky, touched, chose, since, by) = (o.sticky, o.touched, o.chose, o.since, o.by);
        let held = match by {
            By::Key => i.key,
            By::Barrel => barrel,
            By::Asked => false,
        };
        // The pen's tip lifting after it touched down while the ring was up picks, as does letting go of what held it.
        if (i.primary_released && touched) || (!sticky && !held) {
            // A tap, with the pen still and the tip never down, leaves it open to aim at one.
            if !chose && !touched && i.now.duration_since(since) < TAP && !sticky {
                if let Some(o) = self.open.as_mut() {
                    o.sticky = true;
                }
                return None;
            }
            let action = slot.and_then(|s| self.prefs.action(s));
            return self.close(i.now, action);
        }
        None
    }

    fn close(&mut self, now: Instant, action: Option<Action>) -> Option<Action> {
        self.open = None;
        self.closed_at = Some(now);
        action
    }

    /// Draws the ring. `on` says whether an action is lit as it stands (the brush in hand, symmetry while it's on).
    pub fn paint(&self, ctx: &Context, pointer: Option<Pos2>, on: &dyn Fn(Action) -> bool, now_name: &str) {
        let Some(o) = &self.open else { return };
        let p = ctx.layer_painter(LayerId::new(Order::Foreground, Id::NULL.with("quick menu")));
        let centre = o.centre;
        let slot = self.pointing(pointer);
        // A soft dark disc under it all, so it reads over any model.
        p.circle_filled(centre, REACH.y + 18.0, Color32::from_black_alpha(70));
        p.circle_filled(centre, 40.0, pal().panel);
        p.circle_stroke(centre, 40.0, Stroke::new(1.0, pal().panel_line));
        p.text(centre, Align2::CENTER_CENTER, now_name, theme::medium(11.5), pal().text_2);
        // The line the pen has drawn from where it began, toward the choice.
        if let Some(pt) = pointer {
            let from = if o.sticky { centre } else { o.origin };
            let v = pt - from;
            if v.length() >= DEAD {
                let end = centre + v.normalized() * 40.0;
                p.line_segment([centre + v.normalized() * 14.0, end], Stroke::new(2.0, pal().accent));
            }
        }
        for s in 0..SLOTS {
            let rect = Rect::from_center_size(centre + slot_at(s), CHIP);
            let action = self.prefs.action(s);
            let lit = slot == Some(s) && action.is_some();
            let (fill, ink, line) = match action {
                _ if lit => (pal().accent, pal().on_accent, pal().accent_hover),
                Some(a) if on(a) => (pal().accent_soft_bg, pal().accent_soft_text, pal().accent),
                Some(_) => (pal().panel, pal().text, pal().panel_line),
                None => (pal().panel.gamma_multiply(0.6), pal().text_3, pal().panel_line),
            };
            p.rect(rect, 14.0, fill, Stroke::new(1.0, line), StrokeKind::Inside);
            p.text(rect.center(), Align2::CENTER_CENTER, action.map_or("", |a| a.name()), theme::medium(11.5), ink);
        }
        // What it will do, under the ring, so a flick is never a guess.
        if let Some(a) = slot.and_then(|s| self.prefs.action(s)) {
            p.text(centre + Vec2::new(0.0, REACH.y + 44.0), Align2::CENTER_CENTER, format!("{}: {}", a.name(), a.tip()), theme::medium(11.5), pal().text);
        } else if o.sticky {
            p.text(centre + Vec2::new(0.0, REACH.y + 44.0), Align2::CENTER_CENTER, "Tap one, or Esc to put it away", theme::medium(11.5), pal().text_2);
        } else {
            p.text(centre + Vec2::new(0.0, REACH.y + 44.0), Align2::CENTER_CENTER, "Flick the way of one and let go", theme::medium(11.5), pal().text_2);
        }
    }

    /// The window where the twelve places are set. True when something changed.
    pub fn editor(&mut self, ctx: &Context) -> bool {
        if !self.editing {
            return false;
        }
        let before = self.prefs.clone();
        let mut open = true;
        egui::Window::new("Quick menu").open(&mut open).collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.label(egui::RichText::new("Twelve places, from the top clockwise. Flick the way of one and let go.").font(theme::medium(12.0)).color(pal().text_2));
            ui.add_space(4.0);
            ui.label(egui::RichText::new("Which pen button or key opens it is set in View > Keys and navigation.").font(theme::medium(11.5)).color(pal().text_3));
            ui.add_space(4.0);
            egui::Grid::new("quick slots").num_columns(4).spacing([10.0, 6.0]).show(ui, |ui| {
                for s in 0..SLOTS {
                    ui.label(egui::RichText::new(place_name(s)).font(theme::mono(11.0)).color(pal().text_3));
                    let current = self.prefs.action(s);
                    egui::ComboBox::from_id_salt(("quick slot", s)).width(120.0).selected_text(current.map_or("Empty", |a| a.name())).show_ui(ui, |ui| {
                        if ui.selectable_label(current.is_none(), "Empty").clicked() {
                            self.prefs.slots[s] = None;
                        }
                        for a in Action::all() {
                            if ui.selectable_label(current == Some(a), a.name()).on_hover_text(a.tip()).clicked() {
                                self.prefs.slots[s] = Some(a.id().to_owned());
                            }
                        }
                    });
                    if s % 2 == 1 {
                        ui.end_row();
                    }
                }
            });
            ui.add_space(6.0);
            if ui.button("Put the usual back").clicked() {
                self.prefs = Prefs::default();
            }
        });
        if !open {
            self.editing = false;
        }
        let changed = self.prefs != before;
        self.dirty |= changed;
        changed
    }
}

/// Where place `s` is, in words.
fn place_name(s: usize) -> &'static str {
    ["top", "upper right", "right high", "right", "right low", "lower right", "bottom", "lower left", "left low", "left", "left high", "upper left"][s % SLOTS]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flick_picks_by_direction_alone() {
        // Up is the first place, right the fourth, down the seventh, left the tenth.
        assert_eq!(slot_of(Vec2::new(0.0, -30.0)), Some(0));
        assert_eq!(slot_of(Vec2::new(30.0, 0.0)), Some(3));
        assert_eq!(slot_of(Vec2::new(0.0, 30.0)), Some(6));
        assert_eq!(slot_of(Vec2::new(-30.0, 0.0)), Some(9));
        // How far makes no difference.
        assert_eq!(slot_of(Vec2::new(300.0, -5.0)), slot_of(Vec2::new(20.0, -0.5)));
        // A little off the line still picks the same place; a diagonal picks the one between.
        assert_eq!(slot_of(Vec2::new(8.0, -30.0)), Some(0));
        // Almost not moved: nothing is chosen.
        assert_eq!(slot_of(Vec2::new(4.0, 3.0)), None);
    }

    #[test]
    fn the_usual_ring_has_the_stamp_brush_and_the_library() {
        let p = Prefs::default();
        let names: Vec<Action> = (0..SLOTS).filter_map(|s| p.action(s)).collect();
        assert_eq!(names.len(), SLOTS);
        assert!(names.contains(&Action::Brush(Tool::Stamp)) && names.contains(&Action::Library));
        assert_eq!(Action::parse("Tips and stamps"), Some(Action::Library));
        assert!(Action::all().contains(&Action::Library));
    }

    #[test]
    fn every_place_picks_itself_from_where_its_chip_is() {
        for s in 0..SLOTS {
            assert_eq!(slot_of(slot_at(s)), Some(s), "place {s}");
        }
    }

    #[test]
    fn the_chips_do_not_overlap() {
        for a in 0..SLOTS {
            for b in a + 1..SLOTS {
                let (ra, rb) = (Rect::from_center_size(slot_at(a).to_pos2(), CHIP), Rect::from_center_size(slot_at(b).to_pos2(), CHIP));
                assert!(!ra.intersects(rb), "{a} and {b} overlap");
            }
        }
    }

    #[test]
    fn the_ring_is_kept_inside_the_view() {
        let view = Rect::from_min_size(Pos2::ZERO, Vec2::new(853.0, 480.0));
        for at in [Pos2::new(5.0, 5.0), Pos2::new(850.0, 470.0), Pos2::new(400.0, 240.0)] {
            let c = centre_for(at, view);
            for s in 0..SLOTS {
                let r = Rect::from_center_size(c + slot_at(s), CHIP);
                assert!(view.contains_rect(r), "place {s} for {at:?}: {r:?}");
                assert!(view.max.y - (c.y + REACH.y + 44.0) >= 0.0, "the line under the ring is in view");
            }
        }
        // A view too small to hold it opens in the middle.
        let tiny = Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 200.0));
        assert_eq!(centre_for(Pos2::new(1.0, 1.0), tiny), tiny.center());
    }

    #[test]
    fn the_usual_places_name_real_actions_and_the_file_reads_back() {
        let p = Prefs::default();
        assert_eq!(p.slots.len(), SLOTS);
        for s in 0..SLOTS {
            assert!(p.action(s).is_some(), "place {s}");
        }
        let back: Prefs = serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap();
        assert_eq!(p, back);
        // Every action's name finds it again, brushes with a space in theirs too.
        for a in Action::all() {
            assert_eq!(Action::parse(a.id()), Some(a));
        }
        assert_eq!(Action::parse("clay buildup"), Some(Action::Brush(Tool::ClayBuildup)));
        assert_eq!(Action::parse("nothing"), None);
    }

    fn input(now: Instant) -> Input {
        Input { key: false, barrel: false, ask: false, pointer: Some(Pos2::new(400.0, 300.0)), primary_pressed: false, primary_released: false, escape: false, now, may_open: Some(Pos2::new(400.0, 300.0)), view: Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0)) }
    }

    #[test]
    fn hold_flick_and_let_go_picks_the_place_the_pen_went() {
        let mut r = Radial::new(Prefs::default());
        let t = Instant::now();
        let mut i = input(t);
        i.key = true;
        assert_eq!(r.update(&i), None);
        assert!(r.active());
        // The pen goes right (the fourth place: Bigger) and the key comes up.
        i.pointer = Some(Pos2::new(460.0, 302.0));
        i.now = t + Duration::from_millis(900);
        assert_eq!(r.update(&i), None, "still held");
        i.key = false;
        assert_eq!(r.update(&i), Some(Action::Bigger));
        assert!(!r.active());
        assert!(r.busy(i.now), "just away");
        assert!(!r.busy(i.now + Duration::from_secs(1)));
    }

    #[test]
    fn the_barrel_button_does_it_too() {
        let mut r = Radial::new(Prefs::default());
        let t = Instant::now();
        let mut i = input(t);
        i.barrel = true;
        r.update(&i);
        assert!(r.active());
        i.pointer = Some(Pos2::new(398.0, 250.0));
        i.now = t + Duration::from_millis(500);
        i.barrel = false;
        assert_eq!(r.update(&i), Some(Action::Brush(Tool::Draw)));

    }

    #[test]
    fn a_tap_leaves_it_open_and_a_tap_on_a_place_picks_it() {
        let mut r = Radial::new(Prefs::default());
        let t = Instant::now();
        let mut i = input(t);
        i.key = true;
        r.update(&i);
        i.key = false;
        i.now = t + Duration::from_millis(120);
        assert_eq!(r.update(&i), None);
        assert!(r.active(), "a quick tap with no movement stays up");
        // Aim at the left one (Smaller) and press and lift the pen.
        let centre = Pos2::new(400.0, 300.0);
        i.pointer = Some(centre + Vec2::new(-150.0, 0.0));
        i.primary_pressed = true;
        i.now = t + Duration::from_millis(900);
        assert_eq!(r.update(&i), None);
        i.primary_pressed = false;
        i.primary_released = true;
        assert_eq!(r.update(&i), Some(Action::Smaller));
    }

    #[test]
    fn letting_go_without_choosing_or_pressing_escape_puts_it_away_and_does_nothing() {
        let mut r = Radial::new(Prefs::default());
        let t = Instant::now();
        let mut i = input(t);
        i.key = true;
        r.update(&i);
        i.key = false;
        i.now = t + Duration::from_secs(2);
        assert_eq!(r.update(&i), None);
        assert!(!r.active(), "held long and let go in the middle: cancelled");

        i.key = true;
        r.update(&i);
        assert!(r.active());
        i.pointer = Some(Pos2::new(460.0, 300.0));
        i.escape = true;
        assert_eq!(r.update(&i), None);
        assert!(!r.active());
    }

    #[test]
    fn it_opens_only_where_it_may() {
        let mut r = Radial::new(Prefs::default());
        let mut i = input(Instant::now());
        i.key = true;
        i.may_open = None;
        r.update(&i);
        assert!(!r.active(), "over a panel or in a stroke it stays shut");
    }

    #[test]
    fn an_empty_place_picks_nothing() {
        let mut prefs = Prefs::default();
        prefs.slots[3] = None;
        let mut r = Radial::new(prefs);
        let t = Instant::now();
        let mut i = input(t);
        i.key = true;
        r.update(&i);
        i.pointer = Some(Pos2::new(460.0, 300.0));
        i.key = false;
        i.now = t + Duration::from_secs(1);
        assert_eq!(r.update(&i), None);
    }
}
