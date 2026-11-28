//! Brush size and strength on the model: hold **Q** and move, and the ring at the pointer grows and
//! shrinks (across) or the strength rises and falls (up and down), with the value beside it, so you
//! never look away to a slider. Letting go of Q keeps it; Escape or a right click puts it back.
//!
//! The value follows where the pointer is, never how hard the pen presses, so a pen hovering or
//! touching down while Q is held changes nothing but the pointer's place. The same code serves the
//! mouse and the pen: both reach it as a pointer position.

use egui::{Color32, Pos2, Rect, Stroke, Vec2};

use crate::penprefs;
use crate::theme::{self, pal};

/// The key that is held. F is already the frame, so the letter is Q: a left-hand key no brush name wants.
pub const KEY: egui::Key = egui::Key::Q;

/// How far the pointer goes, in points, before the drag picks size or strength and holds to it.
const LOCK: f32 = 10.0;
/// Points of horizontal travel that take the size across its whole range (4 to 400).
const SIZE_SWEEP: f32 = 600.0;
/// Points of vertical travel that take the strength from none to full.
const STRENGTH_SWEEP: f32 = 260.0;

/// The size after the pointer has moved `dx` points across from where it began. Dragging right grows
/// it, by the same share for each point whatever the size, so small sizes stay easy to set. The full
/// sweep crosses `range` whichever way the size is kept (points on the screen, units in the world).
pub fn size_for(start: f32, dx: f32, range: (f32, f32)) -> f32 {
    (start * (dx / SIZE_SWEEP * (range.1 / range.0).ln()).exp()).clamp(range.0, range.1)
}

/// The strength after the pointer has moved `dy` points down the screen (up is stronger).
pub fn strength_for(start: f32, dy: f32) -> f32 {
    (start - dy / STRENGTH_SWEEP).clamp(0.0, 1.0)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Axis {
    Size,
    Strength,
}

struct Held {
    /// Where the ring sits for the whole adjustment: where the pointer was when Q went down.
    anchor: Pos2,
    /// Where the current axis counts from.
    from: Pos2,
    /// What the values were before, for Escape.
    size0: f32,
    strength0: f32,
    /// The axis the drag chose, once it has gone far enough to tell.
    axis: Option<Axis>,
    /// Escape or a right click put it back; nothing changes until Q is let go.
    cancelled: bool,
}

/// What the app tells it each frame.
pub struct Frame {
    /// Q is down.
    pub key_down: bool,
    /// Where the pointer is.
    pub pointer: Option<Pos2>,
    /// Where a new adjustment may begin: the pointer over the view, with nothing else going on. None where it mustn't.
    pub may_begin: Option<Pos2>,
    /// Escape or a right click was pressed this frame.
    pub cancel: bool,
    /// The smallest and largest size, in whatever the size is kept in.
    pub range: (f32, f32),
}

#[derive(Default)]
pub struct Adjust {
    held: Option<Held>,
    /// Q was down last frame, so only a fresh press begins one (holding Q while moving onto the view doesn't).
    was_down: bool,
}

impl Adjust {
    /// Whether Q is holding the pointer: the stroke, the view's turning and the usual ring all stand aside until it's let go.
    pub fn active(&self) -> bool {
        self.held.is_some()
    }

    /// Where the ring sits while it's held, which is where the brush would land.
    pub fn anchor(&self) -> Option<Pos2> {
        self.held.as_ref().filter(|h| !h.cancelled).map(|h| h.anchor)
    }

    /// Whether the ring and readout are showing (not after a cancel).
    pub fn live(&self) -> bool {
        self.held.as_ref().is_some_and(|h| !h.cancelled)
    }

    /// Runs one frame. Returns the size and strength to set when they should change.
    pub fn update(&mut self, f: &Frame, size: f32, strength: f32) -> Option<(f32, f32)> {
        let fresh = f.key_down && !self.was_down;
        self.was_down = f.key_down;
        if !f.key_down {
            // Let go: what's set stays.
            self.held = None;
            return None;
        }
        if self.held.is_none() {
            let at = f.may_begin.filter(|_| fresh)?;
            self.held = Some(Held { anchor: at, from: at, size0: size, strength0: strength, axis: None, cancelled: false });
            return None;
        }
        let h = self.held.as_mut()?;
        if h.cancelled {
            return None;
        }
        if f.cancel {
            h.cancelled = true;
            return Some((h.size0, h.strength0));
        }
        let at = f.pointer?;
        let d = at - h.from;
        if h.axis.is_none() && d.length() >= LOCK {
            h.axis = Some(if d.x.abs() >= d.y.abs() { Axis::Size } else { Axis::Strength });
            // Count from here, so the value doesn't jump when the axis is chosen.
            h.from = at;
            return None;
        }
        match h.axis {
            Some(Axis::Size) => Some((size_for(h.size0, d.x, f.range), h.strength0)),
            Some(Axis::Strength) => Some((h.size0, strength_for(h.strength0, d.y))),
            None => None,
        }
    }

    /// The ring where Q went down at the new size (the old one faint behind it), and the values beside it.
    /// `ring` says how many points across a size is on the screen; `lying` its outline on the clay under the ring, where there is some; `words` how a size is written.
    pub fn paint(&self, painter: &egui::Painter, view: Rect, size: f32, strength: f32, colour: Color32, ring: &dyn Fn(f32) -> f32, lying: &dyn Fn(f32) -> Option<Vec<Pos2>>, words: &dyn Fn(f32) -> String) {
        let Some(h) = self.held.as_ref().filter(|h| !h.cancelled) else { return };
        let (old_px, size_px) = (ring(h.size0), ring(size));
        let outline = |px: f32| lying(px).unwrap_or_else(|| penprefs::ring_points(h.anchor, px, [0.0, 0.0]));
        painter.add(egui::Shape::closed_line(outline(old_px), Stroke::new(1.0, colour.gamma_multiply(0.35))));
        painter.add(egui::Shape::convex_polygon(outline(size_px), colour.gamma_multiply(0.15 + 0.35 * strength), Stroke::NONE));
        painter.add(egui::Shape::closed_line(outline(size_px), Stroke::new(1.5, colour)));

        let lit = |on: bool| if on { pal().text } else { pal().text_3 };
        let size_text = format!("Size {}", words(size));
        let strength_text = format!("Strength {:.0}%", strength * 100.0);
        let hint = "Drag across for size, up and down for strength";
        let font = theme::mono(12.0);
        let lines: Vec<(String, Color32)> = match h.axis {
            Some(Axis::Size) => vec![(size_text, lit(true)), (strength_text, lit(false))],
            Some(Axis::Strength) => vec![(size_text, lit(false)), (strength_text, lit(true))],
            None => vec![(size_text, lit(true)), (strength_text, lit(true)), (hint.to_string(), pal().text_3)],
        };
        let galleys: Vec<_> = lines.iter().map(|(t, c)| painter.layout_no_wrap(t.clone(), font.clone(), *c)).collect();
        let w = galleys.iter().map(|g| g.size().x).fold(0.0, f32::max) + 32.0;
        let line_h = galleys[0].size().y + 2.0;
        let box_size = Vec2::new(w, line_h * galleys.len() as f32 + 12.0);
        // Under the ring, or above it when there's no room below.
        let below = h.anchor.y + size_px + 14.0 + box_size.y <= view.bottom() - 8.0;
        let top = if below { h.anchor.y + size_px + 14.0 } else { (h.anchor.y - size_px - 14.0 - box_size.y).max(view.top() + 8.0) };
        let left = (h.anchor.x - box_size.x / 2.0).clamp(view.left() + 8.0, (view.right() - box_size.x - 8.0).max(view.left() + 8.0));
        let rect = Rect::from_min_size(Pos2::new(left, top), box_size);
        painter.rect(rect, 6.0, pal().panel.gamma_multiply(0.94), Stroke::new(1.0, pal().panel_line), egui::StrokeKind::Inside);
        let mut y = rect.top() + 6.0;
        for (g, (_, c)) in galleys.into_iter().zip(lines) {
            painter.galley(Pos2::new(rect.center().x - g.size().x / 2.0, y), g, c);
            y += line_h;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sizemode::SCREEN;

    fn frame(down: bool, pointer: Option<Pos2>, may: Option<Pos2>, cancel: bool) -> Frame {
        Frame { key_down: down, pointer, may_begin: may, cancel, range: SCREEN }
    }
    fn at(x: f32, y: f32) -> Pos2 {
        Pos2::new(x, y)
    }

    #[test]
    fn size_grows_to_the_right_by_a_steady_share_and_stays_in_range() {
        assert!((size_for(60.0, 0.0, SCREEN) - 60.0).abs() < 1e-4);
        assert!(size_for(60.0, 50.0, SCREEN) > 60.0 && size_for(60.0, -50.0, SCREEN) < 60.0);
        // The same drag scales a small ring and a big one by the same share.
        let (a, b) = (size_for(10.0, 80.0, SCREEN) / 10.0, size_for(100.0, 80.0, SCREEN) / 100.0);
        assert!((a - b).abs() < 1e-4);
        assert_eq!(size_for(60.0, 5000.0, SCREEN), SCREEN.1);
        assert_eq!(size_for(60.0, -5000.0, SCREEN), SCREEN.0);
        // A full sweep takes the smallest to the largest.
        assert!((size_for(SCREEN.0, SIZE_SWEEP, SCREEN) - SCREEN.1).abs() < 0.01);
    }

    #[test]
    fn the_drag_works_the_same_in_the_world_over_the_world_range() {
        let range = crate::sizemode::world_range(1.0);
        let start = 0.2;
        assert!((size_for(start, 0.0, range) - start).abs() < 1e-6);
        assert!(size_for(start, 50.0, range) > start && size_for(start, -50.0, range) < start);
        // A full sweep takes the smallest to the largest, and the share per point is the same as on the screen's range's own terms.
        assert!((size_for(range.0, SIZE_SWEEP, range) / range.1 - 1.0).abs() < 1e-4);
        assert_eq!(size_for(start, 5000.0, range), range.1);
        assert_eq!(size_for(start, -5000.0, range), range.0);
        // Through the whole update, with the world's range in the frame.
        let mut a = Adjust::default();
        let f = |p: Pos2, may: Option<Pos2>| Frame { key_down: true, pointer: Some(p), may_begin: may, cancel: false, range };
        a.update(&f(at(100.0, 100.0), Some(at(100.0, 100.0))), start, 0.5);
        a.update(&f(at(140.0, 100.0), None), start, 0.5);
        let (s, _) = a.update(&f(at(240.0, 100.0), None), start, 0.5).unwrap();
        assert!(s > start && s <= range.1);
    }

    #[test]
    fn strength_rises_going_up_and_stays_between_none_and_full() {
        assert!(strength_for(0.5, -40.0) > 0.5 && strength_for(0.5, 40.0) < 0.5);
        assert_eq!(strength_for(0.5, -5000.0), 1.0);
        assert_eq!(strength_for(0.5, 5000.0), 0.0);
    }

    #[test]
    fn a_fresh_press_over_the_view_begins_and_nothing_changes_until_the_drag_picks_an_axis() {
        let mut a = Adjust::default();
        assert!(a.update(&frame(true, Some(at(100.0, 100.0)), Some(at(100.0, 100.0)), false), 60.0, 0.5).is_none());
        assert!(a.active() && a.live());
        // A small wobble is under the lock.
        assert!(a.update(&frame(true, Some(at(104.0, 103.0)), None, false), 60.0, 0.5).is_none());
        // Across picks size, and the value starts from where it was (no jump).
        assert!(a.update(&frame(true, Some(at(130.0, 102.0)), None, false), 60.0, 0.5).is_none());
        let (s, k) = a.update(&frame(true, Some(at(180.0, 102.0)), None, false), 60.0, 0.5).unwrap();
        assert!(s > 60.0);
        assert_eq!(k, 0.5);
        // Up and down no longer touch strength once size is picked.
        let (_, k) = a.update(&frame(true, Some(at(180.0, 20.0)), None, false), 60.0, 0.5).unwrap();
        assert_eq!(k, 0.5);
    }

    #[test]
    fn up_and_down_sets_strength_and_leaves_size() {
        let mut a = Adjust::default();
        a.update(&frame(true, Some(at(100.0, 100.0)), Some(at(100.0, 100.0)), false), 60.0, 0.5);
        a.update(&frame(true, Some(at(100.0, 70.0)), None, false), 60.0, 0.5);
        let (s, k) = a.update(&frame(true, Some(at(160.0, 20.0)), None, false), 60.0, 0.5).unwrap();
        assert_eq!(s, 60.0);
        assert!(k > 0.5);
    }

    #[test]
    fn escape_puts_it_back_and_holds_until_the_key_is_let_go() {
        let mut a = Adjust::default();
        a.update(&frame(true, Some(at(100.0, 100.0)), Some(at(100.0, 100.0)), false), 60.0, 0.5);
        a.update(&frame(true, Some(at(140.0, 100.0)), None, false), 60.0, 0.5);
        let moved = a.update(&frame(true, Some(at(240.0, 100.0)), None, false), 60.0, 0.5).unwrap();
        assert!(moved.0 > 60.0);
        assert_eq!(a.update(&frame(true, Some(at(240.0, 100.0)), None, true), moved.0, moved.1), Some((60.0, 0.5)));
        assert!(a.active() && !a.live(), "still holds the pointer, so the right click doesn't turn the view");
        assert!(a.update(&frame(true, Some(at(400.0, 100.0)), None, false), 60.0, 0.5).is_none());
        a.update(&frame(false, None, None, false), 60.0, 0.5);
        assert!(!a.active());
    }

    #[test]
    fn letting_go_keeps_the_value_and_ends() {
        let mut a = Adjust::default();
        a.update(&frame(true, Some(at(100.0, 100.0)), Some(at(100.0, 100.0)), false), 60.0, 0.5);
        a.update(&frame(true, Some(at(140.0, 100.0)), None, false), 60.0, 0.5);
        assert!(a.update(&frame(true, Some(at(220.0, 100.0)), None, false), 60.0, 0.5).is_some());
        assert!(a.update(&frame(false, Some(at(220.0, 100.0)), None, false), 100.0, 0.5).is_none());
        assert!(!a.active());
    }

    #[test]
    fn a_key_held_before_the_pointer_arrived_does_not_begin() {
        let mut a = Adjust::default();
        // Down while the view wasn't available (the pointer was over a panel), then it moves on to the view.
        a.update(&frame(true, Some(at(5.0, 5.0)), None, false), 60.0, 0.5);
        a.update(&frame(true, Some(at(100.0, 100.0)), Some(at(100.0, 100.0)), false), 60.0, 0.5);
        assert!(!a.active());
    }

    #[test]
    fn the_key_is_not_a_brush_key() {
        assert!(crate::brush::Tool::ALL.iter().all(|t| t.key() != Some(KEY)));
    }
}
