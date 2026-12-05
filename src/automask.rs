//! Auto-masking: protection a stroke works out for itself, dab by dab, from the clay under the
//! brush. Nothing is painted, so the mask you made stays exactly as it was, and turning an
//! auto-mask off puts the clay back in play at once.
//!
//! **Backface** keeps a brush off clay that faces away from the surface under it (the back of an
//! ear, the far side of a cloth). **Cavity** and **Peaks** keep it to the hollows or the ridges,
//! measured the way the Masking menu's by-cavity and by-peaks measure them. **Topological** measures
//! the brush's reach along the surface instead of through the air (see `geodesic.rs`), so a brush
//! on one finger never pulls the next one, and the lower lip stays put while you work the upper. **Face set border**
//! keeps a stroke inside the face set it began on (`faceset.rs`), so the brush stops at the border of a part.

use glam::Vec3;

use crate::mesh::SculptMesh;

/// Which curvature a stroke is held to.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Curve {
    #[default]
    Off,
    /// Only the hollows and creases.
    Cavity,
    /// Only the ridges and bumps.
    Peaks,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Auto {
    pub backface: bool,
    pub curve: Curve,
    pub topological: bool,
    /// Held to the face set the stroke began in: clay that belongs to another set is left alone.
    pub face_set: bool,
}

/// How far a facing away reaches before the clay counts as the back: a vertex whose normal sits
/// at right angles to the brush's own is half protected, and one past about 73 degrees fully.
const FACING_FROM: f32 = 0.0;
const FACING_TO: f32 = 0.3;

/// How much a vertex counts as facing the brush, from the dot of its normal with the brush's: 1
/// when they agree, 0 once it's turned away.
#[inline]
pub fn facing(dot: f32) -> f32 {
    crate::maskops::smoothstep(FACING_FROM, FACING_TO, dot)
}

impl Auto {
    pub fn is_on(&self) -> bool {
        self.backface || self.curve != Curve::Off || self.topological || self.face_set
    }

    /// Whether the stroke needs the model's size (only the curvature measure does).
    pub fn needs_size(&self) -> bool {
        self.curve != Curve::Off
    }

    /// How much vertex `v` counts as facing the brush, given the normal of the surface under it.
    /// 1 when backface is off.
    #[inline]
    pub fn facing_weight(&self, mesh: &SculptMesh, v: usize, normal: Vec3) -> f32 {
        if self.backface { facing(mesh.nrm[v].dot(normal)) } else { 1.0 }
    }

    /// How much vertex `v` belongs to the face set a stroke is held to, 0..1: the share of its triangles that are in it, so a point
    /// on the border is part in and the brush fades out across it instead of cutting. 1 when no set is held.
    #[inline]
    pub fn set_weight(&self, mesh: &SculptMesh, v: usize, held: Option<u16>) -> f32 {
        let Some(set) = held.filter(|_| self.face_set) else { return 1.0 };
        let tris = mesh.tris_of(v as u32);
        if tris.is_empty() {
            return 1.0;
        }
        let inside = tris.iter().filter(|&&t| mesh.sets.id(t as usize) == set).count();
        inside as f32 / tris.len() as f32
    }

    /// How hollow or ridged vertex `v` is as this stroke asked for it, 0..1, given the model's size.
    /// The stroke measures it once per vertex and keeps it.
    #[inline]
    pub fn curve_value(&self, mesh: &SculptMesh, v: usize, size: f32) -> f32 {
        let peaks = match self.curve {
            Curve::Off => return 1.0,
            Curve::Cavity => false,
            Curve::Peaks => true,
        };
        // Averaged over the two rings round the vertex, so a crease fades in over a few vertices instead
        // of flipping from nothing to all between two, which a brush shows as spikes (and, since a spike
        // reads as a hollow beside it, feeds on itself).
        let (mut sum, mut count) = (0.0f32, 0u32);
        for &n in mesh.neighbours(v as u32) {
            for &m in mesh.neighbours(n) {
                sum += crate::maskops::cavity_value(mesh, m, size, peaks);
                count += 1;
            }
        }
        if count == 0 { 0.0 } else { sum / count as f32 }
    }

    /// The setting as a word, for the saved file and `BARRO_AUTO`.
    pub fn curve_name(&self) -> &'static str {
        match self.curve {
            Curve::Off => "off",
            Curve::Cavity => "cavity",
            Curve::Peaks => "peaks",
        }
    }

    /// `backface`, `cavity`, `peaks`, `topological`, `faceset`, joined by `+`: what `BARRO_AUTO` takes.
    pub fn parse(s: &str) -> Auto {
        let mut a = Auto::default();
        for word in s.split(['+', ',', ' ']) {
            match word.trim().to_ascii_lowercase().as_str() {
                "backface" => a.backface = true,
                "cavity" => a.curve = Curve::Cavity,
                "peaks" => a.curve = Curve::Peaks,
                "topological" => a.topological = true,
                "faceset" | "face set" | "faceset border" => a.face_set = true,
                _ => {}
            }
        }
        a
    }

    pub fn from_env() -> Auto {
        std::env::var("BARRO_AUTO").map_or(Auto::default(), |s| Auto::parse(&s))
    }

    pub fn from_saved(s: &serde_json::Value) -> Option<Auto> {
        let backface = s["backface"].as_bool()?;
        let curve = match s["curve"].as_str() {
            Some("cavity") => Curve::Cavity,
            Some("peaks") => Curve::Peaks,
            _ => Curve::Off,
        };
        Some(Auto { backface, curve, topological: s["topological"].as_bool().unwrap_or(false), face_set: s["face_set"].as_bool().unwrap_or(false) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a ball the far side is the back: it faces away from the surface under the brush.
    #[test]
    fn backface_protects_what_faces_away_from_the_brush() {
        let m = SculptMesh::icosphere(5, 1.0);
        let a = Auto { backface: true, ..Auto::default() };
        let n = Vec3::Z;
        let front = (0..m.pos.len()).find(|&v| m.pos[v].z > 0.99).unwrap();
        let back = (0..m.pos.len()).find(|&v| m.pos[v].z < -0.99).unwrap();
        assert_eq!(a.facing_weight(&m, front, n), 1.0);
        assert_eq!(a.facing_weight(&m, back, n), 0.0);
        let off = Auto::default();
        assert_eq!(off.facing_weight(&m, back, n), 1.0);
    }

    #[test]
    fn a_plain_sphere_has_neither_hollows_nor_ridges() {
        let m = SculptMesh::icosphere(5, 1.0);
        for curve in [Curve::Cavity, Curve::Peaks] {
            let a = Auto { curve, ..Auto::default() };
            assert!((0..m.pos.len()).all(|v| a.curve_value(&m, v, crate::maskops::curvature_size(&m)) == 0.0), "{curve:?}");
        }
    }

    #[test]
    fn words_set_the_auto_masks() {
        assert_eq!(Auto::parse("backface+peaks"), Auto { backface: true, curve: Curve::Peaks, ..Auto::default() });
        assert_eq!(Auto::parse("nonsense"), Auto::default());
        let a = Auto { backface: true, curve: Curve::Cavity, topological: true, face_set: true };
        let saved = serde_json::json!({ "backface": a.backface, "curve": a.curve_name(), "topological": a.topological, "face_set": a.face_set });
        assert_eq!(Auto::from_saved(&saved), Some(a));
    }
}
