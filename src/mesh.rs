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

/// Which triangles use each vertex, and which vertices each is joined to, as compressed rows.
pub struct Adjacency {
    /// Per vertex, the triangles that use it (`vt_start[v]..vt_start[v + 1]` in `vt`).
    vt_start: Vec<u32>,
    vt: Vec<u32>,
    /// Per vertex, the vertices joined to it by an edge.
    vn_start: Vec<u32>,
    vn: Vec<u32>,
}

impl Adjacency {
    pub fn build(tris: &[[u32; 3]], n: usize) -> Adjacency {
        // Vertex to triangles, as compressed rows.
        let mut vt_start = vec![0u32; n + 1];
        for t in tris {
            for &v in t {
                vt_start[v as usize + 1] += 1;
            }
        }
        for i in 0..n {
            vt_start[i + 1] += vt_start[i];
        }
        let mut fill = vt_start.clone();
        let mut vt = vec![0u32; tris.len() * 3];
        for (ti, t) in tris.iter().enumerate() {
            for &v in t {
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
        Adjacency { vt_start, vt, vn_start, vn }
    }

    pub fn neighbours(&self, v: u32) -> &[u32] {
        &self.vn[self.vn_start[v as usize] as usize..self.vn_start[v as usize + 1] as usize]
    }

    pub fn tris_of(&self, v: u32) -> &[u32] {
        &self.vt[self.vt_start[v as usize] as usize..self.vt_start[v as usize + 1] as usize]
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
    /// Which triangles are hidden: out of the view, picking and the brushes' reach (see `hide.rs`).
    pub hide: crate::hide::Hidden,
    /// Which set each triangle is in, for painting, hiding and masking by parts (see `faceset.rs`).
    pub sets: crate::faceset::FaceSets,
    /// The subdivision levels this mesh is one of, with the detail of the ones above it (see
    /// `multires.rs`). Nothing until the model is first subdivided; a remesh leaves it empty.
    pub multi: Option<Arc<crate::multires::Multires>>,
}

impl SculptMesh {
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
            hide: Default::default(),
            sets: Default::default(),
            multi: None,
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

    fn page_bounds(&self, page: usize) -> Bounds {
        Bounds::of(self.pos[self.page_range(page)].iter().copied())
    }

    fn tri_page_bounds(&self, page: usize) -> Bounds {
        let r = page * TRI_PAGE..((page + 1) * TRI_PAGE).min(self.tris.len());
        Bounds::of(self.tris[r].iter().flat_map(|t| t.iter().map(|&v| self.pos[v as usize])))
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

    /// Refits the bounds of the pages whose vertices moved, and the picking pages of their
    /// triangles.
    pub fn refit(&mut self, pages: &[usize], moved: &[u32]) {
        for &p in pages {
            self.pages[p] = self.page_bounds(p);
        }
        let mut tri_pages: Vec<usize> = moved.iter().flat_map(|&v| self.tris_of(v).iter().map(|&t| t as usize / TRI_PAGE)).collect();
        tri_pages.sort_unstable();
        tri_pages.dedup();
        let fresh = par_collect(&tri_pages, REFIT_PAR, |&p| (p, self.tri_page_bounds(p)));
        for (p, b) in fresh {
            self.tri_pages[p] = b;
        }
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
