//! Looking from where you want to: the axis gizmo in the corner of the view, and saved views.
//!
//! The gizmo is six dots round a centre, one for each way down an axis, drawn from the camera's
//! turn so it always shows which way the model sits. Click a dot and the camera swings round to look
//! from that side (click the side you're already on and it goes to the opposite one). It is drawn
//! with egui's painter on top of the picture, a handful of shapes, so it costs the card nothing and
//! the model isn't drawn again for it.
//!
//! A saved view is a name and where the camera was (target, turn, distance, lens). Recalling one
//! glides there. They're kept in the project's settings (`app/files.rs`).

use egui::{Align2, Color32, Pos2, Rect, Sense, Stroke, Vec2};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::camera::{OrbitCamera, Pose, Snap, focal_for_fov};
use crate::theme::{self, pal};

/// How far the gizmo's dots sit from its centre, in points.
const REACH: f32 = 30.0;
/// How far the gizmo sits in from the view's top right corner.
pub const INSET: f32 = 62.0;
/// How far down from the view's top the gizmo and the words under it reach, so what sits below it keeps clear.
pub const GIZMO_BOTTOM: f32 = INSET + REACH + DOT_NEAR + 20.0;
/// A dot's radius, large for the sides that are nearer to you and small for the far ones.
const DOT_NEAR: f32 = 9.0;
const DOT_FAR: f32 = 6.0;
/// What counts as on a dot: a little more than it draws, so a pen finds it.
const GRAB: f32 = 3.0;

/// One end of an axis as the gizmo shows it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct End {
    /// The view that looks from this end.
    pub snap: Snap,
    /// Where it is, in points from the centre: right and down.
    pub at: Vec2,
    /// How near the camera it is: bigger is nearer.
    pub depth: f32,
}

impl End {
    /// The axis letter of the end, which is drawn only on the positive ones.
    fn letter(&self) -> Option<&'static str> {
        match self.snap {
            Snap::Right => Some("X"),
            Snap::Top => Some("Y"),
            Snap::Front => Some("Z"),
            _ => None,
        }
    }

    fn colour(&self) -> Color32 {
        match self.snap {
            Snap::Right | Snap::Left => Color32::from_rgb(224, 96, 90),
            Snap::Top | Snap::Bottom => Color32::from_rgb(122, 194, 106),
            Snap::Front | Snap::Back => Color32::from_rgb(90, 141, 224),
        }
    }
}

/// The six ends for a camera turn, far ones first so the near ones draw over them.
pub fn ends(rot: Quat, reach: f32) -> [End; 6] {
    let inverse = rot.inverse();
    let mut out = Snap::ALL.map(|snap| {
        // The direction from the model to the camera is the way the end points; in the camera's own
        // axes that's right (x), up (y) and towards you (z).
        let v = inverse * snap.towards_camera();
        End { snap, at: Vec2::new(v.x, -v.y) * reach, depth: v.z }
    });
    out.sort_by(|a, b| a.depth.total_cmp(&b.depth));
    out
}

/// The end under `p` (points from the gizmo's centre), the nearest to you where dots overlap.
pub fn pick(ends: &[End; 6], p: Vec2) -> Option<Snap> {
    ends.iter().rev().find(|e| (e.at - p).length() <= radius(e.depth) + GRAB).map(|e| e.snap)
}

fn radius(depth: f32) -> f32 {
    if depth >= 0.0 { DOT_NEAR } else { DOT_FAR }
}

/// The side of the model the camera looks from if it is nearer one axis than any other.
pub fn nearest_axis(rot: Quat) -> Snap {
    let back = rot * Vec3::Z;
    Snap::ALL.into_iter().max_by(|a, b| back.dot(a.towards_camera()).total_cmp(&back.dot(b.towards_camera()))).unwrap_or(Snap::Front)
}

/// The opposite side: Front and Back, Left and Right, Top and Bottom.
pub fn opposite(snap: Snap) -> Snap {
    match snap {
        Snap::Front => Snap::Back,
        Snap::Back => Snap::Front,
        Snap::Left => Snap::Right,
        Snap::Right => Snap::Left,
        Snap::Top => Snap::Bottom,
        Snap::Bottom => Snap::Top,
    }
}

/// The gizmo in the view's corner: what it drew last (so the brush ring can keep clear of it).
#[derive(Default)]
pub struct Gizmo {
    /// The pointer was over the gizmo when it was last drawn.
    pub over: bool,
}

impl Gizmo {
    /// Draws the gizmo in the top right of `rect` (the top left for a left-handed layout) and returns the side a click chose, if one did.
    pub fn show(&mut self, ui: &mut egui::Ui, rect: Rect, cam: &OrbitCamera, left: bool) -> Option<Snap> {
        let centre = Pos2::new(if left { rect.left() + INSET } else { rect.right() - INSET }, rect.top() + INSET);
        let area = Rect::from_center_size(centre, Vec2::splat((REACH + DOT_NEAR + GRAB) * 2.0));
        let r = ui.interact(area, ui.make_persistent_id("axis_gizmo"), Sense::click());
        let ends = ends(cam.rot, REACH);
        let pointer = r.hover_pos().map(|p| p - centre);
        let under = pointer.and_then(|p| pick(&ends, p));
        self.over = r.hovered();
        let current = cam.snapped();

        let p = ui.painter();
        if self.over {
            p.circle_filled(centre, REACH + DOT_NEAR + 2.0, pal().panel.gamma_multiply(0.75));
        }
        let ink = if self.over { pal().text_2 } else { pal().text_3 };
        // The positive axes get a line to the centre, drawn under the dots.
        for e in ends.iter().filter(|e| e.letter().is_some()) {
            p.line_segment([centre, centre + e.at], Stroke::new(1.5, e.colour().gamma_multiply(0.8)));
        }
        for e in &ends {
            let at = centre + e.at;
            let rad = radius(e.depth);
            let lit = under == Some(e.snap);
            // Far dots fade a little so the near ones read first.
            let fade = if e.depth >= 0.0 { 1.0 } else { 0.55 };
            match e.letter() {
                Some(letter) => {
                    p.circle_filled(at, rad, e.colour().gamma_multiply(fade));
                    p.text(at, Align2::CENTER_CENTER, letter, theme::semibold(11.0), Color32::from_rgb(24, 24, 28));
                }
                None => {
                    p.circle_filled(at, rad, e.colour().gamma_multiply(0.22 * fade + 0.1));
                    p.circle_stroke(at, rad, Stroke::new(1.2, e.colour().gamma_multiply(fade)));
                }
            }
            if lit {
                p.circle_stroke(at, rad + 2.0, Stroke::new(1.6, pal().text));
            } else if current == Some(e.snap) {
                p.circle_stroke(at, rad + 2.0, Stroke::new(1.2, ink));
            }
        }
        // What you are looking through: the side if it's square on, and the lens.
        let lens = if cam.ortho { "Orthographic".to_string() } else { format!("{:.0} mm", focal_for_fov(cam.fov_y)) };
        let words = match current {
            Some(s) => format!("{} \u{b7} {lens}", s.name()),
            None => lens,
        };
        p.text(Pos2::new(centre.x + REACH + DOT_NEAR, centre.y + REACH + DOT_NEAR + 6.0), Align2::RIGHT_TOP, words, theme::mono(10.5), ink);

        let tip = match under {
            Some(s) if current == Some(s) => format!("Look from the {} instead", opposite(s).name().to_lowercase()),
            Some(s) => format!("Look from the {}", s.name().to_lowercase()),
            None => "Click a dot to look from that side; click it again for the opposite".to_string(),
        };
        r.clone().on_hover_text(tip).on_hover_cursor(if under.is_some() { egui::CursorIcon::PointingHand } else { egui::CursorIcon::Default });
        if r.clicked() {
            return under.map(|s| if current == Some(s) { opposite(s) } else { s });
        }
        None
    }
}

/// A view the project remembers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedView {
    pub name: String,
    pub target: [f32; 3],
    pub distance: f32,
    pub rot: [f32; 4],
    pub fov_y: f32,
    pub ortho: bool,
}

impl SavedView {
    pub fn of(name: String, cam: &OrbitCamera) -> SavedView {
        let p = cam.pose();
        SavedView { name, target: p.target.to_array(), distance: p.distance, rot: p.rot.to_array(), fov_y: p.fov_y, ortho: p.ortho }
    }

    /// Where the camera goes to recall it; a damaged one is made safe rather than refused.
    pub fn pose(&self) -> Pose {
        let rot = Quat::from_array(self.rot);
        Pose {
            target: Vec3::from_array(self.target),
            distance: self.distance.clamp(1e-3, 1e5),
            rot: if rot.length_squared() > 1e-6 && rot.is_finite() { rot.normalize() } else { Quat::IDENTITY },
            fov_y: self.fov_y.clamp(0.05, 2.5),
            ortho: self.ortho,
        }
    }
}

/// The project's saved views, in the order they were first saved.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SavedViews {
    pub list: Vec<SavedView>,
    /// The name being typed in the **View** menu.
    pub typing: String,
    /// A view being renamed in the menu: its name as it is, and what's typed so far.
    pub renaming: Option<(String, String)>,
}

impl SavedViews {
    /// The first "View 1", "View 2"... not already taken.
    pub fn next_name(&self) -> String {
        (1..).map(|n| format!("View {n}")).find(|n| !self.list.iter().any(|v| &v.name == n)).unwrap_or_default()
    }

    /// Keeps the camera as `name` (the empty name is "View 1" and so on). Saving over a name
    /// replaces that view where it is in the list. Returns the name it was kept under.
    pub fn save(&mut self, name: &str, cam: &OrbitCamera) -> String {
        let name = name.trim();
        let name = if name.is_empty() { self.next_name() } else { name.to_string() };
        let view = SavedView::of(name.clone(), cam);
        match self.list.iter_mut().find(|v| v.name == name) {
            Some(old) => *old = view,
            None => self.list.push(view),
        }
        name
    }

    /// Gives the view `from` the name `to`, where it is in the list. A name already used by another view,
    /// or none at all, changes nothing; returns whether it did.
    pub fn rename(&mut self, from: &str, to: &str) -> bool {
        let to = to.trim();
        if to.is_empty() || (to != from && self.list.iter().any(|v| v.name == to)) {
            return false;
        }
        match self.list.iter_mut().find(|v| v.name == from) {
            Some(v) => {
                v.name = to.to_string();
                true
            }
            None => false,
        }
    }

    pub fn remove(&mut self, name: &str) {
        self.list.retain(|v| v.name != name);
    }

    pub fn get(&self, name: &str) -> Option<&SavedView> {
        self.list.iter().find(|v| v.name == name)
    }

    /// For the project's settings.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(&self.list).unwrap_or_default()
    }

    /// From the project's settings: whatever reads is kept, whatever doesn't is dropped, so an odd
    /// entry never stops a project opening.
    pub fn from_json(v: &serde_json::Value) -> SavedViews {
        let list = v.as_array().map(|a| a.iter().filter_map(|e| serde_json::from_value::<SavedView>(e.clone()).ok()).filter(|v| !v.name.is_empty()).collect()).unwrap_or_default();
        SavedViews { list, typing: String::new(), renaming: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_front_view_shows_z_nearest_and_x_to_the_right() {
        let e = ends(Snap::Front.rotation(), 30.0);
        let front = e.iter().find(|e| e.snap == Snap::Front).unwrap();
        assert!(front.depth > 0.99 && front.at.length() < 1e-4);
        let right = e.iter().find(|e| e.snap == Snap::Right).unwrap();
        assert!((right.at - Vec2::new(30.0, 0.0)).length() < 1e-3);
        let top = e.iter().find(|e| e.snap == Snap::Top).unwrap();
        assert!((top.at - Vec2::new(0.0, -30.0)).length() < 1e-3, "up is up the screen");
        // Far ones come first so the near ones draw over them.
        assert!(e.windows(2).all(|w| w[0].depth <= w[1].depth));
        assert_eq!(e[5].snap, Snap::Front);
    }

    #[test]
    fn a_click_on_a_dot_picks_its_side_and_the_nearer_dot_wins_where_they_overlap() {
        // Looking from the front, Front and Back sit on the same spot: Front is the one you hit.
        let e = ends(Snap::Front.rotation(), 30.0);
        assert_eq!(pick(&e, Vec2::ZERO), Some(Snap::Front));
        assert_eq!(pick(&e, Vec2::new(30.0, 0.0)), Some(Snap::Right));
        assert_eq!(pick(&e, Vec2::new(30.0 + DOT_NEAR + 1.0, 0.0)), Some(Snap::Right), "a pen's slack");
        assert_eq!(pick(&e, Vec2::new(0.0, 45.0)), None, "nothing out there");
        // Seen from the back it flips over.
        let b = ends(Snap::Back.rotation(), 30.0);
        assert_eq!(pick(&b, Vec2::ZERO), Some(Snap::Back));
    }

    #[test]
    fn every_side_picks_itself_when_the_view_is_slightly_off() {
        let rot = OrbitCamera::level(0.65, 0.38);
        let e = ends(rot, 30.0);
        for end in e {
            // Only the nearer of two dots on the same spot can be hit, so test the ones that are clear.
            if let Some(s) = pick(&e, end.at) {
                assert!(s == end.snap || e.iter().any(|o| o.snap == s && o.depth > end.depth));
            }
        }
    }

    #[test]
    fn the_nearest_axis_is_the_side_the_camera_is_closest_to_looking_from() {
        assert_eq!(nearest_axis(OrbitCamera::level(0.1, 0.1)), Snap::Front);
        assert_eq!(nearest_axis(OrbitCamera::level(1.5, 0.2)), Snap::Right);
        assert_eq!(nearest_axis(OrbitCamera::level(3.0, -0.1)), Snap::Back);
        assert_eq!(nearest_axis(OrbitCamera::level(0.3, 1.2)), Snap::Top);
        assert_eq!(nearest_axis(OrbitCamera::level(-1.4, -1.3)), Snap::Bottom);
        for s in Snap::ALL {
            assert_eq!(nearest_axis(s.rotation()), s);
            assert_eq!(opposite(opposite(s)), s);
            assert_ne!(opposite(s), s);
        }
    }

    #[test]
    fn saved_views_keep_the_camera_and_come_back_through_json() {
        let mut cam = OrbitCamera::default();
        cam.target = Vec3::new(0.3, -0.2, 0.1);
        cam.distance = 2.5;
        cam.rot = OrbitCamera::level(1.1, 0.2);
        cam.ortho = true;
        let mut views = SavedViews::default();
        assert_eq!(views.save("", &cam), "View 1");
        assert_eq!(views.save("  Profile ", &cam), "Profile");
        assert_eq!(views.save("", &cam), "View 2");
        let back = SavedViews::from_json(&views.to_json());
        assert_eq!(back.list, views.list);
        assert_eq!(back.get("Profile").unwrap().pose(), cam.pose());
    }

    #[test]
    fn saving_over_a_name_replaces_it_in_place_and_remove_forgets_it() {
        let mut cam = OrbitCamera::default();
        let mut views = SavedViews::default();
        views.save("A", &cam);
        views.save("B", &cam);
        cam.distance = 9.0;
        views.save("A", &cam);
        assert_eq!(views.list.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["A", "B"]);
        assert_eq!(views.get("A").unwrap().distance, 9.0);
        views.remove("A");
        assert!(views.get("A").is_none());
        assert_eq!(views.next_name(), "View 1");
    }

    #[test]
    fn renaming_keeps_the_place_and_the_pose_and_refuses_a_name_that_is_taken_or_empty() {
        let mut cam = OrbitCamera::default();
        let mut v = SavedViews::default();
        v.save("Left ear", &cam);
        cam.distance = 9.0;
        v.save("Nose", &cam);
        v.save("Back", &cam);
        assert!(v.rename("Nose", "  Snout "));
        assert_eq!(v.list.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["Left ear", "Snout", "Back"]);
        assert_eq!(v.get("Snout").unwrap().distance, 9.0);
        assert!(!v.rename("Snout", "Back"), "taken");
        assert!(!v.rename("Snout", "   "), "empty");
        assert!(!v.rename("Nothing here", "Fresh"), "no such view");
        assert!(v.rename("Snout", "Snout"), "the same name is a no-op that still succeeds");
        assert_eq!(v.list.len(), 3);
    }

    #[test]
    fn an_odd_entry_in_a_file_is_dropped_and_a_damaged_one_made_safe() {
        let v = serde_json::json!([
            { "name": "ok", "target": [0.0, 0.0, 0.0], "distance": 3.0, "rot": [0.0, 0.0, 0.0, 1.0], "fov_y": 0.5, "ortho": false },
            { "name": "short" },
            "nonsense",
            { "name": "", "target": [0.0, 0.0, 0.0], "distance": 3.0, "rot": [0.0, 0.0, 0.0, 1.0], "fov_y": 0.5, "ortho": false },
            { "name": "bad", "target": [0.0, 0.0, 0.0], "distance": -4.0, "rot": [0.0, 0.0, 0.0, 0.0], "fov_y": 90.0, "ortho": false }
        ]);
        let views = SavedViews::from_json(&v);
        assert_eq!(views.list.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["ok", "bad"]);
        let p = views.get("bad").unwrap().pose();
        assert!(p.distance > 0.0 && p.fov_y <= 2.5 && (p.rot.length() - 1.0).abs() < 1e-5);
        assert!(SavedViews::from_json(&serde_json::Value::Null).list.is_empty());
    }
}
