//! The file Barro sends back to Blender (`bridge.rs`): a `.glb` of the sculpt with what Blender can't get from a plain model.
//!
//! The mesh is the usual one (points, normals, triangles). On top of it:
//! - `_BARRO_VID`, a number for each point, when the points are still the ones Blender sent in the order it sent them (no remesh, decimate, cut or
//!   dynamic topology since). Blender's add-on moves its own point `k` to where this file's point holds `k`, so a reply can become a shape key.
//! - `_BARRO_MASK`, the mask for each point, when anything is masked.
//! - The face sets, a number for each triangle, in an accessor of their own that no mesh draws; where it is, is in the file's `extras.barro.faceSets`.
//!
//! `extras.barro` also says whether the points kept their order (`orderKept`) and how many points and triangles there are, so the add-on never has to guess.

use std::io::Write;

use anyhow::{Result, bail};
use glam::Vec3;

use std::sync::Arc;

use super::{Layer, Progress, Scene};

/// The attribute names, as they are in the file (the add-on reads the same ones).
pub const NUMBER: &str = "_BARRO_VID";
pub const MASK: &str = "_BARRO_MASK";

/// What goes in a reply: the scene as it stands, and Blender's point numbers when the model is still the one Blender sent (the same points, the same triangles).
/// `numbers` is Blender's number for each of the model's points as it was opened and `sent` its triangles then. More than one object, or any change to the
/// triangles (a remesh, a decimate, a cut, dynamic topology, a level step), and the numbers no longer mean anything: the reply is then the whole shape for
/// Blender to replace its mesh with.
pub fn prepare(scene: Scene, numbers: Option<&[u32]>, sent: &[[u32; 3]]) -> (Scene, Option<Vec<u32>>) {
    if scene.more.is_empty() {
        // Each object goes out where it stands, as in a file for any other program.
        let scene = if scene.any_placed() { scene.placed() } else { scene };
        if let Some(n) = numbers.filter(|n| n.len() == scene.pos.len() && (scene.tris.len() == sent.len() && **scene.tris == *sent)) {
            return (scene, Some(n.to_vec()));
        }
        return (compacted(scene), None);
    }
    // Several objects are one mesh in the reply, with no sets or mask (those are by the first object's points).
    let joined = scene.placed().joined().into_owned();
    (compacted(joined), None)
}

/// The mesh without the empty slots dynamic topology leaves, so Blender gets only the surface.
fn compacted(scene: Scene) -> Scene {
    match crate::topo::compact(&scene.pos, &scene.tris, &scene.hidden, &scene.sets) {
        None => scene,
        Some(c) => Scene {
            pos: c.pos,
            tris: c.tris,
            layers: scene.layers.iter().map(|l| Layer { name: l.name.clone(), values: crate::topo::compact_layer(&l.values, &c.from) }).collect(),
            hidden: Arc::new(c.hidden),
            sets: Arc::new(c.sets),
            ..scene
        },
    }
}

/// Writes `scene` as a reply. `numbers` is Blender's number for each point when the order held, and `None` when it didn't (so the add-on replaces the mesh).
pub fn write(w: &mut impl Write, scene: &Scene, numbers: Option<&[u32]>, progress: &Progress) -> Result<()> {
    let (n, m) = (scene.pos.len(), scene.tris.len());
    if let Some(v) = numbers {
        if v.len() != n {
            bail!("the reply has {} point numbers for {n} points", v.len());
        }
    }
    let nrm: Vec<Vec3> = super::vertex_normals(&scene.pos, &scene.tris);
    let bounds = crate::mesh::Bounds::of(scene.pos.iter().copied());
    let mask = scene.layers.iter().find(|l| l.name == crate::mask::LAYER).filter(|l| l.values.len() == n && l.values.iter().any(|&v| v > 0.0));
    let sets = (scene.sets.len() == m && scene.sets.iter().any(|&s| s != 0)).then(|| &scene.sets);

    // Each piece of the data, in the order it is laid down: a view and an accessor for each, and a note of which attribute it is.
    let mut views = Vec::new();
    let mut accessors = Vec::new();
    let mut attributes = serde_json::Map::new();
    let mut bin_len = 0usize;
    let mut add = |bytes: usize, accessor: serde_json::Value, target: Option<u32>| -> usize {
        let mut view = serde_json::json!({ "buffer": 0, "byteOffset": bin_len, "byteLength": bytes });
        if let Some(t) = target {
            view["target"] = t.into();
        }
        let mut acc = accessor;
        acc["bufferView"] = views.len().into();
        views.push(view);
        accessors.push(acc);
        bin_len += bytes.div_ceil(4) * 4;
        accessors.len() - 1
    };
    let pos = add(n * 12, serde_json::json!({ "componentType": 5126, "count": n, "type": "VEC3", "min": bounds.min.to_array(), "max": bounds.max.to_array() }), Some(34962));
    attributes.insert("POSITION".into(), pos.into());
    let normal = add(n * 12, serde_json::json!({ "componentType": 5126, "count": n, "type": "VEC3" }), Some(34962));
    attributes.insert("NORMAL".into(), normal.into());
    let indices = add(m * 12, serde_json::json!({ "componentType": 5125, "count": m * 3, "type": "SCALAR" }), Some(34963));
    if numbers.is_some() {
        let a = add(n * 4, serde_json::json!({ "componentType": 5126, "count": n, "type": "SCALAR" }), Some(34962));
        attributes.insert(NUMBER.into(), a.into());
    }
    if mask.is_some() {
        let a = add(n * 4, serde_json::json!({ "componentType": 5126, "count": n, "type": "SCALAR" }), Some(34962));
        attributes.insert(MASK.into(), a.into());
    }
    let face_sets = sets.map(|_| add(m * 2, serde_json::json!({ "componentType": 5123, "count": m, "type": "SCALAR" }), None));

    let json = serde_json::json!({
        "asset": { "version": "2.0", "generator": "Barro" },
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "mesh": 0, "name": scene.name }],
        "meshes": [{ "name": scene.name, "primitives": [{ "attributes": attributes, "indices": indices, "mode": 4 }] }],
        "buffers": [{ "byteLength": bin_len }],
        "bufferViews": views,
        "accessors": accessors,
        "extras": { "barro": { "version": 1, "orderKept": numbers.is_some(), "points": n, "triangles": m, "mask": mask.is_some(), "faceSets": face_sets } },
    });
    let mut json = serde_json::to_vec(&json)?;
    while json.len() % 4 != 0 {
        json.push(b' ');
    }
    let total = 12 + 8 + json.len() + 8 + bin_len;
    if total > u32::MAX as usize {
        bail!("this mesh is too big for one glTF file (4 GB)");
    }
    w.write_all(b"glTF")?;
    w.write_all(&2u32.to_le_bytes())?;
    w.write_all(&(total as u32).to_le_bytes())?;
    w.write_all(&(json.len() as u32).to_le_bytes())?;
    w.write_all(b"JSON")?;
    w.write_all(&json)?;
    w.write_all(&(bin_len as u32).to_le_bytes())?;
    w.write_all(b"BIN\0")?;
    progress.set(0.2);
    w.write_all(bytemuck::cast_slice(&scene.pos))?;
    w.write_all(bytemuck::cast_slice(&nrm))?;
    w.write_all(bytemuck::cast_slice(&scene.tris))?;
    progress.set(0.6);
    if let Some(v) = numbers {
        let floats: Vec<f32> = v.iter().map(|&k| k as f32).collect();
        w.write_all(bytemuck::cast_slice(&floats))?;
    }
    if let Some(l) = mask {
        w.write_all(bytemuck::cast_slice(&l.values))?;
    }
    if let Some(s) = sets {
        w.write_all(bytemuck::cast_slice(s))?;
        // The view is padded to a whole number of words.
        if (m * 2) % 4 != 0 {
            w.write_all(&[0, 0])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::tests::sample;

    /// The extras block and the face-set numbers, read back with the glTF crate the way any reader would find them.
    fn read_back(bytes: &[u8]) -> (serde_json::Value, Vec<u16>, Vec<f32>, Vec<f32>) {
        let g = gltf::Gltf::from_slice(bytes).unwrap();
        let blob = g.blob.clone().unwrap();
        let extras: serde_json::Value = serde_json::from_str(g.document.as_json().extras.as_ref().unwrap().get()).unwrap();
        let get = |b: gltf::Buffer| (b.index() == 0).then_some(blob.as_slice());
        let sets = extras["barro"]["faceSets"].as_u64().map(|i| gltf::accessor::util::Iter::<u16>::new(g.accessors().nth(i as usize).unwrap(), get).unwrap().collect()).unwrap_or_default();
        let prim = g.meshes().next().unwrap().primitives().next().unwrap();
        let attr = |name: &str| prim.get(&gltf::Semantic::Extras(name.trim_start_matches('_').into())).and_then(|a| gltf::accessor::util::Iter::<f32>::new(a, get)).map(|i| i.collect()).unwrap_or_default();
        (extras, sets, attr(NUMBER), attr(MASK))
    }

    #[test]
    fn a_reply_carries_the_numbers_the_mask_and_the_face_sets() {
        let mut scene = sample();
        let (n, m) = (scene.pos.len(), scene.tris.len());
        scene.sets = Arc::new((0..m as u16).map(|k| k % 3).collect());
        scene.layers = vec![Layer { name: "mask".into(), values: (0..n).map(|k| k as f32 / n as f32).collect() }];
        let numbers: Vec<u32> = (0..n as u32).rev().collect();
        let mut bytes = Vec::new();
        write(&mut bytes, &scene, Some(&numbers), &Progress::default()).unwrap();
        assert_eq!(bytes.len() % 4, 0);
        // The mesh itself still reads as an ordinary glTF (the numbers put the points in Blender's order, here the reverse).
        let (pos, tris) = crate::io::glb::parse(&bytes, None).unwrap();
        assert_eq!(tris.len(), m);
        assert_eq!(pos.len(), n);
        assert_eq!(pos[n - 1], scene.pos[0]);
        let (extras, sets, ids, mask) = read_back(&bytes);
        assert_eq!(extras["barro"]["orderKept"], true);
        assert_eq!(extras["barro"]["points"], n);
        assert_eq!(sets, *scene.sets);
        assert_eq!(ids, numbers.iter().map(|&k| k as f32).collect::<Vec<_>>());
        assert_eq!(mask, scene.layers[0].values);
    }

    #[test]
    fn a_reply_with_nothing_extra_says_the_order_did_not_hold() {
        let scene = Scene { layers: Vec::new(), ..sample() };
        let mut bytes = Vec::new();
        write(&mut bytes, &scene, None, &Progress::default()).unwrap();
        let (extras, sets, ids, mask) = read_back(&bytes);
        assert_eq!(extras["barro"]["orderKept"], false);
        assert!(extras["barro"]["faceSets"].is_null());
        assert!(sets.is_empty() && ids.is_empty() && mask.is_empty());
        assert!(write(&mut Vec::new(), &scene, Some(&[0, 1]), &Progress::default()).is_err(), "a list of numbers the wrong length is refused");
    }
}

#[cfg(test)]
mod prepare_tests {
    use super::*;
    use crate::io::tests::sample;

    #[test]
    fn the_numbers_go_back_only_while_the_triangles_are_the_ones_that_came() {
        let scene = sample();
        let sent = (*scene.tris).clone();
        let numbers: Vec<u32> = (0..scene.pos.len() as u32).collect();
        let (same, got) = prepare(scene.clone(), Some(&numbers), &sent);
        assert_eq!(got.as_deref(), Some(numbers.as_slice()));
        assert_eq!(same.pos, scene.pos);
        // A stroke moves points and nothing else, so the order held.
        let mut moved = scene.clone();
        moved.pos[0] += Vec3::X;
        assert!(prepare(moved, Some(&numbers), &sent).1.is_some());
        // A different list of triangles (a remesh, a cut) or a different number of points loses it.
        let mut cut = scene.clone();
        cut.tris = Arc::new(sent[1..].to_vec());
        assert!(prepare(cut, Some(&numbers), &sent).1.is_none());
        assert!(prepare(scene.clone(), Some(&numbers[1..]), &sent).1.is_none());
        // A model that came with no numbers never has any to give back.
        assert!(prepare(scene, None, &sent).1.is_none());
    }

    /// What Blender's add-on does on the way in: points numbered by it, listed in any order, come into Barro in its numbering, none joined by place.
    #[test]
    fn a_model_with_blenders_numbers_opens_in_that_order_and_joins_nothing_by_place() {
        let scene = sample();
        let n = scene.pos.len();
        // The same points in the reverse order, each with the number it has in the original.
        let mut shuffled = scene.clone();
        shuffled.pos.reverse();
        shuffled.tris = Arc::new(scene.tris.iter().map(|t| t.map(|v| n as u32 - 1 - v)).collect());
        let numbers: Vec<u32> = (0..n as u32).rev().collect();
        let dir = crate::io::tests::temp_dir("numbered");
        let file = dir.join("model.glb");
        let mut bytes = Vec::new();
        write(&mut bytes, &shuffled, Some(&numbers), &Progress::default()).unwrap();
        std::fs::write(&file, bytes).unwrap();
        let opened = crate::io::open(&file, &Progress::default()).unwrap();
        // The scene is Blender's own order again: point k is the original's point k, and the triangles name the same points.
        assert_eq!(opened.scene.pos, scene.pos);
        assert_eq!(opened.numbers.as_deref(), Some((0..n as u32).collect::<Vec<_>>().as_slice()));
        assert_eq!(*opened.scene.tris, *scene.tris);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn two_objects_come_back_as_one_mesh_with_no_numbers() {
        let one = sample();
        let sent = (*one.tris).clone();
        let numbers: Vec<u32> = (0..one.pos.len() as u32).collect();
        let n = one.pos.len();
        let two = Scene { more: vec![one.clone()], ..one };
        let (joined, got) = prepare(two, Some(&numbers), &sent);
        assert!(got.is_none());
        assert_eq!(joined.pos.len(), n * 2);
        assert!(joined.more.is_empty());
    }
}
