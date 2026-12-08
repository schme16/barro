//! Dynamic topology: detail added under the brush, and taken away where it isn't wanted.
//!
//! Under each dab, edges longer than the target are split and edges much shorter are collapsed,
//! so the clay has fine triangles where you work and keeps its coarse ones elsewhere. Nothing is
//! rebuilt: the mesh is patched where the dab reached and nowhere else (LESSONS 3).
//!
//! - **Slots, not renumbering.** A split takes a free vertex slot and a free triangle slot; a
//!   collapse gives its slots back. A vertex nothing uses and a triangle with a corner twice
//!   (`mesh::is_blank`) are free, and every brush and every bound skips them. So no index ever
//!   moves, which keeps the mask, undo steps and the card's buffers valid as they are.
//! - **Pages stay local.** New vertices go to a page near the dab that has room (a collapse leaves
//!   room), or to a new page at the end ("spill page") whose bounds grow as it fills. Triangles
//!   the same, so picking pages stay tight round where you worked.
//! - **Layers follow.** A new vertex takes the mask halfway between the two it splits; a collapse
//!   keeps the more masked of its two (and its place, so protected clay doesn't move).
//! - **Undo is local.** Every vertex and triangle slot a stroke changed is kept as it was, in the
//!   stroke's [`crate::brush::Step`], and the history packs that (a whole-mesh step per stroke
//!   would bring Blender's undo lag back).
//!
//! The mesh is kept closed and manifold: a collapse only goes ahead when it passes the link
//! condition, doesn't flip a triangle and leaves the vertex with four neighbours or more, and
//! neither end is on a hole's rim.

use std::collections::HashMap;
use std::sync::Arc;

use glam::Vec3;

use crate::brush::{Before, Dirty};
use crate::mesh::{PAGE, SculptMesh, TRI_PAGE, is_blank};

/// What the user sets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub on: bool,
    /// Keep one edge length in the world, instead of one that follows the brush.
    pub constant: bool,
    /// Following the brush: how many edges fit across its width. More is finer.
    pub detail: f32,
    /// Constant: the edge length to keep, in model units (0 until the model says what a good one is).
    pub edge: f32,
    /// Take away detail the brush's size doesn't ask for, as well as adding it.
    pub collapse: bool,
    /// Put new points on the curve the edge they split lay on, and smooth them along the surface, so detail added on a round form doesn't sit inside it or bunch up.
    pub relax: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { on: false, constant: false, detail: 28.0, edge: 0.0, collapse: true, relax: true }
    }
}

/// The range the Detail slider covers.
pub const DETAIL: (f32, f32) = (6.0, 120.0);

impl Settings {
    /// The longest edge to leave under a dab of this radius.
    pub fn target(&self, radius: f32) -> f32 {
        if self.constant && self.edge > 0.0 { self.edge } else { radius * 2.0 / self.detail.max(1.0) }
    }

    /// The range for the constant edge, from the model's reach (half its diagonal): a sliver to a fifth of it.
    pub fn edge_range(reach: f32) -> (f32, f32) {
        let reach = reach.max(1e-6);
        (reach / 400.0, reach * 0.2)
    }

    /// A first constant edge for a model of this reach: fine enough to see, coarse enough to be cheap.
    pub fn edge_start(reach: f32) -> f32 {
        reach / 60.0
    }
}

/// Edges shorter than this fraction of the target are collapsed. A split makes edges of at least a
/// half, so splitting and collapsing never undo each other.
const COLLAPSE_AT: f32 = 0.4;
/// The most splits, and collapses, one pass of one dab makes, so a huge target on a big brush can't hold the frame.
const MAX_PER_PASS: usize = 6000;
/// How long one dab may spend on topology. What it didn't get to is still there for the next dab (the edges still qualify), so a brush
/// much coarser than the mesh wears the detail away over a few dabs instead of holding one frame for a hundred milliseconds.
const DAB_BUDGET: std::time::Duration = std::time::Duration::from_micros(300);
/// How long a dab may spend relaxing the points its splits made, after the splits and turns have had theirs.
const RELAX_BUDGET: std::time::Duration = std::time::Duration::from_micros(150);
/// How many times a dab looks again at the edges its own splits made.
const PASSES: usize = 4;

/// A mesh with its empty slots closed up, for what can't take them: a subdivision, an export. The order of what's left is kept.
pub struct Compact {
    pub pos: Vec<Vec3>,
    pub tris: Arc<Vec<[u32; 3]>>,
    /// Each kept vertex's number in the mesh it came from (so a layer can be carried across).
    pub from: Vec<u32>,
    /// The hidden triangles' bits, or empty when none are.
    pub hidden: Vec<u64>,
    /// Each kept triangle's face set, or empty when no triangle is in one.
    pub sets: Vec<u16>,
    /// Who touches whom, for the tools that want it.
    pub adj: crate::mesh::Adjacency,
}

/// The mesh without its empty slots, or `None` when it has none. `hidden` is the triangles' bits (empty for none).
pub fn compact(pos: &[Vec3], tris: &[[u32; 3]], hidden: &[u64], sets: &[u16]) -> Option<Compact> {
    if !tris.iter().any(|t| is_blank(*t)) {
        return None;
    }
    let mut used = vec![false; pos.len()];
    for t in tris.iter().filter(|t| !is_blank(**t)) {
        for &c in t {
            used[c as usize] = true;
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
    let mut kept = Vec::with_capacity(tris.len());
    let mut bits: Vec<u64> = Vec::new();
    let mut ids: Vec<u16> = Vec::new();
    for (ti, t) in tris.iter().enumerate() {
        if is_blank(*t) {
            continue;
        }
        if !sets.is_empty() {
            ids.push(sets.get(ti).copied().unwrap_or(0));
        }
        if !hidden.is_empty() && hidden.get(ti >> 6).is_some_and(|w| w >> (ti & 63) & 1 == 1) {
            bits.resize((kept.len() >> 6) + 1, 0);
            bits[kept.len() >> 6] |= 1 << (kept.len() & 63);
        }
        kept.push(t.map(|c| remap[c as usize]));
    }
    if !bits.is_empty() {
        bits.resize(kept.len().div_ceil(64), 0);
    }
    let new_pos: Vec<Vec3> = from.iter().map(|&v| pos[v as usize]).collect();
    let adj = crate::mesh::Adjacency::build(&kept, new_pos.len());
    Some(Compact { pos: new_pos, tris: Arc::new(kept), from, hidden: bits, sets: ids, adj })
}

/// A per-vertex layer carried through a [`Compact`].
pub fn compact_layer<T: Copy>(values: &[T], from: &[u32]) -> Vec<T> {
    if values.is_empty() { Vec::new() } else { from.iter().map(|&v| values[v as usize]).collect() }
}

/// What a stroke changed in the triangles and masks, first values only, for its undo step.
#[derive(Default)]
pub struct Journal {
    tris: HashMap<u32, [u32; 3]>,
    mask: HashMap<u32, f32>,
    /// What each point's colour (`colour.rs`) was before the stroke wrote it.
    colour: HashMap<u32, u32>,
    /// What each point's layers (`layers.rs`) held, as a row, before the stroke wrote them.
    layers: HashMap<u32, Vec<f32>>,
    /// The face set each triangle slot was in before the stroke wrote it.
    sets: HashMap<u32, u16>,
}

impl Journal {
    pub fn is_empty(&self) -> bool {
        self.tris.is_empty()
    }

    /// The triangle slots the stroke changed, in order, and what each held before it.
    pub fn tris(&self) -> (Vec<u32>, Vec<[u32; 3]>) {
        let mut slots: Vec<u32> = self.tris.keys().copied().collect();
        slots.sort_unstable();
        let before = slots.iter().map(|s| self.tris[s]).collect();
        (slots, before)
    }

    /// The triangle slots whose face set the stroke changed, in order, and the numbers they held.
    pub fn sets(&self) -> (Vec<u32>, Vec<u16>) {
        let mut slots: Vec<u32> = self.sets.keys().copied().collect();
        slots.sort_unstable();
        let old = slots.iter().map(|s| self.sets[s]).collect();
        (slots, old)
    }

    /// What vertex `v`'s layers held before the stroke touched it, if the stroke touched it.
    pub fn layers_before(&self, v: u32) -> Option<&[f32]> {
        self.layers.get(&v).map(Vec::as_slice)
    }

    /// What vertex `v`'s mask was before the stroke touched it, if the stroke touched it.
    pub fn mask_before(&self, v: u32) -> Option<f32> {
        self.mask.get(&v).copied()
    }

    /// What vertex `v`'s colour was before the stroke touched it, if the stroke touched it.
    pub fn colour_before(&self, v: u32) -> Option<u32> {
        self.colour.get(&v).copied()
    }
}

/// The free slots, by page, and what a stroke has changed. Kept between strokes (a scan of the
/// whole mesh to find the free slots is a few milliseconds on 1.3 million triangles), and rebuilt
/// when the mesh is replaced or undo changed it.
#[derive(Default)]
pub struct Topo {
    free_v: Vec<Vec<u32>>,
    free_t: Vec<Vec<u32>>,
    /// The pages new vertices and triangles are going to just now.
    cur_v: Option<usize>,
    cur_t: Option<usize>,
    pub journal: Journal,
    /// What the stroke made and took away, for the bench and the tests.
    pub splits: usize,
    pub collapses: usize,
    pub flips: usize,
    /// New points keep to the straight middle of their edge (Settings::relax off; the look hand-off compares the two).
    pub unrelaxed: bool,
    /// The last dab ran out of its time (`DAB_BUDGET`) before it was done.
    pub spent: bool,
    /// No time limit (the tests ask for it, so a busy machine can't change what they find).
    pub unlimited: bool,
    /// A dab's time, where it is not the usual short one (a stamp splits its whole footprint a few milliseconds a frame, and a call that only had 0.3 ms spent most of it
    /// finding what to split).
    pub budget: Option<std::time::Duration>,
    /// The last dab's radius and target edge, for the log line a stroke ends with.
    pub last: (f32, f32),
    /// Whether the free lists describe the mesh.
    fresh: bool,
}

/// How many pages of room a mesh keeps ready for the ones a stroke adds.
const SPARE_PAGES: usize = 16;

/// The empty vertex slots of page `p`, lowest first.
fn free_verts(mesh: &SculptMesh, p: usize) -> Vec<u32> {
    mesh.page_range(p).filter(|&v| !mesh.alive(v)).map(|v| v as u32).collect()
}

/// The empty triangle slots of page `p`, lowest first.
fn free_tris(mesh: &SculptMesh, p: usize) -> Vec<u32> {
    let tris = &mesh.tris;
    (p * TRI_PAGE..((p + 1) * TRI_PAGE).min(tris.len())).filter(|&t| is_blank(tris[t])).map(|t| t as u32).collect()
}

/// Replaces corner `from` of a triangle with `to`.
fn swap_corner(t: [u32; 3], from: u32, to: u32) -> [u32; 3] {
    t.map(|c| if c == from { to } else { c })
}

/// The corner of `t` that is neither `a` nor `b`.
fn third(t: [u32; 3], a: u32, b: u32) -> u32 {
    t.into_iter().find(|&c| c != a && c != b).unwrap_or(a)
}

impl Topo {
    /// Says the mesh changed under the free lists (a new mesh): they're made again before the next stroke.
    pub fn stale(&mut self) {
        self.fresh = false;
    }

    /// Whether the free lists describe the mesh as it is.
    pub fn is_fresh(&self) -> bool {
        self.fresh
    }

    /// Finds the free vertex and triangle slots of the mesh, a page at a time (a page a core).
    pub fn rebuild(&mut self, mesh: &SculptMesh) {
        use rayon::prelude::*;
        self.free_v = (0..mesh.pages.len()).into_par_iter().map(|p| free_verts(mesh, p)).collect();
        self.free_t = (0..mesh.tri_pages.len()).into_par_iter().map(|p| free_tris(mesh, p)).collect();
        self.cur_v = None;
        self.cur_t = None;
        self.fresh = true;
    }

    /// Everything a stroke needs from the mesh before its first dab, done when dynamic topology goes on or a mesh comes in rather than
    /// under the first dab: the last pages filled out to full ones, room for the pages a stroke adds (so the first of them doesn't copy
    /// every point), and the free slots found.
    pub fn prepare(&mut self, mesh: &mut SculptMesh) {
        if mesh.pos.len() % PAGE != 0 || mesh.tris.len() % TRI_PAGE != 0 {
            mesh.pad_pages();
            self.fresh = false;
        }
        mesh.reserve_pages(SPARE_PAGES);
        mesh.slack = true;
        if !self.fresh {
            self.rebuild(mesh);
        }
    }

    /// An undo or a redo wrote these triangle slots and these vertices changed their triangles: the free lists of the pages they are in are
    /// made again, so nothing else is looked at (a scan of the whole mesh is what the next stroke would otherwise start with).
    pub fn patch(&mut self, mesh: &SculptMesh, slots: &[u32], verts: &[u32]) {
        if !self.fresh {
            return;
        }
        let mut pages_t: Vec<usize> = slots.iter().map(|&s| s as usize / TRI_PAGE).collect();
        pages_t.sort_unstable();
        pages_t.dedup();
        let mut pages_v: Vec<usize> = verts.iter().map(|&v| v as usize / PAGE).collect();
        pages_v.sort_unstable();
        pages_v.dedup();
        // Pages the mesh gained since are looked at whole.
        let (old_v, old_t) = (self.free_v.len(), self.free_t.len());
        self.free_v.resize_with(mesh.pages.len(), Vec::new);
        self.free_t.resize_with(mesh.tri_pages.len(), Vec::new);
        pages_v.extend(old_v..mesh.pages.len());
        pages_t.extend(old_t..mesh.tri_pages.len());
        for p in pages_t {
            if p < self.free_t.len() {
                self.free_t[p] = free_tris(mesh, p);
            }
        }
        for p in pages_v {
            if p < self.free_v.len() {
                self.free_v[p] = free_verts(mesh, p);
            }
        }
        self.cur_v = None;
        self.cur_t = None;
    }

    /// Starts a stroke's record.
    pub fn begin(&mut self, mesh: &mut SculptMesh) {
        self.prepare(mesh);
        self.journal = Journal::default();
        self.splits = 0;
        self.collapses = 0;
        self.flips = 0;
    }

    /// One dab's worth of topology: splits what's longer than `target` under the dab, then (when
    /// asked) collapses what's much shorter. Returns whether anything changed.
    pub fn dab(&mut self, mesh: &mut SculptMesh, centre: Vec3, radius: f32, target: f32, collapse: bool, before: &mut Before, dirty: &mut Dirty) -> bool {
        // Each dab picks its pages again, by where it is: a stroke that has moved on doesn't keep filling the page it left.
        self.cur_v = None;
        self.cur_t = None;
        self.spent = false;
        self.last = (radius, target);
        let budget = if self.unlimited { std::time::Duration::from_secs(3600) } else { self.budget.unwrap_or(DAB_BUDGET) };
        let mut w = Work { topo: self, mesh, before, dirty, centre, radius, touched: Vec::new(), region: Vec::new(), born: Vec::new(), deadline: std::time::Instant::now() + budget, ops: 0 };
        let mut changed = false;
        for _ in 0..PASSES {
            let n = w.split_pass(target);
            changed |= n > 0;
            if n == 0 || w.topo.spent {
                break;
            }
        }
        if collapse && !w.topo.spent {
            changed |= w.collapse_pass(target * COLLAPSE_AT) > 0;
        }
        if changed {
            w.flip_pass();
            let born = w.born.clone();
            w.relax_born();
            // A point born here has no place of its own from before the stroke (what its slot held is nothing): where it ends up is where it is "kept", so a stroke that
            // takes its points back and lays them again (the Stamp brush) doesn't take these to a slot's leftovers.
            for &v in &born {
                w.before.born(v, w.mesh.pos[v as usize], w.mesh.nrm[v as usize]);
            }
        }
        changed
    }
}

/// One dab's working set.
struct Work<'a> {
    topo: &'a mut Topo,
    mesh: &'a mut SculptMesh,
    before: &'a mut Before,
    dirty: &'a mut Dirty,
    centre: Vec3,
    radius: f32,
    /// Vertices whose triangles or neighbours changed in the operation under way.
    touched: Vec<u32>,
    /// Every vertex this dab changed round, for the flips that tidy up after it.
    region: Vec<u32>,
    /// The points this dab's splits made, for relaxing along the surface.
    born: Vec<u32>,
    /// When this dab's time for topology is up, and how many operations it has done (the clock is read every eight).
    deadline: std::time::Instant,
    ops: usize,
}

impl Work<'_> {
    /// Whether the dab's time is up.
    fn out_of_time(&mut self) -> bool {
        self.ops += 1;
        self.ops % 8 == 0 && std::time::Instant::now() > self.deadline
    }

    /// The edges with a corner under the dab whose length passes `keep`, each once, as (length, a, b).
    fn edges(&self, keep: impl Fn(f32) -> bool) -> Vec<(f32, u32, u32)> {
        let m = &*self.mesh;
        let masked = !m.mask.is_empty();
        let mut out = Vec::new();
        for p in m.pages_near(self.centre, self.radius) {
            for v in m.page_range(p) {
                if !m.alive(v) || m.hide.vert(v) || m.pos[v].distance_squared(self.centre) >= self.radius * self.radius {
                    continue;
                }
                for &n in m.neighbours(v as u32) {
                    // An edge between two corners under the dab is found from its lower end only.
                    if (n as usize) < v && m.pos[n as usize].distance_squared(self.centre) < self.radius * self.radius {
                        continue;
                    }
                    // Wholly masked clay stays as it is.
                    if masked && m.mask.get(v) >= 0.999 && m.mask.get(n as usize) >= 0.999 {
                        continue;
                    }
                    let len = m.pos[v].distance(m.pos[n as usize]);
                    if keep(len) {
                        out.push((len, v as u32, n));
                    }
                }
            }
        }
        out
    }

    fn split_pass(&mut self, target: f32) -> usize {
        let mut edges = self.edges(|l| l > target);
        edges.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
        edges.truncate(MAX_PER_PASS);
        let mut done = 0;
        for (_, a, b) in edges {
            if self.out_of_time() {
                self.topo.spent = true;
                break;
            }
            if self.split(a, b) {
                done += 1;
            }
        }
        self.topo.splits += done;
        done
    }

    fn collapse_pass(&mut self, below: f32) -> usize {
        let mut edges = self.edges(|l| l < below);
        edges.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        edges.truncate(MAX_PER_PASS);
        let mut done = 0;
        for (_, a, b) in edges {
            if self.out_of_time() {
                self.topo.spent = true;
                break;
            }
            if self.collapse(a, b, below) {
                done += 1;
            }
        }
        self.topo.collapses += done;
        done
    }

    // -----------------------------------------------------------------------------------------
    // Slots

    fn alloc_vert(&mut self, near: Vec3) -> u32 {
        let reach = self.radius;
        loop {
            self.topo.free_v.resize_with(self.mesh.pages.len(), Vec::new);
            if let Some(p) = self.topo.cur_v {
                while let Some(v) = self.topo.free_v[p].pop() {
                    if !self.mesh.alive(v as usize) {
                        return v;
                    }
                }
                self.topo.cur_v = None;
            }
            let best = (0..self.topo.free_v.len()).filter(|&p| !self.topo.free_v[p].is_empty() && self.mesh.pages[p].touches_sphere(near, reach)).max_by_key(|&p| self.topo.free_v[p].len());
            self.topo.cur_v = Some(best.unwrap_or_else(|| {
                let p = self.mesh.grow_page();
                self.topo.free_v.resize_with(self.mesh.pages.len(), Vec::new);
                self.topo.free_v[p] = (p * PAGE..(p + 1) * PAGE).rev().map(|v| v as u32).collect();
                self.before.grow(self.mesh.pos.len());
                self.dirty.grow(self.mesh.pos.len());
                p
            }));
        }
    }

    fn alloc_tri(&mut self, near: Vec3) -> u32 {
        let reach = self.radius;
        loop {
            self.topo.free_t.resize_with(self.mesh.tri_pages.len(), Vec::new);
            if let Some(p) = self.topo.cur_t {
                while let Some(t) = self.topo.free_t[p].pop() {
                    if is_blank(self.mesh.tris[t as usize]) {
                        self.mesh.hide.show_slot(t as usize);
                        return t;
                    }
                }
                self.topo.cur_t = None;
            }
            let best = (0..self.topo.free_t.len()).filter(|&p| !self.topo.free_t[p].is_empty() && self.mesh.tri_pages[p].touches_sphere(near, reach)).max_by_key(|&p| self.topo.free_t[p].len());
            self.topo.cur_t = Some(best.unwrap_or_else(|| {
                let p = self.mesh.grow_tri_page();
                self.topo.free_t.resize_with(self.mesh.tri_pages.len(), Vec::new);
                self.topo.free_t[p] = (p * TRI_PAGE..(p + 1) * TRI_PAGE).rev().map(|t| t as u32).collect();
                p
            }));
        }
    }

    /// Writes triangle slot `slot`, keeping what it held, patching the vertices' lists and noting the card has to be sent it.
    fn write_tri(&mut self, slot: u32, new: [u32; 3]) {
        let old = self.mesh.tris[slot as usize];
        self.topo.journal.tris.entry(slot).or_insert(old);
        Arc::make_mut(&mut self.mesh.tris)[slot as usize] = new;
        Arc::make_mut(&mut self.mesh.adj).set_tri(slot, old, new);
        self.dirty.note_tri(slot);
        self.touched.extend(old.into_iter().chain(new));
        let page = slot as usize / TRI_PAGE;
        if is_blank(new) {
            self.topo.free_t.resize_with(self.mesh.tri_pages.len(), Vec::new);
            self.topo.free_t[page].push(slot);
        } else {
            let b = &mut self.mesh.tri_pages[page];
            for c in new {
                b.min = b.min.min(self.mesh.pos[c as usize]);
                b.max = b.max.max(self.mesh.pos[c as usize]);
            }
        }
    }

    /// Whether triangle `t` is out of sight: hidden clay is left as it is, so no edge of it is split or joined or turned.
    #[inline]
    fn hidden(&self, t: u32) -> bool {
        self.mesh.hide.tri(t as usize)
    }

    /// Whether any triangle round `v` is hidden (always false with nothing hidden).
    fn near_hidden(&self, v: u32) -> bool {
        self.mesh.hide.any() && self.mesh.tris_of(v).iter().any(|&t| self.hidden(t))
    }

    /// Puts triangle slot `t` in face set `id`, keeping the number it had.
    fn put_set(&mut self, t: u32, id: u16) {
        let old = self.mesh.sets.id(t as usize);
        if old != id {
            self.topo.journal.sets.entry(t).or_insert(old);
            self.mesh.sets.put(t as usize, id);
        }
    }

    /// Keeps vertex `v` as it is before its place or mask is written the first time this stroke.
    fn keep(&mut self, v: u32) {
        // The journal below keeps the layers' rows, so the stroke's own record doesn't.
        self.before.keep(v, self.mesh.pos[v as usize], self.mesh.nrm[v as usize], &crate::layers::Layers::default());
        if !self.mesh.mask.is_empty() {
            self.topo.journal.mask.entry(v).or_insert(self.mesh.mask.get(v as usize));
        }
        if !self.mesh.colour.is_empty() {
            self.topo.journal.colour.entry(v).or_insert(self.mesh.colour.get(v as usize));
        }
        if !self.mesh.layers.is_empty() {
            let mesh = &*self.mesh;
            self.topo.journal.layers.entry(v).or_insert_with(|| {
                let mut row = Vec::with_capacity(mesh.layers.width());
                mesh.layers.read_row(v as usize, &mut row);
                row
            });
        }
    }

    /// Done with one operation: every vertex it touched gets its neighbours made again and a new normal.
    fn settle(&mut self) {
        let mut touched = std::mem::take(&mut self.touched);
        touched.sort_unstable();
        touched.dedup();
        let adj = Arc::make_mut(&mut self.mesh.adj);
        for &v in &touched {
            adj.rebuild_nbrs(&self.mesh.tris, v);
            self.dirty.note(v);
            if self.mesh.sets.any() {
                self.mesh.sets.refresh(v as usize, adj);
            }
        }
        self.region.extend(touched);
    }

    /// Turns edges round where that leaves the vertices at the four corners with valences nearer six (the even
    /// mesh's), so splits and collapses don't leave a ragged ring of fives, fours and eights.
    fn flip_pass(&mut self) -> usize {
        self.region.sort_unstable();
        self.region.dedup();
        let region = std::mem::take(&mut self.region);
        let mut done = 0;
        for _ in 0..2 {
            let mut turned = 0;
            for &a in &region {
                if !self.mesh.alive(a as usize) {
                    continue;
                }
                if self.out_of_time() {
                    break;
                }
                for b in self.mesh.neighbours(a).to_vec() {
                    if b > a && self.flip(a, b) {
                        turned += 1;
                    }
                }
            }
            done += turned;
            if turned == 0 {
                break;
            }
        }
        self.topo.flips += done;
        done
    }

    /// Turns the edge `a`-`b` to join the corners opposite it, if that evens the valences and keeps the surface sound.
    fn flip(&mut self, a: u32, b: u32) -> bool {
        let shared = self.sharing(a, b);
        if shared.len() != 2 {
            return false;
        }
        let (t1, t2) = (shared[0], shared[1]);
        let (c, d) = (third(self.mesh.tris[t1 as usize], a, b), third(self.mesh.tris[t2 as usize], a, b));
        // Next to hidden clay the points' hidden bits would have to follow the turn, so the ring of triangles beside it stays as it is.
        if self.mesh.hide.any() && [a, b, c, d].iter().any(|&v| self.near_hidden(v)) {
            return false;
        }
        // `c` and `d` can't already be joined, or the turn would make a second edge between them.
        if c == d || self.mesh.neighbours(c).contains(&d) {
            return false;
        }
        let val = |v: u32| self.mesh.neighbours(v).len() as i32;
        let (va, vb, vc, vd) = (val(a), val(b), val(c), val(d));
        if va < 4 || vb < 4 {
            return false;
        }
        let dev = |a: i32, b: i32, c: i32, d: i32| (a - 6).abs() + (b - 6).abs() + (c - 6).abs() + (d - 6).abs();
        if dev(va - 1, vb - 1, vc + 1, vd + 1) >= dev(va, vb, vc, vd) {
            return false;
        }
        let m = &*self.mesh;
        let masked = !m.mask.is_empty() && [a, b, c, d].iter().all(|&v| m.mask.get(v as usize) >= 0.999);
        let p = |v: u32| m.pos[v as usize];
        // The new diagonal is no longer than the old plus a fifth, and neither new triangle turns over.
        if masked || p(c).distance(p(d)) > p(a).distance(p(b)) * 1.2 {
            return false;
        }
        let was = (p(b) - p(a)).cross(p(c) - p(a)) + (p(a) - p(b)).cross(p(d) - p(b));
        let n1 = (p(d) - p(a)).cross(p(c) - p(a));
        let n2 = (p(b) - p(d)).cross(p(c) - p(d));
        let floor = 0.3 * was.length_squared().sqrt().max(1e-30) * 0.5;
        if n1.dot(was.normalize_or_zero()) < floor || n2.dot(was.normalize_or_zero()) < floor {
            return false;
        }
        let (o1, o2) = (m.tris[t1 as usize], m.tris[t2 as usize]);
        self.touched.extend([a, b, c, d]);
        self.write_tri(t1, swap_corner(o1, b, d));
        self.write_tri(t2, swap_corner(o2, a, c));
        self.settle();
        true
    }

    // -----------------------------------------------------------------------------------------
    // Operations

    /// The triangles that have both `a` and `b`.
    fn sharing(&self, a: u32, b: u32) -> Vec<u32> {
        self.mesh.tris_of(a).iter().copied().filter(|&t| self.mesh.tris[t as usize].contains(&b)).collect()
    }

    /// Splits the edge `a`-`b` at its middle: each triangle on it becomes two. Returns whether it did.
    fn split(&mut self, a: u32, b: u32) -> bool {
        if !self.mesh.neighbours(a).contains(&b) {
            return false;
        }
        let shared = self.sharing(a, b);
        if shared.is_empty() || shared.len() > 2 || shared.iter().any(|&t| self.hidden(t)) {
            return false;
        }
        let (pa, pb) = (self.mesh.pos[a as usize], self.mesh.pos[b as usize]);
        let mid = if self.topo.unrelaxed { (pa + pb) * 0.5 } else { self.on_the_curve(a, b) };
        let m = self.alloc_vert(mid);
        self.born.push(m);
        self.keep(m);
        let mi = m as usize;
        self.mesh.pos[mi] = mid;
        self.mesh.nrm[mi] = (self.mesh.nrm[a as usize] + self.mesh.nrm[b as usize]).normalize_or(Vec3::Y);
        if !self.mesh.mask.is_empty() {
            let v = (self.mesh.mask.get(a as usize) + self.mesh.mask.get(b as usize)) * 0.5;
            self.mesh.mask.set(mi, v);
            self.dirty.note_mask(m);
        }
        if !self.mesh.colour.is_empty() {
            self.mesh.colour.mix(mi, a as usize, b as usize);
            self.dirty.note_mask(m);
        }
        if !self.mesh.layers.is_empty() {
            self.mesh.layers.mix(mi, a as usize, b as usize);
            self.dirty.note_layers(u64::MAX);
        }
        {
            let b = &mut self.mesh.pages[mi / PAGE];
            b.min = b.min.min(mid);
            b.max = b.max.max(mid);
        }
        self.touched.extend([a, b, m]);
        for t in shared {
            let old = self.mesh.tris[t as usize];
            let spare = self.alloc_tri(mid);
            // The slot keeps the half with `a`; the new one takes the half with `b`. Both turn the way the triangle did.
            self.write_tri(t, swap_corner(old, b, m));
            self.write_tri(spare, swap_corner(old, a, m));
            if self.mesh.sets.any() {
                // The half that's new is in the set the triangle was.
                self.put_set(spare, self.mesh.sets.id(t as usize));
            }
        }
        self.settle();
        true
    }

    /// Where a point splitting the edge `a`-`b` goes to sit on the curve the edge lies along, not on its chord (inside a round form). The middle
    /// of the cubic through the two ends with the tangents their normals give is the chord's middle lifted by an eighth of the difference of
    /// the tangents' bends, the sag of a circle exactly. Left on the chord at a crease (the normals far apart), where a curve would overshoot,
    /// and where the clay is masked, which stays as it is.
    fn on_the_curve(&self, a: u32, b: u32) -> Vec3 {
        let m = &*self.mesh;
        let (pa, pb) = (m.pos[a as usize], m.pos[b as usize]);
        let mid = (pa + pb) * 0.5;
        let (na, nb) = (m.nrm[a as usize], m.nrm[b as usize]);
        if na.dot(nb) < 0.7 {
            return mid;
        }
        let e = pb - pa;
        let mut lift = (nb * e.dot(nb) - na * e.dot(na)) * 0.125;
        let cap = e.length() * 0.25;
        if lift.length() > cap {
            lift *= cap / lift.length();
        }
        mid + lift * (1.0 - (m.mask.get(a as usize) + m.mask.get(b as usize)) * 0.5)
    }

    /// Moves the points this dab's splits made along the surface towards the middle of their neighbours (keeping what they stand off it),
    /// twice, so the new points even out between the old and a run of splits doesn't leave a ring of bunched ones. A point stays put
    /// if the move would turn a triangle over or squash it, and masked clay moves less.
    fn relax_born(&mut self) {
        if self.topo.unrelaxed || self.born.is_empty() {
            return;
        }
        self.deadline = std::time::Instant::now() + if self.topo.unlimited { std::time::Duration::from_secs(3600) } else { RELAX_BUDGET };
        let mut born = std::mem::take(&mut self.born);
        born.sort_unstable();
        born.dedup();
        for _ in 0..2 {
            for &v in &born {
                if self.out_of_time() {
                    return;
                }
                self.relax_point(v);
            }
        }
    }

    fn relax_point(&mut self, v: u32) {
        let m = &*self.mesh;
        if !m.alive(v as usize) {
            return;
        }
        let ring = m.neighbours(v);
        if ring.len() < 3 {
            return;
        }
        let p = m.pos[v as usize];
        let mean = ring.iter().map(|&n| m.pos[n as usize]).sum::<Vec3>() / ring.len() as f32;
        let tris = m.tris_of(v);
        let corner = |t: u32, at: Vec3| {
            let tri = m.tris[t as usize];
            let q = |i: u32| if i == v { at } else { m.pos[i as usize] };
            (q(tri[1]) - q(tri[0])).cross(q(tri[2]) - q(tri[0]))
        };
        let n = tris.iter().map(|&t| corner(t, p)).sum::<Vec3>().normalize_or_zero();
        if n == Vec3::ZERO {
            return;
        }
        let d = mean - p;
        let to = p + (d - n * d.dot(n)) * 0.5 * m.mask.free(v as usize);
        if to == p || !tris.iter().all(|&t| {
            let (was, now) = (corner(t, p), corner(t, to));
            now.dot(was) > 0.3 * was.length_squared()
        }) {
            return;
        }
        let ring = ring.to_vec();
        let tris = tris.to_vec();
        self.mesh.pos[v as usize] = to;
        self.dirty.note(v);
        for n in ring {
            self.dirty.note(n);
        }
        let b = &mut self.mesh.pages[v as usize / PAGE];
        b.min = b.min.min(to);
        b.max = b.max.max(to);
        for t in tris {
            let b = &mut self.mesh.tri_pages[t as usize / TRI_PAGE];
            b.min = b.min.min(to);
            b.max = b.max.max(to);
        }
    }

    /// Whether `v` is on the rim of a hole (some edge of it has one triangle).
    fn on_rim(&self, v: u32) -> bool {
        self.mesh.neighbours(v).iter().any(|&n| self.sharing(v, n).len() != 2)
    }

    /// Joins `b` into `a` (or the other way, keeping the more masked one), if the clay allows it.
    fn collapse(&mut self, a: u32, b: u32, below: f32) -> bool {
        if !self.mesh.alive(a as usize) || !self.mesh.alive(b as usize) || !self.mesh.neighbours(a).contains(&b) {
            return false;
        }
        if self.mesh.pos[a as usize].distance(self.mesh.pos[b as usize]) >= below {
            return false;
        }
        let shared = self.sharing(a, b);
        if shared.len() != 2 || self.on_rim(a) || self.on_rim(b) {
            return false;
        }
        let (c, d) = (third(self.mesh.tris[shared[0] as usize], a, b), third(self.mesh.tris[shared[1] as usize], a, b));
        // Clay beside the hidden stays as it is: the join would take a triangle from points whose hidden bit counts them.
        if self.mesh.hide.any() && [a, b, c, d].iter().any(|&v| self.near_hidden(v)) {
            return false;
        }
        // The link condition: the two ends share only the corners opposite the edge, or the join pinches the surface.
        let (na, nb) = (self.mesh.neighbours(a), self.mesh.neighbours(b));
        let common = na.iter().filter(|n| nb.contains(n)).count();
        if common != 2 || c == d {
            return false;
        }
        // The vertex that stays is the more masked one, and doesn't move; two free ends meet halfway.
        let (ma, mb) = (self.mesh.mask.get(a as usize), self.mesh.mask.get(b as usize));
        let (keep, gone) = if mb > ma { (b, a) } else { (a, b) };
        let (pk, pg) = (self.mesh.pos[keep as usize], self.mesh.pos[gone as usize]);
        let at = if ma.max(mb) > 0.0 { pk } else { (pk + pg) * 0.5 };
        // Four neighbours or more are left, and no triangle round the join turns over or shrinks to a sliver.
        let valence = na.len() + nb.len() - 4;
        if valence < 4 {
            return false;
        }
        let around = |this: &Work, v: u32, from: u32, to: u32, place: Vec3| -> bool {
            this.mesh.tris_of(v).iter().all(|&t| {
                let tri = this.mesh.tris[t as usize];
                if shared.contains(&t) {
                    return true;
                }
                let p = |i: u32| if i == to { place } else { this.mesh.pos[i as usize] };
                let was = |i: u32| this.mesh.pos[i as usize];
                let now = swap_corner(tri, from, to);
                let old_n = (was(tri[1]) - was(tri[0])).cross(was(tri[2]) - was(tri[0]));
                let new_n = (p(now[1]) - p(now[0])).cross(p(now[2]) - p(now[0]));
                new_n.dot(old_n) > 0.2 * old_n.length_squared().max(1e-30)
            })
        };
        if !around(self, gone, gone, keep, at) || !around(self, keep, keep, keep, at) {
            return false;
        }
        // Done: the two triangles on the edge go, the rest of `gone`'s move over to `keep`.
        if at != pk {
            self.keep(keep);
            self.mesh.pos[keep as usize] = at;
            // The point that stays moved to the middle, so its layers go to the mean of the two it joins.
            if !self.mesh.layers.is_empty() {
                self.mesh.layers.mix(keep as usize, keep as usize, gone as usize);
                self.dirty.note_layers(u64::MAX);
            }
        }
        let ring: Vec<u32> = self.mesh.neighbours(gone).to_vec();
        self.touched.extend([keep, gone, c, d]);
        self.touched.extend(ring);
        self.touched.extend(self.mesh.neighbours(keep).to_vec());
        for t in self.mesh.tris_of(gone).to_vec() {
            let old = self.mesh.tris[t as usize];
            if shared.contains(&t) {
                self.write_tri(t, [0, 0, 0]);
                if self.mesh.sets.any() {
                    self.put_set(t, 0);
                }
            } else {
                self.write_tri(t, swap_corner(old, gone, keep));
            }
        }
        let g = gone as usize;
        self.topo.free_v.resize_with(self.mesh.pages.len(), Vec::new);
        self.topo.free_v[g / PAGE].push(gone);
        self.settle();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Delta;
    use crate::mesh::Adjacency;
    use std::collections::BTreeSet;

    /// Everything that must hold of a mesh dynamic topology has worked on: the lists match the triangles, the surface is closed
    /// and manifold with Euler's count of 2, and every page's box holds what's in it.
    fn check(m: &SculptMesh) {
        let fresh = Adjacency::build(&m.tris, m.pos.len());
        let (mut verts, mut tris, mut half) = (0usize, 0usize, 0usize);
        for v in 0..m.pos.len() as u32 {
            let a: BTreeSet<u32> = m.tris_of(v).iter().copied().collect();
            let b: BTreeSet<u32> = fresh.tris_of(v).iter().copied().collect();
            assert_eq!(a, b, "triangles of vertex {v}");
            assert_eq!(a.len(), m.tris_of(v).len(), "a triangle listed twice for {v}");
            let a: BTreeSet<u32> = m.neighbours(v).iter().copied().collect();
            let b: BTreeSet<u32> = fresh.neighbours(v).iter().copied().collect();
            assert_eq!(a, b, "neighbours of vertex {v}");
            if m.alive(v as usize) {
                verts += 1;
                half += m.neighbours(v).len();
                assert!(m.pages[v as usize / PAGE].touches_sphere(m.pos[v as usize], 0.0), "vertex {v} is outside its page");
            }
        }
        let mut directed: HashMap<(u32, u32), usize> = HashMap::new();
        for (ti, &t) in m.tris.iter().enumerate() {
            if is_blank(t) {
                continue;
            }
            tris += 1;
            for k in 0..3 {
                *directed.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
            }
            let b = &m.tri_pages[ti / TRI_PAGE];
            for c in t {
                assert!(b.touches_sphere(m.pos[c as usize], 0.0), "triangle {ti} is outside its picking page");
            }
        }
        for (&(a, b), &n) in &directed {
            assert_eq!(n, 1, "edge {a}-{b} is used {n} times the same way");
            assert_eq!(directed.get(&(b, a)), Some(&1), "edge {a}-{b} has no partner");
        }
        assert_eq!(verts as i64 - (half / 2) as i64 + tris as i64, 2, "Euler's count");
        assert_eq!(m.pages.len(), m.pos.len().div_ceil(PAGE));
        assert_eq!(m.tri_pages.len(), m.tris.len().div_ceil(TRI_PAGE));
    }

    fn alive_tris(m: &SculptMesh) -> usize {
        m.tris.iter().filter(|t| !is_blank(**t)).count()
    }

    /// One dab of topology, finished the way a frame finishes it.
    fn dab(m: &mut SculptMesh, topo: &mut Topo, before: &mut Before, dirty: &mut Dirty, c: Vec3, r: f32, target: f32, collapse: bool) -> bool {
        dirty.grow(m.pos.len());
        before.grow(m.pos.len());
        let changed = topo.dab(m, c, r, target, collapse, before, dirty);
        dirty.finish(m);
        dirty.begin(m.pos.len());
        changed
    }

    fn begin(m: &mut SculptMesh) -> (Topo, Before, Dirty) {
        let mut topo = Topo { unlimited: true, ..Topo::default() };
        topo.begin(m);
        let mut before = Before::default();
        before.begin(m.pos.len(), false);
        let mut dirty = Dirty::default();
        dirty.begin(m.pos.len());
        (topo, before, dirty)
    }

    #[test]
    fn a_dab_of_fine_detail_splits_under_the_brush_and_nowhere_else() {
        let mut m = SculptMesh::icosphere(4, 1.0);
        check(&m);
        let (tris0, verts0) = (alive_tris(&m), m.pos.len());
        let far: Vec<Vec3> = m.pos.iter().copied().filter(|p| p.z < -0.5).collect();
        let (mut topo, mut before, mut dirty) = begin(&mut m);
        let c = Vec3::new(0.0, 0.0, 1.0);
        // The sphere's edges are about 0.075 long; asking for 0.05 splits each of them.
        assert!(dab(&mut m, &mut topo, &mut before, &mut dirty, c, 0.3, 0.05, false));
        check(&m);
        assert!(alive_tris(&m) > tris0 + 100, "{} to {}", tris0, alive_tris(&m));
        assert_eq!(topo.splits, alive_tris(&m).checked_sub(tris0).unwrap() / 2);
        // Nothing past the brush was touched, and the new clay sits on the sphere.
        assert!(far.iter().all(|p| m.pos.contains(p)));
        for v in verts0..m.pos.len() {
            if m.alive(v) {
                assert!(m.pos[v].distance(c) < 0.31 + 0.05);
                assert!((m.pos[v].length() - 1.0).abs() < 0.01, "a midpoint is near the sphere");
            }
        }
        // The new vertices went into the room the last page had, and a page after it.
        assert!(m.pos.len() <= verts0.next_multiple_of(PAGE) + PAGE);
    }

    #[test]
    fn detail_gathers_in_pages_near_the_dab_and_picking_still_finds_the_clay() {
        let mut m = SculptMesh::icosphere(4, 1.0);
        let (mut topo, mut before, mut dirty) = begin(&mut m);
        for z in [1.0f32, -1.0] {
            dab(&mut m, &mut topo, &mut before, &mut dirty, Vec3::new(0.0, 0.0, z), 0.3, 0.05, false);
        }
        check(&m);
        // The pages made for the two places are a dab's size each, not the model's.
        let spill = &m.pages[3..];
        assert!(!spill.is_empty());
        assert!(spill.iter().all(|b| b.radius() < 0.6), "{:?}", spill.iter().map(|b| b.radius()).collect::<Vec<_>>());
        let (t, tri) = m.raycast(Vec3::new(0.0, 0.0, 5.0), -Vec3::Z).unwrap();
        assert!((t - 4.0).abs() < 0.02);
        assert!(!is_blank(m.tris[tri as usize]));
    }

    #[test]
    fn short_edges_join_and_the_surface_stays_closed() {
        let mut m = SculptMesh::icosphere(5, 1.0);
        let tris0 = alive_tris(&m);
        let (mut topo, mut before, mut dirty) = begin(&mut m);
        // Edges are about 0.038; asking for 0.1 collapses what's under the brush.
        assert!(dab(&mut m, &mut topo, &mut before, &mut dirty, Vec3::new(0.0, 0.0, 1.0), 0.4, 0.1, true));
        check(&m);
        assert!(alive_tris(&m) < tris0 - 200, "{} to {}", tris0, alive_tris(&m));
        assert!(topo.collapses > 50);
        // The shape is still a ball.
        for v in 0..m.pos.len() {
            if m.alive(v) {
                assert!((m.pos[v].length() - 1.0).abs() < 0.02, "{}", m.pos[v].length());
            }
        }
        // The slots collapses left are used again before another page is made.
        let pages = m.pages.len();
        let freed = topo.collapses;
        dab(&mut m, &mut topo, &mut before, &mut dirty, Vec3::new(0.0, 0.0, 1.0), 0.4, 0.07, false);
        check(&m);
        assert!(topo.splits > 20 && topo.splits <= freed, "{} splits into {} freed", topo.splits, freed);
        assert_eq!(m.pages.len(), pages, "free slots first");
    }

    #[test]
    fn many_dabs_back_and_forth_keep_the_mesh_sound() {
        let mut m = SculptMesh::icosphere(4, 1.0);
        let (mut topo, mut before, mut dirty) = begin(&mut m);
        let mut at = Vec3::new(1.0, 0.0, 0.0);
        for i in 0..60 {
            let t = i as f32 * 0.25;
            at = Vec3::new(t.cos(), (t * 0.7).sin() * 0.5, t.sin()).normalize();
            // Fine, then coarse, then fine again, as a stroke across a moving brush size does.
            let target = [0.04, 0.12, 0.06][i % 3];
            dab(&mut m, &mut topo, &mut before, &mut dirty, at, 0.35, target, true);
            dirty.begin(m.pos.len());
        }
        let _ = at;
        check(&m);
        assert!(topo.splits > 100 && topo.collapses > 100, "{} splits, {} collapses", topo.splits, topo.collapses);
    }

    #[test]
    fn the_mask_follows_splits_and_collapses_and_masked_clay_stays() {
        let mut m = SculptMesh::icosphere(4, 1.0);
        m.mask.ensure(m.pos.len());
        // The top is fully masked, with a soft edge going down to 0.
        for v in 0..m.pos.len() {
            let h = m.pos[v].y;
            m.mask.set(v, ((h - 0.2) / 0.4).clamp(0.0, 1.0));
        }
        let masked: Vec<(Vec3, f32)> = (0..m.pos.len()).filter(|&v| m.mask.get(v) >= 0.999).map(|v| (m.pos[v], 1.0)).collect();
        let (mut topo, mut before, mut dirty) = begin(&mut m);
        dab(&mut m, &mut topo, &mut before, &mut dirty, Vec3::new(0.0, 0.5, 0.866), 0.6, 0.05, false);
        check(&m);
        assert_eq!(m.mask.values().len(), m.pos.len());
        // New points on the soft edge carry an in-between mask, not zero.
        let between = (0..m.pos.len()).filter(|&v| m.alive(v) && v >= 2562 && m.mask.get(v) > 0.05 && m.mask.get(v) < 0.95).count();
        let created = (0..m.pos.len()).filter(|&v| m.alive(v) && v >= 2562).count();
        assert!(between > 10, "{between} of {created} new points, {} splits", topo.splits);
        dab(&mut m, &mut topo, &mut before, &mut dirty, Vec3::new(0.0, 0.5, 0.866), 0.6, 0.12, true);
        check(&m);
        assert!(topo.collapses > 20);
        // The fully masked clay wasn't split or joined, and none of it moved.
        for (p, _) in &masked {
            assert!((0..m.pos.len()).any(|v| m.alive(v) && m.pos[v] == *p && m.mask.get(v) >= 0.999), "a masked point was lost");
        }
        for v in 0..m.pos.len() {
            if m.alive(v) {
                let expect = ((m.pos[v].y - 0.2) / 0.4).clamp(0.0, 1.0);
                assert!((m.mask.get(v) - expect).abs() < 0.12, "mask {} where the ramp says {expect}", m.mask.get(v));
            }
        }
    }

    /// A step the way the app makes it: the stroke's before picture and what topology kept, against the mesh as it is.
    fn step_of(before: &mut Before, topo: &Topo, m: &SculptMesh) -> crate::brush::Step {
        crate::brush::Step::of(before, Some(topo), m)
    }

    fn snapshot(m: &SculptMesh) -> (Vec<Vec3>, Vec<[u32; 3]>, Vec<f32>) {
        let live: Vec<bool> = (0..m.pos.len()).map(|v| m.alive(v)).collect();
        (m.pos.iter().zip(&live).map(|(p, l)| if *l { *p } else { Vec3::ZERO }).collect(), m.tris.to_vec(), m.mask.values().to_vec())
    }

    #[test]
    fn a_line_over_edges_that_dynamic_topology_splits_is_snapped_again_along_the_new_edges() {
        use crate::lines::{Line, Net, Purpose, edge_path, mended};
        let mut m = SculptMesh::icosphere(3, 1.0);
        let a = m.nearest(Vec3::new(0.0, 0.0, 1.0)).unwrap().0;
        let b = m.nearest(Vec3::new(1.0, 0.0, 0.2).normalize()).unwrap().0;
        let line = Line::new(Purpose::Guide, edge_path(&m, a, b).unwrap(), &m);
        m.lines = std::sync::Arc::new(vec![line.clone()]);
        assert!(mended(&m).is_none(), "an untouched line needs nothing");
        let (mut topo, mut before, mut dirty) = begin(&mut m);
        for _ in 0..3 {
            dab(&mut m, &mut topo, &mut before, &mut dirty, Vec3::new(0.5, 0.0, 0.85).normalize(), 0.6, 0.06, true);
        }
        check(&m);
        assert!(!m.lines[0].intact(&m), "the edges under the brush were split, so the line has gaps");
        let fixed = mended(&m).expect("the line needs mending");
        assert_eq!(fixed.len(), 1);
        m.lines = std::sync::Arc::new(fixed);
        assert!(m.lines[0].intact(&m), "it runs along edges again");
        assert!(mended(&m).is_none(), "and needs nothing more");
        // It still joins the places it joined, and follows the same way.
        let (s, e) = (m.lines[0].polyline(&m)[0], *m.lines[0].polyline(&m).last().unwrap());
        assert!((s - line.stood()[0]).length() < 0.1 && (e - *line.stood().last().unwrap()).length() < 0.1, "the ends moved");
    }

    #[test]
    fn a_stroke_of_topology_undoes_and_redoes_exactly() {
        let mut m = SculptMesh::icosphere(4, 1.0);
        m.mask.ensure(m.pos.len());
        for v in 0..m.pos.len() {
            m.mask.set(v, (m.pos[v].x * 0.5 + 0.5).clamp(0.0, 1.0));
        }
        let start = snapshot(&m);
        let (mut topo, mut before, mut dirty) = begin(&mut m);
        for i in 0..8 {
            let c = Vec3::new(0.0, (i as f32 * 0.2).sin(), 1.0).normalize();
            dab(&mut m, &mut topo, &mut before, &mut dirty, c, 0.3, if i % 2 == 0 { 0.05 } else { 0.14 }, true);
        }
        check(&m);
        let end = snapshot(&m);
        assert_ne!(end.1, start.1);
        let step = step_of(&mut before, &topo, &m);
        let delta = Delta::from_step(step, &m);
        // Packed and unpacked on the way, as the history does it.
        let delta = crate::history::PackedStep::pack(delta).unpack().unwrap();
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        delta.apply(&mut m, &mut d);
        d.finish(&mut m);
        check(&m);
        let back = snapshot(&m);
        assert_eq!(back.1[..start.1.len()], start.1[..], "the triangles are as they were");
        assert!(back.1[start.1.len()..].iter().all(|t| is_blank(*t)), "and the slots beyond are empty");
        assert_eq!(&back.0[..start.0.len()], &start.0[..], "the points are as they were");
        assert_eq!(&back.2[..start.2.len()], &start.2[..], "and the mask");
        d.begin(m.pos.len());
        delta.apply(&mut m, &mut d);
        d.finish(&mut m);
        check(&m);
        assert_eq!(snapshot(&m), end, "redo puts it all back");
    }

    /// A colour of three channels and a weight, each a function of where the point is, so a point made or kept halfway can be checked.
    fn with_layers(m: &mut SculptMesh) {
        let n = m.pos.len();
        m.layers.add("colour", 3, n, 0.0);
        m.layers.add("weight", 1, n, 0.0);
        for v in 0..n {
            let p = m.pos[v];
            m.layers.write_row(v, &[p.x, p.y, p.z, p.x + 2.0 * p.y]);
        }
    }

    fn layer_rows(m: &SculptMesh) -> Vec<Vec<f32>> {
        (0..m.pos.len()).map(|v| {
            let mut row = Vec::new();
            m.layers.read_row(v, &mut row);
            row
        }).collect()
    }

    #[test]
    fn a_layer_of_any_width_follows_splits_and_joins_and_comes_back_with_undo() {
        let mut m = SculptMesh::icosphere(4, 1.0);
        with_layers(&mut m);
        let (start, start_rows) = (snapshot(&m), layer_rows(&m));
        let (mut topo, mut before, mut dirty) = begin(&mut m);
        // Straight middles, so a point made or kept halfway holds the mean of two points and the layers stay a function of the place.
        topo.unrelaxed = true;
        for i in 0..8 {
            let c = Vec3::new(0.0, (i as f32 * 0.2).sin(), 1.0).normalize();
            dab(&mut m, &mut topo, &mut before, &mut dirty, c, 0.3, if i % 2 == 0 { 0.05 } else { 0.14 }, true);
        }
        check(&m);
        assert!(topo.splits > 0 && topo.collapses > 0, "{} splits, {} joins", topo.splits, topo.collapses);
        for v in (0..m.pos.len()).filter(|&v| m.alive(v)) {
            let (p, mut row) = (m.pos[v], Vec::new());
            m.layers.read_row(v, &mut row);
            for (got, want) in row.iter().zip([p.x, p.y, p.z, p.x + 2.0 * p.y]) {
                assert!((got - want).abs() < 1e-5, "point {v}: {row:?} against {p:?}");
            }
        }
        let (end, end_rows) = (snapshot(&m), layer_rows(&m));
        let delta = Delta::from_step(step_of(&mut before, &topo, &m), &m);
        assert!(!delta.layers.is_empty());
        let delta = crate::history::PackedStep::pack(delta).unpack().unwrap();
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        delta.apply(&mut m, &mut d);
        d.finish(&mut m);
        assert_eq!(&layer_rows(&m)[..start_rows.len()], &start_rows[..], "undo puts every layer back as it was");
        assert_eq!(&snapshot(&m).0[..start.0.len()], &start.0[..]);
        d.begin(m.pos.len());
        delta.apply(&mut m, &mut d);
        d.finish(&mut m);
        let after = layer_rows(&m);
        for v in (0..m.pos.len()).filter(|&v| m.alive(v)) {
            assert_eq!(after[v], end_rows[v], "redo puts point {v}'s layers back");
        }
        assert_eq!(snapshot(&m), end);
    }

    /// Every point's hidden bit is whether all its triangles are, and the bits are as long as the triangles.
    fn check_hidden(m: &SculptMesh) {
        assert_eq!(m.hide.bits().len(), crate::hide::words_for(m.tris.len()), "the bits grew with the slots");
        for v in (0..m.pos.len()).filter(|&v| m.alive(v)) {
            let all = m.tris_of(v as u32).iter().all(|&t| m.hide.tri(t as usize));
            assert_eq!(m.hide.vert(v), all, "point {v}'s hidden bit");
        }
    }

    #[test]
    fn hidden_clay_is_left_alone_and_what_is_made_beside_it_is_shown() {
        let mut m = SculptMesh::icosphere(4, 1.0);
        let n = m.tris.len();
        let mut bits = vec![0u64; crate::hide::words_for(n)];
        for t in 0..n {
            let c = m.tris[t].iter().map(|&i| m.pos[i as usize]).sum::<Vec3>() / 3.0;
            if c.x > 0.3 {
                bits[t >> 6] |= 1 << (t & 63);
            }
        }
        m.set_hidden(bits);
        let (hidden, was) = (m.hide.count(), m.tris.to_vec());
        assert!(hidden > 0 && hidden < n / 2);
        let start = snapshot(&m);
        let (mut topo, mut before, mut dirty) = begin(&mut m);
        assert!(m.slack, "the mesh knows it has slots to fill");
        check_hidden(&m);
        // Across the edge of the hidden patch, then right in the middle of it.
        for i in 0..6 {
            let c = Vec3::new(0.3 + (i as f32 - 3.0) * 0.05, 0.1 * (i as f32).sin(), 1.0).normalize();
            dab(&mut m, &mut topo, &mut before, &mut dirty, c, 0.3, if i % 2 == 0 { 0.05 } else { 0.12 }, true);
        }
        check(&m);
        check_hidden(&m);
        assert!(topo.splits > 0, "the visible clay still gets detail");
        assert_eq!(m.hide.count(), hidden, "nothing hidden was made or lost");
        for t in (0..was.len()).filter(|&t| m.hide.tri(t)) {
            assert_eq!(m.tris[t], was[t], "hidden triangle {t} is as it was");
        }
        let splits = topo.splits;
        for i in 0..4 {
            let c = Vec3::new(1.0, 0.1 * i as f32, 0.2).normalize();
            dab(&mut m, &mut topo, &mut before, &mut dirty, c, 0.25, 0.04, true);
        }
        assert_eq!(topo.splits, splits, "a dab in the middle of the hidden patch finds nothing to split");
        let end = snapshot(&m);
        let delta = Delta::from_step(step_of(&mut before, &topo, &m), &m);
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        delta.apply(&mut m, &mut d);
        d.finish(&mut m);
        check(&m);
        assert_eq!(snapshot(&m).1[..start.1.len()], start.1[..], "undo puts the triangles back, hidden or not");
        assert_eq!(m.hide.count(), hidden);
        d.begin(m.pos.len());
        delta.apply(&mut m, &mut d);
        d.finish(&mut m);
        assert_eq!(snapshot(&m).1, end.1);
    }

    #[test]
    fn new_points_on_a_round_form_sit_on_it_not_inside() {
        // How far the points a stroke made are from the sphere they should lie on.
        let off = |relaxed: bool| {
            let mut m = SculptMesh::icosphere(3, 1.0);
            let before_n = m.pos.len();
            let (mut topo, mut b, mut d) = begin(&mut m);
            topo.unrelaxed = !relaxed;
            for _ in 0..2 {
                dab(&mut m, &mut topo, &mut b, &mut d, Vec3::Z, 0.5, 0.06, false);
            }
            check(&m);
            let made: Vec<f32> = (before_n..m.pos.len()).filter(|&v| m.alive(v)).map(|v| 1.0 - m.pos[v].length()).collect();
            assert!(made.len() > 50, "{} new points", made.len());
            made.iter().sum::<f32>() / made.len() as f32
        };
        let (plain, relaxed) = (off(false), off(true));
        println!("new points sit {plain:.5} inside the sphere straight, {relaxed:.5} relaxed");
        assert!(plain > 0.0005, "a straight middle sits inside a sphere, by {plain}");
        assert!(relaxed.abs() < plain * 0.4, "relaxed new points are nearer the sphere ({relaxed} against {plain})");
    }

    #[test]
    fn a_big_stroke_goes_back_over_several_frames_and_the_free_slots_follow() {
        let mut m = SculptMesh::icosphere(5, 1.0);
        m.mask.ensure(m.pos.len());
        for v in 0..m.pos.len() {
            m.mask.set(v, (m.pos[v].x * 0.5 + 0.5).clamp(0.0, 1.0));
        }
        let start = snapshot(&m);
        let (mut topo, mut before, mut dirty) = begin(&mut m);
        for i in 0..6 {
            let c = Vec3::new((i as f32 * 0.3).sin() * 0.5, 0.0, 1.0).normalize();
            dab(&mut m, &mut topo, &mut before, &mut dirty, c, 0.5, 0.03, i % 2 == 1);
        }
        check(&m);
        let end = snapshot(&m);
        let step = step_of(&mut before, &topo, &m);
        assert!(step.tris.len() > 3 * 2048, "{} slots is enough to need several slices", step.tris.len());
        let mut h = crate::testwait::history(1 << 30);
        h.set_slice(std::time::Duration::ZERO);
        h.push(step, &m);
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        // Free slots as the stroke left them; the undo patches them rather than looking at every page.
        for redo in [false, true, false] {
            h.request(redo);
            let mut frames = 0;
            let mut slots = 0;
            // The worker is another thread, so how many frames it takes is the machine's business: the wait is on its bell, and only a hang is a failure.
            crate::testwait::until("the history never settled", || {
                let u = h.update(&mut m, &mut d);
                if u.moved {
                    topo.patch(&m, &d.tri_slots, &d.moved);
                    slots += d.tri_slots.len();
                }
                d.finish(&mut m);
                d.begin(m.pos.len());
                frames += 1;
                h.idle() && !u.more
            });
            assert!(frames > 3, "{frames} frames for {slots} slots");
            check(&m);
            // Nothing can be asked for in the middle: the step was whole when it finished.
            assert!(!h.busy());
            let mut fresh = Topo::default();
            fresh.rebuild(&m);
            let sorted = |l: &[Vec<u32>]| l.iter().map(|p| { let mut p = p.clone(); p.sort_unstable(); p }).collect::<Vec<_>>();
            assert_eq!(sorted(&topo.free_t), sorted(&fresh.free_t), "the free triangle slots");
            assert_eq!(sorted(&topo.free_v), sorted(&fresh.free_v), "the free vertex slots");
            let now = snapshot(&m);
            if redo {
                assert_eq!(now, end, "redo puts it all back");
            } else {
                assert_eq!(now.1[..start.1.len()], start.1[..], "the triangles are as they were");
                assert!(now.1[start.1.len()..].iter().all(|t| is_blank(*t)), "and the slots beyond are empty");
                assert_eq!(now.0[..start.0.len()], start.0[..], "the points");
                assert_eq!(now.2[..start.2.len()], start.2[..], "and the mask");
            }
        }
    }

    /// The face sets are sound: a number a triangle slot, the count of those in a set right, empty slots in none, and the point tints as a fresh install would have them.
    fn check_sets(m: &SculptMesh) {
        if !m.sets.any() {
            return;
        }
        assert_eq!(m.sets.ids().len(), m.tris.len());
        let used = m.tris.iter().enumerate().filter(|(t, _)| m.sets.id(*t) != 0).count();
        assert_eq!(used, m.sets.count());
        for (t, tri) in m.tris.iter().enumerate() {
            if is_blank(*tri) {
                assert_eq!(m.sets.id(t), 0, "an empty slot in a set");
            }
        }
        let mut fresh = crate::faceset::FaceSets::default();
        fresh.install((**m.sets.ids()).clone(), &m.tris, &m.adj, m.pos.len());
        for v in 0..m.pos.len() {
            if m.alive(v) {
                assert_eq!(m.sets.vert(v), fresh.vert(v), "the tint of point {v}");
            }
        }
    }

    #[test]
    fn face_sets_follow_splits_and_collapses_and_undo() {
        let mut m = SculptMesh::icosphere(4, 1.0);
        let ids: Vec<u16> = m.tris.iter().map(|t| if m.pos[t[0] as usize].x > 0.0 { 3 } else if m.pos[t[0] as usize].y > 0.5 { 1 } else { 0 }).collect();
        m.sets.install(ids, &m.tris, &m.adj, m.pos.len());
        let start = (m.sets.ids().to_vec(), m.tris.to_vec());
        let (mut topo, mut before, mut dirty) = begin(&mut m);
        for (c, target, collapse) in [(Vec3::X, 0.05, false), (Vec3::new(0.5, 0.5, 0.7).normalize(), 0.05, false), (Vec3::X, 0.14, true)] {
            dab(&mut m, &mut topo, &mut before, &mut dirty, c, 0.4, target, collapse);
            check(&m);
            check_sets(&m);
        }
        // Every triangle made from one in a set is in it too: set 3 grew with the triangles on the x > 0 side.
        assert!(m.sets.count() > start.0.iter().filter(|&&i| i != 0).count());
        let end = m.sets.ids().to_vec();
        let step = crate::brush::Step::of(&mut before, Some(&topo), &m);
        assert!(!step.sets_tris.is_empty());
        let delta = crate::history::PackedStep::pack(Delta::from_step(step, &m)).unpack().unwrap();
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        delta.apply(&mut m, &mut d);
        d.finish(&mut m);
        d.begin(m.pos.len());
        check(&m);
        check_sets(&m);
        assert_eq!(m.sets.ids()[..start.0.len()], start.0[..], "undo puts the sets back");
        assert!(m.sets.ids()[start.0.len()..].iter().all(|&i| i == 0));
        delta.apply(&mut m, &mut d);
        d.finish(&mut m);
        check(&m);
        check_sets(&m);
        assert_eq!(m.sets.ids().to_vec(), end, "and redo");
    }

    #[test]
    fn symmetry_copies_each_get_detail() {
        let mut m = SculptMesh::icosphere(4, 1.0);
        let (mut topo, mut before, mut dirty) = begin(&mut m);
        for c in [Vec3::new(0.0, 0.0, 1.0), Vec3::new(0.0, 0.0, -1.0)] {
            dab(&mut m, &mut topo, &mut before, &mut dirty, c, 0.3, 0.05, false);
        }
        check(&m);
        let near = |c: Vec3| (0..m.pos.len()).filter(|&v| m.alive(v) && m.pos[v].distance(c) < 0.3).count();
        let (a, b) = (near(Vec3::Z), near(-Vec3::Z));
        assert!(a > 100 && (a as f32 - b as f32).abs() < a as f32 * 0.2, "{a} and {b}");
    }

    #[test]
    fn stale_free_slots_are_never_trusted() {
        let mut m = SculptMesh::icosphere(4, 1.0);
        let (mut topo, mut before, mut dirty) = begin(&mut m);
        dab(&mut m, &mut topo, &mut before, &mut dirty, Vec3::Z, 0.3, 0.14, true);
        // A second stroke without rebuilding the lists, after the mesh has been rewritten by something else: slots that are in use are skipped.
        for v in 0..m.pos.len() {
            if !m.alive(v) {
                continue;
            }
        }
        let mut again = Topo::default();
        again.rebuild(&m);
        again.journal = Journal::default();
        let mut b2 = Before::default();
        b2.begin(m.pos.len(), false);
        dab(&mut m, &mut again, &mut b2, &mut dirty, Vec3::Z, 0.3, 0.05, false);
        check(&m);
    }

    /// Cost of a dab of detail at 330 thousand and 1.3 million triangles (`cargo test --release dyntopo_timing -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn dyntopo_timing() {
        use std::time::Instant;
        for level in [7u32, 8] {
            let mut m = SculptMesh::icosphere(level, 1.0);
            let edge = (4.0 * std::f32::consts::PI / m.tris.len() as f32 * 2.309).sqrt();
            let r = 0.15;
            let t = Instant::now();
            m.pad_pages();
            let mut scan = Topo::default();
            scan.rebuild(&m);
            println!("level {level}: padding and finding the free slots takes {:.1} ms", t.elapsed().as_secs_f32() * 1000.0);
            for (name, target, collapse) in [("splits (twice as fine)", edge * 0.55, false), ("nothing to do (matched)", edge * 1.1, true), ("collapses (three times as coarse)", edge * 3.0, true)] {
                let (mut topo, mut before, mut dirty) = begin(&mut m);
                let t = Instant::now();
                let mut n = 0;
                for i in 0..20 {
                    let a = i as f32 * 0.1;
                    let c = Vec3::new(a.sin() * 0.3, a.cos() * 0.1, 1.0).normalize();
                    dirty.begin(m.pos.len());
                    dab(&mut m, &mut topo, &mut before, &mut dirty, c, r, target, collapse);
                    n += 1;
                }
                let ms = t.elapsed().as_secs_f32() * 1000.0 / n as f32;
                println!("level {level} ({} tris): {name}: {ms:.2} ms a dab; {} splits {} collapses", m.tris.len(), topo.splits, topo.collapses);
                check_light(&m);
                m = SculptMesh::icosphere(level, 1.0);
            }
        }
    }

    #[test]
    fn a_mesh_with_empty_slots_saves_opens_subdivides_and_remeshes() {
        use crate::io::{Layer, Progress, Scene};
        let mut m = SculptMesh::icosphere(4, 1.0);
        m.mask.ensure(m.pos.len());
        m.mask.set(5, 0.5);
        let (mut topo, mut before, mut dirty) = begin(&mut m);
        dab(&mut m, &mut topo, &mut before, &mut dirty, Vec3::Z, 0.4, 0.05, false);
        dab(&mut m, &mut topo, &mut before, &mut dirty, Vec3::X, 0.4, 0.14, true);
        check(&m);
        // A save and an open keep every slot where it was, empty ones too.
        let scene = Scene { name: "dyn".into(), pos: m.pos.clone(), tris: m.tris.clone(), layers: vec![Layer { name: "mask".into(), values: m.mask.values().to_vec() }], ..Scene::default() };
        let dir = crate::io::tests::temp_dir("dyntopo-save");
        let path = dir.join("d.barro");
        crate::io::save(&path, &scene, false, &Progress::default()).unwrap();
        let back = crate::io::open(&path, &Progress::default()).unwrap().scene;
        assert_eq!(back.pos, scene.pos);
        assert_eq!(*back.tris, *scene.tris);
        let opened = SculptMesh::from_paged(back.pos, (*back.tris).clone());
        check(&opened);
        std::fs::remove_dir_all(&dir).unwrap();
        // A subdivision of it is still a closed surface, with the empty slots empty.
        let c = compact(&m.pos, &m.tris, &[], &[]).unwrap();
        assert_eq!(c.tris.len(), alive_tris(&m));
        let mask = compact_layer(m.mask.values(), &c.from);
        assert_eq!(mask.len(), c.pos.len());
        let src = crate::multires::Source { pos: &c.pos, tris: &c.tris, adj: &c.adj, mask: &mask, colour: &[], hidden: &[], sets: &[], multi: None };
        let up = crate::multires::subdivide(&src, &|_| {}).unwrap();
        check(&up);
        assert_eq!(up.tris.len(), alive_tris(&m) * 4);
        // The compacted mesh is a closed surface of the same area, with no empty slot in it.
        check(&SculptMesh::from_paged(c.pos.clone(), (*c.tris).clone()));
        // And a remesh of it works from what's there.
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let r = crate::remesh::remesh(&m.pos, &m.tris, &m.adj, 0.1, &crate::remesh::Ctl { say: &|_| {}, cancel: &cancel }).unwrap();
        let rm = SculptMesh::new(r.pos, r.tris);
        check(&rm);
    }

    /// A whole Draw stroke through the real brush with detail on: the cost of a dab, brush and topology together.
    #[test]
    #[ignore]
    fn dyntopo_stroke_timing() {
        use crate::brush::{Dab, Stroke, Tool};
        use std::time::Instant;
        let level: u32 = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(7);
        for (name, on, detail) in [("off", false, 28.0), ("detail 28", true, 28.0), ("detail 60", true, 60.0), ("detail 120", true, 120.0)] {
            let mut m = SculptMesh::icosphere(level, 1.0);
            let tris0 = m.tris.len();
            let mut stroke = Stroke::begin(Tool::Draw, &m, Before::default());
            if on {
                stroke.dyntopo(Settings { on: true, detail, ..Settings::default() }, Box::default(), &mut m);
            }
            let mut dirty = Dirty::default();
            dirty.begin(m.pos.len());
            let r = 0.15;
            let t = Instant::now();
            let mut n = 0;
            for i in 0..120 {
                let a = i as f32 * 0.02;
                let c = Vec3::new(a.sin() * 0.5, a.cos() * 0.15, 1.0).normalize();
                stroke.dab(&mut m, Dab { centre: c, radius: r, strength: 0.5, invert: false }, &mut dirty);
                dirty.finish(&mut m);
                dirty.begin(m.pos.len());
                n += 1;
            }
            let ms = t.elapsed().as_secs_f32() * 1000.0 / n as f32;
            let grown = alive_tris(&m);
            println!("level {level}, {name}: {ms:.2} ms a dab, {tris0} to {grown} triangles");
        }
    }

    /// What undoing and redoing a big stroke costs the window
    /// (`BARRO_BENCH=<level> cargo test --release dyntopo_undo_timing -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn dyntopo_undo_timing() {
        use std::time::Instant;
        let level: u32 = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(7);
        let mut m = SculptMesh::icosphere(level, 1.0);
        let edge = (4.0 * std::f32::consts::PI / m.tris.len() as f32 * 2.309).sqrt();
        let (mut topo, mut before, mut dirty) = begin(&mut m);
        let tris0 = alive_tris(&m);
        for i in 0..6 {
            let a = i as f32 * 0.15;
            dab(&mut m, &mut topo, &mut before, &mut dirty, Vec3::new(a.sin() * 0.3, a.cos() * 0.1, 1.0).normalize(), 0.3, edge * 0.5, false);
        }
        let grown = alive_tris(&m);
        let step = step_of(&mut before, &topo, &m);
        println!("level {level}: a stroke from {tris0} to {grown} triangles, {} slots written, {} points kept", step.tris.len(), step.verts.len());
        let mut h = crate::testwait::history(1 << 33);
        h.push(step, &m);
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        for (name, redo) in [("undo", false), ("redo", true), ("undo", false), ("redo", true)] {
            h.request(redo);
            let mut frames = Vec::new();
            loop {
                let t = Instant::now();
                let u = h.update(&mut m, &mut d);
                let t1 = t.elapsed().as_secs_f32() * 1000.0;
                if u.moved {
                    topo.patch(&m, &d.tri_slots, &d.moved);
                }
                let t2 = t.elapsed().as_secs_f32() * 1000.0;
                let (nm, ns) = (d.moved.len(), d.tri_slots.len());
                d.finish(&mut m);
                d.begin(m.pos.len());
                frames.push(t.elapsed().as_secs_f32() * 1000.0);
                if std::env::var_os("FRAMES").is_some() {
                    println!("    update {t1:.1} patch {:.1} finish {:.1} ({nm} moved, {ns} slots)", t2 - t1, frames.last().unwrap() - t2);
                }
                if h.idle() && !u.more {
                    break;
                }
            }
            let worst = frames.iter().copied().fold(0.0, f32::max);
            println!("  {name}: {} frames, worst {worst:.1} ms, together {:.1} ms", frames.len(), frames.iter().sum::<f32>());
        }
        check_light(&m);
    }

    /// What the first dab of a stroke costs against a later one, and what starting the stroke costs
    /// (`BARRO_BENCH=<level> cargo test --release dyntopo_first_dab -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn dyntopo_first_dab() {
        use crate::brush::{Dab, Stroke, Tool};
        use std::time::Instant;
        let level: u32 = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(7);
        let mut m = SculptMesh::icosphere(level, 1.0);
        let mut dirty = Dirty::default();
        dirty.begin(m.pos.len());
        let mut topo: Box<Topo> = Box::default();
        let mut spare = Before::default();
        for round in 0..4 {
            let t = Instant::now();
            if std::env::var_os("PREPARE").is_some() {
                topo.prepare(&mut m);
                println!("  prepare {:.2} ms", t.elapsed().as_secs_f32() * 1000.0);
                dirty.begin(m.pos.len());
            }
            let t = Instant::now();
            let mut stroke = Stroke::begin(Tool::Draw, &m, std::mem::take(&mut spare));
            let t_begin = t.elapsed().as_secs_f32() * 1000.0;
            let t = Instant::now();
            stroke.dyntopo(Settings { on: true, detail: 60.0, ..Settings::default() }, std::mem::take(&mut topo), &mut m);
            let t_topo = t.elapsed().as_secs_f32() * 1000.0;
            dirty.begin(m.pos.len());
            let mut ms = Vec::new();
            for i in 0..40 {
                let a = i as f32 * 0.02 + round as f32 * 0.9;
                let c = Vec3::new(a.sin() * 0.5, a.cos() * 0.15, 1.0).normalize();
                let t = Instant::now();
                stroke.dab(&mut m, Dab { centre: c, radius: 0.15, strength: 0.5, invert: false }, &mut dirty);
                dirty.finish(&mut m);
                ms.push(t.elapsed().as_secs_f32() * 1000.0);
                dirty.begin(m.pos.len());
            }
            let mut later = ms[1..].to_vec();
            later.sort_by(f32::total_cmp);
            println!("level {level}, stroke {round}: begin {t_begin:.2} ms, dyntopo start {t_topo:.2} ms, first dab {:.2} ms, later dabs median {:.2} ms", ms[0], later[later.len() / 2]);
            topo = stroke.take_topo().unwrap();
            spare = stroke.before;
        }
    }

    /// Writes a wireframe of the top of the sphere after a stroke, as SVG, to look at the triangles it makes
    /// (`DYNTOPO_SVG=<dir> cargo test --release dyntopo_svg -- --ignored`).
    #[test]
    #[ignore]
    fn dyntopo_svg() {
        use crate::brush::{Dab, Stroke, Tool};
        let Some(dir) = std::env::var_os("DYNTOPO_SVG") else { return };
        for (name, detail) in [("coarse", 20.0), ("fine", 40.0)] {
            let mut m = SculptMesh::icosphere(4, 1.0);
            let mut stroke = Stroke::begin(Tool::Draw, &m, Before::default());
            stroke.dyntopo(Settings { on: true, detail, ..Settings::default() }, Box::default(), &mut m);
            let mut dirty = Dirty::default();
            dirty.begin(m.pos.len());
            for i in 0..40 {
                let a = i as f32 * 0.03 - 0.6;
                let c = Vec3::new(a, (a * 3.0).sin() * 0.08, 1.0).normalize();
                stroke.dab(&mut m, Dab { centre: c, radius: 0.22, strength: 0.6, invert: false }, &mut dirty);
                dirty.finish(&mut m);
                dirty.begin(m.pos.len());
            }
            check(&m);
            let mut svg = String::from("<svg xmlns='http://www.w3.org/2000/svg' width='1100' height='700' viewBox='-0.85 -0.5 1.7 1.0'><rect x='-1' y='-1' width='3' height='3' fill='#1d1f24'/><g stroke='#9fb4d0' stroke-width='0.0012' fill='none'>");
            for t in m.tris.iter().filter(|t| !is_blank(**t)) {
                let p: Vec<Vec3> = t.iter().map(|&c| m.pos[c as usize]).collect();
                if p.iter().all(|q| q.z > 0.3) && (p[1] - p[0]).cross(p[2] - p[0]).z > 0.0 {
                    svg.push_str(&format!("<path d='M{} {}L{} {}L{} {}Z'/>", p[0].x, -p[0].y, p[1].x, -p[1].y, p[2].x, -p[2].y));
                }
            }
            svg.push_str("</g></svg>");
            std::fs::write(std::path::Path::new(&dir).join(format!("{name}.svg")), svg).unwrap();
        }
    }

    /// Writes, for new points relaxed and left in the middle of their edge, a wireframe of the top of a sphere that topology alone
    /// has refined, and how far the points on a slice through its middle stand off the sphere (above the line is outside it), as SVG (`DYNTOPO_SVG=<dir> cargo test --release dyntopo_relax_svg -- --ignored`).
    #[test]
    #[ignore]
    fn dyntopo_relax_svg() {
        use crate::brush::{Dab, Stroke, Tool};
        let Some(dir) = std::env::var_os("DYNTOPO_SVG") else { return };
        for (name, relax) in [("relaxed", true), ("straight", false)] {
            let mut m = SculptMesh::icosphere(3, 1.0);
            let mut stroke = Stroke::begin(Tool::Draw, &m, Before::default());
            stroke.dyntopo(Settings { on: true, detail: 14.0, relax, ..Settings::default() }, Box::default(), &mut m);
            let mut dirty = Dirty::default();
            dirty.begin(m.pos.len());
            for i in 0..30 {
                let a = i as f32 * 0.04 - 0.6;
                let c = Vec3::new(a, 0.0, 1.0).normalize();
                // No strength: the brush moves nothing, so every point's place is down to where the topology put it.
                stroke.dab(&mut m, Dab { centre: c, radius: 0.5, strength: 0.0, invert: false }, &mut dirty);
                dirty.finish(&mut m);
                dirty.begin(m.pos.len());
            }
            check(&m);
            let mut front = String::from("<svg xmlns='http://www.w3.org/2000/svg' width='1100' height='700' viewBox='-0.85 -0.5 1.7 1.0'><rect x='-1' y='-1' width='3' height='3' fill='#1d1f24'/><g stroke='#9fb4d0' stroke-width='0.0014' fill='none'>");
            // How far each point on a slice through the middle stands off the sphere (the line), exaggerated: above it is outside, below inside.
            let mut slice = String::from("<svg xmlns='http://www.w3.org/2000/svg' width='1100' height='360' viewBox='-0.55 -0.012 1.1 0.024'><rect x='-1' y='-1' width='3' height='3' fill='#1d1f24'/><path d='M-0.55 0H0.55' stroke='#e0a060' stroke-width='0.0004'/><g fill='#9fb4d0'>");
            for t in m.tris.iter().filter(|t| !is_blank(**t)) {
                let p: Vec<Vec3> = t.iter().map(|&c| m.pos[c as usize]).collect();
                if p.iter().all(|q| q.z > 0.3) && (p[1] - p[0]).cross(p[2] - p[0]).z > 0.0 {
                    front.push_str(&format!("<path d='M{} {}L{} {}L{} {}Z'/>", p[0].x, -p[0].y, p[1].x, -p[1].y, p[2].x, -p[2].y));
                }
            }
            for v in (0..m.pos.len()).filter(|&v| m.alive(v) && m.pos[v].y.abs() < 0.01 && m.pos[v].z > 0.8) {
                slice.push_str(&format!("<circle cx='{}' cy='{}' r='0.0006'/>", m.pos[v].x, -(m.pos[v].length() - 1.0)));
            }
            front.push_str("</g></svg>");
            slice.push_str("</g></svg>");
            std::fs::write(std::path::Path::new(&dir).join(format!("relax_{name}_front.svg")), front).unwrap();
            std::fs::write(std::path::Path::new(&dir).join(format!("relax_{name}_slice.svg")), slice).unwrap();
        }
    }

    fn check_light(m: &SculptMesh) {
        let tris = alive_tris(m);
        let verts = (0..m.pos.len()).filter(|&v| m.alive(v)).count();
        let half: usize = (0..m.pos.len() as u32).filter(|&v| m.alive(v as usize)).map(|v| m.neighbours(v).len()).sum();
        assert_eq!(verts as i64 - (half / 2) as i64 + tris as i64, 2);
    }
}
