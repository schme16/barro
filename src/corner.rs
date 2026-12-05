//! The corner silhouette: the whole model, small, in black on a light ground, turned the way the
//! view is turned, so working close up you still see where you are on it. A box on it shows what the
//! view covers and a dot where it's looking; a click on it frames the whole model (F).
//!
//! It is the one thing here that isn't free: the silhouette is a second pass over every triangle.
//! So it is drawn only when the model or the turn of the view has changed (not when you zoom or
//! pan, which don't change it), and on a big model not more than a few times a second while you
//! sculpt or turn (`gap`), since a silhouette 150 points across doesn't show a stroke's small
//! change and the last one always lands. The drawing is in `Renderer::render_corner`; the rest is here.

use std::time::{Duration, Instant};

use egui::{Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use glam::{Mat4, Vec3, Vec4};

use crate::camera::OrbitCamera;
use crate::camviews::GIZMO_BOTTOM;
use crate::theme::pal;

/// How wide and tall the card is, in points.
pub const SIZE: f32 = 150.0;
/// How far it sits in from the view's right edge.
const MARGIN: f32 = 16.0;
/// Room between the gizmo's words and the card.
const BELOW_GIZMO: f32 = 8.0;
/// A view shorter than this has no room for the gizmo, the card and the chords along the bottom.
const MIN_VIEW_HEIGHT: f32 = 460.0;
/// How much ground to leave round the model's bounding sphere.
const PAD: f32 = 1.12;
const ROUNDING: f32 = 8.0;

/// Where the card goes in the view `view`: under the gizmo, at the right (the left in a left-handed layout, `left`). Nothing if the view is too short for it.
pub fn card(view: Rect, left: bool) -> Option<Rect> {
    (view.height() >= MIN_VIEW_HEIGHT && view.width() >= 2.0 * SIZE).then(|| Rect::from_min_size(Pos2::new(if left { view.left() + MARGIN } else { view.right() - MARGIN - SIZE }, view.top() + GIZMO_BOTTOM + BELOW_GIZMO), Vec2::splat(SIZE)))
}

/// How far down from the view's top the right-hand corner is taken up, for the updater's popup to sit below it.
pub fn stack_bottom(view: Rect, card_shown: bool) -> f32 {
    view.top() + GIZMO_BOTTOM + if card_shown { BELOW_GIZMO + SIZE } else { 0.0 }
}

/// A camera that looks at the whole model the way the view does, from far enough to hold its bounding sphere.
pub struct Framing {
    pub view: Mat4,
    pub view_proj: Mat4,
    /// Half the height of what it sees, in the model's own units.
    half: f32,
}

impl Framing {
    /// The view's turn, no perspective (so the card's model doesn't change size as it turns), framed on the
    /// bounding sphere `centre`, `radius`.
    pub fn new(cam: &OrbitCamera, centre: Vec3, radius: f32) -> Framing {
        let mut c = cam.clone();
        c.target = centre;
        c.ortho = true;
        let half = radius.max(1e-4) * PAD;
        c.distance = half / (c.fov_y * 0.5).tan();
        Framing { view: c.view(), view_proj: c.projection(1.0) * c.view(), half }
    }

    /// Where a point of the model falls on the card, 0 to 1 across and down.
    pub fn at(&self, p: Vec3) -> Vec2 {
        let n = self.view_proj * Vec4::new(p.x, p.y, p.z, 1.0);
        Vec2::new((n.x / n.w + 1.0) * 0.5, (1.0 - n.y / n.w) * 0.5)
    }

    /// What the view covers at its target, on the card as fractions: the middle of it, and half its width and height.
    pub fn covered(&self, cam: &OrbitCamera, aspect: f32) -> (Vec2, Vec2) {
        let half_h = cam.distance * (cam.fov_y * 0.5).tan();
        let h = half_h / (2.0 * self.half);
        (self.at(cam.target), Vec2::new(h * aspect, h))
    }
}

/// The least time between two draws of the silhouette: nothing for a light model, and longer the more
/// triangles it takes to draw (a few hundredths of a millisecond each thousand on a card), up to a quarter of a second.
pub fn gap(triangles: usize) -> Duration {
    Duration::from_millis((triangles / 25_000).min(250) as u64)
}

/// What to do about the silhouette this frame.
#[derive(Debug, PartialEq)]
pub enum Due {
    /// It shows what the model and the view are.
    No,
    /// It's out of date but was drawn lately: look again after this long.
    Wait(Duration),
    Yes,
}

#[derive(Default)]
pub struct Corner {
    /// The size and camera it was last drawn for.
    key: Option<(u32, Vec<u8>)>,
    /// The model changed since it was drawn.
    stale: bool,
    last: Option<Instant>,
    /// The radius of the sphere that holds the model, as of the last time it was measured (when the card was last due).
    pub radius: f32,
    /// The pointer is over the card (so the brush ring keeps off it).
    pub over: bool,
}

impl Corner {
    /// The model changed (a dab, a new level, hiding...): the picture is out of date whatever the camera did.
    pub fn model_changed(&mut self) {
        self.stale = true;
    }

    /// Forget the picture, for when the card goes away: it is drawn afresh when it comes back.
    pub fn put_away(&mut self) {
        self.key = None;
        self.over = false;
    }

    /// Whether the model has to be measured again for the card: it changed (or the card is new) and the card can be drawn
    /// now, so the pass over every point is paid for a draw that happens and not for the frames that wait.
    pub fn wants_fit(&self, now: Instant, gap: Duration) -> bool {
        (self.stale || self.key.is_none()) && self.last.is_none_or(|t| self.key.is_none() || now.duration_since(t) >= gap)
    }

    /// Whether the card needs drawing for `px` pixels and `camera` (the bytes of its globals), at `now`.
    pub fn due(&self, px: u32, camera: &[u8], now: Instant, gap: Duration) -> Due {
        let same = self.key.as_ref().is_some_and(|(p, c)| *p == px && c.as_slice() == camera);
        if same && !self.stale {
            return Due::No;
        }
        match self.last {
            Some(t) if self.key.is_some() && now.duration_since(t) < gap => Due::Wait(gap - now.duration_since(t)),
            _ => Due::Yes,
        }
    }

    pub fn drew(&mut self, px: u32, camera: &[u8], now: Instant) {
        self.key = Some((px, camera.to_vec()));
        self.stale = false;
        self.last = Some(now);
    }

    /// Paints the card at `at` from the texture `id`, with the box of what the view covers; true if it was clicked.
    pub fn paint(&mut self, ui: &mut egui::Ui, at: Rect, id: egui::TextureId, framing: &Framing, cam: &OrbitCamera, aspect: f32) -> bool {
        let r = ui.interact(at, ui.make_persistent_id("corner_silhouette"), Sense::click());
        self.over = r.hovered();
        egui::Image::new(egui::load::SizedTexture::new(id, at.size())).corner_radius(ROUNDING).paint_at(ui, at);
        let p = ui.painter();
        let line = if self.over { pal().text_2 } else { pal().panel_line };
        p.rect_stroke(at, ROUNDING, Stroke::new(1.0, line), StrokeKind::Inside);
        let (mid, half) = framing.covered(cam, aspect);
        let to_card = |f: Vec2| at.min + Vec2::new(f.x, f.y) * SIZE;
        let seen = Rect::from_center_size(to_card(mid), half * 2.0 * SIZE);
        // The whole model in view: no box to draw. Smaller: the box (kept inside the card, so it always closes) and a dot where the view looks.
        if !seen.contains_rect(at.shrink(2.0)) {
            p.rect_stroke(seen.intersect(at.shrink(2.0)), 2.0, Stroke::new(1.3, pal().accent), StrokeKind::Middle);
            p.with_clip_rect(at.shrink(1.0)).circle_filled(seen.center(), 2.2, pal().accent);
        }
        r.clone().on_hover_text(format!("The whole model from where you're looking, with a box for what the view covers. Click to frame it{}", crate::keymap::paren(crate::keymap::Action::Frame))).on_hover_cursor(egui::CursorIcon::PointingHand);
        r.clicked()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::Snap;

    fn at(ms: u64, from: Instant) -> Instant {
        from + Duration::from_millis(ms)
    }

    #[test]
    fn the_card_sits_under_the_gizmo_at_the_right_and_a_short_view_has_none() {
        let view = Rect::from_min_size(Pos2::new(0.0, 40.0), Vec2::new(1600.0, 960.0));
        let c = card(view, false).unwrap();
        assert_eq!(c.size(), Vec2::splat(SIZE));
        assert!((view.right() - c.right() - 16.0).abs() < 1e-3);
        assert!(c.top() >= view.top() + GIZMO_BOTTOM, "clear of the gizmo and its words");
        assert!(c.bottom() < view.bottom() - 100.0, "clear of the chords along the bottom");
        assert!(stack_bottom(view, true) >= c.bottom() && stack_bottom(view, false) < c.top());
        assert!(card(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 300.0)), false).is_none());
    }

    #[test]
    fn the_bounding_sphere_fits_the_card_from_every_side_and_keeps_its_size_as_the_view_turns() {
        let (centre, radius) = (Vec3::new(3.0, -2.0, 1.0), 2.5);
        let mut widest: Vec<f32> = Vec::new();
        for snap in Snap::ALL {
            let mut cam = OrbitCamera::default();
            cam.rot = snap.rotation();
            let f = Framing::new(&cam, centre, radius);
            let mid = f.at(centre);
            assert!((mid - Vec2::splat(0.5)).length() < 1e-4, "{snap:?}: centred");
            // The sphere's own edge, at the right of the card, lands inside it with some ground to spare.
            let edge = f.at(centre + cam.rot * Vec3::X * radius);
            assert!(edge.x < 1.0 && edge.x > 0.9 - 0.2, "{snap:?}: {edge:?}");
            widest.push(edge.x - mid.x);
        }
        assert!(widest.iter().all(|w| (w - widest[0]).abs() < 1e-4), "the same size from every side");
    }

    #[test]
    fn the_box_is_the_whole_card_when_the_view_takes_in_the_model_and_shrinks_as_you_move_in() {
        let (centre, radius) = (Vec3::ZERO, 1.0);
        let mut cam = OrbitCamera::default();
        cam.frame(centre, radius);
        let f = Framing::new(&cam, centre, radius);
        let (_, far) = f.covered(&cam, 1.0);
        cam.distance *= 0.25;
        let (mid, near) = f.covered(&cam, 1.0);
        assert!(far.x > 0.5 && near.x < far.x * 0.3, "{far:?} {near:?}");
        assert!((mid - Vec2::splat(0.5)).length() < 1e-4);
        // A wider window shows more across than up.
        assert!(f.covered(&cam, 2.0).1.x > near.x * 1.9);
    }

    #[test]
    fn the_gap_grows_with_the_triangles_and_stops_at_a_quarter_of_a_second() {
        assert_eq!(gap(10_000), Duration::ZERO);
        assert!(gap(1_300_000) > gap(330_000));
        assert_eq!(gap(5_200_000), Duration::from_millis(208));
        assert_eq!(gap(50_000_000), Duration::from_millis(250));
    }

    #[test]
    fn it_is_drawn_when_the_camera_or_the_model_changed_and_not_otherwise() {
        let t0 = Instant::now();
        let mut c = Corner::default();
        let cam = [1u8, 2, 3];
        assert_eq!(c.due(150, &cam, t0, Duration::ZERO), Due::Yes, "never drawn");
        c.drew(150, &cam, t0);
        assert_eq!(c.due(150, &cam, at(5, t0), Duration::ZERO), Due::No, "nothing changed");
        assert_eq!(c.due(300, &cam, at(5, t0), Duration::ZERO), Due::Yes, "a different size");
        assert_eq!(c.due(150, &[9, 9, 9], at(5, t0), Duration::ZERO), Due::Yes, "a different turn");
        c.model_changed();
        assert_eq!(c.due(150, &cam, at(5, t0), Duration::ZERO), Due::Yes, "a dab");
        c.drew(150, &cam, at(5, t0));
        assert_eq!(c.due(150, &cam, at(6, t0), Duration::ZERO), Due::No);
    }

    #[test]
    fn a_big_model_waits_out_the_gap_and_then_the_last_change_lands() {
        let t0 = Instant::now();
        let gap = Duration::from_millis(200);
        let mut c = Corner::default();
        c.drew(150, &[1], t0);
        c.model_changed();
        assert_eq!(c.due(150, &[1], at(50, t0), gap), Due::Wait(Duration::from_millis(150)));
        assert_eq!(c.due(150, &[2], at(120, t0), gap), Due::Wait(Duration::from_millis(80)), "a turn waits too");
        assert_eq!(c.due(150, &[2], at(200, t0), gap), Due::Yes);
        c.drew(150, &[2], at(200, t0));
        assert_eq!(c.due(150, &[2], at(900, t0), gap), Due::No, "settled: no more draws");
        // Put away and brought back, it draws at once however lately it drew.
        c.put_away();
        assert_eq!(c.due(150, &[2], at(210, t0), gap), Due::Yes);
    }

    #[test]
    fn the_model_is_measured_only_for_a_draw_that_is_going_to_happen() {
        let t0 = Instant::now();
        let gap = Duration::from_millis(200);
        let mut c = Corner::default();
        assert!(c.wants_fit(t0, gap), "a new card");
        c.drew(150, &[1], t0);
        assert!(!c.wants_fit(at(400, t0), gap), "nothing changed");
        c.model_changed();
        assert!(!c.wants_fit(at(50, t0), gap), "changed, but the draw has to wait");
        assert!(c.wants_fit(at(200, t0), gap));
    }
}
