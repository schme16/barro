//! The mesh being sculpted, kept in spatial pages.
//!
//! Vertices are sorted by a median split of space, so vertices that sit close together on the
//! model sit close together in memory. A run of `PAGE` vertices is one page, with its own
//! bounding box. A brush dab asks which pages its sphere reaches and only looks inside those;
//! afterwards only the pages it changed go to the GPU. Triangles are sorted the same way and
//! paged for picking. This is Umber's tile lesson (work and upload only where the stroke
//! reached) applied to a mesh.

use std::collections::HashMap;
use std::sync::Arc;

use glam::Vec3;
use rayon::prelude::*;

/// Vertices per page: the unit of brush lookup, normal refresh and GPU upload.
pub const PAGE: usize = 1024;
/// Triangles per picking page.
pub const TRI_PAGE: usize = 512;

// How many items a job needs before it goes to the thread pool. A stroke's first frame finds the
// pool asleep, and waking it costs more than a small job (and on a busy machine a worker that's
// slow to wake holds the whole frame up: 40 to 50 ms at 1.3 million triangles), so smaller jobs
// run on the calling thread.
pub const DAB_PAR: usize = 48;
const RAY_PAR: usize = 16;
const NORMALS_PAR: usize = 32768;
const REFIT_PAR: usize = 256;

/// `f` over `items`, on the pool only when there are `min` of them or more.
pub fn par_collect<T: Sync, R: Send>(items: &[T], min: usize, f: impl Fn(&T) -> R + Sync + Send) -> Vec<R> {
    if items.len() < min { items.iter().map(f).collect() } else { items.par_iter().map(f).collect() }
}

#[derive(Clone, Copy, Debug)]
pub struct Bounds {
    pub min: Vec3,
    pub max: Vec3,
}

impl Bounds {
    pub const EMPTY: Bounds = Bounds { min: Vec3::splat(f32::MAX), max: Vec3::splat(f32::MIN) };

    pub fn of(points: impl Iterator<Item = Vec3>) -> Bounds {
        points.fold(Bounds::EMPTY, |b, p| Bounds { min: b.min.min(p), max: b.max.max(p) })
    }

    /// Whether a sphere touches the box.
    pub fn touches_sphere(&self, c: Vec3, r: f32) -> bool {
        let nearest = c.clamp(self.min, self.max);
        nearest.distance_squared(c) <= r * r
    }

    /// Where a ray enters the box, if it does before `far`.
    pub fn ray_entry(&self, origin: Vec3, inv_dir: Vec3, far: f32) -> Option<f32> {
        let t1 = (self.min - origin) * inv_dir;
        let t2 = (self.max - origin) * inv_dir;
        let near = t1.min(t2).max_element().max(0.0);
        let exit = t1.max(t2).min_element();
        (near <= exit && near < far).then_some(near)
    }

    pub fn centre(&self) -> Vec3 {
        (self.min + self.max) * 0.5
    }

    pub fn radius(&self) -> f32 {
        (self.max - self.min).length() * 0.5
    }
}

/// Whether a triangle has a corner twice. Those are the empty slots dynamic topology leaves
/// behind: they cover nothing, belong to nobody and are skipped everywhere.
#[inline]
pub fn is_blank(t: [u32; 3]) -> bool {
    t[0] == t[1] || t[1] == t[2] || t[0] == t[2]
}

/// A vertex's row after dynamic topology changed it, held outside the compressed rows.
#[derive(Clone, Default)]
struct Row {
    tris: Vec<u32>,
    nbrs: Vec<u32>,
}

/// The rows dynamic topology has changed or added: `slot[v]` is where vertex `v`'s row is kept, or `NONE` while the compressed rows still hold it.
#[derive(Clone, Default)]
struct Patch {
    slot: Vec<u32>,
    rows: Vec<Row>,
}

const NONE: u32 = u32::MAX;

static REJECTED_PAGES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How many page numbers the model has refused since the app began (a read from the card that named a page the model doesn't have). The bench fails when it isn't nought.
pub fn rejected_pages() -> usize {
    REJECTED_PAGES.load(std::sync::atomic::Ordering::Relaxed)
}

/// Counts `n` refused page numbers and says where from, once per call (`what` names the caller, `detail` is what it was handed).
pub fn reject_pages(what: &str, n: usize, detail: &str) {
    REJECTED_PAGES.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
    log::error!("REJECTED PAGES in {what}: {n} refused ({detail})");
}

/// Which triangles use each vertex, and which vertices each is joined to, as compressed rows.
/// Dynamic topology patches single rows (see `Patch`) instead of rebuilding them, and a vertex
/// with no triangle is an empty slot, free to be used again.
#[derive(Clone)]
pub struct Adjacency {
    /// Per vertex, the triangles that use it (`vt_start[v]..vt_start[v + 1]` in `vt`).
    vt_start: Vec<u32>,
    vt: Vec<u32>,
    /// Per vertex, the vertices joined to it by an edge.
    vn_start: Vec<u32>,
    vn: Vec<u32>,
    /// How many vertices there are now (the compressed rows hold the first `vt_start.len() - 1`).
    n: usize,
    patch: Option<Box<Patch>>,
}

impl Adjacency {
    pub fn build(tris: &[[u32; 3]], n: usize) -> Adjacency {
        // Vertex to triangles, as compressed rows.
        let mut vt_start = vec![0u32; n + 1];
        for &t in tris.iter().filter(|t| !is_blank(**t)) {
            for v in t {
                vt_start[v as usize + 1] += 1;
            }
        }
        for i in 0..n {
            vt_start[i + 1] += vt_start[i];
        }
        let mut fill = vt_start.clone();
        let mut vt = vec![0u32; vt_start[n] as usize];
        for (ti, &t) in tris.iter().enumerate().filter(|(_, t)| !is_blank(**t)) {
            for v in t {
                vt[fill[v as usize] as usize] = ti as u32;
                fill[v as usize] += 1;
            }
        }

        // Vertex to neighbours: the other corners of its triangles, without repeats.
        let rows: Vec<Vec<u32>> = (0..n)
            .into_par_iter()
            .map(|v| {
                let mut row: Vec<u32> = Vec::with_capacity(8);
                for &ti in &vt[vt_start[v] as usize..vt_start[v + 1] as usize] {
                    for &o in &tris[ti as usize] {
                        if o as usize != v && !row.contains(&o) {
                            row.push(o);
                        }
                    }
                }
                row
            })
            .collect();
        let mut vn_start = Vec::with_capacity(n + 1);
        let mut vn = Vec::with_capacity(n * 6);
        vn_start.push(0);
        for row in rows {
            vn.extend_from_slice(&row);
            vn_start.push(vn.len() as u32);
        }
        Adjacency { vt_start, vt, vn_start, vn, n, patch: None }
    }

    /// The rows as they were made, for the card to hold a copy of (`gpubrush.rs`): where each vertex's triangles begin, the triangles, where
    /// each vertex's neighbours begin, and the neighbours. None once dynamic topology has patched a row.
    pub fn rows(&self) -> Option<[&[u32]; 4]> {
        self.patch.is_none().then(|| [&self.vt_start[..], &self.vt[..], &self.vn_start[..], &self.vn[..]])
    }

    /// Where `v`'s changed row is kept, if it has one.
    #[inline]
    fn patched(&self, v: u32) -> Option<&Row> {
        let p = self.patch.as_ref()?;
        match p.slot.get(v as usize) {
            Some(&s) if s != NONE => Some(&p.rows[s as usize]),
            _ => None,
        }
    }

    /// Whether `v` is in the compressed rows (a vertex made since isn't).
    #[inline]
    fn compressed(&self, v: u32) -> bool {
        (v as usize) < self.vt_start.len() - 1
    }

    pub fn neighbours(&self, v: u32) -> &[u32] {
        if let Some(r) = self.patched(v) {
            return &r.nbrs;
        }
        if !self.compressed(v) {
            return &[];
        }
        &self.vn[self.vn_start[v as usize] as usize..self.vn_start[v as usize + 1] as usize]
    }

    pub fn tris_of(&self, v: u32) -> &[u32] {
        if let Some(r) = self.patched(v) {
            return &r.tris;
        }
        if !self.compressed(v) {
            return &[];
        }
        &self.vt[self.vt_start[v as usize] as usize..self.vt_start[v as usize + 1] as usize]
    }

    /// Whether a triangle uses `v`. A vertex none uses is an empty slot.
    #[inline]
    pub fn alive(&self, v: u32) -> bool {
        !self.tris_of(v).is_empty()
    }

    /// Room for `n` vertices (never fewer than it has). The new ones have no triangles.
    pub fn grow(&mut self, n: usize) {
        if n > self.n {
            self.n = n;
            if let Some(p) = &mut self.patch {
                p.slot.resize(n, NONE);
            }
        }
    }

    /// `v`'s row, made a changed one if it isn't yet (a copy of the compressed row it was).
    fn row_mut(&mut self, v: u32) -> &mut Row {
        let n = self.n;
        if self.patch.as_ref().is_none_or(|p| p.slot.len() != n) {
            let p = self.patch.get_or_insert_with(Default::default);
            p.slot.resize(n, NONE);
        }
        let have = self.patch.as_ref().unwrap().slot[v as usize];
        if have == NONE {
            let row = Row { tris: self.tris_of(v).to_vec(), nbrs: self.neighbours(v).to_vec() };
            let p = self.patch.as_mut().unwrap();
            p.rows.push(row);
            p.slot[v as usize] = p.rows.len() as u32 - 1;
        }
        let p = self.patch.as_mut().unwrap();
        &mut p.rows[p.slot[v as usize] as usize]
    }

    /// Triangle slot `slot` changes from `old` to `new`: the vertices' lists of triangles follow. The
    /// neighbour lists of the corners are made again by `rebuild_nbrs`, once a batch is done.
    pub fn set_tri(&mut self, slot: u32, old: [u32; 3], new: [u32; 3]) {
        if !is_blank(old) {
            for v in old {
                let r = self.row_mut(v);
                if let Some(i) = r.tris.iter().position(|&t| t == slot) {
                    r.tris.swap_remove(i);
                }
            }
        }
        if !is_blank(new) {
            for v in new {
                self.row_mut(v).tris.push(slot);
            }
        }
    }

    /// Makes `v`'s neighbours again from its triangles.
    pub fn rebuild_nbrs(&mut self, tris: &[[u32; 3]], v: u32) {
        let mut row: Vec<u32> = Vec::with_capacity(8);
        for &ti in self.tris_of(v) {
            for &o in &tris[ti as usize] {
                if o != v && !row.contains(&o) {
                    row.push(o);
                }
            }
        }
        self.row_mut(v).nbrs = row;
    }

    /// How many vertices have a row kept apart (the bench and the tests look at it).
    #[allow(dead_code)]
    pub fn patched_rows(&self) -> usize {
        self.patch.as_ref().map_or(0, |p| p.rows.len())
    }
}

pub struct SculptMesh {
    pub pos: Vec<Vec3>,
    pub nrm: Vec<Vec3>,
    /// Shared, not copied, so a save can hand the same triangles to its worker (they don't change while you sculpt).
    pub tris: Arc<Vec<[u32; 3]>>,
    /// Who touches whom, shared (it never changes while you sculpt, so a worker can hold it too).
    pub adj: Arc<Adjacency>,
    pub pages: Vec<Bounds>,
    pub tri_pages: Vec<Bounds>,
    /// What's protected from the brushes (see `mask.rs`).
    pub mask: crate::mask::Mask,
    /// The colour painted on each point (see `colour.rs`), nothing until the first paint.
    pub colour: crate::colour::Colour,
    /// Which triangles are hidden: out of the view, picking and the brushes' reach (see `hide.rs`).
    pub hide: crate::hide::Hidden,
    /// Whether dynamic topology has been at this mesh: its triangle slots then include blank ones a stroke can fill, so the card keeps its
    /// list of triangles slot for slot (hidden ones blanked) instead of packed to what's shown, and a stroke can send just the slots it wrote.
    pub slack: bool,
    /// Extra values on each point that follow it through dynamic topology (a colour, say; see `layers.rs`).
    pub layers: crate::layers::Layers,
    /// Which set each triangle is in, for painting, hiding and masking by parts (see `faceset.rs`).
    pub sets: crate::faceset::FaceSets,
    /// The subdivision levels this mesh is one of, with the detail of the ones above it (see
    /// `multires.rs`). Nothing until the model is first subdivided; a remesh leaves it empty.
    pub multi: Option<Arc<crate::multires::Multires>>,
    /// A temporary tint for each point (a print check's, see `printcheck.rs`), shown in place of the face sets' while it's there. It never
    /// goes into a save or a history step, and it's by point number, so anything that changes the points leaves it behind.
    pub heat: Option<Arc<Vec<u8>>>,
    /// The maps and UVs of a model painted somewhere else, laid on the triangles it was made for (see `skin.rs` and [`SculptMesh::skin`]).
    pub skin: Option<Arc<crate::skin::Skin>>,
    /// Which triangles are the two halves of a quad (see `retopo::Quads`): a quad retopology's result, kept while the model keeps the triangles it was made
    /// with. The wireframe draws it as quads, an `.obj` is written with them, and a project keeps it. Nothing for a model that was never retopologised.
    pub quads: Option<crate::retopo::Quads>,
    /// Lines drawn on the clay, by point number (see `lines.rs`): guides for the quad retopology and seams for the bake export. Shared, so a save and an undo step hold them without copying.
    pub lines: Arc<Vec<crate::lines::Line>>,
}

impl SculptMesh {
    /// The pairing of the triangles into quads, if there is one and it is still of the triangles the model has (see `retopo::Quads::holds`).
    pub fn quad_pairing(&self) -> Option<&Arc<Vec<u32>>> {
        self.quads.as_ref().filter(|q| q.holds(&self.tris)).map(|q| &q.pair)
    }

    /// Lets go of a pairing the triangles have left behind, or points one that still holds at the model's list (so the next check is a pointer's).
    /// Returns whether there is one left.
    pub fn settle_quads(&mut self) -> bool {
        match self.quads.as_mut() {
            Some(q) if q.holds(&self.tris) => {
                q.follow(&self.tris);
                true
            }
            Some(_) => {
                self.quads = None;
                false
            }
            None => false,
        }
    }

    /// What the card is told for a point's tint: the check's if one is showing, otherwise the face set's.
    #[inline]
    pub fn tint_slot(&self, v: usize) -> u8 {
        match &self.heat {
            Some(h) => h.get(v).copied().unwrap_or(0),
            None => self.sets.slot(v),
        }
    }

    /// A sphere of even triangles: an icosahedron split `level` times (20 * 4^level triangles,
    /// so 7 is about 330 thousand and 8 about 1.3 million).
    pub fn icosphere(level: u32, radius: f32) -> SculptMesh {
        let t = (1.0 + 5f32.sqrt()) / 2.0;
        let mut pos: Vec<Vec3> = [
            [-1.0, t, 0.0], [1.0, t, 0.0], [-1.0, -t, 0.0], [1.0, -t, 0.0],
            [0.0, -1.0, t], [0.0, 1.0, t], [0.0, -1.0, -t], [0.0, 1.0, -t],
            [t, 0.0, -1.0], [t, 0.0, 1.0], [-t, 0.0, -1.0], [-t, 0.0, 1.0],
        ]
        .iter()
        .map(|p| Vec3::from_array(*p).normalize())
        .collect();
        let mut tris: Vec<[u32; 3]> = vec![
            [0, 11, 5], [0, 5, 1], [0, 1, 7], [0, 7, 10], [0, 10, 11],
            [1, 5, 9], [5, 11, 4], [11, 10, 2], [10, 7, 6], [7, 1, 8],
            [3, 9, 4], [3, 4, 2], [3, 2, 6], [3, 6, 8], [3, 8, 9],
            [4, 9, 5], [2, 4, 11], [6, 2, 10], [8, 6, 7], [9, 8, 1],
        ];
        for _ in 0..level {
            let mut mids: HashMap<(u32, u32), u32> = HashMap::with_capacity(tris.len() * 3 / 2);
            let mut mid = |a: u32, b: u32, pos: &mut Vec<Vec3>| {
                let key = (a.min(b), a.max(b));
                *mids.entry(key).or_insert_with(|| {
                    pos.push(((pos[a as usize] + pos[b as usize]) * 0.5).normalize());
                    pos.len() as u32 - 1
                })
            };
            let mut next = Vec::with_capacity(tris.len() * 4);
            for &[a, b, c] in &tris {
                let ab = mid(a, b, &mut pos);
                let bc = mid(b, c, &mut pos);
                let ca = mid(c, a, &mut pos);
                next.extend_from_slice(&[[a, ab, ca], [b, bc, ab], [c, ca, bc], [ab, bc, ca]]);
            }
            tris = next;
        }
        for p in &mut pos {
            *p *= radius;
        }
        SculptMesh::new(pos, tris)
    }

    /// Takes any triangle mesh: sorts it into pages and builds what the brushes need.
    pub fn new(pos: Vec<Vec3>, tris: Vec<[u32; 3]>) -> SculptMesh {
        let (pos, tris) = spatial_sort(pos, tris);
        SculptMesh::from_paged(pos, tris)
    }

    /// The same, and which triangle of `tris` each triangle of the mesh is (`from[k]` is the old number of the new triangle `k`), for what goes by triangle (a painting's UVs).
    pub fn new_tracked(pos: Vec<Vec3>, tris: Vec<[u32; 3]>) -> (SculptMesh, Vec<u32>) {
        let order = paged_order(&pos);
        let mut remap = vec![0u32; pos.len()];
        for (new, &old) in order.iter().enumerate() {
            remap[old as usize] = new as u32;
        }
        let sorted: Vec<Vec3> = order.iter().map(|&old| pos[old as usize]).collect();
        let moved: Vec<[u32; 3]> = tris.into_par_iter().map(|t| t.map(|v| remap[v as usize])).collect();
        let mut from: Vec<u32> = (0..moved.len() as u32).collect();
        from.par_sort_unstable_by_key(|&k| {
            let t = moved[k as usize];
            (t[0].min(t[1]).min(t[2]), k)
        });
        let tris = from.par_iter().map(|&k| moved[k as usize]).collect();
        (SculptMesh::from_paged(sorted, tris), from)
    }

    /// The skin, if the mesh still has the triangles it was made for: a stroke only moves points, so it stays, and anything that makes new triangles
    /// (a remesh, a decimate, dynamic topology, a level, a cut) leaves it with nothing to lay on, and it isn't shown.
    pub fn skin(&self) -> Option<&Arc<crate::skin::Skin>> {
        self.skin.as_ref().filter(|s| Arc::ptr_eq(&s.tris, &self.tris))
    }

    /// Takes a mesh that is already in page order (a saved `.barro`, which stores the vertices
    /// as they sit in memory, so per-vertex layers saved beside them still line up). Builds the
    /// adjacency, page bounds and normals without sorting again. Every index must be in range.
    pub fn from_paged(pos: Vec<Vec3>, tris: Vec<[u32; 3]>) -> SculptMesh {
        SculptMesh::from_shared(pos, Arc::new(tris))
    }

    /// The same, for triangles that are already shared (the levels of a multiresolution model hand the same list round).
    pub fn from_shared(pos: Vec<Vec3>, tris: Arc<Vec<[u32; 3]>>) -> SculptMesh {
        let n = pos.len();
        let adj = Arc::new(Adjacency::build(&tris, n));
        let mut mesh = SculptMesh {
            nrm: vec![Vec3::Y; n],
            pos,
            tris,
            adj,
            pages: Vec::new(),
            tri_pages: Vec::new(),
            mask: Default::default(),
            colour: Default::default(),
            hide: Default::default(),
            slack: false,
            layers: Default::default(),
            sets: Default::default(),
            multi: None,
            heat: None,
            lines: Arc::default(),
            skin: None,
            quads: None,
        };
        let (pages, tri_pages) = {
            let m = &mesh;
            let pages: Vec<Bounds> = (0..n.div_ceil(PAGE)).into_par_iter().map(|p| m.page_bounds(p)).collect();
            let tri_pages: Vec<Bounds> = (0..m.tris.len().div_ceil(TRI_PAGE)).into_par_iter().map(|p| m.tri_page_bounds(p)).collect();
            (pages, tri_pages)
        };
        mesh.pages = pages;
        mesh.tri_pages = tri_pages;
        let all: Vec<u32> = (0..n as u32).collect();
        mesh.refresh_normals(&all);
        mesh
    }

    /// Takes new places for every point (a level stepped to, with its detail put back): refits every
    /// page and refreshes every normal. A worker's job on a dense mesh.
    pub fn set_positions(&mut self, pos: Vec<Vec3>) {
        assert_eq!(pos.len(), self.pos.len());
        self.pos = pos;
        let this = &*self;
        let pages: Vec<Bounds> = (0..this.pos.len().div_ceil(PAGE)).into_par_iter().map(|p| this.page_bounds(p)).collect();
        let tri_pages: Vec<Bounds> = (0..this.tris.len().div_ceil(TRI_PAGE)).into_par_iter().map(|p| this.tri_page_bounds(p)).collect();
        self.pages = pages;
        self.tri_pages = tri_pages;
        let all: Vec<u32> = (0..self.pos.len() as u32).collect();
        self.refresh_normals(&all);
    }

    /// The radius of the sphere round `centre` that just holds every point. A pass over all of them (a page a core),
    /// so ask when something has changed, not every frame. Tighter than half the box's diagonal, which a round model
    /// overshoots by two thirds.
    pub fn fit_radius(&self, centre: Vec3) -> f32 {
        use rayon::prelude::*;
        self.pos.par_chunks(PAGE).map(|c| c.iter().map(|p| (*p - centre).length_squared()).fold(0.0, f32::max)).reduce(|| 0.0, f32::max).sqrt()
    }

    pub fn bounds(&self) -> Bounds {
        self.pages.iter().fold(Bounds::EMPTY, |b, p| Bounds { min: b.min.min(p.min), max: b.max.max(p.max) })
    }

    pub fn neighbours(&self, v: u32) -> &[u32] {
        self.adj.neighbours(v)
    }

    pub fn tris_of(&self, v: u32) -> &[u32] {
        self.adj.tris_of(v)
    }

    pub fn page_range(&self, page: usize) -> std::ops::Range<usize> {
        page * PAGE..((page + 1) * PAGE).min(self.pos.len())
    }

    /// The box round a page's vertices. An empty slot (no triangle uses it) isn't in it, so the places dynamic topology left behind don't stretch a page.
    fn page_bounds(&self, page: usize) -> Bounds {
        let r = self.page_range(page);
        Bounds::of(r.filter(|&v| self.adj.alive(v as u32)).map(|v| self.pos[v]))
    }

    fn tri_page_bounds(&self, page: usize) -> Bounds {
        let r = page * TRI_PAGE..((page + 1) * TRI_PAGE).min(self.tris.len());
        Bounds::of(self.tris[r].iter().filter(|t| !is_blank(**t)).flat_map(|t| t.iter().map(|&v| self.pos[v as usize])))
    }

    /// Whether a triangle uses vertex `v` (an empty slot is left by dynamic topology and is skipped by the brushes).
    #[inline]
    pub fn alive(&self, v: usize) -> bool {
        self.adj.alive(v as u32)
    }

    /// Writes triangle slots through an xor (an undo or redo of dynamic topology): each slot's corners change by `xor`, and the vertices' lists
    /// of triangles, neighbours and normals follow. The vertices and slots are noted in `dirty`.
    pub fn flip_tris(&mut self, slots: &[u32], xor: &[[u32; 3]], dirty: &mut crate::brush::Dirty) {
        let need = slots.iter().max().map_or(0, |&s| s as usize + 1);
        while self.tris.len() < need {
            self.grow_tri_page();
        }
        let mut touched: Vec<u32> = Vec::with_capacity(slots.len() * 6);
        let tris = Arc::make_mut(&mut self.tris);
        let adj = Arc::make_mut(&mut self.adj);
        for (&s, x) in slots.iter().zip(xor) {
            let old = tris[s as usize];
            let new = [old[0] ^ x[0], old[1] ^ x[1], old[2] ^ x[2]];
            tris[s as usize] = new;
            adj.set_tri(s, old, new);
            touched.extend(old.into_iter().chain(new));
            dirty.note_tri(s);
        }
        touched.sort_unstable();
        touched.dedup();
        for &v in &touched {
            adj.rebuild_nbrs(tris, v);
            dirty.note(v);
            if self.sets.any() {
                self.sets.refresh(v as usize, adj);
            }
        }
    }

    /// Fills the last pages out to their full size with empty slots (the last page of a model is usually part full), so dynamic topology
    /// can use the room. The number of pages doesn't change.
    pub fn pad_pages(&mut self) {
        let n = self.pos.len().next_multiple_of(PAGE);
        if n > self.pos.len() {
            self.pos.resize(n, Vec3::ZERO);
            self.nrm.resize(n, Vec3::Y);
            self.mask.grow(n);
            self.colour.grow(n);
            self.layers.grow(n);
            Arc::make_mut(&mut self.adj).grow(n);
        }
        let t = self.tris.len().next_multiple_of(TRI_PAGE);
        if t > self.tris.len() {
            Arc::make_mut(&mut self.tris).resize(t, [0, 0, 0]);
        }
        self.sets.grow(self.tris.len(), self.pos.len());
        self.hide.grow(self.tris.len());
    }

    /// Room kept ready for `n` more pages of each, so the first page a stroke adds doesn't copy every point to make space (the lists
    /// grow by doubling after that). Nothing is added to the mesh itself.
    pub fn reserve_pages(&mut self, n: usize) {
        self.pos.reserve(n * PAGE);
        self.nrm.reserve(n * PAGE);
        if let Some(t) = Arc::get_mut(&mut self.tris) {
            t.reserve(n * TRI_PAGE);
        }
        self.mask.reserve(n * PAGE);
        self.colour.reserve(n * PAGE);
        self.sets.reserve(n * TRI_PAGE, n * PAGE);
    }

    /// One more page of empty vertex slots, at the end: room for dynamic topology to put new vertices near where it works. Returns its number.
    pub fn grow_page(&mut self) -> usize {
        let n = self.pos.len() + PAGE;
        self.pos.resize(n, Vec3::ZERO);
        self.nrm.resize(n, Vec3::Y);
        self.mask.grow(n);
        self.colour.grow(n);
        self.layers.grow(n);
        self.sets.grow(self.tris.len(), n);
        Arc::make_mut(&mut self.adj).grow(n);
        self.pages.push(Bounds::EMPTY);
        self.pages.len() - 1
    }

    /// One more page of empty triangle slots, at the end. Returns its number.
    pub fn grow_tri_page(&mut self) -> usize {
        let n = self.tris.len() + TRI_PAGE;
        Arc::make_mut(&mut self.tris).resize(n, [0, 0, 0]);
        self.sets.grow(n, self.pos.len());
        self.hide.grow(n);
        self.tri_pages.push(Bounds::EMPTY);
        self.tri_pages.len() - 1
    }

    /// Recomputes the normals of these vertices from the triangles round them (area weighted).
    pub fn refresh_normals(&mut self, verts: &[u32]) {
        let fresh = par_collect(verts, NORMALS_PAR, |&v| {
            let mut sum = Vec3::ZERO;
            for &ti in self.tris_of(v) {
                let [a, b, c] = self.tris[ti as usize].map(|i| self.pos[i as usize]);
                sum += (b - a).cross(c - a);
            }
            sum.normalize_or(Vec3::Y)
        });
        for (&v, n) in verts.iter().zip(fresh) {
            self.nrm[v as usize] = n;
        }
    }

    /// The normal the card and the ray tracer shade point `v` with: [`SculptMesh::nrm`] (the average of its faces, which the brushes work from), unless the
    /// point sits on a crease the smooth angle keeps sharp, when it is the normal of one side of it (`smooth.rs`). `lim` is `Limits::now()`.
    pub fn shading_normal(&self, v: usize, lim: Option<crate::smooth::Limits>) -> Vec3 {
        let Some(lim) = lim else { return self.nrm[v] };
        let faces = self.tris_of(v as u32).iter().map(|&ti| {
            let t = self.tris[ti as usize];
            let [a, b, c] = t.map(|i| self.pos[i as usize]);
            ((b - a).cross(c - a), t)
        });
        crate::smooth::point_normal(v as u32, faces, lim)
    }

    /// Refits the bounds of the pages whose vertices moved, and the picking pages of their
    /// triangles.
    pub fn refit(&mut self, pages: &[usize], moved: &[u32]) {
        // A page number the model doesn't have (a bad read back from the card) is refused and counted, never indexed: a crash loses the sculpt.
        let pages = self.keep_real_pages(pages, "refit");
        let pages = &pages[..];
        for &p in pages {
            self.pages[p] = self.page_bounds(p);
        }
        // Which picking pages the moved points' triangles are in: a flag for each (a sort of hundreds of thousands of numbers took longer than the rest of the refit).
        let n = self.tri_pages.len();
        let marks = {
            let this = &*self;
            par_collect(&moved.chunks(16384).collect::<Vec<_>>(), 1, |chunk| {
                let mut mark = vec![false; n];
                for &v in chunk.iter().filter(|&&v| (v as usize) < this.pos.len()) {
                    for &t in this.tris_of(v) {
                        if let Some(m) = mark.get_mut(t as usize / TRI_PAGE) {
                            *m = true;
                        }
                    }
                }
                mark
            })
        };
        let tri_pages: Vec<usize> = (0..n).filter(|&p| marks.iter().any(|m| m[p])).collect();
        let fresh = par_collect(&tri_pages, REFIT_PAR, |&p| (p, self.tri_page_bounds(p)));
        for (p, b) in fresh {
            self.tri_pages[p] = b;
        }
    }

    /// Refits the bounds of these pages and these picking pages (both listed ahead of time, as a pose does), on every core.
    pub fn refit_listed(&mut self, pages: &[usize], tri_pages: &[usize]) {
        let pages = &self.keep_real_pages(pages, "refit_listed")[..];
        let tri_pages: Vec<usize> = tri_pages.iter().copied().filter(|&p| p < self.tri_pages.len()).collect();
        let fresh = par_collect(pages, REFIT_PAR, |&p| (p, self.page_bounds(p)));
        for (p, b) in fresh {
            self.pages[p] = b;
        }
        let fresh = par_collect(&tri_pages, REFIT_PAR, |&p| (p, self.tri_page_bounds(p)));
        for (p, b) in fresh {
            self.tri_pages[p] = b;
        }
    }

    /// The pages of this list that the model has. The ones it doesn't are logged and counted (see [`rejected_pages`]), and left out.
    fn keep_real_pages(&self, pages: &[usize], what: &str) -> Vec<usize> {
        let n = self.pages.len();
        if pages.iter().all(|&p| p < n) {
            return pages.to_vec();
        }
        let bad: Vec<usize> = pages.iter().copied().filter(|&p| p >= n).collect();
        reject_pages(what, bad.len(), &format!("pages {bad:?} of {n}"));
        pages.iter().copied().filter(|&p| p < n).collect()
    }

    /// The nearest hit along a ray: distance and triangle. Hidden triangles aren't there.
    pub fn raycast(&self, origin: Vec3, dir: Vec3) -> Option<(f32, u32)> {
        let inv = dir.recip();
        let hidden = self.hide.any();
        // Which pages the ray touches is a few thousand box tests: quicker here than waking the pool.
        let hit: Vec<usize> = self.tri_pages.iter().enumerate().filter(|(_, b)| b.ray_entry(origin, inv, f32::MAX).is_some()).map(|(p, _)| p).collect();
        par_collect(&hit, RAY_PAR, |&p| {
            let r = p * TRI_PAGE..((p + 1) * TRI_PAGE).min(self.tris.len());
            let mut best: Option<(f32, u32)> = None;
            for ti in r {
                if hidden && self.hide.tri(ti) {
                    continue;
                }
                let [a, b, c] = self.tris[ti].map(|i| self.pos[i as usize]);
                if let Some(t) = ray_triangle(origin, dir, a, b, c)
                    && best.is_none_or(|(bt, _)| t < bt)
                {
                    best = Some((t, ti as u32));
                }
            }
            best
        })
        .into_iter()
        .flatten()
        .min_by(|a, b| a.0.total_cmp(&b.0))
    }

    /// The pages a sphere reaches.
    pub fn pages_near(&self, c: Vec3, r: f32) -> Vec<usize> {
        self.pages.iter().enumerate().filter(|(_, b)| b.touches_sphere(c, r)).map(|(i, _)| i).collect()
    }
}

/// Möller-Trumbore, both faces: the distance along the ray, if it hits.
fn ray_triangle(o: Vec3, d: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let e1 = b - a;
    let e2 = c - a;
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = o - a;
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = d.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv;
    (t > 0.0).then_some(t)
}

/// Splits the vertices in two at the median of their longest side, again and again, until each
/// part is one page, and numbers them in that order. Triangles follow, ordered by their lowest
/// vertex, so both come in tight spatial runs. (A Z-order curve was tried first: its runs jump
/// between octants, and pages came out twice as big.)
fn spatial_sort(pos: Vec<Vec3>, tris: Vec<[u32; 3]>) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let order = paged_order(&pos);
    let mut remap = vec![0u32; pos.len()];
    for (new, &old) in order.iter().enumerate() {
        remap[old as usize] = new as u32;
    }
    let sorted: Vec<Vec3> = order.iter().map(|&old| pos[old as usize]).collect();
    (sorted, renumbered(tris, &remap))
}

/// The page order of a set of points: `order[new]` is the point that goes there (see `spatial_sort`).
pub fn paged_order(pos: &[Vec3]) -> Vec<u32> {
    fn split(idx: &mut [u32], pos: &[Vec3]) {
        if idx.len() <= PAGE {
            return;
        }
        let b = Bounds::of(idx.iter().map(|&i| pos[i as usize]));
        let ext = b.max - b.min;
        let axis = if ext.x >= ext.y && ext.x >= ext.z { 0 } else if ext.y >= ext.z { 1 } else { 2 };
        // The cut lands on a page boundary, so every page but the last is full.
        let mid = (idx.len() / 2).div_ceil(PAGE) * PAGE;
        let mid = mid.min(idx.len() - 1);
        idx.select_nth_unstable_by(mid, |&a, &b| pos[a as usize][axis].total_cmp(&pos[b as usize][axis]));
        let (l, r) = idx.split_at_mut(mid);
        rayon::join(|| split(l, pos), || split(r, pos));
    }
    let mut order: Vec<u32> = (0..pos.len() as u32).collect();
    split(&mut order, pos);
    order
}

/// The triangles with their corners renumbered through `remap` (old index to new), in the order the
/// pages want: by lowest corner.
pub fn renumbered(tris: Vec<[u32; 3]>, remap: &[u32]) -> Vec<[u32; 3]> {
    let mut tris: Vec<[u32; 3]> = tris.into_par_iter().map(|t| t.map(|v| remap[v as usize])).collect();
    tris.par_sort_unstable_by_key(|t| t[0].min(t[1]).min(t[2]));
    tris
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_and_large_jobs_give_the_same_answers_in_order() {
        let items: Vec<u32> = (0..100).collect();
        let small = par_collect(&items[..8], 16, |&i| i * 2);
        let large = par_collect(&items, 16, |&i| i * 2);
        assert_eq!(small, (0..8).map(|i| i * 2).collect::<Vec<_>>());
        assert_eq!(large, (0..100).map(|i| i * 2).collect::<Vec<_>>());
    }

    #[test]
    fn the_fitting_sphere_holds_every_point_and_is_much_tighter_than_the_box_diagonal_on_a_round_model() {
        let m = SculptMesh::icosphere(6, 1.0);
        let centre = m.bounds().centre();
        let fit = m.fit_radius(centre);
        assert!(m.pos.iter().all(|p| (*p - centre).length() <= fit + 1e-4));
        assert!(fit < 1.05 && fit < m.bounds().radius() * 0.65, "{fit} against {}", m.bounds().radius());
    }

    #[test]
    fn a_tracked_sort_says_which_old_triangle_each_new_one_is() {
        let base = SculptMesh::icosphere(3, 1.0);
        // The same sphere as a loose list, its points and triangles shuffled by a fixed stride.
        let n = base.pos.len() as u32;
        let stride = 7919u32;
        let to_new: Vec<u32> = (0..n).map(|i| i * stride % n).collect();
        let mut pos = vec![Vec3::ZERO; n as usize];
        for (old, &new) in to_new.iter().enumerate() {
            pos[new as usize] = base.pos[old];
        }
        let m = base.tris.len() as u32;
        let tris: Vec<[u32; 3]> = (0..m).map(|k| base.tris[(k * 37 % m) as usize].map(|v| to_new[v as usize])).collect();
        let (mesh, from) = SculptMesh::new_tracked(pos.clone(), tris.clone());
        assert_eq!(mesh.tris.len(), tris.len());
        // Triangle k of the mesh has the corners (by place) of triangle from[k] of the loose list.
        for (k, t) in mesh.tris.iter().enumerate() {
            let want = tris[from[k] as usize].map(|v| pos[v as usize]);
            assert_eq!(t.map(|v| mesh.pos[v as usize]), want, "triangle {k}");
        }
        let mut seen = from.clone();
        seen.sort_unstable();
        assert!(seen.iter().enumerate().all(|(i, &f)| i as u32 == f), "every old triangle is used once");
    }

    #[test]
    fn a_skin_counts_only_while_the_mesh_has_the_triangles_it_was_made_for() {
        use crate::skin::{MaterialSpec, Painting, Skin, Source};
        let mut m = SculptMesh::icosphere(3, 1.0);
        let painting = Painting { uv: Arc::new(vec![[0.5, 0.5]; m.tris.len() * 3]), mat: Arc::new(Vec::new()), source: Arc::new(Source { materials: vec![MaterialSpec::default()], images: vec![] }) };
        m.skin = Some(Arc::new(Skin::build(&painting, m.tris.clone()).unwrap()));
        assert!(m.skin().is_some());
        // Moving points, as every stroke does, leaves it.
        for p in &mut m.pos {
            *p *= 1.1;
        }
        assert!(m.skin().is_some());
        // New triangles (dynamic topology padding the last page, a remesh, a collapse) leave it nothing to lay on.
        m.pad_pages();
        assert!(m.skin().is_none() && m.skin.is_some());
        let mut other = SculptMesh::icosphere(3, 1.0);
        other.skin = m.skin.clone();
        assert!(other.skin().is_none(), "a skin from another mesh's triangles");
    }

    /// A welded box: the point at each corner averages three faces 90 degrees apart, which shades the whole box like a pillow. With a smooth angle the
    /// card is given the normal of one of the faces there instead, and a smooth sphere is given exactly what it always was.
    #[test]
    fn a_crease_keeps_one_side_and_a_smooth_surface_is_left_alone() {
        use crate::smooth::Limits;
        let pos: Vec<Vec3> = (0..8).map(|i| Vec3::new((i & 1) as f32 * 2.0 - 1.0, (i >> 1 & 1) as f32 * 2.0 - 1.0, (i >> 2 & 1) as f32 * 2.0 - 1.0)).collect();
        // Each face as two triangles, wound outwards.
        let quads = [[0, 4, 6, 2], [1, 3, 7, 5], [0, 1, 5, 4], [2, 6, 7, 3], [0, 2, 3, 1], [4, 5, 7, 6]];
        let tris: Vec<[u32; 3]> = quads.iter().flat_map(|q| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]]).collect();
        let m = SculptMesh::new(pos, tris);
        let lim = Limits::at(40.0);
        for v in 0..8 {
            let plain = m.shading_normal(v, None);
            assert!(plain.abs().max_element() < 0.9, "the average leans between the faces: {plain}");
            let n = m.shading_normal(v, lim);
            assert!((n.length() - 1.0).abs() < 1e-5 && (n.abs().max_element() - 1.0).abs() < 1e-5, "a corner has one face's normal: {n}");
        }
        let s = SculptMesh::icosphere(3, 1.0);
        assert!((0..s.pos.len()).all(|v| s.shading_normal(v, lim) == s.nrm[v] || (s.shading_normal(v, lim) - s.nrm[v]).length() < 1e-5));
    }

    #[test]
    fn icosphere_is_closed_and_paged() {
        let m = SculptMesh::icosphere(4, 1.0);
        assert_eq!(m.tris.len(), 20 * 4usize.pow(4));
        // A closed triangle mesh: V - E + F = 2.
        let edges: usize = (0..m.pos.len() as u32).map(|v| m.neighbours(v).len()).sum::<usize>() / 2;
        assert_eq!(m.pos.len() as i64 - edges as i64 + m.tris.len() as i64, 2);
        for p in 0..m.pages.len() {
            for v in m.page_range(p) {
                assert!(m.pages[p].touches_sphere(m.pos[v], 0.0));
            }
        }
    }

    #[test]
    fn pages_are_tight() {
        // Sorted pages should be far smaller than the whole model. Measured: 0.44 with the
        // median split, 0.65 with the Z-order curve it replaced.
        let m = SculptMesh::icosphere(6, 1.0);
        let mean: f32 = m.pages.iter().map(|b| b.radius()).sum::<f32>() / m.pages.len() as f32;
        assert!(mean < 0.5, "mean page radius {mean}");
    }

    #[test]
    fn raycast_hits_the_near_side() {
        let m = SculptMesh::icosphere(5, 1.0);
        let (t, _) = m.raycast(Vec3::new(0.0, 0.0, 5.0), -Vec3::Z).unwrap();
        assert!((t - 4.0).abs() < 0.01, "{t}");
        assert!(m.raycast(Vec3::new(3.0, 0.0, 5.0), -Vec3::Z).is_none());
    }

    #[test]
    fn normals_point_outwards() {
        let m = SculptMesh::icosphere(3, 2.0);
        for (p, n) in m.pos.iter().zip(&m.nrm) {
            assert!(p.normalize().dot(*n) > 0.99);
        }
    }
}
