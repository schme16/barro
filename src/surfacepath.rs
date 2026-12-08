//! A brush path given on the surface itself (a recipe's `surface`), not through the screen: points in the scene's space, on or near the
//! clay, so no camera has to see them. The dabs are spaced along the line between the points as the window spaces them along a drag (the
//! brush's gap, in radii), each one is put on the nearest clay, and the stroke is laid dab by dab through the brush's own code
//! (`Stroke::dab`), with the radius in the object's own units as the World size has it. Nothing here needs a window or a card.

use glam::{Affine3A, Vec3};

use crate::brush::{Before, Dab, Dirty, Stroke, Tool};
use crate::bvh::Bvh;
use crate::mesh::SculptMesh;

/// The most dabs one path may need, so a radius that is a speck beside a long path is said so rather than left to run for an hour.
pub const MAX_DABS: usize = 20_000;

/// A point of the path as the recipe gives it, in the scene's space, and (if given) which way the clay faces there.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Point {
    pub at: Vec3,
    pub normal: Option<Vec3>,
}

/// A dab's place along the path before it is put on the clay: in the scene's space, with the pressure the path has there (None: the stroke has no pressure).
#[derive(Clone, Copy, Debug)]
pub struct Along {
    pub at: Vec3,
    pub normal: Option<Vec3>,
    pub pressure: Option<f32>,
}

/// Where a dab lands on the clay, in the object's own space, and which way the clay faces there.
#[derive(Clone, Copy, Debug)]
pub struct Site {
    pub centre: Vec3,
    pub normal: Vec3,
    pub pressure: Option<f32>,
}

/// How long the line through the points is.
pub fn length(points: &[Point]) -> f32 {
    points.windows(2).map(|w| w[0].at.distance(w[1].at)).sum()
}

/// The dabs along the line through `points`: one at the first, then one every `spacing` of the way (as the window's stroke does, the first where
/// it presses and the rest as it drags), corners cut no more than the line cuts them. `pressure` is a number for each point, or empty.
/// Gives how many it would take instead when that is more than `max`.
pub fn along(points: &[Point], pressure: &[f32], spacing: f32, max: usize) -> Result<Vec<Along>, usize> {
    let spacing = spacing.max(1e-6);
    let wanted = (length(points) / spacing) as usize + 1;
    if wanted > max {
        return Err(wanted);
    }
    let mut out = Vec::with_capacity(wanted + 1);
    let Some(first) = points.first() else { return Ok(out) };
    let press = |i: usize, t: f32| -> Option<f32> {
        let a = pressure.get(i).copied()?;
        let b = pressure.get(i + 1).copied().unwrap_or(a);
        Some(a + (b - a) * t)
    };
    out.push(Along { at: first.at, normal: first.normal, pressure: press(0, 0.0) });
    let mut owed = 0.0;
    for (i, w) in points.windows(2).enumerate() {
        let (a, b) = (w[0], w[1]);
        let len = a.at.distance(b.at);
        let mut used = 0.0;
        while len > 0.0 && owed + (len - used) >= spacing {
            used += spacing - owed;
            owed = 0.0;
            let t = (used / len).min(1.0);
            let normal = match (a.normal, b.normal) {
                (Some(x), Some(y)) => Some(x.lerp(y, t).normalize_or_zero()).filter(|n| *n != Vec3::ZERO),
                _ => None,
            };
            out.push(Along { at: a.at.lerp(b.at, t), normal, pressure: press(i, t) });
        }
        owed += len - used;
    }
    Ok(out)
}

fn tri_normal(mesh: &SculptMesh, t: u32) -> Vec3 {
    let [a, b, c] = mesh.tris[t as usize].map(|v| mesh.pos[v as usize]);
    (b - a).cross(c - a).normalize_or_zero()
}

/// The place on the clay (the object's own space) nearest `a`, within `reach` of it. A point given with a normal looks first at the clay that faces
/// that way, so a thin part (an ear, a wing) is taken from the side it was aimed at and not from the nearer back of it.
pub fn snap(mesh: &SculptMesh, bvh: &Bvh, to_local: &Affine3A, a: &Along, reach: f32) -> Option<Site> {
    let p = to_local.transform_point3(a.at);
    let want = a.normal.map(|n| to_local.transform_vector3(n).normalize_or_zero()).filter(|n| *n != Vec3::ZERO);
    let hidden = mesh.hide.any();
    let skipped = |t: u32| hidden && mesh.hide.tri(t as usize);
    let near = match want {
        Some(n) => bvh.nearest(p, reach, |t| skipped(t) || tri_normal(mesh, t).dot(n) <= 0.0).or_else(|| bvh.nearest(p, reach, skipped)),
        None => bvh.nearest(p, reach, skipped),
    }?;
    Some(Site { centre: near.point, normal: tri_normal(mesh, near.tri), pressure: a.pressure })
}

/// What `plan` made of a path.
pub struct Plan {
    pub sites: Vec<Site>,
    /// The points that were further from the clay than `reach` and left out (counting from 1, as the recipe's points are).
    pub skipped: Vec<usize>,
}

/// The sites of a path's dabs. `spacing` is the gap between dabs in the object's units; `reach` is how far from the clay a point of the path may be
/// (past it the point is a miss: with `allow_miss` it is left out and the line goes on to the next, without it the plan fails, naming the point).
/// The dabs between the points are put on the nearest clay however far the line strays, as a stroke over a gap would.
pub fn plan(mesh: &SculptMesh, to_local: &Affine3A, points: &[Point], pressure: &[f32], spacing: f32, reach: f32, allow_miss: bool) -> Result<Plan, String> {
    let bvh = Bvh::build(&mesh.pos, &mesh.tris);
    let mut kept = Vec::with_capacity(points.len());
    let mut kept_pressure = Vec::new();
    let mut skipped = Vec::new();
    for (i, p) in points.iter().enumerate() {
        let near = snap(mesh, &bvh, to_local, &Along { at: p.at, normal: p.normal, pressure: None }, reach);
        if near.is_some() {
            kept.push(*p);
            if let Some(v) = pressure.get(i) {
                kept_pressure.push(*v);
            }
        } else if allow_miss {
            skipped.push(i + 1);
        } else {
            let far = bvh.nearest(to_local.transform_point3(p.at), f32::INFINITY, |_| false).map_or(f32::INFINITY, |n| n.dist2.sqrt());
            return Err(format!(
                "point {} ({:.3}, {:.3}, {:.3}) is {far:.3} from the clay, further than the brush's radius {reach:.3} (`allow_miss` skips such points)",
                i + 1, p.at.x, p.at.y, p.at.z
            ));
        }
    }
    if kept.is_empty() {
        return Err("none of the points is on the clay (within the brush's radius of it): check the points are in the scene's space and on the model".to_string());
    }
    let dabs = along(&kept, &kept_pressure, spacing, MAX_DABS).map_err(|n| format!("the path needs {n} dabs at this radius, more than the {MAX_DABS} one step may lay: use a bigger `world_radius` or a shorter path"))?;
    let sites = dabs.iter().filter_map(|a| snap(mesh, &bvh, to_local, a, f32::INFINITY)).collect();
    Ok(Plan { sites, skipped })
}

/// Where a dab should go now that the clay under the path may have been moved by the dabs before it: the surface along the way the clay faced where
/// the site was found, within a couple of radii (or the site as it was, if that finds nothing).
pub fn reseat(mesh: &SculptMesh, site: &Site, radius: f32) -> Vec3 {
    let origin = site.centre + site.normal * radius;
    match mesh.raycast(origin, -site.normal) {
        Some((t, _)) if t <= radius * 2.5 => origin - site.normal * t,
        _ => site.centre,
    }
}

/// Lays a whole stroke on a mesh with no window: `plan`'s sites, one `Dab` each at `strength` (times the site's pressure) and `radius`, through a
/// stroke of `tool`. Gives the stroke so a test can read its before picture. The window's own laying is the same dab by dab (`BarroApp::dab_at`).
#[cfg(test)]
pub fn lay(mesh: &mut SculptMesh, dirty: &mut Dirty, tool: Tool, sites: &[Site], radius: f32, strength: f32, invert: bool) -> Stroke {
    let mut stroke = Stroke::begin(tool, mesh, Before::default());
    dirty.begin(mesh.pos.len());
    for s in sites {
        let centre = if matches!(tool, Tool::Mask | Tool::FaceSet | Tool::Paint) { s.centre } else { reseat(mesh, s, radius) };
        stroke.dab(mesh, Dab { centre, radius, strength: strength * s.pressure.unwrap_or(1.0), invert }, dirty);
        if !matches!(tool, Tool::Mask | Tool::FaceSet | Tool::Paint) {
            dirty.finish(mesh);
            dirty.begin(mesh.pos.len());
        }
    }
    dirty.finish(mesh);
    stroke
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::colour;

    fn pt(x: f32, y: f32, z: f32) -> Point {
        Point { at: Vec3::new(x, y, z), normal: None }
    }

    fn painted(m: &SculptMesh) -> Vec<usize> {
        (0..m.pos.len()).filter(|&v| colour::amount(m.colour.get(v)) > 0).collect()
    }

    #[test]
    fn dabs_are_spaced_along_the_line_from_its_first_point() {
        let line = [pt(0.0, 0.0, 0.0), pt(1.0, 0.0, 0.0), pt(1.0, 1.0, 0.0)];
        let d = along(&line, &[], 0.25, 100).unwrap();
        // 2 units of line at 0.25 is 8 gaps, so 9 dabs, the first on the first point.
        assert_eq!(d.len(), 9);
        assert_eq!(d[0].at, Vec3::ZERO);
        assert!(d.windows(2).all(|w| (w[0].at.distance(w[1].at) - 0.25).abs() < 1e-4 || w[0].at.x > 0.99), "{d:?}");
        // The gap is carried round the corner: the fifth dab is exactly one gap past it, not restarted there.
        assert!((d[4].at - Vec3::new(1.0, 0.0, 0.0)).length() < 1e-4);
        assert!(d.iter().all(|a| a.pressure.is_none()));
        // A path that is a single point is a single dab.
        assert_eq!(along(&line[..1], &[], 0.25, 100).unwrap().len(), 1);
    }

    #[test]
    fn pressure_is_eased_along_the_line() {
        let line = [pt(0.0, 0.0, 0.0), pt(1.0, 0.0, 0.0)];
        let d = along(&line, &[0.0, 1.0], 0.25, 100).unwrap();
        let p: Vec<f32> = d.iter().map(|a| a.pressure.unwrap()).collect();
        assert_eq!(p.len(), 5);
        assert!(p.windows(2).all(|w| w[1] > w[0]));
        assert!((p[2] - 0.5).abs() < 1e-4 && p[0] == 0.0);
    }

    #[test]
    fn a_path_that_needs_too_many_dabs_says_so() {
        let line = [pt(0.0, 0.0, 0.0), pt(100.0, 0.0, 0.0)];
        assert!((99_990..=100_010).contains(&along(&line, &[], 0.001, 1000).unwrap_err()));
    }

    #[test]
    fn sites_are_put_on_the_nearest_clay_and_a_far_point_is_a_miss() {
        let m = SculptMesh::icosphere(5, 1.0);
        let up = Affine3A::IDENTITY;
        // Points a little off the clay come down onto it.
        let p = plan(&m, &up, &[pt(0.0, 0.0, 1.1), pt(0.3, 0.0, 1.05)], &[], 0.05, 0.3, false).unwrap();
        assert!(p.sites.len() > 4 && p.skipped.is_empty());
        for s in &p.sites {
            assert!((s.centre.length() - 1.0).abs() < 0.02, "{:?}", s.centre);
            assert!(s.normal.dot(s.centre.normalize()) > 0.95);
        }
        // A point 2 units off is named, and with allow_miss is left out.
        let far = [pt(0.0, 0.0, 1.0), pt(0.0, 3.0, 0.0), pt(0.2, 0.0, 1.0)];
        let why = plan(&m, &up, &far, &[], 0.05, 0.3, false).err().unwrap();
        assert!(why.contains("point 2") && why.contains("allow_miss"), "{why}");
        let p = plan(&m, &up, &far, &[], 0.05, 0.3, true).unwrap();
        assert_eq!(p.skipped, vec![2]);
        assert!(p.sites.iter().all(|s| s.centre.z > 0.9), "the line goes from the first kept point to the next");
        let why = plan(&m, &up, &[pt(0.0, 3.0, 0.0)], &[], 0.05, 0.3, true).err().unwrap();
        assert!(why.contains("none of the points"), "{why}");
    }

    #[test]
    fn the_scene_may_move_the_object() {
        // An object standing 5 along X: the path is given in the scene, where the sphere's near side is at x = 4.
        let m = SculptMesh::icosphere(5, 1.0);
        let to_local = Affine3A::from_translation(Vec3::new(5.0, 0.0, 0.0)).inverse();
        let p = plan(&m, &to_local, &[pt(4.0, 0.0, 0.0), pt(4.1, 0.2, 0.0)], &[], 0.05, 0.3, false).unwrap();
        assert!(p.sites.iter().all(|s| s.centre.x < -0.9), "in the object's own space the near side is at x = -1: {:?}", p.sites[0].centre);
    }

    #[test]
    fn a_normal_picks_the_side_of_a_thin_part_it_was_aimed_at() {
        // A flat plate 0.1 thick, the point nearer its back than its front but aimed at the front.
        let mut m = SculptMesh::icosphere(4, 1.0);
        for p in &mut m.pos {
            p.z *= 0.05;
        }
        let up = Affine3A::IDENTITY;
        let a = Along { at: Vec3::new(0.0, 0.0, -0.2), normal: Some(Vec3::Z), pressure: None };
        let bvh = Bvh::build(&m.pos, &m.tris);
        let s = snap(&m, &bvh, &up, &a, 1.0).unwrap();
        assert!(s.normal.z > 0.9 && s.centre.z > 0.0, "{s:?}");
        let s = snap(&m, &bvh, &up, &Along { normal: None, ..a }, 1.0).unwrap();
        assert!(s.normal.z < -0.9, "with no normal the nearer, back side is taken");
    }

    #[test]
    fn a_surface_paint_path_colours_the_points_near_it_and_none_far() {
        let mut m = SculptMesh::icosphere(6, 1.0);
        let (radius, rgb) = (0.15, [200, 60, 50]);
        let p = plan(&m, &Affine3A::IDENTITY, &[pt(-0.4, 0.0, 0.92), pt(0.4, 0.0, 0.92)], &[], radius * crate::shape::USUAL_GAP, radius, false).unwrap();
        let mut dirty = Dirty::default();
        let mut s = Stroke::begin(Tool::Paint, &m, Before::default());
        s.paint = rgb;
        dirty.begin(m.pos.len());
        for site in &p.sites {
            s.dab(&mut m, Dab { centre: site.centre, radius, strength: 1.0, invert: false }, &mut dirty);
        }
        let hit = painted(&m);
        assert!(hit.len() > 100, "{}", hit.len());
        let path = |q: Vec3| {
            // The distance from the line (-0.4..0.4, 0, ~0.92) to the point, on the sphere.
            let c = Vec3::new(q.x.clamp(-0.4, 0.4), 0.0, 0.92);
            (q - c).length()
        };
        assert!(hit.iter().all(|&v| path(m.pos[v]) < radius * 1.3), "nothing is painted far from the path");
        let near: Vec<usize> = (0..m.pos.len()).filter(|&v| path(m.pos[v]) < radius * 0.5 && m.pos[v].z > 0.5).collect();
        assert!(near.len() > 20 && near.iter().all(|v| hit.contains(v)), "everything on the path is");
        let far = (0..m.pos.len()).find(|&v| m.pos[v].z < -0.9).unwrap();
        assert_eq!(m.colour.get(far), colour::BARE);
        assert_eq!(colour::unpack(m.colour.get(hit[hit.len() / 2]))[..3], rgb);
        assert!(!s.before.verts.is_empty() || !s.before.colour.is_empty(), "the stroke kept what it changed, so it is one undo step");
    }

    /// What the window does for a drag: dabs a fraction of a radius apart along the path as the screen has it (here the camera looks straight down -Z at the
    /// unit sphere, so the pointer's place is the clay's x and y, and a point's depth is the sphere's), each put where the ray meets the clay.
    #[test]
    fn it_matches_the_windows_brush_for_the_same_world_radius() {
        let radius = 0.15;
        let spacing = radius * crate::shape::USUAL_GAP;
        let (from, to) = (Vec3::new(-0.3, 0.1, 0.0), Vec3::new(0.3, -0.1, 0.0));
        let on_sphere = |x: f32, y: f32| Vec3::new(x, y, (1.0 - x * x - y * y).sqrt());
        let stroke = |tool: Tool, sites: &[Vec3]| {
            let mut m = SculptMesh::icosphere(6, 1.0);
            let mut s = Stroke::begin(tool, &m, Before::default());
            s.paint = [10, 200, 90];
            let mut d = Dirty::default();
            d.begin(m.pos.len());
            for &c in sites {
                s.dab(&mut m, Dab { centre: c, radius, strength: 0.8, invert: false }, &mut d);
            }
            m
        };
        // The window: the walker puts a dab on the press and one every `spacing` of the pointer's travel, and each dab is a ray into the clay.
        let travel = (to - from).length();
        let n = (travel / spacing) as usize;
        let window: Vec<Vec3> = (0..=n).map(|k| from + (to - from) * (k as f32 * spacing / travel)).map(|q| on_sphere(q.x, q.y)).collect();
        let reference = stroke(Tool::Paint, &window);
        // The recipe: the same line given on the surface, as points a ray-caster would give along it (a point every 0.1 of the way, a hair off the clay).
        let m = SculptMesh::icosphere(6, 1.0);
        let along_it: Vec<Point> = (0..=10).map(|k| from + (to - from) * (k as f32 / 10.0)).map(|q| Point { at: on_sphere(q.x, q.y) * 1.01, normal: None }).collect();
        let plan = plan(&m, &Affine3A::IDENTITY, &along_it, &[], spacing, radius, false).unwrap();
        let surface = stroke(Tool::Paint, &plan.sites.iter().map(|s| s.centre).collect::<Vec<_>>());
        let (a, b) = (painted(&reference), painted(&surface));
        let both = a.iter().filter(|v| b.contains(v)).count();
        let either = a.len() + b.len() - both;
        assert!(a.len() > 200, "{}", a.len());
        assert!(both as f32 / either as f32 > 0.95, "the same points are painted: {both} of {either}");
        // As much paint, point for point: the dabs fall a hair differently (the window spaces by the pointer's travel on the screen, which on a slope is a
        // little less than the clay's), so a point at the fringe of a dab differs most, but the sum and the mean over the points stay close.
        let total = |m: &SculptMesh, of: &[usize]| of.iter().map(|&v| colour::amount(m.colour.get(v)) as f32).sum::<f32>();
        let (ta, tb) = (total(&reference, &a), total(&surface, &b));
        let mean = a.iter().chain(b.iter()).collect::<std::collections::HashSet<_>>().iter().map(|&&v| (colour::amount(reference.colour.get(v)) as f32 - colour::amount(surface.colour.get(v)) as f32).abs()).sum::<f32>() / either as f32;
        assert!((ta - tb).abs() / ta < 0.03, "the same amount of paint: {ta} against {tb}");
        assert!(mean < 8.0, "and point for point (mean difference {mean} of 255)");
        // A brush that moves the clay too: Inflate along the same path lifts the same points by nearly the same amount.
        let mut w = SculptMesh::icosphere(6, 1.0);
        let mut d = Dirty::default();
        let mut s = Stroke::begin(Tool::Inflate, &w, Before::default());
        d.begin(w.pos.len());
        for &c in &window {
            s.dab(&mut w, Dab { centre: c, radius, strength: 0.5, invert: false }, &mut d);
            d.finish(&mut w);
            d.begin(w.pos.len());
        }
        let mut r = SculptMesh::icosphere(6, 1.0);
        let sites = plan.sites.clone();
        let mut d = Dirty::default();
        lay(&mut r, &mut d, Tool::Inflate, &sites, radius, 0.5, false);
        let lift = |m: &SculptMesh| m.pos.iter().map(|p| p.length()).fold(0.0f32, f32::max);
        assert!(lift(&w) > 1.01, "the window's stroke raised the clay: {}", lift(&w));
        assert!((lift(&w) - lift(&r)).abs() < 0.02 * (lift(&w) - 1.0).max(0.05) + 0.01, "{} against {}", lift(&w), lift(&r));
    }

    #[test]
    fn a_face_set_stroke_on_the_surface_marks_the_triangles_it_passes() {
        let mut m = SculptMesh::icosphere(6, 1.0);
        let p = plan(&m, &Affine3A::IDENTITY, &[pt(0.0, 0.0, 1.0)], &[], 0.02, 0.2, false).unwrap();
        assert_eq!(p.sites.len(), 1);
        let mut d = Dirty::default();
        let mut s = Stroke::begin(Tool::FaceSet, &m, Before::default());
        s.set_id = 3;
        d.begin(m.pos.len());
        s.dab(&mut m, Dab { centre: p.sites[0].centre, radius: 0.2, strength: 1.0, invert: false }, &mut d);
        let n = (0..m.tris.len()).filter(|&t| m.sets.id(t) == 3).count();
        assert!(n > 50 && n < m.tris.len() / 4, "{n}");
    }
}
