//! Designed shapes for a recipe's `fill`: a region drawn as a signed distance field, so a colour is placed on purpose (a muzzle, a sock, an inner ear) with one
//! narrow, even soft edge all round, and not left to a mask or a brush's blobs. Pure maths on points: no mesh, no window, no card.
//!
//! **Units.** Every length here (centres, radii, offsets, `smooth`, a wave's height, the feather) is in scene units, the same numbers a recipe's `position`
//! and paths use, and the points are the object's in the scene (world space, after the object's own placement). What a unit is in metres is the scene's
//! unit (and a bake's `unit`), so a recipe written in metres feathers in metres.
//!
//! **A shape** is a distance: negative inside, 0 on the edge, positive outside (an approximation for the ellipse, which is the distance to within the
//! squash of its radii, even enough for an edge a few vertices wide). It is asked of a point and the surface's normal there (the normal only matters to
//! an ellipse's `facing`). [`coverage`] turns it into 0 to 1 with a smoothstep of width `feather` centred on the edge, so the edge is the same width
//! wherever it runs. The parts are solid shapes joined by [`Kind::Union`] (a smooth minimum when `smooth` is more than 0, so two blobs flow into one),
//! [`Kind::Intersect`] (the greatest) and [`Kind::Subtract`] (`a` with `b` cut out).

use glam::Vec3;
use serde::Deserialize;
use serde_json::Value;

/// A distance far enough outside that no soft edge or smooth union reaches it: a point a shape's `facing` turns away.
const FAR: f32 = 1.0e6;
/// How many shapes may sit inside one another, and how many a union holds.
const MAX_DEPTH: usize = 12;
const MAX_ITEMS: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Axis {
    X,
    Y,
    Z,
}

/// A shape, and whether it is drawn for both sides of a plane through 0 (`mirror`: that axis's coordinate is made positive before the shape is asked).
#[derive(Clone, PartialEq, Debug)]
pub struct Shape {
    pub kind: Kind,
    pub mirror: Option<Axis>,
}

/// The line of a `cap` wobbles, as a hand-cut edge does: it moves up to `height` along the plane's normal, as a cosine of `frequency` times the point
/// taken along `along`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Wave {
    pub height: f32,
    pub frequency: f32,
    pub along: Vec3,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Kind {
    /// An ellipse seen along `view`: flat in the plane across it, with `u` (across) and `v` (up) the plane's axes, turned by `rotate` (radians).
    Ellipse { centre: Vec3, radii: [f32; 2], rotate: f32, view: Vec3, u: Vec3, v: Vec3, facing: Option<f32> },
    /// The part beyond a plane: `(p - point) . normal > offset` is inside.
    Cap { point: Vec3, normal: Vec3, offset: f32, wave: Option<Wave> },
    Sphere { centre: Vec3, radius: f32 },
    /// The band between `inner` and `outer` from the line through `point` along `axis` (a unit vector): a tube, endless along the line (`inner` 0 is a rod).
    Ring { point: Vec3, axis: Vec3, inner: f32, outer: f32 },
    Box { min: Vec3, max: Vec3 },
    Union { items: Vec<Shape>, smooth: f32 },
    Intersect(Vec<Shape>),
    /// `a` without `b`.
    Subtract(Box<Shape>, Box<Shape>),
}

/// A smooth minimum of two distances (one flowing shape, not two blobs) with a blend `k` wide; `k` of 0 is the plain minimum.
pub fn smin(a: f32, b: f32, k: f32) -> f32 {
    if k <= 0.0 {
        return a.min(b);
    }
    let h = (0.5 + 0.5 * (b - a) / k).clamp(0.0, 1.0);
    b * (1.0 - h) + a * h - k * h * (1.0 - h)
}

/// How much of a point is in the shape, 0 to 1: a smoothstep from 1 to 0 over `feather` centred on the edge (`distance` 0), so the soft edge is the same
/// width all round. A `feather` of 0 is a hard edge (the edge itself is inside).
pub fn coverage(distance: f32, feather: f32) -> f32 {
    if feather <= 0.0 {
        return if distance <= 0.0 { 1.0 } else { 0.0 };
    }
    let t = ((distance + feather * 0.5) / feather).clamp(0.0, 1.0);
    1.0 - t * t * (3.0 - 2.0 * t)
}

/// The point and its normal on the positive side of the plane: a point on the other side is reflected, and its normal with it.
fn fold(p: Vec3, n: Vec3, axis: Axis) -> (Vec3, Vec3) {
    let i = axis as usize;
    if p[i] >= 0.0 {
        return (p, n);
    }
    let (mut p, mut n) = (p, n);
    p[i] = -p[i];
    n[i] = -n[i];
    (p, n)
}

impl Shape {
    /// The signed distance of the point `p` (whose surface normal is `n`, a unit vector) to the shape: negative inside.
    pub fn distance(&self, p: Vec3, n: Vec3) -> f32 {
        let (p, n) = match self.mirror {
            Some(axis) => fold(p, n, axis),
            None => (p, n),
        };
        match &self.kind {
            Kind::Ellipse { centre, radii, rotate, view, u, v, facing } => {
                let d = p - *centre;
                let (x, y) = (d.dot(*u), d.dot(*v));
                let (s, c) = rotate.sin_cos();
                let (lx, ly) = (x * c + y * s, y * c - x * s);
                let q = ((lx / radii[0]).powi(2) + (ly / radii[1]).powi(2)).sqrt();
                let dist = (q - 1.0) * radii[0].min(radii[1]);
                match facing {
                    Some(t) if n.dot(*view) <= *t => dist.max(FAR),
                    _ => dist,
                }
            }
            Kind::Cap { point, normal, offset, wave } => {
                let t = (p - *point).dot(*normal);
                let wobble = wave.map_or(0.0, |w| w.height * (w.frequency * p.dot(w.along)).cos());
                offset + wobble - t
            }
            Kind::Sphere { centre, radius } => (p - *centre).length() - radius,
            Kind::Ring { point, axis, inner, outer } => {
                let d = p - *point;
                let r = (d - *axis * d.dot(*axis)).length();
                // With no hole, the line itself is the deepest inside (the band's own measure would put it on an edge).
                if *inner <= 0.0 { r - outer } else { (inner - r).max(r - outer) }
            }
            Kind::Box { min, max } => {
                let (mid, half) = ((*min + *max) * 0.5, (*max - *min) * 0.5);
                let q = (p - mid).abs() - half;
                q.max(Vec3::ZERO).length() + q.max_element().min(0.0)
            }
            Kind::Union { items, smooth } => items.iter().map(|s| s.distance(p, n)).reduce(|a, b| smin(a, b, *smooth)).unwrap_or(FAR),
            Kind::Intersect(items) => items.iter().map(|s| s.distance(p, n)).reduce(f32::max).unwrap_or(FAR),
            Kind::Subtract(a, b) => a.distance(p, n).max(-b.distance(p, n)),
        }
    }

    /// How much of the point is in the shape with a soft edge `feather` wide: [`coverage`] of its distance.
    pub fn coverage(&self, p: Vec3, n: Vec3, feather: f32) -> f32 {
        coverage(self.distance(p, n), feather)
    }
}

/// A field that grows with the distance from a line (an eye's axis): 0 on the line to 1 at `radius` and beyond, or (`invert`) 1 on the line to 0.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Radial {
    pub point: Vec3,
    pub axis: Vec3,
    pub radius: f32,
    pub invert: bool,
}

impl Radial {
    pub fn value(&self, p: Vec3) -> f32 {
        let d = p - self.point;
        let t = ((d - self.axis * d.dot(self.axis)).length() / self.radius).clamp(0.0, 1.0);
        if self.invert { 1.0 - t } else { t }
    }
}

/// A field that changes with the angle round a line (an iris's fibres): smooth value noise round the turn, `count` bumps a turn with a finer layer of
/// twice as many over them, the same every run for the same `seed`, between 0 and 1. It is the same all along the axis and out from it (limit it with a shape).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Angular {
    pub point: Vec3,
    pub axis: Vec3,
    pub count: u32,
    pub seed: u32,
}

impl Angular {
    pub fn value(&self, p: Vec3) -> f32 {
        let d = p - self.point;
        let across = d - self.axis * d.dot(self.axis);
        // Two fixed directions across the axis, so the angle is measured from the same place every run.
        let u = self.axis.any_orthonormal_vector();
        let v = self.axis.cross(u);
        let turn = across.dot(v).atan2(across.dot(u)) / std::f32::consts::TAU + 0.5;
        (0.65 * round_noise(turn, self.count, self.seed) + 0.35 * round_noise(turn, self.count * 2, self.seed.wrapping_add(0x9e37))).clamp(0.0, 1.0)
    }
}

/// Smooth noise round a turn (`turn` 0 to 1) of `cells` values, which comes back to where it began.
fn round_noise(turn: f32, cells: u32, seed: u32) -> f32 {
    let t = turn.rem_euclid(1.0) * cells as f32;
    let i = (t.floor() as u32).min(cells - 1);
    let f = t - t.floor();
    let f = f * f * (3.0 - 2.0 * f);
    let (a, b) = (hash01(i, seed), hash01((i + 1) % cells, seed));
    a + (b - a) * f
}

/// A number between 0 and 1 for each whole number and seed, the same every run.
fn hash01(i: u32, seed: u32) -> f32 {
    let mut h = i.wrapping_mul(0x9e37_79b1) ^ seed.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297a_2d39);
    h ^= h >> 15;
    (h >> 8) as f32 / (1u32 << 24) as f32
}

// ---- reading them from a recipe ----

const KINDS: [&str; 8] = ["ellipse", "cap", "sphere", "ring", "box", "union", "intersect", "subtract"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EllipseRaw {
    centre: [f32; 3],
    radii: [f32; 2],
    rotate: Option<f32>,
    view: Option<[f32; 3]>,
    facing: Option<f32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CapRaw {
    point: [f32; 3],
    normal: [f32; 3],
    offset: Option<f32>,
    wave: Option<WaveRaw>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WaveRaw {
    height: f32,
    frequency: f32,
    along: Option<[f32; 3]>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RingRaw {
    point: [f32; 3],
    axis: [f32; 3],
    inner: Option<f32>,
    outer: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SphereRaw {
    centre: [f32; 3],
    radius: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BoxRaw {
    min: [f32; 3],
    max: [f32; 3],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RadialRaw {
    point: [f32; 3],
    axis: [f32; 3],
    radius: f32,
    invert: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AngularRaw {
    point: [f32; 3],
    axis: [f32; 3],
    count: u32,
    seed: Option<u32>,
}

/// Reads a `fill`'s `angular` (`path` says where it is, for the errors).
pub fn read_angular(v: &Value, path: &str) -> Result<Angular, String> {
    let raw: AngularRaw = serde_json::from_value(v.clone()).map_err(|e| format!("{path}: {e}"))?;
    finite(path, "point", &raw.point)?;
    if !(2..=1000).contains(&raw.count) {
        return Err(format!("{path}: `count` is how many bumps a turn, 2 to 1000"));
    }
    Ok(Angular { point: raw.point.into(), axis: direction(path, "axis", raw.axis)?, count: raw.count, seed: raw.seed.unwrap_or(0) })
}

fn finite(path: &str, what: &str, v: &[f32]) -> Result<(), String> {
    if v.iter().all(|x| x.is_finite()) { Ok(()) } else { Err(format!("{path}: `{what}` has a number that isn't finite")) }
}

fn direction(path: &str, what: &str, v: [f32; 3]) -> Result<Vec3, String> {
    finite(path, what, &v)?;
    let d = Vec3::from(v);
    if d.length() < 1e-6 { Err(format!("{path}: `{what}` is a direction, so it can't be [0, 0, 0]")) } else { Ok(d.normalize()) }
}

/// Reads a `fill`'s `radial` (`path` says where it is, for the errors).
pub fn read_radial(v: &Value, path: &str) -> Result<Radial, String> {
    let raw: RadialRaw = serde_json::from_value(v.clone()).map_err(|e| format!("{path}: {e}"))?;
    finite(path, "point", &raw.point)?;
    finite(path, "radius", &[raw.radius])?;
    if raw.radius <= 0.0 {
        return Err(format!("{path}: `radius` has to be more than 0 (scene units): it is the distance from the axis where the field reaches 1"));
    }
    Ok(Radial { point: raw.point.into(), axis: direction(path, "axis", raw.axis)?, radius: raw.radius, invert: raw.invert.unwrap_or(false) })
}

impl Shape {
    /// Reads a shape from a recipe's JSON: an object with one key of the shapes (`ellipse`, `cap`, `sphere`, `box`, `union`, `intersect`, `subtract`), and
    /// if wanted `mirror` ("x", "y" or "z") and (for a `union`) `smooth`. `path` says where it is, for the errors.
    pub fn read(v: &Value, path: &str) -> Result<Shape, String> {
        Shape::read_at(v, path, 0)
    }

    fn read_at(v: &Value, path: &str, depth: usize) -> Result<Shape, String> {
        let list = KINDS.join(", ");
        let Value::Object(map) = v else { return Err(format!("{path} has to be an object with one shape in it ({list})")) };
        if depth > MAX_DEPTH {
            return Err(format!("{path}: shapes inside shapes go no deeper than {MAX_DEPTH}"));
        }
        if let Some(bad) = map.keys().find(|k| !KINDS.contains(&k.as_str()) && k.as_str() != "mirror" && k.as_str() != "smooth") {
            return Err(format!("{path}: unknown field `{bad}` (a shape is one of {list}, and may have `mirror`, or for a union `smooth`)"));
        }
        let which: Vec<&str> = KINDS.iter().copied().filter(|k| map.contains_key(*k)).collect();
        let [kind] = which[..] else {
            return Err(if which.is_empty() { format!("{path} has no shape in it: give one of {list}") } else { format!("{path} has {} shapes in it ({}): give one", which.len(), which.join(", ")) });
        };
        let mirror = match map.get("mirror") {
            None => None,
            Some(Value::String(s)) if s.trim().eq_ignore_ascii_case("x") => Some(Axis::X),
            Some(Value::String(s)) if s.trim().eq_ignore_ascii_case("y") => Some(Axis::Y),
            Some(Value::String(s)) if s.trim().eq_ignore_ascii_case("z") => Some(Axis::Z),
            Some(_) => return Err(format!("{path}: `mirror` is \"x\", \"y\" or \"z\": the side of that plane through 0 the shape is repeated on")),
        };
        let smooth = match map.get("smooth") {
            None => None,
            Some(_) if kind != "union" => return Err(format!("{path}: `smooth` is for a `union` (how wide the blend between its shapes is); `{kind}` has none")),
            Some(s) => match s.as_f64() {
                Some(k) if k.is_finite() && k >= 0.0 => Some(k as f32),
                _ => return Err(format!("{path}: `smooth` is the blend's width in scene units, 0 or more")),
            },
        };
        let here = format!("{path}.{kind}");
        let value = &map[kind];
        let kind = match kind {
            "ellipse" => {
                let r: EllipseRaw = serde_json::from_value(value.clone()).map_err(|e| format!("{here}: {e}"))?;
                finite(&here, "centre", &r.centre)?;
                finite(&here, "radii", &r.radii)?;
                finite(&here, "rotate", &[r.rotate.unwrap_or(0.0)])?;
                if r.radii.iter().any(|&x| x <= 0.0) {
                    return Err(format!("{here}: `radii` is [across, up] in scene units, each more than 0"));
                }
                let view = direction(&here, "view", r.view.unwrap_or([0.0, 0.0, 1.0]))?;
                if let Some(t) = r.facing {
                    if !t.is_finite() || !(-1.0..=1.0).contains(&t) {
                        return Err(format!("{here}: `facing` is between -1 and 1: the surface's normal has to point more along `view` than that (0 is the half facing it, 0.9 only straight on)"));
                    }
                }
                // The plane across the view: `v` is as near up (+Y) as it can be, `u` is across (+X for the front view, along +Z).
                let up = if view.dot(Vec3::Y).abs() > 0.999 { Vec3::Z } else { Vec3::Y };
                let u = up.cross(view).normalize();
                let v = view.cross(u);
                Kind::Ellipse { centre: r.centre.into(), radii: r.radii, rotate: r.rotate.unwrap_or(0.0).to_radians(), view, u, v, facing: r.facing }
            }
            "cap" => {
                let r: CapRaw = serde_json::from_value(value.clone()).map_err(|e| format!("{here}: {e}"))?;
                finite(&here, "point", &r.point)?;
                finite(&here, "offset", &[r.offset.unwrap_or(0.0)])?;
                let wave = match r.wave {
                    None => None,
                    Some(w) => {
                        finite(&here, "wave", &[w.height, w.frequency])?;
                        if w.height < 0.0 {
                            return Err(format!("{here}: the wave's `height` is how far the line moves either way, in scene units, 0 or more"));
                        }
                        let along = w.along.unwrap_or([1.0, 1.0, 0.0]);
                        finite(&here, "wave.along", &along)?;
                        Some(Wave { height: w.height, frequency: w.frequency, along: along.into() })
                    }
                };
                Kind::Cap { point: r.point.into(), normal: direction(&here, "normal", r.normal)?, offset: r.offset.unwrap_or(0.0), wave }
            }
            "sphere" => {
                let r: SphereRaw = serde_json::from_value(value.clone()).map_err(|e| format!("{here}: {e}"))?;
                finite(&here, "centre", &r.centre)?;
                if !r.radius.is_finite() || r.radius <= 0.0 {
                    return Err(format!("{here}: `radius` has to be more than 0 (scene units)"));
                }
                Kind::Sphere { centre: r.centre.into(), radius: r.radius }
            }
            "ring" => {
                let r: RingRaw = serde_json::from_value(value.clone()).map_err(|e| format!("{here}: {e}"))?;
                finite(&here, "point", &r.point)?;
                let inner = r.inner.unwrap_or(0.0);
                if !inner.is_finite() || !r.outer.is_finite() || inner < 0.0 || r.outer <= inner {
                    return Err(format!("{here}: `inner` (0 or more, 0 if left out) and `outer` are distances from the axis in scene units, `outer` the larger"));
                }
                Kind::Ring { point: r.point.into(), axis: direction(&here, "axis", r.axis)?, inner, outer: r.outer }
            }
            "box" => {
                let r: BoxRaw = serde_json::from_value(value.clone()).map_err(|e| format!("{here}: {e}"))?;
                finite(&here, "min", &r.min)?;
                finite(&here, "max", &r.max)?;
                if (0..3).any(|i| r.min[i] > r.max[i]) {
                    return Err(format!("{here}: `min` has to be no more than `max` on every axis (the box's two opposite corners)"));
                }
                Kind::Box { min: r.min.into(), max: r.max.into() }
            }
            "union" | "intersect" => {
                let Value::Array(items) = value else { return Err(format!("{here} has to be a list of shapes")) };
                if items.is_empty() || items.len() > MAX_ITEMS {
                    return Err(format!("{here} has {} shapes: a list of 1 to {MAX_ITEMS}", items.len()));
                }
                let parts = items.iter().enumerate().map(|(i, s)| Shape::read_at(s, &format!("{here}[{i}]"), depth + 1)).collect::<Result<Vec<_>, _>>()?;
                if kind == "union" { Kind::Union { items: parts, smooth: smooth.unwrap_or(0.0) } } else { Kind::Intersect(parts) }
            }
            _ => {
                let Value::Array(items) = value else { return Err(format!("{here} has to be a list of two shapes: [what is left, what is cut out of it]")) };
                if items.len() != 2 {
                    return Err(format!("{here} has {} shapes: [what is left, what is cut out of it], two", items.len()));
                }
                Kind::Subtract(Box::new(Shape::read_at(&items[0], &format!("{here}[0]"), depth + 1)?), Box::new(Shape::read_at(&items[1], &format!("{here}[1]"), depth + 1)?))
            }
        };
        Ok(Shape { kind, mirror })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(json: &str) -> Shape {
        Shape::read(&serde_json::from_str(json).unwrap(), "`shape`").unwrap()
    }

    fn bad(json: &str, words: &[&str]) {
        let e = Shape::read(&serde_json::from_str(json).unwrap(), "`shape`").unwrap_err();
        for w in words {
            assert!(e.contains(w), "`{e}` doesn't say `{w}`");
        }
    }

    const UP: Vec3 = Vec3::Z;

    #[test]
    fn an_ellipse_is_a_distance_across_the_view() {
        let e = shape(r#"{ "ellipse": { "centre": [1, 2, 0], "radii": [0.5, 0.25] } }"#);
        // On the edge: along the wide radius, and along the narrow one. The depth along the view changes nothing.
        assert!(e.distance(Vec3::new(1.5, 2.0, 0.0), UP).abs() < 1e-6);
        assert!(e.distance(Vec3::new(1.0, 2.25, 7.0), UP).abs() < 1e-6);
        // Inside (the middle is a narrow radius deep) and outside (a narrow radius beyond the narrow edge).
        assert!((e.distance(Vec3::new(1.0, 2.0, 0.0), UP) + 0.25).abs() < 1e-6);
        assert!((e.distance(Vec3::new(1.0, 2.5, 0.0), UP) - 0.25).abs() < 1e-6);
        assert!(e.distance(Vec3::new(1.3, 2.1, 0.0), UP) < 0.0 && e.distance(Vec3::new(1.6, 2.2, 0.0), UP) > 0.0);
    }

    #[test]
    fn an_ellipse_turns_and_looks_along_its_view() {
        // Turned 90 degrees the wide radius is up.
        let e = shape(r#"{ "ellipse": { "centre": [0, 0, 0], "radii": [0.5, 0.25], "rotate": 90 } }"#);
        assert!(e.distance(Vec3::new(0.0, 0.5, 0.0), UP).abs() < 1e-5);
        assert!(e.distance(Vec3::new(0.25, 0.0, 0.0), UP).abs() < 1e-5);
        // Seen from the side (+X), the plane is across Z (and the model's up is still up): the ellipse's [across, up] radii are 0.5 deep and 0.25 tall.
        let s = shape(r#"{ "ellipse": { "centre": [0, 0, 0], "radii": [0.5, 0.25], "view": [1, 0, 0] } }"#);
        assert!(s.distance(Vec3::new(9.0, 0.25, 0.0), UP).abs() < 1e-5);
        assert!(s.distance(Vec3::new(9.0, 0.0, 0.5), UP).abs() < 1e-5);
        // From straight above (or below) there is no up to keep, so Z stands in for it: across is X, up is Z.
        let t = shape(r#"{ "ellipse": { "centre": [0, 0, 0], "radii": [0.5, 0.25], "view": [0, 1, 0] } }"#);
        assert!(t.distance(Vec3::new(0.5, 5.0, 0.0), UP).abs() < 1e-5);
        assert!(t.distance(Vec3::new(0.0, 5.0, 0.25), UP).abs() < 1e-5);
    }

    #[test]
    fn facing_turns_away_the_surface_that_looks_the_wrong_way() {
        let e = shape(r#"{ "ellipse": { "centre": [0, 0, 0], "radii": [1, 1], "facing": 0.5 } }"#);
        let p = Vec3::ZERO;
        assert!(e.distance(p, Vec3::Z) < 0.0);
        assert!(e.distance(p, Vec3::new(0.8, 0.0, 0.6)) < 0.0);
        assert!(e.distance(p, Vec3::new(1.0, 0.0, 0.1).normalize()) > 1000.0);
        assert!(e.distance(p, -Vec3::Z) > 1000.0);
        // Turned away, it is far enough outside to take no part in a smooth union.
        let u = shape(r#"{ "union": [ { "ellipse": { "centre": [0, 0, 0], "radii": [1, 1], "facing": 0.5 } }, { "sphere": { "centre": [9, 0, 0], "radius": 1 } } ], "smooth": 0.5 }"#);
        assert!((u.distance(Vec3::new(5.0, 0.0, 0.0), -Vec3::Z) - 3.0).abs() < 1e-4);
    }

    #[test]
    fn a_cap_is_the_part_beyond_a_plane_and_its_wave_wobbles_the_line() {
        let c = shape(r#"{ "cap": { "point": [0, 1.5, 0], "normal": [0, 2, 0], "offset": 0.25 } }"#);
        // The normal is made a unit length. 1.75 is the line: above it is inside, and the distance is how far from it.
        assert!(c.distance(Vec3::new(3.0, 1.75, -2.0), UP).abs() < 1e-6);
        assert!((c.distance(Vec3::new(0.0, 2.25, 0.0), UP) + 0.5).abs() < 1e-6);
        assert!((c.distance(Vec3::new(0.0, 1.0, 0.0), UP) - 0.75).abs() < 1e-6);
        // The wave moves the line by height * cos(frequency * (p . along)), along defaulting to x + y.
        let w = shape(r#"{ "cap": { "point": [0, 0, 0], "normal": [0, 1, 0], "offset": 1, "wave": { "height": 0.02, "frequency": 6 } } }"#);
        for (x, y) in [(0.0f32, 1.0f32), (0.3, 1.0), (-0.7, 1.0), (1.1, 1.0)] {
            let want = 1.0 + 0.02 * (6.0 * (x + y)).cos() - y;
            assert!((w.distance(Vec3::new(x, y, 0.4), UP) - want).abs() < 1e-5);
        }
        // Along another direction (just x), with a wave that cannot move the line further than its height.
        let a = shape(r#"{ "cap": { "point": [0, 0, 0], "normal": [0, 1, 0], "offset": 1, "wave": { "height": 0.05, "frequency": 3, "along": [1, 0, 0] } } }"#);
        assert!((a.distance(Vec3::new(0.0, 1.0, 0.0), UP) - 0.05).abs() < 1e-6);
        assert!((a.distance(Vec3::new(std::f32::consts::PI / 3.0, 1.0, 0.0), UP) + 0.05).abs() < 1e-5);
    }

    #[test]
    fn a_sphere_and_a_box_are_limits() {
        let s = shape(r#"{ "sphere": { "centre": [1, 0, 0], "radius": 2 } }"#);
        assert!((s.distance(Vec3::new(1.0, 0.0, 0.0), UP) + 2.0).abs() < 1e-6);
        assert!(s.distance(Vec3::new(3.0, 0.0, 0.0), UP).abs() < 1e-6);
        assert!((s.distance(Vec3::new(1.0, 5.0, 0.0), UP) - 3.0).abs() < 1e-6);
        let b = shape(r#"{ "box": { "min": [-1, 0, 0], "max": [1, 2, 4] } }"#);
        assert!((b.distance(Vec3::new(0.0, 1.0, 2.0), UP) + 1.0).abs() < 1e-6);
        assert!(b.distance(Vec3::new(1.0, 1.0, 2.0), UP).abs() < 1e-6);
        // Beyond a face it is the gap; beyond a corner it is the distance to the corner.
        assert!((b.distance(Vec3::new(3.0, 1.0, 2.0), UP) - 2.0).abs() < 1e-6);
        assert!((b.distance(Vec3::new(2.0, 3.0, 2.0), UP) - 2.0f32.sqrt()).abs() < 1e-6);
    }

    #[test]
    fn a_union_is_a_minimum_and_a_smooth_one_blends() {
        let sharp = shape(r#"{ "union": [ { "sphere": { "centre": [-1, 0, 0], "radius": 1 } }, { "sphere": { "centre": [1, 0, 0], "radius": 1 } } ] }"#);
        let soft = shape(r#"{ "union": [ { "sphere": { "centre": [-1, 0, 0], "radius": 1 } }, { "sphere": { "centre": [1, 0, 0], "radius": 1 } } ], "smooth": 0.4 }"#);
        // On the waist between the two the plain union touches the edge; the smooth one fills it in.
        let waist = Vec3::new(0.0, 0.3, 0.0);
        assert!((sharp.distance(waist, UP) - (waist - Vec3::new(1.0, 0.0, 0.0)).length() + 1.0).abs() < 1e-6);
        assert!(soft.distance(waist, UP) < sharp.distance(waist, UP) - 0.01);
        // Far from the join each shape is itself, and the blend never goes outside the sharp union by more than k / 4.
        assert!((soft.distance(Vec3::new(-3.0, 0.0, 0.0), UP) - sharp.distance(Vec3::new(-3.0, 0.0, 0.0), UP)).abs() < 1e-6);
        for x in [-1.7f32, -0.5, 0.0, 0.5, 1.7] {
            let p = Vec3::new(x, 0.9, 0.0);
            assert!(soft.distance(p, UP) <= sharp.distance(p, UP) + 1e-6 && soft.distance(p, UP) >= sharp.distance(p, UP) - 0.1 - 1e-6);
        }
        // The same maths as the script's smin.
        assert!((smin(1.0, 1.2, 0.4) - 0.975).abs() < 1e-6);
        assert_eq!(smin(1.0, 2.0, 0.0), 1.0);
    }

    #[test]
    fn intersect_and_subtract_cut() {
        let i = shape(r#"{ "intersect": [ { "sphere": { "centre": [0, 0, 0], "radius": 2 } }, { "cap": { "point": [0, 0, 0], "normal": [1, 0, 0] } } ] }"#);
        assert!(i.distance(Vec3::new(1.0, 0.0, 0.0), UP) < 0.0);
        assert!(i.distance(Vec3::new(-1.0, 0.0, 0.0), UP) > 0.0);
        assert!(i.distance(Vec3::new(3.0, 0.0, 0.0), UP) > 0.0);
        let s = shape(r#"{ "subtract": [ { "sphere": { "centre": [0, 0, 0], "radius": 2 } }, { "sphere": { "centre": [1.5, 0, 0], "radius": 1 } } ] }"#);
        assert!(s.distance(Vec3::new(-1.0, 0.0, 0.0), UP) < 0.0);
        assert!(s.distance(Vec3::new(1.5, 0.0, 0.0), UP) > 0.0);
        assert!(s.distance(Vec3::new(5.0, 0.0, 0.0), UP) > 0.0);
    }

    #[test]
    fn mirror_repeats_a_shape_on_the_other_side() {
        let m = shape(r#"{ "ellipse": { "centre": [0.2, 0, 0], "radii": [0.1, 0.1] }, "mirror": "x" }"#);
        for sx in [1.0f32, -1.0] {
            assert!(m.distance(Vec3::new(0.2 * sx, 0.0, 0.0), UP) < -0.09);
            assert!(m.distance(Vec3::new(0.2 * sx, 0.1, 0.0), UP).abs() < 1e-5);
        }
        assert!(m.distance(Vec3::ZERO, UP) > 0.0);
        // The normal is reflected with the point, so a `facing` ellipse that looks right on one side looks left on the other, and what looks into the model never counts.
        let f = shape(r#"{ "ellipse": { "centre": [0.2, 0, 0], "radii": [0.1, 0.1], "view": [1, 0, 0], "facing": 0.5 }, "mirror": "x" }"#);
        assert!(f.distance(Vec3::new(0.2, 0.0, 0.0), Vec3::X) < 0.0);
        assert!(f.distance(Vec3::new(-0.2, 0.0, 0.0), -Vec3::X) < 0.0);
        assert!(f.distance(Vec3::new(-0.2, 0.0, 0.0), Vec3::X) > 0.0);
        // A mirror on a union applies to all of it; on y and z too.
        let my = shape(r#"{ "sphere": { "centre": [0, 1, 0], "radius": 0.5 }, "mirror": "y" }"#);
        assert!(my.distance(Vec3::new(0.0, -1.0, 0.0), UP) < -0.4);
        let mz = shape(r#"{ "sphere": { "centre": [0, 0, 1], "radius": 0.5 }, "mirror": "z" }"#);
        assert!(mz.distance(Vec3::new(0.0, 0.0, -1.0), UP) < -0.4);
    }

    #[test]
    fn the_feather_is_an_even_smoothstep_across_the_edge() {
        assert_eq!(coverage(-1.0, 0.025), 1.0);
        assert_eq!(coverage(1.0, 0.025), 0.0);
        assert!((coverage(0.0, 0.025) - 0.5).abs() < 1e-6);
        assert!(coverage(-0.0125, 0.025) > 0.9999 && coverage(0.0125, 0.025) < 0.0001);
        // Its width is the feather whatever the feather is: 1 down to 0 between -f/2 and f/2, falling all the way.
        let mut last = 1.0;
        for step in 0..=20 {
            let d = -0.0125 + 0.025 * step as f32 / 20.0;
            let c = coverage(d, 0.025);
            assert!(c <= last + 1e-6);
            last = c;
        }
        // Even all round: a circle's edge has the same cover at every angle, and a point the same distance in from the edge of a big ellipse and of a small one
        // is covered by the same amount, since the width is in scene units and not in the shape's own.
        let c = shape(r#"{ "sphere": { "centre": [0, 0, 0], "radius": 1 } }"#);
        let covers: Vec<f32> = (0..16).map(|i| { let a = i as f32 * 0.41; c.coverage(Vec3::new(a.cos(), a.sin(), 0.0) * 1.005, UP, 0.025) }).collect();
        assert!(covers.iter().all(|x| (x - covers[0]).abs() < 1e-5));
        let big = shape(r#"{ "ellipse": { "centre": [0, 0, 0], "radii": [5, 5] } }"#);
        let small = shape(r#"{ "ellipse": { "centre": [0, 0, 0], "radii": [0.5, 0.5] } }"#);
        assert!((big.coverage(Vec3::new(5.005, 0.0, 0.0), UP, 0.025) - small.coverage(Vec3::new(0.505, 0.0, 0.0), UP, 0.025)).abs() < 1e-3);
        // Hard when 0: the edge itself is in.
        assert_eq!((coverage(0.0, 0.0), coverage(1e-6, 0.0), coverage(-1e-6, 0.0)), (1.0, 0.0, 1.0));
    }

    #[test]
    fn a_ring_is_the_band_between_two_distances_from_its_axis() {
        let s = Shape::read(&serde_json::from_str(r#"{ "ring": { "point": [0.42, 0.6, 1.0], "axis": [0, 0, 2], "inner": 0.1, "outer": 0.18 } }"#).unwrap(), "`shape`").unwrap();
        let at = |r: f32, z: f32| s.distance(Vec3::new(0.42 + r, 0.6, z), Vec3::Z);
        // The radii as given, wherever along the axis the surface is (an iris at z 1.088 or the ball's front).
        for z in [1.088, 1.18, -3.0] {
            assert!(at(0.1, z).abs() < 1e-5 && at(0.18, z).abs() < 1e-5);
            assert!((at(0.14, z) + 0.04).abs() < 1e-5 && (at(0.05, z) - 0.05).abs() < 1e-5 && (at(0.3, z) - 0.12).abs() < 1e-5);
        }
        // With no `inner`, a rod.
        let rod = Shape::read(&serde_json::from_str(r#"{ "ring": { "point": [0, 0, 0], "axis": [1, 0, 0], "outer": 0.5 } }"#).unwrap(), "`shape`").unwrap();
        assert!((rod.distance(Vec3::new(7.0, 0.0, 0.0), Vec3::Y) + 0.5).abs() < 1e-5);
        let e = Shape::read(&serde_json::from_str(r#"{ "ring": { "point": [0, 0, 0], "axis": [0, 0, 1], "inner": 0.3, "outer": 0.2 } }"#).unwrap(), "`shape`").unwrap_err();
        assert!(e.contains("ring") && e.contains("`outer`"), "{e}");
    }

    #[test]
    fn an_angular_field_goes_round_the_axis_and_comes_back() {
        let a = read_angular(&serde_json::from_str(r#"{ "point": [0.42, 0.6, 1.0], "axis": [0, 0, 1], "count": 23, "seed": 4 }"#).unwrap(), "`angular`").unwrap();
        let at = |f: &Angular, t: f32, r: f32, z: f32| f.value(Vec3::new(0.42 + r * t.cos(), 0.6 + r * t.sin(), z));
        let round: Vec<f32> = (0..2000).map(|i| at(&a, i as f32 / 2000.0 * std::f32::consts::TAU, 0.1, 1.0)).collect();
        // Between 0 and 1, with a spread (not flat), and smooth: no jump from one sample to the next, the seam where the turn closes included.
        assert!(round.iter().all(|v| (0.0..=1.0).contains(v)));
        let (lo, hi) = round.iter().fold((1f32, 0f32), |(l, h), &v| (l.min(v), h.max(v)));
        assert!(hi - lo > 0.4, "{lo} to {hi}");
        let jump = round.windows(2).map(|w| (w[1] - w[0]).abs()).chain([(round[0] - round[1999]).abs()]).fold(0f32, f32::max);
        assert!(jump < 0.05, "{jump}");
        // The same along the axis and out from it; another seed is another pattern; the same numbers read again are the same field.
        assert!((at(&a, 1.0, 0.1, 1.0) - at(&a, 1.0, 0.25, 3.0)).abs() < 1e-5);
        let b = Angular { seed: 5, ..a };
        assert!((0..50).any(|i| (at(&a, i as f32, 0.1, 1.0) - at(&b, i as f32, 0.1, 1.0)).abs() > 0.1));
        assert_eq!(a, read_angular(&serde_json::from_str(r#"{ "point": [0.42, 0.6, 1.0], "axis": [0, 0, 1], "count": 23, "seed": 4 }"#).unwrap(), "`angular`").unwrap());
        let e = read_angular(&serde_json::from_str(r#"{ "point": [0, 0, 0], "axis": [0, 0, 1], "count": 1 }"#).unwrap(), "`angular`").unwrap_err();
        assert!(e.contains("`angular`") && e.contains("`count`"), "{e}");
    }

    #[test]
    fn a_radial_field_grows_from_the_axis() {
        let r = read_radial(&serde_json::from_str(r#"{ "point": [0.42, 0.6, 1.0], "axis": [0, 0, 2], "radius": 0.3 }"#).unwrap(), "`radial`").unwrap();
        assert_eq!(r.value(Vec3::new(0.42, 0.6, 5.0)), 0.0);
        assert!((r.value(Vec3::new(0.42 + 0.15, 0.6, 1.2)) - 0.5).abs() < 1e-5);
        assert_eq!(r.value(Vec3::new(0.42, 0.6 + 0.3, 0.0)), 1.0);
        assert_eq!(r.value(Vec3::new(3.0, 0.0, 0.0)), 1.0);
        let inv = read_radial(&serde_json::from_str(r#"{ "point": [0, 0, 0], "axis": [0, 0, 1], "radius": 0.3, "invert": true }"#).unwrap(), "`radial`").unwrap();
        assert_eq!(inv.value(Vec3::new(0.0, 0.0, 1.0)), 1.0);
        assert!((inv.value(Vec3::new(0.0, 0.15, 1.0)) - 0.5).abs() < 1e-5);
        assert_eq!(inv.value(Vec3::new(1.0, 0.0, 0.0)), 0.0);
    }

    #[test]
    fn mistakes_name_the_field() {
        bad(r#"{ "ellipse": { "centre": [0, 0, 0], "radi": [1, 1] } }"#, &["`shape`.ellipse", "unknown field `radi`"]);
        bad(r#"{ "ellipse": { "centre": [0, 0, 0] } }"#, &["`shape`.ellipse", "missing field `radii`"]);
        bad(r#"{ "ellipse": { "centre": [0, 0, 0], "radii": [1, 0] } }"#, &["`radii`", "more than 0"]);
        bad(r#"{ "ellipse": { "centre": [0, 0, 0], "radii": [1, 1], "facing": 3 } }"#, &["`facing`", "-1 and 1"]);
        bad(r#"{ "ellipse": { "centre": [0, 0, 0], "radii": [1, 1], "view": [0, 0, 0] } }"#, &["`view`", "direction"]);
        bad(r#"{ "cap": { "point": [0, 0, 0], "normal": [0, 0, 0] } }"#, &["`normal`"]);
        bad(r#"{ "cap": { "point": [0, 0, 0], "normal": [0, 1, 0], "wave": { "height": 0.1 } } }"#, &["missing field `frequency`"]);
        bad(r#"{ "sphere": { "centre": [0, 0, 0], "radius": -1 } }"#, &["`radius`"]);
        bad(r#"{ "box": { "min": [1, 0, 0], "max": [0, 1, 1] } }"#, &["`min`", "`max`"]);
        bad(r#"{ "union": [ { "sphere": { "centre": [0, 0, 0], "radius": 1 } }, { "ball": {} } ] }"#, &["`shape`.union[1]", "unknown field `ball`"]);
        bad(r#"{ "union": [ { "sphere": { "centre": [0, 0, 0], "radius": 1 } }, { "sphere": { "centre": [0, 0, 0], "radius": 0 } } ] }"#, &["`shape`.union[1].sphere", "`radius`"]);
        bad(r#"{ "union": [], "smooth": 0.1 }"#, &["1 to"]);
        bad(r#"{ "union": [ { "sphere": { "centre": [0, 0, 0], "radius": 1 } } ], "smooth": -1 }"#, &["`smooth`"]);
        bad(r#"{ "sphere": { "centre": [0, 0, 0], "radius": 1 }, "smooth": 1 }"#, &["`smooth` is for a `union`"]);
        bad(r#"{ "subtract": [ { "sphere": { "centre": [0, 0, 0], "radius": 1 } } ] }"#, &["two"]);
        bad(r#"{ "sphere": { "centre": [0, 0, 0], "radius": 1 }, "mirror": "w" }"#, &["`mirror`", "\"x\""]);
        bad(r#"{ "sphere": { "centre": [0, 0, 0], "radius": 1 }, "box": { "min": [0, 0, 0], "max": [1, 1, 1] } }"#, &["2 shapes", "sphere, box"]);
        bad(r#"{ "mirror": "x" }"#, &["no shape in it"]);
        bad(r#"[]"#, &["has to be an object"]);
        let e = read_radial(&serde_json::from_str(r#"{ "point": [0, 0, 0], "axis": [0, 0, 1], "radius": 0 }"#).unwrap(), "`radial`").unwrap_err();
        assert!(e.contains("`radius`"), "{e}");
        let e = read_radial(&serde_json::from_str(r#"{ "point": [0, 0, 0], "axis": [0, 0, 1], "radus": 1 }"#).unwrap(), "`radial`").unwrap_err();
        assert!(e.contains("`radial`") && e.contains("unknown field `radus`"), "{e}");
    }

    /// R&D's muzzle (two cheek lobes mirrored, and a chin, joined smooth) the way the script draws it: the same distance at the same points.
    #[test]
    fn the_muzzle_matches_the_script() {
        let m = shape(
            r#"{ "union": [
                { "ellipse": { "centre": [0.2, 0.02, 0.5], "radii": [0.27, 0.22], "view": [0, 0, 1] }, "mirror": "x" },
                { "ellipse": { "centre": [0, -0.12, 0.5], "radii": [0.22, 0.16] } } ], "smooth": 0.08 }"#,
        );
        let ell2 = |x: f32, y: f32, cx: f32, cy: f32, rx: f32, ry: f32| ((((x - cx) / rx).powi(2) + ((y - cy) / ry).powi(2)).sqrt() - 1.0) * rx.min(ry);
        for (x, y) in [(0.0f32, 0.0f32), (0.3, 0.1), (-0.3, 0.1), (0.0, -0.3), (0.45, -0.05), (-0.1, 0.4), (0.7, 0.0)] {
            let want = smin(ell2(x.abs(), y, 0.2, 0.02, 0.27, 0.22), ell2(x, y, 0.0, -0.12, 0.22, 0.16), 0.08);
            assert!((m.distance(Vec3::new(x, y, 0.9), UP) - want).abs() < 1e-5, "at {x}, {y}");
        }
    }
}
