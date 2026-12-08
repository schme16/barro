//! Undo that lasts a long session.
//!
//! A stroke used to keep its before picture as plain floats, so 512 MB held a few hundred strokes
//! of a dense model and then let the oldest go. Now each step is packed once it's no longer the
//! one you'd undo next: sorted by vertex, the changes split into byte planes (all the exponent
//! bytes together, and so on) and run through lz4, which loses nothing, so a hundred undos and
//! redos never drift the model. Packing and unpacking happen on a worker thread. Only the step on
//! top of each stack is kept as floats, so undo and redo are the same swap as before and the
//! window never waits for lz4; the step below is unpacked in the background as soon as the top
//! one is used.
//!
//! A change of topology (a voxel remesh, a new multiresolution level, dynamic topology) can't be a
//! list of moved points, so it is a whole-mesh before and after, kept in chunks of 65 thousand
//! points or triangles (and a chunk that didn't change is shared between the two sides). Undoing
//! one unpacks the other side and builds its adjacency on the worker, and the window swaps the
//! finished mesh in; until then the model stays as it was and sculpting waits ([`History::busy`]).
//!
//! The same steps are the timeline you can scrub ([`History::goto`] walks to a place in it, a few steps a frame, the window
//! showing whatever is ready), and a pin ([`History::pin`]) keeps one packed copy of the points to paint back later with
//! the History brush. Neither is saved with the project, as the steps aren't.
//!
//! The whole of it lives in a memory budget ([`Settings`]): when the steps together go over it the
//! oldest are let go, always keeping the newest to undo. Each object has a history of its own, and they share the one
//! budget ([`share_budget`]): the oldest step of any of them goes first, and each keeps its newest.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::Instant;

use glam::Vec3;
use serde::{Deserialize, Serialize};

use crate::brush::{Dirty, Step};
use crate::hide::Change;
use crate::io::snapshot::{PageCache, PageSnap};
use crate::mesh::SculptMesh;
use crate::multires::Multires;

/// Step numbers, counted across every history in the window, so the age of a step in one object can be told from a step in another.
static STEP_IDS: AtomicU64 = AtomicU64::new(1);

/// Points, triangles or mask values per packed chunk of a whole mesh.
const CHUNK: usize = 1 << 16;

// ---------------------------------------------------------------------------------------------
// Packing

/// A run of 32-bit values, as byte planes through lz4 (or the planes alone when lz4 doesn't help).
#[derive(Clone, PartialEq)]
struct Blob {
    words: usize,
    lz4: bool,
    data: Vec<u8>,
}

impl Blob {
    fn pack(words: &[u32]) -> Blob {
        let n = words.len();
        let mut planes = vec![0u8; n * 4];
        for (k, plane) in planes.chunks_exact_mut(n.max(1)).enumerate().take(4) {
            for (b, w) in plane.iter_mut().zip(words) {
                *b = (w >> (8 * k)) as u8;
            }
        }
        let packed = lz4_flex::block::compress(&planes);
        if packed.len() < planes.len() { Blob { words: n, lz4: true, data: packed } } else { Blob { words: n, lz4: false, data: planes } }
    }

    fn unpack(&self) -> Option<Vec<u32>> {
        let n = self.words;
        let planes = if self.lz4 { lz4_flex::block::decompress(&self.data, n * 4).ok()? } else { self.data.clone() };
        if planes.len() != n * 4 {
            return None;
        }
        let mut out = vec![0u32; n];
        for (k, plane) in planes.chunks_exact(n.max(1)).enumerate().take(4) {
            for (w, b) in out.iter_mut().zip(plane) {
                *w |= (*b as u32) << (8 * k);
            }
        }
        Some(out)
    }

    fn bytes(&self) -> usize {
        self.data.len() + std::mem::size_of::<Blob>()
    }
}

fn floats(v: &[f32]) -> Vec<u32> {
    v.iter().map(|f| f.to_bits()).collect()
}

/// Each 64-bit word as its low half then its high half, so the byte planes line up.
fn u64_words(v: &[u64]) -> Vec<u32> {
    v.iter().flat_map(|w| [*w as u32, (*w >> 32) as u32]).collect()
}

fn words_u64(w: &[u32]) -> Vec<u64> {
    w.chunks_exact(2).map(|p| p[0] as u64 | (p[1] as u64) << 32).collect()
}

fn unfloats(w: Vec<u32>) -> Vec<f32> {
    w.into_iter().map(f32::from_bits).collect()
}

/// x, then y, then z, so each run of bytes is one coordinate of neighbouring points.
fn vec3_words(v: &[Vec3]) -> Vec<u32> {
    let mut w = Vec::with_capacity(v.len() * 3);
    for k in 0..3 {
        w.extend(v.iter().map(|p| p[k].to_bits()));
    }
    w
}

fn words_vec3(w: &[u32]) -> Vec<Vec3> {
    let n = w.len() / 3;
    (0..n).map(|i| Vec3::new(f32::from_bits(w[i]), f32::from_bits(w[n + i]), f32::from_bits(w[2 * n + i]))).collect()
}

/// Each index as the step from the same corner of the triangle before, folded so small steps
/// either way are small numbers.
fn tri_words(t: &[[u32; 3]]) -> Vec<u32> {
    let mut w = Vec::with_capacity(t.len() * 3);
    let mut prev = [0u32; 3];
    for tri in t {
        for k in 0..3 {
            let d = tri[k].wrapping_sub(prev[k]) as i32;
            w.push(((d << 1) ^ (d >> 31)) as u32);
        }
        prev = *tri;
    }
    w
}

fn words_tris(w: &[u32]) -> Vec<[u32; 3]> {
    let mut out = Vec::with_capacity(w.len() / 3);
    let mut prev = [0u32; 3];
    for c in w.chunks_exact(3) {
        let mut tri = [0u32; 3];
        for k in 0..3 {
            let d = ((c[k] >> 1) as i32) ^ -((c[k] & 1) as i32);
            tri[k] = prev[k].wrapping_add(d as u32);
        }
        out.push(tri);
        prev = tri;
    }
    out
}

/// How many triangle slots of a step go in between looks at the clock.
const SLICE_TRIS: usize = 1024;

/// How long the window gives one frame to a step's triangles, in microseconds (a very big stroke of dynamic topology goes in over a few frames).
/// The frame also finds the normals of, sends and draws what the slice moved, so a slice of a millisecond or so keeps the whole frame near 8 ms of work
/// (3 ms slices took it to 17 to 20 ms on 1.3 million triangles); the price is a longer walk for a stroke of a few hundred thousand slots.
const SLICE_US: u64 = 1000;

/// How far a step has been applied (see [`Delta::apply_until`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct Cursor {
    verts: usize,
    tris: usize,
}

/// A step as the history keeps it: for each vertex it changed, the bits of the old value xor the
/// bits of the new. Applying it to either side gives the other, exactly, so one list serves undo
/// and redo and nothing is written back but the mesh. The two values share their sign, their
/// exponent and the top of their mantissa, so the xor is mostly zeros and packs to about 0.4 of the
/// plain floats (0.6 when the old values are packed as they are).
#[derive(Default)]
pub struct Delta {
    pub verts: Vec<u32>,
    /// The three coordinates' bits, as floats only for the look of the type.
    pub pos: Vec<Vec3>,
    pub mask: Vec<f32>,
    /// The points' colours (`colour.rs`), old xor new, a point of `verts` each.
    pub colour: Vec<u32>,
    /// Triangles hidden or shown: the words that changed and their xor (`hide.rs`).
    pub hide: Change,
    /// Triangles put in a set (or out of one): the triangles that changed and the xor of their numbers (`faceset.rs`).
    pub sets: crate::faceset::Change,
    /// Triangle slots dynamic topology wrote, in order, and each one's corners old xor new (`topo.rs`).
    pub tris: Vec<u32>,
    pub tri: Vec<[u32; 3]>,
    /// The points' layers (`layers.rs`), a row a point of `verts`, old xor new.
    pub layers: Vec<f32>,
    /// The object was moved, turned or scaled: the bits of its old placement xor its new (12 numbers), or `None`.
    pub place: Option<[u32; 12]>,
    /// The sculpt layers were changed (a strength, a layer added, taken out, merged, moved): see `sculptlayers.rs`.
    pub edit: Option<Arc<crate::sculptlayers::Edit>>,
    /// A skeleton's joints moved with the points (a pose by bones): each joint's number and its old position and turn xor its new (`skeleton.rs`).
    pub skel: Option<Arc<crate::skeleton::Moved>>,
    /// A stroke of the skin's weight brush: the points it touched and their two words, old xor new (`skeleton.rs`).
    pub weights: Option<Arc<crate::skeleton::WeightXor>>,
    /// A rig was made, or taken away (Rig it): the skeleton and skin on the other side, swapped with the window's (`rig.rs`).
    pub rig: Option<Arc<crate::rig::Edit>>,
    /// Lines drawn on the clay were added, taken away or cleared: the model's lines on the other side, swapped with its own (`lines.rs`).
    pub lines: Option<Arc<crate::lines::Edit>>,
}

/// A placement as the twelve numbers of its columns, for the xor a step keeps.
pub fn place_bits(a: glam::Affine3A) -> [u32; 12] {
    a.to_cols_array().map(f32::to_bits)
}

/// The placement `bits` make, which is how undo and redo carry a move out.
pub fn place_from_bits(bits: [u32; 12]) -> glam::Affine3A {
    glam::Affine3A::from_cols_array(&bits.map(f32::from_bits))
}

fn flip(a: f32, b: f32) -> f32 {
    f32::from_bits(a.to_bits() ^ b.to_bits())
}

impl Delta {
    /// The step a stroke or mask operation made (old values), against the mesh as it is now (new ones).
    pub fn from_step(step: Step, mesh: &SculptMesh) -> Delta {
        let Step { verts, mut pos, mut mask, mut colour, sets_tris, sets_old, tris, mut tri, mut layers } = step;
        // A pose lets go of a million points at once, and walking them one by one on the window's thread took 5 ms or more of its last frame.
        let against = |(v, p): (&u32, &mut Vec3)| {
            let now = mesh.pos[*v as usize];
            *p = Vec3::new(flip(p.x, now.x), flip(p.y, now.y), flip(p.z, now.z));
        };
        if verts.len() > 100_000 {
            use rayon::prelude::*;
            verts.par_iter().zip(pos.par_iter_mut()).for_each(against);
        } else {
            verts.iter().zip(&mut pos).for_each(against);
        }
        for (v, m) in verts.iter().zip(&mut mask) {
            *m = flip(*m, mesh.mask.get(*v as usize));
        }
        for (v, c) in verts.iter().zip(&mut colour) {
            *c ^= mesh.colour.get(*v as usize);
        }
        if !layers.is_empty() {
            let (width, mut now) = (mesh.layers.width(), Vec::new());
            for (v, row) in verts.iter().zip(layers.chunks_mut(width.max(1))) {
                now.clear();
                mesh.layers.read_row(*v as usize, &mut now);
                for (o, n) in row.iter_mut().zip(&now) {
                    *o = flip(*o, *n);
                }
            }
        }
        // The numbers a stroke painted over, against what the triangles hold now.
        let xor = sets_tris.iter().zip(&sets_old).map(|(&t, &old)| old ^ mesh.sets.id(t as usize)).collect();
        for (s, t) in tris.iter().zip(&mut tri) {
            let now = mesh.tris[*s as usize];
            *t = [t[0] ^ now[0], t[1] ^ now[1], t[2] ^ now[2]];
        }
        Delta { verts, pos, mask, colour, hide: Change::default(), sets: crate::faceset::Change { tris: sets_tris, xor }, tris, tri, layers, place: None, edit: None, skel: None, weights: None, rig: None, lines: None }
    }

    /// Takes the mesh to the other side of the step, whole. The changes join this frame's `dirty`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn apply(&self, mesh: &mut SculptMesh, dirty: &mut Dirty) {
        self.apply_until(mesh, dirty, &mut Cursor::default(), None, usize::MAX);
    }

    /// The same, a slice at a time: carries on from `at` until `until` has passed (it's looked at after each slice of the triangles, and at least one goes in each call)
    /// and says whether the step is wholly applied. Between calls the mesh is sound (every triangle slot is
    /// whole and its points' lists follow it) but part way between the two sides, so the window finishes each frame's changes as usual.
    /// A step with no triangles (an ordinary stroke) goes in `cap` points a call instead, since its cost is all in the points' normals and bounds.
    pub fn apply_until(&self, mesh: &mut SculptMesh, dirty: &mut Dirty, at: &mut Cursor, until: Option<std::time::Instant>, cap: usize) -> bool {
        if !self.mask.is_empty() {
            mesh.mask.ensure(mesh.pos.len());
        }
        if !self.colour.is_empty() {
            mesh.colour.ensure(mesh.pos.len());
        }
        // The points go in alongside the triangles, in the same share of each, so every frame's normals and bounds are about as much work.
        loop {
            let sliced = until.is_some() && !self.tris.is_empty();
            let te = if sliced { (at.tris + SLICE_TRIS).min(self.tris.len()) } else { self.tris.len() };
            let mut ve = if te == self.tris.len() { self.verts.len() } else { self.verts.len() * te / self.tris.len() };
            if self.tris.is_empty() {
                ve = ve.min(at.verts.saturating_add(cap.max(1)));
            }
            for i in at.verts..ve {
                let v = self.verts[i];
                if let Some(d) = self.pos.get(i) {
                    let p = &mut mesh.pos[v as usize];
                    *p = Vec3::new(flip(p.x, d.x), flip(p.y, d.y), flip(p.z, d.z));
                    dirty.note(v);
                }
                if let Some(m) = self.mask.get(i) {
                    mesh.mask.set(v as usize, flip(mesh.mask.get(v as usize), *m));
                    dirty.note_mask(v);
                }
                if let Some(c) = self.colour.get(i) {
                    mesh.colour.set(v as usize, mesh.colour.get(v as usize) ^ c);
                    dirty.note_mask(v);
                }
                self.flip_layers(mesh, i, v);
            dirty.note_layers(u64::MAX);
            }
            at.verts = ve;
            if te > at.tris {
                mesh.flip_tris(&self.tris[at.tris..te], &self.tri[at.tris..te], dirty);
                at.tris = te;
            }
            if at.tris >= self.tris.len() {
                if at.verts < self.verts.len() {
                    return false;
                }
                break;
            }
            if until.is_some_and(|t| std::time::Instant::now() >= t) {
                return false;
            }
        }
        if !self.hide.is_empty() {
            mesh.apply_hidden(&self.hide);
            dirty.note_hide();
        }
        if let Some(xor) = &self.place {
            dirty.note_place(xor);
        }
        if let Some(e) = &self.edit {
            e.apply(mesh);
            dirty.layer_edit = true;
        }
        if let Some(m) = &self.skel {
            dirty.skel.push(m.clone());
        }
        if let Some(w) = &self.weights {
            dirty.weights.push(w.clone());
        }
        if let Some(r) = &self.rig {
            dirty.rig.push(r.clone());
        }
        if let Some(l) = &self.lines {
            l.apply(mesh);
        }
        if !self.sets.is_empty() {
            for v in mesh.apply_face_sets(&self.sets) {
                dirty.note_set(v);
            }
        }
        true
    }

    /// Puts back what `apply_until` did so far (`at`): the same points and triangles again, which an xor undoes. Nothing else was
    /// done yet, since what is hidden and the face sets go in last.
    pub fn put_back(&self, mesh: &mut SculptMesh, dirty: &mut Dirty, at: Cursor) {
        self.apply_range(mesh, dirty, 0..at.verts, 0..at.tris);
    }

    /// Point `v` (the step's `i`th) takes its other side in every layer (`layers.rs`).
    fn flip_layers(&self, mesh: &mut SculptMesh, i: usize, v: u32) {
        if self.layers.is_empty() {
            return;
        }
        let width = mesh.layers.width();
        let (mut row, mut now) = (Vec::with_capacity(width), Vec::with_capacity(width));
        mesh.layers.read_row(v as usize, &mut now);
        row.extend(self.layers[i * width..(i + 1) * width].iter().zip(&now).map(|(&d, &n)| flip(n, d)));
        mesh.layers.write_row(v as usize, &row);
    }

    /// The points and triangles in these ranges, and nothing else.
    fn apply_range(&self, mesh: &mut SculptMesh, dirty: &mut Dirty, verts: std::ops::Range<usize>, tris: std::ops::Range<usize>) {
        if !self.mask.is_empty() {
            mesh.mask.ensure(mesh.pos.len());
        }
        if !self.colour.is_empty() {
            mesh.colour.ensure(mesh.pos.len());
        }
        for i in verts {
            let v = self.verts[i];
            if let Some(d) = self.pos.get(i) {
                let p = &mut mesh.pos[v as usize];
                *p = Vec3::new(flip(p.x, d.x), flip(p.y, d.y), flip(p.z, d.z));
                dirty.note(v);
            }
            if let Some(m) = self.mask.get(i) {
                mesh.mask.set(v as usize, flip(mesh.mask.get(v as usize), *m));
                dirty.note_mask(v);
            }
            if let Some(c) = self.colour.get(i) {
                mesh.colour.set(v as usize, mesh.colour.get(v as usize) ^ c);
                dirty.note_mask(v);
            }
            self.flip_layers(mesh, i, v);
            dirty.note_layers(u64::MAX);
        }
        if !tris.is_empty() {
            mesh.flip_tris(&self.tris[tris.clone()], &self.tri[tris], dirty);
        }
    }

    pub fn bytes(&self) -> usize {
        self.verts.len() * 4 + self.pos.len() * 12 + self.mask.len() * 4 + self.colour.len() * 4 + self.layers.len() * 4 + self.edit.as_ref().map_or(0, |e| e.bytes()) + self.hide.bytes() + self.sets.bytes() + self.tris.len() * 16 + self.weights.as_ref().map_or(0, |w| w.words.len() * 12 + w.swap.as_ref().map_or(0, |s| s.a.bytes() + s.b.bytes())) + self.rig.as_ref().map_or(0, |r| r.bytes()) + self.lines.as_ref().map_or(0, |l| l.bytes())
    }
}

/// A stroke's step, packed. The vertices come back in ascending order, which applies the same.
pub struct PackedStep {
    n: usize,
    verts: Blob,
    pos: Option<Blob>,
    mask: Option<Blob>,
    colour: Option<Blob>,
    /// The words of hidden triangles that changed (as gaps), and what they changed by.
    hide: Option<(Blob, Blob)>,
    /// The triangles whose face set changed (as gaps), and the xor of their numbers.
    sets: Option<(Blob, Blob)>,
    /// Triangle slots (as gaps) and their corners' xor, one plane a corner.
    tris: Option<(Blob, Blob)>,
    /// The layers' rows, xor'd, and how wide a row is.
    layers: Option<(usize, Blob)>,
    /// The object's placement, old xor new.
    place: Option<[u32; 12]>,
    /// A change to the sculpt layers (kept as it is: it is small, or holds a layer's own numbers).
    edit: Option<Arc<crate::sculptlayers::Edit>>,
    /// The joints a pose by bones moved (kept as they are: a few numbers a joint).
    skel: Option<Arc<crate::skeleton::Moved>>,
    /// A weight brush stroke (kept as it is: a few numbers a point it touched).
    weights: Option<Arc<crate::skeleton::WeightXor>>,
    /// A rig made or taken away (kept as it is: the skeleton and the shared skin).
    rig: Option<Arc<crate::rig::Edit>>,
    /// Lines drawn on the clay, added or taken away (kept as they are: a few numbers).
    lines: Option<Arc<crate::lines::Edit>>,
}

impl PackedStep {
    pub fn pack(step: Delta) -> PackedStep {
        let n = step.verts.len();
        let Delta { mut verts, mut pos, mut mask, mut colour, hide, sets, mut tris, mut tri, mut layers, place, edit, skel, weights, rig, lines } = step;
        if !tris.windows(2).all(|w| w[0] < w[1]) {
            let mut order: Vec<u32> = (0..tris.len() as u32).collect();
            order.sort_unstable_by_key(|&i| tris[i as usize]);
            tris = order.iter().map(|&i| tris[i as usize]).collect();
            tri = order.iter().map(|&i| tri[i as usize]).collect();
        }
        if !verts.windows(2).all(|w| w[0] < w[1]) {
            let mut order: Vec<u32> = (0..n as u32).collect();
            order.sort_unstable_by_key(|&i| verts[i as usize]);
            verts = order.iter().map(|&i| verts[i as usize]).collect();
            if !pos.is_empty() {
                pos = order.iter().map(|&i| pos[i as usize]).collect();
            }
            if !mask.is_empty() {
                mask = order.iter().map(|&i| mask[i as usize]).collect();
            }
            if !colour.is_empty() {
                colour = order.iter().map(|&i| colour[i as usize]).collect();
            }
            if !layers.is_empty() {
                let w = layers.len() / n;
                layers = order.iter().flat_map(|&i| layers[i as usize * w..(i as usize + 1) * w].iter().copied()).collect();
            }
        }
        let mut prev = 0;
        let gaps: Vec<u32> = verts.iter().map(|&v| v - std::mem::replace(&mut prev, v)).collect();
        PackedStep {
            n,
            verts: Blob::pack(&gaps),
            pos: (!pos.is_empty()).then(|| Blob::pack(&vec3_words(&pos))),
            mask: (!mask.is_empty()).then(|| Blob::pack(&floats(&mask))),
            colour: (!colour.is_empty()).then(|| Blob::pack(&colour)),
            hide: (!hide.is_empty()).then(|| {
                let mut prev = 0;
                let gaps: Vec<u32> = hide.words.iter().map(|&w| w - std::mem::replace(&mut prev, w)).collect();
                (Blob::pack(&gaps), Blob::pack(&u64_words(&hide.xor)))
            }),
            sets: (!sets.is_empty()).then(|| {
                let mut pairs: Vec<(u32, u16)> = sets.tris.iter().copied().zip(sets.xor.iter().copied()).collect();
                pairs.sort_unstable_by_key(|p| p.0);
                let mut prev = 0;
                let gaps: Vec<u32> = pairs.iter().map(|&(t, _)| t - std::mem::replace(&mut prev, t)).collect();
                let xor: Vec<u32> = pairs.iter().map(|&(_, x)| x as u32).collect();
                (Blob::pack(&gaps), Blob::pack(&xor))
            }),
            tris: (!tris.is_empty()).then(|| {
                let mut prev = 0;
                let gaps: Vec<u32> = tris.iter().map(|&t| t - std::mem::replace(&mut prev, t)).collect();
                let planes: Vec<u32> = (0..3).flat_map(|k| tri.iter().map(move |t| t[k])).collect();
                (Blob::pack(&gaps), Blob::pack(&planes))
            }),
            layers: (!layers.is_empty()).then(|| (layers.len() / n, Blob::pack(&floats(&layers)))),
            place,
            edit,
            skel,
            weights,
            rig,
            lines,
        }
    }

    pub fn unpack(&self) -> Option<Delta> {
        let mut at = 0u32;
        let verts: Vec<u32> = self.verts.unpack()?.into_iter().map(|g| {
            at += g;
            at
        }).collect();
        let pos = match &self.pos {
            Some(b) => words_vec3(&b.unpack()?),
            None => Vec::new(),
        };
        let mask = match &self.mask {
            Some(b) => unfloats(b.unpack()?),
            None => Vec::new(),
        };
        let colour = match &self.colour {
            Some(b) => b.unpack()?,
            None => Vec::new(),
        };
        let hide = match &self.hide {
            Some((words, xor)) => {
                let mut at = 0u32;
                let words: Vec<u32> = words.unpack()?.into_iter().map(|g| {
                    at += g;
                    at
                }).collect();
                let xor = words_u64(&xor.unpack()?);
                if words.len() != xor.len() {
                    return None;
                }
                Change { words, xor }
            }
            None => Change::default(),
        };
        let sets = match &self.sets {
            Some((tris, xor)) => {
                let mut at = 0u32;
                let tris: Vec<u32> = tris.unpack()?.into_iter().map(|g| {
                    at += g;
                    at
                }).collect();
                let xor: Vec<u16> = xor.unpack()?.into_iter().map(|x| x as u16).collect();
                if tris.len() != xor.len() {
                    return None;
                }
                crate::faceset::Change { tris, xor }
            }
            None => crate::faceset::Change::default(),
        };
        let (tris, tri) = match &self.tris {
            Some((slots, planes)) => {
                let mut at = 0u32;
                let slots: Vec<u32> = slots.unpack()?.into_iter().map(|g| {
                    at += g;
                    at
                }).collect();
                let planes = planes.unpack()?;
                let n = slots.len();
                if planes.len() != n * 3 {
                    return None;
                }
                let tri = (0..n).map(|i| [planes[i], planes[n + i], planes[2 * n + i]]).collect();
                (slots, tri)
            }
            None => (Vec::new(), Vec::new()),
        };
        let layers = match &self.layers {
            Some((w, b)) => {
                let l = unfloats(b.unpack()?);
                if l.len() != w * self.n {
                    return None;
                }
                l
            }
            None => Vec::new(),
        };
        (verts.len() == self.n && (colour.is_empty() || colour.len() == self.n)).then_some(Delta { verts, pos, mask, colour, hide, sets, tris, tri, layers, place: self.place, edit: self.edit.clone(), skel: self.skel.clone(), weights: self.weights.clone(), rig: self.rig.clone(), lines: self.lines.clone() })
    }

    pub fn bytes(&self) -> usize {
        self.verts.bytes() + self.pos.as_ref().map_or(0, Blob::bytes) + self.mask.as_ref().map_or(0, Blob::bytes) + self.colour.as_ref().map_or(0, Blob::bytes) + self.hide.as_ref().map_or(0, |(a, b)| a.bytes() + b.bytes()) + self.sets.as_ref().map_or(0, |(a, b)| a.bytes() + b.bytes()) + self.tris.as_ref().map_or(0, |(a, b)| a.bytes() + b.bytes()) + self.layers.as_ref().map_or(0, |(_, b)| b.bytes()) + 32
    }
}

// ---------------------------------------------------------------------------------------------
// Whole meshes

/// Everything a topology change replaces: the points, the triangles and the mask, in the paged
/// order of a [`SculptMesh`]. A tool that built a new mesh hands over what it already has, so
/// nothing is copied on the way in.
pub struct MeshData {
    pub pos: Vec<Vec3>,
    pub tris: Arc<Vec<[u32; 3]>>,
    /// One value a point, or empty when nothing was masked.
    pub mask: Vec<f32>,
    /// The colour of each point (`colour.rs`), or empty when nothing is painted; shared with the mesh it came from.
    pub colour: Arc<Vec<u32>>,
    /// The hidden triangles' bits, or empty when none are.
    pub hidden: Arc<Vec<u64>>,
    /// The face sets' numbers, a triangle each, or empty when nothing is in a set.
    pub sets: Arc<Vec<u16>>,
    /// The subdivision levels the mesh belongs to, shared (they're already compact, so they aren't packed).
    pub multi: Option<Arc<Multires>>,
    /// The sculpt layers the mesh had (`layers.rs`, `sculptlayers.rs`): a step that can't carry them keeps them here, so undoing it brings
    /// them back by itself. Kept as they are, not packed, and shared.
    pub layers: Option<Arc<crate::layers::Layers>>,
    /// The painting a model opened painted had on these triangles (`skin.rs`), so undoing a step that builds the model again brings the painting back
    /// with the clay. Its maps are shared, never copied.
    pub skin: Option<Arc<crate::skin::Skin>>,
}

impl MeshData {
    /// A copy of a mesh's data (the points and mask are copied; the triangles and levels are shared).
    pub fn of(mesh: &SculptMesh) -> MeshData {
        MeshData { pos: mesh.pos.clone(), tris: mesh.tris.clone(), mask: mesh.mask.values().to_vec(), colour: mesh.colour.shared().clone(), hidden: mesh.hide.bits().clone(), sets: mesh.sets.ids().clone(), multi: mesh.multi.clone(), layers: (!mesh.layers.is_empty()).then(|| Arc::new(mesh.layers.clone())), skin: mesh.skin().cloned() }
    }

    /// A copy of the data (the points and mask are copied; the triangles, hidden bits, sets and levels are shared).
    pub fn clone_data(&self) -> MeshData {
        MeshData { pos: self.pos.clone(), tris: self.tris.clone(), mask: self.mask.clone(), colour: self.colour.clone(), hidden: self.hidden.clone(), sets: self.sets.clone(), multi: self.multi.clone(), layers: self.layers.clone(), skin: self.skin.clone() }
    }

    /// The mesh itself, with its adjacency and bounds built (slow on a dense one: a worker's job).
    pub fn into_mesh(self) -> SculptMesh {
        let mut mesh = SculptMesh::from_shared(self.pos, self.tris);
        if !self.mask.is_empty() {
            mesh.mask.install(self.mask);
        }
        if self.colour.len() == mesh.pos.len() {
            mesh.colour.install_shared(self.colour);
        }
        if !self.hidden.is_empty() {
            let bits = (*self.hidden).clone();
            mesh.hide.install(bits, &mesh.tris, &mesh.adj, mesh.pos.len());
        }
        if !self.sets.is_empty() {
            let ids = (*self.sets).clone();
            mesh.sets.install(ids, &mesh.tris, &mesh.adj, mesh.pos.len());
        }
        mesh.multi = self.multi;
        if let Some(l) = self.layers {
            mesh.layers = Arc::try_unwrap(l).unwrap_or_else(|shared| (*shared).clone());
        }
        // The painting goes back on the triangles it was made for (these are a copy of them, built from the packed step).
        mesh.skin = self.skin.and_then(|s| s.on(&mesh.tris));
        mesh
    }

    fn raw_bytes(&self) -> usize {
        self.layers.as_ref().map_or(0, |l| l.bytes()) + self.skin.as_ref().map_or(0, |s| skin_bytes(s)) + self.pos.len() * 12 + self.tris.len() * 12 + self.mask.len() * 4 + self.colour.len() * 4 + self.hidden.len() * 8 + self.sets.len() * 2 + self.multi.as_ref().map_or(0, |m| m.bytes())
    }
}

/// What a painting held by a step weighs: the maps (shared with the model while it has them) and the UVs and triangles they are laid on.
fn skin_bytes(skin: &crate::skin::Skin) -> usize {
    skin.bytes() + skin.tris.len() * 12
}

/// A mesh packed in chunks, so a chunk that's the same on both sides of a change is kept once.
pub struct PackedMesh {
    verts: usize,
    tris: usize,
    masked: bool,
    multi: Option<Arc<Multires>>,
    layers: Option<Arc<crate::layers::Layers>>,
    skin: Option<Arc<crate::skin::Skin>>,
    pos: Vec<Arc<Blob>>,
    tri: Vec<Arc<Blob>>,
    mask: Vec<Arc<Blob>>,
    /// The colours, in chunks of the same size as the others (none when nothing is painted).
    colour: Vec<Arc<Blob>>,
    /// The hidden triangles, in chunks of the same size as the others (none when nothing is hidden).
    hide: Vec<Arc<Blob>>,
    /// The face sets' numbers, in chunks of the same size as the others (none when nothing is in a set).
    sets: Vec<Arc<Blob>>,
}

/// The new chunk, or `like`'s when it's the same.
fn share(new: Blob, like: Option<&Arc<Blob>>) -> Arc<Blob> {
    match like {
        Some(old) if **old == new => old.clone(),
        _ => Arc::new(new),
    }
}

impl PackedMesh {
    /// Packs a mesh, reusing the chunks of `like` that come out the same.
    pub fn pack(data: &MeshData, like: Option<&PackedMesh>) -> PackedMesh {
        let pos = data.pos.chunks(CHUNK).enumerate().map(|(i, c)| share(Blob::pack(&vec3_words(c)), like.and_then(|l| l.pos.get(i)))).collect();
        let tri = data.tris.chunks(CHUNK).enumerate().map(|(i, c)| share(Blob::pack(&tri_words(c)), like.and_then(|l| l.tri.get(i)))).collect();
        let mask = data.mask.chunks(CHUNK).enumerate().map(|(i, c)| share(Blob::pack(&floats(c)), like.and_then(|l| l.mask.get(i)))).collect();
        let colour = data.colour.chunks(CHUNK).enumerate().map(|(i, c)| share(Blob::pack(c), like.and_then(|l| l.colour.get(i)))).collect();
        let hide = data.hidden.chunks(CHUNK / 2).enumerate().map(|(i, c)| share(Blob::pack(&u64_words(c)), like.and_then(|l| l.hide.get(i)))).collect();
        let sets = data.sets.chunks(CHUNK).enumerate().map(|(i, c)| share(Blob::pack(&c.iter().map(|&x| x as u32).collect::<Vec<u32>>()), like.and_then(|l| l.sets.get(i)))).collect();
        PackedMesh { verts: data.pos.len(), tris: data.tris.len(), masked: !data.mask.is_empty(), multi: data.multi.clone(), layers: data.layers.clone(), skin: data.skin.clone(), pos, tri, mask, colour, hide, sets }
    }

    pub fn unpack(&self) -> Option<MeshData> {
        let mut pos = Vec::with_capacity(self.verts);
        for b in &self.pos {
            pos.extend(words_vec3(&b.unpack()?));
        }
        let mut tris = Vec::with_capacity(self.tris);
        for b in &self.tri {
            tris.extend(words_tris(&b.unpack()?));
        }
        let mut mask = Vec::new();
        for b in &self.mask {
            mask.extend(unfloats(b.unpack()?));
        }
        let mut colour = Vec::new();
        for b in &self.colour {
            colour.extend(b.unpack()?);
        }
        let mut hidden = Vec::new();
        for b in &self.hide {
            hidden.extend(words_u64(&b.unpack()?));
        }
        let mut sets: Vec<u16> = Vec::new();
        for b in &self.sets {
            sets.extend(b.unpack()?.into_iter().map(|x| x as u16));
        }
        (pos.len() == self.verts && tris.len() == self.tris && (mask.len() == self.verts || !self.masked) && (colour.is_empty() || colour.len() == self.verts)).then(|| MeshData { pos, tris: Arc::new(tris), mask, colour: Arc::new(colour), hidden: Arc::new(hidden), sets: Arc::new(sets), multi: self.multi.clone(), layers: self.layers.clone(), skin: self.skin.clone() })
    }

    fn chunks(&self) -> impl Iterator<Item = &Arc<Blob>> {
        self.pos.iter().chain(&self.tri).chain(&self.mask).chain(&self.colour).chain(&self.hide).chain(&self.sets)
    }

    fn bytes(&self) -> usize {
        self.chunks().map(|b| b.bytes()).sum::<usize>() + self.layers.as_ref().map_or(0, |l| l.bytes()) + self.skin.as_ref().map_or(0, |s| skin_bytes(s))
    }
}

/// A topology change: the mesh before and the mesh after.
pub struct TopoStep {
    before: Arc<PackedMesh>,
    after: Arc<PackedMesh>,
}

impl TopoStep {
    /// What the two sides weigh together, counting a shared chunk once.
    fn bytes(&self) -> usize {
        let shared: usize = self.after.chunks().filter(|a| self.before.chunks().any(|b| Arc::ptr_eq(a, b))).map(|b| b.bytes()).sum();
        // The levels of the two sides share most of what they hold, so each allocation counts once.
        let mut levels: Vec<(usize, usize)> = self.before.multi.iter().chain(&self.after.multi).flat_map(|m| m.parts()).collect();
        levels.sort_unstable_by_key(|p| p.0);
        levels.dedup_by_key(|p| p.0);
        // A painting both sides hold is one copy.
        let twice = match (&self.before.skin, &self.after.skin) {
            (Some(a), Some(b)) if a.id == b.id => skin_bytes(b),
            _ => 0,
        };
        self.before.bytes() + self.after.bytes() - shared - twice + levels.iter().map(|p| p.1).sum::<usize>()
    }
}

/// A mesh the worker finished building, with the cache the next save starts from.
pub struct Built {
    pub mesh: SculptMesh,
    pub pos_cache: PageCache<Vec3>,
}

// ---------------------------------------------------------------------------------------------
// The worker

enum Job {
    Pack(u64, Delta),
    Unpack(u64, PackedStep),
    PackTopo(u64, MeshData, MeshData),
    Build(u64, Arc<PackedMesh>),
    /// The points a pin keeps, as the pages the window shared, to join and pack.
    PackPin(u64, PageSnap<Vec3>),
    UnpackPin(u64, Arc<Blob>),
}

enum Done {
    Packed(u64, PackedStep),
    Unpacked(u64, Option<Delta>),
    Topo(u64, TopoStep),
    Built(u64, Option<Box<Built>>),
    Pinned(u64, Arc<Blob>, Arc<Vec<Vec3>>),
    PinHot(u64, Option<Arc<Vec<Vec3>>>),
}

fn work(jobs: Receiver<Job>, done: Sender<Done>, wake: Box<dyn Fn() + Send>) {
    for job in jobs {
        let result = match job {
            Job::Pack(id, step) => Done::Packed(id, PackedStep::pack(step)),
            Job::Unpack(id, packed) => Done::Unpacked(id, packed.unpack()),
            Job::PackTopo(id, before, after) => {
                let before = Arc::new(PackedMesh::pack(&before, None));
                let after = Arc::new(PackedMesh::pack(&after, Some(&before)));
                Done::Topo(id, TopoStep { before, after })
            }
            Job::Build(id, packed) => Done::Built(
                id,
                packed.unpack().map(|d| {
                    let mesh = d.into_mesh();
                    let pos_cache = PageCache::build(&mesh.pos);
                    Box::new(Built { mesh, pos_cache })
                }),
            ),
            Job::PackPin(id, snap) => {
                let points = snap.flatten();
                Done::Pinned(id, Arc::new(Blob::pack(&vec3_words(&points))), Arc::new(points))
            }
            Job::UnpackPin(id, blob) => Done::PinHot(id, blob.unpack().map(|w| Arc::new(words_vec3(&w)))),
        };
        if done.send(result).is_err() {
            break;
        }
        wake();
    }
}

// ---------------------------------------------------------------------------------------------
// The history

enum Body {
    /// Ready to apply.
    Hot(Delta),
    Packed(PackedStep),
    Topo(TopoStep),
    /// With the worker.
    Working,
}

struct Entry {
    id: u64,
    /// A few words for the timeline: the brush, or what the operation was.
    name: String,
    /// Whether it changes the topology (a whole-mesh step, or a stroke dynamic topology reshaped), and if so the topology it replaced: the pin only paints on the topology it was taken on.
    flips: bool,
    topo_prev: u64,
    body: Body,
    /// What it weighs now (what it weighed last, while the worker has it).
    bytes: usize,
}

/// A topology step being undone or redone: the worker is building the mesh on the other side.
struct Flight {
    entry: Entry,
    redo: bool,
}

/// What a frame's [`History::update`] did.
#[derive(Default)]
pub struct Update {
    /// A step was swapped into the mesh in place: points or mask moved.
    pub moved: bool,
    /// A topology step finished: this mesh replaces the one on screen.
    pub rebuilt: Option<Box<Built>>,
    /// More requests are waiting and can go on the next frame.
    pub more: bool,
}

/// Where a step is, for whoever made it and wants to follow it through undo and redo (a split's new object comes and goes with it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Done: in the model as it stands.
    Done,
    /// Undone, and could be redone.
    Undone,
    /// Being rebuilt on the worker: neither yet.
    Moving,
    /// Let go (for the budget, or by new work) or never there.
    Gone,
}

/// What the History says about itself, for the quiet line.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stats {
    pub used: usize,
    pub budget: usize,
    pub undo: usize,
    pub redo: usize,
    /// Steps let go for the budget since the last new mesh.
    pub dropped: usize,
    /// What the pins weigh together (0 with none).
    pub pin: usize,
}

impl Stats {
    /// The sum of several histories' stats (one scene's objects): what they hold together, against the one budget.
    pub fn total(parts: impl IntoIterator<Item = Stats>) -> Stats {
        parts.into_iter().fold(Stats::default(), |a, s| Stats { used: a.used + s.used, budget: a.budget.max(s.budget), undo: a.undo + s.undo, redo: a.redo + s.redo, dropped: a.dropped + s.dropped, pin: a.pin + s.pin })
    }
}

/// One packed copy of the model's points, kept to paint back later.
struct Pin {
    id: u64,
    /// Which pin it is, counting from 1 as they are made, for the panel.
    number: usize,
    /// The newest step done when it was taken (0 for none): its place in the timeline.
    at: u64,
    /// Which topology the points belong to, and how many there are.
    topo: u64,
    verts: usize,
    /// What it weighs: the plain size while the worker packs it, then what it packed to.
    bytes: usize,
    blob: Option<Arc<Blob>>,
}

/// A pin as the panel shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinInfo {
    pub id: u64,
    pub number: usize,
    /// Steps done when it was taken (0 when those have gone).
    pub place: usize,
    pub bytes: usize,
    pub verts: usize,
    /// The one the History brush paints from.
    pub selected: bool,
    /// Whether the model still has the shape it had, so the brush can paint from it.
    pub fits: bool,
}

/// How many pins are kept at once; making another lets the oldest go.
pub const PIN_MAX: usize = 4;

/// What the History brush can't paint from, and the words that say why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinWhy {
    /// Not asked for (the brush isn't in hand).
    Unwanted,
    NoPin,
    /// Unpacking, a moment.
    Loading,
    /// A remesh or a level came in since the pin.
    Changed,
}

impl PinWhy {
    pub fn words(self) -> &'static str {
        match self {
            PinWhy::Unwanted => "",
            PinWhy::NoPin => "Nothing is pinned yet. Pin this point in the History panel first",
            PinWhy::Loading => "Unpacking the pin, a moment",
            PinWhy::Changed => "The model's shape changed since the pin (a remesh or a new level), so its points no longer line up. Pin this point again",
        }
    }
}

/// A step the walk is taking a slice of the points of a frame, so a big stroke never lands on one frame.
#[derive(Clone, Copy)]
struct Partial {
    id: u64,
    redo: bool,
    /// How far the step has been applied.
    at: Cursor,
}

pub struct History {
    undo: VecDeque<Entry>,
    redo: VecDeque<Entry>,
    /// Undo (false) and redo (true) asked for and not yet done.
    queue: VecDeque<bool>,
    /// Undos and redos pressed while the model couldn't take one (a stroke in hand, a level or a remesh still going in): they wait here, in
    /// the order pressed, and join `queue` when it can, so a press is never lost.
    held: VecDeque<bool>,
    /// How long a frame gives a big step's triangles.
    slice: std::time::Duration,
    flight: Option<Flight>,
    built: Option<Box<Built>>,
    /// Where the timeline is being walked to, when it is (see [`History::goto`]).
    target: Option<usize>,
    /// Which topology the model on screen has: a number that changes with every remesh or level, undone or not.
    topo: u64,
    pins: Vec<Pin>,
    /// The pin the History brush paints from.
    pin_sel: Option<u64>,
    /// How many pins have been made since the last new model, for their numbers.
    pin_made: usize,
    /// The chosen pin's points as plain floats, while the History brush is in hand.
    pin_hot: Option<Arc<Vec<Vec3>>>,
    /// An unpack of the pin is with the worker.
    pin_loading: bool,
    /// A step the walk has taken some of the points of and not the rest.
    partial: Option<Partial>,
    /// The points a frame of a walk may move, and what the window last found a moved point cost, in milliseconds.
    walk_verts: usize,
    walk_cost: Option<f32>,
    /// The milliseconds a frame may give the walk (all of it: applying the points, then their normals and bounds), and what the rest of the frame was last found to take.
    walk_ms: f32,
    rest_ms: Option<f32>,
    budget: usize,
    dropped: usize,
    /// Jobs the worker hasn't answered yet.
    jobs: usize,
    to_worker: Sender<Job>,
    from_worker: Receiver<Done>,
}

/// Requests beyond this are ignored; a held key can't build a pile the size of the history.
const QUEUE_MAX: usize = 64;

/// Walking to a place in the timeline: steps held ready ahead of it and steps held ready behind (the ones just passed).
const WALK_AHEAD: usize = 4;
const WALK_BEHIND: usize = 6;
/// And the points they may have moved between them: the frame's normals, bounds and upload follow the moved points, so a walk takes steps only while the pile is smaller than this.
const WALK_VERTS: usize = 20_000;
/// A walk learns what a moved point costs the window (its normals, bounds and the rest of the frame that follow the move) and
/// takes as many a frame as fit in the milliseconds the frame has to give (`walk_ms`: see [`History::note_frame`]), between these two counts.
/// Until the window has seen enough frames to know how long one is, the walk is given this many.
const WALK_FINISH_MS: f32 = 2.0;
const WALK_MIN_VERTS: usize = 4_000;
const WALK_MAX_VERTS: usize = 160_000;

/// The points a frame of a walk may move: `WALK_VERTS`, or what `BARRO_WALK_VERTS` says (for tuning against the bench).
fn walk_verts() -> usize {
    std::env::var("BARRO_WALK_VERTS").ok().and_then(|v| v.parse().ok()).unwrap_or(WALK_VERTS)
}

impl History {
    /// `wake` is called from the worker each time it finishes something, so the window draws a frame to collect it.
    pub fn new(budget: usize, wake: impl Fn() + Send + 'static) -> History {
        let (to_worker, jobs) = channel();
        let (done, from_worker) = channel();
        std::thread::Builder::new().name("history".into()).spawn(move || work(jobs, done, Box::new(wake))).expect("the history worker couldn't start");
        History {
            undo: VecDeque::new(),
            redo: VecDeque::new(),
            queue: VecDeque::new(),
            held: VecDeque::new(),
            slice: std::time::Duration::from_micros(SLICE_US),
            flight: None,
            built: None,
            target: None,
            topo: 1,
            pins: Vec::new(),
            pin_sel: None,
            pin_made: 0,
            pin_hot: None,
            pin_loading: false,
            partial: None,
            walk_verts: walk_verts(),
            walk_ms: WALK_FINISH_MS,
            rest_ms: None,
            walk_cost: None,
            budget,
            dropped: 0,
            jobs: 0,
            to_worker,
            from_worker,
        }
    }

    /// Gives a frame this long for a big step's triangles (the tests make it nothing, so every slice is the smallest).
    #[cfg(test)]
    pub fn set_slice(&mut self, slice: std::time::Duration) {
        self.slice = slice;
    }

    /// What the window spent on `verts` points a walk moved (applying them, then their normals and bounds): the next frames of the
    /// walk take as many as fit in the milliseconds a frame has for it. A machine that finds them cheap takes more a frame, a busy one fewer.
    /// (`BARRO_WALK_VERTS` sets the count by hand, for the bench, and this leaves it alone.)
    pub fn note_cost(&mut self, verts: usize, ms: f32) {
        if verts < 2_000 || !ms.is_finite() || ms <= 0.0 || std::env::var_os("BARRO_WALK_VERTS").is_some() {
            return;
        }
        let each = ms / verts as f32;
        self.walk_cost = Some(self.walk_cost.map_or(each, |c| c * 0.7 + each * 0.3));
        self.fit();
    }

    /// How long the window's frames are (`interval_ms`, from the [`FrameClock`](crate::frameclock::FrameClock)) and what a frame that walked
    /// took apart from the walk (`rest_ms`: the drawing, the interface). The walk is given what is left of the frame after those and a margin,
    /// so a 60 Hz window moves about three times as much a frame as a 165 Hz one and a scrub is as quick on either. A step of dynamic
    /// topology's triangles are given their slice of the same budget. (`BARRO_WALK_VERTS` leaves all of this alone.)
    pub fn note_frame(&mut self, interval_ms: f32, rest_ms: f32) {
        if !interval_ms.is_finite() || !rest_ms.is_finite() || interval_ms <= 0.0 || std::env::var_os("BARRO_WALK_VERTS").is_some() {
            return;
        }
        let rest = self.rest_ms.map_or(rest_ms, |r| r * 0.7 + rest_ms * 0.3);
        self.rest_ms = Some(rest);
        self.walk_ms = crate::frameclock::slice_budget_ms(interval_ms, rest);
        // The triangles' slice was a millisecond when the walk had two.
        self.slice = std::time::Duration::from_secs_f32(SLICE_US as f32 * 1e-6 * self.walk_ms / WALK_FINISH_MS);
        self.fit();
    }

    /// The points a frame takes: what fits in the walk's milliseconds at the cost found for a point.
    fn fit(&mut self) {
        if let Some(cost) = self.walk_cost {
            self.walk_verts = ((self.walk_ms / cost) as usize).clamp(WALK_MIN_VERTS, WALK_MAX_VERTS);
        }
    }

    pub fn set_budget(&mut self, bytes: usize) {
        self.budget = bytes;
        self.enforce();
    }

    pub fn stats(&self) -> Stats {
        Stats { used: self.used(), budget: self.budget, undo: self.undo.len(), redo: self.redo.len(), dropped: self.dropped, pin: self.pins.iter().map(|p| p.bytes).sum() }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// A topology step is being built, or the timeline is being walked: leave the model alone until it lands (a walk can stop
    /// in the middle of a step, so a stroke begun then would go onto clay that is half one state and half another).
    pub fn busy(&self) -> bool {
        self.flight.is_some() || self.partial.is_some() || self.target.is_some()
    }

    /// A topology step is being rebuilt on the worker.
    pub fn rebuilding(&self) -> bool {
        self.flight.is_some()
    }

    /// Nothing is with the worker and nothing is waiting (the tests wait on it).
    #[allow(dead_code)]
    pub fn idle(&self) -> bool {
        self.jobs == 0 && !self.busy() && self.queue.is_empty()
    }

    /// Forgets everything (a new or opened model).
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.queue.clear();
        self.held.clear();
        self.flight = None;
        self.built = None;
        self.target = None;
        self.partial = None;
        self.pins.clear();
        self.pin_sel = None;
        self.pin_made = 0;
        self.pin_hot = None;
        self.pin_loading = false;
        self.dropped = 0;
        self.topo = self.id();
    }

    /// What the steps and pins weigh together.
    pub fn used(&self) -> usize {
        self.undo.iter().chain(&self.redo).map(|e| e.bytes).sum::<usize>() + self.flight.as_ref().map_or(0, |f| f.entry.bytes) + self.pins.iter().map(|p| p.bytes).sum::<usize>()
    }

    fn send(&mut self, job: Job) {
        self.jobs += 1;
        if self.to_worker.send(job).is_err() {
            log::error!("the undo worker is gone; undo is cleared");
            self.jobs -= 1;
            self.clear();
        }
    }

    /// A stroke or a mask operation just done, with the mesh as it is now. New work ends what was undone.
    pub fn push(&mut self, step: Step, mesh: &SculptMesh) {
        if step.verts.is_empty() && step.sets_tris.is_empty() {
            return;
        }
        self.new_work();
        let step = Delta::from_step(step, mesh);
        let bytes = step.bytes();
        let id = self.id();
        let flips = !step.tris.is_empty();
        let name = if !step.sets.is_empty() { "Face set" } else if step.pos.is_empty() { "Mask" } else { "Stroke" };
        self.undo.push_back(Entry { id, name: name.into(), flips, topo_prev: self.topo, body: Body::Hot(step), bytes });
        if flips {
            self.topo = id;
        }
        self.tidy();
        self.enforce();
    }

    /// Triangles just hidden or shown One step, undone and redone like any other.
    pub fn push_sets(&mut self, change: crate::faceset::Change) {
        if change.is_empty() {
            return;
        }
        self.new_work();
        let step = Delta { sets: change, ..Delta::default() };
        let bytes = step.bytes();
        let id = self.id();
        self.undo.push_back(Entry { id, name: "Face sets".into(), flips: false, topo_prev: 0, body: Body::Hot(step), bytes });
        self.tidy();
        self.enforce();
    }

    /// The object was placed somewhere else: `old` and `new` are its placement before and after. One step, undone by putting it back.
    pub fn push_place(&mut self, old: glam::Affine3A, new: glam::Affine3A, name: &'static str) {
        let (a, b) = (place_bits(old), place_bits(new));
        if a == b {
            return;
        }
        self.new_work();
        let step = Delta { place: Some(std::array::from_fn(|i| a[i] ^ b[i])), ..Delta::default() };
        let bytes = step.bytes() + 48;
        let id = self.id();
        self.undo.push_back(Entry { id, name: name.to_string(), flips: false, topo_prev: 0, body: Body::Hot(step), bytes });
        self.tidy();
        self.enforce();
    }

    /// A stroke of the skin's weight brush (already on the skin): one step, undone by the points' words going back.
    pub fn push_weights(&mut self, change: crate::skeleton::WeightXor, name: &str) {
        if change.words.is_empty() && change.swap.is_none() {
            return;
        }
        self.new_work();
        let step = Delta { weights: Some(Arc::new(change)), ..Delta::default() };
        let bytes = step.bytes() + 48;
        let id = self.id();
        self.undo.push_back(Entry { id, name: name.to_string(), flips: false, topo_prev: 0, body: Body::Hot(step), bytes });
        self.tidy();
        self.enforce();
    }

    /// A rig was made or taken away (already in the window): one step, undone by the skeleton and skin on `other`'s side coming back.
    pub fn push_rig(&mut self, other: crate::rig::Snap, name: &str) {
        self.new_work();
        let step = Delta { rig: Some(Arc::new(crate::rig::Edit::new(other))), ..Delta::default() };
        let bytes = step.bytes() + 64;
        let id = self.id();
        self.undo.push_back(Entry { id, name: name.to_string(), flips: false, topo_prev: 0, body: Body::Hot(step), bytes });
        self.tidy();
        self.enforce();
    }

    /// Lines on the clay were drawn or taken away (already on the model): one step, undone by the model's lines going back to `before`.
    pub fn push_lines(&mut self, before: Arc<Vec<crate::lines::Line>>, name: &str) {
        self.new_work();
        let edit = crate::lines::Edit::new(before);
        let step = Delta { lines: Some(Arc::new(edit)), ..Delta::default() };
        let bytes = step.bytes() + 64;
        let id = self.id();
        self.undo.push_back(Entry { id, name: name.to_string(), flips: false, topo_prev: 0, body: Body::Hot(step), bytes });
        self.tidy();
        self.enforce();
    }

    /// A step that changes nothing in this object but stands for work done beside it (an object made from it): undone and redone like any
    /// other, so whoever follows it with [`History::place`] can do their part when it goes (`splitlink.rs`).
    pub fn push_marker(&mut self, name: &str) {
        self.new_work();
        let id = self.id();
        self.undo.push_back(Entry { id, name: name.to_string(), flips: false, topo_prev: 0, body: Body::Hot(Delta::default()), bytes: 16 });
        self.tidy();
        self.enforce();
    }

    /// The sculpt layers were changed (already on the model): one step, undone by the layers going back.
    pub fn push_layers(&mut self, edit: crate::sculptlayers::Edit, name: &str) {
        self.new_work();
        let step = Delta { edit: Some(Arc::new(edit)), ..Delta::default() };
        let bytes = step.bytes() + 64;
        let id = self.id();
        self.undo.push_back(Entry { id, name: name.to_string(), flips: false, topo_prev: 0, body: Body::Hot(step), bytes });
        self.tidy();
        self.enforce();
    }

    pub fn push_hide(&mut self, change: Change) {
        if change.is_empty() {
            return;
        }
        self.new_work();
        let step = Delta { hide: change, ..Delta::default() };
        let bytes = step.bytes();
        let id = self.id();
        self.undo.push_back(Entry { id, name: "Hide or show".into(), flips: false, topo_prev: 0, body: Body::Hot(step), bytes });
        self.tidy();
        self.enforce();
    }

    /// A change of topology, `before` and `after` whole. They are packed on the worker, so the call
    /// costs the window nothing, and it can't be undone until that's done (a fraction of a second).
    pub fn push_topology(&mut self, before: MeshData, after: MeshData) {
        self.new_work();
        let bytes = before.raw_bytes() + after.raw_bytes();
        let id = self.id();
        self.undo.push_back(Entry { id, name: "New mesh".into(), flips: true, topo_prev: self.topo, body: Body::Working, bytes });
        self.topo = id;
        self.send(Job::PackTopo(id, before, after));
        self.tidy();
        self.enforce();
    }

    fn new_work(&mut self) {
        self.queue.clear();
        self.redo.clear();
    }

    fn id(&mut self) -> u64 {
        STEP_IDS.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// The number of the step done last, to find it again with [`History::place`].
    pub fn newest(&self) -> Option<u64> {
        self.undo.back().map(|e| e.id)
    }

    /// Nothing asked for is still waiting or under way, so an undo or redo asked for now is the next to happen.
    pub fn ready(&self) -> bool {
        !self.busy() && self.queue.is_empty()
    }

    /// Undoes step `id` (and any done after it), or redoes it (and any undone before it), for the scene's undo. False when
    /// it isn't there to be undone (or redone).
    pub fn walk_over(&mut self, id: u64, redo: bool) -> bool {
        let next = if redo { self.redo.back() } else { self.undo.back() };
        if next.is_some_and(|e| e.id == id) {
            self.request(redo);
            return true;
        }
        if self.place(id) != if redo { Place::Undone } else { Place::Done } {
            return false;
        }
        let at = self.timeline().position(|e| e.id == id);
        match at {
            Some(i) => {
                self.goto(if redo { i + 1 } else { i });
                true
            }
            None => false,
        }
    }

    /// Where the step with this number is now.
    pub fn place(&self, id: u64) -> Place {
        if self.undo.iter().any(|e| e.id == id) {
            Place::Done
        } else if self.redo.iter().any(|e| e.id == id) {
            Place::Undone
        } else if self.flight.as_ref().is_some_and(|f| f.entry.id == id) {
            Place::Moving
        } else {
            Place::Gone
        }
    }

    /// What goes first when the budget is spent, and how old it is: the oldest step done (all but the newest), and only
    /// when there are none, the furthest undone one. Smaller goes first, across histories too.
    fn first_to_go(&self) -> Option<(bool, u64)> {
        if self.undo.len() > 1 {
            self.undo.front().map(|e| (false, e.id))
        } else {
            self.redo.front().map(|e| (true, e.id))
        }
    }

    /// Lets that one go, and says what it weighed.
    fn let_go(&mut self) -> usize {
        let e = if self.undo.len() > 1 { self.undo.pop_front() } else { self.redo.pop_front() };
        self.dropped += 1;
        e.map_or(0, |e| e.bytes)
    }

    /// Asks for an undo, or a redo. It happens in the next [`History::update`], one a frame.
    pub fn request(&mut self, redo: bool) {
        self.target = None;
        if self.queue.len() < QUEUE_MAX {
            self.queue.push_back(redo);
        }
    }

    /// A press of undo or redo when the model may not be touched yet: it is kept, and goes in as soon as [`release`](Self::release) is
    /// called with the model free. The same few as [`request`](Self::request) takes.
    pub fn keep_press(&mut self, redo: bool) {
        if self.held.len() < QUEUE_MAX {
            self.held.push_back(redo);
        }
    }

    /// How many presses are waiting for the model to be free.
    pub fn held(&self) -> usize {
        self.held.len()
    }

    /// The model is free: the presses kept go in, oldest first.
    pub fn release(&mut self) {
        while let Some(redo) = self.held.pop_front() {
            self.request(redo);
        }
    }

    /// Names the step just kept (the brush that made it), for the timeline.
    /// The pose just pushed also moved a skeleton's joints: they go back and forth with its points.
    pub fn attach_skeleton(&mut self, moved: crate::skeleton::Moved) {
        if let Some(Entry { body: Body::Hot(d), .. }) = self.undo.back_mut() {
            d.skel = Some(Arc::new(moved));
        }
    }

    pub fn label(&mut self, name: impl Into<String>) {
        if let Some(e) = self.undo.back_mut() {
            e.name = name.into();
        }
    }

    // The timeline: every step there is, oldest first, with the ones done before the ones that could be redone.

    /// The steps there are, done or undone.
    pub fn len(&self) -> usize {
        self.undo.len() + self.redo.len() + self.flight.is_some() as usize
    }

    /// How many of them are done: the place the model is at (a step being rebuilt counts as done once it lands).
    pub fn position(&self) -> usize {
        self.undo.len() + self.flight.as_ref().is_some_and(|f| f.redo) as usize
    }

    fn timeline(&self) -> impl Iterator<Item = &Entry> {
        self.undo.iter().chain(self.flight.as_ref().map(|f| &f.entry)).chain(self.redo.iter().rev())
    }

    /// The short name of step `i` (counting from 0, the oldest still kept).
    pub fn name_at(&self, i: usize) -> &str {
        self.timeline().nth(i).map_or("", |e| e.name.as_str())
    }

    /// Walks the model to `place` steps done, undoing or redoing step by step, a few a frame as they're ready. A newer
    /// call changes the goal mid-way, so dragging a scrubber back and forth never builds a queue.
    pub fn goto(&mut self, place: usize) {
        self.queue.clear();
        let place = place.min(self.len());
        // A step part taken must be carried on or put back, so even a goal where it stands is a walk.
        self.target = (place != self.position() || self.partial.is_some()).then_some(place);
    }

    /// Where it's walking to, if it is.
    pub fn walking(&self) -> Option<usize> {
        self.target
    }

    /// Which way the next step goes (true for redo): the oldest request, or one towards the goal.
    fn way(&self) -> Option<bool> {
        self.queue.front().copied().or_else(|| self.target.map(|t| t > self.undo.len()))
    }

    /// How many steps at the top of each stack to hold as plain points. One, and while walking, a few towards the goal
    /// (so the window can take several in a frame) and some of those just passed (so turning round costs nothing).
    fn hold(&self, redo_stack: bool) -> usize {
        match self.way() {
            Some(redo) if self.target.is_some() => if redo == redo_stack { WALK_AHEAD } else { WALK_BEHIND },
            _ => 1,
        }
    }

    /// Which way the next step goes, if one is asked for: the oldest request, or one towards the goal (none at the goal).
    fn heading(&self) -> Option<bool> {
        self.queue.front().copied().or_else(|| self.target.filter(|&t| t != self.undo.len()).map(|t| t > self.undo.len()))
    }

    /// Once a frame, before the view is drawn: collects what the worker finished and does what can be done now: the
    /// oldest request, or the steps towards the goal, as many as are ready and fit in a few milliseconds and a few
    /// thousand points (a bigger step is taken a slice a frame: by points for a plain stroke, by triangles and time for a
    /// stroke of dynamic topology, and the model waits, see [`History::busy`]).
    pub fn update(&mut self, mesh: &mut SculptMesh, dirty: &mut Dirty) -> Update {
        self.collect();
        let mut out = Update { rebuilt: self.built.take(), ..Update::default() };
        let started = Instant::now();
        // A mesh just landed takes the model's place first; what comes after is done on it, next frame.
        let landed = out.rebuilt.is_some();
        // A step part taken goes on the way it was going, or is put back if the walk has turned round or stopped; the rest is
        // done in the frame's own turn below.
        let mut carried = false;
        while self.flight.is_none() && !landed {
            if let Some(p) = self.partial
                && self.heading() != Some(p.redo)
            {
                self.partial = None;
                let stack = if p.redo { &self.redo } else { &self.undo };
                if let Some(Entry { id, body: Body::Hot(step), .. }) = stack.back()
                    && *id == p.id
                {
                    step.put_back(mesh, dirty, p.at);
                    out.moved = true;
                }
                continue;
            }
            if self.queue.is_empty()
                && let Some(t) = self.target
            {
                match t.cmp(&self.undo.len()) {
                    std::cmp::Ordering::Equal => self.target = None,
                    way => self.queue.push_back(way == std::cmp::Ordering::Greater),
                }
            }
            // A step carried on from the last frame goes on whatever is asked next, if it is the same way.
            let redo = match (self.queue.front().copied(), self.partial) {
                (Some(r), _) => r,
                (None, Some(p)) => p.redo,
                (None, None) => break,
            };
            let walking = self.target.is_some();
            let stack = if redo { &mut self.redo } else { &mut self.undo };
            match stack.back().map(|e| &e.body) {
                None => {
                    self.queue.pop_front();
                    self.target = None;
                }
                Some(Body::Hot(step)) => {
                    // A change to the sculpt layers is followed by the points working themselves out again, which the next step has to wait for.
                    let is_edit = step.edit.is_some();
                    let id = stack.back().unwrap().id;
                    let mut at = self.partial.filter(|p| p.id == id && p.redo == redo).map_or(Cursor::default(), |p| p.at);
                    // A plain stroke's frame takes as many points as the walk has found fit, a press of undo as much as a scrub (a stroke on the card
                    // at 21 million triangles moves a million points, which went in one frame, normals, bounds and upload, in 283 ms).
                    let cap = self.walk_verts.saturating_sub(dirty.moved.len()).max(1);
                    // A step with triangles is given a few milliseconds a frame, however it is asked for.
                    let until = (!step.tris.is_empty()).then(|| Instant::now() + self.slice);
                    let done = step.apply_until(mesh, dirty, &mut at, until, cap);
                    out.moved = true;
                    if !done {
                        // The rest goes in over the next frames (the walk asks again; a key's request is spent, as it'll be done).
                        if walking {
                            self.queue.pop_front();
                        }
                        self.partial = Some(Partial { id, redo, at });
                        carried = true;
                        break;
                    }
                    self.partial = None;
                    let e = stack.pop_back().unwrap();
                    if e.flips {
                        self.topo = if redo { e.id } else { e.topo_prev };
                    }
                    (if redo { &mut self.undo } else { &mut self.redo }).push_back(e);
                    self.queue.pop_front();
                    self.tidy();
                    // A held key does one a frame, as it always did; walking to a place takes what it can.
                    if is_edit || !walking || dirty.moved.len() >= self.walk_verts || started.elapsed().as_secs_f32() * 1000.0 > self.walk_ms {
                        break;
                    }
                    continue;
                }
                Some(Body::Topo(t)) => {
                    let side = if redo { t.after.clone() } else { t.before.clone() };
                    let entry = stack.pop_back().unwrap();
                    self.queue.pop_front();
                    self.send(Job::Build(entry.id, side));
                    self.flight = Some(Flight { entry, redo });
                }
                // Still packed or with the worker: `tidy` has it coming, and its answer wakes the window.
                Some(_) => {}
            }
            break;
        }
        self.tidy();
        self.enforce();
        out.more = self.flight.is_none() && (self.way().is_some() || carried) && (landed || carried || self.queue_ready());
        out
    }

    /// Whether the next request has something ready to swap.
    fn queue_ready(&self) -> bool {
        let stack = if self.way().unwrap_or(false) { &self.redo } else { &self.undo };
        stack.back().is_none_or(|e| matches!(e.body, Body::Hot(_) | Body::Topo(_)))
    }

    // The pins: packed copies of the points, to paint back.

    /// Whether a pin of a model of `verts` points can be taken now, or why not.
    pub fn can_pin(&self, verts: usize) -> Result<(), String> {
        let raw = verts * 12;
        if self.busy() {
            return Err("The history is on the move; pin again in a moment".into());
        }
        if raw > self.budget / 2 {
            return Err(format!("A pin of this model weighs {} and undo may only use {}; raise that first (right-click Undo)", size_text(raw), size_text(self.budget)));
        }
        Ok(())
    }

    /// Keeps the points `snap` holds (the model's, as they are now). The window only shares pages with the worker; the worker
    /// joins and packs them, and hands the plain points back for the brush (the next frame lets them go if it isn't in hand). Refused (with the reason) while a
    /// step is being rebuilt or the walk is on the move, or when the copy alone would take more than half the undo memory. When
    /// there are [`PIN_MAX`] already, or the pins together would take more than half, the oldest go: how many is what it gives back.
    pub fn pin(&mut self, snap: PageSnap<Vec3>) -> Result<usize, String> {
        let verts = snap.len();
        self.can_pin(verts)?;
        let raw = verts * 12;
        let mut let_go = 0;
        while !self.pins.is_empty() && (self.pins.len() >= PIN_MAX || self.pins.iter().map(|p| p.bytes).sum::<usize>() + raw > self.budget / 2) {
            self.pins.remove(0);
            let_go += 1;
        }
        let id = self.id();
        let at = self.undo.back().map_or(0, |e| e.id);
        self.pin_made += 1;
        self.pins.push(Pin { id, number: self.pin_made, at, topo: self.topo, verts, bytes: raw, blob: None });
        self.pin_sel = Some(id);
        self.pin_hot = None;
        self.pin_loading = true;
        self.send(Job::PackPin(id, snap));
        self.enforce();
        Ok(let_go)
    }

    /// Lets go of the pin `id` and its memory.
    pub fn unpin(&mut self, id: u64) {
        self.pins.retain(|p| p.id != id);
        if self.pin_sel == Some(id) {
            self.pin_sel = self.pins.last().map(|p| p.id);
            self.pin_hot = None;
            self.pin_loading = false;
        }
    }

    /// Lets go of every pin.
    pub fn unpin_all(&mut self) {
        self.pins.clear();
        self.pin_sel = None;
        self.pin_hot = None;
        self.pin_loading = false;
    }

    /// The History brush paints from pin `id` from now on.
    pub fn select_pin(&mut self, id: u64) {
        if self.pin_sel != Some(id) && self.pins.iter().any(|p| p.id == id) {
            self.pin_sel = Some(id);
            self.pin_hot = None;
            self.pin_loading = false;
        }
    }

    /// The pins, oldest first, as the panel shows them.
    pub fn pins(&self) -> Vec<PinInfo> {
        self.pins
            .iter()
            .map(|p| {
                let place = if p.at == 0 { 0 } else { self.timeline().position(|e| e.id == p.at).map_or(0, |i| i + 1) };
                PinInfo { id: p.id, number: p.number, place, bytes: p.bytes, verts: p.verts, selected: self.pin_sel == Some(p.id), fits: p.topo == self.topo }
            })
            .collect()
    }

    /// The chosen pin, if there is one.
    pub fn pin_info(&self) -> Option<PinInfo> {
        self.pins().into_iter().find(|p| p.selected)
    }

    /// The chosen pin's points for the History brush, which asks every frame it's in hand (`want`): the hot copy is dropped as
    /// soon as it isn't, and unpacked again when it is. Says why when it can't paint, and a pin of another topology or
    /// a different count of points never does.
    pub fn pin_points(&mut self, want: bool, mesh: &SculptMesh) -> Result<Arc<Vec<Vec3>>, PinWhy> {
        if !want {
            self.pin_hot = None;
            return Err(PinWhy::Unwanted);
        }
        let Some(p) = self.pin_sel.and_then(|id| self.pins.iter().find(|p| p.id == id)) else { return Err(PinWhy::NoPin) };
        if p.topo != self.topo || p.verts != mesh.pos.len() {
            return Err(PinWhy::Changed);
        }
        if let Some(hot) = &self.pin_hot {
            return Ok(hot.clone());
        }
        if let (Some(blob), false) = (p.blob.clone(), self.pin_loading) {
            let id = p.id;
            self.pin_loading = true;
            self.send(Job::UnpackPin(id, blob));
        }
        Err(PinWhy::Loading)
    }

    fn collect(&mut self) {
        loop {
            let done = match self.from_worker.try_recv() {
                Ok(d) => d,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    log::error!("the undo worker is gone; undo is cleared");
                    self.jobs = 0;
                    self.clear();
                    break;
                }
            };
            self.jobs = self.jobs.saturating_sub(1);
            match done {
                Done::Packed(id, p) => {
                    if let Some(e) = self.find(id) {
                        e.bytes = p.bytes();
                        e.body = Body::Packed(p);
                    }
                }
                Done::Unpacked(id, step) => match step {
                    Some(step) => {
                        if let Some(e) = self.find(id) {
                            e.bytes = step.bytes();
                            e.body = Body::Hot(step);
                        }
                    }
                    None => {
                        log::error!("a step wouldn't unpack; undo is cleared");
                        self.clear();
                    }
                },
                Done::Topo(id, t) => {
                    if let Some(e) = self.find(id) {
                        e.bytes = t.bytes();
                        e.body = Body::Topo(t);
                    }
                }
                Done::Pinned(id, blob, points) => {
                    if let Some(p) = self.pins.iter_mut().find(|p| p.id == id) {
                        p.bytes = blob.bytes();
                        p.blob = Some(blob);
                        if self.pin_sel == Some(id) {
                            self.pin_loading = false;
                            self.pin_hot = Some(points);
                        }
                    }
                }
                Done::PinHot(id, points) => {
                    if self.pin_sel == Some(id) {
                        self.pin_loading = false;
                        self.pin_hot = points;
                    }
                }
                Done::Built(id, built) => {
                    if self.flight.as_ref().is_some_and(|f| f.entry.id == id) {
                        let Flight { entry, redo } = self.flight.take().unwrap();
                        match built {
                            Some(b) => {
                                self.topo = if redo { entry.id } else { entry.topo_prev };
                                (if redo { &mut self.undo } else { &mut self.redo }).push_back(entry);
                                self.built = Some(b);
                            }
                            None => {
                                log::error!("a mesh wouldn't unpack; undo is cleared");
                                self.clear();
                            }
                        }
                    }
                }
            }
        }
        self.tidy();
        self.enforce();
    }

    fn find(&mut self, id: u64) -> Option<&mut Entry> {
        self.undo.iter_mut().rev().chain(self.redo.iter_mut().rev()).find(|e| e.id == id)
    }

    /// Keeps the one rule: the steps on top of each stack are floats (one, or a few while walking), every other is packed.
    fn tidy(&mut self) {
        let mut jobs = Vec::new();
        let holds = [self.hold(false), self.hold(true)];
        for (stack, hold) in [&mut self.undo, &mut self.redo].into_iter().zip(holds) {
            let n = stack.len();
            for (i, e) in stack.iter_mut().enumerate() {
                let top = i + hold >= n;
                match (&e.body, top) {
                    (Body::Hot(_), false) => {
                        if let Body::Hot(step) = std::mem::replace(&mut e.body, Body::Working) {
                            jobs.push(Job::Pack(e.id, step));
                        }
                    }
                    (Body::Packed(_), true) => {
                        if let Body::Packed(p) = std::mem::replace(&mut e.body, Body::Working) {
                            jobs.push(Job::Unpack(e.id, p));
                        }
                    }
                    _ => {}
                }
            }
        }
        for j in jobs {
            self.send(j);
        }
    }

    /// Lets the oldest go while the steps weigh more than the budget; the newest undo stays however big it is.
    fn enforce(&mut self) {
        let mut used = self.used();
        while used > self.budget && self.undo.len() > 1 {
            used -= self.undo.pop_front().map_or(0, |e| e.bytes);
            self.dropped += 1;
        }
        while used > self.budget && !self.redo.is_empty() {
            used -= self.redo.pop_front().map_or(0, |e| e.bytes);
            self.dropped += 1;
        }
    }
}

/// One budget for every object's history: while they hold more than `budget` between them, the oldest step of any of them
/// goes, whichever object it belongs to (a step let go can't be undone, and the others' newer ones can). Each keeps the
/// newest step it has to undo, however big, and the pins count in what they hold, as they do in one history's. Bytes held after.
pub fn share_budget(budget: usize, histories: &mut [&mut History]) -> usize {
    let mut used: usize = histories.iter().map(|h| h.used()).sum();
    while used > budget {
        let Some(h) = histories.iter_mut().filter_map(|h| h.first_to_go().map(|k| (k, h))).min_by_key(|(k, _)| *k).map(|(_, h)| h) else { break };
        used = used.saturating_sub(h.let_go());
    }
    used
}

// ---------------------------------------------------------------------------------------------
// The setting

/// What you can set: how much memory undo may use. Unset means an eighth of the machine's, kept between 512 MB and 4 GB.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub budget_mb: Option<u64>,
}

pub const MB: u64 = 1 << 20;

/// The budget when you haven't set one, from the machine's memory (a gigabyte where that isn't known).
pub fn automatic_budget(ram: Option<u64>) -> u64 {
    ram.map_or(1 << 30, |r| (r / 8).clamp(512 * MB, 4 << 30))
}

/// The machine's memory, where the system says (Linux does; elsewhere it isn't read).
pub fn machine_memory() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kb: u64 = text.lines().find_map(|l| l.strip_prefix("MemTotal:"))?.trim().trim_end_matches("kB").trim().parse().ok()?;
    Some(kb * 1024)
}

impl Settings {
    pub fn budget(&self) -> usize {
        self.budget_mb.map_or_else(|| automatic_budget(machine_memory()), |mb| mb * MB) as usize
    }

    fn file() -> Option<PathBuf> {
        Some(crate::update::config_dir()?.join("history.json"))
    }

    pub fn load() -> Settings {
        Settings::file().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// Saved at once whenever it changes. A failure is only logged.
    pub fn save(&self) {
        let Some(path) = Settings::file() else { return };
        if let Err(e) = crate::io::atomic::write(&path, false, |w| serde_json::to_writer_pretty(w, self).map_err(Into::into)) {
            log::warn!("couldn't save the undo settings: {e:#}");
        }
    }
}

/// "212 MB", "1.5 GB".
pub fn size_text(bytes: usize) -> String {
    let mb = bytes as f64 / MB as f64;
    if mb >= 1024.0 { format!("{:.1} GB", mb / 1024.0) } else if mb >= 10.0 { format!("{mb:.0} MB") } else { format!("{mb:.1} MB") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::{Before, Dab, Stroke, Tool};
    use std::time::{Duration, Instant};

    fn history(budget: usize) -> History {
        crate::testwait::history(budget)
    }

    /// Updates until the worker has nothing left and every request is done.
    fn settle(h: &mut History, mesh: &mut SculptMesh, dirty: &mut Dirty) -> Vec<Update> {
        let mut seen = Vec::new();
        crate::testwait::until("the history never settled", || {
            let u = h.update(mesh, dirty);
            dirty.finish(mesh);
            dirty.begin(mesh.pos.len());
            let done = h.idle() && !u.more;
            seen.push(u);
            done
        });
        seen
    }

    /// A step that moves some vertices, the way the brushes make them (and puts the mesh after it).
    fn nudge(mesh: &mut SculptMesh, dirty: &mut Dirty, tool: Tool, at: Vec3, radius: f32) -> Step {
        let mut s = Stroke::begin(tool, mesh, Before::default());
        s.dab(mesh, Dab { centre: at, radius, strength: 1.0, invert: false }, dirty);
        dirty.finish(mesh);
        dirty.begin(mesh.pos.len());
        Step { verts: s.before.verts, pos: s.before.pos, mask: s.before.mask, ..Step::default() }
    }

    fn scattered_step(n: usize, with_pos: bool, with_mask: bool) -> Delta {
        let mut seed = 12345u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed
        };
        let mut verts: Vec<u32> = (0..n).map(|_| next() % 5_000_000).collect();
        verts.sort_unstable();
        verts.dedup();
        // Shuffled: the order a stroke finds them in.
        for i in (1..verts.len()).rev() {
            verts.swap(i, next() as usize % (i + 1));
        }
        let pos = if with_pos { verts.iter().map(|&v| Vec3::new(v as f32 * 1e-6, (next() % 1000) as f32 * 1e-3, -1.0)).collect() } else { Vec::new() };
        let mask = if with_mask { verts.iter().map(|_| (next() % 5) as f32 * 0.25).collect() } else { Vec::new() };
        Delta { verts, pos, mask, ..Delta::default() }
    }

    fn as_map(s: &Delta) -> std::collections::BTreeMap<u32, (Option<[u32; 3]>, Option<u32>)> {
        s.verts
            .iter()
            .enumerate()
            .map(|(i, &v)| (v, (s.pos.get(i).map(|p| p.to_array().map(f32::to_bits)), s.mask.get(i).map(|m| m.to_bits()))))
            .collect()
    }

    /// A Face set stroke at `at`, kept as the step it makes.
    fn paint_set(mesh: &mut SculptMesh, dirty: &mut Dirty, at: Vec3, radius: f32, id: u16, invert: bool) -> Step {
        let mut s = Stroke::begin(Tool::FaceSet, mesh, Before::default());
        s.set_id = id;
        s.dab(mesh, Dab { centre: at, radius, strength: 1.0, invert }, dirty);
        dirty.finish(mesh);
        dirty.begin(mesh.pos.len());
        Step::of(&mut s.before, None, mesh)
    }

    #[test]
    fn face_set_strokes_undo_and_redo_through_the_worker_bit_for_bit() {
        let mut mesh = SculptMesh::icosphere(5, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = history(1 << 30);
        let start = (**mesh.sets.ids()).clone();
        let mut states = vec![start];
        for (i, (at, id)) in [(Vec3::new(0.0, 0.0, 1.0), 1u16), (Vec3::new(0.0, 0.5, 0.86), 2), (Vec3::new(0.0, 0.0, 1.0), 3)].into_iter().enumerate() {
            let step = paint_set(&mut mesh, &mut dirty, at, 0.3, id, false);
            assert!(!step.sets_tris.is_empty(), "stroke {i} changed something");
            h.push(step, &mesh);
            states.push((**mesh.sets.ids()).clone());
        }
        // Rub some out with the inverted brush.
        let step = paint_set(&mut mesh, &mut dirty, Vec3::new(0.0, 0.0, 1.0), 0.15, 0, true);
        h.push(step, &mesh);
        states.push((**mesh.sets.ids()).clone());
        for want in states.iter().rev().skip(1) {
            h.request(false);
            settle(&mut h, &mut mesh, &mut dirty);
            assert_eq!(&**mesh.sets.ids(), want);
            assert_eq!(mesh.sets.count(), want.iter().filter(|&&i| i != 0).count());
        }
        assert!(!mesh.sets.any(), "all the way back there is nothing in any set");
        for want in states.iter().skip(1) {
            h.request(true);
            settle(&mut h, &mut mesh, &mut dirty);
            assert_eq!(&**mesh.sets.ids(), want);
        }
        // The points are drawn as the triangles say after all of that.
        let fresh = {
            let mut m = SculptMesh::icosphere(5, 1.0);
            m.set_face_sets((**mesh.sets.ids()).clone());
            m
        };
        assert!((0..mesh.pos.len()).all(|v| mesh.sets.vert(v) == fresh.sets.vert(v)));
    }

    #[test]
    fn a_whole_set_operation_is_one_step_and_a_topology_step_carries_the_sets() {
        let mut mesh = SculptMesh::icosphere(4, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = history(1 << 30);
        let ids: Vec<u16> = (0..mesh.tris.len()).map(|t| (t % 3) as u16).collect();
        let (change, _) = mesh.set_face_sets(ids.clone());
        h.push_sets(change);
        // A different mesh swapped in (with its own numbers), then both undone.
        let before = MeshData::of(&mesh);
        let other = SculptMesh::icosphere(3, 1.0);
        let mut after = MeshData::of(&other);
        after.sets = Arc::new((0..other.tris.len()).map(|t| (t % 5) as u16).collect());
        h.push_topology(before, after);
        settle(&mut h, &mut mesh, &mut dirty);
        h.request(false);
        let seen = settle(&mut h, &mut mesh, &mut dirty);
        let built = seen.into_iter().find_map(|u| u.rebuilt).expect("the mesh came back");
        mesh = built.mesh;
        assert_eq!(&**mesh.sets.ids(), &ids, "the topology step took the numbers back");
        h.request(false);
        settle(&mut h, &mut mesh, &mut dirty);
        assert!(!mesh.sets.any(), "and the whole operation is one step");
    }

    #[test]
    fn a_packed_step_comes_back_exactly() {
        for (p, m) in [(true, false), (false, true), (true, true)] {
            let step = scattered_step(20_000, p, m);
            let want = as_map(&step);
            let raw = step.bytes();
            let packed = PackedStep::pack(step);
            let back = packed.unpack().expect("unpacks");
            assert!(back.verts.windows(2).all(|w| w[0] < w[1]), "ascending");
            assert_eq!(as_map(&back), want, "pos {p} mask {m}");
            assert!(packed.bytes() < raw, "{} packed against {raw}", packed.bytes());
        }
        let empty = PackedStep::pack(Delta::default());
        assert_eq!(empty.unpack().unwrap().verts.len(), 0);
    }

    #[test]
    fn packing_keeps_odd_floats_and_a_stroke_in_order() {
        let step = Delta { verts: vec![9, 2, 5], pos: vec![Vec3::new(f32::MIN_POSITIVE, -0.0, 1e30), Vec3::new(f32::NAN, f32::INFINITY, 0.0), Vec3::new(1.0, 2.0, 3.0)], mask: Vec::new(), ..Delta::default() };
        let want = as_map(&step);
        assert_eq!(as_map(&PackedStep::pack(step).unpack().unwrap()), want);
    }

    #[test]
    fn a_stroke_packs_smaller_and_swaps_back_to_the_same_mesh() {
        let mut mesh = SculptMesh::icosphere(5, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let before = mesh.pos.clone();
        let step = nudge(&mut mesh, &mut dirty, Tool::Draw, Vec3::new(0.0, 0.0, 1.0), 0.5);
        let after = mesh.pos.clone();
        assert_ne!(before, after);
        let delta = Delta::from_step(step, &mesh);
        let raw = delta.bytes();
        let packed = PackedStep::pack(delta);
        let back = packed.unpack().unwrap();
        println!("a stroke of {raw} bytes packs to {} ({:.2} of it)", packed.bytes(), packed.bytes() as f32 / raw as f32);
        assert!(packed.bytes() < raw);
        back.apply(&mut mesh, &mut dirty);
        assert_eq!(mesh.pos, before);
        back.apply(&mut mesh, &mut dirty);
        assert_eq!(mesh.pos, after, "and the same list puts it forward again");
    }

    #[test]
    fn triangles_and_whole_meshes_round_trip_and_unchanged_chunks_are_shared() {
        let mut a = SculptMesh::icosphere(7, 1.0);
        let tris = a.tris.clone();
        assert_eq!(words_tris(&tri_words(&tris)), *tris);
        let n = a.pos.len();
        let mut m = vec![0.0; n];
        for (i, v) in m.iter_mut().enumerate().step_by(7) {
            *v = (i % 4) as f32 * 0.25;
        }
        a.mask.install(m);
        let data = MeshData::of(&a);
        let packed = PackedMesh::pack(&data, None);
        let raw = data.raw_bytes();
        println!("a mesh of {raw} bytes packs to {} ({:.2} of it)", packed.bytes(), packed.bytes() as f32 / raw as f32);
        assert!(packed.bytes() < raw);
        let back = packed.unpack().unwrap();
        assert_eq!(back.pos, data.pos);
        assert_eq!(*back.tris, *data.tris);
        assert_eq!(back.mask, data.mask);

        // Move one point in the first chunk: that chunk is new, the rest are the same ones.
        let mut moved = MeshData::of(&a);
        moved.pos[3].x += 0.5;
        let second = PackedMesh::pack(&moved, Some(&packed));
        assert!(!Arc::ptr_eq(&second.pos[0], &packed.pos[0]));
        assert!(Arc::ptr_eq(&second.pos[1], &packed.pos[1]));
        assert!(Arc::ptr_eq(&second.tri[0], &packed.tri[0]));
        assert!(Arc::ptr_eq(&second.mask[0], &packed.mask[0]));
        let topo = TopoStep { before: Arc::new(packed), after: Arc::new(second) };
        assert!(topo.bytes() < topo.before.bytes() + topo.after.bytes());
        assert_eq!(topo.after.unpack().unwrap().pos, moved.pos);
    }

    #[test]
    fn a_mark_changes_nothing_in_the_object_and_undoes_and_redoes_among_strokes() {
        let mut mesh = SculptMesh::icosphere(3, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = history(1 << 30);
        let step = nudge(&mut mesh, &mut dirty, Tool::Draw, Vec3::Z, 0.4);
        h.push(step, &mesh);
        let after_stroke = mesh.pos.clone();
        h.push_marker("Mirror");
        let mark = h.newest().unwrap();
        let step = nudge(&mut mesh, &mut dirty, Tool::Smooth, Vec3::Y, 0.4);
        h.push(step, &mesh);
        let after_both = mesh.pos.clone();
        settle(&mut h, &mut mesh, &mut dirty);
        assert_eq!((h.place(mark), h.name_at(1)), (Place::Done, "Mirror"));
        h.request(false);
        settle(&mut h, &mut mesh, &mut dirty);
        assert_eq!(mesh.pos, after_stroke);
        h.request(false);
        settle(&mut h, &mut mesh, &mut dirty);
        assert_eq!((h.place(mark), mesh.pos == after_stroke), (Place::Undone, true), "the mark is the step the scene follows, and it moved no point");
        h.request(true);
        h.request(true);
        settle(&mut h, &mut mesh, &mut dirty);
        assert_eq!((h.place(mark), mesh.pos == after_both), (Place::Done, true));
        // New work ends what was undone, mark and all.
        h.request(false);
        h.request(false);
        settle(&mut h, &mut mesh, &mut dirty);
        let step = nudge(&mut mesh, &mut dirty, Tool::Draw, Vec3::X, 0.4);
        h.push(step, &mesh);
        assert_eq!(h.place(mark), Place::Gone);
    }

    #[test]
    fn a_lid_fit_is_one_step_that_undoes_to_the_exact_points_and_redoes_to_the_fitted_ones() {
        use crate::lids::{Params, Surface, fit};
        let mut mesh = SculptMesh::icosphere(5, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = history(1 << 30);
        let centre = Vec3::new(0.0, 0.0, 0.85);
        let points: Vec<(u32, Vec3, f32)> = mesh.pos.iter().enumerate().map(|(i, &p)| (i as u32, p, mesh.free(i))).collect();
        let moves = fit(&points, &Surface::Ball { centre, radius: 0.3 }, &Params { clearance: 0.02, reach: 0.1 });
        assert!(moves.len() > 20);
        let before = mesh.pos.clone();
        // What the window does: lay the moves, keeping each point's old place, then push one step.
        let (mut verts, mut old) = (Vec::new(), Vec::new());
        for &(v, to) in &moves {
            verts.push(v);
            old.push(mesh.pos[v as usize]);
            mesh.pos[v as usize] = to;
            dirty.note(v);
        }
        let fitted = mesh.pos.clone();
        h.push(Step { verts, pos: old, ..Step::default() }, &mesh);
        settle(&mut h, &mut mesh, &mut dirty);
        assert_eq!(h.stats().undo, 1);
        h.request(false);
        settle(&mut h, &mut mesh, &mut dirty);
        assert_eq!(mesh.pos, before, "undo puts every point back exactly");
        h.request(true);
        settle(&mut h, &mut mesh, &mut dirty);
        assert_eq!(mesh.pos, fitted, "redo fits them again exactly");
    }

    #[test]
    fn undo_and_redo_walk_a_run_of_strokes_back_and_forward() {
        let mut mesh = SculptMesh::icosphere(4, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = history(1 << 30);
        let mut states = vec![mesh.pos.clone()];
        for i in 0..12 {
            let at = Vec3::new((i as f32 * 0.5).sin(), (i as f32 * 0.3).cos(), 1.0).normalize();
            let step = nudge(&mut mesh, &mut dirty, if i % 3 == 0 { Tool::Smooth } else { Tool::Draw }, at, 0.4);
            h.push(step, &mesh);
            states.push(mesh.pos.clone());
        }
        settle(&mut h, &mut mesh, &mut dirty);
        assert_eq!(h.stats().undo, 12);
        let s = h.stats();
        assert!(s.used > 0);
        for want in states.iter().rev().skip(1) {
            h.request(false);
            settle(&mut h, &mut mesh, &mut dirty);
            assert_eq!(&mesh.pos, want);
        }
        assert!(!h.can_undo());
        for want in states.iter().skip(1) {
            h.request(true);
            settle(&mut h, &mut mesh, &mut dirty);
            assert_eq!(&mesh.pos, want);
        }
        assert!(!h.can_redo());
        // Asked for faster than the worker unpacks: each still happens, in order.
        for _ in 0..12 {
            h.request(false);
        }
        settle(&mut h, &mut mesh, &mut dirty);
        assert_eq!(mesh.pos, states[0]);
        // A new stroke ends the redo.
        let step = nudge(&mut mesh, &mut dirty, Tool::Draw, Vec3::Z, 0.4);
        h.push(step, &mesh);
        assert!(!h.can_redo());
    }

    #[test]
    fn mask_steps_undo_to_the_exact_values_and_to_no_mask_at_all() {
        let mut mesh = SculptMesh::icosphere(4, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = history(1 << 30);
        let mut seen = vec![mesh.mask.values().to_vec()];
        for i in 0..4 {
            let step = nudge(&mut mesh, &mut dirty, Tool::Mask, Vec3::new(i as f32 * 0.4 - 0.6, 0.2, 1.0).normalize(), 0.5);
            assert!(!step.mask.is_empty());
            h.push(step, &mesh);
            seen.push(mesh.mask.values().to_vec());
        }
        assert!(seen[0].is_empty() && !seen[4].is_empty());
        settle(&mut h, &mut mesh, &mut dirty);
        for want in seen.iter().rev().skip(1) {
            h.request(false);
            settle(&mut h, &mut mesh, &mut dirty);
            // Back to nothing masked reads as zeros, however the mask is stored.
            let got = mesh.mask.values();
            assert!(got.iter().enumerate().all(|(i, v)| *v == want.get(i).copied().unwrap_or(0.0)));
        }
        for want in seen.iter().skip(1) {
            h.request(true);
            settle(&mut h, &mut mesh, &mut dirty);
            assert_eq!(mesh.mask.values(), want.as_slice());
        }
    }

    #[test]
    fn hiding_steps_undo_and_redo_exactly_among_strokes_and_pack_with_the_rest() {
        use crate::hide;
        let mut mesh = SculptMesh::icosphere(4, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = history(1 << 30);
        let mut seen: Vec<Vec<u64>> = vec![Vec::new()];
        for i in 0..4 {
            let step = nudge(&mut mesh, &mut dirty, Tool::Draw, Vec3::new(i as f32 * 0.3 - 0.4, 0.1, 1.0).normalize(), 0.4);
            h.push(step, &mesh);
            // Hide a slab of the model, a different one each time.
            let bits = {
                let mut job = hide::Job::start(hide::Op::Invert, &mesh);
                while !job.step(&mesh, Duration::from_millis(5)) {}
                let mut b = job.finish();
                for w in b.iter_mut().skip(i * 7) {
                    *w &= 0x0F0F_F0F0_0F0F_F0F0;
                }
                b
            };
            let change = mesh.set_hidden(bits);
            assert!(!change.is_empty());
            h.push_hide(change);
            seen.push(mesh.hide.bits().to_vec());
        }
        settle(&mut h, &mut mesh, &mut dirty);
        // Back through every step, hiding and strokes alike, and forward again.
        for want in seen.iter().rev().skip(1) {
            h.request(false);
            h.request(false);
            settle(&mut h, &mut mesh, &mut dirty);
            assert_eq!(mesh.hide.bits().to_vec(), *want);
            assert_eq!(mesh.hide.count(), want.iter().map(|w| w.count_ones() as usize).sum::<usize>());
        }
        assert!(!mesh.hide.any());
        for want in seen.iter().skip(1) {
            h.request(true);
            h.request(true);
            settle(&mut h, &mut mesh, &mut dirty);
            assert_eq!(mesh.hide.bits().to_vec(), *want);
        }
        // A whole-mesh step carries what's hidden across, both ways.
        let before = MeshData::of(&mesh);
        assert_eq!(*before.hidden, **mesh.hide.bits());
        let rebuilt = before.into_mesh();
        assert_eq!(**rebuilt.hide.bits(), **mesh.hide.bits());
        assert!((0..mesh.pos.len()).all(|v| rebuilt.hide.vert(v) == mesh.hide.vert(v)));
        let packed = PackedMesh::pack(&MeshData::of(&mesh), None).unpack().unwrap();
        assert_eq!(*packed.hidden, **mesh.hide.bits());
    }

    /// A step that builds the model again keeps the sculpt layers in its own sides, so undoing it brings them back as they were.
    #[test]
    fn the_sculpt_layers_ride_in_a_whole_mesh_step() {
        use crate::sculptlayers as sl;
        let mut mesh = SculptMesh::icosphere(3, 1.0);
        sl::add_layer(&mut mesh).unwrap();
        mesh.layers.channel_mut(1).values[7 * 3 + 2] = 0.125;
        let data = MeshData::of(&mesh);
        assert_eq!(data.layers.as_ref().unwrap().len(), 2);
        let packed = PackedMesh::pack(&data, None);
        assert!(packed.bytes() > mesh.pos.len() * 12 * 2, "the layers count in what a step weighs");
        let back = packed.unpack().unwrap().into_mesh();
        assert_eq!(back.layers.len(), 2);
        assert_eq!(back.layers.channel(1).values, mesh.layers.channel(1).values);
        assert_eq!(sl::stack(&back).unwrap().list.len(), 1);
        // And a mesh with none has none.
        assert!(MeshData::of(&SculptMesh::icosphere(2, 1.0)).layers.is_none());
    }

    #[test]
    fn only_the_top_step_is_kept_as_floats() {
        let mut mesh = SculptMesh::icosphere(4, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = history(1 << 30);
        for i in 0..6 {
            let step = nudge(&mut mesh, &mut dirty, Tool::Draw, Vec3::new(i as f32 * 0.3 - 0.8, 0.0, 1.0).normalize(), 0.4);
            h.push(step, &mesh);
        }
        settle(&mut h, &mut mesh, &mut dirty);
        let hot = h.undo.iter().filter(|e| matches!(e.body, Body::Hot(_))).count();
        assert_eq!(hot, 1);
        assert!(matches!(h.undo.back().unwrap().body, Body::Hot(_)));
    }

    #[test]
    fn over_the_budget_the_oldest_go_and_the_newest_stays() {
        let mut mesh = SculptMesh::icosphere(4, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let one = {
            let mut m = SculptMesh::icosphere(4, 1.0);
            let mut d = Dirty::default();
            d.begin(m.pos.len());
            PackedStep::pack(Delta::from_step(nudge(&mut m, &mut d, Tool::Draw, Vec3::Z, 0.5), &m)).bytes()
        };
        // Room for about five packed steps (and the hot one on top).
        let mut h = history(one * 5 + 40_000);
        for i in 0..40 {
            let at = Vec3::new((i as f32).sin(), (i as f32 * 0.7).cos(), 1.0).normalize();
            let step = nudge(&mut mesh, &mut dirty, Tool::Draw, at, 0.5);
            h.push(step, &mesh);
            settle(&mut h, &mut mesh, &mut dirty);
            assert!(h.stats().used <= h.stats().budget || h.stats().undo == 1, "{:?}", h.stats());
        }
        let s = h.stats();
        assert!(s.undo >= 3 && s.undo < 40, "{s:?}");
        assert_eq!(s.undo + s.dropped, 40);
        // What's left still undoes to a mesh that is that many steps back, and the newest goes first.
        let newest = mesh.pos.clone();
        h.request(false);
        settle(&mut h, &mut mesh, &mut dirty);
        assert_ne!(mesh.pos, newest);
        // A smaller budget lets more go at once.
        h.set_budget(1);
        assert_eq!(h.stats().undo, 1);
        assert!(h.can_undo());
    }

    #[test]
    fn a_topology_change_swaps_in_a_different_mesh_and_undoes_back() {
        let mut dirty = Dirty::default();
        let mut a = SculptMesh::icosphere(3, 1.0);
        let mut m = vec![0.0; a.pos.len()];
        m[10] = 1.0;
        m[11] = 0.5;
        a.mask.install(m);
        let mut b = SculptMesh::icosphere(5, 0.7);
        let mut mb = vec![0.0; b.pos.len()];
        mb[200] = 0.25;
        b.mask.install(mb);
        let (data_a, data_b) = (MeshData::of(&a), MeshData::of(&b));
        let mut h = history(1 << 30);
        let mut mesh = a;
        dirty.begin(mesh.pos.len());

        // A stroke on the first mesh, then the topology change (the tool swaps mesh and says so), then a stroke on the new one.
        let s1 = nudge(&mut mesh, &mut dirty, Tool::Draw, Vec3::Z, 0.5);
        h.push(s1, &mesh);
        let after_stroke = MeshData::of(&mesh);
        h.push_topology(MeshData::of(&mesh), MeshData { pos: data_b.pos.clone(), tris: data_b.tris.clone(), mask: data_b.mask.clone(), colour: Default::default(), hidden: Default::default(), sets: Default::default(), multi: None, layers: None, skin: None });
        mesh = data_b.into_mesh();
        dirty.begin(mesh.pos.len());
        let s2 = nudge(&mut mesh, &mut dirty, Tool::Draw, Vec3::X * 0.7, 0.3);
        h.push(s2, &mesh);
        let b_final = MeshData::of(&mesh);

        // Back through the stroke on b, the change, and the stroke on a.
        h.request(false);
        let seen = settle(&mut h, &mut mesh, &mut dirty);
        assert!(seen.iter().any(|u| u.moved));
        assert_eq!(mesh.pos.len(), b_final.pos.len());
        h.request(false);
        let seen = settle(&mut h, &mut mesh, &mut dirty);
        let built = seen.into_iter().find_map(|u| u.rebuilt).expect("the old mesh is built");
        mesh = built.mesh;
        dirty.begin(mesh.pos.len());
        assert_eq!(mesh.pos, after_stroke.pos);
        assert_eq!(*mesh.tris, *after_stroke.tris);
        assert_eq!(mesh.mask.values(), after_stroke.mask.as_slice());
        let mut cache = built.pos_cache;
        assert_eq!(cache.snapshot(&mesh.pos).flatten(), mesh.pos, "the save cache starts out right");
        assert!(mesh.neighbours(0).len() >= 5, "its adjacency is built");
        h.request(false);
        settle(&mut h, &mut mesh, &mut dirty);
        assert_eq!(mesh.pos, data_a.pos, "the first stroke is undone too");
        assert!(!h.can_undo());

        // And forward again: the stroke on a, the change to b, the stroke on b.
        h.request(true);
        settle(&mut h, &mut mesh, &mut dirty);
        assert_eq!(mesh.pos, after_stroke.pos);
        h.request(true);
        let seen = settle(&mut h, &mut mesh, &mut dirty);
        mesh = seen.into_iter().find_map(|u| u.rebuilt).expect("the new mesh is built").mesh;
        dirty.begin(mesh.pos.len());
        assert_eq!(mesh.pos.len(), 10 * 4usize.pow(5) + 2);
        h.request(true);
        settle(&mut h, &mut mesh, &mut dirty);
        assert_eq!(mesh.pos, b_final.pos);
        assert_eq!(mesh.mask.values(), b_final.mask.as_slice());
        assert!(!h.can_redo());
    }

    #[test]
    fn a_topology_step_holds_the_model_still_until_it_lands() {
        let a = SculptMesh::icosphere(3, 1.0);
        let b = SculptMesh::icosphere(4, 1.0);
        let mut h = history(1 << 30);
        h.push_topology(MeshData::of(&a), MeshData::of(&b));
        let mut mesh = SculptMesh::icosphere(4, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        h.request(false);
        // Asked at once, while the worker is still packing: nothing happens until it's ready, and nothing is lost.
        let first = h.update(&mut mesh, &mut dirty);
        assert!(!first.moved);
        let seen = settle(&mut h, &mut mesh, &mut dirty);
        assert!(seen.iter().any(|u| u.rebuilt.is_some()));
        assert!(!h.busy());
    }

    #[test]
    fn an_undo_pressed_while_the_model_is_busy_waits_and_is_done_when_it_is_free() {
        let a = SculptMesh::icosphere(3, 1.0);
        let b = SculptMesh::icosphere(4, 1.0);
        let mut h = history(1 << 30);
        h.push_topology(MeshData::of(&a), MeshData::of(&b));
        let mut mesh = SculptMesh::icosphere(4, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        // Pressed while the step is still packing and the card is still taking the mesh: kept, not lost, and not done yet either.
        h.keep_press(false);
        assert_eq!(h.held(), 1);
        for _ in 0..3 {
            let u = h.update(&mut mesh, &mut dirty);
            assert!(!u.moved && u.rebuilt.is_none(), "a held press does nothing until it is released");
        }
        // The model is free: the press goes in, and the step is undone.
        h.release();
        assert_eq!(h.held(), 0);
        let seen = settle(&mut h, &mut mesh, &mut dirty);
        let rebuilt: Vec<usize> = seen.iter().filter_map(|u| u.rebuilt.as_ref().map(|r| r.mesh.pos.len())).collect();
        assert_eq!(rebuilt.len(), 1, "the undo happened once the pack had landed");
        assert_eq!(rebuilt[0], a.pos.len());
        assert!(h.can_redo() && !h.can_undo());
    }

    #[test]
    fn undoing_a_level_step_brings_back_the_levels_with_the_mesh() {
        use crate::multires::{Source, lower, subdivide};
        fn src(m: &SculptMesh) -> Source<'_> {
            Source { pos: &m.pos, tris: &m.tris, adj: &m.adj, mask: m.mask.values(), colour: &[], hidden: m.hide.bits(), sets: m.sets.ids(), multi: m.multi.as_ref() }
        }
        let say = |_: f32| {};
        let base = SculptMesh::icosphere(3, 1.0);
        let top = subdivide(&src(&base), &say).unwrap();
        let down = lower(&src(&top), &say).unwrap();
        let mut h = history(1 << 30);
        h.push_topology(MeshData::of(&top), MeshData::of(&down));
        let mut mesh = lower(&src(&top), &say).unwrap();
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        h.request(false);
        let seen = settle(&mut h, &mut mesh, &mut dirty);
        let built = seen.into_iter().find_map(|u| u.rebuilt).expect("the level above is rebuilt");
        let back = built.mesh;
        assert_eq!(back.pos, top.pos);
        let m = back.multi.as_ref().expect("the levels come back with it");
        assert_eq!(m.current, 1);
        m.check(back.pos.len(), back.tris.len()).unwrap();
    }

    #[test]
    fn undoing_a_delete_of_levels_brings_the_levels_back_on_the_same_points() {
        use crate::multires::{Source, lower, subdivide};
        fn src(m: &SculptMesh) -> Source<'_> {
            Source { pos: &m.pos, tris: &m.tris, adj: &m.adj, mask: m.mask.values(), colour: &[], hidden: m.hide.bits(), sets: m.sets.ids(), multi: m.multi.as_ref() }
        }
        fn after_multi(m: &SculptMesh) -> Option<Arc<Multires>> {
            m.multi.as_ref().unwrap().without_above().map(Arc::new)
        }
        let say = |_: f32| {};
        let base = SculptMesh::icosphere(2, 1.0);
        let one = subdivide(&src(&base), &say).unwrap();
        let two = subdivide(&src(&one), &say).unwrap();
        let mid = lower(&src(&two), &say).unwrap();
        let cut = mid.multi.as_ref().unwrap().without_above().map(Arc::new);
        assert!(cut.is_some());
        let before = MeshData::of(&mid);
        let after = MeshData { pos: mid.pos.clone(), tris: mid.tris.clone(), mask: Vec::new(), colour: Default::default(), hidden: mid.hide.bits().clone(), sets: Default::default(), multi: cut, layers: None, skin: None };
        let mut h = history(1 << 30);
        h.push_topology(before, after);
        let mut mesh = SculptMesh::from_shared(mid.pos.clone(), mid.tris.clone());
        mesh.multi = after_multi(&mid);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        h.request(false);
        let seen = settle(&mut h, &mut mesh, &mut dirty);
        let back = seen.into_iter().find_map(|u| u.rebuilt).expect("the model comes back with its levels").mesh;
        assert_eq!(back.pos, mid.pos);
        let m = back.multi.as_ref().expect("the levels are back");
        assert_eq!((m.current, m.top()), (1, 2));
        m.check(back.pos.len(), back.tris.len()).unwrap();
    }

    #[test]
    fn clearing_forgets_everything_even_a_build_on_its_way() {
        let a = SculptMesh::icosphere(3, 1.0);
        let b = SculptMesh::icosphere(4, 1.0);
        let mut h = history(1 << 30);
        h.push_topology(MeshData::of(&a), MeshData::of(&b));
        let mut mesh = SculptMesh::icosphere(4, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        h.request(false);
        crate::testwait::until("the build never began", || {
            h.update(&mut mesh, &mut dirty);
            h.busy()
        });
        h.clear();
        assert!(!h.busy() && !h.can_undo());
        // The worker is still on the build (clearing forgets it, it doesn't stop it). The count of jobs with the worker is the barrier: when it
        // is back to nothing the build has been and gone, however slow the worker was, and nothing has been waited for by the clock.
        crate::testwait::until("the worker never finished", || {
            let u = h.update(&mut mesh, &mut dirty);
            assert!(u.rebuilt.is_none() && !u.moved, "a cleared build landed");
            h.jobs == 0
        });
    }

    #[test]
    fn the_budget_follows_the_machine_and_the_setting() {
        assert_eq!(automatic_budget(None), 1 << 30);
        assert_eq!(automatic_budget(Some(2 << 30)), 512 * MB, "a small machine still gets half a gigabyte");
        assert_eq!(automatic_budget(Some(16 << 30)), 2 << 30);
        assert_eq!(automatic_budget(Some(256 << 30)), 4 << 30, "and a big one stops at four");
        assert_eq!(Settings { budget_mb: Some(300) }.budget(), 300 << 20);
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.budget_mb, None);
        let text = serde_json::to_string(&Settings { budget_mb: Some(2048) }).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&text).unwrap().budget_mb, Some(2048));
        assert_eq!(size_text(212 << 20), "212 MB");
        assert_eq!(size_text(3 << 29), "1.5 GB");
    }

    /// The points of a mesh as the window shares them with the worker for a pin.
    fn snap(mesh: &SculptMesh) -> PageSnap<Vec3> {
        PageCache::build(&mesh.pos).snapshot(&mesh.pos)
    }

    /// The chosen pin's points once the worker has them (the window asks every frame the History brush is in hand).
    fn ready_pin(h: &mut History, mesh: &mut SculptMesh, dirty: &mut Dirty) -> Arc<Vec<Vec3>> {
        let mut got = None;
        crate::testwait::until("the pin never came", || {
            match h.pin_points(true, mesh) {
                Ok(p) => {
                    got = Some(p);
                    return true;
                }
                Err(PinWhy::Loading) => {}
                Err(other) => panic!("{other:?}"),
            }
            h.update(mesh, dirty);
            false
        });
        got.unwrap()
    }

    /// Walks to `place`, installing a mesh the worker rebuilds on the way, as the window does.
    fn walk(h: &mut History, mesh: &mut SculptMesh, dirty: &mut Dirty, place: usize) {
        h.goto(place);
        crate::testwait::until("the walk never ended", || {
            let u = h.update(mesh, dirty);
            dirty.finish(mesh);
            dirty.begin(mesh.pos.len());
            if let Some(b) = u.rebuilt {
                *mesh = b.mesh;
                dirty.begin(mesh.pos.len());
            }
            h.idle()
        });
    }

    fn some_strokes(mesh: &mut SculptMesh, dirty: &mut Dirty, h: &mut History, n: usize) -> Vec<Vec<Vec3>> {
        let mut states = vec![mesh.pos.clone()];
        for i in 0..n {
            let at = Vec3::new((i as f32 * 0.5).sin(), (i as f32 * 0.3).cos(), 1.0).normalize();
            let step = nudge(mesh, dirty, if i % 4 == 3 { Tool::Smooth } else { Tool::Draw }, at, 0.4);
            h.push(step, mesh);
            h.label(if i % 4 == 3 { "Smooth" } else { "Draw" });
            states.push(mesh.pos.clone());
        }
        states
    }

    #[test]
    fn walking_to_a_place_lands_on_that_state_whichever_way_it_goes() {
        let mut mesh = SculptMesh::icosphere(4, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = history(1 << 30);
        let states = some_strokes(&mut mesh, &mut dirty, &mut h, 20);
        assert_eq!((h.len(), h.position()), (20, 20));
        for place in [0, 20, 5, 9, 3, 12, 12, 0, 7, 19, 20] {
            walk(&mut h, &mut mesh, &mut dirty, place);
            assert_eq!(h.position(), place);
            assert_eq!(mesh.pos, states[place], "place {place}");
            assert_eq!(h.len(), 20);
        }
        // Names run with the steps, oldest first, whether they're done or not.
        walk(&mut h, &mut mesh, &mut dirty, 6);
        assert_eq!(h.name_at(0), "Draw");
        assert_eq!(h.name_at(3), "Smooth");
        assert_eq!(h.name_at(19), "Smooth");
        assert_eq!(h.name_at(20), "");
        // Past the ends is the ends.
        h.goto(500);
        assert_eq!(h.walking(), Some(20));
    }

    #[test]
    fn a_new_goal_mid_walk_turns_it_round_and_a_walk_takes_several_steps_a_frame_when_they_are_ready() {
        let mut mesh = SculptMesh::icosphere(4, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = history(1 << 30);
        let states = some_strokes(&mut mesh, &mut dirty, &mut h, 16);
        settle(&mut h, &mut mesh, &mut dirty);
        h.goto(0);
        let (mut most, mut frames) = (0, 0);
        let mut turned = false;
        crate::testwait::until("the walk never ended", || {
            if h.idle() {
                return true;
            }
            let before = h.position();
            let u = h.update(&mut mesh, &mut dirty);
            dirty.finish(&mut mesh);
            dirty.begin(mesh.pos.len());
            most = most.max(before.abs_diff(h.position()));
            frames += 1;
            if !turned && h.position() <= 10 {
                turned = true;
                h.goto(14);
            }
            assert!(u.rebuilt.is_none());
            h.idle()
        });
        assert!(turned && h.position() == 14);
        assert_eq!(mesh.pos, states[14]);
        assert!(most >= 1 && frames > 0);
        // Asking for an undo by hand ends a walk and does its one step.
        h.goto(0);
        h.request(false);
        assert_eq!(h.walking(), None);
        settle(&mut h, &mut mesh, &mut dirty);
        assert_eq!(mesh.pos, states[13]);
    }

    #[test]
    fn walking_crosses_a_topology_step_and_the_mesh_that_lands_is_the_one_for_that_place() {
        let mut mesh = SculptMesh::icosphere(3, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = history(1 << 30);
        let mut states = some_strokes(&mut mesh, &mut dirty, &mut h, 4);
        // A remesh into a finer sphere, and strokes on that.
        let finer = SculptMesh::icosphere(4, 1.0);
        h.push_topology(MeshData::of(&mesh), MeshData::of(&finer));
        h.label("Remesh");
        mesh = finer;
        dirty.begin(mesh.pos.len());
        states.push(mesh.pos.clone());
        states.extend(some_strokes(&mut mesh, &mut dirty, &mut h, 4).into_iter().skip(1));
        assert_eq!(h.len(), 9);
        for place in [0, 9, 5, 4, 9, 2, 6] {
            walk(&mut h, &mut mesh, &mut dirty, place);
            assert_eq!(h.position(), place);
            assert_eq!(mesh.pos, states[place], "place {place}");
        }
    }

    #[test]
    fn a_pin_keeps_the_points_exactly_counts_in_the_budget_and_goes_with_a_new_model() {
        let mut mesh = SculptMesh::icosphere(5, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = history(1 << 30);
        some_strokes(&mut mesh, &mut dirty, &mut h, 3);
        assert_eq!(h.pin_points(true, &mesh).err(), Some(PinWhy::NoPin));
        h.pin(snap(&mesh)).unwrap();
        let pinned = mesh.pos.clone();
        // It sits after the step just done, and weighs less than the plain points once packed.
        assert_eq!(h.pin_info().map(|p| p.place), Some(3));
        some_strokes(&mut mesh, &mut dirty, &mut h, 2);
        settle(&mut h, &mut mesh, &mut dirty);
        let info = h.pin_info().unwrap();
        let (place, bytes, verts) = (info.place, info.bytes, info.verts);
        assert_eq!((place, verts), (3, pinned.len()));
        assert!(bytes < pinned.len() * 12, "packed to {bytes}");
        assert_eq!(h.stats().pin, bytes);
        assert!(h.stats().used >= bytes);
        // Not wanted: the floats go. Wanted again: they come back from the pack, exactly.
        assert_eq!(h.pin_points(false, &mesh).err(), Some(PinWhy::Unwanted));
        assert!(h.pin_hot.is_none());
        let mut back = None;
        crate::testwait::until("the pin never came back", || {
            match h.pin_points(true, &mesh) {
                Ok(p) => {
                    back = Some(p);
                    return true;
                }
                Err(PinWhy::Loading) => {}
                Err(other) => panic!("{other:?}"),
            }
            h.update(&mut mesh, &mut dirty);
            false
        });
        let back = back.unwrap();
        assert_eq!(*back, pinned);
        // A pin the undo memory can't spare is refused, and says so.
        let mut tight = history(pinned.len() * 12 / 2 - 1);
        assert!(tight.pin(snap(&mesh)).is_err());
        h.clear();
        assert_eq!(h.pin_info(), None);
        assert_eq!(h.stats().pin, 0);
    }

    #[test]
    fn a_pin_wont_paint_once_the_topology_has_changed_not_even_after_undoing_back_to_it() {
        let mut mesh = SculptMesh::icosphere(3, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = history(1 << 30);
        some_strokes(&mut mesh, &mut dirty, &mut h, 2);
        h.pin(snap(&mesh)).unwrap();
        assert!(ready_pin(&mut h, &mut mesh, &mut dirty).len() == mesh.pos.len());
        let finer = SculptMesh::icosphere(4, 1.0);
        h.push_topology(MeshData::of(&mesh), MeshData::of(&finer));
        mesh = finer;
        dirty.begin(mesh.pos.len());
        assert_eq!(h.pin_points(true, &mesh).err(), Some(PinWhy::Changed));
        // Back on the old mesh the pin fits again, and forward on the new one it doesn't.
        settle(&mut h, &mut mesh, &mut dirty);
        walk(&mut h, &mut mesh, &mut dirty, 1);
        assert!(h.pin_points(true, &mesh).is_ok(), "the same topology as when it was pinned");
        walk(&mut h, &mut mesh, &mut dirty, 3);
        assert_eq!(h.pin_points(true, &mesh).err(), Some(PinWhy::Changed));
        assert!(PinWhy::Changed.words().contains("Pin this point again"));
    }

    #[test]
    fn the_history_brush_paints_the_pinned_points_back_by_falloff_and_leaves_masked_clay_be() {
        let mut mesh = SculptMesh::icosphere(5, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let pinned = std::sync::Arc::new(mesh.pos.clone());
        // Dig a dent with a few Draw dabs, then mask a patch of it.
        let at = Vec3::Z;
        for _ in 0..4 {
            nudge(&mut mesh, &mut dirty, Tool::Draw, at, 0.5);
        }
        let dented = mesh.pos.clone();
        assert!(dented.iter().zip(pinned.iter()).any(|(a, b)| a != b));
        mesh.mask.ensure(mesh.pos.len());
        let masked: Vec<usize> = (0..mesh.pos.len()).filter(|&v| mesh.pos[v].x > 0.1 && mesh.pos[v].z > 0.6).collect();
        for &v in &masked {
            mesh.mask.set(v, 1.0);
        }
        let gap = |m: &SculptMesh, v: usize| m.pos[v].distance(pinned[v]);
        let free: Vec<usize> = (0..mesh.pos.len()).filter(|v| !masked.contains(v)).collect();
        let before: f32 = free.iter().map(|&v| gap(&mesh, v)).sum();
        let mut stroke = Stroke::begin(Tool::History, &mesh, Before::default());
        stroke.pinned(pinned.clone());
        for _ in 0..12 {
            stroke.dab(&mut mesh, Dab { centre: at, radius: 0.5, strength: 1.0, invert: false }, &mut dirty);
            dirty.finish(&mut mesh);
            dirty.begin(mesh.pos.len());
        }
        let after: f32 = free.iter().map(|&v| gap(&mesh, v)).sum();
        assert!(after < before * 0.2, "the dent is nearly gone: {before} to {after}");
        for &v in &masked {
            assert_eq!(mesh.pos[v], dented[v], "masked clay stayed put");
        }
        // Nothing outside the brush moved, and no point ends further from its pin than it began.
        for v in 0..mesh.pos.len() {
            if mesh.pos[v].distance(at) > 0.6 {
                assert_eq!(mesh.pos[v], dented[v]);
            }
            assert!(gap(&mesh, v) <= (dented[v] - pinned[v]).length() + 1e-6);
        }
        // The stroke is one undoable step like any other.
        assert!(!stroke.before.verts.is_empty());
        // Without a pin the brush does nothing.
        let mut bare = Stroke::begin(Tool::History, &mesh, Before::default());
        bare.dab(&mut mesh, Dab { centre: at, radius: 0.5, strength: 1.0, invert: false }, &mut dirty);
        assert!(bare.before.verts.is_empty());
    }

    #[test]
    fn several_pins_are_kept_each_counted_the_chosen_one_paints_and_the_oldest_goes_for_a_new_one() {
        let mut mesh = SculptMesh::icosphere(4, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = history(1 << 30);
        let mut points = Vec::new();
        for _ in 0..3 {
            some_strokes(&mut mesh, &mut dirty, &mut h, 2);
            points.push(mesh.pos.clone());
            assert_eq!(h.pin(snap(&mesh)), Ok(0));
        }
        settle(&mut h, &mut mesh, &mut dirty);
        let pins = h.pins();
        assert_eq!(pins.iter().map(|p| (p.number, p.place)).collect::<Vec<_>>(), [(1, 2), (2, 4), (3, 6)]);
        assert!(pins[2].selected && !pins[0].selected && pins.iter().all(|p| p.fits));
        assert_eq!(h.stats().pin, pins.iter().map(|p| p.bytes).sum::<usize>());
        assert!(h.stats().used >= h.stats().pin);
        // Each paints its own points, and only the chosen one is held as floats.
        for (i, want) in points.iter().enumerate() {
            h.select_pin(pins[i].id);
            assert_eq!(h.pin_info().map(|p| p.number), Some(i + 1));
            assert_eq!(*ready_pin(&mut h, &mut mesh, &mut dirty), *want, "pin {}", i + 1);
        }
        // Unpinning the chosen one chooses the newest left; a fourth and a fifth make the oldest go.
        h.unpin(pins[0].id);
        assert_eq!(h.pins().len(), 2);
        assert_eq!(h.pin_info().map(|p| p.number), Some(3));
        assert_eq!((h.pin(snap(&mesh)), h.pin(snap(&mesh))), (Ok(0), Ok(0)));
        assert_eq!(h.pins().len(), PIN_MAX);
        assert_eq!(h.pin(snap(&mesh)), Ok(1));
        assert_eq!(h.pins().iter().map(|p| p.number).collect::<Vec<_>>(), [3, 4, 5, 6]);
        // Pins that don't fit the undo memory together go oldest first.
        let raw = mesh.pos.len() * 12;
        let mut tight = history(raw * 5 / 2 + 1);
        assert_eq!(tight.pin(snap(&mesh)), Ok(0));
        assert_eq!(tight.pin(snap(&mesh)), Ok(1), "two plain copies are more than half of this budget");
        assert_eq!(tight.pins().len(), 1);
        h.unpin_all();
        assert!(h.pins().is_empty() && h.pin_info().is_none());
    }

    #[test]
    fn a_press_of_undo_takes_a_big_step_a_slice_a_frame_and_lands_where_one_go_would() {
        let mut mesh = SculptMesh::icosphere(5, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = history(1 << 30);
        let before = mesh.pos.clone();
        let step = nudge(&mut mesh, &mut dirty, Tool::Draw, Vec3::new(0.0, 1.0, 0.0), 1.2);
        h.push(step, &mesh);
        let after = mesh.pos.clone();
        h.walk_verts = 1000;
        let moved = (0..mesh.pos.len()).filter(|&v| before[v] != after[v]).count();
        assert!(moved > 2 * h.walk_verts, "a step has {moved} points to a slice of {}", h.walk_verts);
        settle(&mut h, &mut mesh, &mut dirty);
        for redo in [false, true] {
            h.request(redo);
            let (mut frames, mut most) = (0, 0);
            let end = Instant::now() + Duration::from_secs(30);
            while !h.idle() {
                h.update(&mut mesh, &mut dirty);
                most = most.max(dirty.moved.len());
                dirty.finish(&mut mesh);
                dirty.begin(mesh.pos.len());
                frames += 1;
                assert!(Instant::now() < end);
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(mesh.pos == if redo { after.clone() } else { before.clone() }, "redo {redo}");
            assert!(frames > 2, "a press went in over {frames} frames");
            assert!(most <= h.walk_verts + 1, "a frame moved {most} points");
        }
    }

    #[test]
    fn a_walk_takes_a_big_step_a_slice_a_frame_and_turning_round_in_the_middle_puts_it_back() {
        let mut mesh = SculptMesh::icosphere(5, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = history(1 << 30);
        // A few strokes that each move well over a slice's worth of points.
        let mut states = vec![mesh.pos.clone()];
        for i in 0..4 {
            let at = Vec3::new((i as f32).sin(), 0.5, (i as f32).cos()).normalize();
            let step = nudge(&mut mesh, &mut dirty, Tool::Draw, at, 1.2);
            h.push(step, &mesh);
            states.push(mesh.pos.clone());
        }
        h.walk_verts = 1000;
        let moved = (0..mesh.pos.len()).filter(|&v| states[0][v] != states[1][v]).count();
        assert!(moved > 2 * h.walk_verts, "a step has {moved} points to a slice of {}", h.walk_verts);
        settle(&mut h, &mut mesh, &mut dirty);
        h.goto(0);
        let (mut frames, mut most, mut half) = (0, 0, false);
        crate::testwait::until("the walk never ended", || {
            if h.idle() {
                return true;
            }
            h.update(&mut mesh, &mut dirty);
            most = most.max(dirty.moved.len());
            half |= h.partial.is_some() && h.busy();
            dirty.finish(&mut mesh);
            dirty.begin(mesh.pos.len());
            frames += 1;
            h.idle()
        });
        assert_eq!(mesh.pos, states[0]);
        assert!(half && frames > 4, "a step went in slices over {frames} frames");
        assert!(most <= h.walk_verts + 1, "a frame moved {most} points");
        // Forward, and turning round in the middle of a step, and by the goal's own place, and by a key.
        for turn in 0..3 {
            h.goto(4);
            let mut cut = false;
            while !cut {
                h.update(&mut mesh, &mut dirty);
                dirty.finish(&mut mesh);
                dirty.begin(mesh.pos.len());
                cut = h.partial.is_some();
                assert!(!h.idle());
            }
            assert_ne!(mesh.pos, states[h.position()], "half of a step is neither side of it");
            let at = h.position();
            match turn {
                0 => h.goto(0),
                1 => h.goto(at),
                _ => h.request(false),
            }
            settle(&mut h, &mut mesh, &mut dirty);
            let want = if turn == 2 { at.saturating_sub(1) } else { at };
            assert_eq!(h.position(), want, "turn {turn}");
            assert_eq!(mesh.pos, states[want], "turn {turn}");
            walk(&mut h, &mut mesh, &mut dirty, 0);
        }
        // And a key asking the way it was going finishes the step.
        h.goto(4);
        while h.partial.is_none() {
            h.update(&mut mesh, &mut dirty);
            dirty.finish(&mut mesh);
            dirty.begin(mesh.pos.len());
        }
        h.request(true);
        settle(&mut h, &mut mesh, &mut dirty);
        assert_eq!(mesh.pos, states[1]);
        assert!(!h.busy());
    }

    #[test]
    fn a_walk_takes_as_many_points_a_frame_as_the_window_has_shown_it_can_finish_in_a_few_milliseconds() {
        if std::env::var_os("BARRO_WALK_VERTS").is_some() {
            return;
        }
        let mut h = history(1 << 30);
        let start = h.walk_verts;
        // Too few points to learn from.
        h.note_cost(500, 9.0);
        assert_eq!(h.walk_verts, start);
        // A cheap point lets more through, a dear one fewer, and a run of dear ones pulls the average down but not to nothing.
        h.note_cost(30_000, 1.5);
        assert_eq!(h.walk_verts, 40_000);
        for _ in 0..40 {
            h.note_cost(30_000, 9.0);
        }
        assert!((5_500..=7_500).contains(&h.walk_verts), "{}", h.walk_verts);
        for _ in 0..40 {
            h.note_cost(30_000, 3000.0);
        }
        assert_eq!(h.walk_verts, WALK_MIN_VERTS);
        let mut quick = history(1 << 30);
        quick.note_cost(100_000, 0.01);
        assert_eq!(quick.walk_verts, WALK_MAX_VERTS);
    }

    #[test]
    fn a_walk_takes_what_the_frame_has_room_for_so_a_slower_display_gets_more_a_frame() {
        if std::env::var_os("BARRO_WALK_VERTS").is_some() {
            return;
        }
        let mut fast = history(1 << 30);
        let mut slow = history(1 << 30);
        for h in [&mut fast, &mut slow] {
            // A point costs 0.0001 ms, so 2 ms takes 20 000 of them.
            h.note_cost(30_000, 3.0);
            assert_eq!(h.walk_verts, 20_000);
        }
        // 165 Hz and 60 Hz, each with 1.5 ms of other work in the frame.
        for _ in 0..20 {
            fast.note_frame(6.06, 1.5);
            slow.note_frame(16.7, 1.5);
        }
        assert!(fast.walk_verts > 20_000 && fast.walk_verts < 35_000, "{}", fast.walk_verts);
        assert!(slow.walk_verts > 2 * fast.walk_verts, "{} against {}", slow.walk_verts, fast.walk_verts);
        // A point's cost is in a frame's milliseconds, so the points a frame takes never cost more than the interval less the rest and margin.
        for h in [&fast, &slow] {
            assert!(h.walk_verts as f32 * 0.0001 + 1.5 < if std::ptr::eq(h, &fast) { 6.06 } else { 16.7 });
        }
        // The triangles of a dynamic topology step are given their share of it.
        assert!(slow.slice > fast.slice && fast.slice > std::time::Duration::from_micros(SLICE_US));
        // Before any cost is known, the frame still sets the milliseconds, and the points follow the first cost seen.
        let mut fresh = history(1 << 30);
        fresh.note_frame(16.7, 1.5);
        assert!(fresh.walk_ms > 2.0);
        fresh.note_cost(30_000, 3.0);
        assert!(fresh.walk_verts > 20_000);
        // Nonsense is ignored, and a busy frame (more other work than interval) falls back to the least.
        let before = fresh.walk_ms;
        fresh.note_frame(f32::NAN, 1.0);
        fresh.note_frame(0.0, 1.0);
        assert_eq!(fresh.walk_ms, before);
        for _ in 0..40 {
            fresh.note_frame(6.0, 30.0);
        }
        assert!((fresh.walk_ms - WALK_FINISH_MS).abs() < 1e-3, "{}", fresh.walk_ms);
    }

    #[test]
    fn a_topology_step_is_named_for_what_made_it_and_keeps_its_name_through_the_walk() {
        let mut mesh = SculptMesh::icosphere(3, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = history(1 << 30);
        some_strokes(&mut mesh, &mut dirty, &mut h, 1);
        let finer = SculptMesh::icosphere(4, 1.0);
        h.push_topology(MeshData::of(&mesh), MeshData::of(&finer));
        assert_eq!(h.name_at(1), "New mesh", "until something names it");
        h.label("Remesh");
        h.label(format!("{} with dynamic topology", "Draw"));
        assert_eq!(h.name_at(1), "Draw with dynamic topology");
        h.label("Subdivide");
        assert_eq!(h.name_at(1), "Subdivide");
    }

    #[test]
    fn a_weight_stroke_is_a_named_step_that_undoes_and_redoes_the_same_words() {
        let mut mesh = SculptMesh::icosphere(2, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = history(1 << 30);
        h.push_weights(crate::skeleton::WeightXor { epoch: 7, words: vec![(3, [0xff, 0x10]), (9, [0, 1])], swap: None }, "Weight stroke");
        h.push_weights(crate::skeleton::WeightXor::default(), "Weight stroke");
        assert_eq!((h.len(), h.name_at(0)), (1, "Weight stroke"), "an empty stroke is no step");
        let mut walk = |h: &mut History, redo: bool| {
            h.request(redo);
            let mut got = Vec::new();
            crate::testwait::until("the weights never came back", || {
                let u = h.update(&mut mesh, &mut dirty);
                got.append(&mut dirty.weights);
                dirty.finish(&mut mesh);
                dirty.begin(mesh.pos.len());
                h.idle() && !u.more
            });
            got
        };
        for redo in [false, true, false] {
            let got = walk(&mut h, redo);
            assert_eq!(got.len(), 1, "one stroke comes back to the window");
            assert_eq!((got[0].epoch, got[0].words.clone()), (7, vec![(3, [0xff, 0x10]), (9, [0, 1])]));
        }
    }

    /// `cargo test --release history_timing -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn history_timing() {
        let n = 1_000_000;
        let verts: Vec<u32> = (0..n as u32).map(|i| i * 5).collect();
        let pos: Vec<Vec3> = verts.iter().map(|&v| Vec3::new((v as f32 * 1e-3).sin(), (v as f32 * 1e-3).cos(), v as f32 * 1e-7)).collect();
        let step = Delta { verts, pos, mask: Vec::new(), ..Delta::default() };
        let raw = step.bytes();
        let t = Instant::now();
        let packed = PackedStep::pack(Delta { verts: step.verts.clone(), pos: step.pos.clone(), mask: Vec::new(), ..Delta::default() });
        let pack_ms = t.elapsed().as_secs_f32() * 1000.0;
        let t = Instant::now();
        let back = packed.unpack().unwrap();
        let unpack_ms = t.elapsed().as_secs_f32() * 1000.0;
        let mut mesh = SculptMesh::icosphere(2, 1.0);
        mesh.pos.resize(5_000_000, Vec3::ZERO);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let t = Instant::now();
        back.apply(&mut mesh, &mut dirty);
        let swap_ms = t.elapsed().as_secs_f32() * 1000.0;
        let mut old = Step { verts: step.verts.clone(), pos: step.pos.clone(), mask: Vec::new(), ..Step::default() };
        let mut old_ms = 0.0;
        let mut new_ms = 0.0;
        for _ in 0..3 {
            dirty.begin(mesh.pos.len());
            let t = Instant::now();
            old.swap(&mut mesh, &mut dirty);
            old_ms = t.elapsed().as_secs_f32() * 1000.0;
            dirty.begin(mesh.pos.len());
            let t = Instant::now();
            back.apply(&mut mesh, &mut dirty);
            new_ms = t.elapsed().as_secs_f32() * 1000.0;
        }
        println!("(warm, each with a fresh dirty list: plain swap {old_ms:.1} ms, xor apply {new_ms:.1} ms)");
        println!("a step of {n} points: {:.1} MB raw, {:.1} MB packed; pack {pack_ms:.0} ms and unpack {unpack_ms:.0} ms (on the worker), first swap {swap_ms:.1} ms (the window, cold)", raw as f64 / 1e6, packed.bytes() as f64 / 1e6);
    }

    /// An object's worth of undo: its own mesh and history, and the numbers of the steps it has made.
    struct Obj {
        mesh: SculptMesh,
        dirty: Dirty,
        h: History,
        steps: Vec<u64>,
    }

    impl Obj {
        fn new(budget: usize) -> Obj {
            let mesh = SculptMesh::icosphere(4, 1.0);
            let mut dirty = Dirty::default();
            dirty.begin(mesh.pos.len());
            Obj { mesh, dirty, h: history(budget), steps: Vec::new() }
        }

        fn stroke(&mut self, i: usize) {
            let at = Vec3::new((i as f32).sin(), (i as f32 * 0.7).cos(), 1.0).normalize();
            let step = nudge(&mut self.mesh, &mut self.dirty, Tool::Draw, at, 0.5);
            self.h.push(step, &self.mesh);
            self.steps.push(self.h.newest().unwrap());
            settle(&mut self.h, &mut self.mesh, &mut self.dirty);
        }
    }

    fn held(objs: &mut [Obj]) -> usize {
        objs.iter().map(|o| o.h.used()).sum()
    }

    fn share_all(budget: usize, objs: &mut [Obj]) -> usize {
        share_budget(budget, &mut objs.iter_mut().map(|o| &mut o.h).collect::<Vec<_>>())
    }

    #[test]
    fn objects_share_one_budget_and_the_oldest_step_goes_whichever_object_it_is_on() {
        // Three objects, strokes taken in turn (so their ages interleave), and room for about two thirds of what they hold.
        let mut objs: Vec<Obj> = (0..3).map(|_| Obj::new(1 << 30)).collect();
        for i in 0..12 {
            objs[i % 3].stroke(i);
        }
        assert_eq!(objs.iter().map(|o| o.h.stats().undo).collect::<Vec<_>>(), [4, 4, 4]);
        let all: usize = held(&mut objs);
        let budget = all * 2 / 3;
        let after = share_all(budget, &mut objs);
        assert!(after <= budget, "{after} held of {budget}");
        assert_eq!(after, held(&mut objs));
        // Each gave something up (they were all the same age), and what went is older than all that stayed.
        let counts: Vec<usize> = objs.iter().map(|o| o.h.stats().undo).collect();
        assert!(counts.iter().all(|&c| c >= 1 && c < 4), "{counts:?}");
        let mut gone = Vec::new();
        let mut kept = Vec::new();
        for o in &objs {
            for (k, &id) in o.steps.iter().enumerate() {
                let newest = k + 1 == o.steps.len();
                match o.h.place(id) {
                    Place::Gone => gone.push(id),
                    _ if !newest => kept.push(id),
                    _ => {}
                }
            }
        }
        assert!(!gone.is_empty());
        assert!(gone.iter().max() < kept.iter().min(), "gone {gone:?}, kept {kept:?}");
    }

    #[test]
    fn every_object_keeps_its_newest_step_even_when_the_budget_is_nothing() {
        let mut objs: Vec<Obj> = (0..4).map(|_| Obj::new(1 << 30)).collect();
        for i in 0..12 {
            objs[i % 4].stroke(i);
        }
        let after = share_all(1, &mut objs);
        assert!(after > 1, "the newest steps still weigh something");
        for o in &objs {
            assert_eq!(o.h.stats().undo, 1);
            assert_eq!(o.h.place(*o.steps.last().unwrap()), Place::Done);
            assert!(o.h.can_undo());
        }
    }

    #[test]
    fn an_object_that_is_busy_does_not_hold_the_others_to_a_fifth_of_the_budget() {
        // One object made many steps first, the others a few after: the busy one's older steps go before the quiet ones' newer.
        let mut objs: Vec<Obj> = (0..3).map(|_| Obj::new(1 << 30)).collect();
        for i in 0..20 {
            objs[0].stroke(i);
        }
        for i in 0..3 {
            objs[1].stroke(i + 20);
            objs[2].stroke(i + 23);
        }
        let per = held(&mut objs) / 26;
        share_all(per * 12, &mut objs);
        let counts: Vec<usize> = objs.iter().map(|o| o.h.stats().undo).collect();
        assert_eq!(&counts[1..], [3, 3], "the quiet objects lost nothing: {counts:?}");
        assert!((3..=9).contains(&counts[0]), "{counts:?}");
    }

    #[test]
    fn pins_count_in_the_shared_budget_and_are_not_let_go_for_it() {
        let mut objs: Vec<Obj> = (0..2).map(|_| Obj::new(1 << 30)).collect();
        for i in 0..8 {
            objs[i % 2].stroke(i);
        }
        let o = &mut objs[0];
        o.h.pin(snap(&o.mesh)).unwrap();
        settle(&mut o.h, &mut o.mesh, &mut o.dirty);
        let pin = objs[0].h.stats().pin;
        assert!(pin > 0);
        let before = held(&mut objs);
        let steps_before: usize = objs.iter().map(|o| o.h.stats().undo).sum();
        // A budget that half the steps would fit in beside the pin.
        let steps_only = before - pin;
        let budget = steps_only / 2 + pin;
        let after = share_all(budget, &mut objs);
        assert!(after <= budget, "{after} held of {budget}");
        assert!(objs.iter().map(|o| o.h.stats().undo).sum::<usize>() < steps_before, "the pin's weight cost some steps");
        assert_eq!(objs[0].h.stats().pin, pin, "and the pin stayed");
    }

    #[test]
    fn moving_the_object_is_a_step_undone_and_redone_with_the_strokes_either_side() {
        let mut mesh = SculptMesh::icosphere(3, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = crate::testwait::history(64 << 20);
        let mut object = glam::Affine3A::IDENTITY;
        let step = nudge(&mut mesh, &mut dirty, Tool::Draw, Vec3::new(0.0, 0.0, 1.0), 0.4);
        h.push(step, &mesh);
        let placed = glam::Affine3A::from_rotation_translation(glam::Quat::from_rotation_x(0.5), Vec3::new(1.0, 2.0, 3.0));
        h.push_place(object, placed, "Move");
        object = placed;
        let after = nudge(&mut mesh, &mut dirty, Tool::Draw, Vec3::new(0.0, 1.0, 0.0), 0.4);
        h.push(after, &mesh);
        // Back over the second stroke, the move, then the first stroke.
        h.request(false);
        settle_with(&mut h, &mut mesh, &mut dirty, &mut object);
        assert_eq!(object, placed, "undoing the stroke leaves the object alone");
        h.request(false);
        settle_with(&mut h, &mut mesh, &mut dirty, &mut object);
        assert_eq!(object, glam::Affine3A::IDENTITY, "undoing the move puts the object back, to the bit");
        h.request(true);
        settle_with(&mut h, &mut mesh, &mut dirty, &mut object);
        assert_eq!(object, placed, "redoing it places it again, to the bit");
        // A move that changes nothing isn't a step.
        let n = h.stats().undo;
        h.push_place(object, object, "Move");
        assert_eq!(h.stats().undo, n);
    }

    #[test]
    fn drawing_and_taking_away_lines_are_steps_undone_and_redone_with_the_model_keeping_the_right_lines() {
        use crate::lines::{Line, Purpose, edge_path};
        let mut mesh = SculptMesh::icosphere(3, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = crate::testwait::history(64 << 20);
        let a = Line::new(Purpose::Seam, edge_path(&mesh, 0, 40).unwrap(), &mesh);
        let b = Line::new(Purpose::Guide, edge_path(&mesh, 3, 60).unwrap(), &mesh);
        // Draw a (one step), draw b (one step), then clear the seams (one step), the window putting its lines on first as it does.
        for (now, name) in [(vec![a.clone()], "Draw a seam line"), (vec![a.clone(), b.clone()], "Draw a guide line"), (vec![b.clone()], "Clear seam lines")] {
            let before = std::mem::replace(&mut mesh.lines, std::sync::Arc::new(now));
            h.push_lines(before, name);
        }
        assert_eq!(h.stats().undo, 3);
        fn press(h: &mut History, mesh: &mut SculptMesh, dirty: &mut Dirty, redo: bool) {
            h.request(redo);
            settle(h, mesh, dirty);
        }
        press(&mut h, &mut mesh, &mut dirty, false);
        assert_eq!(*mesh.lines, vec![a.clone(), b.clone()], "undo of the clear brings the seam back");
        press(&mut h, &mut mesh, &mut dirty, false);
        assert_eq!(*mesh.lines, vec![a.clone()], "undo of the guide takes it away");
        press(&mut h, &mut mesh, &mut dirty, false);
        assert!(mesh.lines.is_empty(), "undo of the first line leaves none");
        press(&mut h, &mut mesh, &mut dirty, true);
        press(&mut h, &mut mesh, &mut dirty, true);
        press(&mut h, &mut mesh, &mut dirty, true);
        assert_eq!(*mesh.lines, vec![b.clone()], "redo all the way gives the model as it was");
        // A stroke's own undo leaves the lines alone.
        let step = nudge(&mut mesh, &mut dirty, Tool::Draw, Vec3::Z, 0.3);
        h.push(step, &mesh);
        press(&mut h, &mut mesh, &mut dirty, false);
        assert_eq!(*mesh.lines, vec![b], "undoing a stroke keeps the lines");
    }

    #[test]
    fn rigging_is_a_step_undone_and_redone_by_swapping_the_skeleton_with_the_windows() {
        use crate::rig::Snap;
        let mut mesh = SculptMesh::icosphere(3, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let mut h = crate::testwait::history(64 << 20);
        let rigged = crate::skeleton::Skeleton::from_props(&crate::skeleton::Props { joints: vec![Default::default(); 3], ..Default::default() });
        // The window's rig after Rig it (three joints); the step holds what it was before (none).
        let mut window = Snap { skel: rigged, owner: Some(1), skin: None };
        h.push_rig(Snap { skel: Default::default(), owner: None, skin: None }, "Rig it");
        assert_eq!(h.stats().undo, 1);
        let mut swap = |h: &mut History, window: &mut Snap| {
            h.request(false);
            crate::testwait::until("the rig never swapped", || {
                let u = h.update(&mut mesh, &mut dirty);
                for e in std::mem::take(&mut dirty.rig) {
                    let other = e.0.lock().unwrap().take().unwrap();
                    let was = std::mem::replace(window, other);
                    *e.0.lock().unwrap() = Some(was);
                }
                dirty.finish(&mut mesh);
                dirty.begin(mesh.pos.len());
                h.idle() && !u.more
            });
        };
        swap(&mut h, &mut window);
        assert!(window.skel.is_empty() && window.owner.is_none(), "undo takes the rig away");
        h.request(true);
        crate::testwait::until("the redo never came", || {
            let u = h.update(&mut mesh, &mut dirty);
            for e in std::mem::take(&mut dirty.rig) {
                let other = e.0.lock().unwrap().take().unwrap();
                let was = std::mem::replace(&mut window, other);
                *e.0.lock().unwrap() = Some(was);
            }
            dirty.finish(&mut mesh);
            dirty.begin(mesh.pos.len());
            h.idle() && !u.more
        });
        assert_eq!(window.skel.joints.len(), 3, "redo puts it back");
    }

    /// `settle`, carrying the object's placement out of each update as the window does.
    fn settle_with(h: &mut History, mesh: &mut SculptMesh, dirty: &mut Dirty, object: &mut glam::Affine3A) {
        crate::testwait::until("the history never settled", || {
            let u = h.update(mesh, dirty);
            let bits = place_bits(*object);
            *object = place_from_bits(std::array::from_fn(|i| bits[i] ^ dirty.place[i]));
            dirty.finish(mesh);
            dirty.begin(mesh.pos.len());
            h.idle() && !u.more
        });
    }
}
