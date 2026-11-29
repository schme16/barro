//! The viewport camera. By default turning the model feels like holding it: it turns about
//! the point you grab, up stays up, the scroll wheel zooms towards the cursor, and a flick
//! keeps it turning for a moment. Turning about the model's centre and free (trackball)
//! turning are options, in [`CameraPrefs`].
//!
//! Turning about any point keeps that point still on screen, so whatever was under the cursor
//! when the drag began stays under it.

use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

/// Radians a point of drag turns the model: a full viewport-width drag turns about 270°.
const TURN_PER_POINT: f32 = 0.008;
/// How far turntable turning can look up or down: just short of straight.
const MAX_PITCH: f32 = 1.54;

/// What the model turns about.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Pivot {
    /// The point on the model under the cursor when the drag starts (the model's centre when
    /// the cursor is off it).
    #[default]
    Cursor,
    /// The middle of the model's bounds, wherever the view has moved.
    Centre,
}

/// How a drag turns the model.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Turning {
    /// Sideways turns about the vertical, up and down tilts; up always stays up.
    #[default]
    Turntable,
    /// The model rolls the way the drag goes, like a ball under the hand; it can end up at
    /// any angle.
    Free,
}

/// How the camera moves, remembered between sessions.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraPrefs {
    pub pivot: Pivot,
    pub turning: Turning,
    /// The scroll wheel zooms towards the point under the cursor, not the middle of the view.
    pub zoom_to_cursor: bool,
    /// A flick keeps the model turning for a moment after the drag lets go.
    pub momentum: bool,
}

impl Default for CameraPrefs {
    fn default() -> Self {
        Self { pivot: Pivot::Cursor, turning: Turning::Turntable, zoom_to_cursor: true, momentum: true }
    }
}

/// The six ways to look straight along an axis. Front is the side a glTF model faces (the camera
/// on +Z); Right is the camera round on +X, as it would be if you stepped to your right.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Snap {
    Front,
    Back,
    Left,
    Right,
    Top,
    Bottom,
}

impl Snap {
    pub const ALL: [Snap; 6] = [Snap::Front, Snap::Back, Snap::Left, Snap::Right, Snap::Top, Snap::Bottom];

    pub fn name(self) -> &'static str {
        match self {
            Snap::Front => "Front",
            Snap::Back => "Back",
            Snap::Left => "Left",
            Snap::Right => "Right",
            Snap::Top => "Top",
            Snap::Bottom => "Bottom",
        }
    }

    /// The way the camera turns: camera to world.
    pub fn rotation(self) -> Quat {
        use std::f32::consts::FRAC_PI_2;
        match self {
            Snap::Front => Quat::IDENTITY,
            Snap::Back => Quat::from_rotation_y(std::f32::consts::PI),
            Snap::Right => Quat::from_rotation_y(FRAC_PI_2),
            Snap::Left => Quat::from_rotation_y(-FRAC_PI_2),
            Snap::Top => Quat::from_rotation_x(-FRAC_PI_2),
            Snap::Bottom => Quat::from_rotation_x(FRAC_PI_2),
        }
    }

    /// The direction from the model to the camera.
    pub fn towards_camera(self) -> Vec3 {
        self.rotation() * Vec3::Z
    }
}

/// How long the camera takes to swing round to a snapped view, in seconds.
const SNAP_SECONDS: f64 = 0.28;
/// A saved view takes a little longer: it can be a long way off.
const RECALL_SECONDS: f64 = 0.45;

/// The focal lengths in the **View** menu, in millimetres on a full-frame (36 x 24 mm) sensor.
pub const FOCAL_PRESETS: [f32; 5] = [24.0, 35.0, 50.0, 85.0, 135.0];
/// What a new camera looks through: a plain, flat view that never bulges the model.
pub const DEFAULT_FOCAL: f32 = 50.0;
/// The sensor height the focal lengths are measured against, in millimetres.
const SENSOR_HEIGHT: f32 = 24.0;

/// The vertical field of view a focal length gives.
pub fn fov_for_focal(mm: f32) -> f32 {
    2.0 * (SENSOR_HEIGHT * 0.5 / mm.max(1.0)).atan()
}

/// The focal length a vertical field of view is, in millimetres.
pub fn focal_for_fov(fov_y: f32) -> f32 {
    SENSOR_HEIGHT * 0.5 / (fov_y * 0.5).tan()
}

/// The preset a field of view is (to within half a millimetre), if it is one.
pub fn preset_for_fov(fov_y: f32) -> Option<f32> {
    let mm = focal_for_fov(fov_y);
    FOCAL_PRESETS.into_iter().find(|p| (p - mm).abs() < 0.5)
}

/// Where the camera is and how it looks, as a glide goes between two of them. `size` is how much of
/// the world fits across half the view at the target (the distance times the tangent of half the
/// field of view), so a glide that changes the lens keeps the model the size it was.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub target: Vec3,
    pub distance: f32,
    pub rot: Quat,
    pub fov_y: f32,
    pub ortho: bool,
}

impl Pose {
    fn size(&self) -> f32 {
        self.distance * (self.fov_y * 0.5).tan()
    }
}

/// A move between two poses under way: from, to, when it began and how long it takes.
#[derive(Clone, Copy)]
struct Glide {
    from: Pose,
    to: Pose,
    began: f64,
    seconds: f64,
}

#[derive(Clone)]
pub struct OrbitCamera {
    /// The point the camera looks at, `distance` in front of it.
    pub target: Vec3,
    pub distance: f32,
    /// Camera to world: the camera looks down its -Z with +Y up.
    pub rot: Quat,
    pub fov_y: f32,
    /// Orthographic: no perspective, so parallel lines stay parallel and a straight stripe
    /// paints straight. The zoom is the same as the perspective view's at the target.
    pub ortho: bool,
    /// Swinging round to a snapped or saved view.
    gliding: Option<Glide>,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        Self { target: Vec3::ZERO, distance: 4.0, rot: Self::level(0.65, 0.38), fov_y: fov_for_focal(DEFAULT_FOCAL), ortho: false, gliding: None }
    }
}

impl OrbitCamera {
    /// An upright camera `yaw` radians round the vertical and `pitch` above the horizon.
    pub fn level(yaw: f32, pitch: f32) -> Quat {
        Quat::from_rotation_y(yaw) * Quat::from_rotation_x(-pitch)
    }

    /// The yaw and pitch of the way the camera faces, ignoring any roll.
    pub fn yaw_pitch(&self) -> (f32, f32) {
        let back = self.rot * Vec3::Z;
        let pitch = back.y.clamp(-1.0, 1.0).asin();
        let yaw = if back.y.abs() < 0.99 {
            back.x.atan2(back.z)
        } else {
            // Looking straight up or down: the camera's right says which way it faces.
            let right = self.rot * Vec3::X;
            (-right.z).atan2(right.x)
        };
        (yaw, pitch)
    }

    pub fn eye(&self) -> Vec3 {
        self.target + self.rot * Vec3::Z * self.distance
    }

    pub fn forward(&self) -> Vec3 {
        self.rot * Vec3::NEG_Z
    }

    /// This camera as an object sees the world, for an object placed by `object` (its own space to the scene's): the same view, so a
    /// ray, a depth or a point on the screen worked out with it is in the object's own units and needs no turning back. The transform is
    /// a move, a turn and one scale, so the result is an ordinary orbit camera.
    pub fn in_frame(&self, object: glam::Affine3A) -> OrbitCamera {
        if object.abs_diff_eq(glam::Affine3A::IDENTITY, 1e-7) {
            return self.clone();
        }
        let scale = object.matrix3.x_axis.length().max(1e-9);
        let turn = Quat::from_mat3a(&(object.matrix3 * (1.0 / scale))).normalize();
        let mut c = self.clone();
        c.target = object.inverse().transform_point3(self.target);
        c.rot = (turn.inverse() * self.rot).normalize();
        c.distance = self.distance / scale;
        c
    }

    pub fn view(&self) -> Mat4 {
        Mat4::from_rotation_translation(self.rot, self.eye()).inverse()
    }

    pub fn projection(&self, aspect: f32) -> Mat4 {
        let aspect = aspect.max(1e-3);
        if self.ortho {
            // As wide as the perspective view is at the target. What's behind the camera shows
            // too, since there's no eye to be inside a model.
            let half_h = self.distance * (self.fov_y * 0.5).tan();
            let reach = self.distance * 50.0 + 5.0;
            return Mat4::orthographic_rh(-half_h * aspect, half_h * aspect, -half_h, half_h, -reach, reach);
        }
        let near = (self.distance * 0.01).max(1e-4);
        let far = self.distance * 100.0 + 10.0;
        Mat4::perspective_rh(self.fov_y, aspect, near, far)
    }

    /// How far a point of the screen is in the world at `depth` in front of the camera: the
    /// same everywhere when orthographic.
    pub fn world_per_point(&self, depth: f32, viewport_h: f32) -> f32 {
        let depth = if self.ortho { self.distance } else { depth.max(1e-4) };
        2.0 * depth * (self.fov_y * 0.5).tan() / viewport_h.max(1.0)
    }

    /// The direction from `point` to the camera: along the view when orthographic.
    pub fn towards_eye(&self, point: Vec3) -> Vec3 {
        if self.ortho { -self.forward() } else { (self.eye() - point).normalize_or_zero() }
    }

    /// A ray that sees `point`: where it starts, its direction and how far it goes to reach it.
    pub fn sight(&self, point: Vec3) -> (Vec3, Vec3, f32) {
        if self.ortho {
            let reach = self.distance * 50.0 + 5.0;
            let back = (point - self.eye()).dot(self.forward());
            (point - self.forward() * (back + reach), self.forward(), back + reach)
        } else {
            let d = point - self.eye();
            let len = d.length();
            (self.eye(), d / len.max(1e-12), len)
        }
    }

    /// Where the camera is and how it looks now.
    pub fn pose(&self) -> Pose {
        Pose { target: self.target, distance: self.distance, rot: self.rot, fov_y: self.fov_y, ortho: self.ortho }
    }

    /// Start swinging round to look along `snap`'s axis, from wherever the camera is.
    pub fn snap_to(&mut self, snap: Snap, now: f64) {
        let to = Pose { rot: snap.rotation(), ..self.pose() };
        self.glide_to(to, now, SNAP_SECONDS);
    }

    /// Glide to a saved pose: the target, the turn, the distance and the lens all ease together.
    pub fn recall(&mut self, to: Pose, now: f64) {
        self.glide_to(to, now, RECALL_SECONDS);
    }

    /// Change the lens to `fov_y` keeping the model the size it is on screen, so the camera dollies
    /// in or out as the view flattens or opens up (it eases there, like a snap).
    pub fn set_lens(&mut self, fov_y: f32, now: f64) {
        let fov_y = fov_y.clamp(0.05, 2.5);
        let size = self.pose().size();
        let to = Pose { fov_y, distance: size / (fov_y * 0.5).tan(), ..self.pose() };
        self.glide_to(to, now, SNAP_SECONDS);
    }

    /// Switch between perspective and orthographic. The model keeps its size at the target, so
    /// only the perspective changes.
    pub fn set_ortho(&mut self, ortho: bool) {
        self.gliding = None;
        self.ortho = ortho;
    }

    fn glide_to(&mut self, to: Pose, now: f64, seconds: f64) {
        let from = self.pose();
        // Perspective while it moves unless both ends are orthographic; the end settles it.
        self.ortho = from.ortho && to.ortho;
        self.gliding = Some(Glide { from, to, began: now, seconds });
    }

    /// Whether a snap or a recall is still moving.
    pub fn snapping(&self) -> bool {
        self.gliding.is_some()
    }

    /// The axis view a snap is on its way to, if that is what is moving.
    pub fn snapping_to(&self) -> Option<Snap> {
        let g = self.gliding?;
        Snap::ALL.into_iter().find(|s| g.to.rot.dot(s.rotation()).abs() > 0.99995)
    }

    /// Carry on a snap or a recall to `now`; true while it's still moving.
    pub fn tick(&mut self, now: f64) -> bool {
        let Some(g) = self.gliding else { return false };
        let t = ((now - g.began) / g.seconds).clamp(0.0, 1.0) as f32;
        if t >= 1.0 {
            self.target = g.to.target;
            self.distance = g.to.distance;
            self.rot = g.to.rot;
            self.fov_y = g.to.fov_y;
            self.ortho = g.to.ortho;
            self.gliding = None;
            return false;
        }
        // Slows into the stop.
        let eased = 1.0 - (1.0 - t).powi(3);
        self.rot = g.from.rot.slerp(g.to.rot, eased).normalize();
        self.target = g.from.target.lerp(g.to.target, eased);
        // The size across the view moves by ratio, so a long way in or out feels even; the lens by
        // the tangent of half its angle, which is what the picture's width follows.
        let size = g.from.size() * (g.to.size() / g.from.size()).powf(eased);
        let tan = (g.from.fov_y * 0.5).tan() * (1.0 - eased) + (g.to.fov_y * 0.5).tan() * eased;
        self.fov_y = 2.0 * tan.atan();
        self.distance = size / tan;
        true
    }

    /// Stop a snap or recall that's moving, where it is (the user took hold of the view).
    pub fn cancel_snap(&mut self) {
        self.gliding = None;
    }

    /// The snapped view the camera is looking along, if it is exactly (or nearly).
    pub fn snapped(&self) -> Option<Snap> {
        Snap::ALL.into_iter().find(|s| self.rot.dot(s.rotation()).abs() > 0.99995)
    }

    /// Frame a bounding sphere so it fills most of the view, facing the way it faces now.
    pub fn frame(&mut self, center: Vec3, radius: f32) {
        self.target = center;
        self.distance = radius / (self.fov_y * 0.5).sin() * 1.15;
    }

    /// Stand the camera upright again, about the middle of the view (after free turning).
    pub fn make_level(&mut self) {
        let (yaw, pitch) = self.yaw_pitch();
        self.rot = Self::level(yaw, pitch.clamp(-MAX_PITCH, MAX_PITCH));
    }

    /// Turn the model by a drag of `dx`, `dy` points about `pivot`, which stays where it is on
    /// screen. The model follows the drag.
    /// Swing round `pivot` by `radians`, up staying up: for the turntable, round the model's
    /// middle wherever the view has been moved to.
    pub fn orbit(&mut self, radians: f32, pivot: Vec3) {
        self.turn(radians / TURN_PER_POINT, 0.0, pivot, Turning::Turntable);
    }

    /// A step of the turntable, `yaw` and `pitch` in radians (the number pad's 4, 6, 8 and 2), the same way a drag turns it.
    pub fn step_turn(&mut self, yaw: f32, pitch: f32, pivot: Vec3) {
        self.cancel_snap();
        self.turn(-yaw / TURN_PER_POINT, pitch / TURN_PER_POINT, pivot, Turning::Turntable);
    }

    pub fn turn(&mut self, dx: f32, dy: f32, pivot: Vec3, turning: Turning) {
        let old = self.rot;
        let new = match turning {
            Turning::Turntable => {
                let (yaw, pitch) = self.yaw_pitch();
                Self::level(yaw - dx * TURN_PER_POINT, (pitch + dy * TURN_PER_POINT).clamp(-MAX_PITCH, MAX_PITCH))
            }
            Turning::Free => {
                let axis = old * Vec3::Y * dx + old * Vec3::X * dy;
                let len = axis.length();
                if len < 1e-6 {
                    return;
                }
                (Quat::from_axis_angle(axis / len, -len * TURN_PER_POINT) * old).normalize()
            }
        };
        // The camera swings round the pivot by however much it turned.
        let q = new * old.inverse();
        self.target = pivot + q * (self.target - pivot);
        self.rot = new;
    }

    /// Pan so a point `depth` in front of the camera follows the cursor exactly.
    /// `viewport_h` in points.
    pub fn pan(&mut self, dx: f32, dy: f32, viewport_h: f32, depth: f32) {
        let world_per_point = self.world_per_point(depth, viewport_h);
        let (right, up) = (self.rot * Vec3::X, self.rot * Vec3::Y);
        self.target += (-right * dx + up * dy) * world_per_point;
    }

    /// How far in front of the camera a point is, along the view direction.
    pub fn depth_of(&self, point: Vec3) -> f32 {
        (point - self.eye()).dot(self.forward())
    }

    /// Positive `steps` zoom in, towards `towards` when given (which then stays put on screen),
    /// else towards the middle of the view.
    pub fn zoom(&mut self, steps: f32, towards: Option<Vec3>) {
        let factor = 0.88f32.powf(steps);
        let distance = (self.distance * factor).clamp(1e-3, 1e5);
        let factor = distance / self.distance;
        if let Some(p) = towards {
            if self.ortho {
                // No eye to slide: move the target across the view so `p` keeps its place.
                let off = p - self.target;
                let across = off - self.forward() * off.dot(self.forward());
                self.target += across * (1.0 - factor);
            } else {
                // Slide the eye along its line to `p`, so `p` stays under the cursor.
                let eye = p + (self.eye() - p) * factor;
                self.target = eye + self.forward() * distance;
            }
        }
        self.distance = distance;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(cam: &OrbitCamera, p: Vec3) -> Vec3 {
        (cam.projection(1.5) * cam.view()).project_point3(p)
    }

    #[test]
    fn snaps_look_along_their_axis_with_the_model_upright() {
        for (snap, from, up) in [
            (Snap::Front, Vec3::Z, Vec3::Y),
            (Snap::Back, Vec3::NEG_Z, Vec3::Y),
            (Snap::Right, Vec3::X, Vec3::Y),
            (Snap::Left, Vec3::NEG_X, Vec3::Y),
            (Snap::Top, Vec3::Y, Vec3::NEG_Z),
            (Snap::Bottom, Vec3::NEG_Y, Vec3::Z),
        ] {
            let mut cam = OrbitCamera::default();
            cam.rot = snap.rotation();
            assert!((cam.eye() - from * cam.distance).length() < 1e-5, "{snap:?}");
            assert!((cam.rot * Vec3::Y - up).length() < 1e-5, "{snap:?}");
            assert_eq!(cam.snapped(), Some(snap));
        }
        assert_eq!(OrbitCamera::default().snapped(), None);
    }

    #[test]
    fn a_snap_arrives_exactly() {
        let mut cam = OrbitCamera::default();
        cam.snap_to(Snap::Top, 10.0);
        assert!(cam.tick(10.1));
        assert!(!cam.tick(11.0));
        assert!(cam.rot.abs_diff_eq(Snap::Top.rotation(), 1e-6));
        assert!(!cam.snapping());
    }

    #[test]
    fn orthographic_keeps_parallel_lines_parallel_and_the_target_where_it_was() {
        let mut cam = OrbitCamera::default();
        cam.ortho = true;
        cam.rot = Snap::Front.rotation();
        let vp = cam.projection(1.5) * cam.view();
        // Two points the same height at different depths land the same height on screen.
        let near = vp.project_point3(Vec3::new(0.3, 0.2, 1.0));
        let far = vp.project_point3(Vec3::new(0.3, 0.2, -2.0));
        assert!((near.x - far.x).abs() < 1e-5 && (near.y - far.y).abs() < 1e-5);
        assert!(vp.project_point3(cam.target).truncate().length() < 1e-5);
        // As big at the target as perspective draws it.
        let persp = OrbitCamera { ortho: false, rot: Snap::Front.rotation(), ..OrbitCamera::default() };
        let p = (persp.projection(1.5) * persp.view()).project_point3(Vec3::new(0.3, 0.2, 0.0));
        let o = vp.project_point3(Vec3::new(0.3, 0.2, 0.0));
        assert!((p.x - o.x).abs() < 1e-4 && (p.y - o.y).abs() < 1e-4);
        // Anything in front of or behind the camera is still inside the depth range.
        assert!(near.z > 0.0 && near.z < 1.0 && vp.project_point3(Vec3::new(0.0, 0.0, 400.0)).z < 1.0);
    }

    #[test]
    fn orthographic_zoom_keeps_the_point_under_the_cursor() {
        let mut cam = OrbitCamera::default();
        cam.ortho = true;
        let p = Vec3::new(0.7, -0.4, 0.3);
        let before = screen(&cam, p);
        cam.zoom(3.0, Some(p));
        let after = screen(&cam, p);
        assert!((before.x - after.x).abs() < 1e-4 && (before.y - after.y).abs() < 1e-4);
    }

    #[test]
    fn level_matches_the_old_yaw_pitch_camera() {
        let cam = OrbitCamera::default();
        let (yaw, pitch) = (0.65f32, 0.38f32);
        let dir = Vec3::new(pitch.cos() * yaw.sin(), pitch.sin(), pitch.cos() * yaw.cos());
        assert!((cam.eye() - (cam.target + dir * cam.distance)).length() < 1e-5);
        let old = Mat4::look_at_rh(cam.eye(), cam.target, Vec3::Y);
        assert!(cam.view().abs_diff_eq(old, 1e-5));
        let (y, p) = cam.yaw_pitch();
        assert!((y - yaw).abs() < 1e-5 && (p - pitch).abs() < 1e-5);
    }

    #[test]
    fn the_pivot_stays_put_on_screen() {
        for turning in [Turning::Turntable, Turning::Free] {
            let mut cam = OrbitCamera::default();
            let pivot = Vec3::new(0.6, -0.3, 0.4);
            let before = screen(&cam, pivot);
            cam.turn(37.0, -21.0, pivot, turning);
            cam.turn(-5.0, 60.0, pivot, turning);
            let after = screen(&cam, pivot);
            assert!((before - after).truncate().length() < 1e-4, "{turning:?}: {before} -> {after}");
        }
    }

    #[test]
    fn turntable_keeps_up_up() {
        let mut cam = OrbitCamera::default();
        cam.turn(120.0, 300.0, Vec3::ZERO, Turning::Turntable);
        let right = cam.rot * Vec3::X;
        assert!(right.y.abs() < 1e-5);
        assert!(cam.yaw_pitch().1 <= MAX_PITCH + 1e-5);
    }

    #[test]
    fn zoom_towards_a_point_keeps_it_under_the_cursor() {
        let mut cam = OrbitCamera::default();
        let p = Vec3::new(0.7, 0.2, -0.1);
        let before = screen(&cam, p);
        cam.zoom(3.0, Some(p));
        let after = screen(&cam, p);
        assert!((before - after).truncate().length() < 1e-4);
        assert!(cam.distance < 4.0);
    }

    #[test]
    fn pan_moves_a_point_at_its_depth_with_the_cursor() {
        let mut cam = OrbitCamera::default();
        let p = Vec3::new(0.3, 0.1, 0.2);
        let h = 800.0;
        let before = screen(&cam, p);
        cam.pan(40.0, -25.0, h, cam.depth_of(p));
        let after = screen(&cam, p);
        // NDC spans 2 over the viewport height.
        let moved = (after - before).truncate() * h / 2.0;
        assert!((moved.y - 25.0).abs() < 1e-2 && (moved.x * 1.5 - 40.0).abs() < 1e-2, "{moved}");
    }

    #[test]
    fn focal_lengths_round_trip_and_the_presets_are_never_fisheye() {
        for mm in FOCAL_PRESETS {
            assert!((focal_for_fov(fov_for_focal(mm)) - mm).abs() < 1e-3);
            assert_eq!(preset_for_fov(fov_for_focal(mm)), Some(mm));
        }
        // 50 mm on a full-frame sensor is 27 degrees tall; the widest preset stays under 60.
        assert!((fov_for_focal(50.0).to_degrees() - 26.99).abs() < 0.05);
        assert!(fov_for_focal(24.0).to_degrees() < 60.0);
        assert_eq!(preset_for_fov(fov_for_focal(60.0)), None);
        assert!((focal_for_fov(OrbitCamera::default().fov_y) - DEFAULT_FOCAL).abs() < 1e-3);
    }

    #[test]
    fn changing_the_lens_keeps_the_model_the_size_it_was() {
        // Square on, so a point beside the target is as far as the target is.
        let mut cam = OrbitCamera { rot: Quat::IDENTITY, ..OrbitCamera::default() };
        let width = |cam: &OrbitCamera| (screen(cam, Vec3::new(0.5, 0.0, 0.0)) - screen(cam, Vec3::ZERO)).length();
        let before = width(&cam);
        for mm in FOCAL_PRESETS {
            cam.set_lens(fov_for_focal(mm), 0.0);
            assert!(cam.tick(0.1));
            assert!(!cam.tick(5.0));
            assert!((cam.fov_y - fov_for_focal(mm)).abs() < 1e-5);
            assert!((width(&cam) - before).abs() < 1e-3, "{mm} mm");
        }
        // A longer lens stands further back.
        let mut near = OrbitCamera::default();
        near.set_lens(fov_for_focal(24.0), 0.0);
        near.tick(5.0);
        assert!(near.distance < OrbitCamera::default().distance && cam.distance > OrbitCamera::default().distance);
    }

    #[test]
    fn a_lens_glide_keeps_the_size_all_the_way() {
        let mut cam = OrbitCamera::default();
        let size = cam.distance * (cam.fov_y * 0.5).tan();
        cam.set_lens(fov_for_focal(135.0), 0.0);
        for t in [0.03, 0.08, 0.14, 0.2, 0.27] {
            cam.tick(t);
            assert!((cam.distance * (cam.fov_y * 0.5).tan() - size).abs() < 1e-4, "at {t}");
        }
    }

    #[test]
    fn switching_to_orthographic_keeps_the_size_at_the_target() {
        let mut cam = OrbitCamera { rot: Quat::IDENTITY, ..OrbitCamera::default() };
        let before = screen(&cam, Vec3::new(0.5, 0.2, 0.0));
        cam.set_ortho(true);
        let after = screen(&cam, Vec3::new(0.5, 0.2, 0.0));
        assert!((after - before).truncate().length() < 1e-4, "{before:?} {after:?}");
    }

    #[test]
    fn recalling_a_view_arrives_exactly_and_eases_every_part() {
        let mut cam = OrbitCamera::default();
        let to = Pose { target: Vec3::new(1.0, 2.0, 3.0), distance: 9.0, rot: Snap::Right.rotation(), fov_y: fov_for_focal(135.0), ortho: true };
        cam.recall(to, 1.0);
        assert!(!cam.ortho || to.ortho, "perspective while it moves");
        assert!(cam.tick(1.2));
        assert!(cam.target.x > 0.0 && cam.target.x < 1.0);
        assert!(cam.distance > 4.0 && cam.distance < 9.5);
        assert!(!cam.ortho);
        assert!(!cam.tick(3.0));
        assert_eq!(cam.pose(), to);
        assert!(!cam.snapping());
    }

    #[test]
    fn a_snap_names_where_it_is_going() {
        let mut cam = OrbitCamera::default();
        assert_eq!(cam.snapping_to(), None);
        cam.snap_to(Snap::Left, 0.0);
        assert_eq!(cam.snapping_to(), Some(Snap::Left));
        cam.cancel_snap();
        assert_eq!(cam.snapping_to(), None);
    }
}

#[cfg(test)]
mod soak {
    use super::*;

    #[test]
    fn free_turning_stays_finite() {
        let mut cam = OrbitCamera::default();
        cam.frame(Vec3::new(0.0, 0.9, 0.0), 1.0);
        let pivot = Vec3::new(-0.4, 1.1, 0.1);
        for i in 0..2000 {
            let (dx, dy) = ((i as f32 * 0.37).sin() * 3.0, (i as f32 * 0.21).cos() * 2.0);
            cam.turn(dx, dy, pivot, Turning::Free);
            assert!(cam.rot.is_finite() && cam.target.is_finite(), "step {i}: {:?} {:?}", cam.rot, cam.target);
        }
        for i in 0..200 {
            cam.turn(1e-3 * i as f32, 0.0, pivot, Turning::Free);
            cam.turn(0.0, 1e-7, pivot, Turning::Free);
            assert!(cam.rot.is_finite() && cam.target.is_finite(), "tiny {i}");
        }
    }

    #[test]
    fn an_object_sees_the_view_in_its_own_units() {
        let cam = OrbitCamera { target: Vec3::new(0.5, 0.2, -0.1), distance: 6.0, ..OrbitCamera::default() };
        let object = glam::Affine3A::from_scale_rotation_translation(Vec3::splat(2.5), Quat::from_rotation_y(0.9) * Quat::from_rotation_x(0.3), Vec3::new(1.0, -2.0, 0.5));
        let mine = cam.in_frame(object);
        // A point of the object lands on the same pixel through either camera.
        let local = Vec3::new(0.4, -0.3, 0.2);
        let (a, b) = (cam.projection(1.5) * cam.view() * object.transform_point3(local).extend(1.0), mine.projection(1.5) * mine.view() * local.extend(1.0));
        assert!(((a.truncate() / a.w) - (b.truncate() / b.w)).length() < 1e-4);
        // Depth and size are the object's own: 2.5 times fewer units.
        assert!((cam.depth_of(object.transform_point3(local)) / mine.depth_of(local) - 2.5).abs() < 1e-3);
        assert!((cam.world_per_point(5.0, 700.0) / mine.world_per_point(5.0 / 2.5, 700.0) - 2.5).abs() < 1e-4);
        // And an identity placement is the same camera.
        assert!((cam.in_frame(glam::Affine3A::IDENTITY).view() - cam.view()).abs_diff_eq(glam::Mat4::ZERO, 1e-7));
    }
}
