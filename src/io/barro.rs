//! The `.barro` project file.
//!
//! ```text
//! file   = magic, version (u32), chunk*, "FEND" chunk
//! magic  = 89 'B' 'A' 'R' 'R' 'O' 0D 0A      (PNG style: a text-mode copy breaks it, so it is noticed)
//! chunk  = tag [4], codec u8, 3 zero bytes, stored length u64, raw length u64, crc32 of the stored bytes u32, stored bytes
//! codec  = 0 raw, 1 lz4, 2 the bytes of each 4-byte value split into four runs, then lz4 (floats and indices pack far better)
//! ```
//!
//! All numbers are little-endian. Chunks, in the order written:
//!
//! - `HEAD`: JSON. The app version, when it was saved, the name, vertex and triangle counts, the
//!   camera (`view`), the brush settings (`settings`) and, in a recovery file, `origin`.
//! - `VERT`: `f32 x, y, z` per vertex, in the order the sculpt mesh holds them.
//! - `TRIS`: three `u32` per triangle.
//! - `VLYR`, one per layer (a mask, later paint): a `u16` name length, the name, then one `f32` per vertex.
//! - `MRES` (a model with subdivision levels, see `multires.rs`): JSON with the level on the
//!   screen (`current`, the one `VERT` and `TRIS` hold) and the points in each level (`verts`, from
//!   the lowest). Then, each with a `u32` level number first: `MPAR` the parents of a level's
//!   points (four `u32` each, from the level below), `MTRI` the triangles of every level but the
//!   current, and for the levels above the current `MDET` the detail (three `f32` a point) and
//!   `MMSK` what the mask adds to the level below's, `MCOL` what the colour adds to the level below's (four `i16` a point, red, green, blue and
//!   how much, a byte's worth each; version 13), and `MLYR` (one for each sculpt layer that has finer offsets there: its `u32` id, then three
//!   `f32` a point) what a sculpt layer's offsets add to the level below's. `simple` in the JSON lists, per level, whether it was
//!   made by the shape-keeping split instead of Loop (absent: all Loop).
//! - `HIDE` (something is hidden, see `hide.rs`): one bit per triangle, 64 to a `u64`, set when the
//!   triangle is hidden. In a model with levels each level above the current one also has `MHID`:
//!   the same for the triangles whose hiding differs from the level below's, split in four.
//! - `FSET` (some triangle is in a face set, see `faceset.rs`): one `u16` per triangle, its set (0 is none). In a model
//!   with levels each level above the current one also has `MSET`: the xor of the numbers that differ from the level
//!   below's, split in four, one `u16` per triangle.
//! - `mkid` (a level made by subdividing): where each triangle of the level was made, one `u32` each, after a `u32` level number: a
//!   triangle of the level below splits into `4t` to `4t + 3`, and the new triangles are then sorted into pages, so this is how
//!   the hidden triangles and the face sets of one level are carried to the next. A level without it has its triangles as they were made
//!   (a small-letter tag, so a Barro from before it skips it).
//! - Sculpt layers (see `sculptlayers.rs`) are `VLYR` layers too, named `sl.b.0` to `sl.b.2` (the base's x, y and z) and `sl.<k>.0` to `sl.<k>.2` (layer
//!   `k`'s offsets in each point's frame, bottom layer 0); `sl.b.0` has the layers' names, strengths and order as JSON after a `|` in its name. A file
//!   with them is version 7 (an older Barro would show them as extra layers and lose them on the next save).
//! - `OBJT` (more than one object, see `objects.rs`): starts the next object. JSON with its `name`, `verts`, `tris` and `props` (whether it shows, is
//!   locked or ghosted, and its `transform`). Every chunk after it up to the next `OBJT` or `FEND` is that object's own `VERT`, `TRIS`, `VLYR`,
//!   `HIDE`, `FSET` and `MRES` family. The chunks before the first `OBJT` are the first object's, whose `props` (with its own `name`, since `HEAD`'s
//!   is the project's) and the `active` object's number are in `HEAD`; a file from before objects has none, and opens as one object.
//! - `thmb` (a save from the window): a small PNG of the view as it was at the time (`png.rs`, 256 pixels wide), straight after
//!   `HEAD` so the recent-files list can show it by reading only the start of the file ([`glance`]). A small-letter tag, so a
//!   Barro from before it skips it and the file stays at the version its mesh needs.
//! - `rpic` (reference pictures saved inside the project, see `refpics.rs`): a `u32` picture number, then the picture's PNG or JPEG file as it came,
//!   one chunk each, just before `FEND`. Their settings (where each is laid, how it looks, whether pictures are kept inside or linked by path) are in
//!   `HEAD`'s `settings.refs`. A small-letter tag, so a Barro from before it skips it, but a project with pictures is version 10 all the same: an
//!   older Barro would open it and lose the pictures on its next save.
//! - A model that came painted (`skin.rs`) has, after its other chunks: `skin` (JSON: its `materials`, each with the places of its maps' pictures, and how many
//!   `images` there are), `suvs` (three UVs a triangle, `f32` pairs, in the triangle order of `TRIS`), `smat` (which material each triangle has, a byte each; absent
//!   for one material) and one `simg` for each picture: a `u32` number, then the PNG or JPEG file as it came. The lower-case tags mean an older Barro skips
//!   them, but a project with a painting is version 12 all the same: an older Barro would open it as clay and lose the painting on its next save.
//! - `qpar` (a model that came from a quad retopology, see `retopo.rs`, while it still has the triangles it was made with): one `u32` per triangle, the triangle that
//!   is the other half of its quad, or `FFFFFFFF` for one that stands alone. A small-letter tag, so a Barro from before it skips it and shows triangles, and the file
//!   stays at the version its mesh needs. It is written only when the pairing is of the triangles being saved, and read only when it is (the shared edges are
//!   checked), so a pairing never outlives the triangles it was made for. Each object has its own.
//! - `lins` (lines drawn on the clay with the Lines tool, see `lines.rs`): JSON, a list of lines, each with its `purpose` (`guide` for the quad retopology to follow,
//!   `seam` for the bake export to cut along), its `pts` (point numbers, each joined to the next by an edge) and `at` (where each stood). One for each
//!   object that has lines, in that object's chunks. A small-letter tag, so a Barro from before it skips it (and loses the lines on its next save); the file
//!   stays at the version its mesh needs. Lines that don't fit the object's points are left out on reading.
//! - `FEND`: empty. A file without it was cut short.
//!
//! **Compatibility.** The version is 1 and changes only when an old chunk changes meaning or a file
//! needs a chunk an older Barro would drop; Barro keeps reading every older version, and refuses a
//! newer one by name instead of guessing. A file with subdivision levels is version 2 (the plain
//! mesh in it would open in version 1, but the levels would be lost on the next save, so the version
//! says so); a file with hidden triangles is version 3 (an older Barro would show them all and lose
//! what was hidden on the next save); one with a level made the simple way is version 4 (an older Barro would step
//! through it with Loop and bend the model); a file with face sets is version 5 (an older Barro would drop them); a file with sculpt layers is version 7; a file with colour painted on it is version 13 (its `VCOL` chunk is a word a point, red, green, blue and how much, as `colour.rs` keeps them); a file with a skeleton to pose by is version 9 (an older Barro would drop its joints on the next save); a file with folders in the Objects panel is version 8 (an older Barro would show the objects and drop the folders on the next save), and one with a folder inside another or a ghosted folder is version 11 (an older Barro would lay them out flat and lose the nesting and the ghost on the next save); a file with reference pictures is version 10 (an older Barro would open it and lose the pictures on the next save); a file with more than one object is version 6 (an older Barro would show the first and lose the rest on the next save); a file with none of these is still written as version 1. New kinds of data arrive as new chunks. A tag that starts with a capital letter is one the work
//! depends on, so a Barro that doesn't know it refuses the file rather than quietly lose it; a
//! tag that starts with a small letter (a thumbnail, say) is skipped. New fields in `HEAD` are
//! ignored by older Barros.

use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use glam::Vec3;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use super::{FolderProps, Layer, Progress, Props, Scene, View};
use crate::multires::{Level, Multires, Parent, Rule};

const _: () = assert!(cfg!(target_endian = "little"), "the .barro format is little-endian and Barro writes it by copying memory");

pub const EXTENSION: &str = "barro";
pub const MAGIC: [u8; 8] = *b"\x89BARRO\r\n";
/// The newest version this Barro writes and the newest it reads.
pub const VERSION: u32 = 13;

const RAW: u8 = 0;
const LZ4: u8 = 1;
const SHUFFLED_LZ4: u8 = 2;
/// A chunk's header after its tag: codec and padding, stored length, raw length, crc.
const CHUNK_HEADER: usize = 4 + 8 + 8 + 4;

#[derive(Serialize, Deserialize)]
struct Head {
    app: String,
    /// Seconds since 1970.
    saved: u64,
    name: String,
    verts: u64,
    tris: u64,
    #[serde(default)]
    view: Option<View>,
    #[serde(default)]
    settings: serde_json::Value,
    #[serde(default)]
    origin: Option<String>,
    /// How the first object sits in the scene (a project from before objects has none), and which object was in hand.
    #[serde(default)]
    props: Props,
    #[serde(default)]
    active: usize,
    /// The panel's folders (version 8; nested or ghosted ones, 11).
    #[serde(default)]
    folders: Vec<FolderProps>,
    /// The skeleton the object is posed by (version 9).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    skeleton: Option<crate::skeleton::Props>,
}

#[allow(dead_code)]
/// What a project is, read without loading its mesh (for the recovery list).
pub struct Summary {
    pub name: String,
    pub saved: u64,
    pub verts: u64,
    pub tris: u64,
    pub origin: Option<String>,
}

fn shuffle4(raw: &[u8]) -> Vec<u8> {
    let n = raw.len() / 4;
    let mut out = vec![0u8; raw.len()];
    for (k, plane) in out.chunks_exact_mut(n.max(1)).enumerate().take(4) {
        plane.par_iter_mut().enumerate().for_each(|(i, b)| *b = raw[i * 4 + k]);
    }
    out
}

fn unshuffle4(shuffled: &[u8]) -> Vec<u8> {
    let n = shuffled.len() / 4;
    let mut out = vec![0u8; shuffled.len()];
    out.par_chunks_exact_mut(4).enumerate().for_each(|(i, v)| {
        for k in 0..4 {
            v[k] = shuffled[k * n + i];
        }
    });
    out
}

fn put(w: &mut impl Write, tag: &[u8; 4], raw: &[u8], packed: bool) -> Result<()> {
    let (codec, stored): (u8, std::borrow::Cow<[u8]>) = if packed && raw.len() >= 64 && raw.len() % 4 == 0 {
        let packed = lz4_flex::block::compress(&shuffle4(raw));
        if packed.len() < raw.len() { (SHUFFLED_LZ4, packed.into()) } else { (RAW, raw.into()) }
    } else if packed && raw.len() >= 64 {
        let packed = lz4_flex::block::compress(raw);
        if packed.len() < raw.len() { (LZ4, packed.into()) } else { (RAW, raw.into()) }
    } else {
        (RAW, raw.into())
    };
    w.write_all(tag)?;
    w.write_all(&[codec, 0, 0, 0])?;
    w.write_all(&(stored.len() as u64).to_le_bytes())?;
    w.write_all(&(raw.len() as u64).to_le_bytes())?;
    w.write_all(&crc32fast::hash(&stored).to_le_bytes())?;
    w.write_all(&stored)?;
    Ok(())
}

/// The version a scene's own parts need (see the notes at the top).
fn needed_version(scene: &Scene) -> u32 {
    let hidden = scene.hidden.iter().any(|&w| w != 0);
    let simple = scene.multires.as_ref().is_some_and(|m| m.levels.iter().any(|l| l.rule == Rule::Simple));
    let sets = scene.sets.iter().any(|&i| i != 0);
    let sculpt = scene.layers.iter().any(|l| crate::sculptlayers::is_saved(&l.name));
    if !scene.colour.is_empty() || scene.multires.as_ref().is_some_and(|m| m.levels.iter().any(|l| l.colour.is_some())) { 13 } else if scene.painting.is_some() { 12 } else if sculpt { 7 } else if sets { 5 } else if simple { 4 } else if hidden { 3 } else if scene.multires.is_some() { 2 } else { 1 }
}

/// Whether the project keeps reference pictures (`refpics.rs`): their settings are in `settings["refs"]`, and the ones saved inside have `rpic` chunks.
fn has_pictures(scene: &Scene) -> bool {
    scene.settings["refs"]["pictures"].as_array().is_some_and(|a| !a.is_empty())
}

/// What starts each object after the first: its name, its size and how it sits in the scene.
#[derive(Serialize, Deserialize)]
struct ObjectHead {
    name: String,
    verts: u64,
    tris: u64,
    #[serde(default)]
    props: Props,
}

pub fn write(w: &mut impl Write, scene: &Scene, progress: &Progress) -> Result<()> {
    let all: Vec<&Scene> = std::iter::once(scene).chain(scene.more.iter()).collect();
    for s in &all {
        ensure!(!s.pos.is_empty() && !s.tris.is_empty(), "there's no mesh to save");
        for l in &s.layers {
            ensure!(l.values.len() == s.pos.len(), "the layer {} doesn't match the mesh", l.name);
        }
    }
    w.write_all(&MAGIC)?;
    // Only a file that needs a version says so, so a plain one still opens in an older Barro. Several objects are version 6, sculpt layers 7, folders 8, a skeleton 9, reference pictures 10, and nested or ghosted folders 11.
    let version = all.iter().map(|s| needed_version(s)).max().unwrap_or(1).max(if scene.more.is_empty() { 1 } else { 6 }).max(if scene.folders.is_empty() { 1 } else if scene.folders.iter().any(|f| f.parent.is_some() || f.ghost) { 11 } else { 8 }).max(if scene.skeleton.as_ref().is_none_or(|k| k.joints.is_empty()) { 1 } else { 9 }).max(if has_pictures(scene) { 10 } else { 1 });
    w.write_all(&version.to_le_bytes())?;
    let head = Head {
        app: format!("Barro {}", env!("CARGO_PKG_VERSION")),
        saved: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        name: scene.name.clone(),
        verts: scene.pos.len() as u64,
        tris: scene.tris.len() as u64,
        view: scene.view.clone(),
        settings: scene.settings.clone(),
        origin: scene.origin.clone(),
        props: scene.props.clone(),
        active: scene.active,
        folders: scene.folders.clone(),
        skeleton: scene.skeleton.clone().filter(|k| !k.joints.is_empty()),
    };
    put(w, b"HEAD", &serde_json::to_vec(&head)?, false)?;
    if let Some(png) = &scene.thumb {
        put(w, b"thmb", png, false)?;
    }
    let total = all.iter().map(|s| s.pos.len() * 12 + s.tris.len() * 12 + s.layers.iter().map(|l| l.values.len() * 4).sum::<usize>()).sum::<usize>().max(1) as f32;
    let mut done = 0usize;
    let mut step = |bytes: usize| {
        done += bytes;
        progress.set(done as f32 / total * 0.95);
    };
    for (k, s) in all.iter().enumerate() {
        if k > 0 {
            put(w, b"OBJT", &serde_json::to_vec(&ObjectHead { name: s.name.clone(), verts: s.pos.len() as u64, tris: s.tris.len() as u64, props: s.props.clone() })?, false)?;
        }
        write_object(w, s, &mut step)?;
    }
    // The reference pictures' files as they came (PNG and JPEG are packed already, so they go in as they are).
    for (id, bytes) in &scene.pictures {
        let mut raw = Vec::with_capacity(4 + bytes.len());
        raw.extend_from_slice(&id.to_le_bytes());
        raw.extend_from_slice(bytes);
        put(w, b"rpic", &raw, false)?;
    }
    // The skeleton's skin and rest shape (small-letter tags: a Barro from before them skips them, and the skin is made afresh).
    if let Some(store) = scene.skeleton.as_ref().and_then(|k| k.skin.as_ref()).filter(|s| !s.skin.words.is_empty()) {
        let mut raw = Vec::with_capacity(4 + store.skin.words.len() * 4);
        raw.extend_from_slice(&((store.skin.words.len() / 2) as u32).to_le_bytes());
        raw.extend_from_slice(bytemuck::cast_slice(&store.skin.words));
        put(w, b"skns", &raw, true)?;
        if !store.rest.is_empty() {
            let mut raw = Vec::with_capacity(4 + store.rest.len() * 12);
            raw.extend_from_slice(&(store.rest.len() as u32).to_le_bytes());
            raw.extend_from_slice(bytemuck::cast_slice(&store.rest));
            put(w, b"skrs", &raw, true)?;
        }
        if !store.painted.is_empty() {
            let mut raw = Vec::with_capacity(4 + store.painted.len() * 8);
            raw.extend_from_slice(&(store.painted.len() as u32).to_le_bytes());
            raw.extend_from_slice(bytemuck::cast_slice(&store.painted));
            put(w, b"skpt", &raw, true)?;
        }
        // Which points were sculpted since the skin was made (only worth keeping while the joints are posed, which is when the rest is saved).
        if !store.rest.is_empty() && !store.sculpted.is_empty() {
            let mut raw = Vec::with_capacity(4 + store.sculpted.len() * 8);
            raw.extend_from_slice(&(store.sculpted.len() as u32).to_le_bytes());
            raw.extend_from_slice(bytemuck::cast_slice(&store.sculpted));
            put(w, b"sksc", &raw, true)?;
        }
    }
    put(w, b"FEND", &[], false)?;
    Ok(())
}

/// One object's chunks: its points, triangles, layers, hidden triangles, face sets and levels.
fn write_object(w: &mut impl Write, scene: &Scene, step: &mut impl FnMut(usize)) -> Result<()> {
    let hidden = scene.hidden.iter().any(|&w| w != 0);
    let sets = scene.sets.iter().any(|&i| i != 0);
    put(w, b"VERT", bytemuck::cast_slice(&scene.pos), true)?;
    step(scene.pos.len() * 12);
    put(w, b"TRIS", bytemuck::cast_slice(&scene.tris), true)?;
    step(scene.tris.len() * 12);
    for l in &scene.layers {
        let mut raw = Vec::with_capacity(2 + l.name.len() + l.values.len() * 4);
        raw.extend_from_slice(&(l.name.len() as u16).to_le_bytes());
        raw.extend_from_slice(l.name.as_bytes());
        // Pad the name to a whole number of 4-byte values, so the shuffle lines the floats up.
        while raw.len() % 4 != 0 {
            raw.push(0);
        }
        raw.extend_from_slice(bytemuck::cast_slice(&l.values));
        put(w, b"VLYR", &raw, true)?;
        step(l.values.len() * 4);
    }
    if hidden {
        ensure!(scene.hidden.len() == crate::hide::words_for(scene.tris.len()), "the hidden triangles don't match the mesh");
        put(w, b"HIDE", bytemuck::cast_slice(&scene.hidden), true)?;
        step(scene.hidden.len() * 8);
    }
    if sets {
        ensure!(scene.sets.len() == scene.tris.len(), "the face sets don't match the mesh");
        put(w, b"FSET", bytemuck::cast_slice(&scene.sets), true)?;
        step(scene.sets.len() * 2);
    }
    // The quads (a small-letter tag: a Barro from before them skips it and draws the triangles as it always did). Only a pairing of these triangles goes in.
    if !scene.pairs.is_empty() && crate::retopo::is_pairing(&scene.tris, &scene.pairs) {
        put(w, b"qpar", bytemuck::cast_slice(&scene.pairs), true)?;
        step(scene.pairs.len() * 4);
    }
    if !scene.colour.is_empty() {
        ensure!(scene.colour.len() == scene.pos.len(), "the colour doesn't match the mesh");
        put(w, b"VCOL", bytemuck::cast_slice(&scene.colour), true)?;
        step(scene.colour.len() * 4);
    }
    if let Some(m) = &scene.multires {
        write_levels(w, m, step)?;
    }
    if !scene.lines.is_empty() {
        put(w, b"lins", &crate::lines::to_json(&scene.lines), false)?;
    }
    if let Some(p) = &scene.painting {
        ensure!(p.uv.len() == scene.tris.len() * 3, "the painting's UVs don't match the mesh");
        put(w, b"skin", &serde_json::to_vec(&SkinHead { materials: p.source.materials.clone(), images: p.source.images.len() })?, false)?;
        put(w, b"suvs", bytemuck::cast_slice(&p.uv), true)?;
        if !p.mat.is_empty() {
            put(w, b"smat", &p.mat, true)?;
        }
        // The pictures as they came (PNG and JPEG are packed already).
        for (k, bytes) in p.source.images.iter().enumerate() {
            let mut raw = Vec::with_capacity(4 + bytes.len());
            raw.extend_from_slice(&(k as u32).to_le_bytes());
            raw.extend_from_slice(bytes);
            put(w, b"simg", &raw, false)?;
        }
    }
    Ok(())
}

/// What starts a painting in a project: its materials and how many pictures follow.
#[derive(Serialize, Deserialize)]
struct SkinHead {
    materials: Vec<crate::skin::MaterialSpec>,
    images: usize,
}

/// A chunk of a level's data: the level number, then the bytes.
fn put_level(w: &mut impl Write, tag: &[u8; 4], level: usize, bytes: &[u8]) -> Result<()> {
    let mut raw = Vec::with_capacity(4 + bytes.len());
    raw.extend_from_slice(&(level as u32).to_le_bytes());
    raw.extend_from_slice(bytes);
    put(w, tag, &raw, true)
}

#[derive(Serialize, Deserialize)]
struct Levels {
    current: usize,
    verts: Vec<usize>,
    #[serde(default)]
    simple: Vec<bool>,
}

fn write_levels(w: &mut impl Write, m: &Multires, step: &mut impl FnMut(usize)) -> Result<()> {
    let head = Levels { current: m.current, verts: m.levels.iter().map(|l| l.verts).collect(), simple: m.levels.iter().map(|l| l.rule == Rule::Simple).collect() };
    put(w, b"MRES", &serde_json::to_vec(&head)?, false)?;
    for (j, l) in m.levels.iter().enumerate() {
        if j > 0 {
            put_level(w, b"MPAR", j, bytemuck::cast_slice(&l.parent))?;
            step(l.parent.len() * 16);
        }
        if let Some(t) = &l.tris {
            put_level(w, b"MTRI", j, bytemuck::cast_slice(t))?;
            step(t.len() * 12);
        }
        if let Some(d) = &l.detail {
            put_level(w, b"MDET", j, bytemuck::cast_slice(d))?;
            step(d.len() * 12);
        }
        if let Some(k) = &l.mask {
            put_level(w, b"MMSK", j, bytemuck::cast_slice(k))?;
            step(k.len() * 4);
        }
        if let Some(c) = &l.colour {
            put_level(w, b"MCOL", j, bytemuck::cast_slice(c))?;
            step(c.len() * 8);
        }
        for d in &l.layers {
            // A sculpt layer's finer offsets: the level, the layer's id, then three numbers a point.
            let mut raw = Vec::with_capacity(4 + d.values.len() * 4);
            raw.extend_from_slice(&d.id.to_le_bytes());
            raw.extend_from_slice(bytemuck::cast_slice(&d.values));
            put_level(w, b"MLYR", j, &raw)?;
            step(d.values.len() * 4);
        }
        if let Some(h) = &l.hide {
            put_level(w, b"MHID", j, bytemuck::cast_slice(h))?;
            step(h.len() * 8);
        }
        if let Some(s) = &l.sets {
            put_level(w, b"MSET", j, bytemuck::cast_slice(s))?;
            step(s.len() * 2);
        }
        if let Some(k) = &l.made {
            put_level(w, b"mkid", j, bytemuck::cast_slice(k))?;
            step(k.len() * 4);
        }
    }
    Ok(())
}

/// The levels as they were read, before they are checked against the mesh.
#[derive(Default)]
struct LevelsRead {
    head: Option<Levels>,
    parent: Vec<Option<Vec<Parent>>>,
    tris: Vec<Option<Vec<[u32; 3]>>>,
    detail: Vec<Option<Vec<[f32; 3]>>>,
    mask: Vec<Option<Vec<f32>>>,
    colour: Vec<Option<Vec<[i16; 4]>>>,
    hide: Vec<Option<Vec<u64>>>,
    sets: Vec<Option<Vec<u16>>>,
    made: Vec<Option<Vec<u32>>>,
    layers: Vec<Vec<crate::multires::LayerDetail>>,
}

impl LevelsRead {
    fn head(&mut self, c: &Chunk) -> Result<()> {
        let head: Levels = serde_json::from_slice(&c.data).context("the subdivision levels are damaged")?;
        ensure!(!head.verts.is_empty() && head.verts.len() <= 32 && head.current < head.verts.len() && (head.simple.is_empty() || head.simple.len() == head.verts.len()), "the subdivision levels are damaged");
        let n = head.verts.len();
        self.parent = (0..n).map(|_| None).collect();
        self.tris = (0..n).map(|_| None).collect();
        self.detail = (0..n).map(|_| None).collect();
        self.mask = (0..n).map(|_| None).collect();
        self.colour = (0..n).map(|_| None).collect();
        self.hide = (0..n).map(|_| None).collect();
        self.sets = (0..n).map(|_| None).collect();
        self.made = (0..n).map(|_| None).collect();
        self.layers = (0..n).map(|_| Vec::new()).collect();
        self.head = Some(head);
        Ok(())
    }

    /// One chunk of level data. `count` says how many items a level with that many points should have (`None`: any whole number).
    fn level<T: bytemuck::Pod>(&mut self, c: &Chunk, count: impl Fn(usize) -> Option<usize>, slot: impl Fn(&mut LevelsRead) -> &mut Vec<Option<Vec<T>>>) -> Result<()> {
        ensure!(self.head.is_some() && c.data.len() >= 4, "the subdivision levels are damaged");
        let level = u32::from_le_bytes(c.data[..4].try_into().unwrap()) as usize;
        let verts = &self.head.as_ref().unwrap().verts;
        ensure!(level < verts.len(), "the subdivision levels are damaged");
        let size = std::mem::size_of::<T>();
        ensure!(count(verts[level]).map_or((c.data.len() - 4) % size == 0, |want| c.data.len() == 4 + want * size), "the subdivision levels are damaged");
        *slot(self).get_mut(level).unwrap() = Some(vec_from_bytes::<T>(&c.data[4..]));
        Ok(())
    }

    /// A sculpt layer's finer offsets for a level: its id, then three numbers a point.
    fn layer_detail(&mut self, c: &Chunk) -> Result<()> {
        ensure!(self.head.is_some() && c.data.len() >= 8, "the subdivision levels are damaged");
        let level = u32::from_le_bytes(c.data[..4].try_into().unwrap()) as usize;
        let id = u32::from_le_bytes(c.data[4..8].try_into().unwrap());
        let verts = &self.head.as_ref().unwrap().verts;
        ensure!(level < verts.len() && c.data.len() == 8 + verts[level] * 12, "the subdivision levels are damaged");
        self.layers[level].push(crate::multires::LayerDetail { id, values: Arc::new(vec_from_bytes::<f32>(&c.data[8..])) });
        Ok(())
    }

    fn into_multires(self, verts: usize, tris: usize) -> Result<Multires> {
        let head = self.head.context("the subdivision levels are damaged")?;
        let mut levels = Vec::new();
        let mut layer_details = self.layers.into_iter();
        let mut colours = self.colour.into_iter();
        for (j, (((((parent, t), (d, k)), h), sets), made)) in self.parent.into_iter().zip(self.tris).zip(self.detail.into_iter().zip(self.mask)).zip(self.hide).zip(self.sets).zip(self.made).enumerate() {
            levels.push(Level {
                verts: head.verts[j],
                rule: if head.simple.get(j) == Some(&true) && j > 0 { Rule::Simple } else { Rule::Loop },
                parent: Arc::new(parent.unwrap_or_default()),
                tris: if j == head.current { None } else { t.map(Arc::new) },
                detail: d.map(Arc::new),
                mask: k.map(Arc::new),
                colour: colours.next().flatten().map(Arc::new),
                hide: h.map(Arc::new),
                sets: sets.map(Arc::new),
                layers: layer_details.next().unwrap_or_default(),
                made: made.map(Arc::new),
            });
        }
        let m = Multires { current: head.current, levels };
        m.check(verts, tris)?;
        Ok(m)
    }
}

struct Chunk {
    tag: [u8; 4],
    data: Vec<u8>,
}

/// The next chunk, checked and unpacked. `limit` is the file's length, to refuse sizes it can't hold.
fn next_chunk(r: &mut impl Read, limit: u64) -> Result<Chunk> {
    let mut tag = [0u8; 4];
    r.read_exact(&mut tag).context("the file is cut short")?;
    chunk_after_tag(r, tag, limit)
}

/// The rest of a chunk whose tag has been read.
fn chunk_after_tag(r: &mut impl Read, tag: [u8; 4], limit: u64) -> Result<Chunk> {
    let mut h = [0u8; CHUNK_HEADER];
    r.read_exact(&mut h).context("the file is cut short")?;
    let codec = h[0];
    let stored_len = u64::from_le_bytes(h[4..12].try_into().unwrap());
    let raw_len = u64::from_le_bytes(h[12..20].try_into().unwrap());
    let crc = u32::from_le_bytes(h[20..24].try_into().unwrap());
    ensure!(stored_len <= limit, "the file is cut short or damaged");
    ensure!(codec == RAW && stored_len == raw_len || codec != RAW && raw_len <= stored_len.saturating_mul(255) + 64, "the file is damaged");
    let mut stored = vec![0u8; stored_len as usize];
    r.read_exact(&mut stored).context("the file is cut short")?;
    ensure!(crc32fast::hash(&stored) == crc, "part of the file ({}) is damaged", String::from_utf8_lossy(&tag));
    let data = match codec {
        RAW => stored,
        LZ4 => lz4_flex::block::decompress(&stored, raw_len as usize).context("part of the file didn't unpack")?,
        SHUFFLED_LZ4 => {
            let shuffled = lz4_flex::block::decompress(&stored, raw_len as usize).context("part of the file didn't unpack")?;
            unshuffle4(&shuffled)
        }
        other => bail!("the file uses a way of packing (number {other}) this Barro doesn't know"),
    };
    Ok(Chunk { tag, data })
}

fn start(r: &mut impl Read) -> Result<()> {
    let mut magic = [0u8; 8];
    r.read_exact(&mut magic).context("this isn't a Barro project")?;
    ensure!(magic == MAGIC, "this isn't a Barro project");
    let mut v = [0u8; 4];
    r.read_exact(&mut v)?;
    let version = u32::from_le_bytes(v);
    ensure!(version != 0, "this isn't a Barro project");
    ensure!(version <= VERSION, "this project was saved by a newer Barro (file version {version}, this one reads up to {VERSION}); update Barro to open it");
    Ok(())
}

fn parse_head(c: &Chunk) -> Result<Head> {
    ensure!(&c.tag == b"HEAD", "the project's first part is missing");
    serde_json::from_slice(&c.data).context("the project's description is damaged")
}

/// Reads only the description, so a list of projects doesn't load their meshes.
pub fn summary(path: &Path) -> Result<Summary> {
    let file = File::open(path)?;
    let limit = file.metadata()?.len();
    let mut r = BufReader::new(file);
    start(&mut r)?;
    let head = parse_head(&next_chunk(&mut r, limit)?)?;
    Ok(Summary { name: head.name, saved: head.saved, verts: head.verts, tris: head.tris, origin: head.origin })
}

/// One object as its chunks arrive, before it's checked and made into a [`Scene`].
struct ObjectRead {
    name: String,
    props: Props,
    n: usize,
    tn: usize,
    pos: Option<Vec<Vec3>>,
    tris: Option<Vec<[u32; 3]>>,
    layers: Vec<Layer>,
    colour: Vec<u32>,
    hidden: Vec<u64>,
    sets: Vec<u16>,
    pairs: Vec<u32>,
    levels: LevelsRead,
    /// A painting's parts as they arrive (`skin`, `suvs`, `smat`, `simg`).
    skin: Option<SkinHead>,
    uvs: Vec<[f32; 2]>,
    mats: Vec<u8>,
    images: Vec<(u32, Arc<Vec<u8>>)>,
    /// The lines' JSON as it came (`lins`).
    lines: Vec<u8>,
}

impl ObjectRead {
    fn new(name: String, props: Props, verts: u64, tris: u64) -> Result<ObjectRead> {
        ensure!(verts <= u32::MAX as u64 && tris <= u32::MAX as u64, "the project is larger than Barro can hold");
        Ok(ObjectRead { name, props, n: verts as usize, tn: tris as usize, pos: None, tris: None, layers: Vec::new(), colour: Vec::new(), hidden: Vec::new(), sets: Vec::new(), pairs: Vec::new(), levels: LevelsRead::default(), skin: None, uvs: Vec::new(), mats: Vec::new(), images: Vec::new(), lines: Vec::new() })
    }

    /// Takes the chunk if it's one of an object's. `false` when it isn't (the caller decides what it is).
    fn chunk(&mut self, c: &Chunk) -> Result<bool> {
        let (n, tn) = (self.n, self.tn);
        match &c.tag {
            b"VERT" => {
                ensure!(c.data.len() == n * 12, "the points don't match the project's description");
                self.pos = Some(vec_from_bytes::<Vec3>(&c.data));
            }
            b"TRIS" => {
                ensure!(c.data.len() == tn * 12, "the triangles don't match the project's description");
                self.tris = Some(vec_from_bytes::<[u32; 3]>(&c.data));
            }
            b"VLYR" => {
                ensure!(c.data.len() >= 4, "a layer is damaged");
                let name_len = u16::from_le_bytes([c.data[0], c.data[1]]) as usize;
                let values_at = (2 + name_len).next_multiple_of(4);
                ensure!(c.data.len() == values_at + n * 4, "a layer doesn't match the mesh");
                let name = String::from_utf8_lossy(&c.data[2..2 + name_len]).into_owned();
                self.layers.push(Layer { name, values: vec_from_bytes::<f32>(&c.data[values_at..]) });
            }
            b"MRES" => self.levels.head(c)?,
            b"MPAR" => self.levels.level(c, |v| Some(v), |l| &mut l.parent)?,
            b"MTRI" => self.levels.level(c, |_| None, |l| &mut l.tris)?,
            b"MDET" => self.levels.level(c, |v| Some(v), |l| &mut l.detail)?,
            b"MMSK" => self.levels.level(c, |v| Some(v), |l| &mut l.mask)?,
            b"MCOL" => self.levels.level(c, |v| Some(v), |l| &mut l.colour)?,
            b"MLYR" => self.levels.layer_detail(c)?,
            b"MHID" => self.levels.level(c, |_| None, |l| &mut l.hide)?,
            b"MSET" => self.levels.level(c, |_| None, |l| &mut l.sets)?,
            b"mkid" => self.levels.level(c, |_| None, |l| &mut l.made)?,
            b"FSET" => {
                ensure!(c.data.len() == tn * 2, "the face sets don't match the project's description");
                self.sets = vec_from_bytes::<u16>(&c.data);
            }
            // A pairing that doesn't fit is left off (the model opens as triangles) rather than refuse the project.
            b"qpar" => {
                if c.data.len() == tn * 4 {
                    self.pairs = vec_from_bytes::<u32>(&c.data);
                }
            }
            b"VCOL" => {
                ensure!(c.data.len() == n * 4, "the colour doesn't match the project's description");
                self.colour = vec_from_bytes::<u32>(&c.data);
            }
            b"lins" => self.lines = c.data.clone(),
            b"skin" => self.skin = Some(serde_json::from_slice(&c.data).context("the painting's description is damaged")?),
            b"suvs" => {
                ensure!(c.data.len() == tn * 3 * 8, "the painting's UVs don't match the project's description");
                self.uvs = vec_from_bytes::<[f32; 2]>(&c.data);
            }
            b"smat" => {
                ensure!(c.data.len() == tn, "the painting's materials don't match the project's description");
                self.mats = c.data.clone();
            }
            b"simg" => {
                ensure!(c.data.len() > 4 && self.images.len() < crate::skin::MAX_MATERIALS * 4, "a picture of the painting is damaged");
                self.images.push((u32::from_le_bytes(c.data[..4].try_into()?), Arc::new(c.data[4..].to_vec())));
            }
            b"HIDE" => {
                ensure!(c.data.len() == crate::hide::words_for(tn) * 8, "the hidden triangles don't match the project's description");
                self.hidden = vec_from_bytes::<u64>(&c.data);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn finish(self) -> Result<Scene> {
        let (n, tn) = (self.n, self.tn);
        let (Some(pos), Some(tris)) = (self.pos, self.tris) else { bail!("the project has no mesh in it") };
        ensure!(pos.iter().all(|p| p.is_finite()), "the project has points that aren't numbers");
        ensure!(tris.iter().all(|t| t.iter().all(|&i| (i as usize) < n)), "a triangle points outside the mesh");
        let pairs = if crate::retopo::is_pairing(&tris, &self.pairs) { self.pairs } else { Vec::new() };
        let tris = Arc::new(tris);
        let multires = if self.levels.head.is_some() { Some(Arc::new(self.levels.into_multires(n, tn).context("the project's subdivision levels are damaged")?)) } else { None };
        // A painting that doesn't add up is left off (the model opens as clay) rather than refuse the project.
        let painting = self.skin.filter(|h| self.uvs.len() == tn * 3 && h.images == self.images.len() && !h.materials.is_empty()).and_then(|h| {
            let mut images: Vec<Option<Arc<Vec<u8>>>> = vec![None; h.images];
            for (k, bytes) in self.images {
                *images.get_mut(k as usize)? = Some(bytes);
            }
            let images: Vec<Arc<Vec<u8>>> = images.into_iter().collect::<Option<_>>()?;
            Some(crate::skin::Painting { uv: Arc::new(self.uvs), mat: Arc::new(self.mats), source: Arc::new(crate::skin::Source { materials: h.materials, images }) })
        });
        Ok(Scene { name: self.name, pos, tris, layers: self.layers, colour: Arc::new(self.colour), multires, hidden: Arc::new(self.hidden), sets: Arc::new(self.sets), pairs: Arc::new(pairs), props: self.props, painting, lines: Arc::new(crate::lines::from_json(&self.lines, n)), ..Scene::default() })
    }
}

/// What the recent-files list shows of a project: its description, and the picture saved with it if it has one. Reads only the
/// start of the file (the picture sits straight after the description), so it is quick however big the mesh is.
pub struct Glance {
    pub summary: Summary,
    pub thumb: Option<Vec<u8>>,
}

pub fn glance(path: &Path) -> Result<Glance> {
    let file = File::open(path)?;
    let limit = file.metadata()?.len();
    let mut r = BufReader::new(file);
    start(&mut r)?;
    let head = parse_head(&next_chunk(&mut r, limit)?)?;
    let summary = Summary { name: head.name, saved: head.saved, verts: head.verts, tris: head.tris, origin: head.origin };
    let mut tag = [0u8; 4];
    let thumb = match r.read_exact(&mut tag) {
        Ok(()) if &tag == b"thmb" => Some(chunk_after_tag(&mut r, tag, limit)?.data),
        _ => None,
    };
    Ok(Glance { summary, thumb })
}

pub fn read(path: &Path, progress: &Progress) -> Result<Scene> {
    let file = File::open(path)?;
    let limit = file.metadata()?.len();
    let mut r = BufReader::with_capacity(1 << 20, file);
    start(&mut r)?;
    let head = parse_head(&next_chunk(&mut r, limit)?)?;
    let mut current = ObjectRead::new(head.name.clone(), head.props.clone(), head.verts, head.tris)?;
    // The objects after the first, each finished when the next begins.
    let mut done: Vec<Scene> = Vec::new();
    let mut pictures: Vec<(u32, Arc<Vec<u8>>)> = Vec::new();
    let (mut skin_words, mut skin_rest): (Vec<u32>, Vec<Vec3>) = (Vec::new(), Vec::new());
    let (mut skin_sculpted, mut skin_painted): (Vec<u64>, Vec<u64>) = (Vec::new(), Vec::new());
    let mut finished = false;
    let mut read_bytes = 0f32;
    let total = limit.max(1) as f32;
    while !finished {
        let c = next_chunk(&mut r, limit)?;
        read_bytes += (c.data.len() + CHUNK_HEADER + 4) as f32;
        progress.set(read_bytes / total * 0.9);
        if current.chunk(&c)? {
            continue;
        }
        match &c.tag {
            b"OBJT" => {
                let oh: ObjectHead = serde_json::from_slice(&c.data).context("an object's description is damaged")?;
                let next = ObjectRead::new(oh.name, oh.props, oh.verts, oh.tris)?;
                done.push(std::mem::replace(&mut current, next).finish()?);
            }
            b"rpic" => {
                // A reference picture saved inside the project: its number, then its file's bytes.
                if c.data.len() > 4 && pictures.len() < crate::refpics::MAX_PICTURES {
                    pictures.push((u32::from_le_bytes(c.data[..4].try_into()?), Arc::new(c.data[4..].to_vec())));
                }
            }
            b"skns" if c.data.len() >= 4 => {
                let n = u32::from_le_bytes(c.data[..4].try_into()?) as usize;
                if c.data.len() == 4 + n * 8 {
                    skin_words = vec_from_bytes::<u32>(&c.data[4..]);
                }
            }
            b"skrs" if c.data.len() >= 4 => {
                let n = u32::from_le_bytes(c.data[..4].try_into()?) as usize;
                if c.data.len() == 4 + n * 12 {
                    skin_rest = vec_from_bytes::<Vec3>(&c.data[4..]);
                }
            }
            b"sksc" if c.data.len() >= 4 => {
                let n = u32::from_le_bytes(c.data[..4].try_into()?) as usize;
                if c.data.len() == 4 + n * 8 {
                    skin_sculpted = vec_from_bytes::<u64>(&c.data[4..]);
                }
            }
            b"skpt" if c.data.len() >= 4 => {
                let n = u32::from_le_bytes(c.data[..4].try_into()?) as usize;
                if c.data.len() == 4 + n * 8 {
                    skin_painted = vec_from_bytes::<u64>(&c.data[4..]);
                }
            }
            b"FEND" => finished = true,
            tag if tag[0].is_ascii_lowercase() => {}
            tag => bail!("this project has a part ({}) from a newer Barro, and opening it here could lose work; update Barro to open it", String::from_utf8_lossy(tag)),
        }
    }
    done.push(current.finish()?);
    let mut first = done.remove(0);
    ensure!(done.len() < 4096, "the project has more objects than Barro can hold");
    first.view = head.view;
    first.settings = head.settings;
    first.origin = head.origin;
    first.active = head.active.min(done.len());
    first.folders = head.folders;
    first.skeleton = head.skeleton;
    // The skin only goes with joints, and the points it has must be the owner's (checked again where it is taken up).
    if let Some(k) = first.skeleton.as_mut().filter(|_| !skin_words.is_empty()) {
        k.skin = Some(Arc::new(crate::skeleton::SkinStore { skin: Arc::new(crate::pose::Skin { words: skin_words }), rest: Arc::new(skin_rest), sculpted: Arc::new(skin_sculpted), painted: Arc::new(skin_painted) }));
    }
    first.more = done;
    first.pictures = pictures;
    Ok(first)
}

/// Copies bytes into a vector of plain values (the bytes needn't be aligned).
fn vec_from_bytes<T: bytemuck::Pod>(bytes: &[u8]) -> Vec<T> {
    let mut v = vec![T::zeroed(); bytes.len() / std::mem::size_of::<T>()];
    bytemuck::cast_slice_mut::<T, u8>(&mut v).copy_from_slice(bytes);
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::tests::{sample, temp_dir};

    fn round_trip(scene: &Scene) -> Scene {
        let dir = temp_dir("barro-rt");
        let path = dir.join("a.barro");
        crate::io::save(&path, scene, false, &Progress::default()).unwrap();
        let back = read(&path, &Progress::default()).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        back
    }

    #[test]
    fn lines_drawn_on_objects_come_back_with_their_objects_and_an_older_reader_would_skip_the_chunk() {
        use crate::lines::{Line, Purpose, edge_path};
        let net = crate::mesh::SculptMesh::icosphere(3, 1.5);
        let first = vec![Line::new(Purpose::Guide, edge_path(&net, 0, 100).unwrap(), &net), Line::new(Purpose::Seam, edge_path(&net, 5, 77).unwrap(), &net)];
        let second = vec![Line::new(Purpose::Seam, edge_path(&net, 9, 150).unwrap(), &net)];
        let mut scene = sample();
        scene.lines = Arc::new(first.clone());
        scene.more = vec![Scene { name: "second".into(), lines: Arc::new(second.clone()), ..sample() }];
        let back = round_trip(&scene);
        assert_eq!(*back.lines, first, "the first object's lines");
        assert_eq!(*back.more[0].lines, second, "the second object's own lines");
        // Nothing drawn, nothing written; a drawing is a chunk with a small-letter tag and costs the file no new version.
        let (dir, path) = (temp_dir("barro-lines"), "l.barro");
        crate::io::save(&dir.join(path), &scene, false, &Progress::default()).unwrap();
        let with = std::fs::read(dir.join(path)).unwrap();
        let bare = Scene { lines: Arc::default(), more: vec![Scene { lines: Arc::default(), ..scene.more[0].clone() }], ..scene.clone() };
        crate::io::save(&dir.join(path), &bare, false, &Progress::default()).unwrap();
        let without = std::fs::read(dir.join(path)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(with.windows(4).any(|w| w == b"lins") && !without.windows(4).any(|w| w == b"lins"));
        assert_eq!(with[8..12], without[8..12], "the version is the mesh's, not the lines'");
        assert!(round_trip(&bare).lines.is_empty());
        // Lines that don't fit the points are left out rather than refusing the project.
        let mut odd = scene.clone();
        odd.lines = Arc::new(vec![Line { purpose: Purpose::Seam, pts: vec![0, 1, 99_999], at: vec![[0.0; 3]; 3] }, first[0].clone()]);
        assert_eq!(*round_trip(&odd).lines, vec![first[0].clone()]);
    }

    #[test]
    fn a_painting_saved_with_a_project_comes_back_whole_and_an_older_reader_would_skip_its_chunks() {
        use crate::skin::{MaterialSpec, Painting, Source};
        let scene = sample();
        let n = scene.tris.len();
        let uv: Vec<[f32; 2]> = (0..n * 3).map(|i| [i as f32 * 0.01, 1.0 - i as f32 * 0.01]).collect();
        let source = Source {
            materials: vec![MaterialSpec { base: Some(0), normal: Some(1), rough: 0.4, ..Default::default() }, MaterialSpec::default()],
            images: vec![Arc::new(crate::skin::tests::flat_png(2, 2, [9, 8, 7, 255])), Arc::new(crate::skin::tests::flat_png(4, 4, [128, 128, 255, 255]))],
        };
        let painting = Painting { uv: Arc::new(uv), mat: Arc::new((0..n).map(|t| (t % 2) as u8).collect()), source: Arc::new(source) };
        let painted = Scene { painting: Some(painting.clone()), ..scene.clone() };
        let back = round_trip(&painted);
        assert_eq!(back.painting, Some(painting));
        assert!(round_trip(&scene).painting.is_none());
        // It is its own version, and the chunks have small-letter tags.
        let (dir, path) = (temp_dir("barro-paint"), "p.barro");
        crate::io::save(&dir.join(path), &painted, false, &Progress::default()).unwrap();
        let bytes = std::fs::read(dir.join(path)).unwrap();
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 12);
        for tag in [b"skin", b"suvs", b"smat", b"simg"] {
            assert!(bytes.windows(4).any(|w| w == tag), "{}", String::from_utf8_lossy(tag));
        }
        std::fs::remove_dir_all(&dir).unwrap();
        // A painting that doesn't fit the triangles isn't saved at all.
        let mut short = painted.clone();
        short.painting.as_mut().unwrap().uv = Arc::new(vec![[0.0; 2]; 3]);
        assert!(crate::io::save(&std::env::temp_dir().join("never.barro"), &short, false, &Progress::default()).is_err());
    }

    #[test]
    fn a_picture_saved_with_a_project_is_read_from_the_start_of_the_file_and_an_older_reader_would_skip_it() {
        let dir = std::env::temp_dir().join(format!("barro-thmb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (w, h) = (64u32, 48u32);
        let rgba: Vec<u8> = (0..w * h * 4).map(|i| (i / 3) as u8).collect();
        let png = crate::io::png::encode(w, h, &rgba).unwrap();
        let scene = Scene { thumb: Some(Arc::new(png.clone())), ..sample() };
        let (with, without) = (dir.join("with.barro"), dir.join("without.barro"));
        crate::io::save(&with, &scene, false, &Progress::default()).unwrap();
        crate::io::save(&without, &Scene { thumb: None, ..scene.clone() }, false, &Progress::default()).unwrap();
        let g = glance(&with).unwrap();
        assert_eq!((g.summary.name.as_str(), g.summary.tris), ("ball", scene.tris.len() as u64));
        assert_eq!(g.thumb.as_deref(), Some(&png[..]));
        assert_eq!(crate::io::png::decode(&g.thumb.unwrap(), 512).unwrap(), (w, h, rgba));
        assert!(glance(&without).unwrap().thumb.is_none());
        // The mesh opens as before, with or without the picture, and the version is the one the mesh needs.
        let (a, b) = (read(&with, &Progress::default()).unwrap(), read(&without, &Progress::default()).unwrap());
        assert_eq!((a.pos, a.layers[0].values.clone()), (b.pos, b.layers[0].values.clone()));
        assert_eq!(std::fs::read(&with).unwrap()[8..12], std::fs::read(&without).unwrap()[8..12]);
        assert!(std::fs::metadata(&with).unwrap().len() > std::fs::metadata(&without).unwrap().len());
        // A file that is not a project, or is cut short, is an error and not a panic.
        std::fs::write(dir.join("junk.barro"), b"nothing").unwrap();
        assert!(glance(&dir.join("junk.barro")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_project_comes_back_as_it_was_saved() {
        let scene = sample();
        let back = round_trip(&scene);
        assert_eq!(back.name, "ball");
        assert_eq!(back.pos, scene.pos);
        assert_eq!(back.tris, scene.tris);
        assert_eq!(back.layers.len(), 1);
        assert_eq!(back.layers[0].name, "mask");
        assert_eq!(back.layers[0].values, scene.layers[0].values);
        assert_eq!(back.view, scene.view);
        assert_eq!(back.settings, scene.settings);
    }

    /// A second object, smaller and with its own mask, hidden triangles and face sets.
    fn second() -> Scene {
        let m = crate::mesh::SculptMesh::icosphere(2, 0.5);
        let mut sets = vec![0u16; m.tris.len()];
        sets[3] = 2;
        let mut hidden = vec![0u64; crate::hide::words_for(m.tris.len())];
        hidden[0] = 0b101;
        Scene {
            name: "hat".into(),
            pos: m.pos.iter().map(|p| *p + Vec3::new(0.0, 2.0, 0.0)).collect(),
            tris: m.tris.clone(),
            layers: vec![Layer { name: "mask".into(), values: vec![1.0; m.pos.len()] }],
            hidden: Arc::new(hidden),
            sets: Arc::new(sets),
            props: Props { visible: false, locked: true, ghost: true, ..Props::default() },
            ..Scene::default()
        }
    }

    #[test]
    fn several_objects_come_back_each_with_its_own_parts() {
        let mut scene = sample();
        scene.props = Props { name: "body".into(), locked: true, ..Props::default() };
        scene.more = vec![second()];
        scene.active = 1;
        let back = round_trip(&scene);
        assert_eq!((back.name.as_str(), back.props.name.as_str(), back.active), ("ball", "body", 1));
        assert!(back.props.locked && back.props.visible && !back.props.ghost);
        assert_eq!(back.pos, scene.pos);
        assert_eq!(back.layers[0].values, scene.layers[0].values);
        assert_eq!(back.more.len(), 1);
        let (a, b) = (&back.more[0], &scene.more[0]);
        assert_eq!(a.name, "hat");
        assert_eq!((a.pos.len(), a.tris.len()), (b.pos.len(), b.tris.len()));
        assert_eq!(a.pos, b.pos);
        assert_eq!(a.layers[0].values, b.layers[0].values);
        assert_eq!(a.hidden, b.hidden);
        assert_eq!(a.sets, b.sets);
        assert_eq!(a.props, b.props, "an object's eye, lock and ghost are kept");
        assert!(back.hidden.is_empty() && back.sets.is_empty(), "the first object's parts aren't mixed with the second's");
    }

    #[test]
    fn more_than_one_object_is_version_six_and_a_plain_file_stays_version_one() {
        let version = |s: &Scene| {
            let mut b = Vec::new();
            write(&mut b, s, &Progress::default()).unwrap();
            u32::from_le_bytes(b[8..12].try_into().unwrap())
        };
        let mut scene = sample();
        assert_eq!(version(&scene), 1);
        scene.more = vec![second()];
        assert_eq!(version(&scene), 6);
        // The version is what the parts need: the second object's face sets would make a single file version 5.
        assert_eq!(version(&second()), 5);
    }

    #[test]
    fn a_skeleton_is_version_nine_and_comes_back_with_its_joints() {
        let version = |s: &Scene| {
            let mut b = Vec::new();
            write(&mut b, s, &Progress::default()).unwrap();
            u32::from_le_bytes(b[8..12].try_into().unwrap())
        };
        let mut scene = sample();
        assert_eq!(version(&scene), 1, "a project without one stays as old as its mesh needs");
        let mut k = crate::skeleton::Skeleton::default();
        let r = k.add(Vec3::ZERO, None, 0.01).unwrap();
        k.add(Vec3::new(0.5, 0.2, 0.0), Some(r), 0.01);
        scene.skeleton = Some(k.props(0));
        assert_eq!(version(&scene), 9);
        let back = round_trip(&scene);
        assert_eq!(back.skeleton, scene.skeleton);
        assert_eq!(crate::skeleton::Skeleton::from_props(back.skeleton.as_ref().unwrap()).joints.len(), 3);
    }

    #[test]
    fn a_posed_skeleton_comes_back_with_its_names_its_rest_and_its_skin() {
        use crate::skeleton::{SkinStore, Skeleton};
        let mut scene = sample();
        let mut k = Skeleton::default();
        let r = k.add(Vec3::ZERO, None, 0.01).unwrap();
        let a = k.add(Vec3::new(0.5, 0.2, 0.0), Some(r), 0.01).unwrap();
        k.rename(a, "upper arm.L");
        k.set_roll(a, 0.7);
        k.set_rest();
        k.apply_turn(r, glam::Quat::from_rotation_z(0.6));
        let n = scene.pos.len();
        let words: Vec<u32> = (0..n * 2).map(|i| (i as u32).wrapping_mul(2654435761)).collect();
        let rest: Vec<Vec3> = (0..n).map(|i| Vec3::new(i as f32, 1.0, 2.0)).collect();
        let mut props = k.props(0);
        props.skin = Some(Arc::new(SkinStore { skin: Arc::new(crate::pose::Skin { words: words.clone() }), rest: Arc::new(rest.clone()), sculpted: Arc::new(vec![0b101, 7]), painted: Arc::new(vec![6]) }));
        scene.skeleton = Some(props);
        let back = round_trip(&scene);
        let got = back.skeleton.as_ref().unwrap();
        let store = got.skin.as_ref().expect("the skin came back");
        assert_eq!(store.skin.words, words);
        assert_eq!(*store.rest, rest);
        assert_eq!(*store.sculpted, vec![0b101, 7], "which points were sculpted since comes back");
        assert_eq!(*store.painted, vec![6], "and which were painted");
        let again = Skeleton::from_props(got);
        assert_eq!(again.auto_name(a), "upper arm.L");
        assert_eq!(again.auto_name(k.joints[a].twin.unwrap()), "upper arm.R");
        assert!((again.joints[a].roll - 0.7).abs() < 1e-6);
        assert_eq!(again.joints[a].rest, Vec3::new(0.5, 0.2, 0.0), "the rest is where it stood before the pose");
        assert!(again.posed(), "and it is still posed");
        assert!((again.joints[a].pos - k.joints[a].pos).length() < 1e-6);
    }

    #[test]
    fn folders_are_version_eight_and_come_back_with_their_objects() {
        let version = |s: &Scene| {
            let mut b = Vec::new();
            write(&mut b, s, &Progress::default()).unwrap();
            u32::from_le_bytes(b[8..12].try_into().unwrap())
        };
        let mut scene = sample();
        scene.more = vec![second()];
        assert_eq!(version(&scene), 6, "objects without folders stay version 6, so an older Barro still opens them");
        scene.folders = vec![FolderProps { name: "Hats".into(), open: false, visible: false, locked: true, ..FolderProps::default() }];
        scene.more[0].props.folder = Some(0);
        assert_eq!(version(&scene), 8);
        let back = round_trip(&scene);
        assert_eq!(back.folders, scene.folders);
        assert_eq!((back.props.folder, back.more[0].props.folder), (None, Some(0)));
        assert!(back.more[0].props.locked && !back.more[0].props.visible, "its own switches are kept beside its folder's");
        // A folder inside another, or a ghosted one, says version 11.
        scene.folders.push(FolderProps { name: "Top hats".into(), parent: Some(0), ghost: true, ..FolderProps::default() });
        assert_eq!(version(&scene), 11);
        let back = round_trip(&scene);
        assert_eq!(back.folders, scene.folders, "a folder's place inside another and its ghost are kept");
        scene.folders.pop();
        assert_eq!(version(&scene), 8, "flat folders stay version 8, so an older Barro still opens them");
        // A project from the version before has no folders, and its objects are in none.
        let plain = round_trip(&{
            let mut s = sample();
            s.more = vec![second()];
            s
        });
        assert!(plain.folders.is_empty() && plain.more[0].props.folder.is_none());
    }

    #[test]
    fn reference_pictures_come_back_with_the_file_and_say_version_ten() {
        let mut scene = sample();
        let png = crate::io::png::encode(2, 2, &[255; 16]).unwrap();
        assert_eq!(read_bytes(&written_scene(&scene)).unwrap().pictures.len(), 0);
        scene.settings = serde_json::json!({ "refs": { "inside": true, "pictures": [{ "id": 4, "name": "front", "inside": true, "place": null }] } });
        scene.pictures = vec![(4, Arc::new(png.clone()))];
        let bytes = written_scene(&scene);
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 10, "a project with pictures is version 10");
        let back = read_bytes(&bytes).unwrap();
        assert_eq!(back.pictures.len(), 1);
        assert_eq!((back.pictures[0].0, &*back.pictures[0].1), (4, &png));
        assert_eq!(back.settings["refs"]["pictures"][0]["name"], "front");
        // Without them it stays at the version its mesh needs, and a reader that doesn't know the chunk skips it (its tag is lower case).
        let plain = written_scene(&sample());
        assert!(u32::from_le_bytes(plain[8..12].try_into().unwrap()) < 10);
        assert!(bytes.windows(4).any(|w| w == b"rpic") && !plain.windows(4).any(|w| w == b"rpic"));
    }

    fn written_scene(scene: &Scene) -> Vec<u8> {
        let mut bytes = Vec::new();
        write(&mut bytes, scene, &Progress::default()).unwrap();
        bytes
    }

    #[test]
    fn a_project_from_before_objects_opens_as_one_object() {
        // A HEAD as the versions before objects wrote it: no props, no active.
        let old = r#"{"app":"Barro 0.1","saved":1,"name":"old","verts":4,"tris":2}"#;
        let head: Head = serde_json::from_str(old).unwrap();
        assert_eq!(head.props, Props::default());
        assert_eq!(head.active, 0);
        assert!(head.props.visible && !head.props.locked && !head.props.ghost);
        let back = round_trip(&sample());
        assert!(back.more.is_empty());
        assert_eq!(back.props, Props::default());
    }

    #[test]
    fn a_cut_short_second_object_is_refused() {
        let mut scene = sample();
        scene.more = vec![second()];
        let mut bytes = Vec::new();
        write(&mut bytes, &scene, &Progress::default()).unwrap();
        // Drop the file's last 200 bytes: the second object and the end are damaged.
        bytes.truncate(bytes.len() - 200);
        assert!(read_bytes(&bytes).is_err());
    }

    /// A model with three levels, stepped down to the middle one, with detail above it and a mask on it.
    fn levelled() -> (Scene, crate::mesh::SculptMesh) {
        use crate::multires::{Source, lower, subdivide};
        let say = |_: f32| {};
        let m = crate::mesh::SculptMesh::icosphere(2, 1.0);
        let mask: Vec<f32> = m.pos.iter().map(|p| if p.x > 0.0 { 0.75 } else { 0.0 }).collect();
        fn src<'a>(m: &'a crate::mesh::SculptMesh, mask: &'a [f32]) -> Source<'a> {
            Source { pos: &m.pos, tris: &m.tris, adj: &m.adj, mask, colour: &[], hidden: m.hide.bits(), sets: m.sets.ids(), multi: m.multi.as_ref() }
        }
        let one = subdivide(&src(&m, &mask), &say).unwrap();
        let mut two = subdivide(&src(&one, one.mask.values()), &say).unwrap();
        let bumpy: Vec<Vec3> = two.pos.iter().map(|p| *p * (1.0 + 0.02 * (p.x * 9.0).sin())).collect();
        two.set_positions(bumpy);
        let mid = lower(&src(&two, two.mask.values()), &say).unwrap();
        let scene = Scene {
            name: "levels".into(),
            pos: mid.pos.clone(),
            tris: mid.tris.clone(),
            layers: mid.mask.to_layers(),
            multires: mid.multi.clone(),
            ..Scene::default()
        };
        (scene, mid)
    }

    /// Paint on the screen level and finer paint above it come back with the file, as version 13, and the level above steps up to the same colours.
    #[test]
    fn painted_colour_comes_back_with_the_file_across_levels_and_says_version_thirteen() {
        use crate::multires::{Source, lower, raise, subdivide};
        let say = |_: f32| {};
        fn src<'a>(m: &'a crate::mesh::SculptMesh) -> Source<'a> {
            Source { pos: &m.pos, tris: &m.tris, adj: &m.adj, mask: m.mask.values(), colour: m.colour.values(), hidden: m.hide.bits(), sets: m.sets.ids(), multi: m.multi.as_ref() }
        }
        let mut m = crate::mesh::SculptMesh::icosphere(2, 1.0);
        let base: Vec<u32> = m.pos.iter().map(|p| if p.x > 0.0 { crate::colour::pack([200, 60, 50, 255]) } else { crate::colour::BARE }).collect();
        m.colour.install(base);
        let mut two = subdivide(&src(&m), &say).unwrap();
        assert!(!two.colour.is_empty(), "subdividing carries the paint up");
        // Finer paint up top: a stripe the level below can't hold.
        for (v, p) in two.pos.clone().iter().enumerate() {
            if (p.y * 12.0).sin() > 0.5 {
                two.colour.set(v, crate::colour::pack([20, 90, 220, 180]));
            }
        }
        let top = two.colour.values().to_vec();
        let mid = lower(&src(&two), &say).unwrap();
        assert!(mid.multi.as_ref().unwrap().levels[1].colour.is_some());
        let scene = Scene { name: "paint".into(), pos: mid.pos.clone(), tris: mid.tris.clone(), colour: mid.colour.shared().clone(), multires: mid.multi.clone(), ..Scene::default() };
        let mut bytes = Vec::new();
        write(&mut bytes, &scene, &Progress::default()).unwrap();
        assert_eq!(&bytes[8..12], &13u32.to_le_bytes());
        let back = round_trip(&scene);
        assert_eq!(back.colour, scene.colour);
        let mut opened = crate::mesh::SculptMesh::from_paged(back.pos, (*back.tris).clone());
        opened.multi = back.multires;
        opened.colour.install_shared(back.colour);
        assert_eq!(raise(&src(&opened), &say).unwrap().colour.values(), &top[..], "stepping up gives the fine paint back exactly");
        // Bare clay saves no colour at all.
        assert!(round_trip(&sample()).colour.is_empty());
    }

    /// A sculpt layer's finer offsets above the level on screen are written with the levels and read back by the layer's id.
    #[test]
    fn a_sculpt_layers_detail_in_the_levels_comes_back() {
        let (mut scene, _) = levelled();
        let mut multi = (**scene.multires.as_ref().unwrap()).clone();
        let n = multi.levels[2].verts;
        multi.levels[2].layers = vec![crate::multires::LayerDetail { id: 7, values: Arc::new((0..n * 3).map(|i| i as f32 * 0.001).collect()) }];
        multi.check(scene.pos.len(), scene.tris.len()).unwrap();
        scene.multires = Some(Arc::new(multi));
        let dir = temp_dir("barro-layer-levels");
        let path = dir.join("l.barro");
        crate::io::save(&path, &scene, false, &Progress::default()).unwrap();
        let back = read(&path, &Progress::default()).unwrap();
        let d = &back.multires.as_ref().unwrap().levels[2].layers;
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].id, 7);
        assert_eq!(d[0].values.len(), n * 3);
        assert_eq!(d[0].values[5], 5.0 * 0.001);
        assert!(back.multires.as_ref().unwrap().levels[1].layers.is_empty());
    }

    #[test]
    fn subdivision_levels_come_back_with_their_detail_and_say_version_two() {
        let (scene, mid) = levelled();
        let top = scene.multires.as_ref().unwrap();
        assert_eq!((top.current, top.top()), (1, 2));
        assert!(top.levels[1].made.is_some() && top.levels[2].made.is_some());
        let mut bytes = Vec::new();
        write(&mut bytes, &scene, &Progress::default()).unwrap();
        assert_eq!(&bytes[8..12], &2u32.to_le_bytes());
        let dir = temp_dir("barro-levels");
        let path = dir.join("l.barro");
        crate::io::save(&path, &scene, false, &Progress::default()).unwrap();
        let back = read(&path, &Progress::default()).unwrap();
        let (a, b) = (scene.multires.as_ref().unwrap(), back.multires.as_ref().unwrap());
        assert_eq!((a.current, a.levels.len()), (b.current, b.levels.len()));
        for (x, y) in a.levels.iter().zip(&b.levels) {
            assert_eq!((x.verts, &*x.parent, x.tris.as_deref(), x.detail.as_deref(), x.mask.as_deref(), x.made.as_deref()), (y.verts, &*y.parent, y.tris.as_deref(), y.detail.as_deref(), y.mask.as_deref(), y.made.as_deref()));
        }
        // And what opens steps up to where the saved one would.
        let mut opened = crate::mesh::SculptMesh::from_paged(back.pos, (*back.tris).clone());
        opened.multi = back.multires;
        opened.mask = crate::mask::Mask::from_layers(back.layers, opened.pos.len());
        let up = |m: &crate::mesh::SculptMesh| crate::multires::raise(&crate::multires::Source { pos: &m.pos, tris: &m.tris, adj: &m.adj, mask: m.mask.values(), colour: &[], hidden: m.hide.bits(), sets: m.sets.ids(), multi: m.multi.as_ref() }, &|_| {}).unwrap();
        let (x, y) = (up(&opened), up(&mid));
        assert_eq!(x.pos, y.pos);
        assert_eq!(x.mask.values(), y.mask.values());
        // A plain project stays version 1, so an older Barro still opens it.
        let mut plain = Vec::new();
        write(&mut plain, &sample(), &Progress::default()).unwrap();
        assert_eq!(&plain[8..12], &1u32.to_le_bytes());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn hidden_triangles_come_back_with_the_file_across_levels_and_say_version_three() {
        use crate::multires::{Source, lower, raise, subdivide};
        let say = |_: f32| {};
        fn src(m: &crate::mesh::SculptMesh) -> Source<'_> {
            Source { pos: &m.pos, tris: &m.tris, adj: &m.adj, mask: m.mask.values(), colour: &[], hidden: m.hide.bits(), sets: m.sets.ids(), multi: m.multi.as_ref() }
        }
        let base = crate::mesh::SculptMesh::icosphere(2, 1.0);
        let one = subdivide(&src(&base), &say).unwrap();
        let mut two = subdivide(&src(&one), &say).unwrap();
        // Hide the near cap of the top level, and a lone triangle that no coarse one is all hidden for.
        let n = two.tris.len();
        let mut bits = vec![0u64; crate::hide::words_for(n)];
        for t in 0..n {
            let c = two.tris[t].iter().map(|&v| two.pos[v as usize].z).sum::<f32>() / 3.0;
            if c > 0.5 || t == 5 {
                bits[t >> 6] |= 1 << (t & 63);
            }
        }
        two.set_hidden(bits.clone());
        assert!(two.hide.any());
        let mid = lower(&src(&two), &say).unwrap();
        assert!(mid.hide.any() && mid.hide.count() < two.hide.count());
        let scene = Scene { name: "hid".into(), pos: mid.pos.clone(), tris: mid.tris.clone(), multires: mid.multi.clone(), hidden: mid.hide.bits().clone(), ..Scene::default() };
        let mut bytes = Vec::new();
        write(&mut bytes, &scene, &Progress::default()).unwrap();
        assert_eq!(&bytes[8..12], &3u32.to_le_bytes());
        let dir = temp_dir("barro-hidden");
        let path = dir.join("h.barro");
        crate::io::save(&path, &scene, false, &Progress::default()).unwrap();
        let back = read(&path, &Progress::default()).unwrap();
        assert_eq!(back.hidden, scene.hidden);
        let mut opened = crate::mesh::SculptMesh::from_paged(back.pos, (*back.tris).clone());
        opened.multi = back.multires;
        opened.hide.install((*back.hidden).clone(), &opened.tris, &opened.adj, opened.pos.len());
        assert_eq!(opened.hide.count(), mid.hide.count());
        // Stepping up from what was opened brings every hidden triangle of the top level back, the lone one included.
        let up = raise(&src(&opened), &say).unwrap();
        assert_eq!(**up.hide.bits(), bits);
        // Nothing hidden: version 1 or 2 as before, and no HIDE chunk to carry.
        let mut plain = Vec::new();
        write(&mut plain, &sample(), &Progress::default()).unwrap();
        assert_eq!(&plain[8..12], &1u32.to_le_bytes());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_simple_level_is_remembered_as_simple_in_a_version_four_file() {
        use crate::multires::{Source, subdivide, subdivide_with};
        fn src(m: &crate::mesh::SculptMesh) -> Source<'_> {
            Source { pos: &m.pos, tris: &m.tris, adj: &m.adj, mask: m.mask.values(), colour: &[], hidden: m.hide.bits(), sets: m.sets.ids(), multi: m.multi.as_ref() }
        }
        let base = crate::mesh::SculptMesh::icosphere(2, 1.0);
        let one = subdivide_with(&src(&base), Rule::Simple, &|_| {}).unwrap();
        let two = subdivide(&src(&one), &|_| {}).unwrap();
        let scene = Scene { name: "simple".into(), pos: two.pos.clone(), tris: two.tris.clone(), multires: two.multi.clone(), ..Scene::default() };
        let mut bytes = Vec::new();
        write(&mut bytes, &scene, &Progress::default()).unwrap();
        assert_eq!(&bytes[8..12], &4u32.to_le_bytes());
        let dir = temp_dir("barro-simple-levels");
        let path = dir.join("s.barro");
        crate::io::save(&path, &scene, false, &Progress::default()).unwrap();
        let back = read(&path, &Progress::default()).unwrap();
        let rules: Vec<Rule> = back.multires.as_ref().unwrap().levels.iter().map(|l| l.rule).collect();
        assert_eq!(rules, vec![Rule::Loop, Rule::Simple, Rule::Loop]);
        // A file from before the rules were written says nothing about them, and every level is Loop.
        let old: Levels = serde_json::from_str(r#"{"current":0,"verts":[3,9]}"#).unwrap();
        assert!(old.simple.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn face_sets_come_back_with_the_file_across_levels_and_say_version_five() {
        use crate::multires::{Source, lower, raise, subdivide};
        let say = |_: f32| {};
        fn src(m: &crate::mesh::SculptMesh) -> Source<'_> {
            Source { pos: &m.pos, tris: &m.tris, adj: &m.adj, mask: m.mask.values(), colour: &[], hidden: m.hide.bits(), sets: m.sets.ids(), multi: m.multi.as_ref() }
        }
        let base = crate::mesh::SculptMesh::icosphere(2, 1.0);
        let one = subdivide(&src(&base), &say).unwrap();
        let mut two = subdivide(&src(&one), &say).unwrap();
        // The near cap in set 1, the middle band in set 2, and one lone triangle in set 3 that no coarse one has.
        let ids: Vec<u16> = (0..two.tris.len())
            .map(|t| {
                let c = two.tris[t].iter().map(|&v| two.pos[v as usize].z).sum::<f32>() / 3.0;
                if t == 5 { 3 } else if c > 0.5 { 1 } else if c.abs() < 0.2 { 2 } else { 0 }
            })
            .collect();
        two.set_face_sets(ids.clone());
        let mid = lower(&src(&two), &say).unwrap();
        assert!(mid.sets.any());
        let scene = Scene { name: "sets".into(), pos: mid.pos.clone(), tris: mid.tris.clone(), multires: mid.multi.clone(), sets: mid.sets.ids().clone(), ..Scene::default() };
        let mut bytes = Vec::new();
        write(&mut bytes, &scene, &Progress::default()).unwrap();
        assert_eq!(&bytes[8..12], &5u32.to_le_bytes());
        let dir = temp_dir("barro-sets");
        let path = dir.join("s.barro");
        crate::io::save(&path, &scene, false, &Progress::default()).unwrap();
        let back = read(&path, &Progress::default()).unwrap();
        assert_eq!(back.sets, scene.sets);
        let mut opened = crate::mesh::SculptMesh::from_paged(back.pos, (*back.tris).clone());
        opened.multi = back.multires;
        opened.sets.install((*back.sets).clone(), &opened.tris, &opened.adj, opened.pos.len());
        assert_eq!(opened.sets.count(), mid.sets.count());
        // Stepping up from what was opened brings back every number of the top level, the lone triangle's included.
        let up = raise(&src(&opened), &say).unwrap();
        assert_eq!(**up.sets.ids(), ids);
        // A file with a set the mesh can't hold is refused, not trusted.
        let mut wrong = scene.clone();
        wrong.sets = std::sync::Arc::new(vec![1; 3]);
        assert!(write(&mut Vec::new(), &wrong, &Progress::default()).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn levels_that_do_not_fit_the_mesh_are_refused() {
        let (mut scene, _) = levelled();
        // The levels say one number of points and the mesh another.
        let mut m = (**scene.multires.as_ref().unwrap()).clone();
        m.current = 2;
        scene.multires = Some(Arc::new(m));
        let dir = temp_dir("barro-levels-bad");
        let path = dir.join("l.barro");
        crate::io::save(&path, &scene, false, &Progress::default()).unwrap();
        let err = format!("{:#}", read(&path, &Progress::default()).err().unwrap());
        assert!(err.contains("subdivision levels"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A project of a ball made of quads, with its pairing.
    fn quadded() -> Scene {
        let (pos, tris, pair) = crate::retopo::sample_quads();
        Scene { name: "quads".into(), pos, tris: Arc::new(tris), pairs: Arc::new(pair), ..Scene::default() }
    }

    /// The same bytes with a `qpar` chunk of this data put in before the end (the last chunk is the empty `FEND`).
    fn with_pairs_chunk(scene: &Scene, data: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        write(&mut bytes, &Scene { pairs: Default::default(), ..scene.clone() }, &Progress::default()).unwrap();
        let end = bytes.len() - (4 + CHUNK_HEADER);
        assert_eq!(&bytes[end..end + 4], b"FEND");
        let mut out = bytes[..end].to_vec();
        put(&mut out, b"qpar", data, true).unwrap();
        out.extend_from_slice(&bytes[end..]);
        out
    }

    #[test]
    fn the_quads_of_a_retopology_survive_a_save_and_an_older_barro_would_skip_them() {
        let scene = quadded();
        let mut bytes = Vec::new();
        write(&mut bytes, &scene, &Progress::default()).unwrap();
        let back = read_bytes(&bytes).unwrap();
        assert_eq!(*back.pairs, *scene.pairs, "the pairing comes back as it went");
        assert_eq!(*back.tris, *scene.tris);
        assert!(back.pairs.iter().any(|&p| p != crate::retopo::UNPAIRED));
        // A small-letter tag (skipped by a Barro from before it) and no new version: a plain project is still version 1.
        assert!(b"qpar"[0].is_ascii_lowercase());
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 1, "the quads don't change the version");
        assert!(bytes.windows(4).any(|w| w == b"qpar"));
        // A project with no pairing has no such chunk.
        let mut plain = Vec::new();
        write(&mut plain, &Scene { pairs: Default::default(), ..scene.clone() }, &Progress::default()).unwrap();
        assert!(!plain.windows(4).any(|w| w == b"qpar"));
        assert!(read_bytes(&plain).unwrap().pairs.is_empty());
        // And it is the same with the objects of a scene: each keeps its own.
        let both = Scene { more: vec![Scene { name: "second".into(), ..quadded() }, Scene { name: "plain".into(), pairs: Default::default(), ..quadded() }], ..quadded() };
        let mut bytes = Vec::new();
        write(&mut bytes, &both, &Progress::default()).unwrap();
        let back = read_bytes(&bytes).unwrap();
        assert_eq!((back.pairs.is_empty(), back.more[0].pairs.is_empty(), back.more[1].pairs.is_empty()), (false, false, true));
        assert_eq!(*back.more[0].pairs, *scene.pairs);
    }

    #[test]
    fn a_pairing_is_dropped_when_the_triangles_are_no_longer_the_ones_it_is_of() {
        let scene = quadded();
        // Not written: the triangles have changed since the pairing was made (a triangle is somewhere else), so it isn't a pairing of them.
        let mut tris = (*scene.tris).clone();
        let t = scene.pairs.iter().position(|&p| p != crate::retopo::UNPAIRED).unwrap();
        tris[t] = tris[t].map(|v| (v + 7) % scene.pos.len() as u32);
        let stale = Scene { tris: Arc::new(tris), ..scene.clone() };
        let mut bytes = Vec::new();
        write(&mut bytes, &stale, &Progress::default()).unwrap();
        assert!(!bytes.windows(4).any(|w| w == b"qpar"), "a stale pairing was written");
        assert!(read_bytes(&bytes).unwrap().pairs.is_empty());
        // Not written: fewer triangles than the pairing has entries.
        let shorter = Scene { tris: Arc::new(scene.tris[..scene.tris.len() - 2].to_vec()), ..scene.clone() };
        let mut bytes = Vec::new();
        write(&mut bytes, &shorter, &Progress::default()).unwrap();
        assert!(!bytes.windows(4).any(|w| w == b"qpar"));
        // Not read: a file whose pairing doesn't fit its triangles (made by another program, or damaged past what the checksum sees) opens as triangles.
        let good = with_pairs_chunk(&scene, bytemuck::cast_slice(&scene.pairs));
        assert_eq!(*read_bytes(&good).unwrap().pairs, *scene.pairs, "the splice itself is right");
        let mut bent = (*scene.pairs).clone();
        bent.swap(t, t + 3);
        assert!(read_bytes(&with_pairs_chunk(&scene, bytemuck::cast_slice(&bent))).unwrap().pairs.is_empty(), "a pairing that isn't mutual");
        assert!(read_bytes(&with_pairs_chunk(&scene, bytemuck::cast_slice(&scene.pairs[..scene.pairs.len() - 1]))).unwrap().pairs.is_empty(), "a pairing of the wrong length");
        assert!(read_bytes(&with_pairs_chunk(&scene, &[1, 2, 3])).unwrap().pairs.is_empty(), "a chunk that isn't whole words");
    }

    #[test]
    fn the_floats_pack_smaller_than_they_are() {
        let scene = sample();
        let mut bytes = Vec::new();
        write(&mut bytes, &scene, &Progress::default()).unwrap();
        let raw = scene.pos.len() * 12 + scene.tris.len() * 12;
        assert!(bytes.len() < raw * 3 / 4, "{} of {raw}", bytes.len());
    }

    fn written() -> Vec<u8> {
        let mut bytes = Vec::new();
        write(&mut bytes, &sample(), &Progress::default()).unwrap();
        bytes
    }

    fn read_bytes(bytes: &[u8]) -> Result<Scene> {
        let dir = temp_dir("barro-bytes");
        let path = dir.join("b.barro");
        std::fs::write(&path, bytes).unwrap();
        let r = read(&path, &Progress::default());
        std::fs::remove_dir_all(&dir).unwrap();
        r
    }

    #[test]
    fn a_file_cut_short_is_refused_not_half_opened() {
        let bytes = written();
        for cut in [4, 20, bytes.len() / 2, bytes.len() - 1] {
            assert!(read_bytes(&bytes[..cut]).is_err(), "cut at {cut} opened");
        }
    }

    #[test]
    fn a_flipped_byte_is_caught() {
        let mut bytes = written();
        let at = bytes.len() / 2;
        bytes[at] ^= 0x40;
        let e = read_bytes(&bytes).err().unwrap().to_string();
        assert!(e.contains("damaged") || e.contains("unpack"), "{e}");
    }

    #[test]
    fn a_newer_version_is_named_not_guessed_at() {
        let mut bytes = written();
        bytes[8..12].copy_from_slice(&(VERSION + 1).to_le_bytes());
        let e = read_bytes(&bytes).err().unwrap().to_string();
        assert!(e.contains("newer Barro"), "{e}");
        assert!(read_bytes(b"not a project at all").is_err());
    }

    #[test]
    fn unknown_chunks_are_skipped_or_refused_by_their_case() {
        let bytes = written();
        let end = bytes.len() - (4 + CHUNK_HEADER);
        for (tag, opens) in [(b"thmb", true), (b"MASK", false)] {
            let mut b = bytes[..end].to_vec();
            put(&mut b, tag, &[1, 2, 3, 4, 5, 6, 7, 8], false).unwrap();
            b.extend_from_slice(&bytes[end..]);
            assert_eq!(read_bytes(&b).is_ok(), opens, "{}", String::from_utf8_lossy(tag));
        }
    }

    #[test]
    fn the_summary_reads_without_the_mesh() {
        let dir = temp_dir("barro-summary");
        let path = dir.join("s.barro");
        let mut scene = sample();
        scene.origin = Some("/home/x/ball.barro".into());
        crate::io::save(&path, &scene, false, &Progress::default()).unwrap();
        let s = summary(&path).unwrap();
        assert_eq!((s.name.as_str(), s.verts, s.origin.as_deref()), ("ball", scene.pos.len() as u64, Some("/home/x/ball.barro")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod timing {
    use super::*;

    /// `BARRO_WRITE_PROJECT=<file> BARRO_BENCH=9 cargo test --release write_a_sphere_project -- --ignored`: a project to open in
    /// the bench (`BARRO_BENCH_OPEN`), a sphere at that level (9 is 5.2 million triangles).
    #[test]
    #[ignore]
    fn write_a_sphere_project() {
        let path = std::env::var("BARRO_WRITE_PROJECT").expect("BARRO_WRITE_PROJECT names the file to write");
        let level: u32 = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(9);
        let mesh = crate::mesh::SculptMesh::icosphere(level, 1.0);
        let scene = Scene { name: "sphere".into(), pos: mesh.pos.clone(), tris: mesh.tris.clone(), ..Scene::default() };
        crate::io::save(Path::new(&path), &scene, false, &Progress::default()).unwrap();
    }

    /// `BARRO_WRITE_SCENE=<file> BARRO_BENCH=<level> cargo test --release write_a_scene_project -- --ignored`: a project of three objects
    /// (a body, a head and a hat, each a sphere at that level, 6 by default) to open in a capture.
    #[test]
    #[ignore]
    fn write_a_scene_project() {
        let path = std::env::var("BARRO_WRITE_SCENE").expect("BARRO_WRITE_SCENE names the file to write");
        let level: u32 = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(6);
        let ball = |name: &str, radius: f32, at: Vec3, squash: Vec3| {
            let m = crate::mesh::SculptMesh::icosphere(level, radius);
            Scene { name: name.into(), pos: m.pos.iter().map(|p| *p * squash + at).collect(), tris: m.tris.clone(), ..Scene::default() }
        };
        let mut scene = ball("Sphere", 1.0, Vec3::ZERO, Vec3::new(1.0, 0.9, 1.0));
        scene.props.name = "Body".into();
        scene.more = vec![ball("Head", 0.62, Vec3::new(0.0, 1.45, 0.0), Vec3::ONE), ball("Hat", 0.5, Vec3::new(0.0, 2.15, 0.0), Vec3::new(1.0, 0.55, 1.0))];
        // BARRO_WRITE_SCENE_ARM=1 adds an arm off to one side, so a mirror copy of it is easy to tell from it.
        if std::env::var_os("BARRO_WRITE_SCENE_ARM").is_some() {
            scene.more.push(ball("Arm", 0.4, Vec3::new(1.5, 0.5, 0.0), Vec3::new(1.7, 0.45, 0.6)));
        }
        // BARRO_WRITE_SCENE_NEST=open|inner|outer|ghost makes it a snowman with nested folders: Snowman holds Head, Hat and Arms, which holds two arms.
        // `inner` closes Arms, `outer` closes Snowman, `ghost` ghosts Arms (shown through the Snowman folder's open row).
        if let Ok(how) = std::env::var("BARRO_WRITE_SCENE_NEST") {
            scene.more = vec![
                ball("Head", 0.62, Vec3::new(0.0, 1.45, 0.0), Vec3::ONE),
                ball("Hat", 0.5, Vec3::new(0.0, 2.15, 0.0), Vec3::new(1.0, 0.55, 1.0)),
                ball("Arm", 0.4, Vec3::new(1.5, 0.5, 0.0), Vec3::new(1.7, 0.45, 0.6)),
                ball("Arm 2", 0.4, Vec3::new(-1.5, 0.5, 0.0), Vec3::new(1.7, 0.45, 0.6)),
                ball("Button", 0.2, Vec3::new(0.0, 0.3, 0.95), Vec3::ONE),
            ];
            let places = [Some(0), Some(0), Some(1), Some(1), None];
            for (o, f) in scene.more.iter_mut().zip(places) {
                o.props.folder = f;
            }
            scene.folders = vec![
                FolderProps { name: "Snowman".into(), open: how != "outer", ..FolderProps::default() },
                FolderProps { name: "Arms".into(), open: how != "inner", ghost: how == "ghost", parent: Some(0), ..FolderProps::default() },
            ];
        }
        crate::io::save(Path::new(&path), &scene, false, &Progress::default()).unwrap();
    }

    /// `BARRO_WRITE_POSE=<file> BARRO_BENCH=<level> cargo test --release write_a_pose_project -- --ignored`: a torso with an arm out to the
    /// right and the mask painted over everything but the arm (soft from the shoulder), to pose in a capture.
    #[test]
    #[ignore]
    fn write_a_pose_project() {
        let path = std::env::var("BARRO_WRITE_POSE").expect("BARRO_WRITE_POSE names the file to write");
        let level: u32 = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(7);
        let m = crate::mesh::SculptMesh::icosphere(level, 1.0);
        let smooth = |a: f32, b: f32, x: f32| {
            let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        // The arm is the sphere pulled out along X and thinned to a limb, from the shoulder at x = 0.6.
        let pos: Vec<Vec3> = m.pos.iter().map(|p| {
            let k = smooth(0.35, 0.8, p.x);
            let x = p.x + k * (p.x - 0.35) * 2.2;
            Vec3::new(x, 0.4 + (p.y - 0.4) * (1.0 - 0.55 * k) - 0.0, p.z * (1.0 - 0.6 * k)) * Vec3::new(1.0, 1.0, 1.0)
        }).collect();
        // Held (1) across the body, easing to free (0) over the shoulder.
        let mask: Vec<f32> = pos.iter().map(|p| 1.0 - smooth(0.7, 1.6, p.x)).collect();
        let scene = Scene { name: "Torso and arm".into(), pos, tris: m.tris.clone(), layers: vec![Layer { name: "mask".into(), values: mask }], ..Scene::default() };
        crate::io::save(Path::new(&path), &scene, false, &Progress::default()).unwrap();
    }

    /// `cargo test --release timing -- --ignored --nocapture`: what saving and opening cost at the sizes the mesh goes to.
    #[test]
    #[ignore]
    fn save_and_open_at_size() {
        for level in [7u32, 8, 9] {
            let mesh = crate::mesh::SculptMesh::icosphere(level, 1.0);
            let clock = std::time::Instant::now();
            let scene = Scene { name: "t".into(), pos: mesh.pos.clone(), tris: mesh.tris.clone(), layers: vec![Layer { name: "mask".into(), values: vec![0.0; mesh.pos.len()] }], ..Scene::default() };
            let copy = clock.elapsed();
            // What the window pays now: the triangles shared, the points from pages copied before. A stroke
            // moves a few hundred pages, a whole-model smooth moves all of them. Best of five, since a busy machine adds noise.
            let mut cache = crate::io::snapshot::PageCache::build(&mesh.pos);
            let mut shared = mesh.tris.clone();
            let mut times = Vec::new();
            for moved in [0usize, 300, mesh.pages.len()] {
                let pages: Vec<usize> = (0..moved.min(mesh.pages.len())).collect();
                let mut best = std::time::Duration::MAX;
                for _ in 0..5 {
                    cache.note(&pages);
                    let clock = std::time::Instant::now();
                    shared = mesh.tris.clone();
                    let _snap = cache.snapshot(&mesh.pos);
                    best = best.min(clock.elapsed());
                }
                times.push(best);
            }
            let share = format!("{:?} for nothing moved, {:?} for 300 pages, {:?} for every page", times[0], times[1], times[2]);
            let snap = cache.snapshot(&mesh.pos);
            let clock = std::time::Instant::now();
            let flat = snap.flatten();
            let stitch = clock.elapsed();
            assert!(flat == mesh.pos && std::sync::Arc::ptr_eq(&shared, &mesh.tris));
            let path = std::env::temp_dir().join(format!("barro-timing-{level}.barro"));
            let clock = std::time::Instant::now();
            crate::io::save(&path, &scene, false, &Progress::default()).unwrap();
            let save = clock.elapsed();
            let size = std::fs::metadata(&path).unwrap().len();
            let clock = std::time::Instant::now();
            let back = read(&path, &Progress::default()).unwrap();
            let read_t = clock.elapsed();
            let clock = std::time::Instant::now();
            let _m = crate::mesh::SculptMesh::from_paged(back.pos, (*back.tris).clone());
            let build = clock.elapsed();
            println!("level {level}: {} tris; copy {copy:?} (was the window's cost), share {share} (is now; the worker stitches in {stitch:?}), save {save:?}, {} MB (raw {} MB), read {read_t:?}, build {build:?}", mesh.tris.len(), size >> 20, (mesh.pos.len() * 12 * 2 + mesh.tris.len() * 12) >> 20);
            let _ = std::fs::remove_file(&path);
            if level == 8 {
                for ext in ["obj", "stl", "glb"] {
                    let path = std::env::temp_dir().join(format!("barro-timing.{ext}"));
                    let clock = std::time::Instant::now();
                    crate::io::export(&path, &scene, &Progress::default()).unwrap();
                    let out = clock.elapsed();
                    let clock = std::time::Instant::now();
                    let opened = crate::io::open(&path, &Progress::default()).unwrap();
                    println!("  {ext}: export {out:?}, {} MB, open {:?}, {} points", std::fs::metadata(&path).unwrap().len() >> 20, clock.elapsed(), opened.scene.pos.len());
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
}
