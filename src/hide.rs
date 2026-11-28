//! Hidden clay: a bit a triangle, and a bit a point derived from those.
//!
//! Hiding takes triangles out of the view, out of picking and out of the brushes' reach, without
//! touching the mesh itself, so showing them again puts back exactly what was there. A point is
//! hidden when every triangle round it is, so a point on the rim of a hidden patch still belongs
//! to the clay you can see and still moves with it.
//!
//! The bits live in an `Arc`, replaced whole by each operation, so a save, an undo step and the
//! levels hold them without copying. Nothing is allocated until something is hidden, and every
//! check starts with one comparison against an empty list, so a model that's never been hidden
//! pays nothing.
//!
//! The operations (`Job`) work a chunk of the model at a time on their own copy of the bits, as
//! the mask's do (`maskops.rs`), and the finished bits go in at once; the difference from the
//! old bits is what undo keeps, a list of the 64-triangle words that changed and what they
//! changed by.

use std::sync::Arc;
use std::time::{Duration, Instant};

use rayon::prelude::*;

use crate::maskops::{Shape, Sight};
use crate::mesh::{Adjacency, SculptMesh};
use crate::seen::Seen;

/// How many 64-bit words one unit of a job takes: 64 thousand triangles.
const CHUNK: usize = 1024;

/// How many words hold `n` triangles (or points).
pub fn words_for(n: usize) -> usize {
    n.div_ceil(64)
}

/// What a change to the hidden triangles was, for undo: the words that differ, and their xor.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Change {
    pub words: Vec<u32>,
    pub xor: Vec<u64>,
}

impl Change {
    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    pub fn bytes(&self) -> usize {
        self.words.len() * 12
    }

    /// The change that turns `old` into `new` (either may be empty for none hidden), over `n` triangles.
    pub fn between(old: &[u64], new: &[u64], n: usize) -> Change {
        let (mut words, mut xor) = (Vec::new(), Vec::new());
        for w in 0..words_for(n) {
            let d = old.get(w).copied().unwrap_or(0) ^ new.get(w).copied().unwrap_or(0);
            if d != 0 {
                words.push(w as u32);
                xor.push(d);
            }
        }
        Change { words, xor }
    }
}

#[derive(Default, Clone)]
pub struct Hidden {
    /// A bit a triangle, set when hidden; empty when nothing is.
    tris: Arc<Vec<u64>>,
    /// A bit a point, set when every triangle round it is hidden; empty when nothing is.
    verts: Arc<Vec<u64>>,
    hidden: usize,
}

impl Hidden {
    /// Whether anything is hidden.
    #[inline]
    pub fn any(&self) -> bool {
        self.hidden > 0
    }

    /// How many triangles are hidden.
    pub fn count(&self) -> usize {
        self.hidden
    }

    #[inline]
    pub fn tri(&self, t: usize) -> bool {
        self.tris.get(t >> 6).is_some_and(|w| w >> (t & 63) & 1 == 1)
    }

    #[inline]
    pub fn vert(&self, v: usize) -> bool {
        self.verts.get(v >> 6).is_some_and(|w| w >> (v & 63) & 1 == 1)
    }

    /// The triangles' bits, shared (empty when nothing is hidden).
    pub fn bits(&self) -> &Arc<Vec<u64>> {
        &self.tris
    }

    /// How many of `n` triangles are left to draw.
    pub fn visible(&self, n: usize) -> usize {
        n - self.hidden.min(n)
    }

    /// Makes room for `n` triangles (the mesh grew by empty slots, which are shown), so the bits stay as long as the triangles.
    pub fn grow(&mut self, n: usize) {
        if self.hidden > 0 && self.tris.len() < words_for(n) {
            Arc::make_mut(&mut self.tris).resize(words_for(n), 0);
        }
    }

    /// Shows slot `t`, for a triangle dynamic topology is about to put in a slot that was empty (a hide that covered the whole model, or
    /// an invert, hid the empty ones with the rest). The points' bits don't change: an empty slot is round none of them.
    pub fn show_slot(&mut self, t: usize) {
        if self.tri(t) {
            Arc::make_mut(&mut self.tris)[t >> 6] &= !(1u64 << (t & 63));
            self.hidden -= 1;
        }
    }

    /// Takes new bits for the triangles (all of them, or none for nothing hidden) and works out the points'.
    /// Bits that don't fit `tris` are dropped, so a file that disagrees with its mesh can't hide the wrong clay.
    pub fn install(&mut self, bits: Vec<u64>, tris: &[[u32; 3]], adj: &Adjacency, n_verts: usize) {
        let mut bits = bits;
        if bits.len() != words_for(tris.len()) {
            bits = Vec::new();
        }
        trim(&mut bits, tris.len());
        self.hidden = bits.par_iter().map(|w| w.count_ones() as usize).sum();
        if self.hidden == 0 {
            self.tris = Arc::default();
            self.verts = Arc::default();
            return;
        }
        let bits = Arc::new(bits);
        let verts: Vec<u64> = (0..words_for(n_verts))
            .into_par_iter()
            .map(|w| {
                let mut word = 0u64;
                for b in 0..64 {
                    let v = w * 64 + b;
                    if v >= n_verts {
                        break;
                    }
                    let round = adj.tris_of(v as u32);
                    if !round.is_empty() && round.iter().all(|&t| bits[t as usize >> 6] >> (t & 63) & 1 == 1) {
                        word |= 1 << b;
                    }
                }
                word
            })
            .collect();
        self.tris = bits;
        self.verts = Arc::new(verts);
    }

    /// Takes the change that undo kept (or its other side: it's an xor, so it goes both ways).
    pub fn apply(&mut self, change: &Change, tris: &[[u32; 3]], adj: &Adjacency, n_verts: usize) {
        let mut bits = if self.tris.is_empty() { vec![0u64; words_for(tris.len())] } else { (*self.tris).clone() };
        for (&w, &x) in change.words.iter().zip(&change.xor) {
            if let Some(b) = bits.get_mut(w as usize) {
                *b ^= x;
            }
        }
        self.install(bits, tris, adj, n_verts);
    }
}

/// Clears the bits past the last triangle, so counting and inverting stay honest.
fn trim(bits: &mut [u64], n: usize) {
    if n % 64 != 0
        && let Some(last) = bits.last_mut()
    {
        *last &= (1u64 << (n % 64)) - 1;
    }
}

impl SculptMesh {
    /// What a brush may move of point `v`: nothing when it is hidden, else what the mask leaves.
    #[inline]
    pub fn free(&self, v: usize) -> f32 {
        if self.hide.vert(v) { 0.0 } else { self.mask.free(v) }
    }

    /// Takes new hidden bits (empty for none), and says what changed.
    pub fn set_hidden(&mut self, bits: Vec<u64>) -> Change {
        let change = Change::between(self.hide.bits(), &bits, self.tris.len());
        if !change.is_empty() {
            self.hide.install(bits, &self.tris, &self.adj, self.pos.len());
        }
        change
    }

    /// Takes a change from the history (undo or redo).
    pub fn apply_hidden(&mut self, change: &Change) {
        self.hide.apply(change, &self.tris, &self.adj, self.pos.len());
    }
}

// ---------------------------------------------------------------------------------------------
// Across levels

/// The hidden bits of a remeshed model's triangles: each is hidden when most of its corners came from hidden triangles (the old
/// triangle each new point sits nearest), so what was hidden stays hidden and the rest stays shown (`faceset::carry_remesh` does the same for sets).
/// Empty when nothing ends up hidden.
pub fn carry_remesh(bits: &[u64], new_tris: &[[u32; 3]], source: &[crate::remesh::Carry]) -> Vec<u64> {
    if bits.is_empty() {
        return Vec::new();
    }
    let was = |v: u32| {
        let t = source[v as usize].tri as usize;
        bits.get(t >> 6).is_some_and(|x| x >> (t & 63) & 1 == 1) as u8
    };
    let out: Vec<u64> = (0..words_for(new_tris.len()))
        .into_par_iter()
        .map(|w| {
            let mut o = 0u64;
            for (b, t) in new_tris[w * 64..((w + 1) * 64).min(new_tris.len())].iter().enumerate() {
                if t.iter().map(|&v| was(v)).sum::<u8>() >= 2 {
                    o |= 1 << b;
                }
            }
            o
        })
        .collect();
    if out.par_iter().all(|&w| w == 0) { Vec::new() } else { out }
}

/// The bits in another triangle order: triangle `i` of the result takes the bit of triangle `from[i]` (`from` is a permutation).
pub fn gather_bits(bits: &[u64], from: &[u32]) -> Vec<u64> {
    if bits.is_empty() {
        return Vec::new();
    }
    let at = |t: u32| bits.get((t >> 6) as usize).is_some_and(|x| x >> (t & 63) & 1 == 1);
    (0..words_for(from.len())).into_par_iter().map(|w| (0..64).filter(|b| from.get(w * 64 + b).is_some_and(|&t| at(t))).fold(0u64, |o, b| o | 1 << b)).collect()
}

/// The other way: the bit of triangle `i` goes to triangle `to[i]` (`to` is a permutation, the one `gather_bits` took as `from`'s inverse).
pub fn scatter_bits(bits: &[u64], to: &[u32]) -> Vec<u64> {
    if bits.is_empty() {
        return Vec::new();
    }
    let mut out = vec![0u64; words_for(to.len())];
    for (w, &x) in bits.iter().enumerate() {
        let mut x = x;
        while x != 0 {
            let i = w * 64 + x.trailing_zeros() as usize;
            x &= x - 1;
            if let Some(&t) = to.get(i) {
                out[(t >> 6) as usize] |= 1 << (t & 63);
            }
        }
    }
    out
}

/// The next level's bits: each triangle of a level splits in four, numbered `4t` to `4t + 3`.
pub fn expand(bits: &[u64]) -> Vec<u64> {
    bits.par_iter()
        .flat_map_iter(|&w| {
            (0..4).map(move |k| {
                let mut out = 0u64;
                for i in 0..16 {
                    if w >> (k * 16 + i) & 1 == 1 {
                        out |= 0xF << (i * 4);
                    }
                }
                out
            })
        })
        .collect()
}

/// The level below's bits: a triangle is hidden when all four of its children are.
pub fn contract(bits: &[u64], parents: usize) -> Vec<u64> {
    let mut out = vec![0u64; words_for(parents)];
    out.par_iter_mut().enumerate().for_each(|(w, o)| {
        for b in 0..64 {
            let t = w * 64 + b;
            if t >= parents {
                break;
            }
            let at = t * 4;
            if (0..4).all(|k| bits.get((at + k) >> 6).is_some_and(|x| x >> ((at + k) & 63) & 1 == 1)) {
                *o |= 1 << b;
            }
        }
    });
    out
}

/// What a finer level's bits have that the coarser ones, split again, don't (and the other way): kept when
/// stepping down so stepping up puts back exactly what was hidden, and a change made below comes along.
pub fn detail_between(fine: &[u64], coarse: &[u64], fine_tris: usize) -> Option<Vec<u64>> {
    let up = if coarse.is_empty() { Vec::new() } else { expand(coarse) };
    let d: Vec<u64> = (0..words_for(fine_tris)).map(|w| fine.get(w).copied().unwrap_or(0) ^ up.get(w).copied().unwrap_or(0)).collect();
    d.iter().any(|&w| w != 0).then_some(d)
}

/// The bits of the level above `coarse` (from the level below `parents` triangles), with the kept detail put on.
pub fn raise_bits(coarse: &[u64], detail: Option<&[u64]>, fine_tris: usize) -> Vec<u64> {
    let mut up = if coarse.is_empty() { vec![0u64; words_for(fine_tris)] } else { expand(coarse) };
    up.resize(words_for(fine_tris), 0);
    if let Some(d) = detail {
        for (u, d) in up.iter_mut().zip(d) {
            *u ^= d;
        }
    }
    trim(&mut up, fine_tris);
    if up.iter().all(|&w| w == 0) { Vec::new() } else { up }
}

// ---------------------------------------------------------------------------------------------
// Operations

#[derive(Clone, Debug)]
pub enum Op {
    /// Hides what the outline covers of the visible surface.
    Cover { shape: Shape, sight: Sight },
    /// Hides the triangles that are mostly masked.
    Masked,
    /// Hides the triangles that are mostly free.
    Unmasked,
    /// Swaps what's hidden and what's shown.
    Invert,
    /// Shows the triangles that touch the shown part, this many times over.
    Grow { rings: u32 },
    /// Hides the shown triangles that touch a hidden one, this many times over.
    Shrink { rings: u32 },
}

impl Op {
    pub fn name(&self) -> &'static str {
        match self {
            Op::Cover { shape: Shape::Box(..), .. } => "Hide box",
            Op::Cover { .. } => "Hide lasso",
            Op::Masked => "Hide masked",
            Op::Unmasked => "Hide unmasked",
            Op::Invert => "Invert hidden",
            Op::Grow { .. } => "Grow shown",
            Op::Shrink { .. } => "Shrink shown",
        }
    }
}

/// An operation under way: its own bits, built a chunk at a time.
pub struct Job {
    op: Op,
    /// The bits as the job is making them (a full list, even when nothing was hidden).
    work: Vec<u64>,
    /// Grow and shrink: the bits being built by this ring, and the points that touch what the ring spreads from.
    next: Vec<u64>,
    touch: Vec<u64>,
    n_tris: usize,
    n_verts: usize,
    /// Where the job is: the ring, the pass of it (points, then triangles) and the chunk.
    ring: u32,
    pass: u8,
    chunk: usize,
    done: bool,
    /// Units done, and in all.
    units: u32,
    total: u32,
}

impl Job {
    pub fn start(op: Op, mesh: &SculptMesh) -> Job {
        let (n_tris, n_verts) = (mesh.tris.len(), mesh.pos.len());
        let mut work: Vec<u64> = mesh.hide.bits().to_vec();
        work.resize(words_for(n_tris), 0);
        let (tri_chunks, vert_chunks) = (words_for(n_tris).div_ceil(CHUNK).max(1), words_for(n_verts).div_ceil(CHUNK).max(1));
        let total = match &op {
            Op::Cover { .. } => 1,
            Op::Masked | Op::Unmasked | Op::Invert => tri_chunks,
            Op::Grow { rings } | Op::Shrink { rings } => *rings as usize * (tri_chunks + vert_chunks),
        };
        let (next, touch) = match &op {
            Op::Grow { .. } | Op::Shrink { .. } => (vec![0u64; work.len()], vec![0u64; words_for(n_verts)]),
            _ => (Vec::new(), Vec::new()),
        };
        Job { op, work, next, touch, n_tris, n_verts, ring: 0, pass: 0, chunk: 0, done: false, units: 0, total: total.max(1) as u32 }
    }

    pub fn op(&self) -> &Op {
        &self.op
    }

    pub fn progress(&self) -> f32 {
        if self.done { 1.0 } else { self.units as f32 / self.total as f32 }
    }

    /// Works until done or `budget` is spent; true when finished.
    pub fn step(&mut self, mesh: &SculptMesh, budget: Duration) -> bool {
        let started = Instant::now();
        while !self.done {
            self.unit(mesh);
            self.units += 1;
            if started.elapsed() >= budget {
                break;
            }
        }
        self.done
    }

    /// The finished bits, empty when nothing is hidden.
    pub fn finish(self) -> Vec<u64> {
        if self.work.iter().all(|&w| w == 0) { Vec::new() } else { self.work }
    }

    fn unit(&mut self, mesh: &SculptMesh) {
        let tri_words = self.work.len();
        let range = |chunk: usize, len: usize| (chunk * CHUNK).min(len)..((chunk + 1) * CHUNK).min(len);
        match self.op.clone() {
            Op::Cover { shape, sight } => {
                self.cover(mesh, &shape, &sight);
                self.done = true;
            }
            Op::Invert => {
                let r = range(self.chunk, tri_words);
                self.work[r].par_iter_mut().for_each(|w| *w = !*w);
                self.chunk += 1;
                if self.chunk * CHUNK >= tri_words {
                    trim(&mut self.work, self.n_tris);
                    self.done = true;
                }
            }
            Op::Masked | Op::Unmasked => {
                let hide_masked = matches!(self.op, Op::Masked);
                let r = range(self.chunk, tri_words);
                let start = r.start;
                let n = self.n_tris;
                self.work[r].par_iter_mut().enumerate().for_each(|(i, w)| {
                    let first = (start + i) * 64;
                    for b in 0..64 {
                        let t = first + b;
                        if t >= n {
                            break;
                        }
                        let [x, y, z] = mesh.tris[t];
                        let masked = (mesh.mask.get(x as usize) + mesh.mask.get(y as usize) + mesh.mask.get(z as usize)) / 3.0 >= 0.5;
                        if masked == hide_masked {
                            *w |= 1 << b;
                        }
                    }
                });
                self.chunk += 1;
                if self.chunk * CHUNK >= tri_words {
                    self.done = true;
                }
            }
            Op::Grow { rings } | Op::Shrink { rings } => {
                let grow = matches!(self.op, Op::Grow { .. });
                if self.pass == 0 {
                    // Which points touch a triangle of the kind the ring spreads from (shown, to grow; hidden, to shrink).
                    let r = range(self.chunk, self.touch.len());
                    let start = r.start;
                    let work = &self.work;
                    let nv = self.n_verts;
                    self.touch[r].par_iter_mut().enumerate().for_each(|(i, w)| {
                        let first = (start + i) * 64;
                        let mut out = 0u64;
                        for b in 0..64 {
                            let v = first + b;
                            if v >= nv {
                                break;
                            }
                            let hit = mesh.adj.tris_of(v as u32).iter().any(|&t| (work[t as usize >> 6] >> (t & 63) & 1 == 1) != grow);
                            if hit {
                                out |= 1 << b;
                            }
                        }
                        *w = out;
                    });
                    self.chunk += 1;
                    if self.chunk * CHUNK >= self.touch.len() {
                        self.pass = 1;
                        self.chunk = 0;
                    }
                } else {
                    let r = range(self.chunk, tri_words);
                    let start = r.start;
                    let (work, touch, n) = (&self.work, &self.touch, self.n_tris);
                    self.next[r].par_iter_mut().enumerate().for_each(|(i, w)| {
                        let first = (start + i) * 64;
                        let mut out = work[start + i];
                        for b in 0..64 {
                            let t = first + b;
                            if t >= n {
                                break;
                            }
                            let near = mesh.tris[t].iter().any(|&v| touch[v as usize >> 6] >> (v & 63) & 1 == 1);
                            if near {
                                // Grow shows what touches the shown part; shrink hides what touches the hidden.
                                if grow { out &= !(1 << b) } else { out |= 1 << b }
                            }
                        }
                        *w = out;
                    });
                    self.chunk += 1;
                    if self.chunk * CHUNK >= tri_words {
                        std::mem::swap(&mut self.work, &mut self.next);
                        self.pass = 0;
                        self.chunk = 0;
                        self.ring += 1;
                        if self.ring >= rings {
                            self.done = true;
                        }
                    }
                }
            }
        }
    }

    /// Hides each shown triangle whose middle is inside the outline and can be seen from the camera.
    fn cover(&mut self, mesh: &SculptMesh, shape: &Shape, sight: &Sight) {
        let Some(seen) = Seen::build(mesh, shape, sight) else { return };
        let n = self.n_tris;
        self.work.par_iter_mut().enumerate().for_each(|(i, w)| {
            for b in 0..64 {
                let t = i * 64 + b;
                if t >= n {
                    break;
                }
                if *w >> b & 1 == 1 {
                    continue;
                }
                let [x, y, z] = mesh.tris[t].map(|v| mesh.pos[v as usize]);
                let c = (x + y + z) / 3.0;
                let normal = (y - x).cross(z - x).normalize_or_zero();
                if seen.sees(shape, c, normal) {
                    *w |= 1 << b;
                }
            }
        });
    }
}

/// `BARRO_BENCH_HIDE=1`: the bench hides the triangles on the +X half of the model before its strokes, so the card's
/// draw time can be set beside the same run with nothing hidden.
pub fn hide_half_for_bench(mesh: &mut SculptMesh) {
    if !std::env::var("BARRO_BENCH_HIDE").is_ok_and(|v| !v.is_empty() && v != "0") {
        return;
    }
    let n = mesh.tris.len();
    let mut bits = vec![0u64; words_for(n)];
    bits.par_iter_mut().enumerate().for_each(|(w, out)| {
        for b in 0..64 {
            let t = w * 64 + b;
            if t < n && mesh.tris[t].iter().map(|&v| mesh.pos[v as usize].x).sum::<f32>() > 0.0 {
                *out |= 1 << b;
            }
        }
    });
    mesh.set_hidden(bits);
}

/// The share of the triangles that are hidden, 0 to 1.
pub fn share(mesh: &SculptMesh) -> f32 {
    mesh.hide.count() as f32 / mesh.tris.len().max(1) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn centre(mesh: &SculptMesh, t: usize) -> Vec3 {
        let [x, y, z] = mesh.tris[t].map(|v| mesh.pos[v as usize]);
        (x + y + z) / 3.0
    }
    use crate::maskops::Eye;
    use glam::{Mat4, Vec2, Vec3};

    #[test]
    fn a_remesh_keeps_the_cap_hidden_and_the_rest_shown() {
        use std::sync::atomic::AtomicBool;
        let mut m = SculptMesh::icosphere(5, 1.0);
        let cap: Vec<u16> = (0..m.tris.len()).map(|t| u16::from(centre(&m, t).z > 0.6)).collect();
        m.set_hidden(crate::faceset::hide_bits(&cap, m.tris.len(), &[], 1, false));
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        let out = crate::remesh::remesh(&m.pos, &m.tris, &m.adj, 0.06, &crate::remesh::Ctl { say: &say, cancel: &cancel }).unwrap();
        let bits = carry_remesh(m.hide.bits(), &out.tris, &out.source);
        assert_eq!(bits.len(), words_for(out.tris.len()));
        let (mut hidden, mut wrong) = (0, 0);
        for t in 0..out.tris.len() {
            let [x, y, z] = out.tris[t].map(|v| out.pos[v as usize]);
            let z = ((x + y + z) / 3.0).z;
            let is = bits[t >> 6] >> (t & 63) & 1 == 1;
            if z > 0.75 {
                hidden += 1;
                wrong += usize::from(!is);
            } else if z < 0.45 {
                wrong += usize::from(is);
            }
        }
        assert!(hidden > 20 && wrong * 20 < hidden, "{wrong} of {hidden}");
        assert!(carry_remesh(&[], &out.tris, &out.source).is_empty());
        // The reordering helpers the levels use round-trip, and a model with nothing hidden has nothing to move.
        let n = 200usize;
        let from: Vec<u32> = (0..n as u32).map(|i| (i * 37 + 11) % n as u32).collect();
        let bits: Vec<u64> = vec![0x9E37_79B9_7F4A_7C15, 0x1234_5678_9ABC_DEF0, 0xF0F0_F0F0_F0F0_F0F0, 0xFF];
        let mut clean = bits.clone();
        clean[3] &= (1 << (n - 192)) - 1;
        let there = gather_bits(&clean, &from);
        assert_eq!(scatter_bits(&there, &from), clean);
        assert!(gather_bits(&[], &from).is_empty() && scatter_bits(&[], &from).is_empty());
    }

    fn run(op: Op, mesh: &mut SculptMesh) -> Change {
        let mut job = Job::start(op, mesh);
        while !job.step(mesh, Duration::from_millis(5)) {}
        mesh.set_hidden(job.finish())
    }

    fn cap_masked(m: &mut SculptMesh, height: f32) {
        m.mask.ensure(m.pos.len());
        for v in 0..m.pos.len() {
            if m.pos[v].z > height {
                m.mask.set(v, 1.0);
            }
        }
    }

    fn front_sight(size: f32) -> Sight {
        let view = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO, Vec3::Y);
        let proj = Mat4::perspective_rh(35f32.to_radians(), 1.0, 0.1, 50.0);
        Sight { view, view_proj: proj * view, eye: Eye::Point(Vec3::new(0.0, 0.0, 4.0)), origin: Vec2::ZERO, size: Vec2::splat(size), world_per_point: 4.0 * (17.5f32.to_radians()).tan() * 2.0 / size }
    }

    #[test]
    fn nothing_hidden_costs_one_comparison_and_reads_free() {
        let m = SculptMesh::icosphere(2, 1.0);
        assert!(!m.hide.any());
        assert!(!m.hide.tri(5) && !m.hide.vert(5));
        assert_eq!(m.free(5), 1.0);
        assert_eq!(m.hide.visible(m.tris.len()), m.tris.len());
    }

    #[test]
    fn hide_masked_hides_the_masked_cap_and_a_point_is_hidden_only_when_all_its_triangles_are() {
        let mut m = SculptMesh::icosphere(4, 1.0);
        cap_masked(&mut m, 0.5);
        let change = run(Op::Masked, &mut m);
        assert!(!change.is_empty() && m.hide.any());
        let n = m.hide.count();
        assert!(n > 20 && n < m.tris.len() / 2, "{n}");
        for t in 0..m.tris.len() {
            let c = m.tris[t].iter().map(|&v| m.pos[v as usize].z).sum::<f32>() / 3.0;
            if m.hide.tri(t) {
                assert!(c > 0.4, "a hidden triangle at z {c}");
            }
        }
        for v in 0..m.pos.len() {
            let all = m.tris_of(v as u32).iter().all(|&t| m.hide.tri(t as usize));
            assert_eq!(m.hide.vert(v), all);
            assert_eq!(m.free(v) == 0.0, all || m.mask.get(v) >= 1.0);
        }
    }

    #[test]
    fn hide_unmasked_is_the_other_half_and_invert_swaps_them() {
        let mut m = SculptMesh::icosphere(4, 1.0);
        cap_masked(&mut m, 0.3);
        run(Op::Masked, &mut m);
        let masked_hidden = (*m.hide.bits()).clone();
        run(Op::Invert, &mut m);
        let swapped = (*m.hide.bits()).clone();
        assert_eq!(m.hide.count() + masked_hidden.iter().map(|w| w.count_ones() as usize).sum::<usize>(), m.tris.len());
        // Hiding the unmasked from scratch gives the same.
        let mut other = SculptMesh::icosphere(4, 1.0);
        cap_masked(&mut other, 0.3);
        run(Op::Unmasked, &mut other);
        assert_eq!(*other.hide.bits(), swapped);
        // Twice is nothing, and nothing hidden is the empty list.
        run(Op::Invert, &mut m);
        assert_eq!(*m.hide.bits(), masked_hidden);
        let back = m.set_hidden(Vec::new());
        assert!(!back.is_empty() && !m.hide.any());
        assert!(m.hide.bits().is_empty());
    }

    #[test]
    fn a_change_is_its_own_undo_and_redo() {
        let mut m = SculptMesh::icosphere(4, 1.0);
        cap_masked(&mut m, 0.5);
        let change = run(Op::Masked, &mut m);
        let after = (*m.hide.bits()).clone();
        m.apply_hidden(&change);
        assert!(!m.hide.any() && m.hide.bits().is_empty());
        assert!((0..m.pos.len()).all(|v| !m.hide.vert(v)));
        m.apply_hidden(&change);
        assert_eq!(*m.hide.bits(), after);
        assert_eq!(m.hide.count(), after.iter().map(|w| w.count_ones() as usize).sum::<usize>());
    }

    #[test]
    fn grow_and_shrink_move_the_edge_by_rings_and_never_past_nothing() {
        let mut m = SculptMesh::icosphere(5, 1.0);
        cap_masked(&mut m, 0.7);
        run(Op::Masked, &mut m);
        let start = m.hide.count();
        // Growing what is shown shrinks the hidden cap; shrinking what is shown widens it.
        run(Op::Grow { rings: 1 }, &mut m);
        let one = m.hide.count();
        run(Op::Grow { rings: 2 }, &mut m);
        let three = m.hide.count();
        assert!(three < one && one < start, "{start} {one} {three}");
        run(Op::Shrink { rings: 3 }, &mut m);
        assert!(m.hide.count() > three);
        // Nothing hidden: grow and shrink change nothing.
        let mut plain = SculptMesh::icosphere(3, 1.0);
        assert!(run(Op::Grow { rings: 3 }, &mut plain).is_empty());
        assert!(run(Op::Shrink { rings: 3 }, &mut plain).is_empty());
        // Everything hidden: nothing to grow from.
        run(Op::Invert, &mut plain);
        assert_eq!(plain.hide.count(), plain.tris.len());
        assert!(run(Op::Grow { rings: 2 }, &mut plain).is_empty());
    }

    #[test]
    fn the_last_word_carries_no_stray_bits() {
        let mut m = SculptMesh::icosphere(1, 1.0);
        assert_ne!(m.tris.len() % 64, 0);
        run(Op::Invert, &mut m);
        assert_eq!(m.hide.count(), m.tris.len());
        assert_eq!(m.hide.visible(m.tris.len()), 0);
    }

    #[test]
    fn a_box_hides_the_visible_front_and_a_second_look_through_the_hole_finds_the_inside() {
        let mut m = SculptMesh::icosphere(5, 1.0);
        let sight = front_sight(1000.0);
        let shape = Shape::Box(Vec2::new(350.0, 350.0), Vec2::new(650.0, 650.0));
        run(Op::Cover { shape: shape.clone(), sight }, &mut m);
        let first = m.hide.count();
        assert!(first > 30, "{first}");
        for t in 0..m.tris.len() {
            if m.hide.tri(t) {
                let c = centre(&m, t);
                assert!(c.z > 0.0, "hid something on the far side");
                let (s, _) = sight.project(c).unwrap();
                assert!(shape.contains(s));
            }
        }
        // The same box again finds the back wall now that the front is out of the way.
        run(Op::Cover { shape, sight }, &mut m);
        assert!(m.hide.count() > first);
        assert!((0..m.tris.len()).any(|t| m.hide.tri(t) && centre(&m, t).z < -0.5));
    }

    #[test]
    fn hidden_clay_is_out_of_picking_and_out_of_every_brushs_reach() {
        use crate::brush::{Before, Dab, Dirty, Stroke, Tool};
        let mut m = SculptMesh::icosphere(5, 1.0);
        let (o, d) = (Vec3::new(0.0, 0.0, 5.0), -Vec3::Z);
        let (t, tri) = m.raycast(o, d).unwrap();
        assert!((t - 4.0).abs() < 0.05);
        // Hide the front: the ray finds the inside of the back wall instead.
        let sight = front_sight(1000.0);
        let shape = Shape::Box(Vec2::new(300.0, 300.0), Vec2::new(700.0, 700.0));
        run(Op::Cover { shape, sight }, &mut m);
        assert!(m.hide.tri(tri as usize));
        let (t2, tri2) = m.raycast(o, d).unwrap();
        assert!(t2 > 5.5 && !m.hide.tri(tri2 as usize), "{t2}");
        // A brush over the hole leaves every hidden point where it was, and the rest of its reach moves.
        let before = m.pos.clone();
        let mut dirty = Dirty::default();
        dirty.begin(m.pos.len());
        let mut stroke = Stroke::begin(Tool::Inflate, &m, Before::default());
        stroke.dab(&mut m, Dab { centre: Vec3::new(0.0, 0.0, 1.0), radius: 0.5, strength: 1.0, invert: false }, &mut dirty);
        let mut hidden_moved = 0;
        let mut shown_moved = 0;
        for v in 0..m.pos.len() {
            if m.pos[v] != before[v] {
                if m.hide.vert(v) { hidden_moved += 1 } else { shown_moved += 1 }
            }
        }
        assert_eq!(hidden_moved, 0);
        assert!(shown_moved > 0, "the brush reached nothing at the hole's rim");
    }

    #[test]
    fn a_thin_sheet_in_front_holds_back_what_is_behind_it() {
        // A sphere with a loose flat sheet of coarse triangles (a quarter of the sphere's detail) a little in front of
        // its near pole, seen head on. The old test of nearest points let the sphere through the sheet's gaps.
        let ball = SculptMesh::icosphere(5, 1.0);
        let mut pos = ball.pos.clone();
        let mut tris = (*ball.tris).clone();
        let base = pos.len() as u32;
        let (z, n) = (1.04, 14u32);
        for j in 0..=n {
            for i in 0..=n {
                pos.push(Vec3::new(-1.5 + 3.0 * i as f32 / n as f32, -1.5 + 3.0 * j as f32 / n as f32, z));
            }
        }
        for j in 0..n {
            for i in 0..n {
                let a = base + j * (n + 1) + i;
                tris.push([a, a + 1, a + n + 2]);
                tris.push([a, a + n + 2, a + n + 1]);
            }
        }
        let mut m = SculptMesh::new(pos, tris);
        let on_sheet = |m: &SculptMesh, t: usize| m.tris[t].iter().all(|&v| (m.pos[v as usize].z - z).abs() < 1e-4);
        let shape = Shape::Box(Vec2::new(400.0, 400.0), Vec2::new(600.0, 600.0));
        run(Op::Cover { shape: shape.clone(), sight: front_sight(1000.0) }, &mut m);
        let hid = (0..m.tris.len()).filter(|&t| m.hide.tri(t)).count();
        assert!(hid > 4, "the box found the sheet");
        assert!((0..m.tris.len()).all(|t| !m.hide.tri(t) || on_sheet(&m, t)), "and nothing of the sphere seen through its gaps");
        // Hide the same patch again: now the sheet is out of the way and the sphere is what the box finds.
        run(Op::Cover { shape, sight: front_sight(1000.0) }, &mut m);
        assert!((0..m.tris.len()).any(|t| m.hide.tri(t) && !on_sheet(&m, t)));
    }

    #[test]
    fn levels_carry_the_bits_down_and_back_up_exactly() {
        let mut m = SculptMesh::icosphere(3, 1.0);
        cap_masked(&mut m, 0.4);
        run(Op::Masked, &mut m);
        let coarse = (*m.hide.bits()).clone();
        // Up: each triangle's four children inherit it.
        let fine_tris = m.tris.len() * 4;
        let fine = raise_bits(&coarse, None, fine_tris);
        assert_eq!(fine.iter().map(|w| w.count_ones() as usize).sum::<usize>(), m.hide.count() * 4);
        for t in 0..m.tris.len() {
            for k in 0..4 {
                let i = t * 4 + k;
                assert_eq!(fine[i >> 6] >> (i & 63) & 1 == 1, m.hide.tri(t));
            }
        }
        // A change made up there (one child) is kept as detail going down, and comes back going up.
        let mut edited = fine.clone();
        edited[0] ^= 1;
        let down = contract(&edited, m.tris.len());
        let detail = detail_between(&edited, &down, fine_tris);
        assert!(detail.is_some());
        assert_eq!(raise_bits(&down, detail.as_deref(), fine_tris), edited);
        // A change made below shows above too.
        let mut lower = down.clone();
        lower[1] ^= 0xFF;
        let up = raise_bits(&lower, detail.as_deref(), fine_tris);
        assert_ne!(up, edited);
    }
}
