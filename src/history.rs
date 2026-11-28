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
//! The whole of it lives in a memory budget ([`Settings`]): when the steps together go over it the
//! oldest are let go, always keeping the newest to undo.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

use glam::Vec3;
use serde::{Deserialize, Serialize};

use crate::brush::{Dirty, Step};
use crate::hide::Change;
use crate::io::snapshot::PageCache;
use crate::mesh::SculptMesh;
use crate::multires::Multires;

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
    /// Triangles hidden or shown: the words that changed and their xor (`hide.rs`).
    pub hide: Change,
    /// Triangles put in a set (or out of one): the triangles that changed and the xor of their numbers (`faceset.rs`).
    pub sets: crate::faceset::Change,
    /// Triangle slots dynamic topology wrote, in order, and each one's corners old xor new (`topo.rs`).
    pub tris: Vec<u32>,
    pub tri: Vec<[u32; 3]>,
}

fn flip(a: f32, b: f32) -> f32 {
    f32::from_bits(a.to_bits() ^ b.to_bits())
}

impl Delta {
    /// The step a stroke or mask operation made (old values), against the mesh as it is now (new ones).
    pub fn from_step(step: Step, mesh: &SculptMesh) -> Delta {
        let Step { verts, mut pos, mut mask, sets_tris, sets_old, tris, mut tri } = step;
        for (v, p) in verts.iter().zip(&mut pos) {
            let now = mesh.pos[*v as usize];
            *p = Vec3::new(flip(p.x, now.x), flip(p.y, now.y), flip(p.z, now.z));
        }
        for (v, m) in verts.iter().zip(&mut mask) {
            *m = flip(*m, mesh.mask.get(*v as usize));
        }
        // The numbers a stroke painted over, against what the triangles hold now.
        let xor = sets_tris.iter().zip(&sets_old).map(|(&t, &old)| old ^ mesh.sets.id(t as usize)).collect();
        for (s, t) in tris.iter().zip(&mut tri) {
            let now = mesh.tris[*s as usize];
            *t = [t[0] ^ now[0], t[1] ^ now[1], t[2] ^ now[2]];
        }
        Delta { verts, pos, mask, hide: Change::default(), sets: crate::faceset::Change { tris: sets_tris, xor }, tris, tri }
    }

    /// Takes the mesh to the other side of the step. The changes join this frame's `dirty`.
    pub fn apply(&self, mesh: &mut SculptMesh, dirty: &mut Dirty) {
        for (v, d) in self.verts.iter().zip(&self.pos) {
            let p = &mut mesh.pos[*v as usize];
            *p = Vec3::new(flip(p.x, d.x), flip(p.y, d.y), flip(p.z, d.z));
            dirty.note(*v);
        }
        if !self.mask.is_empty() {
            mesh.mask.ensure(mesh.pos.len());
            for (v, d) in self.verts.iter().zip(&self.mask) {
                mesh.mask.set(*v as usize, flip(mesh.mask.get(*v as usize), *d));
                dirty.note_mask(*v);
            }
        }
        if !self.tris.is_empty() {
            mesh.flip_tris(&self.tris, &self.tri, dirty);
        }
        if !self.hide.is_empty() {
            mesh.apply_hidden(&self.hide);
            dirty.note_hide();
        }
        if !self.sets.is_empty() {
            for v in mesh.apply_face_sets(&self.sets) {
                dirty.note_set(v);
            }
        }
    }

    pub fn bytes(&self) -> usize {
        self.verts.len() * 4 + self.pos.len() * 12 + self.mask.len() * 4 + self.hide.bytes() + self.sets.bytes() + self.tris.len() * 16
    }
}

/// A stroke's step, packed. The vertices come back in ascending order, which applies the same.
pub struct PackedStep {
    n: usize,
    verts: Blob,
    pos: Option<Blob>,
    mask: Option<Blob>,
    /// The words of hidden triangles that changed (as gaps), and what they changed by.
    hide: Option<(Blob, Blob)>,
    /// The triangles whose face set changed (as gaps), and the xor of their numbers.
    sets: Option<(Blob, Blob)>,
    /// Triangle slots (as gaps) and their corners' xor, one plane a corner.
    tris: Option<(Blob, Blob)>,
}

impl PackedStep {
    pub fn pack(step: Delta) -> PackedStep {
        let n = step.verts.len();
        let Delta { mut verts, mut pos, mut mask, hide, sets, mut tris, mut tri } = step;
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
        }
        let mut prev = 0;
        let gaps: Vec<u32> = verts.iter().map(|&v| v - std::mem::replace(&mut prev, v)).collect();
        PackedStep {
            n,
            verts: Blob::pack(&gaps),
            pos: (!pos.is_empty()).then(|| Blob::pack(&vec3_words(&pos))),
            mask: (!mask.is_empty()).then(|| Blob::pack(&floats(&mask))),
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
        (verts.len() == self.n).then_some(Delta { verts, pos, mask, hide, sets, tris, tri })
    }

    pub fn bytes(&self) -> usize {
        self.verts.bytes() + self.pos.as_ref().map_or(0, Blob::bytes) + self.mask.as_ref().map_or(0, Blob::bytes) + self.hide.as_ref().map_or(0, |(a, b)| a.bytes() + b.bytes()) + self.sets.as_ref().map_or(0, |(a, b)| a.bytes() + b.bytes()) + self.tris.as_ref().map_or(0, |(a, b)| a.bytes() + b.bytes()) + 32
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
    /// The hidden triangles' bits, or empty when none are.
    pub hidden: Arc<Vec<u64>>,
    /// The face sets' numbers, a triangle each, or empty when nothing is in a set.
    pub sets: Arc<Vec<u16>>,
    /// The subdivision levels the mesh belongs to, shared (they're already compact, so they aren't packed).
    pub multi: Option<Arc<Multires>>,
}

impl MeshData {
    /// A copy of a mesh's data (the points and mask are copied; the triangles and levels are shared).
    pub fn of(mesh: &SculptMesh) -> MeshData {
        MeshData { pos: mesh.pos.clone(), tris: mesh.tris.clone(), mask: mesh.mask.values().to_vec(), hidden: mesh.hide.bits().clone(), sets: mesh.sets.ids().clone(), multi: mesh.multi.clone() }
    }

    /// The mesh itself, with its adjacency and bounds built (slow on a dense one: a worker's job).
    pub fn into_mesh(self) -> SculptMesh {
        let mut mesh = SculptMesh::from_shared(self.pos, self.tris);
        if !self.mask.is_empty() {
            mesh.mask.install(self.mask);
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
        mesh
    }

    fn raw_bytes(&self) -> usize {
        self.pos.len() * 12 + self.tris.len() * 12 + self.mask.len() * 4 + self.hidden.len() * 8 + self.sets.len() * 2 + self.multi.as_ref().map_or(0, |m| m.bytes())
    }
}

/// A mesh packed in chunks, so a chunk that's the same on both sides of a change is kept once.
pub struct PackedMesh {
    verts: usize,
    tris: usize,
    masked: bool,
    multi: Option<Arc<Multires>>,
    pos: Vec<Arc<Blob>>,
    tri: Vec<Arc<Blob>>,
    mask: Vec<Arc<Blob>>,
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
        let hide = data.hidden.chunks(CHUNK / 2).enumerate().map(|(i, c)| share(Blob::pack(&u64_words(c)), like.and_then(|l| l.hide.get(i)))).collect();
        let sets = data.sets.chunks(CHUNK).enumerate().map(|(i, c)| share(Blob::pack(&c.iter().map(|&x| x as u32).collect::<Vec<u32>>()), like.and_then(|l| l.sets.get(i)))).collect();
        PackedMesh { verts: data.pos.len(), tris: data.tris.len(), masked: !data.mask.is_empty(), multi: data.multi.clone(), pos, tri, mask, hide, sets }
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
        let mut hidden = Vec::new();
        for b in &self.hide {
            hidden.extend(words_u64(&b.unpack()?));
        }
        let mut sets: Vec<u16> = Vec::new();
        for b in &self.sets {
            sets.extend(b.unpack()?.into_iter().map(|x| x as u16));
        }
        (pos.len() == self.verts && tris.len() == self.tris && (mask.len() == self.verts || !self.masked)).then(|| MeshData { pos, tris: Arc::new(tris), mask, hidden: Arc::new(hidden), sets: Arc::new(sets), multi: self.multi.clone() })
    }

    fn chunks(&self) -> impl Iterator<Item = &Arc<Blob>> {
        self.pos.iter().chain(&self.tri).chain(&self.mask).chain(&self.hide).chain(&self.sets)
    }

    fn bytes(&self) -> usize {
        self.chunks().map(|b| b.bytes()).sum()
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
        self.before.bytes() + self.after.bytes() - shared + levels.iter().map(|p| p.1).sum::<usize>()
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
}

enum Done {
    Packed(u64, PackedStep),
    Unpacked(u64, Option<Delta>),
    Topo(u64, TopoStep),
    Built(u64, Option<Box<Built>>),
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

/// What the History says about itself, for the quiet line.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stats {
    pub used: usize,
    pub budget: usize,
    pub undo: usize,
    pub redo: usize,
    /// Steps let go for the budget since the last new mesh.
    pub dropped: usize,
}

pub struct History {
    undo: VecDeque<Entry>,
    redo: VecDeque<Entry>,
    /// Undo (false) and redo (true) asked for and not yet done.
    queue: VecDeque<bool>,
    flight: Option<Flight>,
    built: Option<Box<Built>>,
    budget: usize,
    dropped: usize,
    next: u64,
    /// Jobs the worker hasn't answered yet.
    jobs: usize,
    to_worker: Sender<Job>,
    from_worker: Receiver<Done>,
}

/// Requests beyond this are ignored; a held key can't build a pile the size of the history.
const QUEUE_MAX: usize = 64;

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
            flight: None,
            built: None,
            budget,
            dropped: 0,
            next: 1,
            jobs: 0,
            to_worker,
            from_worker,
        }
    }

    pub fn set_budget(&mut self, bytes: usize) {
        self.budget = bytes;
        self.enforce();
    }

    pub fn stats(&self) -> Stats {
        Stats { used: self.used(), budget: self.budget, undo: self.undo.len(), redo: self.redo.len(), dropped: self.dropped }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// A topology step is being built: leave the model alone until it lands.
    pub fn busy(&self) -> bool {
        self.flight.is_some()
    }

    /// Nothing is with the worker and nothing is waiting (the tests wait on it).
    #[allow(dead_code)]
    pub fn idle(&self) -> bool {
        self.jobs == 0 && self.flight.is_none() && self.queue.is_empty()
    }

    /// Forgets everything (a new or opened model).
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.queue.clear();
        self.flight = None;
        self.built = None;
        self.dropped = 0;
    }

    fn used(&self) -> usize {
        self.undo.iter().chain(&self.redo).map(|e| e.bytes).sum::<usize>() + self.flight.as_ref().map_or(0, |f| f.entry.bytes)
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
        self.undo.push_back(Entry { id, body: Body::Hot(step), bytes });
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
        self.undo.push_back(Entry { id, body: Body::Hot(step), bytes });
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
        self.undo.push_back(Entry { id, body: Body::Hot(step), bytes });
        self.tidy();
        self.enforce();
    }

    /// A change of topology, `before` and `after` whole. They are packed on the worker, so the call
    /// costs the window nothing, and it can't be undone until that's done (a fraction of a second).
    pub fn push_topology(&mut self, before: MeshData, after: MeshData) {
        self.new_work();
        let bytes = before.raw_bytes() + after.raw_bytes();
        let id = self.id();
        self.undo.push_back(Entry { id, body: Body::Working, bytes });
        self.send(Job::PackTopo(id, before, after));
        self.tidy();
        self.enforce();
    }

    fn new_work(&mut self) {
        self.queue.clear();
        self.redo.clear();
    }

    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// Asks for an undo, or a redo. It happens in the next [`History::update`], one a frame.
    pub fn request(&mut self, redo: bool) {
        if self.queue.len() < QUEUE_MAX {
            self.queue.push_back(redo);
        }
    }

    /// Once a frame, before the view is drawn: collects what the worker finished and does the
    /// oldest request that can be done now.
    pub fn update(&mut self, mesh: &mut SculptMesh, dirty: &mut Dirty) -> Update {
        self.collect();
        let mut out = Update { rebuilt: self.built.take(), ..Update::default() };
        if self.flight.is_none()
            && let Some(&redo) = self.queue.front()
        {
            let stack = if redo { &mut self.redo } else { &mut self.undo };
            match stack.back().map(|e| &e.body) {
                None => {
                    self.queue.pop_front();
                }
                Some(Body::Hot(_)) => {
                    let e = stack.pop_back().unwrap();
                    if let Body::Hot(step) = &e.body {
                        step.apply(mesh, dirty);
                    }
                    (if redo { &mut self.undo } else { &mut self.redo }).push_back(e);
                    self.queue.pop_front();
                    out.moved = true;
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
            self.tidy();
            self.enforce();
        }
        out.more = !self.queue.is_empty() && self.flight.is_none() && self.queue_ready();
        out
    }

    /// Whether the next request has something ready to swap.
    fn queue_ready(&self) -> bool {
        let stack = if *self.queue.front().unwrap_or(&false) { &self.redo } else { &self.undo };
        stack.back().is_none_or(|e| matches!(e.body, Body::Hot(_) | Body::Topo(_)))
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
                Done::Built(id, built) => {
                    if self.flight.as_ref().is_some_and(|f| f.entry.id == id) {
                        let Flight { entry, redo } = self.flight.take().unwrap();
                        match built {
                            Some(b) => {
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

    /// Keeps the one rule: the step on top of each stack is floats, every other is packed.
    fn tidy(&mut self) {
        let mut jobs = Vec::new();
        for stack in [&mut self.undo, &mut self.redo] {
            let n = stack.len();
            for (i, e) in stack.iter_mut().enumerate() {
                let top = i + 1 == n;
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
        History::new(budget, || {})
    }

    /// Updates until the worker has nothing left and every request is done.
    fn settle(h: &mut History, mesh: &mut SculptMesh, dirty: &mut Dirty) -> Vec<Update> {
        let end = Instant::now() + Duration::from_secs(30);
        let mut seen = Vec::new();
        loop {
            let u = h.update(mesh, dirty);
            dirty.finish(mesh);
            dirty.begin(mesh.pos.len());
            let done = h.idle() && !u.more;
            seen.push(u);
            if done {
                return seen;
            }
            assert!(Instant::now() < end, "the history never settled");
            std::thread::sleep(Duration::from_millis(1));
        }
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
        Step { sets_tris: s.before.sets_tris, sets_old: s.before.sets_old, ..Step::default() }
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
        h.push_topology(MeshData::of(&mesh), MeshData { pos: data_b.pos.clone(), tris: data_b.tris.clone(), mask: data_b.mask.clone(), hidden: Default::default(), sets: Default::default(), multi: None });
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
    fn undoing_a_level_step_brings_back_the_levels_with_the_mesh() {
        use crate::multires::{Source, lower, subdivide};
        fn src(m: &SculptMesh) -> Source<'_> {
            Source { pos: &m.pos, tris: &m.tris, adj: &m.adj, mask: m.mask.values(), hidden: m.hide.bits(), sets: m.sets.ids(), multi: m.multi.as_ref() }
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
            Source { pos: &m.pos, tris: &m.tris, adj: &m.adj, mask: m.mask.values(), hidden: m.hide.bits(), sets: m.sets.ids(), multi: m.multi.as_ref() }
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
        let after = MeshData { pos: mid.pos.clone(), tris: mid.tris.clone(), mask: Vec::new(), hidden: mid.hide.bits().clone(), sets: Default::default(), multi: cut };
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
        while !h.busy() {
            h.update(&mut mesh, &mut dirty);
            std::thread::sleep(Duration::from_millis(1));
        }
        h.clear();
        assert!(!h.busy() && !h.can_undo());
        std::thread::sleep(Duration::from_millis(300));
        let u = h.update(&mut mesh, &mut dirty);
        assert!(u.rebuilt.is_none() && !u.moved);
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
}

