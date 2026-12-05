//! The file Barro sends back to Blender (`bridge.rs`): a `.glb` of the sculpt with what Blender can't get from a plain model.
//!
//! The mesh is the usual one (points, normals, triangles). On top of it:
//! - `_BARRO_VID`, a number for each point, when the points are still the ones Blender sent in the order it sent them (no remesh, decimate, cut or
//!   dynamic topology since). Blender's add-on moves its own point `k` to where this file's point holds `k`, so a reply can become a shape key.
//! - `_BARRO_MASK`, the mask for each point, when anything is masked.
//! - The face sets, a number for each triangle, in an accessor of their own that no mesh draws; where it is, is in the file's `extras.barro.faceSets`.
//!
//! - The UVs by corner and a material for each triangle, when the model has them (a painting, or UVs from Blender that Barro carried over its new triangles): two
//!   more accessors no mesh draws, named in `extras.barro.cornerUv` (three pairs for each triangle, in glTF's own way up) and `extras.barro.triMaterial`, with
//!   `extras.barro.materials` saying what each material number is called in Blender.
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

/// The UVs and materials a reply carries.
pub struct Layout {
    /// Three pairs for each triangle, as glTF holds them.
    pub uv: Vec<[f32; 2]>,
    /// The material of each triangle, or empty when there is the one.
    pub mat: Vec<u8>,
    /// What each material number is called in Blender (empty when that isn't known).
    pub names: Vec<String>,
}

/// What Blender sent, kept for as long as the model is the one it sent: its points and triangles, the UVs and materials it had on them, and what its materials were called.
pub struct Sent {
    pub pos: Arc<Vec<Vec3>>,
    pub tris: Arc<Vec<[u32; 3]>>,
    pub painting: crate::skin::Painting,
    pub names: Vec<String>,
}

/// The UVs and materials for a reply whose scene is `scene` (as [`prepare`] left it). A model that carries a painting over these very triangles gives its own; one
/// whose triangles are not the ones Blender sent (`numbers` is none) has Blender's laid over them (`transfer.rs`); one whose points kept their order has nothing to add,
/// since Blender's mesh already has them.
pub fn layout_for(scene: &Scene, numbers: Option<&[u32]>, sent: Option<&Sent>) -> Option<Layout> {
    let m = scene.tris.len();
    let names = sent.map(|s| s.names.clone()).unwrap_or_default();
    if let Some(p) = scene.painting.as_ref().filter(|p| p.uv.len() == m * 3 && (p.mat.is_empty() || p.mat.len() == m)) {
        return Some(Layout { uv: (*p.uv).clone(), mat: (*p.mat).clone(), names });
    }
    let s = sent.filter(|_| numbers.is_none())?;
    let p = &s.painting;
    if p.uv.len() != s.tris.len() * 3 {
        return None;
    }
    let laid = crate::transfer::lay_over(&s.pos, &s.tris, &p.uv, &p.mat, &scene.pos, &scene.tris);
    Some(Layout { uv: laid.uv, mat: laid.mat, names })
}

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
pub fn write(w: &mut impl Write, scene: &Scene, numbers: Option<&[u32]>, layout: Option<&Layout>, progress: &Progress) -> Result<()> {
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
    let layout = layout.filter(|l| l.uv.len() == m * 3 && (l.mat.is_empty() || l.mat.len() == m));
    let corner_uv = layout.map(|l| add(l.uv.len() * 8, serde_json::json!({ "componentType": 5126, "count": l.uv.len(), "type": "VEC2" }), None));
    let tri_material = layout.filter(|l| !l.mat.is_empty()).map(|l| add(l.mat.len(), serde_json::json!({ "componentType": 5121, "count": l.mat.len(), "type": "SCALAR" }), None));

    let json = serde_json::json!({
        "asset": { "version": "2.0", "generator": "Barro" },
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "mesh": 0, "name": scene.name }],
        "meshes": [{ "name": scene.name, "primitives": [{ "attributes": attributes, "indices": indices, "mode": 4 }] }],
        "buffers": [{ "byteLength": bin_len }],
        "bufferViews": views,
        "accessors": accessors,
        "extras": { "barro": { "version": 1, "orderKept": numbers.is_some(), "points": n, "triangles": m, "mask": mask.is_some(), "faceSets": face_sets, "cornerUv": corner_uv, "triMaterial": tri_material, "materials": layout.map(|l| l.names.clone()) } },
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
    if let Some(l) = layout {
        w.write_all(bytemuck::cast_slice(&l.uv))?;
        if !l.mat.is_empty() {
            w.write_all(&l.mat)?;
            for _ in 0..l.mat.len().div_ceil(4) * 4 - l.mat.len() {
                w.write_all(&[0])?;
            }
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
        write(&mut bytes, &scene, Some(&numbers), None, &Progress::default()).unwrap();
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
        write(&mut bytes, &scene, None, None, &Progress::default()).unwrap();
        let (extras, sets, ids, mask) = read_back(&bytes);
        assert_eq!(extras["barro"]["orderKept"], false);
        assert!(extras["barro"]["faceSets"].is_null());
        assert!(sets.is_empty() && ids.is_empty() && mask.is_empty());
        assert!(write(&mut Vec::new(), &scene, Some(&[0, 1]), None, &Progress::default()).is_err(), "a list of numbers the wrong length is refused");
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
        write(&mut bytes, &shuffled, Some(&numbers), None, &Progress::default()).unwrap();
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
    /// What a reader finds of the UVs and materials in a reply: the corner UVs, the material of each triangle, and the names.
    fn read_layout(bytes: &[u8]) -> (Vec<[f32; 2]>, Vec<u8>, Vec<String>) {
        let g = gltf::Gltf::from_slice(bytes).unwrap();
        let blob = g.blob.clone().unwrap();
        let extras: serde_json::Value = serde_json::from_str(g.document.as_json().extras.as_ref().unwrap().get()).unwrap();
        let get = |b: gltf::Buffer| (b.index() == 0).then_some(blob.as_slice());
        let uv = extras["barro"]["cornerUv"].as_u64().map(|i| gltf::accessor::util::Iter::<[f32; 2]>::new(g.accessors().nth(i as usize).unwrap(), get).unwrap().collect()).unwrap_or_default();
        let mat = extras["barro"]["triMaterial"].as_u64().map(|i| gltf::accessor::util::Iter::<u8>::new(g.accessors().nth(i as usize).unwrap(), get).unwrap().collect()).unwrap_or_default();
        let names = extras["barro"]["materials"].as_array().map(|a| a.iter().map(|n| n.as_str().unwrap().to_string()).collect()).unwrap_or_default();
        (uv, mat, names)
    }

    #[test]
    fn a_reply_carries_its_uvs_by_corner_and_its_materials_by_triangle() {
        let scene = sample();
        let m = scene.tris.len();
        // An odd number of triangles would leave the material view needing padding: both cases are written.
        for count in [m, m - 1] {
            let scene = Scene { tris: Arc::new(scene.tris[..count].to_vec()), ..scene.clone() };
            let uv: Vec<[f32; 2]> = (0..count * 3).map(|k| [k as f32 / 1000.0, 1.0 - k as f32 / 2000.0]).collect();
            let mat: Vec<u8> = (0..count).map(|k| (k % 3) as u8).collect();
            let layout = Layout { uv: uv.clone(), mat: mat.clone(), names: vec!["Skin".into(), "Cloth".into(), "Metal".into()] };
            let mut bytes = Vec::new();
            write(&mut bytes, &scene, None, Some(&layout), &Progress::default()).unwrap();
            assert_eq!(bytes.len() % 4, 0);
            let (got_uv, got_mat, names) = read_layout(&bytes);
            assert_eq!((got_uv, got_mat), (uv, mat));
            assert_eq!(names, ["Skin", "Cloth", "Metal"]);
            // The mesh itself is still an ordinary one.
            assert_eq!(crate::io::glb::parse(&bytes, None).unwrap().1.len(), count);
        }
        // A layout for some other number of triangles is left out rather than written wrong, and so is none at all.
        let wrong = Layout { uv: vec![[0.0; 2]; 6], mat: Vec::new(), names: Vec::new() };
        for l in [Some(&wrong), None] {
            let mut bytes = Vec::new();
            write(&mut bytes, &scene, None, l, &Progress::default()).unwrap();
            assert!(read_layout(&bytes).0.is_empty());
        }
    }

    /// Blender's mesh has UVs; Barro thins its triangles; the reply says where each of the new triangles' corners sits on Blender's UVs.
    #[test]
    fn new_triangles_take_blenders_uvs_laid_over_them() {
        let scene = sample();
        let n = scene.tris.len();
        // A UV that is a plain function of the point, so the right answer is known anywhere: longitude and latitude as a globe.
        let globe = |p: Vec3| {
            let p = p.normalize();
            [p.z.atan2(p.x) / std::f32::consts::TAU + 0.5, p.y.acos() / std::f32::consts::PI]
        };
        // Triangles that straddle the seam are left with the wrapped longitude, as Blender would unwrap them.
        let uv: Vec<[f32; 2]> = scene.tris.iter().flat_map(|t| t.map(|v| globe(scene.pos[v as usize]))).collect();
        let mat: Vec<u8> = (0..n).map(|k| (scene.pos[scene.tris[k][0] as usize].y > 0.0) as u8).collect();
        let sent = Sent { pos: Arc::new(scene.pos.clone()), tris: scene.tris.clone(), painting: crate::skin::Painting { uv: Arc::new(uv), mat: Arc::new(mat), source: Arc::default() }, names: vec!["Lower".into(), "Upper".into()] };
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let say = |_: f32| {};
        let (pos, tris) = crate::decimate::decimate_copy(&scene.pos, &scene.tris, &crate::decimate::Options { target: crate::decimate::Target::Tris(n / 3), ..Default::default() }, &crate::remesh::Ctl { say: &say, cancel: &cancel })
            .unwrap_or_else(|_| panic!("the decimate stopped"));
        let thinned = Scene { pos, tris: Arc::new(tris), layers: Vec::new(), ..scene.clone() };
        // Order kept: nothing to add, Blender's own mesh has them. Not kept: they are laid over the new triangles.
        assert!(layout_for(&thinned, Some(&[0]), Some(&sent)).is_none());
        assert!(layout_for(&thinned, None, None).is_none());
        let l = layout_for(&thinned, None, Some(&sent)).unwrap();
        assert_eq!(l.uv.len(), thinned.tris.len() * 3);
        assert_eq!(l.mat.len(), thinned.tris.len());
        assert_eq!(l.names, ["Lower", "Upper"]);
        // Away from the seam each corner's UV is near the globe's value at that point of the thinned surface.
        let (mut checked, mut close) = (0, 0);
        for (t, tri) in thinned.tris.iter().enumerate() {
            let uvs = [l.uv[t * 3], l.uv[t * 3 + 1], l.uv[t * 3 + 2]];
            if uvs.iter().any(|c| c[0] < 0.2 || c[0] > 0.8 || c[1] < 0.15 || c[1] > 0.85) {
                continue;
            }
            for (c, &v) in tri.iter().enumerate() {
                let want = globe(thinned.pos[v as usize]);
                let off = (l.uv[t * 3 + c][0] - want[0]).abs().max((l.uv[t * 3 + c][1] - want[1]).abs());
                assert!(off < 0.2, "{:?} vs {want:?}", l.uv[t * 3 + c]);
                checked += 1;
                close += (off < 0.05) as usize;
            }
        }
        // The thinned points sit off the old surface a little (the sample's is rough), so most corners are close and none is far.
        assert!(checked > 100 && close * 10 > checked * 8, "{close} of {checked} corners close");
        // The material is the nearest old triangle's: the top and the bottom of the ball are told apart.
        let top = thinned.tris.iter().position(|t| thinned.pos[t[0] as usize].y > 1.2).unwrap();
        let bottom = thinned.tris.iter().position(|t| thinned.pos[t[0] as usize].y < -1.2).unwrap();
        assert_eq!((l.mat[top], l.mat[bottom]), (1, 0));
        // The add-on's tests read a reply written here (`tools/blender/tests/replies.py`), so that what Rust writes and Python reads are checked against each other.
        let mut bytes = Vec::new();
        write(&mut bytes, &thinned, None, Some(&l), &Progress::default()).unwrap();
        let sample = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join("blender-sample-reply.glb");
        if sample.parent().is_some_and(|d| d.is_dir()) {
            std::fs::write(sample, bytes).unwrap();
        }
        // A model that carries a painting over these very triangles gives its own UVs.
        let own = crate::skin::Painting { uv: Arc::new(vec![[0.25, 0.75]; thinned.tris.len() * 3]), mat: Arc::default(), source: Arc::default() };
        let painted = Scene { painting: Some(own), ..thinned };
        assert_eq!(layout_for(&painted, Some(&[0]), Some(&sent)).unwrap().uv[0], [0.25, 0.75]);
    }
}
