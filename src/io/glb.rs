//! glTF 2.0. In: `.glb` and `.gltf` (with its `.bin` beside it or the data inside), every mesh
//! in the default scene with its node's place, scale and turn applied, joined into one. The shape is
//! read, and so is the painting a model has (`skin.rs`): the base colour, roughness and metal, occlusion
//! and normal pictures of each material and the first set of UVs, which is what Umber writes. Skins and
//! animation are left out. Out: a `.glb` with one mesh, its points, normals and triangles.
//!
//! Draco and meshopt packed meshes aren't read (they say so); export from the other program
//! without that option.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use base64::Engine;
use glam::{Mat4, Vec3};
use gltf::mesh::Mode;

use super::morph::{self, Target};
use super::{Progress, Scene};
use crate::skin::{MAX_MATERIALS, MaterialSpec, Painting, Source};

/// What a glTF holds: the shape, and the painting when its materials have pictures.
pub struct Parsed {
    pub pos: Vec<Vec3>,
    pub tris: Vec<[u32; 3]>,
    /// In the order of `tris`.
    pub painting: Option<Painting>,
    /// The UVs and materials of a file with no pictures on its materials (a mesh from Blender, say): a painting with nothing on its materials, in the order of `tris`.
    pub layout: Option<Painting>,
    /// What each material slot of `layout` (and of `painting`) is called in the file, so a program that has its own slots can tell which is which.
    pub material_names: Vec<String>,
    /// The points carry the numbers Blender's add-on gave them (`_BARRO_VID`), and `pos` is in that numbering: point `k` here is Blender's point `k`
    /// (a number nothing used is a point at the origin, which the tidying drops).
    pub numbered: bool,
    /// Each point's painted colour (`colour.rs`) from the file's `COLOR_0`, in the order of `pos`; empty when it has none.
    pub colour: Vec<u32>,
    /// The file's morph targets (blend shapes) with the weight each has by default, a delta for each of `pos`'s points (`morph.rs`); empty when it has none.
    pub morphs: Vec<(Target, f32)>,
    /// How many targets were left out for the most layers a model holds.
    pub morphs_left: usize,
}

/// An sRGB value (0 to 1) in linear light, which is what glTF's `COLOR_0` holds.
fn to_linear(x: f32) -> f32 {
    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}

fn to_srgb(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.0031308 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 }
}

/// The name of the point attribute Blender's add-on puts its own point numbers in.
pub const NUMBER_ATTRIBUTE: &str = "BARRO_VID";

pub fn read(path: &Path, progress: &Progress) -> Result<Parsed> {
    let bytes = std::fs::read(path).with_context(|| format!("couldn't read {}", path.display()))?;
    progress.set(0.1);
    parse_painted(&bytes, path.parent())
}

/// Just the shape. `folder` is where a `.gltf` looks for its `.bin` files.
pub fn parse(bytes: &[u8], folder: Option<&Path>) -> Result<(Vec<Vec3>, Vec<[u32; 3]>)> {
    let p = parse_painted(bytes, folder)?;
    Ok((p.pos, p.tris))
}

/// The pictures and numbers of one material, put into the painting's lists as they are first wanted.
struct Gather<'a> {
    buffers: &'a [Vec<u8>],
    folder: Option<&'a Path>,
    /// Our place for each glTF material (by its number, `None` for a primitive with no material), in the order they came up.
    slots: Vec<(Option<usize>, u8)>,
    materials: Vec<MaterialSpec>,
    /// Each material's name in the file, by slot.
    names: Vec<String>,
    /// The glTF's image numbers that have been read, and where each went.
    images: Vec<Arc<Vec<u8>>>,
    from: Vec<(usize, u32)>,
}

impl Gather<'_> {
    /// The picture of a texture, read into the list if it isn't yet. A texture that wants another set of UVs than the first is left out.
    fn picture(&mut self, tex: gltf::texture::Texture, tex_coord: u32) -> Result<Option<u32>> {
        if tex_coord != 0 {
            return Ok(None);
        }
        let image = tex.source();
        if let Some(&(_, at)) = self.from.iter().find(|(i, _)| *i == image.index()) {
            return Ok(Some(at));
        }
        let bytes = match image.source() {
            gltf::image::Source::View { view, .. } => {
                let b = self.buffers.get(view.buffer().index()).context("a picture is in a buffer the glTF doesn't have")?;
                b.get(view.offset()..view.offset() + view.length()).context("a picture reaches past its data")?.to_vec()
            }
            gltf::image::Source::Uri { uri, .. } => load_uri(uri, self.folder)?,
        };
        self.images.push(Arc::new(bytes));
        let at = self.images.len() as u32 - 1;
        self.from.push((image.index(), at));
        Ok(Some(at))
    }

    /// The slot of a material (its number in the glTF, or none), made the first time it comes up.
    fn slot(&mut self, m: gltf::Material) -> Result<u8> {
        if let Some(&(_, s)) = self.slots.iter().find(|(i, _)| *i == m.index()) {
            return Ok(s);
        }
        let pbr = m.pbr_metallic_roughness();
        let mut spec = MaterialSpec { colour: pbr.base_color_factor(), rough: pbr.roughness_factor(), metal: pbr.metallic_factor(), ..MaterialSpec::default() };
        if let Some(t) = pbr.base_color_texture() {
            spec.base = self.picture(t.texture(), t.tex_coord())?;
        }
        if let Some(t) = pbr.metallic_roughness_texture() {
            spec.rough_metal = self.picture(t.texture(), t.tex_coord())?;
        }
        if let Some(t) = m.occlusion_texture() {
            spec.occlusion = self.picture(t.texture(), t.tex_coord())?;
        }
        if let Some(t) = m.normal_texture() {
            spec.normal = self.picture(t.texture(), t.tex_coord())?;
        }
        self.materials.push(spec);
        self.names.push(m.name().unwrap_or("").to_string());
        let s = (self.materials.len() - 1) as u8;
        self.slots.push((m.index(), s));
        Ok(s)
    }
}

/// The shape and the painting.
pub fn parse_painted(bytes: &[u8], folder: Option<&Path>) -> Result<Parsed> {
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
    // The painting: each point's first UV, and for each triangle its corners' UVs and its material.
    let mut point_uv: Vec<[f32; 2]> = Vec::new();
    let mut corner_uv: Vec<[f32; 2]> = Vec::new();
    let mut tri_mat: Vec<u8> = Vec::new();
    let mut any_uv = false;
    // Blender's own number for each point, when every mesh in the file has them.
    let mut numbers: Vec<f32> = Vec::new();
    let mut all_numbered = true;
    // Each point's colour, as the file has it (linear, over white); `any_colour` once a primitive has some.
    let mut point_colour: Vec<[f32; 4]> = Vec::new();
    let mut any_colour = false;
    // The morph targets by name, each with its weight and a delta for each point so far; the names left out for want of room.
    let mut morphs: Vec<(Target, f32)> = Vec::new();
    let mut morphs_left: Vec<String> = Vec::new();
    let mut gather = Gather { buffers: &buffers, folder, slots: Vec::new(), materials: Vec::new(), names: Vec::new(), images: Vec::new(), from: Vec::new() };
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
            let slot = gather.slot(prim.material())?;
            match prim.get(&gltf::Semantic::Extras(NUMBER_ATTRIBUTE.into())).and_then(|a| gltf::accessor::util::Iter::<f32>::new(a, |b| buffers.get(b.index()).map(|v| v.as_slice()))) {
                Some(it) => numbers.extend(it.chain(std::iter::repeat(f32::NAN)).take(count as usize)),
                None => all_numbered = false,
            }
            match reader.read_colors(0) {
                Some(c) => {
                    any_colour = true;
                    point_colour.extend(c.into_rgba_f32().chain(std::iter::repeat([1.0; 4])).take(count as usize));
                }
                None => point_colour.resize(pos.len(), [1.0, 1.0, 1.0, 0.0]),
            }
            let weights = node.weights().or(mesh.weights());
            let names = [morph::names_in(mesh.extras()), morph::names_in(prim.extras())].concat();
            for (ti, (found, _, _)) in reader.read_morph_targets().enumerate() {
                let name = names.get(ti).filter(|n| !n.is_empty()).cloned().unwrap_or_else(|| format!("Morph {}", ti + 1));
                let at = match morphs.iter().position(|m| m.0.name == name) {
                    Some(at) => at,
                    None if morphs.len() >= crate::sculptlayers::MAX_LAYERS => {
                        if !morphs_left.contains(&name) {
                            morphs_left.push(name);
                        }
                        continue;
                    }
                    None => {
                        morphs.push((Target { name, delta: Vec::new() }, weights.and_then(|w| w.get(ti)).copied().unwrap_or(0.0)));
                        morphs.len() - 1
                    }
                };
                let d = &mut morphs[at].0.delta;
                d.resize(before, Vec3::ZERO);
                // A target that has no data (or no POSITION) moves nothing; a short one moves what it has.
                d.extend(found.into_iter().flatten().take(count as usize).map(|p| {
                    let p = Vec3::from_array(p);
                    if p.is_finite() { world.transform_vector3(p) } else { Vec3::ZERO }
                }));
                d.resize(before + count as usize, Vec3::ZERO);
            }
            match reader.read_tex_coords(0) {
                Some(uv) => {
                    any_uv = true;
                    point_uv.extend(uv.into_f32().chain(std::iter::repeat([0.0; 2])).take(count as usize))
                }
                None => point_uv.resize(pos.len(), [0.0; 2]),
            }
            let index: Vec<u32> = match reader.read_indices() {
                Some(i) => i.into_u32().collect(),
                None => (0..count).collect(),
            };
            if index.iter().any(|&i| i >= count) {
                bail!("this glTF has a triangle pointing at a point that isn't there");
            }
            let index = index.iter().map(|&i| i + base);
            let flip = world.determinant() < 0.0;
            let mut push = |a: u32, b: u32, c: u32| {
                let t = if flip { [a, c, b] } else { [a, b, c] };
                tris.push(t);
                corner_uv.extend(t.map(|i| point_uv[i as usize]));
                tri_mat.push(slot);
            };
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
    // The points in Blender's numbering: one point for each number, in order, and the triangles follow.
    let numbered = all_numbered && numbers.len() == pos.len() && numbers.iter().all(|n| n.is_finite() && *n >= 0.0 && n.fract() == 0.0 && *n < 1.6e7);
    if numbered {
        let at: Vec<u32> = numbers.iter().map(|&n| n as u32).collect();
        let size = at.iter().max().map_or(0, |m| *m as usize + 1);
        let mut by_number = vec![Vec3::ZERO; size];
        let mut seen = vec![false; size];
        for (&n, &p) in at.iter().zip(&pos) {
            if !std::mem::replace(&mut seen[n as usize], true) {
                by_number[n as usize] = p;
            }
        }
        if any_colour {
            let mut by_number_colour = vec![[1.0, 1.0, 1.0, 0.0]; size];
            for (&n, &c) in at.iter().zip(&point_colour) {
                by_number_colour[n as usize] = c;
            }
            point_colour = by_number_colour;
        }
        for t in &mut tris {
            *t = t.map(|i| at[i as usize]);
        }
        for (t, _) in &mut morphs {
            let mut by_number_delta = vec![Vec3::ZERO; size];
            let mut seen = vec![false; size];
            for (&n, &d) in at.iter().zip(&t.delta) {
                if !std::mem::replace(&mut seen[n as usize], true) {
                    by_number_delta[n as usize] = d;
                }
            }
            t.delta = by_number_delta;
        }
        pos = by_number;
    }
    for (t, _) in &mut morphs {
        t.delta.resize(pos.len(), Vec3::ZERO);
    }
    // A model with no pictures on its materials has nothing to show but the clay.
    let painted = gather.materials.iter().any(|m| m.base.is_some() || m.rough_metal.is_some() || m.occlusion.is_some() || m.normal.is_some());
    let names = std::mem::take(&mut gather.names);
    let one = gather.materials.len() <= 1;
    let few = gather.materials.len() <= MAX_MATERIALS;
    // With no pictures the UVs and materials are still kept, for a program that wants them back (`transfer.rs`).
    let layout = (!painted && (any_uv || !one) && few).then(|| Painting { uv: Arc::new(corner_uv.clone()), mat: Arc::new(if one { Vec::new() } else { tri_mat.clone() }), source: Arc::default() });
    let painting = (painted && few).then(|| Painting { uv: Arc::new(corner_uv), mat: Arc::new(if one { Vec::new() } else { tri_mat }), source: Arc::new(Source { materials: gather.materials, images: gather.images }) });
    let colour: Vec<u32> = if any_colour { point_colour.iter().map(|c| crate::colour::from_glb([to_srgb(c[0]), to_srgb(c[1]), to_srgb(c[2]), c[3]])).collect() } else { Vec::new() };
    let colour = if colour.iter().any(|&c| crate::colour::amount(c) > 0) { colour } else { Vec::new() };
    Ok(Parsed { pos, tris, painting, layout, material_names: names, numbered, colour, morphs, morphs_left: morphs_left.len() })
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

/// Writes the scene, with its sculpt layers as morph targets when it has any (`morph.rs`).
pub fn write(w: &mut impl Write, scene: &Scene, progress: &Progress) -> Result<()> {
    let morphs = morph::Source::of_scene(scene).map(|s| s.morphs());
    write_with(w, scene, morphs.as_ref(), progress)
}

/// Writes the scene with `morphs` as its morph targets: the points of `morphs.base` (the clay under the layers) are the mesh's own and each layer a target on it.
/// A scene made by `joined` has lost the layers of its objects, so the caller takes them from `morph::joined` first.
pub fn write_with(w: &mut impl Write, scene: &Scene, morphs: Option<&morph::Morphs>, progress: &Progress) -> Result<()> {
    let morphs = morphs.filter(|m| m.base.len() == scene.pos.len() && !m.targets.is_empty());
    let pos: &[Vec3] = morphs.map_or(&scene.pos[..], |m| &m.base[..]);
    let nrm = super::vertex_normals(pos, &scene.tris);
    let bounds = crate::mesh::Bounds::of(pos.iter().copied());
    let (pn, tn) = (pos.len() * 12, scene.tris.len() * 12);
    // The painted colour as `COLOR_0`: the paint over white, in linear light as glTF has it, with how much paint in the fourth byte.
    let colour: Vec<[u8; 4]> = if scene.colour.len() == scene.pos.len() {
        scene.colour.iter().map(|&c| {
            let g = crate::colour::to_glb(c);
            let lin = |x: u8| (to_linear(x as f32 / 255.0) * 255.0).round() as u8;
            [lin(g[0]), lin(g[1]), lin(g[2]), g[3]]
        }).collect()
    } else {
        Vec::new()
    };
    let cn = colour.len() * 4;
    let mut json = serde_json::json!({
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
    if cn > 0 {
        json["meshes"][0]["primitives"][0]["attributes"]["COLOR_0"] = serde_json::json!(3);
        json["bufferViews"].as_array_mut().unwrap().push(serde_json::json!({ "buffer": 0, "byteOffset": pn * 2 + tn, "byteLength": cn, "target": 34962 }));
        json["accessors"].as_array_mut().unwrap().push(serde_json::json!({ "bufferView": 3, "componentType": 5121, "normalized": true, "count": colour.len(), "type": "VEC4" }));
        json["buffers"][0]["byteLength"] = serde_json::json!(pn * 2 + tn + cn);
    }
    // The layers as morph targets, after everything else in the buffer.
    let mut targets = morph::Encoded { views: Vec::new(), accessors: Vec::new(), bytes: Vec::new(), accessor_of: Vec::new() };
    if let Some(m) = morphs {
        targets = morph::encode(&m.targets, None, pos.len(), json["bufferViews"].as_array().map_or(0, Vec::len), json["accessors"].as_array().map_or(0, Vec::len), pn * 2 + tn + cn);
        json["bufferViews"].as_array_mut().unwrap().extend(targets.views.iter().cloned());
        json["accessors"].as_array_mut().unwrap().extend(targets.accessors.iter().cloned());
        json["buffers"][0]["byteLength"] = serde_json::json!(pn * 2 + tn + cn + targets.bytes.len());
        morph::attach(&mut json["meshes"][0], &targets, &m.targets.iter().map(|t| t.name.clone()).collect::<Vec<_>>());
    }
    let mut json = serde_json::to_vec(&json)?;
    while json.len() % 4 != 0 {
        json.push(b' ');
    }
    let bin_len = pn * 2 + tn + cn + targets.bytes.len();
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
    w.write_all(bytemuck::cast_slice(pos))?;
    progress.set(0.5);
    w.write_all(bytemuck::cast_slice(&nrm))?;
    progress.set(0.7);
    // A glTF has no quads, so a model with them keeps each pair's two triangles next to each other, as they are a quad's halves.
    if scene.pairs.len() == scene.tris.len() && crate::retopo::is_pairing(&scene.tris, &scene.pairs) {
        let ordered: Vec<[u32; 3]> = crate::retopo::paired_order(&scene.pairs, scene.tris.len()).iter().map(|&t| scene.tris[t as usize]).collect();
        w.write_all(bytemuck::cast_slice(&ordered))?;
    } else {
        w.write_all(bytemuck::cast_slice(&scene.tris))?;
    }
    w.write_all(bytemuck::cast_slice(&colour))?;
    w.write_all(&targets.bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::tests::sample;

    /// The paint goes out as COLOR_0 (over white, in linear light) and comes back as it was, near enough for a byte through linear light, its amount exactly.
    #[test]
    fn painted_colour_goes_out_as_color_0_and_comes_back() {
        let mut scene = sample();
        let n = scene.pos.len();
        let colour: Vec<u32> = (0..n).map(|i| if i % 3 == 0 { crate::colour::BARE } else { crate::colour::pack([(i * 37 % 256) as u8, 200, 30, if i % 3 == 1 { 255 } else { 128 }]) }).collect();
        scene.colour = Arc::new(colour.clone());
        let mut bytes = Vec::new();
        write(&mut bytes, &scene, &Progress::default()).unwrap();
        assert_eq!(bytes.len() % 4, 0);
        let gltf = gltf::Gltf::from_slice(&bytes).unwrap();
        let attr = gltf.meshes().next().unwrap().primitives().next().unwrap().get(&gltf::Semantic::Colors(0)).expect("COLOR_0");
        assert_eq!((attr.count(), attr.normalized()), (n, true));
        let back = parse_painted(&bytes, None).unwrap();
        assert_eq!(back.pos, scene.pos);
        for (a, b) in colour.iter().zip(&back.colour) {
            let (a, b) = (crate::colour::unpack(*a), crate::colour::unpack(*b));
            assert_eq!(a[3], b[3]);
            if a[3] == 255 {
                assert!(a.iter().zip(&b).all(|(x, y)| (*x as i32 - *y as i32).abs() <= 6), "{a:?} {b:?}");
            }
        }
        // A model with no paint writes no COLOR_0 and reads back none.
        let mut plain = Vec::new();
        write(&mut plain, &sample(), &Progress::default()).unwrap();
        assert!(parse_painted(&plain, None).unwrap().colour.is_empty());
    }

    #[test]
    fn a_glb_of_a_model_with_quads_keeps_each_pairs_triangles_next_to_each_other() {
        let (pos, tris, pair) = crate::retopo::sample_quads();
        let scene = Scene { name: "ball".into(), pos, tris: std::sync::Arc::new(tris.clone()), pairs: std::sync::Arc::new(pair.clone()), ..Scene::default() };
        let mut bytes = Vec::new();
        write(&mut bytes, &scene, &Progress::default()).unwrap();
        let (back_pos, back) = parse(&bytes, None).unwrap();
        assert_eq!(back_pos, scene.pos);
        assert_eq!(back.len(), tris.len());
        // The same triangles in the order that puts a pair's two together.
        let order = crate::retopo::paired_order(&pair, tris.len());
        assert_eq!(back, order.iter().map(|&t| tris[t as usize]).collect::<Vec<_>>());
        let mut at = vec![0usize; tris.len()];
        for (k, &t) in order.iter().enumerate() {
            at[t as usize] = k;
        }
        for (t, &u) in pair.iter().enumerate().filter(|(_, u)| **u != crate::retopo::UNPAIRED) {
            assert_eq!(at[t].abs_diff(at[u as usize]), 1);
        }
        // Several objects joined into the one mesh: each keeps its pairs, numbered on from the objects before it.
        let two = Scene { more: vec![Scene { name: "other".into(), ..scene.clone() }], ..scene.clone() };
        let joined = two.joined();
        assert_eq!(joined.pairs.len(), 2 * tris.len());
        assert!(crate::retopo::is_pairing(&joined.tris, &joined.pairs), "the joined pairing is of the joined triangles");
        // And a model with no pairing is written as it stands.
        let mut plain = Vec::new();
        write(&mut plain, &Scene { pairs: Default::default(), ..scene }, &Progress::default()).unwrap();
        assert_eq!(parse(&plain, None).unwrap().1, tris);
    }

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

    /// One triangle with UVs, a material with a base colour picture and an ORM picture that is one image, and a second material with none; two triangles
    /// of the first, one of the second (the second mirrored by its node, so its corners are swapped).
    #[test]
    fn the_painting_comes_with_its_uvs_by_corner_and_its_pictures() {
        let mut data = Vec::new();
        for p in [[0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            data.extend(p.iter().flat_map(|x| x.to_le_bytes()));
        }
        for uv in [[0.1f32, 0.2], [0.8, 0.2], [0.1, 0.9]] {
            data.extend(uv.iter().flat_map(|x| x.to_le_bytes()));
        }
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let uri = format!("data:application/octet-stream;base64,{}", b64(&data));
        let png = |rgba: [u8; 4]| format!("data:image/png;base64,{}", b64(&crate::skin::tests::flat_png(2, 2, rgba)));
        let doc = serde_json::json!({
            "asset": { "version": "2.0" }, "scene": 0, "scenes": [{ "nodes": [0, 1] }],
            "nodes": [{ "mesh": 0 }, { "mesh": 1, "scale": [-1.0, 1.0, 1.0] }],
            "meshes": [
                { "primitives": [{ "attributes": { "POSITION": 0, "TEXCOORD_0": 1 }, "material": 0 }] },
                { "primitives": [{ "attributes": { "POSITION": 0, "TEXCOORD_0": 1 }, "material": 1 }] },
            ],
            "materials": [
                { "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 }, "metallicRoughnessTexture": { "index": 1 }, "metallicFactor": 1.0 }, "occlusionTexture": { "index": 1 } },
                { "pbrMetallicRoughness": { "baseColorFactor": [1.0, 0.0, 0.0, 1.0] } },
            ],
            "textures": [{ "source": 0 }, { "source": 1 }],
            "images": [{ "uri": png([200, 100, 50, 255]) }, { "uri": png([255, 128, 64, 255]) }],
            "buffers": [{ "byteLength": 60, "uri": uri }],
            "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": 36 }, { "buffer": 0, "byteOffset": 36, "byteLength": 24 }],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0] },
                { "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC2" },
            ],
        });
        let got = parse_painted(doc.to_string().as_bytes(), None).unwrap();
        assert_eq!(got.tris.len(), 2);
        let p = got.painting.expect("the material has pictures");
        assert_eq!(p.source.materials.len(), 2);
        // Two pictures, each read once even though the first material uses the second twice.
        assert_eq!(p.source.images.len(), 2);
        // The nodes are walked last first, so the mirrored one (with the red material) comes first.
        let pictured = &p.source.materials[1];
        assert_eq!((pictured.base, pictured.rough_metal, pictured.occlusion), (Some(0), Some(1), Some(1)));
        assert_eq!(p.source.materials[0].colour, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(*p.mat, vec![0, 1]);
        // Corners are by triangle, in the triangle's own order: the mirrored one has its second and third corners swapped.
        assert_eq!(p.uv.len(), 6);
        assert_eq!(&p.uv[0..3], &[[0.1, 0.2], [0.1, 0.9], [0.8, 0.2]]);
        assert_eq!(&p.uv[3..6], &[[0.1, 0.2], [0.8, 0.2], [0.1, 0.9]]);
        // The shape alone still reads, and a model with no pictures has no painting.
        assert!(parse(doc.to_string().as_bytes(), None).is_ok());
        let flat = serde_json::json!({
            "asset": { "version": "2.0" }, "scene": 0, "scenes": [{ "nodes": [0] }], "nodes": [{ "mesh": 0 }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }],
            "buffers": [{ "byteLength": 36, "uri": uri }], "bufferViews": [{ "buffer": 0, "byteLength": 36 }],
            "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0] }],
        });
        assert!(parse_painted(flat.to_string().as_bytes(), None).unwrap().painting.is_none());
    }

    /// A mesh from Blender with UVs and two named materials but no pictures: no painting, but its UVs and the material of each triangle are kept, with the names.
    #[test]
    fn uvs_and_materials_without_pictures_are_kept_as_a_layout() {
        let mut data = Vec::new();
        for p in [[0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            data.extend(p.iter().flat_map(|x| x.to_le_bytes()));
        }
        for uv in [[0.1f32, 0.2], [0.8, 0.2], [0.1, 0.9]] {
            data.extend(uv.iter().flat_map(|x| x.to_le_bytes()));
        }
        let uri = format!("data:application/octet-stream;base64,{}", base64::engine::general_purpose::STANDARD.encode(&data));
        let doc = serde_json::json!({
            "asset": { "version": "2.0" }, "scene": 0, "scenes": [{ "nodes": [0] }], "nodes": [{ "mesh": 0 }],
            "meshes": [{ "primitives": [
                { "attributes": { "POSITION": 0, "TEXCOORD_0": 1 }, "material": 1 },
                { "attributes": { "POSITION": 0, "TEXCOORD_0": 1 }, "material": 0 },
            ] }],
            "materials": [{ "name": "Skin" }, { "name": "Cloth", "pbrMetallicRoughness": { "baseColorFactor": [0.2, 0.4, 0.6, 1.0] } }],
            "buffers": [{ "byteLength": 60, "uri": uri }],
            "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": 36 }, { "buffer": 0, "byteOffset": 36, "byteLength": 24 }],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0] },
                { "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC2" },
            ],
        });
        let got = parse_painted(doc.to_string().as_bytes(), None).unwrap();
        assert!(got.painting.is_none(), "no pictures, so nothing to show painted");
        let l = got.layout.expect("the UVs and materials are kept");
        assert_eq!(l.uv.len(), 6);
        assert_eq!(&l.uv[0..3], &[[0.1, 0.2], [0.8, 0.2], [0.1, 0.9]]);
        // Slots are numbered as they come up in the file: Cloth is 0 (the first primitive uses it), Skin is 1.
        assert_eq!(*l.mat, vec![0, 1]);
        assert_eq!(got.material_names, ["Cloth", "Skin"]);
        // One material and no UVs has nothing to keep.
        let bare = serde_json::json!({
            "asset": { "version": "2.0" }, "scene": 0, "scenes": [{ "nodes": [0] }], "nodes": [{ "mesh": 0 }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }],
            "buffers": [{ "byteLength": 36, "uri": uri }], "bufferViews": [{ "buffer": 0, "byteLength": 36 }],
            "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0] }],
        });
        assert!(parse_painted(bare.to_string().as_bytes(), None).unwrap().layout.is_none());
    }

    #[test]
    fn a_file_reaching_outside_its_folder_is_refused() {
        let e = load_uri("../../etc/passwd", Some(Path::new("/tmp"))).err().unwrap().to_string();
        assert!(e.contains("outside its own folder"), "{e}");
        assert!(load_uri("https://example.com/a.bin", None).is_err());
    }
}
