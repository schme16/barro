//! A model painted somewhere else (Umber, say), kept as it was painted: the maps it came with and where each corner of each triangle sits on them.
//!
//! Barro doesn't paint. It opens a glTF with base colour, roughness and metal, normal and occlusion maps, keeps those maps and the UVs beside the
//! sculpt mesh, and shows the model as painted (`shaders/clay.wgsl`'s painted look, and the ray-traced picture). The sculpt itself is the usual one:
//! a stroke moves points, never triangles, so the UVs stay where they were and the maps follow the clay. Anything that makes new triangles (a
//! remesh, a decimate, dynamic topology, levels, a cut) has nothing to lay the maps on, so the skin is let go (see `app/painted.rs`).
//!
//! A UV belongs to a corner of a triangle, not to a point: a seam is one point with two UVs. So `uv` is three pairs per triangle, in the mesh's
//! triangle order, and the skin remembers which list of triangles it was made for (`tris`): it only counts while the mesh still has that very list.
//!
//! The maps are held the way the card wants them, one layer for each material the model has: the base colour (sRGB), occlusion in red, roughness
//! in green and metal in blue (what glTF and Umber call ORM), and the tangent space normal, all at one size (the biggest map's, up to 4096) with
//! every smaller picture of them (mips) following.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail, ensure};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

/// The biggest side a map is kept at; a bigger picture is scaled down to this.
pub const MAX_SIDE: u32 = 4096;
/// The most materials (layers of the maps) one model can have.
pub const MAX_MATERIALS: usize = 8;

/// What one material is made of: which picture (by its place in [`Source::images`]) is each map, and the numbers that go with them. The glTF's
/// own, so a model Barro saves and opens again looks exactly as it did.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MaterialSpec {
    pub base: Option<u32>,
    /// Roughness in green, metal in blue.
    pub rough_metal: Option<u32>,
    /// Occlusion in red (often the same picture as `rough_metal`).
    pub occlusion: Option<u32>,
    pub normal: Option<u32>,
    pub colour: [f32; 4],
    pub rough: f32,
    pub metal: f32,
}

impl Default for MaterialSpec {
    fn default() -> MaterialSpec {
        MaterialSpec { base: None, rough_metal: None, occlusion: None, normal: None, colour: [1.0; 4], rough: 1.0, metal: 1.0 }
    }
}

/// The painting as it comes from a file: the materials and the pictures exactly as they were stored (PNG or JPEG bytes), so saving a project writes
/// them back without being decoded and encoded again.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Source {
    pub materials: Vec<MaterialSpec>,
    pub images: Vec<Arc<Vec<u8>>>,
}

/// A painting and where it sits on a list of triangles, before the maps are decoded: what a file holds, and what a project saves.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Painting {
    /// Three UVs a triangle, in the triangle order of the mesh it goes with.
    pub uv: Arc<Vec<[f32; 2]>>,
    /// Which material each triangle has, or empty when there is only one.
    pub mat: Arc<Vec<u8>>,
    pub source: Arc<Source>,
}

impl Painting {
    /// The same painting for a mesh whose triangles are these ones of the file's: triangle `k` of the new list is triangle `from[k]` of the old.
    pub fn reordered(&self, from: &[u32]) -> Painting {
        let mut uv: Vec<[f32; 2]> = Vec::with_capacity(from.len() * 3);
        for &f in from {
            uv.extend_from_slice(&self.uv[f as usize * 3..f as usize * 3 + 3]);
        }
        let mat = if self.mat.is_empty() { Vec::new() } else { from.iter().map(|&f| self.mat[f as usize]).collect() };
        Painting { uv: Arc::new(uv), mat: Arc::new(mat), source: self.source.clone() }
    }
}

fn fresh_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// The maps of a painted model, ready for the card, with the UVs.
pub struct Skin {
    /// Never reused in a session, so the card can tell when a skin it holds has been replaced.
    pub id: u64,
    pub side: u32,
    pub layers: u32,
    pub levels: u32,
    /// Base colour (sRGB), occlusion-roughness-metal, normal; RGBA bytes each. Level by level, and in a level layer by layer.
    /// Shared, so a skin laid on a rebuilt copy of the same triangles ([`Skin::on`]) doesn't hold the maps twice.
    pub maps: Arc<[Vec<u8>; 3]>,
    pub uv: Arc<Vec<[f32; 2]>>,
    pub mat: Arc<Vec<u8>>,
    /// The triangles `uv` is for: the skin counts only while the mesh still holds this same list.
    pub tris: Arc<Vec<[u32; 3]>>,
    pub source: Arc<Source>,
}

/// How many levels a side has: itself, and every half of it down to a pixel.
pub fn level_count(side: u32) -> u32 {
    32 - side.max(1).leading_zeros()
}

/// A level's side.
pub fn level_side(side: u32, level: u32) -> u32 {
    (side >> level).max(1)
}

impl Skin {
    /// Decodes the pictures and lays them out. Slow (a few hundred milliseconds for a 4096 map): a worker's job.
    pub fn build(painting: &Painting, tris: Arc<Vec<[u32; 3]>>) -> Result<Skin> {
        let src = &painting.source;
        ensure!(!src.materials.is_empty(), "the painting has no materials");
        ensure!(src.materials.len() <= MAX_MATERIALS, "the painting has {} materials, and Barro shows up to {MAX_MATERIALS}", src.materials.len());
        ensure!(painting.uv.len() == tris.len() * 3, "the painting's UVs don't match the model's triangles");
        ensure!(painting.mat.is_empty() || painting.mat.len() == tris.len(), "the painting's materials don't match the model's triangles");
        ensure!(painting.mat.iter().all(|&m| (m as usize) < src.materials.len()), "a triangle has a material the painting doesn't have");
        // Every picture a material uses, decoded once, at the same time.
        let mut used: Vec<u32> = src.materials.iter().flat_map(|m| [m.base, m.rough_metal, m.occlusion, m.normal]).flatten().collect();
        used.sort_unstable();
        used.dedup();
        let decoded: Vec<(u32, Image)> = used
            .par_iter()
            .map(|&i| {
                let bytes = src.images.get(i as usize).with_context(|| format!("a material wants picture {i} and the file has {}", src.images.len()))?;
                Ok((i, decode(bytes).with_context(|| format!("picture {i} of the painting"))?))
            })
            .collect::<Result<_>>()?;
        let pic = |i: Option<u32>| i.and_then(|i| decoded.iter().find(|d| d.0 == i)).map(|d| &d.1);
        let side = decoded.iter().map(|d| d.1.w.max(d.1.h)).max().unwrap_or(1).clamp(1, MAX_SIDE);
        let levels = level_count(side);
        // Each material's three maps at the full size, then every level down from it.
        let per: Vec<[Vec<Vec<u8>>; 3]> = src
            .materials
            .par_iter()
            .map(|m| {
                let base = base_map(m, pic(m.base), side);
                let orm = orm_map(m, pic(m.occlusion), pic(m.rough_metal), side);
                let normal = normal_map(pic(m.normal), side);
                [mips(base, side, levels, true), mips(orm, side, levels, false), mips(normal, side, levels, false)]
            })
            .collect();
        let mut maps: [Vec<u8>; 3] = Default::default();
        for (k, map) in maps.iter_mut().enumerate() {
            for l in 0..levels as usize {
                for layer in &per {
                    map.extend_from_slice(&layer[k][l]);
                }
            }
        }
        Ok(Skin { id: fresh_id(), side, layers: src.materials.len() as u32, levels, maps: Arc::new(maps), uv: painting.uv.clone(), mat: painting.mat.clone(), tris, source: src.clone() })
    }

    /// A painting made by baking (`rebake.rs`): one material, its three maps at `side` by `side` as they are (colour, occlusion-roughness-metal, normal), with the
    /// UVs they are laid on. The pictures are kept as PNGs too, so saving writes them like any painting's, and opening the file again gives back these maps.
    pub fn baked(maps: [Vec<u8>; 3], side: u32, uv: Vec<[f32; 2]>, tris: Arc<Vec<[u32; 3]>>) -> Result<Skin> {
        ensure!(uv.len() == tris.len() * 3, "the baked UVs don't match the model's triangles");
        ensure!(maps.iter().all(|m| m.len() == (side as usize) * (side as usize) * 4), "a baked map isn't {side} by {side}");
        let pngs: Vec<Vec<u8>> = maps.par_iter().map(|m| crate::io::png::encode(side, side, m)).collect::<Result<_>>()?;
        let levels = level_count(side);
        let [base, orm, normal] = maps;
        let per = [mips(base, side, levels, true), mips(orm, side, levels, false), mips(normal, side, levels, false)];
        // One material, so the levels follow one another: a map is its levels end to end.
        let maps = per.map(|m| m.concat());
        let spec = MaterialSpec { base: Some(0), rough_metal: Some(1), occlusion: Some(1), normal: Some(2), colour: [1.0; 4], rough: 1.0, metal: 1.0 };
        let source = Source { materials: vec![spec], images: pngs.into_iter().map(Arc::new).collect() };
        Ok(Skin { id: fresh_id(), side, layers: 1, levels, maps: Arc::new(maps), uv: Arc::new(uv), mat: Arc::new(Vec::new()), tris, source: Arc::new(source) })
    }

    /// The same painting laid on `tris`, a copy of the triangles it was made for (what undo builds from its packed step): the maps are shared and
    /// the id kept, so the card keeps what it already holds. `None` when `tris` isn't the same list after all.
    pub fn on(self: &Arc<Skin>, tris: &Arc<Vec<[u32; 3]>>) -> Option<Arc<Skin>> {
        if Arc::ptr_eq(&self.tris, tris) {
            return Some(self.clone());
        }
        (*self.tris == **tris).then(|| Arc::new(Skin { id: self.id, side: self.side, layers: self.layers, levels: self.levels, maps: self.maps.clone(), uv: self.uv.clone(), mat: self.mat.clone(), tris: tris.clone(), source: self.source.clone() }))
    }

    /// The same maps with other UVs and materials, for other triangles (`skincarry.rs`): a step that keeps the surface and only cuts its triangles up or
    /// joins them again has no new pictures to make. The maps are shared, so it costs the UVs alone, but the card takes it as a new skin.
    pub fn relaid(&self, uv: Vec<[f32; 2]>, mat: Vec<u8>, tris: Arc<Vec<[u32; 3]>>) -> Skin {
        Skin { id: fresh_id(), side: self.side, layers: self.layers, levels: self.levels, maps: self.maps.clone(), uv: Arc::new(uv), mat: Arc::new(mat), tris, source: self.source.clone() }
    }

    /// What it was made from, for saving.
    pub fn painting(&self) -> Painting {
        Painting { uv: self.uv.clone(), mat: self.mat.clone(), source: self.source.clone() }
    }

    /// Where a layer of a level sits in a map's bytes, and its side.
    pub fn at(&self, level: u32, layer: u32) -> (std::ops::Range<usize>, u32) {
        let mut start = 0usize;
        for l in 0..level {
            let s = level_side(self.side, l) as usize;
            start += s * s * 4 * self.layers as usize;
        }
        let s = level_side(self.side, level);
        let one = (s as usize) * (s as usize) * 4;
        let from = start + one * layer as usize;
        (from..from + one, s)
    }

    /// What the maps weigh, in bytes.
    pub fn bytes(&self) -> usize {
        self.maps.iter().map(|m| m.len()).sum::<usize>() + self.uv.len() * 8 + self.mat.len()
    }

    /// The material of triangle `t`.
    pub fn material_of(&self, t: usize) -> u32 {
        self.mat.get(t).copied().unwrap_or(0) as u32
    }
}

struct Image {
    w: u32,
    h: u32,
    rgba: Vec<u8>,
}

fn decode(bytes: &[u8]) -> Result<Image> {
    let (w, h, rgba) = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        crate::refpics::decode_png(bytes)?
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        crate::refpics::decode_jpeg(bytes)?
    } else {
        bail!("it isn't a PNG or a JPEG, which are the pictures Barro reads from a glTF")
    };
    Ok(Image { w, h, rgba })
}

/// sRGB bytes to linear light.
fn to_linear(b: u8) -> f32 {
    static TABLE: std::sync::OnceLock<[f32; 256]> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = [0f32; 256];
        for (i, v) in t.iter_mut().enumerate() {
            let c = i as f32 / 255.0;
            *v = if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        }
        t
    })[b as usize]
}

/// Linear light to an sRGB byte.
fn to_srgb(x: f32) -> u8 {
    static TABLE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(|| {
        (0..4096)
            .map(|i| {
                let c = i as f32 / 4095.0;
                let s = if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
                (s * 255.0 + 0.5) as u8
            })
            .collect()
    });
    t[(x.clamp(0.0, 1.0) * 4095.0 + 0.5) as usize]
}

/// A picture at `side` by `side`: halved while it is more than twice as big, then sampled bilinearly.
fn resized(img: &Image, side: u32) -> Vec<u8> {
    if img.w == side && img.h == side {
        return img.rgba.clone();
    }
    let (mut w, mut h) = (img.w, img.h);
    let mut cur = std::borrow::Cow::Borrowed(&img.rgba[..]);
    while w >= side * 2 && w >= 2 || h >= side * 2 && h >= 2 {
        let (nw, nh, next) = halve(&cur, w, h, false);
        cur = std::borrow::Cow::Owned(next);
        (w, h) = (nw, nh);
    }
    let mut out = vec![0u8; (side as usize) * (side as usize) * 4];
    out.par_chunks_mut(side as usize * 4).enumerate().for_each(|(y, row)| {
        let fy = ((y as f32 + 0.5) / side as f32 * h as f32 - 0.5).max(0.0);
        let (y0, ty) = (fy.floor() as u32, fy.fract());
        let y1 = (y0 + 1).min(h - 1);
        for (x, px) in row.chunks_exact_mut(4).enumerate() {
            let fx = ((x as f32 + 0.5) / side as f32 * w as f32 - 0.5).max(0.0);
            let (x0, tx) = (fx.floor() as u32, fx.fract());
            let x1 = (x0 + 1).min(w - 1);
            let at = |xx: u32, yy: u32, c: usize| cur[((yy * w + xx) * 4) as usize + c] as f32;
            for c in 0..4 {
                let top = at(x0, y0, c) * (1.0 - tx) + at(x1, y0, c) * tx;
                let bottom = at(x0, y1, c) * (1.0 - tx) + at(x1, y1, c) * tx;
                px[c] = (top * (1.0 - ty) + bottom * ty + 0.5) as u8;
            }
        }
    });
    out
}

/// Half the size, each pixel the mean of the four it covers (averaged in linear light for a colour map).
fn halve(src: &[u8], w: u32, h: u32, srgb: bool) -> (u32, u32, Vec<u8>) {
    let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
    let mut out = vec![0u8; (nw * nh * 4) as usize];
    out.par_chunks_mut(nw as usize * 4).enumerate().for_each(|(y, row)| {
        let (y0, y1) = ((y as u32 * 2).min(h - 1), (y as u32 * 2 + 1).min(h - 1));
        for (x, px) in row.chunks_exact_mut(4).enumerate() {
            let (x0, x1) = ((x as u32 * 2).min(w - 1), (x as u32 * 2 + 1).min(w - 1));
            let taps = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)];
            for c in 0..4 {
                let v = |&(xx, yy): &(u32, u32)| src[((yy * w + xx) * 4) as usize + c];
                px[c] = if srgb && c < 3 {
                    to_srgb(taps.iter().map(|t| to_linear(v(t))).sum::<f32>() * 0.25)
                } else {
                    ((taps.iter().map(|t| v(t) as u32).sum::<u32>() + 2) / 4) as u8
                };
            }
        }
    });
    (nw, nh, out)
}

/// Every level of a map, from the full size down.
fn mips(full: Vec<u8>, side: u32, levels: u32, srgb: bool) -> Vec<Vec<u8>> {
    let mut out = vec![full];
    let (mut w, mut h) = (side, side);
    for _ in 1..levels {
        let (nw, nh, next) = halve(out.last().unwrap(), w, h, srgb);
        out.push(next);
        (w, h) = (nw, nh);
    }
    out
}

/// The base colour: the picture times the colour factor (in linear light, so the factor means what glTF says), or the factor alone.
fn base_map(m: &MaterialSpec, img: Option<&Image>, side: u32) -> Vec<u8> {
    let f = m.colour;
    let mut px = match img {
        Some(i) => resized(i, side),
        None => vec![255u8; (side as usize) * (side as usize) * 4],
    };
    if f[0] < 0.999 || f[1] < 0.999 || f[2] < 0.999 || f[3] < 0.999 {
        px.par_chunks_exact_mut(4).for_each(|p| {
            for c in 0..3 {
                p[c] = to_srgb(to_linear(p[c]) * f[c]);
            }
            p[3] = (p[3] as f32 * f[3]).round() as u8;
        });
    }
    px
}

/// Occlusion in red, roughness in green, metal in blue, each with its factor (glTF's roughness and metal factors multiply the picture's green and blue).
fn orm_map(m: &MaterialSpec, occlusion: Option<&Image>, rough_metal: Option<&Image>, side: u32) -> Vec<u8> {
    let o = occlusion.map(|i| resized(i, side));
    let rm = rough_metal.map(|i| resized(i, side));
    let n = (side as usize) * (side as usize);
    let (rough, metal) = ((m.rough.clamp(0.0, 1.0) * 255.0 + 0.5) as u32, (m.metal.clamp(0.0, 1.0) * 255.0 + 0.5) as u32);
    let mut out = vec![255u8; n * 4];
    out.par_chunks_exact_mut(4).enumerate().for_each(|(i, p)| {
        if let Some(o) = &o {
            p[0] = o[i * 4];
        }
        p[1] = match &rm {
            Some(rm) => (rm[i * 4 + 1] as u32 * rough / 255) as u8,
            None => rough as u8,
        };
        p[2] = match &rm {
            Some(rm) => (rm[i * 4 + 2] as u32 * metal / 255) as u8,
            None => metal as u8,
        };
    });
    out
}

/// The normal map, or a flat one (straight out of the surface).
fn normal_map(img: Option<&Image>, side: u32) -> Vec<u8> {
    match img {
        Some(i) => resized(i, side),
        None => [128u8, 128, 255, 255].repeat((side as usize) * (side as usize)),
    }
}

/// `BARRO_SKIN=<a glTF with maps>`: lays that file's maps on the window's starting model by where each point stands from the middle (longitude and
/// latitude, as a globe), so the bench and the captures have a painted model of any size. Only for a sphere-like model at the origin.
pub fn demo_paint(mesh: &mut crate::mesh::SculptMesh, glb: &std::path::Path) -> Result<()> {
    let parsed = crate::io::glb::read(glb, &crate::io::Progress::default())?;
    let from = parsed.painting.context("that glTF has no maps")?;
    let corner = |v: u32| {
        let p = mesh.pos[v as usize].normalize_or_zero();
        [p.z.atan2(p.x) / std::f32::consts::TAU + 0.5, p.y.clamp(-1.0, 1.0).acos() / std::f32::consts::PI]
    };
    let mut uv: Vec<[f32; 2]> = Vec::with_capacity(mesh.tris.len() * 3);
    for t in mesh.tris.iter() {
        let mut c = t.map(corner);
        // Across the seam the corners that wrapped round are carried on past 1, so the triangle isn't stretched over the whole map.
        let (lo, hi) = (c.iter().map(|c| c[0]).fold(f32::MAX, f32::min), c.iter().map(|c| c[0]).fold(f32::MIN, f32::max));
        if hi - lo > 0.5 {
            c.iter_mut().filter(|c| c[0] < 0.5).for_each(|c| c[0] += 1.0);
        }
        uv.extend(c);
    }
    let painting = Painting { uv: Arc::new(uv), mat: Arc::new(Vec::new()), source: Arc::new(Source { materials: vec![from.source.materials[0].clone()], images: from.source.images.clone() }) };
    mesh.skin = Some(Arc::new(Skin::build(&painting, mesh.tris.clone())?));
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A PNG of one flat colour.
    pub fn flat_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        crate::io::png::encode(w, h, &rgba.repeat((w * h) as usize)).unwrap()
    }

    /// One triangle with the whole picture across it, and one material.
    pub fn one_triangle(source: Source) -> (Painting, Arc<Vec<[u32; 3]>>) {
        (Painting { uv: Arc::new(vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]), mat: Arc::new(Vec::new()), source: Arc::new(source) }, Arc::new(vec![[0, 1, 2]]))
    }

    #[test]
    fn the_maps_are_laid_out_level_by_level_at_the_biggest_size() {
        let src = Source {
            materials: vec![
                MaterialSpec { base: Some(0), rough_metal: Some(1), ..Default::default() },
                MaterialSpec { base: Some(2), rough: 0.5, metal: 0.0, ..Default::default() },
            ],
            images: vec![Arc::new(flat_png(8, 8, [200, 100, 50, 255])), Arc::new(flat_png(4, 4, [255, 128, 64, 255])), Arc::new(flat_png(2, 2, [10, 20, 30, 255]))],
        };
        let (p, tris) = one_triangle(src);
        let skin = Skin::build(&p, tris).unwrap();
        assert_eq!((skin.side, skin.layers, skin.levels), (8, 2, 4));
        // Every map has 8x8, 4x4, 2x2 and 1x1 of two layers, four bytes a pixel.
        let per_layer: usize = (0..4).map(|l| (level_side(8, l) as usize).pow(2) * 4).sum();
        for m in skin.maps.iter() {
            assert_eq!(m.len(), per_layer * 2);
        }
        // Layer 0 of the top level is the 8x8 picture as it was; layer 1's is the 2x2 one scaled up.
        let (r0, s0) = skin.at(0, 0);
        assert_eq!(s0, 8);
        assert_eq!(&skin.maps[0][r0.start..r0.start + 4], &[200, 100, 50, 255]);
        let (r1, _) = skin.at(0, 1);
        assert_eq!(&skin.maps[0][r1.start..r1.start + 4], &[10, 20, 30, 255]);
        // Material 0 had a roughness and metal picture (green 128, blue 64) and the factors of 1; material 1 has none, so its factors are the values.
        assert_eq!(&skin.maps[1][r0.start..r0.start + 4], &[255, 128, 64, 255]);
        assert_eq!(&skin.maps[1][r1.start..r1.start + 4], &[255, 128, 0, 255]);
        // No normal picture: flat.
        assert_eq!(&skin.maps[2][r0.start..r0.start + 4], &[128, 128, 255, 255]);
        // The last level is one pixel a layer.
        let (last, s) = skin.at(3, 1);
        assert_eq!((s, last.len()), (1, 4));
        assert_eq!(last.end, skin.maps[0].len());
    }

    #[test]
    fn a_colour_factor_darkens_in_linear_light() {
        let src = Source { materials: vec![MaterialSpec { colour: [0.5, 0.5, 0.5, 1.0], ..Default::default() }], images: vec![] };
        let (p, tris) = one_triangle(src);
        let skin = Skin::build(&p, tris).unwrap();
        // Half of white in linear light is 188 as an sRGB byte, not 128.
        let (r, _) = skin.at(0, 0);
        assert!((skin.maps[0][r.start] as i32 - 188).abs() <= 1, "{}", skin.maps[0][r.start]);
    }

    #[test]
    fn the_mips_of_a_colour_map_average_in_linear_light() {
        // A black and white checker averages to a mid grey that is 188, not 128, as a byte.
        let px: Vec<u8> = [0u8, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 0, 255].to_vec();
        let (w, h, out) = halve(&px, 2, 2, true);
        assert_eq!((w, h), (1, 1));
        assert!((out[0] as i32 - 188).abs() <= 2, "{}", out[0]);
        let (_, _, plain) = halve(&px, 2, 2, false);
        assert_eq!(plain[0], 128);
    }

    #[test]
    fn a_painting_that_doesnt_fit_its_triangles_is_refused() {
        let (mut p, tris) = one_triangle(Source { materials: vec![MaterialSpec::default()], images: vec![] });
        p.uv = Arc::new(vec![[0.0; 2]; 2]);
        assert!(Skin::build(&p, tris.clone()).is_err());
        let (mut p, _) = one_triangle(Source { materials: vec![MaterialSpec { base: Some(3), ..Default::default() }], images: vec![] });
        assert!(Skin::build(&p, tris.clone()).is_err(), "a picture the file doesn't have");
        p.source = Arc::new(Source { materials: vec![MaterialSpec::default()], images: vec![] });
        p.mat = Arc::new(vec![1]);
        assert!(Skin::build(&p, tris).is_err(), "a material that isn't there");
    }

    #[test]
    fn reordering_follows_the_triangles() {
        let p = Painting { uv: Arc::new((0..6).map(|i| [i as f32, 0.0]).collect()), mat: Arc::new(vec![0, 1]), source: Arc::default() };
        let r = p.reordered(&[1, 0]);
        assert_eq!(r.uv[0], [3.0, 0.0]);
        assert_eq!(r.uv[3], [0.0, 0.0]);
        assert_eq!(*r.mat, vec![1, 0]);
    }
}
