//! Reach along the surface. A brush that measures its radius through the air pulls the next finger
//! when two are close, or the lower lip when you work the upper one. Here the radius is walked
//! along the mesh from the dab, edge by edge, and only what the walk reaches within the radius is
//! in play.
//!
//! The walk is a bounded fast march (a Dijkstra that cuts across each triangle) over the mesh. It never leaves the ball the brush
//! would reach through the air (a path along the surface is never shorter than the air), so it
//! costs about a quarter of a microsecond for each vertex in the ball, whatever the model's size, and is
//! skipped altogether where the surface under the brush can't double back on itself (see `OPEN_DOT`).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use glam::Vec3;

use rayon::prelude::*;

use crate::mesh::{SculptMesh, par_collect, DAB_PAR, PAGE};

/// The walk's distances run a little long over a surface (a few per cent on a regular mesh, more on a
/// ragged one). They're divided by this before they stand for reach, so a flat patch reaches just as
/// far as the air does and only a surface that has to go round something reaches less.
pub const STRETCH: f32 = 1.03;

/// How far `c` is from the start by a straight line across the triangle (`c`, `a`, `b`), the front
/// having reached `a` at `da` and `b` at `db` (the update of the fast marching method). `None`
/// when the line doesn't come down inside the triangle, where the way along an edge is the shortest.
fn across(c: Vec3, a: Vec3, da: f32, b: Vec3, db: f32, lb: f32) -> Option<f32> {
    // la is the side from c to b, lb (given) the side from c to a, lc2 the square of the edge between them.
    let (la, lc2) = (c.distance(b), a.distance_squared(b));
    if la < 1e-9 || lb < 1e-9 || lc2 < 1e-12 {
        return None;
    }
    let u = db - da;
    let (la2, lb2) = (la * la, lb * lb);
    // la * lb * cos of the angle at c, by the law of cosines, so no division is needed to compare against it.
    let m = 0.5 * (la2 + lb2 - lc2);
    let qb = 2.0 * u * (m - lb2);
    let qc = lb2 * (u * u - la2) + m * m;
    let disc = qb * qb - 4.0 * lc2 * qc;
    if disc < 0.0 {
        return None;
    }
    let t = (-qb + disc.sqrt()) / (2.0 * lc2);
    // The line has to come down between a and b (the update's own test), and arrive from the right side:
    // where it meets the edge, `lb (t - u) / t` along from c, is past `la cos` and short of `la / cos`.
    if t <= u || t <= 0.0 || lb2 * (t - u) <= m * t || (m > 1e-6 * la * lb && (t - u) * m >= la2 * t) {
        return None;
    }
    Some(t + da)
}

/// How far a vertex's normal may turn from the dab's own, among the vertices in the brush's ball,
/// before the surface might double back on itself (the dot of the normals: 0.25 is about 75 degrees).
/// A ball whose surface faces within that of one way is a single sheet seen from above, with no
/// overhang, wall or underside, so there's no second sheet or finger beside the first (a gap between
/// two would have its walls facing across it), and reaching through the air and along the surface
/// are the same. The walk is skipped there.
const OPEN_DOT: f32 = 0.25;

/// Balls of at least this many pages are walked by the pool, a page to a thread, rounds of them until
/// nothing improves; smaller ones are cheaper walked straight through on the one thread (a walk
/// takes about a quarter of a microsecond a vertex, so a page is a quarter of a millisecond).
const PAR_PAGES: usize = 12;

/// No distance yet: the bits of infinity, which sort above every real distance, so a distance only
/// ever goes down by `fetch_min` on its bits.
const FAR: u32 = f32::INFINITY.to_bits();
const NO_SLOT: u32 = u32::MAX;
const BANDS: usize = 6;

/// How far each vertex in the ball's pages is along the surface, in a block of its own for each
/// page (the ball's pages are few, so a walk never touches an array the size of the mesh and none
/// of its work is shared with another walk, which is what lets a frame's dabs walk at once).
pub struct Field {
    /// Each page's place in `dist` (`NO_SLOT` for a page the ball doesn't touch).
    slot: Vec<u32>,
    dist: Vec<AtomicU32>,
}

impl Field {
    fn new(mesh: &SculptMesh, pages: &[usize]) -> Field {
        let mut slot = vec![NO_SLOT; mesh.pos.len().div_ceil(PAGE)];
        for (i, &p) in pages.iter().enumerate() {
            slot[p] = i as u32;
        }
        Field { slot, dist: (0..pages.len() * PAGE).map(|_| AtomicU32::new(FAR)).collect() }
    }

    #[inline]
    fn cell(&self, v: u32) -> Option<usize> {
        let s = *self.slot.get(v as usize / PAGE)?;
        (s != NO_SLOT).then(|| s as usize * PAGE + v as usize % PAGE)
    }

    #[inline]
    fn get(&self, v: u32) -> f32 {
        self.cell(v).map_or(f32::INFINITY, |c| f32::from_bits(self.dist[c].load(Relaxed)))
    }
}

/// The vertices a walk from one point reached, with how far along the surface each is.
pub enum Reach {
    /// Nothing within the radius.
    Nothing,
    /// The surface in the ball faces about one way throughout, so what the air reaches the surface does.
    Open,
    Walked(Field),
}

/// The vertices waiting to be walked out from, nearest first, in buckets a fraction of an edge wide:
/// a push or a pop costs a few instructions where a heap's costs a dozen compares. Two vertices in one
/// bucket come out in either order, which only costs a little extra work (a vertex walked too early is
/// lowered and walked again), never a wrong distance.
struct Queue {
    head: Vec<u32>,
    /// Each queued vertex: its distance when it was queued, the vertex, and the next in its bucket.
    items: Vec<(f32, u32, u32)>,
    scale: f32,
    at: usize,
}

const BUCKETS: usize = 256;
const NIL: u32 = u32::MAX;

impl Queue {
    fn new(limit: f32) -> Queue {
        Queue { head: vec![NIL; BUCKETS], items: Vec::with_capacity(PAGE), scale: BUCKETS as f32 / limit, at: BUCKETS }
    }

    #[inline]
    fn push(&mut self, g: f32, v: u32) {
        let b = ((g * self.scale) as usize).min(BUCKETS - 1);
        self.items.push((g, v, self.head[b]));
        self.head[b] = self.items.len() as u32 - 1;
        self.at = self.at.min(b);
    }

    #[inline]
    fn pop(&mut self) -> Option<(f32, u32)> {
        while self.at < BUCKETS {
            let h = self.head[self.at];
            if h != NIL {
                let (g, v, next) = self.items[h as usize];
                self.head[self.at] = next;
                return Some((g, v));
            }
            self.at += 1;
        }
        None
    }
}

/// One walk's fixed things.
struct Walk<'m> {
    mesh: &'m SculptMesh,
    centre: Vec3,
    radius: f32,
    limit: f32,
    field: Field,
    /// Only one thread writes to the field (so a distance is stored, not minimised).
    alone: bool,
}

impl Walk<'_> {
    /// Sets `v` to `d` when that's nearer than it was, and says so.
    #[inline]
    fn lower(&self, v: u32, d: f32) -> bool {
        let Some(c) = self.field.cell(v) else { return false };
        let cell = &self.field.dist[c];
        if self.alone {
            if d < f32::from_bits(cell.load(Relaxed)) {
                cell.store(d.to_bits(), Relaxed);
                return true;
            }
            false
        } else {
            d < f32::from_bits(cell.fetch_min(d.to_bits(), Relaxed))
        }
    }

    /// Takes vertices from the heap, nearest first, and walks out from each until none is left. A
    /// vertex that `mine` says is the heap's own is queued; any other is handed to `elsewhere`,
    /// for whoever has it to take up.
    fn settle(&self, heap: &mut Queue, horizon: f32, mine: impl Fn(u32) -> bool, mut elsewhere: impl FnMut(u32, f32)) {
        let mesh = self.mesh;
        let (centre, r2) = (self.centre, self.radius * self.radius);
        while let Some((g, v)) = heap.pop() {
            // A longer way to a vertex already settled by a shorter one is dropped here.
            if self.field.get(v) < g {
                continue;
            }
            // Each triangle round the vertex is a chance to cut across it: the front is taken to be
            // flat over the triangle, which is what keeps the distance within a few per cent of the
            // true one where walking edge by edge would be a sixth too long.
            let at = mesh.pos[v as usize];
            for &t in mesh.tris_of(v) {
                let tri = mesh.tris[t as usize];
                let k = tri.iter().position(|&x| x == v).unwrap_or(0);
                for (a, b) in [(tri[(k + 1) % 3], tri[(k + 2) % 3]), (tri[(k + 2) % 3], tri[(k + 1) % 3])] {
                    // `a` is the vertex to reach, from `v` and, when it has been reached, `b`.
                    // Nothing round a triangle comes out shorter than the vertex it came from, so one already no
                    // further than this is done with.
                    let known = self.field.get(a);
                    if known <= g {
                        continue;
                    }
                    let to = mesh.pos[a as usize];
                    if to.distance_squared(centre) >= r2 {
                        continue;
                    }
                    let edge = at.distance(to);
                    let along_edge = g + edge;
                    let gb = self.field.get(b);
                    // A way across a triangle always comes out longer than the far side's own distance, so one already past what's known is no use.
                    let next = if gb < known.min(along_edge) { across(to, at, g, mesh.pos[b as usize], gb, edge).map_or(along_edge, |c| c.min(along_edge)) } else { along_edge };
                    if next >= self.limit || next >= known {
                        continue;
                    }
                    if self.lower(a, next) {
                        if next < horizon && mine(a) {
                            heap.push(next, a);
                        } else {
                            elsewhere(a, next);
                        }
                    }
                }
            }
        }
    }

    /// The start and its ring, each as far as it is from the point itself.
    fn seeds(&self, start: u32, mut put: impl FnMut(u32, f32)) {
        for v in std::iter::once(start).chain(self.mesh.neighbours(start).iter().copied()) {
            let d = self.mesh.pos[v as usize].distance(self.centre);
            if d < self.radius && self.lower(v, d) {
                put(v, d);
            }
        }
    }

    /// The whole ball on this thread.
    fn straight(&self, start: u32) {
        let mut heap = Queue::new(self.limit);
        self.seeds(start, |v, d| heap.push(d, v));
        self.settle(&mut heap, f32::INFINITY, |_| true, |_, _| {});
    }

    /// The ball a page to a thread, a band of distances at a time. Each page walks its own vertices from
    /// what's changed in it, up to the band's far edge; where the walk crosses into another page it
    /// lowers that page's vertex and marks it, and the next round sends that page on from there, until
    /// a round changes nothing in the band, and then the band moves out. (With no bands every page would
    /// walk on from whatever distances its neighbours had got to so far, and walk most of it again when
    /// they were lowered; with them each page walks only what its neighbours have mostly settled.)
    /// The distances come out the same as the straight walk's (every update is a lowering the straight walk would also make).
    fn by_pages(&self, start: u32, pages: &[usize]) {
        let n = self.mesh.pos.len();
        let changed: Vec<AtomicBool> = (0..pages.len() * PAGE).map(|_| AtomicBool::new(false)).collect();
        let dirty: Vec<AtomicBool> = (0..pages.len()).map(|_| AtomicBool::new(false)).collect();
        let slot_of = |v: u32| self.field.slot[v as usize / PAGE] as usize;
        self.seeds(start, |v, _| {
            changed[self.field.cell(v).unwrap_or(0)].store(true, Relaxed);
        });
        let step = self.limit / BANDS as f32;
        let mut horizon = step;
        loop {
            // The pages with something changed inside the band, and whether anything is waiting outside it.
            let looked: Vec<(bool, bool)> = (0..pages.len())
                .into_par_iter()
                .map(|s| {
                    let (mut inside, mut beyond) = (false, false);
                    for c in s * PAGE..(s + 1) * PAGE {
                        if changed[c].load(Relaxed) {
                            if f32::from_bits(self.field.dist[c].load(Relaxed)) < horizon { inside = true } else { beyond = true }
                        }
                    }
                    (inside, beyond)
                })
                .collect();
            if !looked.iter().any(|&(i, b)| i || b) {
                break;
            }
            let mut active: Vec<usize> = (0..pages.len()).filter(|&s| looked[s].0).collect();
            while !active.is_empty() {
                active.par_iter().for_each(|&s| {
                    let page = pages[s];
                    let first = page * PAGE;
                    let mut heap = Queue::new(self.limit);
                    for v in first..(first + PAGE).min(n) {
                        let c = s * PAGE + (v - first);
                        let g = f32::from_bits(self.field.dist[c].load(Relaxed));
                        if g < horizon && changed[c].swap(false, Relaxed) {
                            heap.push(g, v as u32);
                        }
                    }
                    self.settle(&mut heap, horizon, |a| a as usize / PAGE == page, |a, next| {
                        if let Some(c) = self.field.cell(a) {
                            changed[c].store(true, Relaxed);
                            if next < horizon {
                                dirty[slot_of(a)].store(true, Relaxed);
                            }
                        }
                    });
                });
                active = (0..pages.len()).filter(|&s| dirty[s].swap(false, Relaxed)).collect();
            }
            horizon += step;
        }
    }
}

impl Reach {
    /// Walks from `centre` over `mesh`, to as far as `radius` through the air (`pages` are the
    /// pages that reach holds). Nothing is reached when no vertex lies within `radius`.
    pub fn walk(mesh: &SculptMesh, pages: &[usize], centre: Vec3, radius: f32) -> Reach {
        Reach::walk_unless(mesh, pages, centre, radius, OPEN_DOT, PAR_PAGES)
    }

    /// The same, with the turn that counts as open ground chosen (above 1 is never open, which the timing wants)
    /// and the size of ball that goes to the pool.
    fn walk_unless(mesh: &SculptMesh, pages: &[usize], centre: Vec3, radius: f32, open_dot: f32, par_pages: usize) -> Reach {
        // The vertex nearest the point stands in for the point: the walk starts from it and its
        // ring, each as far as it is from the point itself.
        let near = par_collect(pages, DAB_PAR, |&p| mesh.page_range(p).map(|v| (mesh.pos[v].distance_squared(centre), v as u32)).fold((f32::MAX, 0u32), |a, b| if b.0 < a.0 { b } else { a }));
        let (best, start) = near.into_iter().fold((f32::MAX, 0u32), |a, b| if b.0 < a.0 { b } else { a });
        if best >= radius * radius {
            return Reach::Nothing;
        }
        // The common case first: a ball of surface that faces one way, which needs no walk.
        let facing = mesh.nrm[start as usize];
        let turned = par_collect(pages, DAB_PAR, |&p| mesh.page_range(p).any(|v| mesh.pos[v].distance_squared(centre) < radius * radius && mesh.nrm[v].dot(facing) < open_dot));
        if !turned.into_iter().any(|t| t) {
            return Reach::Open;
        }
        let big = pages.len() >= par_pages;
        let walk = Walk { mesh, centre, radius, limit: radius * STRETCH, field: Field::new(mesh, pages), alone: !big };
        if big {
            walk.by_pages(start, pages);
        } else {
            walk.straight(start);
        }
        Reach::Walked(walk.field)
    }

    /// How far vertex `v` is from the walk's start along the surface, if the walk reached it.
    #[inline]
    fn along(&self, v: usize, through_air: f32) -> Option<f32> {
        match self {
            Reach::Nothing => None,
            Reach::Open => Some(through_air),
            Reach::Walked(field) => Some(field.get(v as u32)).filter(|d| d.is_finite()),
        }
    }

    /// The distance the brush's falloff is measured by for vertex `v`, `through_air` being its distance
    /// from the dab through the air: never less than that, and more when the surface has to go round
    /// to get there. `None` when the surface doesn't reach it within the radius at all.
    #[inline]
    pub fn reach_of(&self, v: usize, through_air: f32) -> Option<f32> {
        match self {
            Reach::Open => Some(through_air),
            _ => self.along(v, through_air).map(|g| through_air.max(g / STRETCH)),
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        match self {
            Reach::Walked(field) => field.dist.iter().filter(|d| f32::from_bits(d.load(Relaxed)).is_finite()).count(),
            _ => 0,
        }
    }
}

/// Small meshes the tests (here and the brushes') share.
#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;

    /// A sheet of `n` by `n` quads, `step` apart, at height `z`, with its triangles' indices from `base`.
    pub fn sheet(pos: &mut Vec<Vec3>, tris: &mut Vec<[u32; 3]>, n: u32, step: f32, z: f32, x0: f32) {
        let base = pos.len() as u32;
        for j in 0..=n {
            for i in 0..=n {
                pos.push(Vec3::new(x0 + i as f32 * step, j as f32 * step, z));
            }
        }
        let at = |i: u32, j: u32| base + j * (n + 1) + i;
        for j in 0..n {
            for i in 0..n {
                tris.push([at(i, j), at(i + 1, j), at(i + 1, j + 1)]);
                tris.push([at(i, j), at(i + 1, j + 1), at(i, j + 1)]);
            }
        }
    }

    /// A flat sheet of `n` by `n` quads.
    pub fn flat(n: u32, step: f32) -> SculptMesh {
        let (mut pos, mut tris) = (Vec::new(), Vec::new());
        sheet(&mut pos, &mut tris, n, step, 0.0, 0.0);
        SculptMesh::new(pos, tris)
    }

    /// Two sheets one `gap` apart, joined only along their far edge: a page folded back on itself.
    pub fn folded(n: u32, step: f32, gap: f32) -> SculptMesh {
        folded_at(n, step, gap, 0.0)
    }

    /// The same, with its left edge at `x0` (centred on the X plane, a mirror copy lands on the same shape).
    pub fn folded_at(n: u32, step: f32, gap: f32, x0: f32) -> SculptMesh {
        let (mut pos, mut tris) = (Vec::new(), Vec::new());
        sheet(&mut pos, &mut tris, n, step, 0.0, x0);
        sheet(&mut pos, &mut tris, n, step, gap, x0);
        // Folded back on itself the page shows its two faces to each other, so the upper sheet faces down.
        let half = tris.len() / 2;
        for t in &mut tris[half..] {
            t.swap(1, 2);
        }
        // The fold: the far row of one is stitched to the far row of the other.
        let (lower, upper) = (0, (n + 1) * (n + 1));
        for i in 0..n {
            let a = lower + n * (n + 1) + i;
            let b = upper + n * (n + 1) + i;
            tris.push([a, a + 1, b]);
            tris.push([a + 1, b + 1, b]);
        }
        SculptMesh::new(pos, tris)
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;

    #[test]
    fn a_flat_sheet_reaches_as_far_as_the_air_does() {
        let m = flat(20, 0.1);
        let centre = Vec3::new(1.0, 1.0, 0.0);
        let r = 0.5;
        let pages = m.pages_near(centre, r);
        let reach = Reach::walk(&m, &pages, centre, r);
        let air = (0..m.pos.len()).filter(|&v| m.pos[v].distance(centre) < r).count();
        let walked = (0..m.pos.len()).filter(|&v| reach.reach_of(v, m.pos[v].distance(centre)).is_some_and(|d| d < r)).count();
        assert!(walked as f32 > air as f32 * 0.96 && walked <= air, "{walked} of {air}");
    }

    #[test]
    fn a_fold_is_not_reached_through_the_gap() {
        let m = folded(20, 0.1, 0.15);
        let top = (0..m.pos.len()).find(|&v| m.pos[v].distance(Vec3::new(0.5, 0.5, 0.15)) < 1e-4).unwrap();
        let under = (0..m.pos.len()).find(|&v| m.pos[v].distance(Vec3::new(0.5, 0.5, 0.0)) < 1e-4).unwrap();
        let centre = m.pos[top];
        let pages = m.pages_near(centre, 0.4);
        let reach = Reach::walk(&m, &pages, centre, 0.4);
        assert!(reach.reach_of(top, 0.0).is_some());
        assert!(reach.reach_of(under, 0.15).is_none(), "the sheet below is 0.15 away through the air but a long way round");
        // Through the air it would have been in.
        assert!(m.pos[under].distance(centre) < 0.4);
    }

    #[test]
    fn a_wider_brush_still_stays_on_its_own_sheet() {
        // The fold is 2 away along the surface; a radius of 1 never gets round it, however close the sheets.
        let m = folded(20, 0.1, 0.15);
        let centre = Vec3::new(0.5, 0.5, 0.15);
        let r = 1.0;
        let pages = m.pages_near(centre, r);
        let reach = Reach::walk(&m, &pages, centre, r);
        assert!((0..m.pos.len()).all(|v| reach.reach_of(v, 0.0).is_none() || m.pos[v].z > 0.1), "reached the sheet below");
        assert!(reach.len() > 100);
    }

    #[test]
    fn walking_by_pages_reaches_what_walking_straight_through_does() {
        let mut m = SculptMesh::icosphere(8, 1.0);
        for p in m.pos.iter_mut() {
            let q = *p * 9.0;
            *p *= 1.0 + 0.03 * (q.x.sin() * q.y.cos() + q.z.sin());
        }
        let all: Vec<u32> = (0..m.pos.len() as u32).collect();
        m.refresh_normals(&all);
        m.refit(&(0..m.pages.len()).collect::<Vec<_>>(), &all);
        for (centre, r) in [(Vec3::new(0.0, 0.0, 1.0), 0.4), (Vec3::new(0.6, 0.6, 0.5), 0.3)] {
            let centre = centre.normalize();
            let pages = m.pages_near(centre, r);
            assert!(pages.len() > PAR_PAGES, "{} pages", pages.len());
            let straight = Reach::walk_unless(&m, &pages, centre, r, 2.0, usize::MAX);
            let by_pages = Reach::walk_unless(&m, &pages, centre, r, 2.0, 1);
            assert!(straight.len() > 1000);
            let (mut worst, mut missed) = (0.0f32, 0);
            for v in 0..m.pos.len() {
                match (straight.reach_of(v, 0.0), by_pages.reach_of(v, 0.0)) {
                    (Some(a), Some(b)) => worst = worst.max((a - b).abs()),
                    (None, None) => {}
                    _ => missed += 1,
                }
            }
            assert!(worst < r * 0.01, "distances differ by {worst}");
            assert!(missed < straight.len() / 200, "{missed} vertices reached by one and not the other");
        }
    }

    #[test]
    fn nothing_is_reached_from_the_air() {
        let m = SculptMesh::icosphere(3, 1.0);
        let centre = Vec3::new(0.0, 0.0, 3.0);
        let reach = Reach::walk(&m, &m.pages_near(centre, 0.2), centre, 0.2);
        assert_eq!(reach.len(), 0);
    }

    /// `cargo test --release walk_timing -- --ignored --nocapture`: what one walk costs on a bumpy ball
    /// (level from `BARRO_BENCH`, default 9), at a few radii.
    #[test]
    #[ignore]
    fn walk_timing() {
        let level = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(9);
        let mut m = SculptMesh::icosphere(level, 1.0);
        for p in m.pos.iter_mut() {
            let q = *p * 9.0;
            *p *= 1.0 + 0.03 * (q.x.sin() * q.y.cos() + q.z.sin());
        }
        let all: Vec<u32> = (0..m.pos.len() as u32).collect();
        m.refresh_normals(&all);
        m.refit(&(0..m.pages.len()).collect::<Vec<_>>(), &all);
        for r in [0.05, 0.1, 0.2, 0.3] {
            let centre = Vec3::new(0.0, 0.0, 1.0);
            let pages = m.pages_near(centre, r);
                let mut times = Vec::new();
            let mut n = 0;
            let mut inside = 0;
            for _ in 0..9 {
                let started = std::time::Instant::now();
                let reach = Reach::walk_unless(&m, &pages, centre, r, 2.0, if std::env::var_os("GEO_SERIAL").is_some() { usize::MAX } else { PAR_PAGES });
                times.push(started.elapsed().as_secs_f32() * 1000.0);
                n = reach.len();
                inside = (0..m.pos.len()).filter(|&v| m.pos[v].distance(centre) < r).count();
            }
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            println!("level {level} radius {r}: {n} reached of {inside} in the ball, walk {:.2} ms (median of 9)", times[4]);
        }
    }
}
