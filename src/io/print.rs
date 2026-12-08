//! Files for a printer: STL, 3MF and OBJ at true size (and a glTF, which takes the same options, with metres as its unit). The model's points are in the scene's unit (millimetres unless you said
//! otherwise), and the file gets them in the unit you pick, so a 28 mm figure is 28 mm in the slicer. Printers stand a model on its z, so
//! the points can be turned from Barro's y-up to z-up on the way out (STL and 3MF do it by default).
//!
//! What happens to a copy of each object on the worker, in this order, and the scene is never touched:
//!
//! 1. **Visible only:** the triangles you've hidden are left out, and so are the points only they used.
//! 2. **Decimate:** `decimate::decimate` thins the copy to a share of its triangles, edges kept sharp, face sets carried across.
//! 3. **Size and up:** the points are scaled from the scene's unit to the file's, and turned z-up if asked.
//!
//! Then the writer takes the parts. STL has one mesh, so the objects are joined into it. 3MF gives each visible object an `<object>` of its
//! own (or one merged object), declares its unit in the model file, and carries face sets as a base material per set, so a slicer that
//! paints by colour can print them apart and one that doesn't just prints the model. OBJ keeps each object under an `o` line and each face
//! set under a `g` group. A glTF has a node and a mesh for each object (or one merged), a primitive for each face set with a material of
//! its colour, and its numbers in whatever unit was picked (the spec says metres, and that is what the dialog starts at).
//!
//! The file goes through [`super::atomic::write`], so it's whole or it isn't there, and a 3MF is a zip, whose every entry carries a CRC32
//! that a reader checks.

use std::io::{Seek, Write};
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, bail};
use glam::Vec3;

use super::{Progress, Scene};
use crate::faceset;
use crate::units::Unit;

/// What the person chose in the export dialog.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// The scene's unit: what one point's number means in the model.
    pub from: Unit,
    /// The unit the file's numbers are in (a 3MF also says it in its model file).
    pub to: Unit,
    /// Turn the model from y-up to z-up, which is how a slicer stands it on its bed.
    pub z_up: bool,
    /// Leave out the triangles that are hidden.
    pub visible_only: bool,
    /// Thin each object's copy to this share of its triangles, in per cent.
    pub decimate: Option<f32>,
    /// 3MF and glTF: one object in the file rather than one for each object in the scene.
    pub merge: bool,
    /// Keep face sets: groups in an OBJ, a material for each in a 3MF, a primitive and a material for each in a glTF.
    pub sets: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options { from: Unit::Mm, to: Unit::Mm, z_up: false, visible_only: false, decimate: None, merge: false, sets: false }
    }
}

/// One object ready to write: its points and triangles in the file's unit and way up, and its face set for each triangle (empty for none).
#[derive(Clone, Default, Debug)]
pub struct Part {
    pub name: String,
    pub pos: Vec<Vec3>,
    pub tris: Vec<[u32; 3]>,
    pub sets: Vec<u16>,
    /// The maps and UVs of a model painted somewhere else, for the triangles in `tris` (a glTF writes them; the other formats have nowhere to put them).
    pub paint: Option<crate::skin::Painting>,
    /// The object's sculpt layers as morph targets for a glTF (`morph.rs`), a delta for each of `pos`'s points in the file's unit and way up; `pos` is then the clay
    /// under the layers. Empty for none, and for a thinned object (thinning makes new points, which have no layers).
    pub morphs: Vec<super::morph::Target>,
}

impl Part {
    /// The box round it as `(min, max)`.
    #[cfg(test)]
    pub fn bounds(&self) -> (Vec3, Vec3) {
        self.pos.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), p| (lo.min(*p), hi.max(*p)))
    }
}

/// The scene's objects, each as a part, with the options carried out. Each object is its own scene (the first, then `more`).
pub fn parts(scene: &Scene, opts: &Options, progress: &Progress) -> Result<Vec<Part>> {
    let all: Vec<&Scene> = std::iter::once(scene).chain(scene.more.iter()).collect();
    let n = all.len();
    let mut out = Vec::with_capacity(n);
    for (k, s) in all.into_iter().enumerate() {
        // The first object's own name is in its props, because its `name` is the project's.
        let name = if k == 0 && !s.props.name.is_empty() { s.props.name.clone() } else { s.name.clone() };
        let share = (k as f32 / n as f32, (k + 1) as f32 / n as f32);
        out.push(part_of(s, name, opts, progress, share)?);
    }
    progress.set(0.7);
    Ok(out)
}

fn part_of(s: &Scene, name: String, opts: &Options, progress: &Progress, share: (f32, f32)) -> Result<Part> {
    let hidden: &[u64] = if opts.visible_only { &s.hidden } else { &[] };
    let has_sets = opts.sets && s.sets.len() == s.tris.len();
    let hidden_at = |t: usize| hidden.get(t >> 6).is_some_and(|w| w >> (t & 63) & 1 == 1);
    // The empty slots dynamic topology leaves aren't part of the model, and neither is what's hidden when only the visible is wanted.
    let keep: Vec<u32> = (0..s.tris.len() as u32).filter(|&t| !crate::mesh::is_blank(s.tris[t as usize]) && !hidden_at(t as usize)).collect();
    let mut tris: Vec<[u32; 3]> = keep.iter().map(|&t| s.tris[t as usize]).collect();
    let mut sets: Vec<u16> = if has_sets { keep.iter().map(|&t| s.sets[t as usize]).collect() } else { Vec::new() };
    let thinning = opts.decimate.is_some_and(|p| p < 99.5);
    // A glTF takes the sculpt layers as morph targets on the clay under them; the other formats are the model as it shows.
    let layers = if thinning { None } else { super::morph::Source::of_scene(s).map(|src| src.morphs()) };
    let mut pos: Vec<Vec3> = layers.as_ref().map_or_else(|| s.pos.clone(), |m| m.base.clone());
    let mut morphs: Vec<super::morph::Target> = layers.map(|m| m.targets).unwrap_or_default();
    if !morphs.is_empty() {
        // The points no triangle uses go, and the targets' with them.
        let mut used = vec![false; pos.len()];
        for t in &tris {
            for &c in t {
                used[c as usize] = true;
            }
        }
        for t in &mut morphs {
            t.delta = t.delta.iter().zip(&used).filter(|(_, u)| **u).map(|(d, _)| *d).collect();
        }
    }
    compact(&mut pos, &mut tris);
    if let Some(percent) = opts.decimate.filter(|p| *p < 99.5) {
        let say = |f: f32| progress.set(0.7 * (share.0 + (share.1 - share.0) * f));
        let cancel = AtomicBool::new(false);
        let input = crate::decimate::Input { pos: &pos, tris: &tris, mask: &[], hidden: &[], sets: &sets };
        let options = crate::decimate::Options { target: crate::decimate::Target::Percent(percent.clamp(0.1, 100.0)), ..Default::default() };
        let done = crate::decimate::decimate(&input, &options, &crate::remesh::Ctl { say: &say, cancel: &cancel }).map_err(|e| match e {
            crate::remesh::Stop::Cancelled => anyhow::anyhow!("stopped"),
            crate::remesh::Stop::Failed(why) => anyhow::anyhow!("couldn't thin {name}: {why}"),
        })?;
        sets = faceset::gather_ids(&sets, &done.tri_from);
        pos = done.pos;
        tris = done.tris;
    }
    // The painting goes only while the triangles are the model's own: thinning makes new ones, which have no maps laid on them.
    let paint = s.painting.as_ref().filter(|p| opts.decimate.is_none_or(|d| d >= 99.5) && p.uv.len() == s.tris.len() * 3 && (p.mat.is_empty() || p.mat.len() == s.tris.len())).map(|p| {
        let uv = keep.iter().flat_map(|&t| p.uv[t as usize * 3..t as usize * 3 + 3].iter().copied()).collect();
        let mat = if p.mat.is_empty() { Vec::new() } else { keep.iter().map(|&t| p.mat[t as usize]).collect() };
        crate::skin::Painting { uv: std::sync::Arc::new(uv), mat: std::sync::Arc::new(mat), source: p.source.clone() }
    });
    let scale = opts.from.to(opts.to, 1.0);
    for p in &mut pos {
        let q = *p * scale;
        // y-up to z-up is a quarter turn about x: what was up is now back, and what was back is now down.
        *p = if opts.z_up { Vec3::new(q.x, -q.z, q.y) } else { q };
    }
    for t in &mut morphs {
        for d in &mut t.delta {
            let q = *d * scale;
            *d = if opts.z_up { Vec3::new(q.x, -q.z, q.y) } else { q };
        }
    }
    Ok(Part { name, pos, tris, sets, paint, morphs })
}

/// Drops the points no triangle uses and renumbers the rest, in order.
pub fn compact(pos: &mut Vec<Vec3>, tris: &mut [[u32; 3]]) {
    let mut remap = vec![u32::MAX; pos.len()];
    let mut next = 0u32;
    for t in tris.iter() {
        for &c in t {
            if remap[c as usize] == u32::MAX {
                remap[c as usize] = 0;
            }
        }
    }
    let mut kept = Vec::with_capacity(pos.len());
    for (i, p) in pos.iter().enumerate() {
        if remap[i] != u32::MAX {
            remap[i] = next;
            next += 1;
            kept.push(*p);
        }
    }
    for t in tris.iter_mut() {
        *t = t.map(|c| remap[c as usize]);
    }
    *pos = kept;
}

/// The parts as one: points and triangles one after the other, each renumbered past the ones before.
pub fn merged(parts: &[Part], name: &str) -> Part {
    let mut out = Part { name: name.to_string(), ..Part::default() };
    let any_sets = parts.iter().any(|p| !p.sets.is_empty());
    for p in parts {
        let base = out.pos.len() as u32;
        out.pos.extend_from_slice(&p.pos);
        out.tris.extend(p.tris.iter().map(|t| t.map(|v| v + base)));
        if any_sets {
            out.sets.extend(if p.sets.is_empty() { vec![0; p.tris.len()] } else { p.sets.clone() });
        }
    }
    let each: Vec<(&[super::morph::Target], usize)> = parts.iter().map(|p| (&p.morphs[..], p.pos.len())).collect();
    out.morphs = if parts.iter().any(|p| !p.morphs.is_empty()) { super::morph::merge(&each) } else { Vec::new() };
    out
}

/// A binary STL of the parts (they are joined: it holds one mesh).
pub fn write_stl(w: &mut impl Write, parts: &[Part], progress: &Progress) -> Result<()> {
    let one = merged(parts, "");
    let scene = Scene { pos: one.pos, tris: std::sync::Arc::new(one.tris), ..Scene::default() };
    super::stl::write(w, &scene, progress)
}

/// An OBJ of the parts: each under an `o` line, and with `sets`, each face set under a `g` line of its own.
pub fn write_obj(w: &mut impl Write, parts: &[Part], sets: bool, progress: &Progress) -> Result<()> {
    writeln!(w, "# Barro")?;
    let total = parts.iter().map(|p| p.pos.len() * 2 + p.tris.len()).sum::<usize>().max(1) as f32;
    let (mut done, mut offset) = (0usize, 0u32);
    for p in parts {
        let nrm = super::vertex_normals(&p.pos, &p.tris);
        writeln!(w, "o {}", p.name.replace(char::is_whitespace, "_"))?;
        for v in &p.pos {
            writeln!(w, "v {} {} {}", v.x, v.y, v.z)?;
        }
        for n in &nrm {
            writeln!(w, "vn {} {} {}", n.x, n.y, n.z)?;
        }
        let face = |w: &mut dyn Write, t: &[u32; 3]| -> Result<()> {
            let [a, b, c] = t.map(|v| v + 1 + offset);
            writeln!(w, "f {a}//{a} {b}//{b} {c}//{c}")?;
            Ok(())
        };
        if sets && p.sets.len() == p.tris.len() && p.sets.iter().any(|&s| s != 0) {
            let mut ids: Vec<u16> = p.sets.clone();
            ids.sort_unstable();
            ids.dedup();
            let base = p.name.replace(char::is_whitespace, "_");
            for id in ids {
                if id == 0 {
                    writeln!(w, "g {base}_no_set")?;
                } else {
                    writeln!(w, "g {base}_set_{id}")?;
                }
                for (t, tri) in p.tris.iter().enumerate() {
                    if p.sets[t] == id {
                        face(w, tri)?;
                    }
                }
            }
        } else {
            for t in &p.tris {
                face(w, t)?;
            }
        }
        done += p.pos.len() * 2 + p.tris.len();
        offset += p.pos.len() as u32;
        progress.set(0.7 + 0.3 * done as f32 / total);
    }
    Ok(())
}

fn esc(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '&' => "&amp;".to_string(),
            '<' => "&lt;".to_string(),
            '>' => "&gt;".to_string(),
            '"' => "&quot;".to_string(),
            c if c.is_control() => " ".to_string(),
            c => c.to_string(),
        })
        .collect()
}

const CONTENT_TYPES: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"model\" ContentType=\"application/vnd.ms-package.3dmanufacturing-3dmodel+xml\"/></Types>";
const RELS: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Target=\"/3D/3dmodel.model\" Id=\"rel0\" Type=\"http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel\"/></Relationships>";

/// A 3MF of the parts, in `unit`: a zip holding the model file with an object for each part (or the one merged), a base material for each
/// face set when `sets`, and a build item that puts each where it is.
pub fn write_3mf<W: Write + Seek>(w: W, parts: &[Part], unit: Unit, title: &str, sets: bool, progress: &Progress) -> Result<()> {
    let mut zip = zip::ZipWriter::new(w);
    let plain = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).compression_level(Some(3));
    zip.start_file("[Content_Types].xml", plain)?;
    zip.write_all(CONTENT_TYPES.as_bytes())?;
    zip.start_file("_rels/.rels", plain)?;
    zip.write_all(RELS.as_bytes())?;
    let tris: usize = parts.iter().map(|p| p.tris.len()).sum();
    zip.start_file("3D/3dmodel.model", plain.large_file(tris > 8_000_000))?;
    let mut m = std::io::BufWriter::with_capacity(1 << 20, &mut zip);
    write!(m, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<model unit=\"{}\" xml:lang=\"en-US\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\">\n", unit.threemf())?;
    writeln!(m, " <metadata name=\"Title\">{}</metadata>\n <metadata name=\"Application\">Barro</metadata>", esc(title))?;
    writeln!(m, " <resources>")?;
    // One material for each set that any part uses (and the first for triangles with no set), in the order the numbers go.
    let mut ids: Vec<u16> = Vec::new();
    if sets {
        ids = parts.iter().flat_map(|p| p.sets.iter().copied()).collect();
        ids.push(0);
        ids.sort_unstable();
        ids.dedup();
        if ids.len() == 1 {
            ids.clear();
        }
    }
    let material_id = 1;
    if !ids.is_empty() {
        writeln!(m, "  <basematerials id=\"{material_id}\">")?;
        for &id in &ids {
            let [r, g, b] = faceset::colour_of(id);
            let name = if id == 0 { "No set".to_string() } else { format!("Face set {id}") };
            writeln!(m, "   <base name=\"{name}\" displaycolor=\"#{r:02X}{g:02X}{b:02X}\"/>")?;
        }
        writeln!(m, "  </basematerials>")?;
    }
    let total = tris.max(1) as f32;
    let mut done = 0usize;
    for (k, p) in parts.iter().enumerate() {
        let object = k as u32 + 2;
        if ids.is_empty() {
            writeln!(m, "  <object id=\"{object}\" type=\"model\" name=\"{}\">", esc(&p.name))?;
        } else {
            writeln!(m, "  <object id=\"{object}\" type=\"model\" name=\"{}\" pid=\"{material_id}\" pindex=\"0\">", esc(&p.name))?;
        }
        writeln!(m, "   <mesh>\n    <vertices>")?;
        for v in &p.pos {
            writeln!(m, "     <vertex x=\"{}\" y=\"{}\" z=\"{}\"/>", v.x, v.y, v.z)?;
        }
        writeln!(m, "    </vertices>\n    <triangles>")?;
        let coloured = !ids.is_empty() && p.sets.len() == p.tris.len();
        for (t, [a, b, c]) in p.tris.iter().enumerate() {
            if coloured {
                let at = ids.binary_search(&p.sets[t]).unwrap_or(0);
                writeln!(m, "     <triangle v1=\"{a}\" v2=\"{b}\" v3=\"{c}\" pid=\"{material_id}\" p1=\"{at}\"/>")?;
            } else {
                writeln!(m, "     <triangle v1=\"{a}\" v2=\"{b}\" v3=\"{c}\"/>")?;
            }
            if t % 65536 == 0 {
                progress.set(0.7 + 0.3 * (done + t) as f32 / total);
            }
        }
        done += p.tris.len();
        writeln!(m, "    </triangles>\n   </mesh>\n  </object>")?;
    }
    writeln!(m, " </resources>\n <build>")?;
    for k in 0..parts.len() {
        writeln!(m, "  <item objectid=\"{}\"/>", k + 2)?;
    }
    writeln!(m, " </build>\n</model>")?;
    m.flush().context("couldn't write the model file")?;
    drop(m);
    zip.finish().context("couldn't finish the 3MF")?;
    Ok(())
}

/// A glTF binary of the parts: a node and a mesh each, and with `sets` a primitive for each face set a part has, each with a material
/// of the set's colour. The points are written as they are, so the unit the parts were made in is the file's: the glTF spec says metres.
pub fn write_glb(w: &mut impl Write, parts: &[Part], sets: bool, title: &str, progress: &Progress) -> Result<()> {
    use std::borrow::Cow;
    let grouped = |p: &Part| sets && p.sets.len() == p.tris.len() && p.sets.iter().any(|&s| s != 0);
    let mut ids: Vec<u16> = parts.iter().filter(|p| grouped(p)).flat_map(|p| p.sets.iter().copied()).collect();
    ids.sort_unstable();
    ids.dedup();
    // For each part: its normals and the triangle lists to write, each with the material it wears.
    let normals: Vec<Vec<Vec3>> = parts.iter().map(|p| super::vertex_normals(&p.pos, &p.tris)).collect();
    let lists: Vec<Vec<(Option<usize>, Cow<[u32]>)>> = parts
        .iter()
        .map(|p| {
            if grouped(p) {
                ids.iter()
                    .enumerate()
                    .filter_map(|(m, &id)| {
                        let list: Vec<u32> = p.tris.iter().zip(&p.sets).filter(|(_, s)| **s == id).flat_map(|(t, _)| *t).collect();
                        (!list.is_empty()).then_some((Some(m), Cow::Owned(list)))
                    })
                    .collect()
            } else {
                vec![(None, Cow::Borrowed(bytemuck::cast_slice::<[u32; 3], u32>(&p.tris)))]
            }
        })
        .collect();
    let (mut views, mut accessors, mut meshes, mut nodes) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    // Each part's sculpt layers as morph targets, written after its points and triangles.
    let mut morph_bytes: Vec<Vec<u8>> = vec![Vec::new(); parts.len()];
    let mut at = 0usize;
    for (k, p) in parts.iter().enumerate() {
        let bounds = crate::mesh::Bounds::of(p.pos.iter().copied());
        let pn = p.pos.len() * 12;
        let first = accessors.len();
        for (view, extra) in [(at, Some(bounds)), (at + pn, None)] {
            views.push(serde_json::json!({ "buffer": 0, "byteOffset": view, "byteLength": pn, "target": 34962 }));
            let mut a = serde_json::json!({ "bufferView": views.len() - 1, "componentType": 5126, "count": p.pos.len(), "type": "VEC3" });
            if let Some(b) = extra {
                a["min"] = serde_json::json!(b.min.to_array());
                a["max"] = serde_json::json!(b.max.to_array());
            }
            accessors.push(a);
        }
        at += pn * 2;
        let mut prims = Vec::new();
        for (material, list) in &lists[k] {
            views.push(serde_json::json!({ "buffer": 0, "byteOffset": at, "byteLength": list.len() * 4, "target": 34963 }));
            accessors.push(serde_json::json!({ "bufferView": views.len() - 1, "componentType": 5125, "count": list.len(), "type": "SCALAR" }));
            let mut prim = serde_json::json!({ "attributes": { "POSITION": first, "NORMAL": first + 1 }, "indices": accessors.len() - 1, "mode": 4 });
            if let Some(m) = material {
                prim["material"] = serde_json::json!(m);
            }
            prims.push(prim);
            at += list.len() * 4;
        }
        let mut mesh = serde_json::json!({ "name": p.name, "primitives": prims });
        if !p.morphs.is_empty() {
            let enc = super::morph::encode(&p.morphs, None, p.pos.len(), views.len(), accessors.len(), at);
            views.extend(enc.views.iter().cloned());
            accessors.extend(enc.accessors.iter().cloned());
            super::morph::attach(&mut mesh, &enc, &p.morphs.iter().map(|t| t.name.clone()).collect::<Vec<_>>());
            at += enc.bytes.len();
            morph_bytes[k] = enc.bytes;
        }
        meshes.push(mesh);
        nodes.push(serde_json::json!({ "mesh": k, "name": p.name }));
    }
    let materials: Vec<serde_json::Value> = ids
        .iter()
        .map(|&id| {
            let [r, g, b] = faceset::colour_of(id);
            let name = if id == 0 { "No set".to_string() } else { format!("Face set {id}") };
            serde_json::json!({ "name": name, "pbrMetallicRoughness": { "baseColorFactor": [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0], "metallicFactor": 0.0, "roughnessFactor": 0.8 } })
        })
        .collect();
    let mut doc = serde_json::json!({
        "asset": { "version": "2.0", "generator": "Barro" },
        "scene": 0,
        "scenes": [{ "nodes": (0..parts.len()).collect::<Vec<_>>(), "name": title }],
        "nodes": nodes, "meshes": meshes, "buffers": [{ "byteLength": at }], "bufferViews": views, "accessors": accessors,
    });
    if !materials.is_empty() {
        doc["materials"] = serde_json::json!(materials);
    }
    let mut json = serde_json::to_vec(&doc)?;
    while json.len() % 4 != 0 {
        json.push(b' ');
    }
    let total = 12 + 8 + json.len() + 8 + at;
    if total > u32::MAX as usize {
        bail!("this is too big for one glTF file (4 GB); export it as OBJ or STL instead");
    }
    w.write_all(b"glTF")?;
    w.write_all(&2u32.to_le_bytes())?;
    w.write_all(&(total as u32).to_le_bytes())?;
    w.write_all(&(json.len() as u32).to_le_bytes())?;
    w.write_all(b"JSON")?;
    w.write_all(&json)?;
    w.write_all(&(at as u32).to_le_bytes())?;
    w.write_all(b"BIN\0")?;
    let all = at.max(1) as f32;
    let mut written = 0usize;
    for (k, p) in parts.iter().enumerate() {
        w.write_all(bytemuck::cast_slice(&p.pos))?;
        w.write_all(bytemuck::cast_slice(&normals[k]))?;
        written += p.pos.len() * 24;
        for (_, list) in &lists[k] {
            w.write_all(bytemuck::cast_slice(list))?;
            written += list.len() * 4;
        }
        w.write_all(&morph_bytes[k])?;
        written += morph_bytes[k].len();
        progress.set(0.7 + 0.3 * written as f32 / all);
    }
    Ok(())
}

/// Which way a file is written.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Stl,
    Obj,
    Threemf,
    Gltf,
}

/// Writes the scene to `path` as a file for a printer, whole or not at all.
pub fn export(path: &std::path::Path, kind: Kind, scene: &Scene, opts: &Options, progress: &Progress) -> Result<()> {
    // Each object goes out where it stands.
    let placed = scene.any_placed().then(|| scene.placed());
    let scene = placed.as_ref().unwrap_or(scene);
    let parts = parts(scene, opts, progress)?;
    if parts.iter().all(|p| p.tris.is_empty()) {
        bail!("there is nothing to write: every triangle is hidden or left out");
    }
    let title = if scene.name.is_empty() { "Barro".to_string() } else { scene.name.clone() };
    super::atomic::write(path, false, |w| write_kind(w, kind, &parts, opts, &title, progress)).with_context(|| format!("couldn't write {}", path.display()))
}

fn write_kind(w: &mut std::io::BufWriter<std::fs::File>, kind: Kind, parts: &[Part], opts: &Options, title: &str, progress: &Progress) -> Result<()> {
    match kind {
        Kind::Stl => write_stl(w, parts, progress),
        Kind::Obj => write_obj(w, parts, opts.sets, progress),
        Kind::Threemf => {
            let one;
            let list: &[Part] = if opts.merge && parts.len() > 1 {
                one = [merged(parts, title)];
                &one
            } else {
                parts
            };
            write_3mf(w, list, opts.to, title, opts.sets, progress)
        }
        // A painted model goes out with its maps, UVs and materials (no face sets then: a primitive's material is its painting's). Merged into one, it has nowhere
        // to keep each object's maps, so only the unmerged file carries them.
        Kind::Gltf if parts.iter().any(|p| p.paint.is_some()) && !(opts.merge && parts.len() > 1) => {
            let list: Vec<super::painted::Part> = parts.iter().map(|p| super::painted::Part { name: &p.name, pos: &p.pos, tris: &p.tris, paint: p.paint.as_ref(), morphs: &p.morphs }).collect();
            super::painted::write(w, &list, progress)
        }
        Kind::Gltf => {
            let one;
            let list: &[Part] = if opts.merge && parts.len() > 1 {
                one = [merged(parts, title)];
                &one
            } else {
                parts
            };
            write_glb(w, list, opts.sets, title, progress)
        }
    }
}

/// Writes the scene as one file for each build plate: `plates` lists, for each, which of the scene's objects (by their place in it) stand on it, and
/// `shift` how far along x each plate is from the first, in the scene's unit, so every file has its plate where the first one's is. One plate is written
/// to `path` itself, several to `name-plate-1.ext`, `name-plate-2.ext` and so on beside it. Returns the files.
pub fn export_plates(path: &std::path::Path, kind: Kind, scene: &Scene, plates: &[Vec<usize>], shift: &[f32], opts: &Options, progress: &Progress) -> Result<Vec<std::path::PathBuf>> {
    let placed = scene.any_placed().then(|| scene.placed());
    let scene = placed.as_ref().unwrap_or(scene);
    let parts = parts(scene, opts, progress)?;
    let scale = opts.from.to(opts.to, 1.0);
    let title = if scene.name.is_empty() { "Barro".to_string() } else { scene.name.clone() };
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "plate".to_string());
    let ext = path.extension().map(|s| s.to_string_lossy().into_owned());
    let mut files = Vec::new();
    for (k, group) in plates.iter().enumerate() {
        let mut list: Vec<Part> = group.iter().filter_map(|&i| parts.get(i)).cloned().collect();
        if list.iter().all(|p| p.tris.is_empty()) {
            continue;
        }
        let dx = shift.get(k).copied().unwrap_or(0.0) * scale;
        for p in &mut list {
            for v in &mut p.pos {
                v.x -= dx;
            }
        }
        let file = if plates.len() == 1 {
            path.to_path_buf()
        } else {
            path.with_file_name(match &ext {
                Some(e) => format!("{stem}-plate-{}.{e}", k + 1),
                None => format!("{stem}-plate-{}", k + 1),
            })
        };
        let name = format!("{title} plate {}", k + 1);
        super::atomic::write(&file, false, |w| write_kind(w, kind, &list, opts, &name, progress)).with_context(|| format!("couldn't write {}", file.display()))?;
        files.push(file);
    }
    if files.is_empty() {
        bail!("there is nothing to write: every triangle is hidden or left out");
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::tests::sample;
    use std::io::{Cursor, Read};
    use std::sync::Arc;

    /// What a reader finds in a 3MF: each object's name, points and triangles, and the unit.
    struct Read3mf {
        unit: String,
        objects: Vec<(String, Vec<Vec3>, Vec<[u32; 3]>, Vec<usize>)>,
        materials: Vec<String>,
        build: Vec<u32>,
    }

    fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
        let key = format!(" {name}=\"");
        let at = tag.find(&key)? + key.len();
        Some(&tag[at..at + tag[at..].find('"')?])
    }

    /// A small reader, as strict as the file needs to be: the zip must hold the three parts, every entry must pass its checksum, and the
    /// model must be well formed enough to count tags.
    fn read_3mf(bytes: &[u8]) -> Read3mf {
        let mut z = zip::ZipArchive::new(Cursor::new(bytes.to_vec())).expect("a zip");
        let mut names: Vec<String> = z.file_names().map(|n| n.unwrap().to_string()).collect();
        names.sort();
        assert_eq!(names, ["3D/3dmodel.model", "[Content_Types].xml", "_rels/.rels"]);
        let mut text = String::new();
        // Reading to the end checks the CRC32: a damaged entry is an error here.
        z.by_name("3D/3dmodel.model").unwrap().read_to_string(&mut text).unwrap();
        for n in ["[Content_Types].xml", "_rels/.rels"] {
            let mut s = String::new();
            z.by_name(n).unwrap().read_to_string(&mut s).unwrap();
            assert!(s.starts_with("<?xml"));
        }
        let model = &text[text.find("<model ").unwrap()..];
        let unit = attr(model, "unit").unwrap().to_string();
        let mut out = Read3mf { unit, objects: Vec::new(), materials: Vec::new(), build: Vec::new() };
        for line in text.lines().map(str::trim) {
            if line.starts_with("<base ") {
                out.materials.push(attr(line, "name").unwrap().to_string());
            } else if line.starts_with("<object ") {
                out.objects.push((attr(line, "name").unwrap().to_string(), Vec::new(), Vec::new(), Vec::new()));
            } else if line.starts_with("<vertex ") {
                let f = |n| attr(line, n).unwrap().parse::<f32>().unwrap();
                out.objects.last_mut().unwrap().1.push(Vec3::new(f("x"), f("y"), f("z")));
            } else if line.starts_with("<triangle ") {
                let f = |n| attr(line, n).unwrap().parse::<u32>().unwrap();
                let o = out.objects.last_mut().unwrap();
                o.2.push([f("v1"), f("v2"), f("v3")]);
                if let Some(p) = attr(line, "p1") {
                    o.3.push(p.parse().unwrap());
                }
            } else if line.starts_with("<item ") {
                out.build.push(attr(line, "objectid").unwrap().parse().unwrap());
            }
        }
        out
    }

    fn opts() -> Options {
        Options::default()
    }

    fn box_of(pos: &[Vec3]) -> (Vec3, Vec3) {
        Part { pos: pos.to_vec(), ..Part::default() }.bounds()
    }

    #[test]
    fn a_3mf_round_trips_its_points_triangles_and_unit() {
        let s = sample();
        let o = Options { to: Unit::Cm, from: Unit::Cm, ..opts() };
        let parts = parts(&s, &o, &Progress::default()).unwrap();
        let mut bytes = Cursor::new(Vec::new());
        write_3mf(&mut bytes, &parts, Unit::Cm, "ball & chain", false, &Progress::default()).unwrap();
        let r = read_3mf(bytes.get_ref());
        assert_eq!(r.unit, "centimeter");
        assert_eq!(r.build, [2]);
        assert_eq!(r.objects.len(), 1);
        let (_, pos, tris, _) = &r.objects[0];
        assert_eq!(tris.len(), s.tris.len());
        assert_eq!(pos.len(), s.pos.len());
        assert_eq!(*tris, *s.tris);
        for (a, b) in pos.iter().zip(&s.pos) {
            assert_eq!(a, b);
        }
    }

    #[test]
    fn the_file_is_at_true_size_in_the_unit_asked_for() {
        // A ball 3 across in centimetres is 30 across in millimetres, and in inches a bit under 1.2.
        let s = sample();
        let (lo, hi) = box_of(&s.pos);
        let across = hi.x - lo.x;
        for (to, factor) in [(Unit::Mm, 10.0f32), (Unit::Cm, 1.0), (Unit::M, 0.01), (Unit::In, 10.0 / 25.4)] {
            let p = parts(&s, &Options { from: Unit::Cm, to, ..opts() }, &Progress::default()).unwrap();
            let (lo, hi) = p[0].bounds();
            assert!(((hi.x - lo.x) - across * factor).abs() < across * factor * 1e-5, "{to:?}");
        }
    }

    #[test]
    fn up_turns_from_y_to_z_without_mirroring_the_model() {
        let mut s = sample();
        // Stretch it so the three sides differ: 6 wide, 2 tall, 4 deep.
        s.pos = s.pos.iter().map(|p| *p * Vec3::new(2.0, 0.7, 1.3)).collect();
        let (lo, hi) = box_of(&s.pos);
        let size = hi - lo;
        let p = parts(&s, &Options { z_up: true, ..opts() }, &Progress::default()).unwrap();
        let (a, b) = p[0].bounds();
        let now = b - a;
        assert!((now.x - size.x).abs() < 1e-4 && (now.z - size.y).abs() < 1e-4 && (now.y - size.z).abs() < 1e-4, "{size} became {now}");
        // The volume stays positive, so it wasn't turned inside out.
        assert!(crate::figures::volume(&p[0].pos, &p[0].tris) > 0.0);
        assert!((crate::figures::volume(&p[0].pos, &p[0].tris) - crate::figures::volume(&s.pos, &s.tris)).abs() < 1e-2);
    }

    #[test]
    fn visible_only_leaves_out_what_is_hidden_and_the_points_only_it_used() {
        let mut s = sample();
        let n = s.tris.len();
        let mut bits = vec![0u64; n.div_ceil(64)];
        // The top half: every triangle whose three points are above the middle.
        let hidden: Vec<usize> = (0..n).filter(|&t| s.tris[t].iter().all(|&v| s.pos[v as usize].y > 0.0)).collect();
        for &t in &hidden {
            bits[t >> 6] |= 1 << (t & 63);
        }
        s.hidden = Arc::new(bits);
        let all = parts(&s, &opts(), &Progress::default()).unwrap();
        let some = parts(&s, &Options { visible_only: true, ..opts() }, &Progress::default()).unwrap();
        assert_eq!(all[0].tris.len(), n);
        assert_eq!(some[0].tris.len(), n - hidden.len());
        assert!(some[0].pos.len() < all[0].pos.len());
        // Every point is used, and none was dropped that a kept triangle needs.
        let mut used = vec![false; some[0].pos.len()];
        for t in &some[0].tris {
            for &c in t {
                used[c as usize] = true;
            }
        }
        assert!(used.iter().all(|u| *u));
    }

    /// One file for each build plate: the objects on each, and each plate's x taken back to the first plate's place.
    #[test]
    fn plates_are_a_file_each_with_their_own_objects_and_shifted_back() {
        let mut a = sample();
        let mut b = sample();
        let mut c = sample();
        b.props.transform = glam::Affine3A::from_translation(Vec3::new(10.0, 0.0, 0.0)).to_cols_array();
        c.props.transform = glam::Affine3A::from_translation(Vec3::new(200.0, 0.0, 0.0)).to_cols_array();
        let n = a.tris.len();
        a.more = vec![b, c];
        let dir = crate::io::tests::temp_dir("plates");
        let path = dir.join("kit.stl");
        let files = export_plates(&path, Kind::Stl, &a, &[vec![0, 1], vec![2]], &[0.0, 200.0], &Options::default(), &Progress::default()).unwrap();
        assert_eq!(files.iter().map(|f| f.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>(), ["kit-plate-1.stl", "kit-plate-2.stl"]);
        let read = |f: &std::path::Path| {
            let bytes = std::fs::read(f).unwrap();
            let count = u32::from_le_bytes(bytes[80..84].try_into().unwrap()) as usize;
            let min_x = (0..count).flat_map(|t| (0..3).map(move |v| 84 + t * 50 + 12 + v * 12)).map(|at| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())).fold(f32::MAX, f32::min);
            (count, min_x)
        };
        let (first, second) = (read(&files[0]), read(&files[1]));
        assert_eq!((first.0, second.0), (2 * n, n));
        // The third object stood 200 along; on its own plate it stands where the first object did.
        let (_, home) = read(&files[0]);
        assert!((second.1 - home).abs() < 0.5 + 10.0, "{} against {}", second.1, home);
        assert!(second.1 < 0.0 && second.1 > -4.0, "{}", second.1);
        // One plate goes to the file named, whole.
        let one = export_plates(&dir.join("one.stl"), Kind::Stl, &a, &[vec![0, 1, 2]], &[0.0], &Options::default(), &Progress::default()).unwrap();
        assert_eq!(one, [dir.join("one.stl")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decimating_the_copy_thins_it_and_leaves_the_scene_alone() {
        let s = sample();
        let before = (s.pos.clone(), s.tris.len());
        let p = parts(&s, &Options { decimate: Some(25.0), ..opts() }, &Progress::default()).unwrap();
        assert!(p[0].tris.len() <= s.tris.len() / 3, "{} of {}", p[0].tris.len(), s.tris.len());
        assert!(p[0].tris.len() > 20);
        assert_eq!((s.pos.clone(), s.tris.len()), before);
        // About the same size still.
        let (lo, hi) = p[0].bounds();
        let (slo, shi) = box_of(&s.pos);
        assert!(((hi - lo) - (shi - slo)).abs().max_element() < 0.3);
    }

    #[test]
    fn face_sets_go_to_a_3mf_as_materials_and_to_an_obj_as_groups() {
        let mut s = sample();
        let ids: Vec<u16> = (0..s.tris.len()).map(|t| (t % 3) as u16).collect();
        s.sets = Arc::new(ids.clone());
        let o = Options { sets: true, ..opts() };
        let p = parts(&s, &o, &Progress::default()).unwrap();
        assert_eq!(p[0].sets, ids);
        let mut bytes = Cursor::new(Vec::new());
        write_3mf(&mut bytes, &p, Unit::Mm, "sets", true, &Progress::default()).unwrap();
        let r = read_3mf(bytes.get_ref());
        assert_eq!(r.materials, ["No set", "Face set 1", "Face set 2"]);
        // Each triangle points at its own set's material.
        assert_eq!(r.objects[0].3, ids.iter().map(|&i| i as usize).collect::<Vec<_>>());
        let mut obj = Vec::new();
        write_obj(&mut obj, &p, true, &Progress::default()).unwrap();
        let text = String::from_utf8(obj).unwrap();
        let groups: Vec<&str> = text.lines().filter(|l| l.starts_with("g ")).collect();
        assert_eq!(groups, ["g ball_no_set", "g ball_set_1", "g ball_set_2"]);
        assert_eq!(text.lines().filter(|l| l.starts_with("f ")).count(), s.tris.len());
        // With no sets asked for there are no groups and no materials.
        let p = parts(&s, &opts(), &Progress::default()).unwrap();
        let mut bytes = Cursor::new(Vec::new());
        write_3mf(&mut bytes, &p, Unit::Mm, "plain", false, &Progress::default()).unwrap();
        assert!(read_3mf(bytes.get_ref()).materials.is_empty());
    }

    #[test]
    fn a_3mf_has_an_object_for_each_one_in_the_scene_or_the_one_merged() {
        let mut a = sample();
        a.name = "body".into();
        let mut b = sample();
        b.name = "head <1>".into();
        b.pos = b.pos.iter().map(|p| *p + Vec3::new(5.0, 0.0, 0.0)).collect();
        a.more = vec![b];
        let dir = std::env::temp_dir().join(format!("barro-print-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let apart = dir.join("apart.3mf");
        export(&apart, Kind::Threemf, &a, &opts(), &Progress::default()).unwrap();
        let r = read_3mf(&std::fs::read(&apart).unwrap());
        assert_eq!(r.objects.iter().map(|o| o.0.as_str()).collect::<Vec<_>>(), ["body", "head &lt;1&gt;"]);
        assert_eq!(r.build, [2, 3]);
        let joined = dir.join("joined.3mf");
        export(&joined, Kind::Threemf, &a, &Options { merge: true, ..opts() }, &Progress::default()).unwrap();
        let r = read_3mf(&std::fs::read(&joined).unwrap());
        assert_eq!(r.objects.len(), 1);
        assert_eq!(r.objects[0].2.len(), a.tris.len() * 2);
        // A merged triangle never points past the points there are.
        assert!(r.objects[0].2.iter().flatten().all(|&v| (v as usize) < r.objects[0].1.len()));
        // The STL joins them too, and its length says how many triangles it holds.
        let stl = dir.join("both.stl");
        export(&stl, Kind::Stl, &a, &opts(), &Progress::default()).unwrap();
        assert_eq!(std::fs::metadata(&stl).unwrap().len() as usize, 84 + 50 * a.tris.len() * 2);
        // Nothing but the files asked for is left behind (no temporary file).
        let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["apart.3mf", "both.stl", "joined.3mf"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_glb_has_a_node_for_each_object_a_primitive_for_each_face_set_and_the_unit_asked_for() {
        let mut a = sample();
        a.name = "body".into();
        a.sets = Arc::new((0..a.tris.len()).map(|t| (t % 3) as u16).collect());
        let mut b = sample();
        b.name = "head".into();
        b.pos = b.pos.iter().map(|p| *p + Vec3::new(5.0, 0.0, 0.0)).collect();
        a.more = vec![b];
        let dir = std::env::temp_dir().join(format!("barro-glb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let o = Options { from: Unit::Mm, to: Unit::M, sets: true, ..opts() };
        let path = dir.join("two.glb");
        export(&path, Kind::Gltf, &a, &o, &Progress::default()).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let g = gltf::Gltf::from_slice(&bytes).unwrap();
        assert_eq!(g.nodes().count(), 2);
        // The names are in the file's JSON.
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("\"name\":\"body\"") && text.contains("\"name\":\"head\""));
        // Three sets on the body make three primitives with a material each; the head has no sets, so it has the one.
        let prims: Vec<usize> = g.meshes().map(|m| m.primitives().count()).collect();
        assert_eq!(prims, [3, 1]);
        assert_eq!(g.materials().count(), 3);
        // The numbers are in metres: a millimetre model's points come out a thousandth the size, and every triangle is there once.
        let (pos, tris) = crate::io::glb::parse(&bytes, None).unwrap();
        assert_eq!(tris.len(), a.tris.len() * 2);
        let (lo, hi) = box_of(&pos);
        let (slo, shi) = box_of(&a.pos);
        assert!(((hi - lo).x - (shi - slo).x * 1.0 / 1000.0 - 0.005).abs() < 1e-4, "{lo} {hi}");
        // Joined, the two are one node; with no sets asked for, no materials.
        let one = dir.join("one.glb");
        export(&one, Kind::Gltf, &a, &Options { merge: true, sets: false, ..o.clone() }, &Progress::default()).unwrap();
        let g = gltf::Gltf::from_slice(&std::fs::read(&one).unwrap()).unwrap();
        assert_eq!((g.nodes().count(), g.materials().count()), (1, 0));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_model_with_nothing_left_to_write_says_so_and_writes_nothing() {
        let mut s = sample();
        s.hidden = Arc::new(vec![u64::MAX; s.tris.len().div_ceil(64)]);
        let path = std::env::temp_dir().join(format!("barro-empty-{}.stl", std::process::id()));
        let e = export(&path, Kind::Stl, &s, &Options { visible_only: true, ..opts() }, &Progress::default()).unwrap_err();
        assert!(e.to_string().contains("nothing to write"), "{e}");
        assert!(!path.exists());
    }

    /// `PRINT_SAMPLES=<dir> cargo test --release print_samples -- --ignored`: writes a 3MF (two objects, face sets, scaled to inches), a merged
    /// one, an STL and an OBJ there, for a validator outside Barro to open (lib3mf, a slicer).
    #[test]
    #[ignore]
    fn print_samples() {
        let Some(dir) = std::env::var_os("PRINT_SAMPLES") else { return };
        let dir = std::path::PathBuf::from(dir);
        let mut a = sample();
        a.name = "body".into();
        a.sets = Arc::new((0..a.tris.len()).map(|t| (t % 4) as u16).collect());
        let mut b = sample();
        b.name = "head".into();
        b.pos = b.pos.iter().map(|p| *p * 0.5 + Vec3::new(0.0, 2.5, 0.0)).collect();
        a.more = vec![b];
        let o = Options { from: Unit::Mm, to: Unit::In, z_up: true, sets: true, ..opts() };
        export(&dir.join("sets.3mf"), Kind::Threemf, &a, &o, &Progress::default()).unwrap();
        export(&dir.join("merged.3mf"), Kind::Threemf, &a, &Options { merge: true, to: Unit::Mm, ..o.clone() }, &Progress::default()).unwrap();
        export(&dir.join("thin.3mf"), Kind::Threemf, &a, &Options { decimate: Some(30.0), to: Unit::Mm, ..o.clone() }, &Progress::default()).unwrap();
        export(&dir.join("model.stl"), Kind::Stl, &a, &o, &Progress::default()).unwrap();
        export(&dir.join("model.obj"), Kind::Obj, &a, &o, &Progress::default()).unwrap();
    }

    /// `cargo test --release print_timing -- --ignored --nocapture`: how long a 1.3 million triangle model takes to write, on the worker.
    #[test]
    #[ignore]
    fn print_timing() {
        let m = crate::mesh::SculptMesh::icosphere(8, 20.0);
        let s = Scene { name: "big".into(), pos: m.pos.clone(), tris: m.tris.clone(), ..Scene::default() };
        let dir = std::env::temp_dir().join(format!("barro-timing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, kind, o) in [("stl", Kind::Stl, opts()), ("3mf", Kind::Threemf, opts()), ("3mf, thinned to 10%", Kind::Threemf, Options { decimate: Some(10.0), ..opts() })] {
            let t = std::time::Instant::now();
            export(&dir.join("big.out"), kind, &s, &o, &Progress::default()).unwrap();
            println!("{} triangles to {name}: {:.2} s, {} KB", s.tris.len(), t.elapsed().as_secs_f32(), std::fs::metadata(dir.join("big.out")).unwrap().len() / 1024);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
    /// A painted model leaves in a glTF with its maps and UVs, over the triangles that are left (hidden ones go), and not when it is thinned.
    #[test]
    fn a_painted_model_exports_with_its_maps_unless_it_is_thinned_or_merged() {
        use crate::skin::{MaterialSpec, Painting, Source};
        let mut a = sample();
        let n = a.tris.len();
        let uv: Vec<[f32; 2]> = (0..n * 3).map(|k| [(k % 97) as f32 / 97.0, (k % 89) as f32 / 89.0]).collect();
        let source = Source { materials: vec![MaterialSpec { base: Some(0), ..MaterialSpec::default() }], images: vec![Arc::new(crate::skin::tests::flat_png(4, 4, [9, 99, 199, 255]))] };
        a.painting = Some(Painting { uv: Arc::new(uv.clone()), mat: Arc::new(Vec::new()), source: Arc::new(source) });
        let dir = std::env::temp_dir().join(format!("barro-glb-painted-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let o = Options { from: Unit::Mm, to: Unit::M, ..opts() };
        let path = dir.join("painted.glb");
        export(&path, Kind::Gltf, &a, &o, &Progress::default()).unwrap();
        let got = crate::io::glb::read(&path, &Progress::default()).unwrap();
        let p = got.painting.expect("the maps went out with it");
        assert_eq!((got.tris.len(), p.uv.len(), p.source.images.len()), (n, n * 3, 1));
        assert_eq!(*p.uv, uv);
        // Thinned: new triangles, so no maps. Hidden: only the triangles left keep their corners.
        let thin = dir.join("thin.glb");
        export(&thin, Kind::Gltf, &a, &Options { decimate: Some(50.0), ..o.clone() }, &Progress::default()).unwrap();
        assert!(crate::io::glb::read(&thin, &Progress::default()).unwrap().painting.is_none());
        let mut hid = a.clone();
        let mut bits = vec![0u64; n.div_ceil(64)];
        bits[0] = 0b111;
        hid.hidden = Arc::new(bits);
        let part = dir.join("part.glb");
        export(&part, Kind::Gltf, &hid, &Options { visible_only: true, ..o.clone() }, &Progress::default()).unwrap();
        let cut = crate::io::glb::read(&part, &Progress::default()).unwrap();
        assert_eq!(cut.tris.len(), n - 3);
        assert_eq!(*cut.painting.unwrap().uv, uv[9..].to_vec());
        let _ = std::fs::remove_dir_all(dir);
    }
}
