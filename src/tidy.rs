//! A worked model, put back in order for the file.
//!
//! Dynamic topology leaves empty slots behind (a collapse gives its vertex and triangles back, the
//! last page is padded to full) and puts new points on spill pages at the end, so a model worked a
//! lot has looser pages than a fresh one: the picking boxes are bigger and the brushes look at more.
//! A save closes the empty slots up and sorts what's left into tight pages again, on the worker, so
//! the window never waits for it and the next open starts with a model as good as a new one.
//!
//! Every layer goes through the same permutation: the points' (the mask, any other layer) and the
//! triangles' (the hidden bits and the face sets), so nothing slides off what it belonged to.

use glam::Vec3;
use rayon::prelude::*;

use crate::io::{Layer, Scene};
use crate::mesh::{is_blank, paged_order};

/// A model with its empty slots closed up and its pages tight, every layer carried along.
pub struct Tidy {
    pub pos: Vec<Vec3>,
    pub tris: Vec<[u32; 3]>,
    /// The point layers, in the order given, each one value a point.
    pub layers: Vec<Vec<f32>>,
    /// The hidden triangles' bits, or empty when none are.
    pub hidden: Vec<u64>,
    /// The face sets' numbers, a triangle each, or empty when no triangle is in a set.
    pub sets: Vec<u16>,
}

/// The model put in order, or `None` when it has no empty slot (a fresh model, or one saved this way before) and is as it should be.
/// `layers` are per-point (as long as `pos`), `hidden` and `sets` per-triangle (or empty).
pub fn tidy(pos: &[Vec3], tris: &[[u32; 3]], layers: &[&[f32]], hidden: &[u64], sets: &[u16]) -> Option<Tidy> {
    let mut used = vec![false; pos.len()];
    let mut blank = false;
    for t in tris {
        if is_blank(*t) {
            blank = true;
        } else {
            for &c in t {
                used[c as usize] = true;
            }
        }
    }
    let gaps = used.iter().any(|u| !u);
    if !blank && !gaps {
        return None;
    }
    // The points that are used, in the order they were, then the order the pages want them.
    let kept: Vec<u32> = (0..pos.len() as u32).filter(|&v| used[v as usize]).collect();
    let near: Vec<Vec3> = kept.iter().map(|&v| pos[v as usize]).collect();
    let order = paged_order(&near);
    let from: Vec<u32> = order.iter().map(|&i| kept[i as usize]).collect();
    let mut remap = vec![u32::MAX; pos.len()];
    for (new, &old) in from.iter().enumerate() {
        remap[old as usize] = new as u32;
    }
    // The triangles that are used, by lowest corner (then by where they were, so the same model always comes out the same).
    let mut keep: Vec<(u32, u32)> = (0..tris.len() as u32)
        .into_par_iter()
        .filter(|&t| !is_blank(tris[t as usize]))
        .map(|t| {
            let c = tris[t as usize];
            (remap[c[0] as usize].min(remap[c[1] as usize]).min(remap[c[2] as usize]), t)
        })
        .collect();
    keep.par_sort_unstable();
    let out_tris: Vec<[u32; 3]> = keep.par_iter().map(|&(_, t)| tris[t as usize].map(|c| remap[c as usize])).collect();
    let out_pos: Vec<Vec3> = from.par_iter().map(|&v| pos[v as usize]).collect();
    let out_layers = layers.iter().map(|l| if l.len() == pos.len() { from.par_iter().map(|&v| l[v as usize]).collect() } else { Vec::new() }).collect();
    let out_sets: Vec<u16> = if sets.iter().any(|&s| s != 0) { keep.par_iter().map(|&(_, t)| sets.get(t as usize).copied().unwrap_or(0)).collect() } else { Vec::new() };
    let mut out_hidden = Vec::new();
    if hidden.iter().any(|&w| w != 0) {
        out_hidden = vec![0u64; keep.len().div_ceil(64)];
        for (k, &(_, t)) in keep.iter().enumerate() {
            if hidden.get(t as usize >> 6).is_some_and(|w| w >> (t & 63) & 1 == 1) {
                out_hidden[k >> 6] |= 1 << (k & 63);
            }
        }
    }
    Some(Tidy { pos: out_pos, tris: out_tris, layers: out_layers, hidden: out_hidden, sets: out_sets })
}

/// Puts a scene about to be saved (or just opened) in order, when it needs it. Levels of subdivision are left as they are: a mesh with
/// levels has no empty slots (dynamic topology drops them), and their numbering is the levels' own. Says whether anything changed.
pub fn tidy_scene(scene: &mut Scene) -> bool {
    // Every object of a scene is tidied, the first and the ones after it.
    let mut changed = false;
    for s in &mut scene.more {
        changed |= tidy_scene(s);
    }
    changed | tidy_object(scene)
}

fn tidy_object(scene: &mut Scene) -> bool {
    if scene.multires.is_some() {
        return false;
    }
    let layers: Vec<&[f32]> = scene.layers.iter().map(|l| l.values.as_slice()).collect();
    let Some(t) = tidy(&scene.pos, &scene.tris, &layers, &scene.hidden, &scene.sets) else { return false };
    scene.pos = t.pos;
    scene.tris = std::sync::Arc::new(t.tris);
    let names: Vec<String> = scene.layers.iter().map(|l| l.name.clone()).collect();
    scene.layers = names.into_iter().zip(t.layers).map(|(name, values)| Layer { name, values }).collect();
    scene.hidden = std::sync::Arc::new(t.hidden);
    scene.sets = std::sync::Arc::new(t.sets);
    // The triangles are new, so the pairing is of the old ones.
    scene.pairs = Default::default();
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{PAGE, SculptMesh, TRI_PAGE};
    use crate::topo::Topo;

    /// A sphere worked with detail where `at` is: splits, then collapses, so it has spill pages and empty slots.
    fn worked() -> SculptMesh {
        let mut m = SculptMesh::icosphere(5, 1.0);
        let mut topo = Topo::default();
        topo.unlimited = true;
        topo.begin(&mut m);
        let mut before = crate::brush::Before::default();
        before.begin(m.pos.len(), false);
        let mut dirty = crate::brush::Dirty::default();
        for (c, target, collapse) in [(Vec3::Z, 0.02, false), (Vec3::new(0.5, 0.0, 0.86).normalize(), 0.02, false), (Vec3::Z, 0.09, true), (Vec3::X, 0.1, true)] {
            dirty.begin(m.pos.len());
            before.grow(m.pos.len());
            topo.dab(&mut m, c, 0.4, target, collapse, &mut before, &mut dirty);
            dirty.finish(&mut m);
        }
        m
    }

    #[test]
    fn a_fresh_model_is_left_alone() {
        let m = SculptMesh::icosphere(4, 1.0);
        assert!(tidy(&m.pos, &m.tris, &[], &[], &[]).is_none());
    }

    /// The area and the corners' places of the live triangles, as sorted numbers, to compare two orderings of one surface.
    fn surface(pos: &[Vec3], tris: &[[u32; 3]]) -> Vec<[u32; 9]> {
        let mut out: Vec<[u32; 9]> = tris
            .iter()
            .filter(|t| !is_blank(**t))
            .map(|t| {
                let mut p = t.map(|c| pos[c as usize]).map(|v| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()]);
                // Start at the smallest corner, keeping the winding.
                let lo = (0..3).min_by_key(|&k| p[k]).unwrap();
                p.rotate_left(lo);
                [p[0][0], p[0][1], p[0][2], p[1][0], p[1][1], p[1][2], p[2][0], p[2][1], p[2][2]]
            })
            .collect();
        out.sort_unstable();
        out
    }

    #[test]
    fn a_worked_model_comes_out_closed_up_tight_and_the_same_surface() {
        let m = worked();
        let live_tris = m.tris.iter().filter(|t| !is_blank(**t)).count();
        assert!(live_tris < m.tris.len(), "the worked model has empty slots");
        assert!(m.pos.len() > 10242, "and spill pages");
        // Mask, hidden bits and face sets, each a function of where the thing is, so a slide shows.
        let mask: Vec<f32> = m.pos.iter().map(|p| (p.x * 0.5 + 0.5).clamp(0.0, 1.0)).collect();
        let set_of = |t: &[u32; 3]| -> u16 { if m.pos[t[0] as usize].y > 0.3 { 2 } else { 0 } };
        let sets: Vec<u16> = m.tris.iter().map(|t| if is_blank(*t) { 0 } else { set_of(t) }).collect();
        let mut hidden = vec![0u64; m.tris.len().div_ceil(64)];
        for (i, t) in m.tris.iter().enumerate() {
            if !is_blank(*t) && m.pos[t[0] as usize].z < -0.5 {
                hidden[i >> 6] |= 1 << (i & 63);
            }
        }
        let t = tidy(&m.pos, &m.tris, &[&mask], &hidden, &sets).expect("it needs it");
        assert_eq!(t.tris.len(), live_tris);
        assert!(t.tris.iter().all(|c| !is_blank(*c)));
        assert_eq!(surface(&t.pos, &t.tris), surface(&m.pos, &m.tris), "the same triangles in the same places");
        // No point without a triangle.
        let mut used = vec![false; t.pos.len()];
        t.tris.iter().flatten().for_each(|&c| used[c as usize] = true);
        assert!(used.iter().all(|&u| u), "every point is used");
        // Every layer is still where it was: the mask follows the point, the set and the hidden bit follow the triangle.
        for (v, p) in t.pos.iter().enumerate() {
            assert_eq!(t.layers[0][v], (p.x * 0.5 + 0.5).clamp(0.0, 1.0), "mask of point {v}");
        }
        for (i, c) in t.tris.iter().enumerate() {
            let want_set = if t.pos[c[0] as usize].y > 0.3 { 2 } else { 0 };
            assert_eq!(t.sets[i], want_set, "set of triangle {i}");
            let hid = t.hidden[i >> 6] >> (i & 63) & 1 == 1;
            // A triangle's first corner can be a different one after the sort, so judge by the surface's own corner.
            let orig = m.tris.iter().position(|o| !is_blank(*o) && surface(&m.pos, &[*o]) == surface(&t.pos, &[*c])).unwrap();
            assert_eq!(hid, hidden[orig >> 6] >> (orig & 63) & 1 == 1, "hidden bit of triangle {i}");
            if i > 200 {
                break;
            }
        }
        // And it is a model as good as a new one: closed, its pages tight.
        let back = SculptMesh::from_paged(t.pos.clone(), t.tris.clone());
        let edges: usize = (0..back.pos.len() as u32).map(|v| back.neighbours(v).len()).sum::<usize>() / 2;
        assert_eq!(back.pos.len() as i64 - edges as i64 + back.tris.len() as i64, 2, "Euler's count");
        // As tight as a model sorted from nothing, and fewer pages than the worked one's (which has spill pages and holes).
        let mean = |m: &SculptMesh| m.pages.iter().map(|b| b.radius()).sum::<f32>() / m.pages.len() as f32;
        let fresh = SculptMesh::new(t.pos.clone(), t.tris.clone());
        assert!(mean(&back) <= mean(&fresh) * 1.05, "pages {} against {} sorted from nothing", mean(&back), mean(&fresh));
        assert!(back.pages.len() < m.pages.len() && back.tri_pages.len() < m.tri_pages.len(), "{} pages from {}", back.pages.len(), m.pages.len());
        assert_eq!(back.pos.len().div_ceil(PAGE), back.pages.len());
        assert_eq!(back.tris.len().div_ceil(TRI_PAGE), back.tri_pages.len());
        assert!(back.pos.len() <= m.pos.len() && back.tris.len() <= m.tris.len());
    }

    #[test]
    fn tidying_twice_changes_nothing_more() {
        let m = worked();
        let t = tidy(&m.pos, &m.tris, &[], &[], &[]).unwrap();
        assert!(tidy(&t.pos, &t.tris, &[], &[], &[]).is_none());
    }

    /// A worked model's file as it was and put in order: the time to tidy it, to open it, and what a dab and a pick cost on each
    /// (`BARRO_BENCH=<level> cargo test --release tidy_open_timing -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn tidy_open_timing() {
        use crate::brush::{Dab, Stroke, Tool};
        use crate::io::{Progress, Scene};
        use std::time::Instant;
        let level: u32 = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(7);
        let mut m = SculptMesh::icosphere(level, 1.0);
        let edge = (4.0 * std::f32::consts::PI / m.tris.len() as f32 * 2.309).sqrt();
        let mut topo = Topo::default();
        topo.unlimited = true;
        topo.begin(&mut m);
        let mut before = crate::brush::Before::default();
        before.begin(m.pos.len(), false);
        let mut dirty = crate::brush::Dirty::default();
        // A worked model: detail added in several places, some of it taken away again, many strokes' worth.
        for i in 0..60 {
            // Each place gets detail, then a coarser brush over part of it: many triangles added and many taken away.
            let a = (i / 2) as f32 * 0.9;
            let c = Vec3::new(a.sin(), (a * 0.37).cos(), a.cos()).normalize();
            let (target, collapse) = if i % 2 == 1 { (edge * 3.0, true) } else { (edge * 0.5, false) };
            dirty.begin(m.pos.len());
            before.grow(m.pos.len());
            topo.dab(&mut m, c, 0.2, target, collapse, &mut before, &mut dirty);
            dirty.finish(&mut m);
        }
        let live = m.tris.iter().filter(|t| !is_blank(**t)).count();
        println!("level {level}: worked to {live} triangles in {} slots, {} point slots in {} pages", m.tris.len(), m.pos.len(), m.pages.len());
        let scene = Scene { name: "w".into(), pos: m.pos.clone(), tris: m.tris.clone(), layers: vec![Layer { name: "mask".into(), values: vec![0.25; m.pos.len()] }], ..Scene::default() };
        let dir = crate::io::tests::temp_dir("tidy-timing");
        let raw = dir.join("raw.barro");
        crate::io::save(&raw, &scene, false, &Progress::default()).unwrap();
        let mut tidied = scene.clone();
        let t = Instant::now();
        assert!(tidy_scene(&mut tidied));
        println!("  putting it in order (on the worker): {:.0} ms", t.elapsed().as_secs_f32() * 1000.0);
        let sorted = dir.join("sorted.barro");
        crate::io::save(&sorted, &tidied, false, &Progress::default()).unwrap();
        for (name, path) in [("as worked", &raw), ("put in order", &sorted)] {
            let t = Instant::now();
            let mut opened = crate::io::open(path, &Progress::default()).unwrap().scene;
            let read = t.elapsed().as_secs_f32() * 1000.0;
            if name == "put in order" {
                assert!(!tidy_scene(&mut opened), "nothing left to do on opening");
            }
            let t2 = Instant::now();
            let tris = std::sync::Arc::try_unwrap(opened.tris).unwrap_or_else(|a| (*a).clone());
            let mut mesh = SculptMesh::from_paged(opened.pos, tris);
            let build = t2.elapsed().as_secs_f32() * 1000.0;
            let mut ms = Vec::new();
            let mut stroke = Stroke::begin(Tool::Draw, &mesh, crate::brush::Before::default());
            let mut d = crate::brush::Dirty::default();
            d.begin(mesh.pos.len());
            for i in 0..60 {
                let a = i as f32 * 0.9;
                let c = Vec3::new(a.sin(), (a * 0.37).cos(), a.cos()).normalize();
                let t = Instant::now();
                stroke.dab(&mut mesh, Dab { centre: c, radius: 0.2, strength: 0.3, invert: false }, &mut d);
                d.finish(&mut mesh);
                ms.push(t.elapsed().as_secs_f32() * 1000.0);
                d.begin(mesh.pos.len());
            }
            ms.sort_by(f32::total_cmp);
            let t = Instant::now();
            for i in 0..200 {
                let a = i as f32 * 0.31;
                let _ = mesh.raycast(Vec3::new(a.sin(), (a * 0.5).cos(), a.cos()).normalize() * 3.0, -Vec3::new(a.sin(), (a * 0.5).cos(), a.cos()).normalize());
            }
            let pick = t.elapsed().as_secs_f32() * 1000.0 / 200.0;
            println!("  {name}: read {read:.0} ms, build {build:.0} ms, {} pages and {} picking pages; a dab {:.2} ms median, a pick {pick:.3} ms; file {} MB", mesh.pages.len(), mesh.tri_pages.len(), ms[ms.len() / 2], std::fs::metadata(path).unwrap().len() / 1_000_000);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
