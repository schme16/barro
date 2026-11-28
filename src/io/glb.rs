//! glTF 2.0. In: `.glb` and `.gltf` (with its `.bin` beside it or the data inside), every mesh
//! in the default scene with its node's place, scale and turn applied, joined into one. Only the
//! shape is read: materials, textures, skins and animation are left out. Out: a `.glb` with one
//! mesh, its points, normals and triangles.
//!
//! Draco and meshopt packed meshes aren't read (they say so); export from the other program
//! without that option.

use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, bail};
use base64::Engine;
use glam::{Mat4, Vec3};
use gltf::mesh::Mode;

use super::{Progress, Scene};

pub fn read(path: &Path, progress: &Progress) -> Result<(Vec<Vec3>, Vec<[u32; 3]>)> {
    let bytes = std::fs::read(path).with_context(|| format!("couldn't read {}", path.display()))?;
    progress.set(0.1);
    parse(&bytes, path.parent())
}

/// `folder` is where a `.gltf` looks for its `.bin` files.
pub fn parse(bytes: &[u8], folder: Option<&Path>) -> Result<(Vec<Vec3>, Vec<[u32; 3]>)> {
    let gltf = gltf::Gltf::from_slice(bytes).context("this isn't a glTF file Barro can read")?;
    for ext in gltf.extensions_used() {
        if ext == "KHR_draco_mesh_compression" || ext == "EXT_meshopt_compression" || ext == "KHR_meshopt_compression" {
            bail!("this glTF has its mesh packed with {ext}, which Barro doesn't read yet; export it again without mesh compression");
        }
    }
    let mut buffers: Vec<Vec<u8>> = Vec::new();
    for b in gltf.buffers() {
        let data = match b.source() {
            gltf::buffer::Source::Bin => gltf.blob.clone().context("the glTF says its data is in the file, but there isn't any")?,
            gltf::buffer::Source::Uri(uri) => load_uri(uri, folder)?,
        };
        if data.len() < b.length() {
            bail!("a data buffer in this glTF is shorter than it says");
        }
        buffers.push(data);
    }
    // Refuse views and accessors that reach past their buffers, before anything reads them.
    for v in gltf.views() {
        if v.offset() + v.length() > buffers[v.buffer().index()].len() {
            bail!("this glTF has a view that reaches past its data");
        }
    }
    let scene = gltf.default_scene().or_else(|| gltf.scenes().next()).context("this glTF has no scene in it")?;
    let mut pos: Vec<Vec3> = Vec::new();
    let mut tris: Vec<[u32; 3]> = Vec::new();
    let mut stack: Vec<(gltf::Node, Mat4)> = scene.nodes().map(|n| (n, Mat4::IDENTITY)).collect();
    while let Some((node, parent)) = stack.pop() {
        let world = parent * Mat4::from_cols_array_2d(&node.transform().matrix());
        stack.extend(node.children().map(|c| (c, world)));
        let Some(mesh) = node.mesh() else { continue };
        for prim in mesh.primitives() {
            let reader = prim.reader(|b| buffers.get(b.index()).map(|v| v.as_slice()));
            let Some(points) = reader.read_positions() else { continue };
            let base = pos.len() as u32;
            let before = pos.len();
            pos.extend(points.map(|p| world.transform_point3(Vec3::from_array(p))));
            let count = (pos.len() - before) as u32;
            let index: Vec<u32> = match reader.read_indices() {
                Some(i) => i.into_u32().collect(),
                None => (0..count).collect(),
            };
            if index.iter().any(|&i| i >= count) {
                bail!("this glTF has a triangle pointing at a point that isn't there");
            }
            let index = index.iter().map(|&i| i + base);
            let flip = world.determinant() < 0.0;
            let mut push = |a: u32, b: u32, c: u32| tris.push(if flip { [a, c, b] } else { [a, b, c] });
            let v: Vec<u32> = index.collect();
            match prim.mode() {
                Mode::Triangles => v.chunks_exact(3).for_each(|t| push(t[0], t[1], t[2])),
                Mode::TriangleStrip => {
                    for i in 2..v.len() {
                        if i % 2 == 0 { push(v[i - 2], v[i - 1], v[i]) } else { push(v[i - 1], v[i - 2], v[i]) }
                    }
                }
                Mode::TriangleFan => (2..v.len()).for_each(|i| push(v[0], v[i - 1], v[i])),
                _ => {}
            }
        }
    }
    if tris.is_empty() {
        bail!("there are no triangles in this glTF to sculpt");
    }
    Ok((pos, tris))
}

fn load_uri(uri: &str, folder: Option<&Path>) -> Result<Vec<u8>> {
    if let Some(rest) = uri.strip_prefix("data:") {
        let (_, data) = rest.split_once(";base64,").context("this glTF has data Barro can't read (only base64 is understood)")?;
        return base64::engine::general_purpose::STANDARD.decode(data).context("the data inside this glTF is damaged");
    }
    if uri.contains("://") {
        bail!("this glTF wants a file from the internet ({uri}), which Barro doesn't fetch");
    }
    let name = percent_decode(uri);
    let rel = Path::new(&name);
    // A file you were sent shouldn't be able to reach anywhere on your disk.
    if rel.is_absolute() || rel.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        bail!("this glTF points at a file outside its own folder ({uri}), so Barro won't open it");
    }
    let folder = folder.context("a .gltf needs to be opened from a file, to find its data beside it")?;
    std::fs::read(folder.join(rel)).with_context(|| format!("couldn't read {uri} beside the glTF"))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        if b[i] == b'%' && let Some(v) = hex {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn write(w: &mut impl Write, scene: &Scene, progress: &Progress) -> Result<()> {
    let nrm = super::vertex_normals(&scene.pos, &scene.tris);
    let bounds = crate::mesh::Bounds::of(scene.pos.iter().copied());
    let (pn, tn) = (scene.pos.len() * 12, scene.tris.len() * 12);
    let json = serde_json::json!({
        "asset": { "version": "2.0", "generator": "Barro" },
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "mesh": 0, "name": scene.name }],
        "meshes": [{ "name": scene.name, "primitives": [{ "attributes": { "POSITION": 0, "NORMAL": 1 }, "indices": 2, "mode": 4 }] }],
        "buffers": [{ "byteLength": pn * 2 + tn }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": pn, "target": 34962 },
            { "buffer": 0, "byteOffset": pn, "byteLength": pn, "target": 34962 },
            { "buffer": 0, "byteOffset": pn * 2, "byteLength": tn, "target": 34963 },
        ],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": scene.pos.len(), "type": "VEC3", "min": bounds.min.to_array(), "max": bounds.max.to_array() },
            { "bufferView": 1, "componentType": 5126, "count": scene.pos.len(), "type": "VEC3" },
            { "bufferView": 2, "componentType": 5125, "count": scene.tris.len() * 3, "type": "SCALAR" },
        ],
    });
    let mut json = serde_json::to_vec(&json)?;
    while json.len() % 4 != 0 {
        json.push(b' ');
    }
    let bin_len = pn * 2 + tn;
    let total = 12 + 8 + json.len() + 8 + bin_len;
    if total > u32::MAX as usize {
        bail!("this mesh is too big for one glTF file (4 GB); export it as OBJ or STL instead");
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
    progress.set(0.5);
    w.write_all(bytemuck::cast_slice(&nrm))?;
    progress.set(0.7);
    w.write_all(bytemuck::cast_slice(&scene.tris))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::tests::sample;

    #[test]
    fn glb_round_trips_the_mesh() {
        let scene = sample();
        let mut bytes = Vec::new();
        write(&mut bytes, &scene, &Progress::default()).unwrap();
        assert_eq!(bytes.len() % 4, 0);
        let (pos, tris) = parse(&bytes, None).unwrap();
        assert_eq!(pos, scene.pos);
        assert_eq!(tris, *scene.tris);
    }

    /// A .gltf with its data inline, a node moved and scaled, and a mirrored node that has to
    /// keep its triangles facing outwards.
    #[test]
    fn node_transforms_apply_and_mirroring_keeps_the_winding() {
        let mut data = Vec::new();
        for p in [[0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            for x in p {
                data.extend_from_slice(&x.to_le_bytes());
            }
        }
        let uri = format!("data:application/octet-stream;base64,{}", base64::engine::general_purpose::STANDARD.encode(&data));
        let doc = serde_json::json!({
            "asset": { "version": "2.0" }, "scene": 0, "scenes": [{ "nodes": [0, 1] }],
            "nodes": [
                { "mesh": 0, "translation": [10.0, 0.0, 0.0], "scale": [2.0, 2.0, 2.0] },
                { "mesh": 0, "scale": [-1.0, 1.0, 1.0] },
            ],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }],
            "buffers": [{ "byteLength": 36, "uri": uri }],
            "bufferViews": [{ "buffer": 0, "byteLength": 36 }],
            "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0] }],
        });
        let (pos, tris) = parse(doc.to_string().as_bytes(), None).unwrap();
        assert_eq!(tris.len(), 2);
        let face = |t: [u32; 3]| {
            let [a, b, c] = t.map(|i| pos[i as usize]);
            (b - a).cross(c - a)
        };
        // Moved and scaled: the corner (1,0,0) lands at x = 12.
        assert!(pos.iter().any(|p| (p.x - 12.0).abs() < 1e-5));
        assert!(face(tris[0]).z > 0.0 && face(tris[1]).z > 0.0, "mirrored triangle faces the wrong way");
    }

    #[test]
    fn a_file_reaching_outside_its_folder_is_refused() {
        let e = load_uri("../../etc/passwd", Some(Path::new("/tmp"))).err().unwrap().to_string();
        assert!(e.contains("outside its own folder"), "{e}");
        assert!(load_uri("https://example.com/a.bin", None).is_err());
    }
}
