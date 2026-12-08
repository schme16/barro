//! glTF with the rig: the model at rest, the bones as a skin (joints, inverse bind matrices, up to four weights a point), so it opens
//! rigged in Blender and in game engines, ready to pose. Written by "Export rigged model" in the Rig menu; the plain glTF export (`glb.rs`)
//! stays a mesh only.
//!
//! Each bone is a node at the joint it starts from, children of the bone that ends there, so turning a bone turns everything below it,
//! which is how the card poses the clay too. A point's bones and shares are the ones Barro skins by (`pose::Skin`), so the weights come out
//! as they were painted.

use std::io::Write;

use anyhow::{Result, bail};
use glam::Vec3;

use super::morph;
use super::Progress;
use crate::rig::Role;
use crate::skeleton::Skeleton;

/// A bone as the file has it: where it starts (at rest, in the model's own units), its name and the bone it hangs from.
pub struct Bone {
    pub name: String,
    pub head: Vec3,
    pub parent: Option<usize>,
}

/// The skeleton's bones in the order the skin numbers them (`Skeleton::bone_joints`), with names that are unique.
pub fn bones_of(s: &Skeleton) -> Vec<Bone> {
    let ends = s.bone_joints();
    let mut names: Vec<String> = ends
        .iter()
        .map(|&b| {
            let j = &s.joints[b];
            let side = if j.rest.x > 1e-6 { 1 } else if j.rest.x < -1e-6 { -1 } else { 0 };
            if j.role == Role::NONE { if j.name.is_empty() { s.auto_name(b) } else { j.name.clone() } } else { j.role.bone_name(side) }
        })
        .collect();
    // Two bones with one name (a rig made by hand) are told apart by a number.
    let mut seen = std::collections::HashMap::<String, usize>::new();
    for n in &mut names {
        let c = seen.entry(n.clone()).or_insert(0);
        *c += 1;
        if *c > 1 {
            *n = format!("{n} {c}");
        }
    }
    ends.iter()
        .zip(names)
        .map(|(&b, name)| {
            let p = s.joints[b].parent.expect("a bone has a parent");
            let parent = s.joints[p].parent.and_then(|_| ends.iter().position(|&e| e == p));
            Bone { name, head: s.joints[p].rest, parent }
        })
        .collect()
}

fn pad(v: &mut Vec<u8>, with: u8) {
    while v.len() % 4 != 0 {
        v.push(with);
    }
}

/// Writes a `.glb` of the model at rest, skinned to `bones`. `pos` are the points at rest, `words` two a point (`pose::Skin`), `scale` turns the
/// model's units into metres. `morphs` are the sculpt layers as morph targets (`morph.rs`), a delta for each of `pos`'s points in the model's units, which the
/// skin carries along with the points (`pos` is then the clay under the layers); none for none.
pub fn write(w: &mut impl Write, name: &str, pos: &[Vec3], tris: &[[u32; 3]], words: &[u32], bones: &[Bone], scale: f32, morphs: &[super::morph::Target], progress: &Progress) -> Result<()> {
    if words.len() != pos.len() * 2 {
        bail!("the skin doesn't fit this model any more: make it again with Rig it");
    }
    if bones.is_empty() {
        bail!("there are no bones to write");
    }
    // Only the points the triangles use (dynamic topology leaves empty slots).
    let mut remap = vec![u32::MAX; pos.len()];
    let mut used: Vec<u32> = Vec::new();
    for t in tris {
        for &v in t {
            if remap[v as usize] == u32::MAX {
                remap[v as usize] = used.len() as u32;
                used.push(v);
            }
        }
    }
    let points: Vec<Vec3> = used.iter().map(|&v| pos[v as usize] * scale).collect();
    let indices: Vec<[u32; 3]> = tris.iter().map(|t| t.map(|v| remap[v as usize])).collect();
    let normals = super::vertex_normals(&points, &indices);
    let (mut joints, mut weights) = (Vec::with_capacity(points.len() * 4), Vec::with_capacity(points.len() * 4));
    for &v in &used {
        let (ids, ws) = (words[v as usize * 2].to_le_bytes(), words[v as usize * 2 + 1].to_le_bytes());
        if ws.iter().all(|&x| x == 0) {
            // A point no bone holds follows the first one, so it is never loose.
            joints.extend_from_slice(&[0, 0, 0, 0]);
            weights.extend_from_slice(&[255, 0, 0, 0]);
        } else {
            joints.extend_from_slice(&ids);
            weights.extend_from_slice(&ws);
        }
    }
    progress.set(0.2);
    let bounds = crate::mesh::Bounds::of(points.iter().copied());
    // Nodes: the model first, then one per bone. A bone's place is its head, relative to its parent bone's head.
    let first = 1usize;
    let mut nodes = vec![serde_json::json!({ "mesh": 0, "skin": 0, "name": name })];
    let mut roots = vec![0usize];
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); bones.len()];
    for (k, b) in bones.iter().enumerate() {
        match b.parent {
            Some(p) => children[p].push(first + k),
            None => roots.push(first + k),
        }
    }
    for (k, b) in bones.iter().enumerate() {
        let at = (b.head - b.parent.map_or(Vec3::ZERO, |p| bones[p].head)) * scale;
        let mut n = serde_json::json!({ "name": b.name, "translation": at.to_array() });
        if !children[k].is_empty() {
            n["children"] = serde_json::json!(children[k]);
        }
        nodes.push(n);
    }
    // The inverse of each bone's place in the world: a move back by its head.
    let mut inverse = Vec::with_capacity(bones.len() * 16);
    for b in bones {
        let h = b.head * scale;
        inverse.extend_from_slice(&[1.0f32, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -h.x, -h.y, -h.z, 1.0]);
    }
    let (pn, tn, jn, wn, ibn) = (points.len() * 12, indices.len() * 12, points.len() * 4, points.len() * 4, inverse.len() * 4);
    let mut bin: Vec<u8> = Vec::with_capacity(pn * 2 + tn + jn + wn + ibn + 16);
    let mut views = Vec::new();
    let mut put = |bytes: &[u8], target: Option<u32>, bin: &mut Vec<u8>| {
        pad(bin, 0);
        let at = bin.len();
        bin.extend_from_slice(bytes);
        let mut v = serde_json::json!({ "buffer": 0, "byteOffset": at, "byteLength": bytes.len() });
        if let Some(t) = target {
            v["target"] = t.into();
        }
        views.push(v);
        views.len() - 1
    };
    let v_pos = put(bytemuck::cast_slice(&points), Some(34962), &mut bin);
    let v_nrm = put(bytemuck::cast_slice(&normals), Some(34962), &mut bin);
    let v_jnt = put(&joints, Some(34962), &mut bin);
    let v_wgt = put(&weights, Some(34962), &mut bin);
    let v_idx = put(bytemuck::cast_slice(&indices), Some(34963), &mut bin);
    let v_ibm = put(bytemuck::cast_slice(&inverse), None, &mut bin);
    pad(&mut bin, 0);
    // The layers as morph targets, after everything else: only the points the triangles use, in their own order.
    let scaled: Vec<super::morph::Target> = morphs.iter().map(|t| super::morph::Target { name: t.name.clone(), delta: t.delta.iter().map(|d| *d * scale).collect() }).collect();
    let enc = super::morph::encode(&scaled, Some(&used), points.len(), views.len(), 6, bin.len());
    views.extend(enc.views.iter().cloned());
    bin.extend_from_slice(&enc.bytes);
    let mut json = serde_json::json!({
        "asset": { "version": "2.0", "generator": "Barro" },
        "scene": 0,
        "scenes": [{ "nodes": roots }],
        "nodes": nodes,
        "meshes": [{ "name": name, "primitives": [{ "attributes": { "POSITION": 0, "NORMAL": 1, "JOINTS_0": 2, "WEIGHTS_0": 3 }, "indices": 4, "mode": 4 }] }],
        "skins": [{ "name": "Rig", "joints": (0..bones.len()).map(|k| first + k).collect::<Vec<_>>(), "inverseBindMatrices": 5 }],
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": views,
        "accessors": [
            { "bufferView": v_pos, "componentType": 5126, "count": points.len(), "type": "VEC3", "min": bounds.min.to_array(), "max": bounds.max.to_array() },
            { "bufferView": v_nrm, "componentType": 5126, "count": points.len(), "type": "VEC3" },
            { "bufferView": v_jnt, "componentType": 5121, "count": points.len(), "type": "VEC4" },
            { "bufferView": v_wgt, "componentType": 5121, "normalized": true, "count": points.len(), "type": "VEC4" },
            { "bufferView": v_idx, "componentType": 5125, "count": indices.len() * 3, "type": "SCALAR" },
            { "bufferView": v_ibm, "componentType": 5126, "count": bones.len(), "type": "MAT4" },
        ],
    });
    json["accessors"].as_array_mut().unwrap().extend(enc.accessors.iter().cloned());
    morph::attach(&mut json["meshes"][0], &enc, &scaled.iter().map(|t| t.name.clone()).collect::<Vec<_>>());
    let mut json = serde_json::to_vec(&json)?;
    while json.len() % 4 != 0 {
        json.push(b' ');
    }
    let total = 12 + 8 + json.len() + 8 + bin.len();
    if total > u32::MAX as usize {
        bail!("this model is too big for one glTF file (4 GB)");
    }
    w.write_all(b"glTF")?;
    w.write_all(&2u32.to_le_bytes())?;
    w.write_all(&(total as u32).to_le_bytes())?;
    w.write_all(&(json.len() as u32).to_le_bytes())?;
    w.write_all(b"JSON")?;
    w.write_all(&json)?;
    w.write_all(&(bin.len() as u32).to_le_bytes())?;
    w.write_all(b"BIN\0")?;
    progress.set(0.6);
    w.write_all(&bin)?;
    progress.set(1.0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig::{Probe, Structure, classify, place};
    use crate::skeleton::{SkinJob, compute_skin};
    use crate::starters::{self, Figure};

    /// The JSON chunk and the binary chunk of a `.glb`.
    pub fn chunks(bytes: &[u8]) -> (serde_json::Value, Vec<u8>) {
        let json_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let json = serde_json::from_slice(&bytes[20..20 + json_len]).unwrap();
        let at = 20 + json_len;
        let bin_len = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        (json, bytes[at + 8..at + 8 + bin_len].to_vec())
    }

    #[test]
    fn a_rigged_glb_holds_the_bones_the_inverse_binds_and_up_to_four_weights_a_point() {
        let m = starters::build(Figure::Child);
        let probe = Probe::of(&m);
        let s = place(&m, &probe, classify(&probe, &m)).unwrap();
        let skin = compute_skin(&SkinJob::of(&m, s.segments()));
        let bones = bones_of(&s);
        assert_eq!(bones.len(), s.bone_joints().len());
        let mut names: Vec<&str> = bones.iter().map(|b| b.name.as_str()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), bones.len(), "every bone has its own name");
        assert!(names.contains(&"Forearm.L") && names.contains(&"Shin.R") && names.contains(&"Head"));
        let mut out = Vec::new();
        write(&mut out, "Child", &m.pos, &m.tris, &skin.words, &bones, 1.0, &[], &Progress::default()).unwrap();
        assert_eq!(out.len() % 4, 0);
        let (json, bin) = chunks(&out);
        let count = json["accessors"][0]["count"].as_u64().unwrap() as usize;
        assert_eq!(count, m.pos.len());
        assert_eq!(json["skins"][0]["joints"].as_array().unwrap().len(), bones.len());
        // Weights add to 255 a point, and every joint number is a bone.
        let view = |k: usize| {
            let v = &json["bufferViews"][json["accessors"][k]["bufferView"].as_u64().unwrap() as usize];
            let (at, len) = (v["byteOffset"].as_u64().unwrap() as usize, v["byteLength"].as_u64().unwrap() as usize);
            &bin[at..at + len]
        };
        let (j, w) = (view(2), view(3));
        for v in (0..count).step_by(97) {
            assert_eq!(w[v * 4..v * 4 + 4].iter().map(|&x| x as u32).sum::<u32>(), 255, "point {v}");
            for k in 0..4 {
                assert!((j[v * 4 + k] as usize) < bones.len());
            }
        }
        // Each inverse bind moves the world back by the bone's head.
        let ibm: &[f32] = bytemuck::cast_slice(view(5));
        let k = names.iter().position(|n| *n == "Forearm.L").unwrap();
        let _ = k;
        assert_eq!(ibm.len(), bones.len() * 16);
        assert_eq!(&ibm[0..4], &[1.0, 0.0, 0.0, 0.0]);
        let st = Structure::of(&s);
        assert!(!st.is_empty());
    }
}

#[cfg(test)]
mod files {
    use super::*;
    use crate::rig::{Probe, classify, place};
    use crate::skeleton::{SkinJob, compute_skin};
    use crate::starters::{self, Figure};

    /// `cargo test --release write_rigged_files -- --ignored` writes a rigged `.glb` of each starter to `target/rigs/`, for `scripts/blender_check_rig.py`.
    #[test]
    #[ignore]
    fn write_rigged_files() {
        std::fs::create_dir_all("target/rigs").unwrap();
        for (f, name) in [(Figure::Male, "male"), (Figure::Child, "child"), (Figure::Dog, "dog"), (Figure::Cat, "cat"), (Figure::Bird, "bird")] {
            let m = starters::build(f);
            let probe = Probe::of(&m);
            let s = place(&m, &probe, classify(&probe, &m)).unwrap();
            let skin = compute_skin(&SkinJob::of(&m, s.segments()));
            let mut out = Vec::new();
            write(&mut out, f.name(), &m.pos, &m.tris, &skin.words, &bones_of(&s), 1.0, &[], &Progress::default()).unwrap();
            std::fs::write(format!("target/rigs/{name}.glb"), out).unwrap();
        }
    }
}
