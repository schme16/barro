//! A glTF with a model's painting in it: the mesh, its UVs, its materials and the maps they use (`skin.rs`). Written for Umber (**Send to Umber**) and for
//! **Export** when the model is painted, so a model painted in Umber leaves Barro with its look.
//!
//! The pictures go in as they came (PNG or JPEG bytes, never decoded and packed again), each once. UVs are by corner and a glTF's are by point, so a point
//! that has more than one UV (a seam) is written once for each, and the triangles use the copies. The triangles are written in the order they are in, a
//! primitive for each material, so a reader that numbers triangles by primitive sees them in that order too.

use std::collections::HashMap;
use std::io::Write;

use anyhow::{Result, bail};
use glam::Vec3;

use super::Progress;
use crate::skin::Painting;

/// One object to write: its points and triangles, and the painting laid on them if it has one.
pub struct Part<'a> {
    pub name: &'a str,
    pub pos: &'a [Vec3],
    pub tris: &'a [[u32; 3]],
    pub paint: Option<&'a Painting>,
    /// The sculpt layers as morph targets (`morph.rs`), a delta for each of `pos`'s points; `pos` is the clay under them.
    pub morphs: &'a [super::morph::Target],
}

/// What a picture's bytes are, for the glTF's `mimeType`.
fn mime(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) { "image/jpeg" } else { "image/png" }
}

/// The binary part under construction: each piece 4-byte aligned, with the view that names it.
#[derive(Default)]
struct Bin {
    bytes: Vec<u8>,
    views: Vec<serde_json::Value>,
}

impl Bin {
    fn push(&mut self, data: &[u8], target: Option<u32>) -> usize {
        let mut view = serde_json::json!({ "buffer": 0, "byteOffset": self.bytes.len(), "byteLength": data.len() });
        if let Some(t) = target {
            view["target"] = t.into();
        }
        self.bytes.extend_from_slice(data);
        while self.bytes.len() % 4 != 0 {
            self.bytes.push(0);
        }
        self.views.push(view);
        self.views.len() - 1
    }
}

/// A piece of data and the accessor that reads it.
fn add(bin: &mut Bin, accessors: &mut Vec<serde_json::Value>, bytes: &[u8], target: u32, mut spec: serde_json::Value) -> usize {
    spec["bufferView"] = bin.push(bytes, Some(target)).into();
    accessors.push(spec);
    accessors.len() - 1
}

/// Writes the parts as one glTF binary. A part with a painting must have its UVs for exactly its triangles (and a painting with no materials is only UVs); a part
/// with none is written as plain clay.
pub fn write(w: &mut impl Write, parts: &[Part], progress: &Progress) -> Result<()> {
    let mut bin = Bin::default();
    let (mut accessors, mut meshes, mut nodes, mut materials, mut textures, mut images) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (k, part) in parts.iter().enumerate() {
        progress.set(0.7 * k as f32 / parts.len().max(1) as f32);
        if let Some(p) = part.paint {
            if p.uv.len() != part.tris.len() * 3 || !(p.mat.is_empty() || p.mat.len() == part.tris.len()) {
                bail!("the painting of {} doesn't have a UV for every corner of its triangles", part.name);
            }
        }
        let live: Vec<usize> = (0..part.tris.len()).filter(|&t| !crate::mesh::is_blank(part.tris[t])).collect();
        let normals = super::vertex_normals(part.pos, part.tris);
        let mut pos: Vec<Vec3> = Vec::new();
        let mut nrm: Vec<Vec3> = Vec::new();
        let mut uv: Vec<[f32; 2]> = Vec::new();
        let mut lists: Vec<Vec<u32>> = vec![Vec::new()];
        // Which of the part's points each written point is (a seam writes one twice), for the morph targets.
        let mut origin: Vec<u32> = Vec::new();
        if let Some(p) = part.paint {
            // A point and a UV make one written point; the first time they come up it is made.
            let mut made: HashMap<(u32, [u32; 2]), u32> = HashMap::with_capacity(part.pos.len() * 2);
            let slots = p.source.materials.len().max(1);
            lists = vec![Vec::new(); slots];
            for &t in &live {
                let slot = p.mat.get(t).map_or(0, |&m| (m as usize).min(slots - 1));
                for c in 0..3 {
                    let v = part.tris[t][c];
                    let at = p.uv[t * 3 + c];
                    let id = *made.entry((v, [at[0].to_bits(), at[1].to_bits()])).or_insert_with(|| {
                        pos.push(part.pos[v as usize]);
                        nrm.push(normals[v as usize]);
                        uv.push(at);
                        origin.push(v);
                        pos.len() as u32 - 1
                    });
                    lists[slot].push(id);
                }
            }
        } else {
            // Plain clay: only the points the triangles use are written, in their own order.
            let mut made = vec![u32::MAX; part.pos.len()];
            for &t in &live {
                for v in part.tris[t] {
                    if made[v as usize] == u32::MAX {
                        made[v as usize] = pos.len() as u32;
                        pos.push(part.pos[v as usize]);
                        nrm.push(normals[v as usize]);
                        origin.push(v);
                    }
                    lists[0].push(made[v as usize]);
                }
            }
        }
        if pos.is_empty() {
            bail!("{} has no triangles to write", part.name);
        }
        let bounds = crate::mesh::Bounds::of(pos.iter().copied());
        let mut attributes = serde_json::Map::new();
        attributes.insert("POSITION".into(), add(&mut bin, &mut accessors, bytemuck::cast_slice(&pos), 34962, serde_json::json!({ "componentType": 5126, "count": pos.len(), "type": "VEC3", "min": bounds.min.to_array(), "max": bounds.max.to_array() })).into());
        attributes.insert("NORMAL".into(), add(&mut bin, &mut accessors, bytemuck::cast_slice(&nrm), 34962, serde_json::json!({ "componentType": 5126, "count": nrm.len(), "type": "VEC3" })).into());
        if part.paint.is_some() {
            attributes.insert("TEXCOORD_0".into(), add(&mut bin, &mut accessors, bytemuck::cast_slice(&uv), 34962, serde_json::json!({ "componentType": 5126, "count": uv.len(), "type": "VEC2" })).into());
        }
        // The layers as morph targets, the same accessors on every primitive.
        let targets = if part.morphs.is_empty() {
            None
        } else {
            let enc = super::morph::encode(part.morphs, Some(&origin), pos.len(), bin.views.len(), accessors.len(), bin.bytes.len());
            bin.views.extend(enc.views.iter().cloned());
            bin.bytes.extend_from_slice(&enc.bytes);
            accessors.extend(enc.accessors.iter().cloned());
            Some(enc)
        };
        // The materials and their pictures, for a painted part: each picture once, as a texture of its own.
        let first_material = materials.len();
        if let Some(p) = part.paint {
            let image_base = images.len();
            for bytes in &p.source.images {
                let view = bin.push(bytes, None);
                images.push(serde_json::json!({ "bufferView": view, "mimeType": mime(bytes) }));
                textures.push(serde_json::json!({ "source": images.len() - 1 }));
            }
            let tex = |i: u32| serde_json::json!({ "index": image_base + i as usize });
            for (i, m) in p.source.materials.iter().enumerate() {
                let mut pbr = serde_json::json!({ "baseColorFactor": m.colour, "metallicFactor": m.metal, "roughnessFactor": m.rough });
                if let Some(b) = m.base {
                    pbr["baseColorTexture"] = tex(b);
                }
                if let Some(r) = m.rough_metal {
                    pbr["metallicRoughnessTexture"] = tex(r);
                }
                let mut material = serde_json::json!({ "name": if p.source.materials.len() == 1 { part.name.to_string() } else { format!("{} {}", part.name, i + 1) }, "pbrMetallicRoughness": pbr });
                if let Some(o) = m.occlusion {
                    material["occlusionTexture"] = tex(o);
                }
                if let Some(n) = m.normal {
                    material["normalTexture"] = tex(n);
                }
                materials.push(material);
            }
        }
        let mut primitives = Vec::new();
        for (slot, list) in lists.iter().enumerate().filter(|(_, l)| !l.is_empty()) {
            let indices = add(&mut bin, &mut accessors, bytemuck::cast_slice(list), 34963, serde_json::json!({ "componentType": 5125, "count": list.len(), "type": "SCALAR" }));
            let mut prim = serde_json::json!({ "attributes": attributes, "indices": indices, "mode": 4 });
            // A painting with no materials is UVs alone (a model unwrapped to be painted), and has none to name.
            if part.paint.is_some_and(|p| !p.source.materials.is_empty()) {
                prim["material"] = (first_material + slot).into();
            }
            primitives.push(prim);
        }
        let mut mesh = serde_json::json!({ "name": part.name, "primitives": primitives });
        if let Some(enc) = &targets {
            super::morph::attach(&mut mesh, enc, &part.morphs.iter().map(|t| t.name.clone()).collect::<Vec<_>>());
        }
        meshes.push(mesh);
        nodes.push(serde_json::json!({ "mesh": meshes.len() - 1, "name": part.name }));
    }
    let mut doc = serde_json::json!({
        "asset": { "version": "2.0", "generator": "Barro" },
        "scene": 0,
        "scenes": [{ "nodes": (0..nodes.len()).collect::<Vec<_>>() }],
        "nodes": nodes,
        "meshes": meshes,
        "buffers": [{ "byteLength": bin.bytes.len() }],
        "bufferViews": bin.views,
        "accessors": accessors,
    });
    if !materials.is_empty() {
        doc["materials"] = materials.into();
    }
    if !images.is_empty() {
        doc["images"] = images.into();
        doc["textures"] = textures.into();
    }
    let mut json = serde_json::to_vec(&doc)?;
    while json.len() % 4 != 0 {
        json.push(b' ');
    }
    let total = 12 + 8 + json.len() + 8 + bin.bytes.len();
    if total > u32::MAX as usize {
        bail!("this model and its maps are too big for one glTF file (4 GB)");
    }
    w.write_all(b"glTF")?;
    w.write_all(&2u32.to_le_bytes())?;
    w.write_all(&(total as u32).to_le_bytes())?;
    w.write_all(&(json.len() as u32).to_le_bytes())?;
    w.write_all(b"JSON")?;
    w.write_all(&json)?;
    progress.set(0.8);
    w.write_all(&(bin.bytes.len() as u32).to_le_bytes())?;
    w.write_all(b"BIN\0")?;
    w.write_all(&bin.bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skin::{MaterialSpec, Source};
    use std::sync::Arc;

    /// A quad of two triangles with a seam down the middle (the two triangles' UVs don't meet), two materials, and a picture for each map.
    fn quad() -> (Vec<Vec3>, Vec<[u32; 3]>, Painting) {
        let pos = vec![Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 0.0, 0.0), Vec3::new(1.0, 1.0, 0.0), Vec3::new(0.0, 1.0, 0.0)];
        let tris = vec![[0, 1, 2], [0, 2, 3]];
        let uv = vec![[0.0, 0.0], [0.5, 0.0], [0.5, 0.5], [0.6, 0.0], [1.0, 0.5], [0.6, 0.5]];
        let png = |c: [u8; 4]| Arc::new(crate::skin::tests::flat_png(4, 4, c));
        let source = Source {
            materials: vec![
                MaterialSpec { base: Some(0), normal: Some(1), rough_metal: Some(2), occlusion: Some(2), colour: [0.5, 0.5, 0.5, 1.0], rough: 0.9, metal: 0.1, ..MaterialSpec::default() },
                MaterialSpec { base: Some(0), ..MaterialSpec::default() },
            ],
            images: vec![png([200, 10, 10, 255]), png([128, 128, 255, 255]), png([255, 200, 20, 255])],
        };
        (pos, tris, Painting { uv: Arc::new(uv), mat: Arc::new(vec![0, 1]), source: Arc::new(source) })
    }

    #[test]
    fn a_painted_model_reads_back_with_its_uvs_materials_and_pictures() {
        let (pos, tris, paint) = quad();
        let mut bytes = Vec::new();
        write(&mut bytes, &[Part { name: "Hero", pos: &pos, tris: &tris, paint: Some(&paint), morphs: &[] }], &Progress::default()).unwrap();
        assert_eq!(bytes.len() % 4, 0);
        let got = crate::io::glb::parse_painted(&bytes, None).unwrap();
        // A seam makes a point twice: the file's points are more than the model's, and welding by place joins them again.
        assert_eq!(got.tris.len(), 2);
        let p = got.painting.expect("the maps came with it");
        assert_eq!(p.source.materials.len(), 2);
        assert_eq!(p.source.images.len(), 3);
        assert_eq!(p.source.images[0], paint.source.images[0], "the pictures are the very bytes");
        // The pictures are numbered as they come up on reading, so each map is compared by the picture it points at.
        let pic = |s: &Source, i: Option<u32>| i.map(|i| s.images[i as usize].clone());
        for k in 0..2 {
            let (a, b) = (&p.source.materials[k], &paint.source.materials[k]);
            assert_eq!((a.colour, a.rough, a.metal), (b.colour, b.rough, b.metal));
            for (x, y) in [(a.base, b.base), (a.rough_metal, b.rough_metal), (a.occlusion, b.occlusion), (a.normal, b.normal)] {
                assert_eq!(pic(&p.source, x), pic(&paint.source, y));
            }
        }
        // Triangles come out in material order here (one of each), and each corner has the UV it had.
        assert_eq!(*p.mat, vec![0, 1]);
        assert_eq!(*p.uv, *paint.uv);
        let (welded, wtris, _, from) = crate::io::weld::clean_tracked(got.pos, got.tris).unwrap();
        assert_eq!((welded.len(), wtris.len(), from), (4, 2, vec![0, 1]));
        assert_eq!(welded, pos);
    }

    #[test]
    fn triangles_of_one_material_stay_together_and_a_painting_for_other_triangles_is_refused() {
        let (pos, mut tris, mut paint) = quad();
        // Three triangles, the middle one of the first material: the primitives group by material, so the file's order is 0, 2, 1.
        tris.push([0, 3, 2]);
        let mut uv = (*paint.uv).clone();
        uv.extend([[0.0, 0.0], [0.1, 0.0], [0.1, 0.1]]);
        paint.uv = Arc::new(uv);
        paint.mat = Arc::new(vec![0, 1, 0]);
        let mut bytes = Vec::new();
        write(&mut bytes, &[Part { name: "Hero", pos: &pos, tris: &tris, paint: Some(&paint), morphs: &[] }], &Progress::default()).unwrap();
        let got = crate::io::glb::parse_painted(&bytes, None).unwrap();
        assert_eq!(*got.painting.unwrap().mat, vec![0, 0, 1]);
        assert_eq!(got.tris.len(), 3);
        let wrong = Painting { uv: Arc::new(vec![[0.0; 2]; 3]), ..paint };
        assert!(write(&mut Vec::new(), &[Part { name: "Hero", pos: &pos, tris: &tris, paint: Some(&wrong), morphs: &[] }], &Progress::default()).is_err());
    }

    #[test]
    fn clay_and_painted_objects_go_in_one_file_and_a_clay_one_has_no_maps() {
        let (pos, tris, paint) = quad();
        let mut bytes = Vec::new();
        write(&mut bytes, &[Part { name: "A", pos: &pos, tris: &tris, paint: Some(&paint), morphs: &[] }, Part { name: "B", pos: &pos, tris: &tris, paint: None, morphs: &[] }], &Progress::default()).unwrap();
        let g = gltf::Gltf::from_slice(&bytes).unwrap();
        assert_eq!(g.meshes().count(), 2);
        assert_eq!(g.nodes().map(|n| n.name().unwrap_or("").to_string()).collect::<Vec<_>>(), ["A", "B"]);
        // Only the first has materials.
        let prims: Vec<_> = g.meshes().map(|m| m.primitives().filter(|p| p.material().index().is_some()).count()).collect();
        assert_eq!(prims, [2, 0]);
        let mut clay = Vec::new();
        write(&mut clay, &[Part { name: "B", pos: &pos, tris: &tris, paint: None, morphs: &[] }], &Progress::default()).unwrap();
        assert!(crate::io::glb::parse_painted(&clay, None).unwrap().painting.is_none());
    }

    #[test]
    fn blank_slots_are_left_out() {
        let (pos, mut tris, mut paint) = quad();
        tris.push([2, 2, 2]);
        let mut uv = (*paint.uv).clone();
        uv.extend([[0.0; 2]; 3]);
        paint.uv = Arc::new(uv);
        paint.mat = Arc::new(vec![0, 1, 0]);
        let mut bytes = Vec::new();
        write(&mut bytes, &[Part { name: "Hero", pos: &pos, tris: &tris, paint: Some(&paint), morphs: &[] }], &Progress::default()).unwrap();
        assert_eq!(crate::io::glb::parse_painted(&bytes, None).unwrap().tris.len(), 2);
    }
}
