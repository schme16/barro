//! Face sets: a number on every triangle, so a model can be told apart into parts you can paint, hide,
//! isolate, mask and split off.
//!
//! Set 0 is no set at all (plain clay, never tinted); the others are numbered from 1. The numbers live in
//! an `Arc`, so a save, an undo step and the levels hold them without copying, and nothing is allocated
//! until the first triangle is painted: a model that has no sets pays one comparison.
//!
//! The view tints the sets, softly, by the set most of a point's triangles belong to (`FaceSets::slot`),
//! so a patch fades into its neighbour across a triangle instead of ending in a saw edge, and the card
//! gets one small number a point and no new buffer. Everything that needs the exact answer (hiding,
//! masking, splitting, the brush's own reach) reads the triangles' numbers.
//!
//! Operations work on whole lists in parallel and give back the new numbers; the difference from the
//! old ones (`Change`, the triangles that differ and the xor of the two numbers) is what undo keeps, and
//! applying it again goes the other way.

use std::sync::Arc;

use rayon::prelude::*;

use crate::mesh::{Adjacency, SculptMesh};

/// How many sets have a colour of their own before the colours start again (the card holds 8 bits).
pub const COLOURS: u32 = 255;

/// The palette slot a set is drawn with: 0 for no set, else 1 to 255, going round for bigger numbers.
pub fn slot_of(id: u16) -> u8 {
    if id == 0 { 0 } else { ((id as u32 - 1) % COLOURS + 1) as u8 }
}

/// A set's tint, as the shader makes it (golden-angle hues so neighbours in number are far apart in colour), as sRGB bytes
/// for the swatches in the menus.
pub fn colour_of(id: u16) -> [u8; 3] {
    let slot = slot_of(id);
    if slot == 0 {
        return [150, 150, 150];
    }
    let h = (slot as f32 * 0.618_034 + 0.08).fract();
    let (s, v) = (0.62, 0.92);
    let k = |n: f32| {
        let k = (n + h * 6.0) % 6.0;
        v - v * s * k.min(4.0 - k).clamp(0.0, 1.0)
    };
    [k(5.0), k(3.0), k(1.0)].map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// What a change to the sets was, for undo: the triangles that differ, and the xor of their old and new numbers.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Change {
    pub tris: Vec<u32>,
    pub xor: Vec<u16>,
}

impl Change {
    pub fn is_empty(&self) -> bool {
        self.tris.is_empty()
    }

    pub fn bytes(&self) -> usize {
        self.tris.len() * 6
    }

    /// The change that turns `old` into `new` (either may be empty for none painted), over `n` triangles.
    pub fn between(old: &[u16], new: &[u16], n: usize) -> Change {
        let at = |s: &[u16], t: usize| s.get(t).copied().unwrap_or(0);
        let tris: Vec<u32> = (0..n as u32).into_par_iter().filter(|&t| at(old, t as usize) != at(new, t as usize)).collect();
        let xor = tris.iter().map(|&t| at(old, t as usize) ^ at(new, t as usize)).collect();
        Change { tris, xor }
    }
}

/// The set a point is drawn in: the biggest number among its triangles', so every point of a border between two sets takes the same side and the tint
/// fades across the triangles of the other side in an even band. (The set most of its triangles are in, which this was, flips from point to point
/// along a border of quads as their diagonals turn, and drew a quad retopology's borders toothed.) A set wins over plain clay.
#[inline]
fn dominant(round: &[u32], ids: &[u16]) -> u16 {
    round.iter().map(|&t| ids[t as usize]).max().unwrap_or(0)
}

#[derive(Default, Clone)]
pub struct FaceSets {
    /// A number a triangle, or empty when nothing has been painted.
    ids: Arc<Vec<u16>>,
    /// The set each point is drawn in (see `dominant`), or empty with the ids.
    verts: Vec<u16>,
    /// How many triangles are in a set.
    used: usize,
    /// Counts every change, so a list worked out from the numbers knows when to look again.
    version: u64,
}

impl FaceSets {
    /// Whether any triangle is in a set.
    #[inline]
    pub fn any(&self) -> bool {
        self.used > 0
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    /// How many triangles are in a set.
    pub fn count(&self) -> usize {
        self.used
    }

    #[inline]
    pub fn id(&self, t: usize) -> u16 {
        self.ids.get(t).copied().unwrap_or(0)
    }

    /// The numbers, shared (empty when nothing is painted).
    pub fn ids(&self) -> &Arc<Vec<u16>> {
        &self.ids
    }

    /// The palette slot point `v` is drawn with, for the card.
    #[inline]
    pub fn slot(&self, v: usize) -> u8 {
        self.verts.get(v).map_or(0, |&id| slot_of(id))
    }

    /// The set point `v` is drawn in.
    #[inline]
    pub fn vert(&self, v: usize) -> u16 {
        self.verts.get(v).copied().unwrap_or(0)
    }

    /// The biggest number in use.
    pub fn highest(&self) -> u16 {
        self.ids.par_iter().copied().max().unwrap_or(0)
    }

    /// Takes new numbers for the triangles (all of them, or none for no sets) and works out the points'.
    /// Numbers that don't fit `tris` are dropped, so a file that disagrees with its mesh can't tint the wrong clay.
    pub fn install(&mut self, ids: Vec<u16>, tris: &[[u32; 3]], adj: &Adjacency, n_verts: usize) {
        let ids = if ids.len() == tris.len() { ids } else { Vec::new() };
        self.version += 1;
        self.used = ids.par_iter().filter(|&&i| i != 0).count();
        if self.used == 0 {
            self.ids = Arc::default();
            self.verts = Vec::new();
            return;
        }
        self.verts = (0..n_verts as u32).into_par_iter().map(|v| dominant(adj.tris_of(v), &ids)).collect();
        self.ids = Arc::new(ids);
    }

    /// Room for painting: every triangle in no set yet.
    pub fn ensure(&mut self, n_tris: usize, n_verts: usize) {
        if self.ids.len() != n_tris {
            self.ids = Arc::new(vec![0; n_tris]);
            self.verts = vec![0; n_verts];
            self.used = 0;
        }
    }

    /// Room for more triangles and points when dynamic topology adds pages of them (the new ones are in no set). Nothing to do while no triangle is in a set.
    pub fn grow(&mut self, n_tris: usize, n_verts: usize) {
        if self.ids.is_empty() {
            return;
        }
        if self.ids.len() < n_tris {
            Arc::make_mut(&mut self.ids).resize(n_tris, 0);
        }
        if self.verts.len() < n_verts {
            self.verts.resize(n_verts, 0);
        }
    }

    /// Room for more triangles and points, so growing doesn't copy (nothing while no triangle is in a set).
    pub fn reserve(&mut self, n_tris: usize, n_verts: usize) {
        if self.ids.is_empty() {
            return;
        }
        if let Some(ids) = Arc::get_mut(&mut self.ids) {
            ids.reserve(n_tris);
        }
        self.verts.reserve(n_verts);
    }

    /// Puts triangle `t` in set `id`. The points round it are told apart by `refresh` once the dab is done.
    #[inline]
    pub fn put(&mut self, t: usize, id: u16) {
        let slot = &mut Arc::make_mut(&mut self.ids)[t];
        if *slot == id {
            return;
        }
        self.version += 1;
        if *slot == 0 {
            self.used += 1;
        } else if id == 0 {
            self.used -= 1;
        }
        *slot = id;
    }

    /// Works the drawn set of point `v` out again, after the triangles round it changed. Returns whether it changed.
    pub fn refresh(&mut self, v: usize, adj: &Adjacency) -> bool {
        let now = dominant(adj.tris_of(v as u32), &self.ids);
        let was = std::mem::replace(&mut self.verts[v], now);
        was != now
    }

    /// Takes the change undo kept (or its other side: it's an xor, so it goes both ways). Returns the points whose drawn set changed.
    pub fn apply(&mut self, change: &Change, tris: &[[u32; 3]], adj: &Adjacency, n_verts: usize) -> Vec<u32> {
        self.ensure(tris.len(), n_verts);
        let mut touched = Vec::new();
        for (&t, &x) in change.tris.iter().zip(&change.xor) {
            if (t as usize) < tris.len() {
                let id = self.id(t as usize) ^ x;
                self.put(t as usize, id);
                touched.extend_from_slice(&tris[t as usize]);
            }
        }
        touched.sort_unstable();
        touched.dedup();
        touched.retain(|&v| self.refresh(v as usize, adj));
        if self.used == 0 {
            *self = FaceSets::default();
        }
        touched
    }
}

impl SculptMesh {
    /// Takes new numbers (empty for none), says what changed, and which points are now drawn differently.
    pub fn set_face_sets(&mut self, ids: Vec<u16>) -> (Change, Vec<u32>) {
        let change = Change::between(self.sets.ids(), &ids, self.tris.len());
        let mut moved = Vec::new();
        if !change.is_empty() {
            let before = std::mem::take(&mut self.sets.verts);
            self.sets.install(ids, &self.tris, &self.adj, self.pos.len());
            moved = (0..self.pos.len() as u32).into_par_iter().filter(|&v| before.get(v as usize).copied().unwrap_or(0) != self.sets.vert(v as usize)).collect();
        }
        (change, moved)
    }

    /// Takes a change from the history (undo or redo). Returns the points that are now drawn differently.
    pub fn apply_face_sets(&mut self, change: &Change) -> Vec<u32> {
        let (tris, adj, n) = (self.tris.clone(), self.adj.clone(), self.pos.len());
        self.sets.apply(change, &tris, &adj, n)
    }
}

// ---------------------------------------------------------------------------------------------
// The brush

/// The triangles a dab at `centre` reaches that aren't already in set `id`: those whose middle is inside the
/// sphere, found through the points near it (a triangle a little bigger than the brush is still found).
/// Hidden triangles are out of reach.
pub fn reach(mesh: &SculptMesh, centre: glam::Vec3, radius: f32, id: u16) -> Vec<u32> {
    let pages = mesh.pages_near(centre, radius * 1.3);
    let found = crate::mesh::par_collect(&pages, crate::mesh::DAB_PAR, |&p| {
        let mut out = Vec::new();
        for v in mesh.page_range(p) {
            if mesh.pos[v].distance_squared(centre) > (radius * 1.3) * (radius * 1.3) {
                continue;
            }
            for &t in mesh.tris_of(v as u32) {
                // Each triangle is claimed by its lowest corner in reach, so a page lists it once.
                let [a, b, c] = mesh.tris[t as usize];
                let near = |i: u32| mesh.pos[i as usize].distance_squared(centre) <= (radius * 1.3) * (radius * 1.3);
                let first = [a, b, c].into_iter().filter(|&i| near(i)).min().unwrap();
                if first != v as u32 || mesh.sets.id(t as usize) == id || mesh.hide.tri(t as usize) {
                    continue;
                }
                let mid = (mesh.pos[a as usize] + mesh.pos[b as usize] + mesh.pos[c as usize]) / 3.0;
                if mid.distance_squared(centre) < radius * radius {
                    out.push(t);
                }
            }
        }
        out
    });
    found.into_iter().flatten().collect()
}

/// `BARRO_BENCH_SETS=1`: the bench puts the model in eight face sets, one a corner of the box round it, before its strokes, so the
/// card's draw time and the brush's cost can be set beside the same run with none.
pub fn paint_for_bench(mesh: &mut SculptMesh) {
    if !std::env::var("BARRO_BENCH_SETS").is_ok_and(|v| !v.is_empty() && v != "0") {
        return;
    }
    let ids: Vec<u16> = mesh
        .tris
        .par_iter()
        .map(|t| {
            let c = t.iter().map(|&v| mesh.pos[v as usize]).sum::<glam::Vec3>();
            1 + (c.x > 0.0) as u16 + 2 * (c.y > 0.0) as u16 + 4 * (c.z > 0.0) as u16
        })
        .collect();
    mesh.set_face_sets(ids);
}

// ---------------------------------------------------------------------------------------------
// Operations on the whole model

fn bit(bits: &[u64], t: usize) -> bool {
    bits.get(t >> 6).is_some_and(|w| w >> (t & 63) & 1 == 1)
}

/// The hidden triangles' bits after hiding `set` (or, `only`, after showing nothing else: everything outside it hidden, the set shown).
pub fn hide_bits(ids: &[u16], n: usize, hidden: &[u64], set: u16, only: bool) -> Vec<u64> {
    let at = |t: usize| ids.get(t).copied().unwrap_or(0);
    let mut out: Vec<u64> = (0..crate::hide::words_for(n))
        .into_par_iter()
        .map(|w| {
            let mut word = 0u64;
            for b in 0..64 {
                let t = w * 64 + b;
                if t >= n {
                    break;
                }
                let inside = at(t) == set;
                let now = if only { !inside } else { inside || bit(hidden, t) };
                if now {
                    word |= 1 << b;
                }
            }
            word
        })
        .collect();
    if out.iter().all(|&w| w == 0) {
        out.clear();
    }
    out
}

/// The point flags of a set: true where any triangle round the point is in it.
pub fn touching(ids: &[u16], adj: &Adjacency, n_verts: usize, set: u16) -> Vec<bool> {
    (0..n_verts as u32).into_par_iter().map(|v| adj.tris_of(v).iter().any(|&t| ids.get(t as usize).copied().unwrap_or(0) == set)).collect()
}

/// The mask after masking a set: the points of its triangles, or (`rest`) every point that touches none of them.
/// What was masked already stays masked.
pub fn mask_by_set(ids: &[u16], adj: &Adjacency, mask: &[f32], n_verts: usize, set: u16, rest: bool) -> Vec<f32> {
    let flags = touching(ids, adj, n_verts, set);
    (0..n_verts).into_par_iter().map(|v| {
        let old = mask.get(v).copied().unwrap_or(0.0);
        if flags[v] != rest { 1.0 } else { old }
    }).collect()
}

/// Spreads `set` one ring: the triangles that share a point with it (and aren't hidden) join it.
pub fn grow(ids: &[u16], tris: &[[u32; 3]], adj: &Adjacency, hidden: &[u64], n_verts: usize, set: u16) -> Vec<u16> {
    let flags = touching(ids, adj, n_verts, set);
    let at = |t: usize| ids.get(t).copied().unwrap_or(0);
    (0..tris.len()).into_par_iter().map(|t| if at(t) != set && !bit(hidden, t) && tris[t].iter().any(|&v| flags[v as usize]) { set } else { at(t) }).collect()
}

/// Eats `set` in from its edge one ring: the triangles of it that share a point with the rest of the model leave it.
pub fn shrink(ids: &[u16], tris: &[[u32; 3]], adj: &Adjacency, n_verts: usize, set: u16) -> Vec<u16> {
    let outside: Vec<bool> = (0..n_verts as u32).into_par_iter().map(|v| adj.tris_of(v).iter().any(|&t| ids.get(t as usize).copied().unwrap_or(0) != set)).collect();
    let at = |t: usize| ids.get(t).copied().unwrap_or(0);
    (0..tris.len()).into_par_iter().map(|t| if at(t) == set && tris[t].iter().any(|&v| outside[v as usize]) { 0 } else { at(t) }).collect()
}

/// A new set out of what's masked: the triangles whose three points are all at least half masked.
pub fn from_mask(ids: &[u16], tris: &[[u32; 3]], mask: &[f32], new: u16) -> Vec<u16> {
    let at = |t: usize| ids.get(t).copied().unwrap_or(0);
    (0..tris.len()).into_par_iter().map(|t| if tris[t].iter().all(|&v| mask.get(v as usize).copied().unwrap_or(0.0) >= 0.5) { new } else { at(t) }).collect()
}

/// A new set out of what's hidden.
pub fn from_hidden(ids: &[u16], n: usize, hidden: &[u64], new: u16) -> Vec<u16> {
    let at = |t: usize| ids.get(t).copied().unwrap_or(0);
    (0..n).into_par_iter().map(|t| if bit(hidden, t) { new } else { at(t) }).collect()
}

/// The triangles of the sets in `from` moved into set `into` (0 is plain clay, so they leave their sets); every other triangle keeps its number. With nothing
/// painted (no numbers) there is nothing to move and the answer is as empty as the question.
pub fn merge(ids: &[u16], from: &[u16], into: u16) -> Vec<u16> {
    ids.par_iter().map(|&i| if i != 0 && from.contains(&i) { into } else { i }).collect()
}

/// How many triangles are in each set, biggest number last; plain clay (set 0) isn't listed.
pub fn tally(ids: &[u16]) -> Vec<(u16, usize)> {
    let counts = ids
        .par_chunks(1 << 16)
        .map(|c| {
            let mut m = std::collections::HashMap::<u16, usize>::new();
            for &i in c {
                if i != 0 {
                    *m.entry(i).or_default() += 1;
                }
            }
            m
        })
        .reduce(Default::default, |mut a, b| {
            for (k, v) in b {
                *a.entry(k).or_default() += v;
            }
            a
        });
    let mut out: Vec<(u16, usize)> = counts.into_iter().collect();
    out.sort_unstable();
    out
}

// ---------------------------------------------------------------------------------------------
// Across levels

/// The numbers in another triangle order: triangle `i` of the result takes the number of triangle `from[i]` (`from` is a permutation).
pub fn gather_ids(ids: &[u16], from: &[u32]) -> Vec<u16> {
    if ids.is_empty() {
        return Vec::new();
    }
    from.par_iter().map(|&t| ids.get(t as usize).copied().unwrap_or(0)).collect()
}

/// The other way: the number of triangle `i` goes to triangle `to[i]`.
pub fn scatter_ids(ids: &[u16], to: &[u32]) -> Vec<u16> {
    if ids.is_empty() {
        return Vec::new();
    }
    let mut out = vec![0u16; to.len()];
    for (&id, &t) in ids.iter().zip(to) {
        out[t as usize] = id;
    }
    out
}

/// The next level's numbers: each triangle of a level splits in four, numbered `4t` to `4t + 3`, and each takes its parent's.
pub fn expand(ids: &[u16]) -> Vec<u16> {
    ids.par_iter().flat_map_iter(|&i| [i; 4]).collect()
}

/// The level below's numbers: a triangle takes its first child's.
pub fn contract(ids: &[u16], parents: usize) -> Vec<u16> {
    (0..parents).into_par_iter().map(|t| ids.get(t * 4).copied().unwrap_or(0)).collect()
}

/// What a finer level's numbers have that the coarser ones, split again, don't (as an xor): kept when stepping down
/// so stepping up puts back exactly what was painted, and a change made below comes along.
pub fn detail_between(fine: &[u16], coarse: &[u16], fine_tris: usize) -> Option<Vec<u16>> {
    let up = if coarse.is_empty() { Vec::new() } else { expand(coarse) };
    let d: Vec<u16> = (0..fine_tris).into_par_iter().map(|t| fine.get(t).copied().unwrap_or(0) ^ up.get(t).copied().unwrap_or(0)).collect();
    d.par_iter().any(|&w| w != 0).then_some(d)
}

/// The numbers of the level above `coarse`, with the kept detail put on (empty when none are in a set).
pub fn raise_ids(coarse: &[u16], detail: Option<&[u16]>, fine_tris: usize) -> Vec<u16> {
    let mut up = if coarse.is_empty() { vec![0u16; fine_tris] } else { expand(coarse) };
    up.resize(fine_tris, 0);
    if let Some(d) = detail {
        up.par_iter_mut().zip(d.par_iter()).for_each(|(u, d)| *u ^= d);
    }
    if up.par_iter().all(|&w| w == 0) { Vec::new() } else { up }
}

// ---------------------------------------------------------------------------------------------
// Across a remesh

/// The numbers of a remeshed model's triangles: each takes the set most of its corners came from (the old triangle each
/// new point sits nearest), and the first corner's when all three disagree.
pub fn carry_remesh(ids: &[u16], new_tris: &[[u32; 3]], source: &[crate::remesh::Carry]) -> Vec<u16> {
    if ids.is_empty() {
        return Vec::new();
    }
    let of = |v: u32| ids[source[v as usize].tri as usize];
    let out: Vec<u16> = new_tris
        .par_iter()
        .map(|t| {
            let [a, b, c] = t.map(of);
            if a == b || a == c { a } else if b == c { b } else { a }
        })
        .collect();
    if out.par_iter().all(|&i| i == 0) { Vec::new() } else { out }
}

// ---------------------------------------------------------------------------------------------
// Splitting a set off

/// Part of a model: some of its triangles, and the points they use, in the same order they had.
pub struct Split {
    pub pos: Vec<glam::Vec3>,
    pub tris: Vec<[u32; 3]>,
    /// Where each point came from in the old model.
    pub from: Vec<u32>,
    /// Where each triangle came from in the old model.
    pub tri_from: Vec<u32>,
}

/// Cuts `set` off into an object of its own: the triangles in it make one part and all the others make the other, each with
/// only the points it uses (so the points along the border are in both, one copy each, and the parts no longer touch).
/// Returns `(rest, piece)`; `None` when the set is none of the model or all of it, so there is nothing to cut.
pub fn separate(pos: &[glam::Vec3], tris: &[[u32; 3]], ids: &[u16], set: u16) -> Option<(Split, Split)> {
    let at = |t: usize| ids.get(t).copied().unwrap_or(0);
    let (piece, rest): (Vec<u32>, Vec<u32>) = (0..tris.len() as u32).partition(|&t| at(t as usize) == set);
    if piece.is_empty() || rest.is_empty() {
        return None;
    }
    Some((carve(pos, tris, rest), carve(pos, tris, piece)))
}

/// The triangles `keep` (in the order they have) and the points they use (in the order those have, so the model's page order and
/// the triangles' order by lowest corner both hold).
fn carve(pos: &[glam::Vec3], tris: &[[u32; 3]], keep: Vec<u32>) -> Split {
    let mut used = vec![false; pos.len()];
    for &t in &keep {
        for &v in &tris[t as usize] {
            used[v as usize] = true;
        }
    }
    let mut remap = vec![u32::MAX; pos.len()];
    let mut from = Vec::new();
    for (v, &u) in used.iter().enumerate() {
        if u {
            remap[v] = from.len() as u32;
            from.push(v as u32);
        }
    }
    let new_pos = from.iter().map(|&v| pos[v as usize]).collect();
    let new_tris = keep.iter().map(|&t| tris[t as usize].map(|v| remap[v as usize])).collect();
    Split { pos: new_pos, tris: new_tris, from, tri_from: keep }
}

impl Split {
    /// Per-point values (the mask) as the new points have them.
    pub fn points<T: Copy + Send + Sync>(&self, values: &[T]) -> Vec<T> {
        if values.is_empty() { Vec::new() } else { self.from.par_iter().map(|&o| values[o as usize]).collect() }
    }

    /// Per-triangle numbers as the new triangles have them.
    pub fn numbers(&self, ids: &[u16]) -> Vec<u16> {
        if ids.is_empty() { Vec::new() } else { self.tri_from.par_iter().map(|&o| ids[o as usize]).collect() }
    }

    /// The hidden triangles' bits as the new triangles have them.
    pub fn bits(&self, hidden: &[u64]) -> Vec<u64> {
        if hidden.is_empty() {
            return Vec::new();
        }
        let n = self.tri_from.len();
        (0..crate::hide::words_for(n))
            .into_par_iter()
            .map(|w| {
                let mut word = 0u64;
                for b in 0..64 {
                    let t = w * 64 + b;
                    if t < n && bit(hidden, self.tri_from[t] as usize) {
                        word |= 1 << b;
                    }
                }
                word
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_border_point_is_drawn_in_the_bigger_set_whatever_the_count() {
        // Three of its triangles in set 1 and one in set 2: drawn in 2, as is a point with one of each, so a border's points all take one side.
        let ids = [1u16, 1, 1, 2, 0];
        assert_eq!(super::dominant(&[0, 1, 2, 3], &ids), 2);
        assert_eq!(super::dominant(&[2, 3], &ids), 2);
        assert_eq!(super::dominant(&[0, 4], &ids), 1);
        assert_eq!(super::dominant(&[4], &ids), 0);
        assert_eq!(super::dominant(&[], &ids), 0);
    }

    use super::*;
    use glam::Vec3;

    /// A sphere with a cap on +Z in set 1 and a band across the middle in set 2.
    fn painted(level: u32) -> SculptMesh {
        let mut m = SculptMesh::icosphere(level, 1.0);
        let ids: Vec<u16> = m
            .tris
            .iter()
            .map(|t| {
                let mid = t.iter().map(|&v| m.pos[v as usize]).sum::<Vec3>() / 3.0;
                if mid.z > 0.6 { 1 } else if mid.z.abs() < 0.15 { 2 } else { 0 }
            })
            .collect();
        m.set_face_sets(ids);
        m
    }

    #[test]
    fn nothing_is_allocated_until_something_is_painted() {
        let m = SculptMesh::icosphere(3, 1.0);
        assert!(!m.sets.any() && m.sets.ids().is_empty());
        assert_eq!((m.sets.id(5), m.sets.slot(5)), (0, 0));
    }

    #[test]
    fn a_point_is_drawn_in_the_set_most_of_its_triangles_are() {
        let m = painted(4);
        let top = (0..m.pos.len()).filter(|&v| m.pos[v].z > 0.9).collect::<Vec<_>>();
        assert!(!top.is_empty() && top.iter().all(|&v| m.sets.vert(v) == 1));
        let bare = (0..m.pos.len()).filter(|&v| m.pos[v].z < -0.5).count();
        assert!(bare > 0 && (0..m.pos.len()).filter(|&v| m.pos[v].z < -0.5).all(|v| m.sets.vert(v) == 0));
        assert_eq!(m.sets.slot(top[0]), 1);
    }

    #[test]
    fn colours_go_round_after_255_and_set_zero_has_none() {
        assert_eq!(slot_of(0), 0);
        assert_eq!((slot_of(1), slot_of(255), slot_of(256)), (1, 255, 1));
        assert_ne!(colour_of(1), colour_of(2));
        assert_eq!(colour_of(1), colour_of(256));
    }

    #[test]
    fn a_change_goes_both_ways() {
        let mut m = painted(3);
        let was = (**m.sets.ids()).clone();
        let n = m.tris.len();
        let mut next = was.clone();
        for t in 0..n {
            if m.sets.id(t) == 1 {
                next[t] = 3;
            }
        }
        let (change, moved) = m.set_face_sets(next.clone());
        assert!(!change.is_empty() && !moved.is_empty());
        assert_eq!(**m.sets.ids(), next);
        m.apply_face_sets(&change);
        assert_eq!(**m.sets.ids(), was, "undo");
        m.apply_face_sets(&change);
        assert_eq!(**m.sets.ids(), next, "redo");
        assert_eq!(m.sets.count(), next.iter().filter(|&&i| i != 0).count());
    }

    #[test]
    fn merging_sets_moves_their_triangles_into_another_and_undoes() {
        let mut m = painted(4);
        let was = (**m.sets.ids()).clone();
        let count = |m: &SculptMesh, id: u16| m.sets.ids().iter().filter(|&&i| i == id).count();
        let (one, two) = (count(&m, 1), count(&m, 2));
        assert!(one > 0 && two > 0);
        // Set 2 into set 1: one set where there were two, the clay outside both untouched.
        let (change, moved) = m.set_face_sets(merge(m.sets.ids(), &[2], 1));
        assert!(!change.is_empty() && !moved.is_empty());
        assert_eq!((count(&m, 1), count(&m, 2)), (one + two, 0));
        assert_eq!(tally(m.sets.ids()), vec![(1, one + two)]);
        let top = (0..m.pos.len()).find(|&v| m.pos[v].z.abs() < 0.05).unwrap();
        assert_eq!(m.sets.vert(top), 1, "the points follow");
        for t in 0..m.tris.len() {
            assert_eq!(m.sets.id(t) == 0, was[t] == 0, "plain clay stays plain clay");
        }
        // One undo step brings the two back.
        m.apply_face_sets(&change);
        assert_eq!(**m.sets.ids(), was);
        // Two sets into a third at once, and into plain clay (which takes them out of their sets).
        let mut ids = merge(&was, &[1, 2], 7);
        assert_eq!(ids.iter().filter(|&&i| i == 7).count(), one + two);
        assert!(!ids.iter().any(|&i| i == 1 || i == 2));
        ids = merge(&was, &[1, 2], 0);
        assert!(ids.iter().all(|&i| i == 0));
        // A set nothing is in changes nothing, and with no numbers there is nothing to move.
        assert_eq!(merge(&was, &[9], 1), was);
        assert!(merge(&[], &[1], 2).is_empty());
        // Merging every set away leaves no sets at all, as Clear all does.
        m.set_face_sets(merge(m.sets.ids(), &[1, 2], 0));
        assert!(!m.sets.any() && m.sets.ids().is_empty());
    }

    #[test]
    fn painting_the_last_triangle_out_leaves_no_sets() {
        let mut m = SculptMesh::icosphere(2, 1.0);
        m.sets.ensure(m.tris.len(), m.pos.len());
        m.sets.put(3, 4);
        assert!(m.sets.any());
        let change = Change { tris: vec![3], xor: vec![4] };
        m.apply_face_sets(&change);
        assert!(!m.sets.any() && m.sets.ids().is_empty());
    }

    #[test]
    fn the_brush_reaches_triangles_by_their_middle_and_skips_hidden_ones() {
        let mut m = SculptMesh::icosphere(5, 1.0);
        let c = Vec3::new(0.0, 0.0, 1.0);
        let reached = reach(&m, c, 0.2, 1);
        assert!(reached.len() > 20);
        for &t in &reached {
            let mid = m.tris[t as usize].iter().map(|&v| m.pos[v as usize]).sum::<Vec3>() / 3.0;
            assert!(mid.distance(c) < 0.2);
        }
        let mut sorted = reached.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), reached.len(), "each triangle once");
        let mut bits = vec![0u64; crate::hide::words_for(m.tris.len())];
        for &t in &reached {
            bits[t as usize >> 6] |= 1 << (t & 63);
        }
        m.set_hidden(bits);
        assert!(reach(&m, c, 0.2, 1).is_empty(), "hidden clay is out of reach");
    }

    #[test]
    fn hide_and_isolate_a_set() {
        let m = painted(4);
        let n = m.tris.len();
        let hid = hide_bits(m.sets.ids(), n, &[], 1, false);
        for t in 0..n {
            assert_eq!(bit(&hid, t), m.sets.id(t) == 1);
        }
        let only = hide_bits(m.sets.ids(), n, &[], 1, true);
        for t in 0..n {
            assert_eq!(bit(&only, t), m.sets.id(t) != 1);
        }
        // Hiding keeps what was hidden before.
        let both = hide_bits(m.sets.ids(), n, &hid, 2, false);
        assert!((0..n).all(|t| bit(&both, t) == (m.sets.id(t) != 0)));
        assert!(hide_bits(m.sets.ids(), n, &[], 9, false).is_empty(), "a set that isn't there hides nothing");
    }

    #[test]
    fn masking_a_set_takes_its_points_and_the_rest_takes_the_others() {
        let m = painted(4);
        let (ids, adj, n) = (m.sets.ids(), &m.adj, m.pos.len());
        let masked = mask_by_set(ids, adj, &[], n, 1, false);
        let rest = mask_by_set(ids, adj, &[], n, 1, true);
        for v in 0..n {
            assert!(masked[v] == 1.0 || masked[v] == 0.0);
            assert_eq!(masked[v] == 1.0, rest[v] == 0.0, "the two are each other's other half");
        }
        assert!((0..n).any(|v| masked[v] == 1.0 && m.pos[v].z > 0.9));
        assert!((0..n).all(|v| masked[v] == 0.0 || m.pos[v].z > 0.4), "only the cap and its border");
        // What was masked stays.
        let before = vec![0.5; n];
        assert!(mask_by_set(ids, adj, &before, n, 1, false).iter().all(|&x| x >= 0.5));
    }

    #[test]
    fn grow_adds_a_ring_and_shrink_takes_it_back() {
        let m = painted(5);
        let (n, ids) = (m.pos.len(), m.sets.ids());
        let count = |ids: &[u16], s: u16| ids.iter().filter(|&&i| i == s).count();
        let bigger = grow(ids, &m.tris, &m.adj, &[], n, 1);
        assert!(count(&bigger, 1) > count(ids, 1));
        let back = shrink(&bigger, &m.tris, &m.adj, n, 1);
        assert!(count(&back, 1) < count(&bigger, 1));
        // A hidden triangle isn't grown into.
        let all = vec![u64::MAX; crate::hide::words_for(m.tris.len())];
        assert_eq!(count(&grow(ids, &m.tris, &m.adj, &all, n, 1), 1), count(ids, 1));
    }

    #[test]
    fn a_set_from_the_mask_or_from_what_is_hidden() {
        let m = painted(4);
        let mask: Vec<f32> = m.pos.iter().map(|p| if p.x > 0.5 { 1.0 } else { 0.0 }).collect();
        let out = from_mask(m.sets.ids(), &m.tris, &mask, 7);
        for (t, tri) in m.tris.iter().enumerate() {
            let all = tri.iter().all(|&v| mask[v as usize] >= 0.5);
            assert_eq!(out[t] == 7, all);
            if !all {
                assert_eq!(out[t], m.sets.id(t), "the rest keeps what it had");
            }
        }
        let hid = hide_bits(m.sets.ids(), m.tris.len(), &[], 2, false);
        let from = from_hidden(m.sets.ids(), m.tris.len(), &hid, 8);
        assert!((0..m.tris.len()).all(|t| (from[t] == 8) == (m.sets.id(t) == 2)));
    }

    #[test]
    fn a_real_remesh_keeps_the_cap_in_its_set() {
        use std::sync::atomic::AtomicBool;
        let m = painted(5);
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        let out = crate::remesh::remesh(&m.pos, &m.tris, &m.adj, 0.06, &crate::remesh::Ctl { say: &say, cancel: &cancel }).unwrap();
        let ids = carry_remesh(m.sets.ids(), &out.tris, &out.source);
        assert_eq!(ids.len(), out.tris.len());
        let mid = |t: usize| out.tris[t].iter().map(|&v| out.pos[v as usize]).sum::<Vec3>() / 3.0;
        let (mut cap, mut wrong) = (0, 0);
        for t in 0..out.tris.len() {
            let z = mid(t).z;
            if z > 0.75 {
                cap += 1;
                wrong += usize::from(ids[t] != 1);
            } else if z < -0.4 {
                wrong += usize::from(ids[t] != 0);
            }
        }
        assert!(cap > 20 && wrong * 20 < cap, "{wrong} of {cap}");
        assert!(carry_remesh(&[], &out.tris, &out.source).is_empty());
    }

    /// `cargo test --release set_timing -- --ignored --nocapture`: each whole-model operation on a 5.2 million triangle sphere
    /// with eight sets, in ms.
    #[test]
    #[ignore]
    fn set_timing() {
        use std::time::Instant;
        let mut m = SculptMesh::icosphere(9, 1.0);
        let ids: Vec<u16> = m
            .tris
            .par_iter()
            .map(|t| {
                let c = t.iter().map(|&v| m.pos[v as usize]).sum::<Vec3>();
                1 + (c.x > 0.0) as u16 + 2 * (c.y > 0.0) as u16 + 4 * (c.z > 0.0) as u16
            })
            .collect();
        let (n, nv) = (m.tris.len(), m.pos.len());
        let t = Instant::now();
        let (change, moved) = m.set_face_sets(ids);
        println!("{} triangles: install {:.1} ms ({} changed, {} points redrawn)", n, t.elapsed().as_secs_f32() * 1000.0, change.tris.len(), moved.len());
        let time = |what: &str, f: &mut dyn FnMut()| {
            let t = Instant::now();
            f();
            println!("{what:<14} {:.1} ms", t.elapsed().as_secs_f32() * 1000.0);
        };
        time("hide", &mut || drop(hide_bits(m.sets.ids(), n, &[], 3, false)));
        time("isolate", &mut || drop(hide_bits(m.sets.ids(), n, &[], 3, true)));
        time("mask", &mut || drop(mask_by_set(m.sets.ids(), &m.adj, &[], nv, 3, false)));
        let mut grown = Vec::new();
        time("grow", &mut || grown = grow(m.sets.ids(), &m.tris, &m.adj, &[], nv, 3));
        time("shrink", &mut || drop(shrink(m.sets.ids(), &m.tris, &m.adj, nv, 3)));
        time("change", &mut || drop(Change::between(m.sets.ids(), &grown, n)));
        let mut c = Change::default();
        time("diff+install", &mut || c = m.set_face_sets(grown.clone()).0);
        time("undo", &mut || drop(m.apply_face_sets(&c)));
        time("tally", &mut || drop(tally(m.sets.ids())));
        time("separate", &mut || drop(separate(&m.pos, &m.tris, m.sets.ids(), 3)));
        let t = Instant::now();
        let _ = reach(&m, Vec3::new(0.0, 0.0, 1.0), 0.15, 9);
        println!("one dab reach  {:.2} ms", t.elapsed().as_secs_f32() * 1000.0);
    }

    #[test]
    fn the_tally_counts_each_set() {
        let t = tally(&[0, 1, 1, 3, 3, 3, 0]);
        assert_eq!(t, vec![(1, 2), (3, 3)]);
    }

    #[test]
    fn levels_carry_the_numbers_down_and_back_up_exactly() {
        let ids: Vec<u16> = (0..40).map(|t| (t / 8) as u16).collect();
        let fine = raise_ids(&ids, None, 160);
        assert!((0..160).all(|t| fine[t] == ids[t / 4]));
        // A change made up there (one child) is kept as detail going down, and comes back going up.
        let mut edited = fine.clone();
        edited[5] = 9;
        let down = contract(&edited, 40);
        let detail = detail_between(&edited, &down, 160);
        assert!(detail.is_some());
        assert_eq!(raise_ids(&down, detail.as_deref(), 160), edited);
        // Nothing painted stays nothing.
        assert!(raise_ids(&[], None, 160).is_empty());
        assert!(detail_between(&fine, &ids, 160).is_none());
    }

    #[test]
    fn separating_a_set_makes_two_parts_that_share_no_point() {
        let m = painted(4);
        let (rest, piece) = separate(&m.pos, &m.tris, m.sets.ids(), 1).expect("the cap is part of the model");
        let in_set = m.sets.ids().iter().filter(|&&i| i == 1).count();
        assert_eq!(piece.tris.len(), in_set);
        assert_eq!(rest.tris.len(), m.tris.len() - in_set);
        for part in [&rest, &piece] {
            assert!(part.tris.iter().flatten().all(|&v| (v as usize) < part.pos.len()));
            assert!((0..part.pos.len()).all(|v| part.pos[v] == m.pos[part.from[v] as usize]), "a point sits where its original did");
            assert!(part.tris.iter().flatten().collect::<std::collections::HashSet<_>>().len() == part.pos.len(), "every point is used");
            // The order the pages and the triangle pages want holds.
            assert!(part.from.windows(2).all(|w| w[0] < w[1]));
            assert!(part.tris.windows(2).all(|w| w[0].iter().min() <= w[1].iter().min()));
        }
        assert!(piece.tri_from.iter().all(|&t| m.sets.id(t as usize) == 1) && rest.tri_from.iter().all(|&t| m.sets.id(t as usize) != 1));
        // The border points are in both, once each: together the parts have more points than the model.
        assert!(rest.pos.len() + piece.pos.len() > m.pos.len());
        let mesh = SculptMesh::from_paged(piece.pos.clone(), piece.tris.clone());
        assert_eq!(mesh.pos.len(), piece.pos.len());
        assert!(separate(&m.pos, &m.tris, &vec![0; m.tris.len()], 1).is_none(), "nothing to cut");
        assert!(separate(&m.pos, &m.tris, &vec![1; m.tris.len()], 1).is_none(), "all of it is nothing to cut off");
    }

    #[test]
    fn a_separated_part_takes_the_hidden_triangles_and_points_along() {
        let m = painted(3);
        let hid = hide_bits(m.sets.ids(), m.tris.len(), &[], 2, false);
        let (rest, piece) = separate(&m.pos, &m.tris, m.sets.ids(), 1).unwrap();
        for part in [&rest, &piece] {
            let (ids, bits) = (part.numbers(m.sets.ids()), part.bits(&hid));
            assert!((0..part.tris.len()).all(|t| bit(&bits, t) == (ids[t] == 2)));
            let mask: Vec<f32> = (0..m.pos.len()).map(|v| v as f32).collect();
            let moved = part.points(&mask);
            assert!((0..part.pos.len()).all(|v| moved[v] == part.from[v] as f32));
            assert!(part.points::<f32>(&[]).is_empty());
        }
    }

    #[test]
    fn a_remesh_gives_each_triangle_the_set_of_most_of_its_corners() {
        use crate::remesh::Carry;
        let ids = [0u16, 5, 5, 7];
        let source: Vec<Carry> = [1, 2, 3, 0].iter().map(|&t| Carry { tri: t, bary: [1.0, 0.0, 0.0] }).collect();
        let out = carry_remesh(&ids, &[[0, 1, 3], [0, 2, 3], [2, 3, 0]], &source);
        assert_eq!(out, vec![5, 5, 7]);
        assert!(carry_remesh(&[], &[[0, 1, 2]], &source).is_empty());
    }
}
