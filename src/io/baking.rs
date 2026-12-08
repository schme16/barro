//! The glTF of the game export (`baking.rs`): one node and mesh for each part, with its points, normals, UVs (the low) and painted colour (`COLOR_0`).
//!
//! UVs are by corner here and a glTF's are by point, so a point that has more than one UV (a seam) is written once for each, with the same normal and colour,
//! and the triangles use the copies. A point with one UV is written once. This writer is its own so the pair's files change nothing about the writers that
//! were there before (`glb.rs`, `painted.rs`, `print.rs`).

use std::collections::HashMap;
use std::io::Write;

use anyhow::{Result, bail};
use glam::Vec3;

use super::Progress;

/// One part to write.
pub struct Node<'a> {
    /// Names the node and its mesh.
    pub name: &'a str,
    pub pos: &'a [Vec3],
    pub tris: &'a [[u32; 3]],
    /// Three UVs for each triangle (glTF's way up), or none for a mesh with no UVs (the high).
    pub uv: Option<&'a [[f32; 2]]>,
    /// The painted colour of each point (`colour.rs`), or empty when nothing is painted.
    pub colour: &'a [u32],
    /// For each triangle, the one that is the other half of its quad (`retopo::Quads`), or empty for none. A glTF has no quads, so a pair's two triangles are
    /// written next to each other (a pair where its lower triangle stands, then its other half), and a reader that wants the quads back finds them there.
    pub pair: &'a [u32],
}

/// An sRGB value (0 to 1) in linear light, which is what glTF's `COLOR_0` holds.
fn to_linear(x: f32) -> f32 {
    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}

/// The binary part under construction: each piece 4-byte aligned, with the view that names it.
#[derive(Default)]
struct Bin {
    bytes: Vec<u8>,
    views: Vec<serde_json::Value>,
    accessors: Vec<serde_json::Value>,
}

impl Bin {
    /// Adds a piece of data and the accessor that reads it, and says which accessor that is.
    fn add(&mut self, data: &[u8], target: u32, mut spec: serde_json::Value) -> usize {
        self.views.push(serde_json::json!({ "buffer": 0, "byteOffset": self.bytes.len(), "byteLength": data.len(), "target": target }));
        self.bytes.extend_from_slice(data);
        while self.bytes.len() % 4 != 0 {
            self.bytes.push(0);
        }
        spec["bufferView"] = (self.views.len() - 1).into();
        self.accessors.push(spec);
        self.accessors.len() - 1
    }
}

/// Writes the parts as one glTF binary: a node and a mesh each, in the order given.
pub fn write(w: &mut impl Write, nodes: &[Node], progress: &Progress) -> Result<()> {
    let mut bin = Bin::default();
    let (mut meshes, mut scene_nodes) = (Vec::new(), Vec::new());
    for (k, part) in nodes.iter().enumerate() {
        progress.set(0.8 * k as f32 / nodes.len().max(1) as f32);
        if let Some(uv) = part.uv {
            if uv.len() != part.tris.len() * 3 {
                bail!("{} doesn't have a UV for every corner of its triangles", part.name);
            }
        }
        let with_colour = part.colour.len() == part.pos.len();
        let normals = super::vertex_normals(part.pos, part.tris);
        let (mut pos, mut nrm, mut uvs, mut col): (Vec<Vec3>, Vec<Vec3>, Vec<[f32; 2]>, Vec<[u8; 4]>) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut indices: Vec<u32> = Vec::with_capacity(part.tris.len() * 3);
        // A point and a UV make one written point; the first time they come up it is made.
        let mut made: HashMap<(u32, [u32; 2]), u32> = HashMap::with_capacity(part.pos.len() * 2);
        // The triangles in the order they are written (a high has no pairing and is written as it stands, with nothing made to say so).
        let order: Option<Vec<u32>> = (!part.pair.is_empty()).then(|| crate::retopo::paired_order(part.pair, part.tris.len()));
        for (t, tri) in (0..part.tris.len()).map(|k| order.as_ref().map_or(k, |o| o[k] as usize)).map(|t| (t, &part.tris[t])).filter(|(_, t)| !crate::mesh::is_blank(**t)) {
            for c in 0..3 {
                let v = tri[c];
                let at = part.uv.map_or([0.0, 0.0], |uv| uv[t * 3 + c]);
                let id = *made.entry((v, [at[0].to_bits(), at[1].to_bits()])).or_insert_with(|| {
                    pos.push(part.pos[v as usize]);
                    nrm.push(normals[v as usize]);
                    if part.uv.is_some() {
                        uvs.push(at);
                    }
                    if with_colour {
                        // The paint over white, in linear light as glTF has it, with how much paint in the fourth byte.
                        let g = crate::colour::to_glb(part.colour[v as usize]);
                        let lin = |x: u8| (to_linear(x as f32 / 255.0) * 255.0).round() as u8;
                        col.push([lin(g[0]), lin(g[1]), lin(g[2]), g[3]]);
                    }
                    pos.len() as u32 - 1
                });
                indices.push(id);
            }
        }
        if pos.is_empty() {
            bail!("{} has no triangles to write", part.name);
        }
        let bounds = crate::mesh::Bounds::of(pos.iter().copied());
        let mut attributes = serde_json::Map::new();
        attributes.insert("POSITION".into(), bin.add(bytemuck::cast_slice(&pos), 34962, serde_json::json!({ "componentType": 5126, "count": pos.len(), "type": "VEC3", "min": bounds.min.to_array(), "max": bounds.max.to_array() })).into());
        attributes.insert("NORMAL".into(), bin.add(bytemuck::cast_slice(&nrm), 34962, serde_json::json!({ "componentType": 5126, "count": nrm.len(), "type": "VEC3" })).into());
        if part.uv.is_some() {
            attributes.insert("TEXCOORD_0".into(), bin.add(bytemuck::cast_slice(&uvs), 34962, serde_json::json!({ "componentType": 5126, "count": uvs.len(), "type": "VEC2" })).into());
        }
        if with_colour {
            attributes.insert("COLOR_0".into(), bin.add(bytemuck::cast_slice(&col), 34962, serde_json::json!({ "componentType": 5121, "normalized": true, "count": col.len(), "type": "VEC4" })).into());
        }
        let indices = bin.add(bytemuck::cast_slice(&indices), 34963, serde_json::json!({ "componentType": 5125, "count": indices.len(), "type": "SCALAR" }));
        meshes.push(serde_json::json!({ "name": part.name, "primitives": [{ "attributes": attributes, "indices": indices, "mode": 4 }] }));
        scene_nodes.push(serde_json::json!({ "mesh": meshes.len() - 1, "name": part.name }));
    }
    let doc = serde_json::json!({
        "asset": { "version": "2.0", "generator": "Barro" },
        "scene": 0,
        "scenes": [{ "nodes": (0..scene_nodes.len()).collect::<Vec<_>>() }],
        "nodes": scene_nodes,
        "meshes": meshes,
        "buffers": [{ "byteLength": bin.bytes.len() }],
        "bufferViews": bin.views,
        "accessors": bin.accessors,
    });
    let mut json = serde_json::to_vec(&doc)?;
    while json.len() % 4 != 0 {
        json.push(b' ');
    }
    let total = 12 + 8 + json.len() + 8 + bin.bytes.len();
    if total > u32::MAX as usize {
        bail!("this is too big for one glTF file (4 GB); thin the high or export fewer parts");
    }
    w.write_all(b"glTF")?;
    w.write_all(&2u32.to_le_bytes())?;
    w.write_all(&(total as u32).to_le_bytes())?;
    w.write_all(&(json.len() as u32).to_le_bytes())?;
    w.write_all(b"JSON")?;
    w.write_all(&json)?;
    progress.set(0.9);
    w.write_all(&(bin.bytes.len() as u32).to_le_bytes())?;
    w.write_all(b"BIN\0")?;
    w.write_all(&bin.bytes)?;
    Ok(())
}
