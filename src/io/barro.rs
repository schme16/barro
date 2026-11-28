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
//! - `FEND`: empty. A file without it was cut short.
//!
//! **Compatibility.** The version is 1 and changes only when an old chunk changes meaning; Barro
//! keeps reading every older version, and refuses a newer one by name instead of guessing. New
//! kinds of data arrive as new chunks. A tag that starts with a capital letter is one the work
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

use super::{Layer, Progress, Scene, View};

const _: () = assert!(cfg!(target_endian = "little"), "the .barro format is little-endian and Barro writes it by copying memory");

pub const EXTENSION: &str = "barro";
pub const MAGIC: [u8; 8] = *b"\x89BARRO\r\n";
/// The newest version this Barro writes and the newest it reads.
pub const VERSION: u32 = 1;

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

pub fn write(w: &mut impl Write, scene: &Scene, progress: &Progress) -> Result<()> {
    ensure!(!scene.pos.is_empty() && !scene.tris.is_empty(), "there's no mesh to save");
    for l in &scene.layers {
        ensure!(l.values.len() == scene.pos.len(), "the layer {} doesn't match the mesh", l.name);
    }
    w.write_all(&MAGIC)?;
    w.write_all(&VERSION.to_le_bytes())?;
    let head = Head {
        app: format!("Barro {}", env!("CARGO_PKG_VERSION")),
        saved: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        name: scene.name.clone(),
        verts: scene.pos.len() as u64,
        tris: scene.tris.len() as u64,
        view: scene.view.clone(),
        settings: scene.settings.clone(),
        origin: scene.origin.clone(),
    };
    put(w, b"HEAD", &serde_json::to_vec(&head)?, false)?;
    let total = (scene.pos.len() * 12 + scene.tris.len() * 12 + scene.layers.iter().map(|l| l.values.len() * 4).sum::<usize>()).max(1) as f32;
    let mut done = 0usize;
    let mut step = |bytes: usize| {
        done += bytes;
        progress.set(done as f32 / total * 0.95);
    };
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
    put(w, b"FEND", &[], false)?;
    Ok(())
}

struct Chunk {
    tag: [u8; 4],
    data: Vec<u8>,
}

/// The next chunk, checked and unpacked. `limit` is the file's length, to refuse sizes it can't hold.
fn next_chunk(r: &mut impl Read, limit: u64) -> Result<Chunk> {
    let mut tag = [0u8; 4];
    r.read_exact(&mut tag).context("the file is cut short")?;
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

pub fn read(path: &Path, progress: &Progress) -> Result<Scene> {
    let file = File::open(path)?;
    let limit = file.metadata()?.len();
    let mut r = BufReader::with_capacity(1 << 20, file);
    start(&mut r)?;
    let head = parse_head(&next_chunk(&mut r, limit)?)?;
    ensure!(head.verts <= u32::MAX as u64 && head.tris <= u32::MAX as u64, "the project is larger than Barro can hold");
    let (n, tn) = (head.verts as usize, head.tris as usize);
    let mut pos: Option<Vec<Vec3>> = None;
    let mut tris: Option<Vec<[u32; 3]>> = None;
    let mut layers = Vec::new();
    let mut finished = false;
    let mut read_bytes = 0f32;
    let total = limit.max(1) as f32;
    while !finished {
        let c = next_chunk(&mut r, limit)?;
        read_bytes += (c.data.len() + CHUNK_HEADER + 4) as f32;
        progress.set(read_bytes / total * 0.9);
        match &c.tag {
            b"VERT" => {
                ensure!(c.data.len() == n * 12, "the points don't match the project's description");
                pos = Some(vec_from_bytes::<Vec3>(&c.data));
            }
            b"TRIS" => {
                ensure!(c.data.len() == tn * 12, "the triangles don't match the project's description");
                tris = Some(vec_from_bytes::<[u32; 3]>(&c.data));
            }
            b"VLYR" => {
                ensure!(c.data.len() >= 4, "a layer is damaged");
                let name_len = u16::from_le_bytes([c.data[0], c.data[1]]) as usize;
                let values_at = (2 + name_len).next_multiple_of(4);
                ensure!(c.data.len() == values_at + n * 4, "a layer doesn't match the mesh");
                let name = String::from_utf8_lossy(&c.data[2..2 + name_len]).into_owned();
                layers.push(Layer { name, values: vec_from_bytes::<f32>(&c.data[values_at..]) });
            }
            b"FEND" => finished = true,
            tag if tag[0].is_ascii_lowercase() => {}
            tag => bail!("this project has a part ({}) from a newer Barro, and opening it here could lose work; update Barro to open it", String::from_utf8_lossy(tag)),
        }
    }
    let (Some(pos), Some(tris)) = (pos, tris) else { bail!("the project has no mesh in it") };
    ensure!(pos.iter().all(|p| p.is_finite()), "the project has points that aren't numbers");
    ensure!(tris.iter().all(|t| t.iter().all(|&i| (i as usize) < n)), "a triangle points outside the mesh");
    Ok(Scene { name: head.name, pos, tris: Arc::new(tris), layers, view: head.view, settings: head.settings, origin: head.origin })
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
