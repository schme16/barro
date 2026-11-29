//! The gizmo's maths: where its handles are on the screen, which one a point of the view is on, and what a drag on each does. Arrows
//! move along an axis, the little squares between them move across a plane, rings turn about an axis, the boxes on the arrows and the
//! one at the middle scale. Nothing here draws or touches a window (`app/gizmo.rs` does that), so it's tested with plain numbers.
//!
//! Every handle is sized in points on the screen, not in the world, so the gizmo is as easy to grab on a far-off small model as on a big
//! near one, and the hit areas are wide (a pen's tip is not a mouse pointer).

use egui::{Pos2, Rect};
use glam::{Affine3A, Mat3, Mat4, Quat, Vec3};

use crate::camera::OrbitCamera;

/// How long an arrow is on the screen, in points.
pub const SIZE_PX: f32 = 120.0;
/// How close, in points, the pointer has to be to a handle's line to take it (a pen's tip is wider than it looks).
pub const HIT_LINE: f32 = 14.0;
/// And to a box or the middle.
pub const HIT_BOX: f32 = 16.0;

/// Where on an arrow (as a share of its length) each part sits: the arrow runs from `ARROW.0` to 1, the scale box sits at `BOX`,
/// the turning ring has radius `RING`, and the plane square reaches from `PLANE.0` to `PLANE.1` along both its axes.
pub const ARROW: (f32, f32) = (0.12, 1.0);
pub const BOX: f32 = 0.5;
pub const RING: f32 = 0.74;
pub const PLANE: (f32, f32) = (0.16, 0.38);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Handle {
    /// Along axis 0, 1 or 2.
    Move(usize),
    /// Across the plane whose normal is axis 0, 1 or 2.
    Plane(usize),
    /// About axis 0, 1 or 2.
    Turn(usize),
    /// Stretch along axis 0, 1 or 2 (in an object, which can only be scaled whole, the same as the middle).
    Scale(usize),
    /// Scale all ways at once.
    Uniform,
}

/// The view as the gizmo needs it: the camera's matrices once, and the view's rectangle.
pub struct Space {
    vp: Mat4,
    inv: Mat4,
    pub rect: Rect,
    pub cam: OrbitCamera,
}

impl Space {
    pub fn new(cam: &OrbitCamera, rect: Rect) -> Space {
        let aspect = rect.width() / rect.height().max(1.0);
        let vp = cam.projection(aspect) * cam.view();
        Space { vp, inv: vp.inverse(), rect, cam: cam.clone() }
    }

    /// Where a point of the world falls on the view, if it's in front of the camera.
    pub fn at(&self, p: Vec3) -> Option<Pos2> {
        let clip = self.vp * p.extend(1.0);
        (clip.w > 1e-6).then(|| {
            let ndc = clip.truncate() / clip.w;
            Pos2::new(self.rect.min.x + (ndc.x + 1.0) * 0.5 * self.rect.width(), self.rect.min.y + (1.0 - ndc.y) * 0.5 * self.rect.height())
        })
    }

    /// The ray through a point of the view: where it starts and its direction.
    pub fn ray(&self, p: Pos2) -> (Vec3, Vec3) {
        let x = (p.x - self.rect.min.x) / self.rect.width() * 2.0 - 1.0;
        let y = 1.0 - (p.y - self.rect.min.y) / self.rect.height() * 2.0;
        let near = self.inv.project_point3(Vec3::new(x, y, 0.0));
        let far = self.inv.project_point3(Vec3::new(x, y, 1.0));
        (near, (far - near).normalize_or(Vec3::NEG_Z))
    }

    /// How far one point of the screen is in the world at `at`.
    pub fn per_point(&self, at: Vec3) -> f32 {
        self.cam.world_per_point(self.cam.depth_of(at), self.rect.height())
    }
}

/// Where the gizmo stands and how big it is in the world (an arrow's length).
#[derive(Clone, Copy, Debug)]
pub struct Gizmo {
    pub pivot: Vec3,
    pub axes: [Vec3; 3],
    pub len: f32,
}

fn dist_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let l2 = ab.length_sq();
    let t = if l2 < 1e-6 { 0.0 } else { ((p - a).dot(ab) / l2).clamp(0.0, 1.0) };
    (p - (a + ab * t)).length()
}

fn inside(poly: &[Pos2; 4], p: Pos2) -> bool {
    let mut sign = 0.0f32;
    for i in 0..4 {
        let (a, b) = (poly[i], poly[(i + 1) % 4]);
        let c = (b - a).x * (p - a).y - (b - a).y * (p - a).x;
        if c.abs() < 1e-6 {
            continue;
        }
        if sign == 0.0 {
            sign = c.signum();
        } else if c.signum() != sign {
            return false;
        }
    }
    true
}

impl Gizmo {
    /// A gizmo at `pivot` on the axes `axes`, as long on the screen as `SIZE_PX` at that depth.
    pub fn new(space: &Space, pivot: Vec3, axes: [Vec3; 3]) -> Gizmo {
        Gizmo { pivot, axes, len: SIZE_PX * space.per_point(pivot) }
    }

    pub fn arrow(&self, i: usize) -> (Vec3, Vec3) {
        (self.pivot + self.axes[i] * self.len * ARROW.0, self.pivot + self.axes[i] * self.len * ARROW.1)
    }

    pub fn box_at(&self, i: usize) -> Vec3 {
        self.pivot + self.axes[i] * self.len * BOX
    }

    /// The four corners of axis `i`'s plane square.
    pub fn plane(&self, i: usize) -> [Vec3; 4] {
        let (a, b) = (self.axes[(i + 1) % 3], self.axes[(i + 2) % 3]);
        let (lo, hi) = (PLANE.0 * self.len, PLANE.1 * self.len);
        [self.pivot + a * lo + b * lo, self.pivot + a * hi + b * lo, self.pivot + a * hi + b * hi, self.pivot + a * lo + b * hi]
    }

    /// Points round the ring that turns about axis `i`.
    pub fn ring(&self, i: usize, steps: usize) -> Vec<Vec3> {
        let (a, b) = (self.axes[(i + 1) % 3], self.axes[(i + 2) % 3]);
        (0..steps).map(|k| {
            let t = std::f32::consts::TAU * k as f32 / steps as f32;
            self.pivot + (a * t.cos() + b * t.sin()) * self.len * RING
        }).collect()
    }

    /// Which ring the point `at` is on, if any (the bend, the twist and the bones turn by rings alone).
    pub fn pick_turn(&self, space: &Space, at: Pos2) -> Option<Handle> {
        let mut best: Option<(f32, usize)> = None;
        for i in 0..3 {
            let ring: Vec<Option<Pos2>> = self.ring(i, 72).into_iter().map(|p| space.at(p)).collect();
            let near = (0..ring.len()).filter_map(|k| Some(dist_to_segment(at, ring[k]?, ring[(k + 1) % ring.len()]?))).fold(f32::MAX, f32::min);
            if near < HIT_LINE - 2.0 && best.is_none_or(|(s, _)| near < s) {
                best = Some((near, i));
            }
        }
        best.map(|(_, i)| Handle::Turn(i))
    }

    /// Which handle the point `at` is on, if any, and how close it is: the nearest wins, the boxes and the middle a little ahead of
    /// the arrows they sit on, so a box on an arrow can be taken.
    pub fn pick(&self, space: &Space, at: Pos2) -> Option<Handle> {
        let mut best: Option<(f32, Handle)> = None;
        let mut offer = |score: f32, h: Handle| {
            if best.is_none_or(|(s, _)| score < s) {
                best = Some((score, h));
            }
        };
        let Some(centre) = space.at(self.pivot) else { return None };
        let d = (at - centre).length();
        if d < HIT_BOX + 2.0 {
            offer(d - 8.0, Handle::Uniform);
        }
        for i in 0..3 {
            if let Some(b) = space.at(self.box_at(i)) {
                let d = (at - b).length();
                if d < HIT_BOX {
                    offer(d - 6.0, Handle::Scale(i));
                }
            }
            let (a, z) = self.arrow(i);
            if let (Some(a), Some(z)) = (space.at(a), space.at(z)) {
                let d = dist_to_segment(at, a, z);
                if d < HIT_LINE {
                    offer(d, Handle::Move(i));
                }
            }
            let quad = self.plane(i);
            if let (Some(p0), Some(p1), Some(p2), Some(p3)) = (space.at(quad[0]), space.at(quad[1]), space.at(quad[2]), space.at(quad[3])) {
                let poly = [p0, p1, p2, p3];
                if inside(&poly, at) {
                    offer(-2.0, Handle::Plane(i));
                } else {
                    let d = (0..4).map(|k| dist_to_segment(at, poly[k], poly[(k + 1) % 4])).fold(f32::MAX, f32::min);
                    if d < 5.0 {
                        offer(d - 1.0, Handle::Plane(i));
                    }
                }
            }
            let ring: Vec<Option<Pos2>> = self.ring(i, 72).into_iter().map(|p| space.at(p)).collect();
            let mut near = f32::MAX;
            for k in 0..ring.len() {
                if let (Some(a), Some(b)) = (ring[k], ring[(k + 1) % ring.len()]) {
                    near = near.min(dist_to_segment(at, a, b));
                }
            }
            if near < HIT_LINE - 2.0 {
                offer(near + 1.0, Handle::Turn(i));
            }
        }
        best.map(|(_, h)| h)
    }
}

/// What the pointer wants now, in the scene: how far to move, the turn, and the stretch along each axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Delta {
    pub shift: Vec3,
    pub axis: Vec3,
    pub angle: f32,
    /// Along each of the gizmo's axes (all the same for a uniform scale).
    pub stretch: Vec3,
}

impl Delta {
    pub const NONE: Delta = Delta { shift: Vec3::ZERO, axis: Vec3::Y, angle: 0.0, stretch: Vec3::ONE };

    /// The one number a whole-object scale takes from this: the stretch the handle asked for.
    pub fn whole(&self, handle: Handle) -> f32 {
        match handle {
            Handle::Scale(i) => self.stretch[i],
            _ => self.stretch.x,
        }
    }

    /// An object's placement after this, from `before`: moved, turned and scaled (the whole way, by `whole`) about `pivot`. The scale
    /// stays within what the card and the maths can hold.
    pub fn placed(&self, before: Affine3A, pivot: Vec3, whole: f32) -> Affine3A {
        let now = before.matrix3.x_axis.length();
        let f = (now * whole).clamp(1e-3, 1e3) / now;
        let about = Affine3A::from_translation(pivot) * Affine3A::from_quat(Quat::from_axis_angle(self.axis, self.angle)) * Affine3A::from_scale(Vec3::splat(f)) * Affine3A::from_translation(-pivot);
        Affine3A::from_translation(self.shift) * about * before
    }
}

/// Snapping while a modifier is held: a grid for moves, steps for turns, tenths for scale.
#[derive(Clone, Copy, Debug, Default)]
pub struct Snap {
    pub on: bool,
    /// The grid, in world units.
    pub grid: f32,
}

pub const SNAP_DEGREES: f32 = 15.0;

/// A grid that suits a gizmo this long: a power of ten, or half or a fifth of one, near a quarter of an arrow.
pub fn nice_grid(len: f32) -> f32 {
    let target = (len * 0.25).max(1e-6);
    let mag = 10f32.powf(target.log10().floor());
    let r = target / mag;
    mag * if r < 1.5 { 1.0 } else if r < 3.5 { 2.0 } else if r < 7.5 { 5.0 } else { 10.0 }
}

fn round_to(x: f32, step: f32) -> f32 {
    if step <= 0.0 { x } else { (x / step).round() * step }
}

/// How a drag on one handle goes: what it began from, and the maths for what the pointer has done since.
#[derive(Clone, Debug)]
pub struct Drag {
    pub handle: Handle,
    gizmo: Gizmo,
    start: Pos2,
    /// Where on the axis (a move), or the plane (a plane move or a turn), the pointer began, in the world.
    first: f32,
    first_hit: Vec3,
    /// A turn by the pointer's angle about the pivot (a ring seen well from the front), or along the ring's own tangent on the screen.
    by_angle: bool,
    tangent: Pos2,
    ring_px: f32,
    base: Vec3,
    reach0: f32,
}

/// Where a ray comes closest to the line through `p0` along `a` (unit), as a distance along the line, or `None` when they're too near parallel.
fn along_line(p0: Vec3, a: Vec3, o: Vec3, d: Vec3) -> Option<f32> {
    let w0 = p0 - o;
    let b = a.dot(d);
    let denom = 1.0 - b * b;
    if denom < 1e-3 {
        return None;
    }
    Some((b * d.dot(w0) - a.dot(w0)) / denom)
}

/// Where a ray meets the plane through `p0` with normal `n`, unless it is nearly along it.
fn on_plane(p0: Vec3, n: Vec3, o: Vec3, d: Vec3) -> Option<Vec3> {
    let k = n.dot(d);
    if k.abs() < 0.05 {
        return None;
    }
    let t = n.dot(p0 - o) / k;
    Some(o + d * t)
}

/// The angle of `v` about `n`, measured from a direction across it (anticlockwise seen from the tip of `n`).
fn angle_about(n: Vec3, v: Vec3) -> f32 {
    let e1 = n.any_orthonormal_vector();
    let e2 = n.cross(e1);
    v.dot(e2).atan2(v.dot(e1))
}

fn wrap(a: f32) -> f32 {
    let t = std::f32::consts::TAU;
    a - t * (a / t).round()
}

impl Drag {
    pub fn begin(space: &Space, gizmo: Gizmo, handle: Handle, at: Pos2) -> Drag {
        let (o, d) = space.ray(at);
        let mut drag = Drag { handle, gizmo, start: at, first: 0.0, first_hit: gizmo.pivot, by_angle: false, tangent: Pos2::ZERO, ring_px: SIZE_PX * RING, base: Vec3::ZERO, reach0: 1.0 };
        match handle {
            Handle::Move(i) => drag.first = along_line(gizmo.pivot, gizmo.axes[i], o, d).unwrap_or(0.0),
            Handle::Plane(i) => drag.first_hit = on_plane(gizmo.pivot, gizmo.axes[i], o, d).unwrap_or(gizmo.pivot),
            Handle::Turn(i) => {
                let n = gizmo.axes[i];
                if n.dot(d).abs() >= 0.25
                    && let Some(h) = on_plane(gizmo.pivot, n, o, d)
                {
                    drag.by_angle = true;
                    drag.first = angle_about(n, h - gizmo.pivot);
                } else {
                    // Seen edge on, the pointer's angle means little: go by how far it travels along the ring where it was taken.
                    let ring = gizmo.ring(i, 96);
                    let near = ring.iter().enumerate().filter_map(|(k, p)| space.at(*p).map(|s| (k, s))).min_by(|a, b| (a.1 - at).length().total_cmp(&(b.1 - at).length()));
                    if let Some((k, s)) = near {
                        let p = ring[k];
                        let ahead = n.cross(p - gizmo.pivot).normalize_or(Vec3::X) * gizmo.len * 0.05;
                        if let Some(s2) = space.at(p + ahead) {
                            let t = s2 - s;
                            if t.length() > 1e-4 {
                                drag.tangent = Pos2::new(t.x / t.length(), t.y / t.length());
                            }
                        }
                    }
                }
            }
            Handle::Scale(i) => {
                if let (Some(c), Some(b)) = (space.at(gizmo.pivot), space.at(gizmo.box_at(i))) {
                    let v = b - c;
                    if v.length() > 18.0 {
                        let u = v / v.length();
                        drag.tangent = Pos2::new(u.x, u.y);
                        drag.reach0 = (at - c).dot(v) / v.length();
                        drag.base = Vec3::new(c.x, c.y, 0.0);
                    }
                }
            }
            Handle::Uniform => {}
        }
        drag
    }

    /// What the pointer at `at` asks for now, measured from where the drag began.
    pub fn solve(&self, space: &Space, at: Pos2, snap: Snap) -> Delta {
        let g = &self.gizmo;
        let (o, d) = space.ray(at);
        let mut out = Delta::NONE;
        match self.handle {
            Handle::Move(i) => {
                if let Some(t) = along_line(g.pivot, g.axes[i], o, d) {
                    let mut dt = t - self.first;
                    if snap.on {
                        dt = round_to(dt, snap.grid);
                    }
                    out.shift = g.axes[i] * dt;
                }
            }
            Handle::Plane(i) => {
                if let Some(h) = on_plane(g.pivot, g.axes[i], o, d) {
                    let mut s = h - self.first_hit;
                    if snap.on {
                        let (a, b) = (g.axes[(i + 1) % 3], g.axes[(i + 2) % 3]);
                        s = a * round_to(s.dot(a), snap.grid) + b * round_to(s.dot(b), snap.grid);
                    }
                    out.shift = s;
                }
            }
            Handle::Turn(i) => {
                let n = g.axes[i];
                let mut a = if self.by_angle {
                    on_plane(g.pivot, n, o, d).map_or(0.0, |h| wrap(angle_about(n, h - g.pivot) - self.first))
                } else {
                    let m = at - self.start;
                    (m.x * self.tangent.x + m.y * self.tangent.y) / self.ring_px
                };
                if snap.on {
                    a = round_to(a, SNAP_DEGREES.to_radians());
                }
                out.axis = n;
                out.angle = a;
            }
            Handle::Scale(i) => {
                let f = if self.base != Vec3::ZERO && self.reach0.abs() > 4.0 {
                    let c = Pos2::new(self.base.x, self.base.y);
                    (((at - c).x * self.tangent.x + (at - c).y * self.tangent.y) / self.reach0).max(0.05)
                } else {
                    self.by_travel(at)
                };
                let f = if snap.on { round_to(f, 0.1).max(0.1) } else { f };
                out.stretch[i] = f;
                // An object takes it whole, and a pose along the axis only; the caller picks with `Delta::whole`.
            }
            Handle::Uniform => {
                let f = self.by_travel(at);
                let f = if snap.on { round_to(f, 0.1).max(0.1) } else { f };
                out.stretch = Vec3::splat(f);
            }
        }
        out
    }

    /// A scale from how far the pointer has gone right and up since the drag began (a middle box has no direction to follow).
    fn by_travel(&self, at: Pos2) -> f32 {
        let m = at - self.start;
        ((m.x - m.y) / 160.0).exp().clamp(0.05, 20.0)
    }
}

/// The axes of the gizmo: the scene's own, or the object's (turned and unscaled).
pub fn axes(object: Affine3A, local: bool) -> [Vec3; 3] {
    if local {
        let m = Mat3::from_quat(Quat::from_mat3a(&(object.matrix3 * (1.0 / object.matrix3.x_axis.length().max(1e-9)))).normalize());
        [m.x_axis, m.y_axis, m.z_axis]
    } else {
        [Vec3::X, Vec3::Y, Vec3::Z]
    }
}

/// A pose change worked from what the pointer asks for (in the scene), put in the object's own space where the clay is.
pub fn pose_op(g: &Gizmo, delta: &Delta, handle: Handle, object: Affine3A) -> crate::pose::Op {
    let inv = object.inverse();
    let dir = |v: Vec3| inv.transform_vector3(v).normalize_or(v);
    let stretch = match handle {
        Handle::Scale(_) | Handle::Uniform => delta.stretch,
        _ => Vec3::ONE,
    };
    crate::pose::Op {
        pivot: inv.transform_point3(g.pivot),
        shift: inv.transform_vector3(delta.shift),
        axis: dir(delta.axis),
        angle: delta.angle,
        basis: Mat3::from_cols(dir(g.axes[0]), dir(g.axes[1]), dir(g.axes[2])),
        stretch,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space() -> Space {
        let cam = OrbitCamera::default();
        Space::new(&cam, Rect::from_min_size(Pos2::ZERO, egui::vec2(1000.0, 700.0)))
    }

    fn gizmo(s: &Space, pivot: Vec3) -> Gizmo {
        Gizmo::new(s, pivot, [Vec3::X, Vec3::Y, Vec3::Z])
    }

    #[test]
    fn the_gizmo_is_the_same_size_on_the_screen_near_or_far() {
        let mut s = space();
        let near = gizmo(&s, Vec3::ZERO);
        let (a, z) = near.arrow(1);
        let px = (s.at(z).unwrap() - s.at(a).unwrap()).length();
        s.cam.distance *= 5.0;
        let s = Space::new(&s.cam, s.rect);
        let far = gizmo(&s, Vec3::ZERO);
        let (a, z) = far.arrow(1);
        let far_px = (s.at(z).unwrap() - s.at(a).unwrap()).length();
        assert!((px - far_px).abs() / px < 0.05, "{px} against {far_px}");
        assert!(far.len > near.len * 4.0);
    }

    #[test]
    fn each_handle_is_found_where_it_is_drawn() {
        let s = space();
        let g = gizmo(&s, Vec3::ZERO);
        for i in 0..3 {
            let tip = g.pivot + g.axes[i] * g.len * 0.95;
            if let Some(p) = s.at(tip) {
                assert_eq!(g.pick(&s, p), Some(Handle::Move(i)), "arrow {i}");
            }
            if let Some(p) = s.at(g.box_at(i)) {
                assert_eq!(g.pick(&s, p), Some(Handle::Scale(i)), "box {i}");
            }
            let q = g.plane(i);
            if let (Some(a), Some(b)) = (s.at(q[0]), s.at(q[2])) {
                assert_eq!(g.pick(&s, a.lerp(b, 0.5)), Some(Handle::Plane(i)), "plane {i}");
            }
        }
        assert_eq!(g.pick(&s, s.at(Vec3::ZERO).unwrap()), Some(Handle::Uniform));
        assert_eq!(g.pick(&s, Pos2::new(5.0, 5.0)), None);
        // A ring, taken where it is clear of the arrows.
        let ring = g.ring(1, 72);
        let spot = ring.iter().filter_map(|p| s.at(*p)).find(|p| g.pick(&s, *p) == Some(Handle::Turn(1)));
        assert!(spot.is_some(), "a point on the ring takes the ring");
    }

    #[test]
    fn dragging_an_arrow_moves_along_its_axis_by_how_far_the_pointer_went() {
        let s = space();
        let g = gizmo(&s, Vec3::ZERO);
        let from = s.at(g.pivot + Vec3::X * g.len * 0.6).unwrap();
        let drag = Drag::begin(&s, g, Handle::Move(0), from);
        let to = s.at(g.pivot + Vec3::X * (g.len * 0.6 + 0.5)).unwrap();
        let d = drag.solve(&s, to, Snap::default());
        assert!(d.shift.abs_diff_eq(Vec3::new(0.5, 0.0, 0.0), 1e-3), "{:?}", d.shift);
        let snapped = drag.solve(&s, to, Snap { on: true, grid: 0.25 });
        assert!((snapped.shift.x - 0.5).abs() < 1e-5);
        let snapped = drag.solve(&s, s.at(g.pivot + Vec3::X * (g.len * 0.6 + 0.4)).unwrap(), Snap { on: true, grid: 0.25 });
        assert!((snapped.shift.x - 0.5).abs() < 1e-5, "{}", snapped.shift.x);
    }

    #[test]
    fn a_plane_square_moves_across_its_plane_only() {
        let s = space();
        let g = gizmo(&s, Vec3::ZERO);
        let q = g.plane(1);
        let from = s.at(q[0].lerp(q[2], 0.5)).unwrap();
        let drag = Drag::begin(&s, g, Handle::Plane(1), from);
        let to = s.at(q[0].lerp(q[2], 0.5) + Vec3::new(0.3, 0.0, -0.2)).unwrap();
        let d = drag.solve(&s, to, Snap::default());
        assert!(d.shift.y.abs() < 1e-4);
        assert!((d.shift.x - 0.3).abs() < 1e-3 && (d.shift.z + 0.2).abs() < 1e-3, "{:?}", d.shift);
    }

    #[test]
    fn a_ring_turns_by_the_angle_the_pointer_swept_and_snaps_to_fifteen_degrees() {
        let s = space();
        let g = gizmo(&s, Vec3::ZERO);
        let on_ring = |t: f32| g.pivot + (Vec3::Z * t.cos() + Vec3::X * t.sin()) * g.len * RING;
        let drag = Drag::begin(&s, g, Handle::Turn(1), s.at(on_ring(0.3)).unwrap());
        let d = drag.solve(&s, s.at(on_ring(0.3 + 0.5)).unwrap(), Snap::default());
        assert!((d.angle.abs() - 0.5).abs() < 0.02, "{}", d.angle);
        assert!(d.axis.abs_diff_eq(Vec3::Y, 1e-6));
        let sn = drag.solve(&s, s.at(on_ring(0.3 + 0.5)).unwrap(), Snap { on: true, grid: 0.1 });
        let steps = sn.angle / SNAP_DEGREES.to_radians();
        assert!((steps - steps.round()).abs() < 1e-4);
    }

    #[test]
    fn scaling_by_a_box_follows_the_pointer_along_its_arrow() {
        let s = space();
        let g = gizmo(&s, Vec3::ZERO);
        let from = s.at(g.box_at(0)).unwrap();
        let drag = Drag::begin(&s, g, Handle::Scale(0), from);
        let to = s.at(g.pivot + Vec3::X * g.len * BOX * 1.5).unwrap();
        let d = drag.solve(&s, to, Snap::default());
        assert!((d.stretch.x - 1.5).abs() < 0.05, "{:?}", d.stretch);
        assert_eq!((d.stretch.y, d.stretch.z), (1.0, 1.0));
        let whole = drag.solve(&s, to, Snap::default()).whole(Handle::Scale(0));
        assert!((whole - 1.5).abs() < 0.05);
    }

    #[test]
    fn placing_an_object_moves_turns_and_scales_about_the_pivot() {
        let pivot = Vec3::new(1.0, 0.0, 0.0);
        let before = Affine3A::from_translation(Vec3::new(1.0, 0.0, 0.0));
        // A half turn about Y with the pivot on the object's origin leaves the origin where it was.
        let d = Delta { axis: Vec3::Y, angle: std::f32::consts::PI, ..Delta::NONE };
        let after = d.placed(before, pivot, 1.0);
        assert!(after.translation.abs_diff_eq(Vec3::new(1.0, 0.0, 0.0).into(), 1e-5));
        assert!(after.transform_vector3(Vec3::X).abs_diff_eq(-Vec3::X, 1e-5));
        // A turn about the world origin swings the object round it.
        let after = d.placed(before, Vec3::ZERO, 1.0);
        assert!(after.translation.abs_diff_eq(Vec3::new(-1.0, 0.0, 0.0).into(), 1e-5));
        // Doubling about a point far off pushes the object away from it, and doubles it.
        let up = Delta::NONE.placed(before, Vec3::ZERO, 2.0);
        assert!(up.translation.abs_diff_eq(Vec3::new(2.0, 0.0, 0.0).into(), 1e-5));
        assert!((up.matrix3.x_axis.length() - 2.0).abs() < 1e-5);
        // And it can't be scaled out of reach.
        let huge = Delta::NONE.placed(before, Vec3::ZERO, 1e9);
        assert!(huge.matrix3.x_axis.length() <= 1e3 + 1.0);
    }

    #[test]
    fn grids_are_round_numbers() {
        assert_eq!(nice_grid(0.4), 0.1);
        assert_eq!(nice_grid(1.0), 0.2);
        assert_eq!(nice_grid(100.0), 20.0);
    }

    #[test]
    fn a_pose_in_the_scene_is_the_same_pose_in_a_turned_scaled_object() {
        let object = Affine3A::from_scale_rotation_translation(Vec3::splat(2.0), Quat::from_rotation_y(0.7), Vec3::new(1.0, 2.0, 3.0));
        let g = Gizmo { pivot: Vec3::new(1.0, 2.5, 3.0), axes: [Vec3::X, Vec3::Y, Vec3::Z], len: 1.0 };
        let delta = Delta { shift: Vec3::new(0.2, 0.0, 0.0), axis: Vec3::Z, angle: 0.6, ..Delta::NONE };
        let op = pose_op(&g, &delta, Handle::Turn(2), object);
        // A point of the object, worked in its own space and then placed, is where the same change takes it in the scene.
        let local = Vec3::new(0.3, 0.1, -0.2);
        let in_scene = object.transform_point3(local);
        let want = g.pivot + Quat::from_axis_angle(Vec3::Z, 0.6) * (in_scene - g.pivot) + delta.shift;
        let got = object.transform_point3(op.at(1.0, local));
        assert!(got.abs_diff_eq(want, 1e-4), "{got:?} against {want:?}");
    }
}
