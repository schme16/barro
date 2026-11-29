//! Symmetry: which copies of a dab a stroke lands as. Mirror across any of the three planes (X, Y,
//! Z, in any mix), and radial: N copies turned round an axis. They stack, so X with radial 6 gives
//! twelve copies. **World** works about the scene's own axes and **local** about the model's (its
//! `frame`, an identity until the model can be moved and turned), so the planes follow it.
//!
//! A copy is an `Affine3A` taking the dab to where that copy lands; the first is always the
//! identity (the dab itself). The brushes carry their direction (the grab's drag, the square tip's
//! heading) through the same transform's vector part.

use glam::{Affine3A, Mat3, Vec3};
use serde_json::{Value, json};

/// The most copies radial symmetry makes round its axis.
pub const MAX_RADIAL: u32 = 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    pub const ALL: [Axis; 3] = [Axis::X, Axis::Y, Axis::Z];

    pub fn dir(self) -> Vec3 {
        match self {
            Axis::X => Vec3::X,
            Axis::Y => Vec3::Y,
            Axis::Z => Vec3::Z,
        }
    }

    pub fn name(self) -> &'static str {
        ["X", "Y", "Z"][self as usize]
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Symmetry {
    /// Mirror across the plane with this axis as its normal (X is the left-right plane).
    pub mirror: [bool; 3],
    /// Radial copies round `axis`; `count` is kept while it's off so the menu remembers it.
    pub radial: bool,
    pub count: u32,
    pub axis: Axis,
    /// About the model's own axes rather than the scene's.
    pub local: bool,
    /// Draw the planes (and the radial axis) over the model.
    pub show: bool,
}

impl Default for Symmetry {
    fn default() -> Symmetry {
        Symmetry { mirror: [false; 3], radial: false, count: 6, axis: Axis::Y, local: false, show: true }
    }
}

impl Symmetry {
    /// What a new window starts with: mirror across X, as Barro always has.
    pub fn start() -> Symmetry {
        Symmetry { mirror: [true, false, false], ..Symmetry::default() }
    }

    pub fn is_on(&self) -> bool {
        self.mirror.iter().any(|m| *m) || self.radial
    }

    pub fn off(&mut self) {
        self.mirror = [false; 3];
        self.radial = false;
    }

    /// Every copy of a dab, the dab itself first. `frame` is the model's transform, used when
    /// symmetry is local.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn copies(&self, frame: Affine3A) -> Vec<Affine3A> {
        self.copies_about(if self.local { frame } else { Affine3A::IDENTITY })
    }

    /// Where the planes and the axis sit, as the object's own space sees them: **local** is the object's own axes (the
    /// identity there), **world** is the scene's, which the object's own space finds by undoing the object's placement.
    /// `object` takes the object's space to the scene's.
    pub fn frame_in(&self, object: Affine3A) -> Affine3A {
        if self.local { Affine3A::IDENTITY } else { object.inverse() }
    }

    /// Every copy of a dab worked in an object's own space, where the brushes work (`frame_in`).
    pub fn copies_in(&self, object: Affine3A) -> Vec<Affine3A> {
        self.copies_about(self.frame_in(object))
    }

    /// Every copy of a dab with the planes and axis laid by `frame`, whatever the setting.
    fn copies_about(&self, frame: Affine3A) -> Vec<Affine3A> {
        let inverse = frame.inverse();
        let turns = if self.radial { self.count.clamp(2, MAX_RADIAL) } else { 1 };
        let mut out: Vec<Affine3A> = Vec::new();
        for t in 0..turns {
            let turn = Mat3::from_axis_angle(self.axis.dir(), std::f32::consts::TAU * t as f32 / turns as f32);
            for bits in 0..8u32 {
                // Only the combinations of the planes that are on.
                if (0..3).any(|a| bits & (1 << a) != 0 && !self.mirror[a]) {
                    continue;
                }
                let flip = Mat3::from_diagonal(Vec3::new(sign(bits, 0), sign(bits, 1), sign(bits, 2)));
                let copy = frame * Affine3A::from_mat3(turn * flip) * inverse;
                // The same copy can turn up twice (a half turn about Y is flipping X and Z), so it counts once.
                if !out.iter().any(|c| c.abs_diff_eq(copy, 1e-4)) {
                    out.push(copy);
                }
            }
        }
        out
    }

    /// The mirror planes as a point on each and its normal, for drawing.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn planes(&self, frame: Affine3A) -> Vec<(Axis, Vec3, Vec3)> {
        self.planes_about(if self.local { frame } else { Affine3A::IDENTITY })
    }

    /// The planes as an object's own space sees them (`frame_in`).
    pub fn planes_in(&self, object: Affine3A) -> Vec<(Axis, Vec3, Vec3)> {
        self.planes_about(self.frame_in(object))
    }

    fn planes_about(&self, frame: Affine3A) -> Vec<(Axis, Vec3, Vec3)> {
        Axis::ALL.into_iter().filter(|a| self.mirror[*a as usize]).map(|a| (a, frame.translation.into(), frame.transform_vector3(a.dir()).normalize_or(a.dir()))).collect()
    }

    /// The radial axis as a point on it and its direction, when radial is on.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn radial_axis(&self, frame: Affine3A) -> Option<(Vec3, Vec3)> {
        self.radial_axis_about(if self.local { frame } else { Affine3A::IDENTITY })
    }

    /// The axis as an object's own space sees it (`frame_in`).
    pub fn radial_axis_in(&self, object: Affine3A) -> Option<(Vec3, Vec3)> {
        self.radial_axis_about(self.frame_in(object))
    }

    fn radial_axis_about(&self, frame: Affine3A) -> Option<(Vec3, Vec3)> {
        self.radial.then(|| (frame.translation.into(), frame.transform_vector3(self.axis.dir()).normalize_or(self.axis.dir())))
    }

    /// What the pill says: "Mirror XZ", "Radial 6 on Y", "Mirror X + Radial 6 on Y", then "local".
    pub fn label(&self) -> String {
        let planes: String = Axis::ALL.iter().filter(|a| self.mirror[**a as usize]).map(|a| a.name()).collect();
        let radial = format!("Radial {} on {}", self.count.clamp(2, MAX_RADIAL), self.axis.name());
        let mut s = match (planes.is_empty(), self.radial) {
            (false, false) => format!("Mirror {planes}"),
            (true, true) => radial,
            (false, true) => format!("Mirror {planes} + {radial}"),
            (true, false) => String::new(),
        };
        if self.local {
            s.push_str(" (local)");
        }
        s
    }

    pub fn to_json(&self) -> Value {
        json!({ "x": self.mirror[0], "y": self.mirror[1], "z": self.mirror[2], "radial": self.radial, "count": self.count, "axis": self.axis.name(), "local": self.local, "show": self.show })
    }

    /// Reads what `to_json` wrote. A file from before there was more than Mirror X has only its
    /// `mirror` flag, which is the X plane.
    pub fn from_saved(settings: &Value) -> Option<Symmetry> {
        let s = &settings["symmetry"];
        if s.is_object() {
            let flag = |k: &str| s[k].as_bool();
            let mut out = Symmetry::default();
            out.mirror = [flag("x").unwrap_or(false), flag("y").unwrap_or(false), flag("z").unwrap_or(false)];
            out.radial = flag("radial").unwrap_or(false);
            out.count = s["count"].as_u64().map_or(out.count, |c| (c as u32).clamp(2, MAX_RADIAL));
            out.axis = s["axis"].as_str().and_then(|n| Axis::ALL.into_iter().find(|a| a.name() == n)).unwrap_or(out.axis);
            out.local = flag("local").unwrap_or(false);
            out.show = flag("show").unwrap_or(true);
            return Some(out);
        }
        settings["mirror"].as_bool().map(|m| Symmetry { mirror: [m, false, false], ..Symmetry::default() })
    }

    /// `BARRO_SYM` opens a window (and the bench and captures) with a symmetry: `off`, or planes
    /// and radial joined by `+`, as in `x`, `xyz`, `radial8`, `radial8x` (turned about X),
    /// `x+radial8`, with `local` on its own to make it local. The planes are shown.
    pub fn parse(text: &str) -> Option<Symmetry> {
        let mut out = Symmetry::default();
        for part in text.to_ascii_lowercase().split('+').map(str::trim).filter(|p| !p.is_empty()) {
            if part == "off" {
                continue;
            } else if part == "local" {
                out.local = true;
            } else if let Some(rest) = part.strip_prefix("radial") {
                out.radial = true;
                let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                if !digits.is_empty() {
                    out.count = digits.parse::<u32>().ok()?.clamp(2, MAX_RADIAL);
                }
                match rest[digits.len()..].trim() {
                    "" => {}
                    "x" => out.axis = Axis::X,
                    "y" => out.axis = Axis::Y,
                    "z" => out.axis = Axis::Z,
                    _ => return None,
                }
            } else if part.chars().all(|c| matches!(c, 'x' | 'y' | 'z')) {
                for c in part.chars() {
                    out.mirror[(c as u8 - b'x') as usize] = true;
                }
            } else {
                return None;
            }
        }
        Some(out)
    }

    pub fn from_env() -> Option<Symmetry> {
        Symmetry::parse(&std::env::var("BARRO_SYM").ok()?)
    }
}

fn sign(bits: u32, axis: u32) -> f32 {
    if bits & (1 << axis) != 0 { -1.0 } else { 1.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(x: bool, y: bool, z: bool) -> Symmetry {
        Symmetry { mirror: [x, y, z], ..Symmetry::default() }
    }

    #[test]
    fn off_is_the_dab_alone_and_each_plane_doubles_it() {
        assert_eq!(Symmetry::default().copies(Affine3A::IDENTITY).len(), 1);
        assert_eq!(on(true, false, false).copies(Affine3A::IDENTITY).len(), 2);
        assert_eq!(on(true, false, true).copies(Affine3A::IDENTITY).len(), 4);
        assert_eq!(on(true, true, true).copies(Affine3A::IDENTITY).len(), 8);
    }

    #[test]
    fn the_first_copy_is_the_dab_and_x_flips_only_x() {
        let c = on(true, false, false).copies(Affine3A::IDENTITY);
        let p = Vec3::new(0.3, 0.5, -0.7);
        assert!(c[0].transform_point3(p).abs_diff_eq(p, 1e-6));
        assert!(c[1].transform_point3(p).abs_diff_eq(Vec3::new(-0.3, 0.5, -0.7), 1e-6));
    }

    #[test]
    fn radial_turns_round_its_axis() {
        let s = Symmetry { radial: true, count: 4, axis: Axis::Y, ..Symmetry::default() };
        let c = s.copies(Affine3A::IDENTITY);
        assert_eq!(c.len(), 4);
        let p = Vec3::new(1.0, 0.2, 0.0);
        let at: Vec<Vec3> = c.iter().map(|t| t.transform_point3(p)).collect();
        // Height and distance from the axis hold, and a quarter turn takes X to Z (or minus Z).
        assert!(at.iter().all(|q| (q.y - 0.2).abs() < 1e-5 && ((q.x * q.x + q.z * q.z) - 1.0).abs() < 1e-5));
        assert!(at.iter().any(|q| q.abs_diff_eq(Vec3::new(0.0, 0.2, 1.0), 1e-5) || q.abs_diff_eq(Vec3::new(0.0, 0.2, -1.0), 1e-5)));
    }

    #[test]
    fn planes_and_radial_stack_without_repeating_a_copy() {
        let s = Symmetry { mirror: [true, false, false], radial: true, count: 6, axis: Axis::Y, ..Symmetry::default() };
        assert_eq!(s.copies(Affine3A::IDENTITY).len(), 12);
        // A half turn about Y is the same as flipping X and Z, so those four are four, not eight.
        let s = Symmetry { mirror: [true, false, true], radial: true, count: 2, axis: Axis::Y, ..Symmetry::default() };
        assert_eq!(s.copies(Affine3A::IDENTITY).len(), 4);
    }

    #[test]
    fn local_follows_the_model_and_world_does_not() {
        // The model turned a quarter about Y and moved along X: its own X plane is now the Z=0 plane through x=2.
        let frame = Affine3A::from_rotation_translation(glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_2), Vec3::new(2.0, 0.0, 0.0));
        let local = Symmetry { local: true, ..on(true, false, false) };
        let p = Vec3::new(2.0, 0.0, 0.5);
        let q = local.copies(frame)[1].transform_point3(p);
        assert!(q.abs_diff_eq(Vec3::new(2.0, 0.0, -0.5), 1e-5), "{q}");
        // World mirrors about x=0 whatever the model does.
        let world = on(true, false, false);
        assert!(world.copies(frame)[1].transform_point3(p).abs_diff_eq(Vec3::new(-2.0, 0.0, 0.5), 1e-5));
    }

    #[test]
    fn saved_settings_round_trip_and_an_old_file_means_x() {
        let s = Symmetry { mirror: [true, false, true], radial: true, count: 7, axis: Axis::Z, local: true, show: false };
        assert_eq!(Symmetry::from_saved(&json!({ "symmetry": s.to_json() })), Some(s));
        assert_eq!(Symmetry::from_saved(&json!({ "mirror": true })).map(|s| s.mirror), Some([true, false, false]));
        assert_eq!(Symmetry::from_saved(&json!({ "mirror": false })).map(|s| s.is_on()), Some(false));
        assert_eq!(Symmetry::from_saved(&json!({})), None);
    }

    #[test]
    fn the_env_text_reads_and_the_pill_says_it() {
        let s = Symmetry::parse("x+radial8z+local").unwrap();
        assert_eq!((s.mirror, s.radial, s.count, s.axis, s.local), ([true, false, false], true, 8, Axis::Z, true));
        assert_eq!(s.label(), "Mirror X + Radial 8 on Z (local)");
        assert_eq!(Symmetry::parse("xyz").unwrap().label(), "Mirror XYZ");
        assert_eq!(Symmetry::parse("radial8").unwrap().label(), "Radial 8 on Y");
        assert!(!Symmetry::parse("off").unwrap().is_on());
        assert_eq!(Symmetry::parse("banana"), None);
    }

    #[test]
    fn a_moved_object_mirrors_about_its_own_planes_in_local_and_the_scenes_in_world() {
        // An object turned a quarter about Z and lifted: in its own space (where brushes work) local mirror X is plain X.
        let object = Affine3A::from_rotation_translation(glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2), Vec3::new(0.0, 5.0, 0.0));
        let local = Symmetry { local: true, ..on(true, false, false) };
        let c = local.copies_in(object);
        let p = Vec3::new(0.3, 0.5, -0.7);
        assert!(c[1].transform_point3(p).abs_diff_eq(Vec3::new(-0.3, 0.5, -0.7), 1e-5));
        // World mirror X is the scene's plane x = 0: for a point of the object, mirror it in the scene and bring it back.
        let world = on(true, false, false);
        let c = world.copies_in(object);
        let in_scene = object.transform_point3(p);
        let mirrored = Vec3::new(-in_scene.x, in_scene.y, in_scene.z);
        assert!(c[1].transform_point3(p).abs_diff_eq(object.inverse().transform_point3(mirrored), 1e-4));
        // With the object scaled too, the planes still sit where the scene's do.
        let big = Affine3A::from_scale_rotation_translation(Vec3::splat(3.0), glam::Quat::from_rotation_y(0.4), Vec3::new(2.0, 0.0, 1.0));
        let in_scene = big.transform_point3(p);
        let want = big.inverse().transform_point3(Vec3::new(-in_scene.x, in_scene.y, in_scene.z));
        assert!(world.copies_in(big)[1].transform_point3(p).abs_diff_eq(want, 1e-4));
        let planes = world.planes_in(big);
        assert!(big.transform_point3(planes[0].1).x.abs() < 1e-4, "the plane passes through the scene's origin");
    }
}
