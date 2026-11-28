//! The pills along the top left of the view: one for each setting that's left on and changes how
//! a stroke lands (mirror, the auto-masks), so nothing stays on without you seeing it. Click one to
//! turn it off. They sit still and say nothing when everything is at its plain setting.

use egui::{Pos2, Rect, Sense, Stroke, Vec2};

use crate::theme::{self, pal};

pub struct Pill {
    /// What's on, as short as it can be: "Backface".
    pub label: &'static str,
    /// The hover words: what it does, and that a click turns it off.
    pub tip: &'static str,
}

pub struct Shown {
    /// The pill that was clicked, if any.
    pub clicked: Option<usize>,
}

const HEIGHT: f32 = 22.0;
const GAP: f32 = 6.0;

/// Draws the pills in a row from `at`, left to right.
pub fn show(ui: &mut egui::Ui, at: Pos2, pills: &[Pill]) -> Shown {
    let mut out = Shown { clicked: None };
    let mut x = at.x;
    for (i, pill) in pills.iter().enumerate() {
        let galley = ui.painter().layout_no_wrap(pill.label.to_string(), theme::medium(11.5), pal().accent_soft_text);
        let size = Vec2::new(galley.size().x + 28.0, HEIGHT);
        let rect = Rect::from_min_size(Pos2::new(x, at.y), size);
        let r = ui.interact(rect, ui.make_persistent_id(("pill", pill.label)), Sense::click()).on_hover_text(pill.tip).on_hover_cursor(egui::CursorIcon::PointingHand);
        let (fill, line) = if r.hovered() { (pal().accent_soft_bg, pal().accent) } else { (pal().accent_soft_bg, pal().accent_soft_line) };
        let p = ui.painter();
        p.rect(rect, HEIGHT / 2.0, fill, Stroke::new(1.0, line), egui::StrokeKind::Inside);
        // A dot while it's on, a cross under the pointer to say a click turns it off.
        let dot = Pos2::new(rect.min.x + 11.0, rect.center().y);
        if r.hovered() {
            let s = 3.0;
            let cross = Stroke::new(1.4, pal().accent_hover);
            p.line_segment([dot + Vec2::new(-s, -s), dot + Vec2::new(s, s)], cross);
            p.line_segment([dot + Vec2::new(-s, s), dot + Vec2::new(s, -s)], cross);
        } else {
            p.circle_filled(dot, 3.0, pal().accent);
        }
        p.galley(Pos2::new(rect.min.x + 20.0, rect.center().y - galley.size().y / 2.0), galley, pal().accent_soft_text);
        if r.clicked() {
            out.clicked = Some(i);
        }
        x = rect.max.x + GAP;
    }
    out
}
