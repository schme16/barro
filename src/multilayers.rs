//! Sculpt layers through the subdivision levels.
//!
//! The levels are worked out on the **base** (`multires.rs` is handed the base's points, so the surface rules, the detail and the frames are the
//! clay under every layer). Each layer's offsets then go the way the mask goes: up a level, a kept point copies its offset and a new point takes
//! the mean of its edge's two ends, plus whatever finer offsets that level remembers (`Level::layers`); down a level, a kept point's offset
//! stays and the difference from what the level below would give back (the same prolonging) is kept for the way up, so a step down and back up
//! brings every layer back to within rounding. The points are then shown from the new base and layers (`sculptlayers::attach`).
//!
//! The details are kept by a layer's id, so a layer made, deleted or moved between steps never takes another's. A layer made on a level has
//! nothing finer on the others; it grows into them by the prolonging alone.
//!
//! Everything here is GPU-free, and runs on the levels worker.

use std::sync::Arc;

use rayon::prelude::*;

use crate::layers::Layers;
use crate::mesh::SculptMesh;
use crate::multires::{LayerDetail, Multires, NONE, Parent};
use crate::sculptlayers as sl;

/// What a layer's offsets (three numbers a point) are one level up, from the level below's alone: kept points copy, new points average their edge.
pub fn prolong3(values: &[f32], parents: &[Parent]) -> Vec<f32> {
    let mut out = vec![0.0f32; parents.len() * 3];
    out.par_chunks_mut(3).zip(parents.par_iter()).for_each(|(o, p)| {
        let a = &values[p.a as usize * 3..p.a as usize * 3 + 3];
        if p.is_kept() {
            o.copy_from_slice(a);
        } else {
            let b = &values[p.b as usize * 3..p.b as usize * 3 + 3];
            for k in 0..3 {
                o[k] = (a[k] + b[k]) * 0.5;
            }
        }
    });
    out
}

/// The layers' ids, bottom to top.
fn ids(layers: &Layers) -> Vec<u32> {
    layers.stack.as_ref().map(|s| s.list.iter().map(|l| l.id).collect()).unwrap_or_default()
}

fn offsets_of(layers: &Layers, k: usize) -> &[f32] {
    &layers.channel(k + 1).values
}

/// A new level on top (`mesh`, just made from the base by `multires::subdivide`): the layers are the lower level's, prolonged.
pub fn subdivided(layers: &Layers, mesh: &mut SculptMesh) {
    let Some(stack) = layers.stack.clone() else { return };
    let Some(multi) = mesh.multi.as_ref() else { return };
    let parents = multi.levels[multi.current].parent.clone();
    let offsets: Vec<Vec<f32>> = (0..stack.list.len()).map(|k| prolong3(offsets_of(layers, k), &parents)).collect();
    sl::attach(mesh, stack, offsets);
}

/// One level up (`mesh` made by `multires::raise` from the base, `old` the stack as it was before): the lower level's offsets prolonged, with
/// the finer ones the level above remembered put back on.
pub fn raised(layers: &Layers, old: &Multires, mesh: &mut SculptMesh) {
    let Some(stack) = layers.stack.clone() else { return };
    let up = &old.levels[old.current + 1];
    let ids = ids(layers);
    let offsets: Vec<Vec<f32>> = (0..stack.list.len())
        .map(|k| {
            let mut o = prolong3(offsets_of(layers, k), &up.parent);
            if let Some(d) = up.layers.iter().find(|d| d.id == ids[k]).filter(|d| d.values.len() == o.len()) {
                o.par_iter_mut().zip(d.values.par_iter()).for_each(|(a, b)| *a += b);
            }
            o
        })
        .collect();
    sl::attach(mesh, stack, offsets);
}

/// One level down (`mesh` made by `multires::lower` from the base, `old` the stack as it was before): a kept point's offset stays, and what
/// the level above held beyond the prolonged offsets is kept in that level for the way back up.
pub fn lowered(layers: &Layers, old: &Multires, mesh: &mut SculptMesh) {
    let Some(stack) = layers.stack.clone() else { return };
    let c = old.current;
    let parents = &old.levels[c].parent;
    let mut kept = vec![NONE; old.levels[c - 1].verts];
    for (v, p) in parents.iter().enumerate() {
        if p.is_kept() {
            kept[p.a as usize] = v as u32;
        }
    }
    let ids = ids(layers);
    let mut details = Vec::new();
    let mut offsets = Vec::new();
    for k in 0..stack.list.len() {
        let up = offsets_of(layers, k);
        let mut low = vec![0.0f32; kept.len() * 3];
        low.par_chunks_mut(3).zip(kept.par_iter()).for_each(|(o, &v)| o.copy_from_slice(&up[v as usize * 3..v as usize * 3 + 3]));
        let mut diff = prolong3(&low, parents);
        diff.par_iter_mut().zip(up.par_iter()).for_each(|(d, u)| *d = u - *d);
        // A layer with nothing finer than the level below holds nothing up there.
        if diff.par_iter().any(|&d| d != 0.0) {
            details.push(LayerDetail { id: ids[k], values: Arc::new(diff) });
        }
        offsets.push(low);
    }
    if let Some(m) = mesh.multi.as_ref() {
        let mut m = (**m).clone();
        m.levels[c].layers = details;
        mesh.multi = Some(Arc::new(m));
    }
    sl::attach(mesh, stack, offsets);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multires::{Rule, Source, lower, raise, subdivide_with};

    fn source<'a>(pos: &'a [glam::Vec3], m: &'a SculptMesh) -> Source<'a> {
        Source { pos, tris: &m.tris, adj: &m.adj, mask: &[], colour: &[], hidden: &[], sets: &[], multi: m.multi.as_ref() }
    }

    fn quiet() -> impl Fn(f32) + Sync {
        |_| {}
    }

    /// A mesh of the base's points with one layer that bumps part of it up.
    fn layered(level: u32) -> SculptMesh {
        let mut m = SculptMesh::icosphere(level, 1.0);
        sl::add_layer(&mut m).unwrap();
        let n = m.pos.len();
        let c = &mut m.layers.channel_mut(1).values;
        for v in 0..n {
            if v % 3 != 0 {
                c[v * 3 + 2] = 0.02 * ((v % 7) as f32 - 3.0);
            }
        }
        let effs = sl::stack(&m).unwrap().effs();
        let pos: Vec<glam::Vec3> = (0..n).map(|v| sl::shown(&m, &effs, v)).collect();
        m.set_positions(pos);
        m
    }

    fn base_of(m: &SculptMesh) -> Vec<glam::Vec3> {
        sl::base(m).to_vec()
    }

    #[test]
    fn a_layer_goes_up_a_level_and_down_and_up_again_to_what_it_was() {
        let m = layered(2);
        let base = base_of(&m);
        let mut up = subdivide_with(&source(&base, &m), Rule::Loop, &quiet()).unwrap();
        subdivided(&m.layers, &mut up);
        assert_eq!(up.layers.len(), 2);
        let stack = sl::stack(&up).unwrap();
        assert_eq!(stack.list.len(), 1);
        // A kept point copies its offset.
        let o = &up.layers.channel(1).values;
        assert!(o.iter().any(|&x| x != 0.0));
        // Finer offsets sculpted up here (a bump on the layer) ...
        let mut up = up;
        let n = up.pos.len();
        up.layers.channel_mut(1).values[(n / 2) * 3 + 2] += 0.05;
        let want = up.layers.channel(1).values.clone();
        let effs = sl::stack(&up).unwrap().effs();
        let want_pos: Vec<glam::Vec3> = (0..n).map(|v| sl::shown(&up, &effs, v)).collect();
        // ... come down as detail and go back up.
        let base_up = base_of(&up);
        let down = lower(&source(&base_up, &up), &quiet()).unwrap();
        let mut down = down;
        lowered(&up.layers, up.multi.as_ref().unwrap(), &mut down);
        assert_eq!(down.layers.len(), 2);
        assert_eq!(down.pos.len(), m.pos.len());
        let m2 = down.multi.clone().unwrap();
        assert!(m2.levels[1].layers.iter().any(|d| d.values.iter().any(|&x| x != 0.0)), "the finer offsets are kept for the way up");
        let base_down = base_of(&down);
        let mut back = raise(&source(&base_down, &down), &quiet()).unwrap();
        raised(&down.layers, down.multi.as_ref().unwrap(), &mut back);
        let got = &back.layers.channel(1).values;
        assert_eq!(got.len(), want.len());
        let worst = got.iter().zip(&want).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(worst < 1e-4, "the offsets come back to within rounding, worst {worst}");
        let worst_pos = back.pos.iter().zip(&want_pos).map(|(a, b)| (*a - *b).length()).fold(0.0f32, f32::max);
        assert!(worst_pos < 1e-3, "and so do the points, worst {worst_pos}");
        assert!(back.multi.as_ref().unwrap().levels[1].layers.is_empty());
        back.multi.as_ref().unwrap().check(back.pos.len(), back.tris.len()).unwrap();
    }

    #[test]
    fn a_layer_with_nothing_finer_leaves_no_detail() {
        let m = layered(2);
        let base = base_of(&m);
        let mut up = subdivide_with(&source(&base, &m), Rule::Loop, &quiet()).unwrap();
        subdivided(&m.layers, &mut up);
        let base_up = base_of(&up);
        let mut down = lower(&source(&base_up, &up), &quiet()).unwrap();
        lowered(&up.layers, up.multi.as_ref().unwrap(), &mut down);
        // The prolonged offsets of the level above are the level below's own, so the difference is nothing.
        assert!(down.multi.as_ref().unwrap().levels[1].layers.is_empty());
        let worst = down.layers.channel(1).values.iter().zip(&m.layers.channel(1).values).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(worst < 1e-6, "the lower level has its own offsets back");
    }

    /// On a lower level the layer goes out as it was carried down to that level's points (a kept point keeps its offset), so the targets in the file are those
    /// offsets through the lower base's frames, and not the upper level's deltas thinned.
    #[test]
    fn a_lower_levels_morph_targets_are_the_layer_carried_down() {
        use crate::io::{Progress, Scene, morph};
        let m = layered(2);
        let base = base_of(&m);
        let mut up = subdivide_with(&source(&base, &m), Rule::Loop, &quiet()).unwrap();
        subdivided(&m.layers, &mut up);
        // A finer bump on the layer up here, which comes down as detail and not as offsets.
        let n = up.pos.len();
        up.layers.channel_mut(1).values[(n / 2) * 3 + 2] += 0.05;
        let base_up = base_of(&up);
        let mut down = lower(&source(&base_up, &up), &quiet()).unwrap();
        lowered(&up.layers, up.multi.as_ref().unwrap(), &mut down);
        let scene = Scene { name: "lower".into(), pos: down.pos.clone(), tris: down.tris.clone(), layers: sl::export(&down), multires: down.multi.clone(), ..Default::default() };
        let path = std::env::temp_dir().join(format!("barro-multi-{}.glb", std::process::id()));
        crate::io::export(&path, &scene, &Progress::default()).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let g = gltf::Gltf::from_slice(&bytes).unwrap();
        let blob = g.blob.clone().unwrap();
        let prim = g.meshes().next().unwrap().primitives().next().unwrap();
        let points: Vec<glam::Vec3> = prim.reader(|_| Some(&blob[..])).read_positions().unwrap().map(glam::Vec3::from_array).collect();
        assert_eq!(points.len(), m.pos.len());
        assert_eq!(points, base_of(&down), "the clay of the level");
        let read: Vec<Vec<glam::Vec3>> = prim.reader(|_| Some(&blob[..])).read_morph_targets().map(|(p, _, _)| p.unwrap().map(glam::Vec3::from_array).collect()).collect();
        assert_eq!(read.len(), 1);
        // The offsets the lower level holds are the upper level's at the points it kept; through the lower base's frames they are the target.
        let parents = &up.multi.as_ref().unwrap().levels[up.multi.as_ref().unwrap().current].parent;
        let (o_up, o_down) = (&up.layers.channel(1).values, &down.layers.channel(1).values);
        let mut checked = 0;
        for (v, p) in parents.iter().enumerate() {
            if p.is_kept() {
                let a = p.a as usize;
                assert!((0..3).all(|c| (o_down[a * 3 + c] - o_up[v * 3 + c]).abs() < 1e-6), "the kept point {a} keeps its offset");
                let want = sl::to_world(&crate::multires::frame(&base_of(&down), &down.tris, &down.adj, a as u32), glam::Vec3::new(o_down[a * 3], o_down[a * 3 + 1], o_down[a * 3 + 2]));
                assert!((read[0][a] - want).length() < 1e-6, "point {a}");
                checked += 1;
            }
        }
        assert_eq!(checked, m.pos.len());
        assert!(read[0].iter().any(|d| d.length() > 1e-3), "and the layer is not nothing");
        // The same through the module the window uses.
        assert_eq!(morph::Source::of_mesh(&down).unwrap().morphs().targets[0].delta, read[0]);
    }
}
