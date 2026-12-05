//! Reference pictures: the pictures you model from, kept in the project. Nothing here touches the window or the card.
//!
//! A picture sits on the **pinboard** (a panel in a corner of the view, `refpanel.rs`) whether or not it is anywhere else, and it can also be
//! **placed**: laid on the plane of the front, the side or the top view, to model against. A placed picture is only a textured square on that
//! plane (`refquad.rs` draws it); it is never picked, never exported and not part of the model. It shows while the camera looks along its axis
//! and fades as the camera turns away from it (see [`fade`]), so it is there when you want it and out of the way when you orbit.
//!
//! The project keeps each picture's settings in its own settings (`"refs"`, see [`Book::to_json`]) and, for a picture saved inside the project,
//! its file as it came (a `rpic` chunk, see `io/barro.rs`). A picture can instead be linked by its path, which keeps the project small and
//! follows edits to the file, but a project moved without it shows the picture as missing. A picture pasted from the clipboard has no file, so
//! it always goes inside.
//!
//! Pictures are read on a worker (a big JPEG takes a few frames) and kept at no more than [`MAX_SIDE`] a side, with their mips made there too,
//! so the card has them in one upload and a small picture on a big view doesn't shimmer.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use glam::Vec3;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::camera::{OrbitCamera, Snap};

/// The most pictures a project holds.
pub const MAX_PICTURES: usize = 12;
/// The longest side a picture is kept at; a bigger one is shrunk when it is read (the file it came from is kept as it was).
pub const MAX_SIDE: u32 = 2048;
/// The biggest picture file Barro will take, so a stray file can't fill the project.
pub const MAX_FILE: usize = 40 << 20;
/// The most pixels a picture file may declare before it is read, so a small file can't ask for a gigabyte.
const MAX_PIXELS: u64 = 120_000_000;

/// How far off the axis the camera may be and the picture still shows in full, in degrees.
pub const FULL_WITHIN: f32 = 8.0;
/// How far off the axis the camera has to be for the picture to be gone, in degrees.
pub const GONE_BEYOND: f32 = 34.0;

/// Which plane a picture is laid on: the one you see looking from the front, from the side (the right) or from above.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Face {
    Front,
    Side,
    Top,
}

impl Face {
    pub const ALL: [Face; 3] = [Face::Front, Face::Side, Face::Top];

    pub fn name(self) -> &'static str {
        match self {
            Face::Front => "Front",
            Face::Side => "Side",
            Face::Top => "Top",
        }
    }

    /// The view that looks straight at this plane.
    pub fn snap(self) -> Snap {
        match self {
            Face::Front => Snap::Front,
            Face::Side => Snap::Right,
            Face::Top => Snap::Top,
        }
    }

    /// The plane's own directions in the world: across the picture, up it, and out of it towards the camera of the matching view.
    pub fn axes(self) -> (Vec3, Vec3, Vec3) {
        let r = self.snap().rotation();
        (r * Vec3::X, r * Vec3::Y, r * Vec3::Z)
    }
}

/// How a picture lies on a plane.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Placement {
    pub face: Face,
    /// How much of the picture shows when the camera looks straight at it, from 0 to 1.
    pub opacity: f32,
    /// How wide the picture is, in the model's own units; its height follows from the picture's shape.
    pub width: f32,
    /// Where its middle is: across the plane, up it, and along the axis (the plane's own directions, see [`Face::axes`]).
    pub offset: [f32; 3],
    /// Turned over left to right.
    pub flip: bool,
    /// Drawn over the model instead of behind it.
    pub in_front: bool,
    /// Also seen from the far end of the axis (turned round, as a sheet of tracing paper would be), not only from the end it faces.
    pub both_ends: bool,
    /// Kept where it is: the view's drag and the sliders leave it alone until it is unlocked.
    pub locked: bool,
    /// Whether it shows at all (the eye).
    pub shown: bool,
}

impl Default for Placement {
    fn default() -> Placement {
        Placement { face: Face::Front, opacity: 0.55, width: 2.0, offset: [0.0; 3], flip: false, in_front: false, both_ends: false, locked: false, shown: true }
    }
}

impl Placement {
    /// A picture of shape `aspect` (width over height) laid so it is as tall as the model's box looks along this plane (a little more), centred on it.
    pub fn fitted(face: Face, min: Vec3, max: Vec3, aspect: f32) -> Placement {
        let (right, up, out) = face.axes();
        let centre = (min + max) * 0.5;
        let height = (up.abs().dot(max - min) * 1.08).max(1e-3);
        Placement { face, width: height * aspect.max(1e-3), offset: [centre.dot(right), centre.dot(up), centre.dot(out)], ..Placement::default() }
    }

    /// The picture's middle in the world.
    pub fn middle(&self) -> Vec3 {
        let (right, up, out) = self.face.axes();
        right * self.offset[0] + up * self.offset[1] + out * self.offset[2]
    }

    /// Moves the picture by `dx` across and `dy` up its plane (in the model's units), unless it is locked.
    pub fn nudge(&mut self, dx: f32, dy: f32) -> bool {
        if self.locked {
            return false;
        }
        self.offset[0] += dx;
        self.offset[1] += dy;
        true
    }

    /// Scales the picture about its middle, unless it is locked.
    pub fn scale(&mut self, by: f32) -> bool {
        if self.locked {
            return false;
        }
        self.width = (self.width * by).clamp(1e-3, 1e5);
        true
    }
}

/// How much of a picture shows with the camera `degrees` off its axis: all of it near the axis, none far from it, smoothly between.
pub fn fade(degrees: f32) -> f32 {
    let t = ((GONE_BEYOND - degrees) / (GONE_BEYOND - FULL_WITHIN)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// A picture, read: its pixels, and the same shrunk by halves down to one pixel (`mips[0]` is the whole of it), RGBA, straight alpha.
pub struct Image {
    pub w: u32,
    pub h: u32,
    pub mips: Vec<Vec<u8>>,
}

impl Image {
    pub fn aspect(&self) -> f32 {
        self.w as f32 / self.h.max(1) as f32
    }

    pub fn rgba(&self) -> &[u8] {
        &self.mips[0]
    }

    /// The size of mip `k`.
    pub fn mip_size(&self, k: usize) -> (u32, u32) {
        ((self.w >> k).max(1), (self.h >> k).max(1))
    }

    /// The smallest mip that is at least `width` wide (or the biggest, when none is), for a thumbnail.
    pub fn mip_for(&self, width: u32) -> usize {
        (0..self.mips.len()).rev().find(|&k| self.mip_size(k).0 >= width).unwrap_or(0)
    }

    fn from_rgba(w: u32, h: u32, rgba: Vec<u8>) -> Image {
        let (w, h, rgba) = shrink(w, h, rgba, MAX_SIDE);
        let mut mips = vec![rgba];
        let (mut mw, mut mh) = (w as usize, h as usize);
        while mw > 1 || mh > 1 {
            let (nw, nh) = ((mw / 2).max(1), (mh / 2).max(1));
            let prev = mips.last().unwrap();
            let mut next = vec![0u8; nw * nh * 4];
            next.par_chunks_exact_mut(nw * 4).enumerate().for_each(|(y, row)| {
                for x in 0..nw {
                    for c in 0..4 {
                        let (x0, y0) = ((x * 2).min(mw - 1), (y * 2).min(mh - 1));
                        let (x1, y1) = ((x * 2 + 1).min(mw - 1), (y * 2 + 1).min(mh - 1));
                        let sum = prev[(y0 * mw + x0) * 4 + c] as u32 + prev[(y0 * mw + x1) * 4 + c] as u32 + prev[(y1 * mw + x0) * 4 + c] as u32 + prev[(y1 * mw + x1) * 4 + c] as u32;
                        row[x * 4 + c] = ((sum + 2) / 4) as u8;
                    }
                }
            });
            mips.push(next);
            (mw, mh) = (nw, nh);
        }
        Image { w, h, mips }
    }
}

/// The same pixels with no side longer than `max`, each new pixel the average of the ones it covers.
fn shrink(w: u32, h: u32, rgba: Vec<u8>, max: u32) -> (u32, u32, Vec<u8>) {
    if w.max(h) <= max {
        return (w, h, rgba);
    }
    let scale = max as f32 / w.max(h) as f32;
    let (nw, nh) = (((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1));
    let mut out = vec![0u8; nw as usize * nh as usize * 4];
    out.par_chunks_exact_mut(nw as usize * 4).enumerate().for_each(|(y, row)| {
        let (y0, y1) = ((y as u64 * h as u64 / nh as u64) as usize, (((y as u64 + 1) * h as u64).div_ceil(nh as u64) as usize).min(h as usize));
        for x in 0..nw as usize {
            let (x0, x1) = ((x as u64 * w as u64 / nw as u64) as usize, (((x as u64 + 1) * w as u64).div_ceil(nw as u64) as usize).min(w as usize));
            let mut sum = [0u32; 4];
            for sy in y0..y1.max(y0 + 1) {
                for sx in x0..x1.max(x0 + 1) {
                    let at = (sy.min(h as usize - 1) * w as usize + sx.min(w as usize - 1)) * 4;
                    for c in 0..4 {
                        sum[c] += rgba[at + c] as u32;
                    }
                }
            }
            let n = ((y1.max(y0 + 1) - y0) * (x1.max(x0 + 1) - x0)) as u32;
            for c in 0..4 {
                row[x * 4 + c] = ((sum[c] + n / 2) / n) as u8;
            }
        }
    });
    (nw, nh, out)
}

/// Turns pixels the way an EXIF orientation (1 to 8) says the camera held the picture, so a phone's photo stands up.
fn orient(w: u32, h: u32, rgba: Vec<u8>, orientation: u8) -> (u32, u32, Vec<u8>) {
    if orientation <= 1 || orientation > 8 {
        return (w, h, rgba);
    }
    let (w, h) = (w as usize, h as usize);
    let swap = orientation >= 5;
    let (nw, nh) = if swap { (h, w) } else { (w, h) };
    let mut out = vec![0u8; nw * nh * 4];
    for y in 0..h {
        for x in 0..w {
            // Where this pixel lands: the mirror (2, 4, 5, 7) and the turn (3, 4, 5, 6, 7, 8) of the table in the EXIF standard.
            let (dx, dy) = match orientation {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (h - 1 - y, x),
                7 => (h - 1 - y, w - 1 - x),
                _ => (y, w - 1 - x),
            };
            let (s, d) = ((y * w + x) * 4, (dy * nw + dx) * 4);
            out[d..d + 4].copy_from_slice(&rgba[s..s + 4]);
        }
    }
    (nw as u32, nh as u32, out)
}

/// The orientation an EXIF block names (1 when it names none).
fn exif_orientation(exif: &[u8]) -> u8 {
    // JPEG's APP1 payload may start with "Exif\0\0" before the TIFF header.
    let tiff = if exif.starts_with(b"Exif\0\0") { &exif[6..] } else { exif };
    if tiff.len() < 8 {
        return 1;
    }
    let little = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return 1,
    };
    let u16_at = |at: usize| tiff.get(at..at + 2).map(|b| if little { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) });
    let u32_at = |at: usize| tiff.get(at..at + 4).map(|b| if little { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) });
    let Some(ifd) = u32_at(4).map(|v| v as usize) else { return 1 };
    let Some(count) = u16_at(ifd) else { return 1 };
    for k in 0..count as usize {
        let entry = ifd + 2 + k * 12;
        if u16_at(entry) == Some(0x0112) {
            return u16_at(entry + 8).map_or(1, |v| v.min(8) as u8);
        }
    }
    1
}

pub(crate) fn decode_png(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().context("the PNG can't be read")?;
    let (w, h) = (reader.info().width, reader.info().height);
    ensure!(w > 0 && h > 0 && (w as u64) * (h as u64) <= MAX_PIXELS, "the picture is {w} x {h}, more than Barro will open");
    let mut buf = vec![0u8; reader.output_buffer_size().context("the PNG is too big")?];
    let info = reader.next_frame(&mut buf).context("the PNG is damaged")?;
    let px = &buf[..info.buffer_size()];
    let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
    match info.color_type {
        png::ColorType::Rgba => rgba.extend_from_slice(px),
        png::ColorType::Rgb => px.chunks_exact(3).for_each(|p| rgba.extend_from_slice(&[p[0], p[1], p[2], 255])),
        png::ColorType::GrayscaleAlpha => px.chunks_exact(2).for_each(|p| rgba.extend_from_slice(&[p[0], p[0], p[0], p[1]])),
        png::ColorType::Grayscale => px.iter().for_each(|&g| rgba.extend_from_slice(&[g, g, g, 255])),
        png::ColorType::Indexed => bail!("the PNG's palette couldn't be expanded"),
    }
    Ok((w, h, rgba))
}

pub(crate) fn decode_jpeg(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA).set_max_width(20_000).set_max_height(20_000);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    d.decode_headers().map_err(|e| anyhow::anyhow!("the JPEG can't be read ({e:?})"))?;
    let info = d.info().context("the JPEG has no header")?;
    let (w, h) = (info.width as u32, info.height as u32);
    ensure!(w > 0 && h > 0 && (w as u64) * (h as u64) <= MAX_PIXELS, "the picture is {w} x {h}, more than Barro will open");
    let px = d.decode().map_err(|e| anyhow::anyhow!("the JPEG is damaged ({e:?})"))?;
    ensure!(px.len() == w as usize * h as usize * 4, "the JPEG came out the wrong size");
    let turn = d.exif().map_or(1, |e| exif_orientation(e));
    Ok(orient(w, h, px, turn))
}

/// Whether these bytes start like a PNG or a JPEG.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some("PNG")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("JPEG")
    } else {
        None
    }
}

/// Reads a PNG or JPEG (by what the bytes are, not what the file is called) into an [`Image`].
pub fn decode(bytes: &[u8]) -> Result<Image> {
    ensure!(bytes.len() <= MAX_FILE, "that file is bigger than {} MB, which is more than a reference picture needs", MAX_FILE >> 20);
    let (w, h, rgba) = match sniff(bytes) {
        Some("PNG") => decode_png(bytes)?,
        Some(_) => decode_jpeg(bytes)?,
        None => bail!("only PNG and JPEG pictures are read"),
    };
    Ok(Image::from_rgba(w, h, rgba))
}

/// Whether a file's name says it is a picture Barro reads.
pub fn is_picture_name(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "jpe"))
}

/// One picture of the project.
#[derive(Clone)]
pub struct Picture {
    pub id: u32,
    pub name: String,
    /// The file it was read from, when it came from one.
    pub path: Option<String>,
    /// The file's bytes as they came, kept for saving inside the project. `None` once a picture is only linked and its file couldn't be read.
    pub bytes: Option<Arc<Vec<u8>>>,
    /// The pixels, or `None` while they are being read or when they couldn't be.
    pub image: Option<Arc<Image>>,
    /// Why it has no pixels, when that is so.
    pub problem: Option<String>,
    pub place: Option<Placement>,
}

impl Picture {
    /// Whether the two are the same as far as undo is concerned: what it is and where it lies, not whether its pixels have been read yet.
    pub fn same(&self, o: &Picture) -> bool {
        let bytes = match (&self.bytes, &o.bytes) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        self.id == o.id && self.name == o.name && self.path == o.path && self.place == o.place && bytes
    }

    pub fn aspect(&self) -> f32 {
        self.image.as_ref().map_or(1.0, |i| i.aspect())
    }
}

/// What the pinboard keeps together: the pictures, and how the project keeps them.
pub struct Book {
    pub list: Vec<Picture>,
    next: u32,
    /// Whether a save puts each picture's file inside the project (the default) or only links it by path.
    pub inside: bool,
}

impl Default for Book {
    fn default() -> Book {
        Book { list: Vec::new(), next: 1, inside: true }
    }
}

impl Book {
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn full(&self) -> bool {
        self.list.len() >= MAX_PICTURES
    }

    pub fn get(&self, id: u32) -> Option<&Picture> {
        self.list.iter().find(|p| p.id == id)
    }

    pub fn get_mut(&mut self, id: u32) -> Option<&mut Picture> {
        self.list.iter_mut().find(|p| p.id == id)
    }

    /// Takes a read picture in. Returns its number.
    pub fn add(&mut self, name: String, path: Option<String>, bytes: Option<Arc<Vec<u8>>>, image: Option<Arc<Image>>, problem: Option<String>) -> u32 {
        let id = self.next;
        self.next += 1;
        self.list.push(Picture { id, name, path, bytes, image, problem, place: None });
        id
    }

    pub fn remove(&mut self, id: u32) {
        self.list.retain(|p| p.id != id);
    }

    /// Whether a picture is kept inside the project when it is saved: a pasted one has no file to link, so it always is.
    pub fn kept_inside(&self, p: &Picture) -> bool {
        self.inside || p.path.is_none()
    }

    /// The settings the project keeps (all but the files themselves).
    pub fn to_json(&self) -> serde_json::Value {
        if self.list.is_empty() {
            return serde_json::Value::Null;
        }
        let pictures: Vec<_> = self
            .list
            .iter()
            .map(|p| serde_json::json!({ "id": p.id, "name": p.name, "path": p.path, "inside": self.kept_inside(p), "place": p.place }))
            .collect();
        serde_json::json!({ "inside": self.inside, "pictures": pictures })
    }

    /// The files to save inside the project: a picture's number and its bytes.
    pub fn blobs(&self) -> Vec<(u32, Arc<Vec<u8>>)> {
        self.list.iter().filter(|p| self.kept_inside(p)).filter_map(|p| p.bytes.clone().map(|b| (p.id, b))).collect()
    }
}

/// A picture as a project describes it, before its pixels are read.
#[derive(Deserialize)]
struct Saved {
    id: u32,
    #[serde(default)]
    name: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    inside: bool,
    #[serde(default)]
    place: Option<Placement>,
}

/// A picture of an opened project, read on the worker: its bytes and pixels, or why it couldn't be.
pub struct Opened {
    pub id: u32,
    pub name: String,
    pub path: Option<String>,
    pub place: Option<Placement>,
    pub bytes: Option<Arc<Vec<u8>>>,
    pub image: Result<Arc<Image>, String>,
}

/// The pictures of a project's settings and files, each read (a linked one from its path, then from beside the project when it isn't
/// where it was). Run it on a worker.
pub fn open(settings: &serde_json::Value, blobs: &[(u32, Arc<Vec<u8>>)], project_dir: Option<&Path>) -> (bool, Vec<Opened>) {
    let refs = &settings["refs"];
    let inside = refs["inside"].as_bool().unwrap_or(true);
    let saved: Vec<Saved> = refs["pictures"].as_array().map(|a| a.iter().filter_map(|v| serde_json::from_value(v.clone()).ok()).collect()).unwrap_or_default();
    let mut out = Vec::new();
    for s in saved.into_iter().take(MAX_PICTURES) {
        let mut name = s.name.clone();
        let from_blob = blobs.iter().find(|(id, _)| *id == s.id).map(|(_, b)| b.clone());
        let bytes: Result<Arc<Vec<u8>>, String> = match (from_blob, &s.path) {
            (Some(b), _) => Ok(b),
            (None, Some(p)) => read_linked(p, project_dir).map(Arc::new),
            (None, None) => Err("its file isn't in the project".to_string()),
        };
        if name.is_empty() {
            name = s.path.as_deref().and_then(|p| Path::new(p).file_name()).map_or_else(|| format!("Picture {}", s.id), |n| n.to_string_lossy().into_owned());
        }
        let (bytes, image) = match bytes {
            Ok(b) => {
                let image = decode(&b).map(Arc::new).map_err(|e| format!("{e:#}"));
                (Some(b), image)
            }
            Err(e) => (None, Err(e)),
        };
        // A picture that was linked and is now read keeps its path; one that was inside has its bytes with it.
        let _ = s.inside;
        out.push(Opened { id: s.id, name, path: s.path, place: s.place, bytes, image });
    }
    (inside, out)
}

fn read_linked(path: &str, project_dir: Option<&Path>) -> Result<Vec<u8>, String> {
    let p = Path::new(path);
    let try_read = |p: &Path| -> Result<Vec<u8>, std::io::Error> {
        let len = std::fs::metadata(p)?.len();
        if len as usize > MAX_FILE {
            return Err(std::io::Error::other("too big"));
        }
        std::fs::read(p)
    };
    match try_read(p) {
        Ok(b) => Ok(b),
        Err(first) => {
            // Moved along with the project: the same file name beside it.
            if let (Some(dir), Some(name)) = (project_dir, p.file_name())
                && let Ok(b) = try_read(&dir.join(name))
            {
                return Ok(b);
            }
            Err(format!("its file {path} can't be read here ({first})"))
        }
    }
}

impl Book {
    /// Puts an opened project's pictures in place of what the pinboard held.
    pub fn install(&mut self, inside: bool, opened: Vec<Opened>) {
        self.list.clear();
        self.inside = inside;
        self.next = opened.iter().map(|o| o.id + 1).max().unwrap_or(1).max(1);
        for o in opened {
            let (image, problem) = match o.image {
                Ok(i) => (Some(i), None),
                Err(e) => (None, Some(e)),
            };
            self.list.push(Picture { id: o.id, name: o.name, path: o.path, bytes: o.bytes, image, problem, place: o.place });
        }
    }
}

/// One picture as the card draws it: where its corners are and how strongly it shows.
#[derive(Clone)]
pub struct QuadDraw {
    pub id: u32,
    pub image: Arc<Image>,
    pub middle: Vec3,
    /// Half the picture's width and half its height, as world vectors (the first already turned over when it is flipped).
    pub half_across: Vec3,
    pub half_up: Vec3,
    pub alpha: f32,
    pub in_front: bool,
}

impl QuadDraw {
    /// What the draw depends on, for deciding whether the view has to be drawn again.
    pub fn key(&self) -> (u32, usize, [f32; 10], bool) {
        (self.id, Arc::as_ptr(&self.image) as usize, [self.middle.x, self.middle.y, self.middle.z, self.half_across.x, self.half_across.y, self.half_across.z, self.half_up.x, self.half_up.y, self.half_up.z, self.alpha], self.in_front)
    }
}

/// How far the camera is off a plane's axis, in degrees, and which end of the axis it is at (true for the end the picture faces).
pub fn off_axis(cam: &OrbitCamera, middle: Vec3, face: Face) -> (f32, bool) {
    let (_, _, out) = face.axes();
    let to_eye = cam.towards_eye(middle);
    let c = to_eye.dot(out);
    (c.abs().clamp(0.0, 1.0).acos().to_degrees(), c >= 0.0)
}

/// The pictures to draw for this camera: the placed, shown ones the camera is near enough to the axis of, as the card wants them.
pub fn draws(book: &Book, cam: &OrbitCamera) -> Vec<QuadDraw> {
    let mut out = Vec::new();
    for p in &book.list {
        let (Some(place), Some(image)) = (&p.place, &p.image) else { continue };
        if !place.shown || place.opacity <= 0.0 {
            continue;
        }
        let middle = place.middle();
        let (off, facing) = off_axis(cam, middle, place.face);
        if !facing && !place.both_ends {
            continue;
        }
        let alpha = place.opacity.clamp(0.0, 1.0) * fade(off);
        if alpha <= 0.002 {
            continue;
        }
        let (right, up, _) = place.face.axes();
        let half_w = place.width * 0.5;
        let half_h = half_w / image.aspect().max(1e-3);
        out.push(QuadDraw { id: p.id, image: image.clone(), middle, half_across: right * if place.flip { -half_w } else { half_w }, half_up: up * half_h, alpha, in_front: place.in_front });
    }
    out
}

/// Where a point of the picture's own corners (-1 to 1 across and up) is in the world.
#[cfg(test)]
pub fn corner(q: &QuadDraw, across: f32, up: f32) -> Vec3 {
    q.middle + q.half_across * across + q.half_up * up
}

/// A short name for a picture made from the clipboard, in the order they were made.
pub fn pasted_name(n: usize) -> String {
    format!("Pasted picture {n}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_of(w: u32, h: u32) -> Vec<u8> {
        let px: Vec<u8> = (0..w * h).flat_map(|i| [(i % w * 255 / w) as u8, (i / w * 255 / h) as u8, 90, 255]).collect();
        crate::io::png::encode(w, h, &px).unwrap()
    }

    #[test]
    fn a_picture_fades_out_as_the_camera_turns_off_its_axis() {
        assert_eq!(fade(0.0), 1.0);
        assert_eq!(fade(FULL_WITHIN), 1.0);
        assert_eq!(fade(GONE_BEYOND), 0.0);
        assert_eq!(fade(90.0), 0.0);
        let mut last = 1.0;
        for d in 8..=34 {
            let f = fade(d as f32);
            assert!(f <= last, "it only ever fades: {d} degrees is {f}, after {last}");
            last = f;
        }
        assert!(fade(21.0) > 0.4 && fade(21.0) < 0.6, "about half way between");
    }

    #[test]
    fn a_picture_shows_from_the_end_it_faces_and_from_the_far_end_only_when_asked() {
        let mut book = Book::default();
        let img = Arc::new(decode(&png_of(8, 4)).unwrap());
        let id = book.add("a".into(), None, None, Some(img), None);
        book.get_mut(id).unwrap().place = Some(Placement { face: Face::Front, ..Placement::default() });
        let mut cam = OrbitCamera::default();
        cam.rot = Snap::Front.rotation();
        assert_eq!(draws(&book, &cam).len(), 1, "seen from the front");
        cam.rot = Snap::Back.rotation();
        assert_eq!(draws(&book, &cam).len(), 0, "not from behind");
        book.get_mut(id).unwrap().place.as_mut().unwrap().both_ends = true;
        assert_eq!(draws(&book, &cam).len(), 1, "from behind when asked");
        cam.rot = Snap::Right.rotation();
        assert_eq!(draws(&book, &cam).len(), 0, "side on it is gone");
        // Ten degrees round from the front is still all there; thirty is nearly gone.
        cam.rot = glam::Quat::from_rotation_y(10f32.to_radians());
        let near = draws(&book, &cam);
        assert_eq!(near.len(), 1);
        assert!(near[0].alpha > 0.5, "nearly full: {}", near[0].alpha);
        cam.rot = glam::Quat::from_rotation_y(30f32.to_radians());
        let far = draws(&book, &cam);
        assert!(far.is_empty() || far[0].alpha < 0.1, "nearly gone");
    }

    #[test]
    fn the_side_and_top_views_look_at_their_own_planes() {
        for face in Face::ALL {
            let mut book = Book::default();
            let id = book.add("a".into(), None, None, Some(Arc::new(decode(&png_of(4, 4)).unwrap())), None);
            book.get_mut(id).unwrap().place = Some(Placement { face, ..Placement::default() });
            for other in Face::ALL {
                let mut cam = OrbitCamera::default();
                cam.rot = other.snap().rotation();
                assert_eq!(draws(&book, &cam).len(), usize::from(other == face), "{face:?} seen from {other:?}");
            }
        }
    }

    #[test]
    fn a_hidden_or_clear_or_unplaced_picture_draws_nothing_and_a_locked_one_does_not_move() {
        let mut book = Book::default();
        let id = book.add("a".into(), None, None, Some(Arc::new(decode(&png_of(4, 4)).unwrap())), None);
        let mut cam = OrbitCamera::default();
        cam.rot = Snap::Front.rotation();
        assert!(draws(&book, &cam).is_empty(), "not placed");
        let place = book.get_mut(id).unwrap();
        place.place = Some(Placement::default());
        assert_eq!(draws(&book, &cam).len(), 1);
        let place = book.get_mut(id).unwrap().place.as_mut().unwrap();
        place.shown = false;
        assert!(draws(&book, &cam).is_empty(), "the eye is off");
        let place = book.get_mut(id).unwrap().place.as_mut().unwrap();
        place.shown = true;
        place.opacity = 0.0;
        assert!(draws(&book, &cam).is_empty(), "fully clear");
        let place = book.get_mut(id).unwrap().place.as_mut().unwrap();
        place.opacity = 0.5;
        place.locked = true;
        assert!(!place.nudge(1.0, 1.0) && !place.scale(2.0));
        assert_eq!((place.offset, place.width), ([0.0; 3], 2.0));
        place.locked = false;
        assert!(place.nudge(1.0, -2.0) && place.scale(2.0));
        assert_eq!((place.offset, place.width), ([1.0, -2.0, 0.0], 4.0));
    }

    #[test]
    fn a_fitted_picture_is_centred_on_the_model_and_a_bit_taller_than_it() {
        // A model 2 wide, 4 tall and 1 deep, off to one side; the side view's picture runs along the depth, so its height is the 4.
        let (min, max) = (Vec3::new(0.0, -1.0, -3.0), Vec3::new(2.0, 3.0, -2.0));
        let p = Placement::fitted(Face::Side, min, max, 0.5);
        let m = p.middle();
        let centre = (min + max) * 0.5;
        assert!((m - centre).length() < 1e-5, "the middle is the model's: {m}");
        assert!((p.width - 4.0 * 1.08 * 0.5).abs() < 1e-4, "width is height times shape: {}", p.width);
        // From above the up of the picture is the model's depth, not its height.
        let top = Placement::fitted(Face::Top, min, max, 1.0);
        assert!((top.width - 1.08).abs() < 1e-4, "{}", top.width);
    }

    #[test]
    fn flipping_turns_the_picture_over_and_the_corners_follow() {
        let mut book = Book::default();
        let id = book.add("a".into(), None, None, Some(Arc::new(decode(&png_of(8, 4)).unwrap())), None);
        book.get_mut(id).unwrap().place = Some(Placement { width: 4.0, ..Placement::default() });
        let mut cam = OrbitCamera::default();
        cam.rot = Snap::Front.rotation();
        let a = draws(&book, &cam)[0].clone();
        assert!((corner(&a, 1.0, 1.0) - Vec3::new(2.0, 1.0, 0.0)).length() < 1e-5, "twice as wide as tall: {}", corner(&a, 1.0, 1.0));
        book.get_mut(id).unwrap().place.as_mut().unwrap().flip = true;
        let b = draws(&book, &cam)[0].clone();
        assert!((corner(&b, 1.0, 1.0) - Vec3::new(-2.0, 1.0, 0.0)).length() < 1e-5);
    }

    #[test]
    fn pngs_come_back_in_every_colour_type_and_jpegs_and_junk_are_told_apart() {
        let img = decode(&png_of(16, 8)).unwrap();
        assert_eq!((img.w, img.h), (16, 8));
        assert_eq!(img.mips.len(), 5, "16 wide: 16, 8, 4, 2, 1");
        assert_eq!(img.mips[4].len(), 4);
        // A grey picture with a palette-free header, written with the png crate.
        let mut grey = Vec::new();
        {
            let mut e = png::Encoder::new(&mut grey, 4, 2);
            e.set_color(png::ColorType::Grayscale);
            e.set_depth(png::BitDepth::Eight);
            e.write_header().unwrap().write_image_data(&[0, 50, 100, 150, 200, 250, 10, 20]).unwrap();
        }
        let g = decode(&grey).unwrap();
        assert_eq!(&g.rgba()[4..8], [50, 50, 50, 255]);
        assert!(decode(b"GIF89a....").err().unwrap().to_string().contains("PNG and JPEG"));
        assert!(decode(&png_of(8, 8)[..40]).is_err(), "cut short");
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("JPEG"));
    }

    #[test]
    fn a_picture_bigger_than_the_limit_is_shrunk_to_it_with_its_shape_kept() {
        let (w, h, px) = shrink(4096, 1024, vec![200; 4096 * 1024 * 4], MAX_SIDE);
        assert_eq!((w, h), (2048, 512));
        assert!(px.iter().all(|&v| v == 200), "an even picture stays even");
        let (w, h, _) = shrink(100, 50, vec![0; 100 * 50 * 4], MAX_SIDE);
        assert_eq!((w, h), (100, 50), "a small one is left alone");
    }

    #[test]
    fn a_photo_held_on_its_side_is_stood_up_by_its_orientation() {
        // 2 x 1: left red, right blue. Orientation 6 turns it a quarter clockwise: 1 x 2, red on top.
        let px = vec![255, 0, 0, 255, 0, 0, 255, 255];
        let (w, h, out) = orient(2, 1, px.clone(), 6);
        assert_eq!((w, h), (1, 2));
        assert_eq!(&out[..4], [255, 0, 0, 255]);
        assert_eq!(&out[4..], [0, 0, 255, 255]);
        let (w, h, out) = orient(2, 1, px.clone(), 3);
        assert_eq!((w, h), (2, 1));
        assert_eq!(&out[..4], [0, 0, 255, 255], "turned half way, the blue is first");
        // A little-endian EXIF block naming orientation 6.
        let mut exif = b"Exif\0\0II*\0".to_vec();
        exif.extend_from_slice(&8u32.to_le_bytes());
        exif.extend_from_slice(&1u16.to_le_bytes());
        exif.extend_from_slice(&[0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0]);
        assert_eq!(exif_orientation(&exif), 6);
        assert_eq!(exif_orientation(b"nonsense"), 1);
    }

    #[test]
    fn the_settings_round_trip_and_a_linked_picture_is_read_again_from_its_path() {
        let dir = std::env::temp_dir().join(format!("barro-refs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("ref.png");
        std::fs::write(&file, png_of(8, 8)).unwrap();
        let mut book = Book::default();
        let bytes = Arc::new(png_of(8, 4));
        let a = book.add("inside".into(), None, Some(bytes.clone()), Some(Arc::new(decode(&bytes).unwrap())), None);
        let b = book.add("linked".into(), Some(file.to_string_lossy().into_owned()), Some(Arc::new(png_of(8, 8))), None, None);
        book.get_mut(a).unwrap().place = Some(Placement { face: Face::Side, opacity: 0.3, locked: true, ..Placement::default() });
        // Inside: both go in the file. Linked: only the one with no path does.
        assert_eq!(book.blobs().len(), 2);
        book.inside = false;
        assert_eq!(book.blobs().iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![a], "a pasted picture has nothing to link");
        let settings = serde_json::json!({ "refs": book.to_json() });
        let (inside, opened) = open(&settings, &book.blobs(), Some(&dir));
        assert!(!inside);
        assert_eq!(opened.len(), 2);
        assert_eq!(opened[0].place.as_ref().unwrap().face, Face::Side);
        assert!(opened[0].place.as_ref().unwrap().locked);
        assert!(opened[0].image.is_ok());
        assert_eq!(opened[1].id, b);
        assert_eq!(opened[1].image.as_ref().unwrap().w, 8, "read again from its path");
        // The file moved away with the project: the same name beside the project is found.
        let other = dir.join("moved");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::copy(&file, other.join("ref.png")).unwrap();
        std::fs::remove_file(&file).unwrap();
        let (_, again) = open(&settings, &book.blobs(), Some(&other));
        assert!(again[1].image.is_ok(), "found beside the project");
        let (_, gone) = open(&settings, &book.blobs(), None);
        assert!(gone[1].image.as_ref().err().unwrap().contains("can't be read"), "missing is said");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_project_with_no_pictures_saves_no_settings_for_them() {
        assert!(Book::default().to_json().is_null());
        let (inside, none) = open(&serde_json::json!({}), &[], None);
        assert!(inside && none.is_empty());
    }

    /// A 16 x 8 JPEG, red on the left to blue on the right.
    const TINY_JPEG: &str = "/9j/4AAQSkZJRgABAQAAAAAAAAD/2wBDAAYEBQYFBAYGBQYHBwYIChAKCgkJChQODwwQFxQYGBcUFhYaHSUfGhsjHBYWICwgIyYnKSopGR8tMC0oMCUoKSj/2wBDAQcHBwoIChMKChMoGhYaKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCj/wAARCAAIABADASIAAhEBAxEB/8QAFQABAQAAAAAAAAAAAAAAAAAAAAf/xAAWEAEBAQAAAAAAAAAAAAAAAAAAFWL/xAAVAQEBAAAAAAAAAAAAAAAAAAAFB//EABkRAAEFAAAAAAAAAAAAAAAAAAAFFlOR8P/aAAwDAQACEQMRAD8AjdnRZ0CtM1Jj1DLsU5NZ/9k=";

    #[test]
    fn a_jpeg_is_read_by_what_it_is_not_what_it_is_called() {
        use base64::Engine;
        let bytes = base64::engine::general_purpose::STANDARD.decode(TINY_JPEG).unwrap();
        assert_eq!(sniff(&bytes), Some("JPEG"));
        let img = decode(&bytes).unwrap();
        assert_eq!((img.w, img.h), (16, 8));
        let px = img.rgba();
        assert!(px[0] > 200 && px[2] < 80, "red at the left: {:?}", &px[..4]);
        let last = (7 * 16 + 15) * 4;
        assert!(px[last + 2] > 200 && px[last] < 80, "blue at the right: {:?}", &px[last..last + 4]);
        assert_eq!(px[3], 255);
    }
}
