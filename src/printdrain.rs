//! Drain holes for a hollowed model: GPU-free, nothing in the window.
//!
//! A hollowed model is a skin and a cavity, two surfaces that don't touch (`hollow.rs` makes the cavity's triangles face into it, so it has a
//! negative volume). `find` tells each such cavity from the outside by that sign, and for each suggests two holes for the way the model stands:
//! one at the cavity's lowest place, so the resin runs out, and one at its highest, so air can get in. Each hole runs straight along the way up from
//! its place in the cavity to the outside, so it is as short as the model lets it be, and the lowest place is chosen among those within half a hole's
//! width of the lowest, for the shortest way out. A cavity that nothing reaches has no hole, and the answer says so.
//!
//! `drill` cuts holes (suggested or placed by hand) into a model that is already hollow, with the exact subtract of `boolean.rs`: each prism starts
//! outside the surface and goes in as far as the cavity wall it meets (found with a ray), so a hole that misses every cavity is left out and counted.

use std::collections::HashMap;

use glam::Vec3;
use rayon::prelude::*;

use crate::boolean::{self, Op};
use crate::bvh::Bvh;
use crate::cutparts::{Input, Part};
use crate::hollow::Drain;
use crate::printkey::{prism, profile, Shape};
use crate::remesh::{Ctl, Stop};

#[derive(Clone, Debug)]
pub struct Hole {
    /// Where it starts on the outside, and the way out (straight down for a drain, straight up for a vent).
    pub drain: Drain,
    pub vent: bool,
    /// How far it runs through the wall.
    pub depth: f32,
}

#[derive(Clone, Debug)]
pub struct CavityPlan {
    pub tris: usize,
    pub volume: f32,
    /// The lowest and highest points of the cavity.
    pub low: Vec3,
    pub high: Vec3,
    pub holes: Vec<Hole>,
    /// What there is to say if two holes can't be had.
    pub warning: Option<String>,
}

pub struct Found {
    pub cavities: Vec<CavityPlan>,
    pub ms: f32,
}

fn find_root(p: &mut [u32], mut i: u32) -> u32 {
    while p[i as usize] != i {
        p[i as usize] = p[p[i as usize] as usize];
        i = p[i as usize];
    }
    i
}

/// Which triangles are in a cavity: the surfaces that enclose less than nothing, once every surface is read the way the whole model's volume says
/// is out. Also each triangle's surface (the number of its first point's root).
pub fn cavity_tris(pos: &[Vec3], tris: &[[u32; 3]]) -> (Vec<bool>, Vec<u32>) {
    let mut parent: Vec<u32> = (0..pos.len() as u32).collect();
    for t in tris.iter().filter(|t| !crate::mesh::is_blank(**t)) {
        let r = find_root(&mut parent, t[0]);
        for &v in &t[1..] {
            let q = find_root(&mut parent, v);
            if q != r {
                parent[q as usize] = r;
            }
        }
    }
    let comp: Vec<u32> = tris.iter().map(|t| find_root(&mut parent, t[0])).collect();
    let mut vol: HashMap<u32, f64> = HashMap::new();
    for (t, &c) in tris.iter().zip(&comp) {
        if !crate::mesh::is_blank(*t) {
            *vol.entry(c).or_default() += pos[t[0] as usize].as_dvec3().dot(pos[t[1] as usize].as_dvec3().cross(pos[t[2] as usize].as_dvec3())) / 6.0;
        }
    }
    // A model wound inside out as a whole is read the other way up.
    let flip = if vol.values().sum::<f64>() < 0.0 { -1.0 } else { 1.0 };
    let scale: f64 = vol.values().map(|v| v.abs()).sum::<f64>().max(1e-30);
    let flags = tris.iter().zip(&comp).map(|(t, c)| !crate::mesh::is_blank(*t) && vol[c] * flip < -1e-7 * scale).collect();
    (flags, comp)
}

/// The cavities of a hollow model, each with the holes it should have for the way it stands (`up` is the way up in the model's own space) and
/// `radius` the radius of a hole.
pub fn find(pos: &[Vec3], tris: &[[u32; 3]], up: Vec3, radius: f32, ctl: &Ctl) -> Result<Found, Stop> {
    let started = std::time::Instant::now();
    let up = up.normalize_or_zero();
    if up == Vec3::ZERO {
        return Err(Stop::Failed("there is no way up to drain towards".to_string()));
    }
    let (is_cavity, comp) = cavity_tris(pos, tris);
    let mut by_cavity: HashMap<u32, Vec<u32>> = HashMap::new();
    for (t, (&c, &cav)) in comp.iter().zip(&is_cavity).enumerate() {
        if cav {
            by_cavity.entry(c).or_default().push(t as u32);
        }
    }
    if by_cavity.is_empty() {
        return Ok(Found { cavities: Vec::new(), ms: started.elapsed().as_secs_f32() * 1000.0 });
    }
    (ctl.say)(0.2);
    let tree = Bvh::build(pos, tris);
    (ctl.say)(0.5);
    let mut groups: Vec<(u32, Vec<u32>)> = by_cavity.into_iter().collect();
    groups.sort_by_key(|g| std::cmp::Reverse(g.1.len()));
    let reach = tree.bounds();
    let far = (reach.1 - reach.0).length() * 2.0;
    let way_out = |p: Vec3, out: Vec3, own: u32| -> Option<(f32, Vec3)> {
        // From a point on the cavity wall towards the outside: the first surface that isn't the cavity's own, leaving the solid.
        let origin = p + out * (radius * 0.01).max(1e-4);
        let hit = tree.ray(origin, out, far, |t| comp[t as usize] == own)?;
        let [a, b, c] = tris[hit.tri as usize].map(|v| pos[v as usize]);
        let n = (b - a).cross(c - a);
        (!is_cavity[hit.tri as usize] && n.dot(out) > 0.0).then(|| (hit.t, origin + out * hit.t))
    };
    let mut cavities = Vec::new();
    for (own, list) in &groups {
        let mut verts: Vec<u32> = list.iter().flat_map(|&t| tris[t as usize]).collect();
        verts.sort_unstable();
        verts.dedup();
        let heights: Vec<(f32, u32)> = verts.par_iter().map(|&v| (pos[v as usize].dot(up), v)).collect();
        let (lo, hi) = heights.iter().fold((f32::MAX, f32::MIN), |(a, b), h| (a.min(h.0), b.max(h.0)));
        let volume: f64 = list.iter().map(|&t| {
            let [a, b, c] = tris[t as usize].map(|v| pos[v as usize].as_dvec3());
            a.dot(b.cross(c)) / 6.0
        }).sum();
        let (lowest, highest) = (heights.iter().find(|h| h.0 == lo).unwrap().1, heights.iter().find(|h| h.0 == hi).unwrap().1);
        let mut holes = Vec::new();
        let mut warning = None;
        for (vent, out, edge) in [(false, -up, lo), (true, up, hi)] {
            // Within half a hole of the extreme, the ones with the shortest way out.
            let mut near: Vec<u32> = heights.iter().filter(|h| (h.0 - edge).abs() <= radius * 0.5).map(|h| h.1).collect();
            if near.len() > 32 {
                let step = near.len() as f32 / 32.0;
                near = (0..32).map(|i| near[(i as f32 * step) as usize]).collect();
            }
            let best = near.iter().filter_map(|&v| way_out(pos[v as usize], out, *own).map(|(t, at)| (t, at, v))).min_by(|a, b| a.0.total_cmp(&b.0));
            match best {
                Some((depth, at, _)) => holes.push(Hole { drain: Drain { at, normal: out }, vent, depth }),
                None => {
                    warning.get_or_insert_with(|| format!("nothing outside is {} this cavity's {}, so no hole can go there", if vent { "above" } else { "below" }, if vent { "highest place" } else { "lowest place" }));
                }
            }
        }
        if warning.is_none() && hi - lo < radius * 4.0 {
            warning = Some("this cavity is too short for two holes apart; one hole will drain it but air has nowhere to come in".to_string());
        }
        cavities.push(CavityPlan { tris: list.len(), volume: volume.abs() as f32, low: pos[lowest as usize], high: pos[highest as usize], holes, warning });
    }
    (ctl.say)(1.0);
    Ok(Found { cavities, ms: started.elapsed().as_secs_f32() * 1000.0 })
}

pub struct Drilled {
    pub part: Part,
    pub drilled: usize,
    /// The holes that met no cavity (by their place in the list).
    pub missed: Vec<usize>,
}

/// Cuts `holes` of `radius` into a hollow model: each from outside the surface to just past the cavity wall it meets.
pub fn drill(input: &Input, holes: &[Drain], radius: f32, ctl: &Ctl) -> Result<Drilled, Stop> {
    let (pos, tris) = (input.pos, input.tris);
    let (is_cavity, _) = cavity_tris(pos, tris);
    if !is_cavity.iter().any(|&c| c) {
        return Err(Stop::Failed("the model has no cavity to drain: hollow it first".to_string()));
    }
    let tree = Bvh::build(pos, tris);
    (ctl.say)(0.1);
    let outline = profile(Shape::Round, radius);
    let (mut cpos, mut ctris): (Vec<Vec3>, Vec<[u32; 3]>) = (Vec::new(), Vec::new());
    let mut missed = Vec::new();
    let mut drilled = 0;
    for (i, d) in holes.iter().enumerate() {
        let Some(n) = d.normal.try_normalize() else {
            missed.push(i);
            continue;
        };
        let dir = -n;
        // From a little outside the surface, in: the outside, then (if the hole is any use) the wall of a cavity, then the far wall of that.
        let mut origin = d.at + n * radius * 0.5;
        let mut start = 0.0;
        let mut end = None;
        for _ in 0..6 {
            let Some(hit) = tree.ray(origin, dir, f32::MAX, |_| false) else { break };
            let [a, b, c] = tris[hit.tri as usize].map(|v| pos[v as usize]);
            let leaving = (b - a).cross(c - a).dot(dir) > 0.0;
            let t = start + hit.t;
            match (end, leaving, is_cavity[hit.tri as usize]) {
                (None, true, true) => end = Some((t, t)),
                (None, true, false) => break,
                (Some((wall, _)), false, _) => {
                    end = Some((wall, t));
                    break;
                }
                _ => {}
            }
            origin += dir * (hit.t + 1e-4);
            start += hit.t + 1e-4;
        }
        let Some((wall, far_wall)) = end else {
            missed.push(i);
            continue;
        };
        // Along the hole from the surface point (the ray began half a radius out).
        let wall_at = wall - radius * 0.5;
        let far_at = far_wall - radius * 0.5;
        let reach = (wall_at + radius * 1.5).min(if far_at > wall_at { (wall_at + far_at) * 0.5 } else { f32::MAX }).max(wall_at + radius * 0.2);
        let u = dir.any_orthonormal_vector();
        let v = dir.cross(u);
        let (p, t) = prism(&outline, d.at, dir, u, v, -radius * 2.0, reach);
        let base = cpos.len() as u32;
        cpos.extend(p);
        ctris.extend(t.iter().map(|t| t.map(|x| x + base)));
        drilled += 1;
    }
    if drilled == 0 {
        return Err(Stop::Failed("none of the holes reaches a cavity: put them where the wall is over one (the suggestions do)".to_string()));
    }
    let cutter = Input { pos: &cpos, tris: &ctris, mask: &[], hidden: &[], sets: &[] };
    let out = boolean::run(input, &cutter, &boolean::Options { op: Op::Subtract, seam_set: 0 }, &Ctl { say: &|f| (ctl.say)(0.2 + f * 0.8), cancel: ctl.cancel })?;
    Ok(Drilled { part: out.part, drilled, missed })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hollow::{self, Options};
    use std::sync::atomic::AtomicBool;

    fn ctl_run<T>(f: impl FnOnce(&Ctl) -> T) -> T {
        let cancel = AtomicBool::new(false);
        f(&Ctl { say: &|_| {}, cancel: &cancel })
    }

    fn hollow_ball(level: u32, r: f32, wall: f32) -> Part {
        let m = crate::mesh::SculptMesh::icosphere(level, r);
        let tris = m.tris.to_vec();
        ctl_run(|c| hollow::hollow(&Input { pos: &m.pos, tris: &tris, mask: &[], hidden: &[], sets: &[] }, &Options { wall, voxel: None, holes: vec![], hole_radius: 1.0 }, c)).unwrap().0
    }

    fn volume(p: &Part) -> f64 {
        p.tris.iter().map(|t| p.pos[t[0] as usize].as_dvec3().dot(p.pos[t[1] as usize].as_dvec3().cross(p.pos[t[2] as usize].as_dvec3())) / 6.0).sum()
    }

    #[test]
    fn a_sealed_cavity_gets_a_low_hole_and_a_high_vent_and_drilling_them_opens_it() {
        let ball = hollow_ball(4, 30.0, 2.0);
        let f = ctl_run(|c| find(&ball.pos, &ball.tris, Vec3::Y, 1.5, c)).unwrap();
        assert_eq!(f.cavities.len(), 1);
        let c = &f.cavities[0];
        assert!(c.warning.is_none(), "{:?}", c.warning);
        assert_eq!(c.holes.len(), 2);
        let (low, vent) = (&c.holes[0], &c.holes[1]);
        assert!(!low.vent && vent.vent);
        // The low hole comes out at the bottom of the ball, the vent at the top, each a wall thick.
        assert!(low.drain.at.y < -29.0 && vent.drain.at.y > 29.0, "{:?} {:?}", low.drain.at, vent.drain.at);
        assert!((low.depth - 2.0).abs() < 0.4 && (vent.depth - 2.0).abs() < 0.4, "{} {}", low.depth, vent.depth);
        assert!(c.low.y < -27.0 && c.high.y > 27.0);
        let drains: Vec<Drain> = c.holes.iter().map(|h| h.drain).collect();
        let before = volume(&ball);
        let done = ctl_run(|k| drill(&Input { pos: &ball.pos, tris: &ball.tris, mask: &[], hidden: &[], sets: &[] }, &drains, 1.5, k)).unwrap();
        assert_eq!((done.drilled, done.missed.len()), (2, 0));
        let taken = before - volume(&done.part);
        let one = std::f64::consts::PI * 1.5 * 1.5 * 2.0;
        assert!(taken > one * 1.2 && taken < one * 5.0, "{taken} against {one} each");
        // Drilled, nothing is sealed any more.
        let again = ctl_run(|c| find(&done.part.pos, &done.part.tris, Vec3::Y, 1.5, c)).unwrap();
        assert!(again.cavities.is_empty());
    }

    #[test]
    fn the_way_it_stands_decides_which_end_is_low() {
        let ball = hollow_ball(4, 30.0, 2.0);
        // Turned on its side, the low hole comes out at the side.
        let f = ctl_run(|c| find(&ball.pos, &ball.tris, Vec3::X, 1.5, c)).unwrap();
        let low = &f.cavities[0].holes[0];
        assert!(low.drain.at.x < -29.0 && low.drain.at.y.abs() < 3.0, "{:?}", low.drain.at);
    }

    #[test]
    fn a_solid_model_has_no_cavities_and_a_hole_that_misses_is_left_out() {
        let m = crate::mesh::SculptMesh::icosphere(3, 20.0);
        let tris = m.tris.to_vec();
        let f = ctl_run(|c| find(&m.pos, &tris, Vec3::Y, 1.0, c)).unwrap();
        assert!(f.cavities.is_empty());
        let ball = hollow_ball(4, 30.0, 2.0);
        let e = ctl_run(|k| drill(&Input { pos: &m.pos, tris: &tris, mask: &[], hidden: &[], sets: &[] }, &[Drain { at: Vec3::new(0.0, -20.0, 0.0), normal: -Vec3::Y }], 1.0, k)).err().unwrap();
        assert!(matches!(&e, Stop::Failed(s) if s.contains("no cavity")), "{e:?}");
        // On a hollow ball, one hole placed true and one where the wall is over no cavity at all (a point off the ball).
        let drains = [Drain { at: Vec3::new(0.0, -30.0, 0.0), normal: -Vec3::Y }, Drain { at: Vec3::new(40.0, 0.0, 0.0), normal: Vec3::Y }];
        let d = ctl_run(|k| drill(&Input { pos: &ball.pos, tris: &ball.tris, mask: &[], hidden: &[], sets: &[] }, &drains, 1.5, k)).unwrap();
        assert_eq!((d.drilled, d.missed.clone()), (1, vec![1]));
    }

    #[test]
    fn two_cavities_each_get_their_own_pair() {
        // Two hollow balls apart, joined into one model.
        let (a, b) = (hollow_ball(4, 20.0, 2.0), hollow_ball(4, 20.0, 2.0));
        let mut pos = a.pos.clone();
        let mut tris = a.tris.clone();
        let base = pos.len() as u32;
        pos.extend(b.pos.iter().map(|p| *p + Vec3::new(60.0, 0.0, 0.0)));
        tris.extend(b.tris.iter().map(|t| t.map(|v| v + base)));
        let f = ctl_run(|c| find(&pos, &tris, Vec3::Y, 1.5, c)).unwrap();
        assert_eq!(f.cavities.len(), 2);
        assert!(f.cavities.iter().all(|c| c.holes.len() == 2 && c.warning.is_none()));
    }

    /// `cargo test --release drain_timing -- --ignored --nocapture`: the cavities of a hollow ball of 5.2 million triangles (an icosphere, level 9, its cavity
    /// the same again): finding them and suggesting the holes.
    #[test]
    #[ignore]
    fn drain_timing() {
        for level in [7u32, 8, 9] {
            let m = crate::mesh::SculptMesh::icosphere(level, 30.0);
            let mut pos: Vec<Vec3> = m.pos.clone();
            let n = pos.len() as u32;
            pos.extend(m.pos.iter().map(|p| *p * (28.0 / 30.0)));
            let mut tris = m.tris.to_vec();
            tris.extend(m.tris.iter().map(|t| [t[0] + n, t[2] + n, t[1] + n]));
            let t = std::time::Instant::now();
            let f = ctl_run(|c| find(&pos, &tris, Vec3::Y, 1.5, c)).unwrap();
            println!("{} triangles: {} cavity, {} holes suggested in {:.0} ms", crate::io::group_digits(tris.len()), f.cavities.len(), f.cavities[0].holes.len(), t.elapsed().as_secs_f32() * 1000.0);
        }
    }
}
