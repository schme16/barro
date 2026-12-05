//! Reach along the surface. A brush that measures its radius through the air pulls the next finger
//! when two are close, or the lower lip when you work the upper one. Here the radius is walked
//! along the mesh from the dab, edge by edge, and only what the walk reaches within the radius is
//! in play.
//!
//! The walk is a bounded fast march (a Dijkstra that cuts across each triangle) over the mesh. It never leaves the ball the brush
//! would reach through the air (a path along the surface is never shorter than the air), so it
//! costs about an eighth of a microsecond for each vertex in the ball, whatever the model's size, and is
//! skipped altogether where the surface under the brush can't double back on itself (see `OPEN_DOT`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use glam::Vec3;

use rayon::prelude::*;

use crate::mesh::{SculptMesh, par_collect, DAB_PAR, PAGE};

/// The walk's distances run a little long over a surface (a few per cent on a regular mesh, more on a
/// ragged one). They're divided by this before they stand for reach, so a flat patch reaches just as
/// far as the air does and only a surface that has to go round something reaches less.
pub const STRETCH: f32 = 1.03;

/// What the front can offer the corner `c` of the triangle (`c`, `a`, `b`) as the walk settles `a` at `g`: the way along the edge from `a`,
/// or a straight line across the triangle from the front, which has reached `b` at `gb` (the update of the fast marching method).
/// `known` is how far `c` is already, `lb2` the square of the side from `c` to `a`, `la2` of the side from `c` to `b` and `lc2` of the
/// side between `a` and `b`. Infinity when it's no nearer than `known` or past `limit`, or `c` is settled already (`known` no more than `g`).
///
/// The line across has to come down inside the triangle, or the edge is the shortest way. Every test is made and the answer picked at
/// the end, with no branch for the predictor to guess (which side a line falls is a coin toss) and nothing but arithmetic on plain
/// numbers, so a vertex's whole fan goes through this in a loop the compiler makes four lanes wide.
#[inline(always)]
fn offer(g: f32, limit: f32, known: f32, gb: f32, lb2: f32, la2: f32, lc2: f32) -> f32 {
    let along = g + lb2.sqrt();
    let u = gb - g;
    // la * lb * cos of the angle at c, by the law of cosines, so no division is needed to compare against it.
    let m = 0.5 * (la2 + lb2 - lc2);
    let qb = 2.0 * u * (m - lb2);
    let qc = lb2 * (u * u - la2) + m * m;
    let disc = qb * qb - 4.0 * lc2 * qc;
    let t = (-qb + (if disc > 0.0 { disc } else { 0.0 }).sqrt()) / (2.0 * lc2);
    let sides = (la2 >= 1e-18) & (lb2 >= 1e-18) & (lc2 >= 1e-12) & (disc >= 0.0);
    // The line has to come down between a and b, and arrive from the right side: where it meets the edge,
    // `lb (t - u) / t` along from c, is past `la cos` and short of `la / cos`.
    let inside = (t > u) & (t > 0.0) & (lb2 * (t - u) > m * t);
    let past = (m > 0.0) & (m * m > 1e-12 * la2 * lb2) & ((t - u) * m >= la2 * t);
    // A way across a triangle always comes out longer than the far side's own distance, so one past what's known or the edge is no use.
    let useful = (gb < known) & (gb < along);
    let cut = if sides & inside & !past & useful { g + t } else { f32::INFINITY };
    let best = if cut < along { cut } else { along };
    if (known > g) & (best < known) & (best < limit) { best } else { f32::INFINITY }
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
/// takes about an eighth of a microsecond a vertex, so a page is an eighth of a millisecond).
const PAR_PAGES: usize = 12;

/// No distance yet: the bits of infinity, which sort above every real distance, so a distance only
/// ever goes down by `fetch_min` on its bits.
const FAR: u32 = f32::INFINITY.to_bits();
const NO_SLOT: u32 = u32::MAX;
/// How many corners a vertex's triangles are weighed for at once: two to a triangle, so eight triangles, which is more than a regular mesh gives a vertex.
const LANES: usize = 16;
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
    /// Another dab's walk, from a place a little way off, which this dab measures by (see `Reach::sharing`): the distance back to this dab's own place is taken off.
    Shared(Arc<Reach>, f32),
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

thread_local! {
    /// The queue this thread last finished with, kept for the next page or walk (a fresh one is a block of a kilobyte to clear and 12 to ask for).
    static SPARE: std::cell::RefCell<Option<Queue>> = const { std::cell::RefCell::new(None) };
}

impl Queue {
    fn new(limit: f32) -> Queue {
        Queue { head: vec![NIL; BUCKETS], items: Vec::with_capacity(PAGE), scale: BUCKETS as f32 / limit, at: BUCKETS }
    }

    /// An empty queue for distances up to `limit`: this thread's spare one if it has one.
    fn take(limit: f32) -> Queue {
        match SPARE.with(|s| s.borrow_mut().take()) {
            Some(mut q) => {
                q.head.fill(NIL);
                q.items.clear();
                q.scale = BUCKETS as f32 / limit;
                q.at = BUCKETS;
                q
            }
            None => Queue::new(limit),
        }
    }

    /// Keeps the queue for this thread's next walk.
    fn give(self) {
        SPARE.with(|s| *s.borrow_mut() = Some(self));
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
    limit: f32,
    /// The balls the walk may enter (a centre and its radius squared), and where it starts in each (the point nearest the centre). A walk
    /// that several dabs share starts in every one of their balls and walks the union of them, so each point is as far as it is from the
    /// nearest dab. Never empty.
    balls: &'m [(Vec3, f32)],
    starts: &'m [u32],
    field: Field,
    /// Only one thread writes to the field (so a distance is stored, not minimised).
    alone: bool,
}

impl Walk<'_> {
    /// Sets `v` to `d` when that's nearer than it was, and says so.
    #[inline]
    fn lower(&self, v: u32, d: f32) -> bool {
        let Some(c) = self.field.cell(v) else { return false };
        self.lower_cell(c, d)
    }

    /// The same for a vertex whose place in the field is known.
    #[inline]
    fn lower_cell(&self, c: usize, d: f32) -> bool {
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
        let balls = self.balls;
        while let Some((g, v)) = heap.pop() {
            // A longer way to a vertex already settled by a shorter one is dropped here.
            if self.field.get(v) < g {
                continue;
            }
            // Each triangle round the vertex is a chance to cut across it: the front is taken to be
            // flat over the triangle, which is what keeps the distance within a few per cent of the
            // true one where walking edge by edge would be a sixth too long.
            let at = mesh.pos[v as usize];
            // Most of the vertices round `v` are on its page, whose block of the field is already in hand.
            let page = v as usize / PAGE;
            let base = self.field.slot[page] as usize * PAGE;
            let cell_of = |a: u32| if a as usize / PAGE == page { Some(base + a as usize % PAGE) } else { self.field.cell(a) };
            let known_at = |c: Option<usize>| c.map_or(f32::INFINITY, |c| f32::from_bits(self.field.dist[c].load(Relaxed)));
            // The corners of the triangles round `v` are each a vertex to reach, from `v` and, when it has been reached, the other
            // corner of its triangle. A vertex of a regular mesh has six triangles; one with more goes through in more than one go.
            for fan in mesh.tris_of(v).chunks(LANES / 2) {
                let mut who = [0u32; LANES];
                let mut cell = [usize::MAX; LANES];
                // A lane nobody fills is a vertex settled already, which comes out as nothing to do.
                let (mut known, mut gb, mut lb2, mut lc2, mut la2) = ([-1.0f32; LANES], [f32::INFINITY; LANES], [1.0f32; LANES], [1.0f32; LANES], [1.0f32; LANES]);
                for (i, &t) in fan.iter().enumerate() {
                    let tri = mesh.tris[t as usize];
                    let (p, q) = if tri[0] == v { (tri[1], tri[2]) } else if tri[1] == v { (tri[2], tri[0]) } else { (tri[0], tri[1]) };
                    let (cp, cq) = (cell_of(p), cell_of(q));
                    let (kp, kq) = (known_at(cp), known_at(cq));
                    let (pp, pq) = (mesh.pos[p as usize], mesh.pos[q as usize]);
                    let (ep2, eq2, between) = (at.distance_squared(pp), at.distance_squared(pq), pp.distance_squared(pq));
                    let (i, j) = (2 * i, 2 * i + 1);
                    (who[i], who[j]) = (p, q);
                    (cell[i], cell[j]) = (cp.unwrap_or(usize::MAX), cq.unwrap_or(usize::MAX));
                    // A corner outside the field can't be reached, which is as good as settled.
                    (known[i], known[j]) = (if cp.is_some() { kp } else { -1.0 }, if cq.is_some() { kq } else { -1.0 });
                    (gb[i], gb[j]) = (kq, kp);
                    (lb2[i], lb2[j]) = (ep2, eq2);
                    (lc2[i], lc2[j]) = (eq2, ep2);
                    (la2[i], la2[j]) = (between, between);
                }
                let mut next = [f32::INFINITY; LANES];
                for i in 0..LANES {
                    next[i] = offer(g, self.limit, known[i], gb[i], lb2[i], la2[i], lc2[i]);
                }
                for i in 0..fan.len() * 2 {
                    // The distances were read before any of them was lowered: a corner in two triangles is offered twice, and the nearer wins.
                    if next[i] < f32::INFINITY && next[i] < f32::from_bits(self.field.dist[cell[i]].load(Relaxed)) {
                        let a = who[i];
                        // The ball is asked last: most offers are no nearer than what's known and never get this far.
                        let to = mesh.pos[a as usize];
                        if !balls.iter().any(|&(c, r2)| to.distance_squared(c) < r2) {
                            continue;
                        }
                        if self.lower_cell(cell[i], next[i]) {
                            if next[i] < horizon && mine(a) {
                                heap.push(next[i], a);
                            } else {
                                elsewhere(a, next[i]);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Each start and its ring, each as far as it is from its own ball's centre.
    fn seeds(&self, mut put: impl FnMut(u32, f32)) {
        for (&start, &(centre, r2)) in self.starts.iter().zip(self.balls) {
            for v in std::iter::once(start).chain(self.mesh.neighbours(start).iter().copied()) {
                let d = self.mesh.pos[v as usize].distance(centre);
                if d * d < r2 && self.lower(v, d) {
                    put(v, d);
                }
            }
        }
    }

    /// The whole ball on this thread.
    fn straight(&self) {
        let mut heap = Queue::take(self.limit);
        self.seeds(|v, d| heap.push(d, v));
        self.settle(&mut heap, f32::INFINITY, |_| true, |_, _| {});
        heap.give();
    }

    /// The ball a page to a thread, a band of distances at a time. Each page walks its own vertices from
    /// what's changed in it, up to the band's far edge; where the walk crosses into another page it
    /// lowers that page's vertex and marks it, and the next round sends that page on from there, until
    /// a round changes nothing in the band, and then the band moves out. (With no bands every page would
    /// walk on from whatever distances its neighbours had got to so far, and walk most of it again when
    /// they were lowered; with them each page walks only what its neighbours have mostly settled.)
    /// The distances come out the same as the straight walk's (every update is a lowering the straight walk would also make).
    fn by_pages(&self, pages: &[usize]) {
        let n = self.mesh.pos.len();
        let changed: Vec<AtomicBool> = (0..pages.len() * PAGE).map(|_| AtomicBool::new(false)).collect();
        let dirty: Vec<AtomicBool> = (0..pages.len()).map(|_| AtomicBool::new(false)).collect();
        // The nearest of the distances a page's changed vertices were marked at (`FAR` when it has none), so a round finds the pages with
        // something to do by looking at one number each, not at every vertex of the ball. A mark that lags behind a vertex's distance is
        // only ever too high for that vertex, and one that has gone stale just sends the page round once to find nothing.
        let pending: Vec<AtomicU32> = (0..pages.len()).map(|_| AtomicU32::new(FAR)).collect();
        let slot_of = |v: u32| self.field.slot[v as usize / PAGE] as usize;
        let mark = |c: usize, d: f32| {
            changed[c].store(true, Relaxed);
            pending[c / PAGE].fetch_min(d.to_bits(), Relaxed);
        };
        self.seeds(|v, d| mark(self.field.cell(v).unwrap_or(0), d));
        let step = self.limit / BANDS as f32;
        let mut horizon = step;
        loop {
            if pending.iter().all(|p| p.load(Relaxed) == FAR) {
                break;
            }
            // The pages with something changed inside the band.
            let mut active: Vec<usize> = (0..pages.len()).filter(|&s| f32::from_bits(pending[s].load(Relaxed)) < horizon).collect();
            while !active.is_empty() {
                active.par_iter().for_each(|&s| {
                    let page = pages[s];
                    let first = page * PAGE;
                    let mut heap = Queue::take(self.limit);
                    // Taken before the vertices are looked at: a mark made after is either seen below or leaves the page for the next round.
                    pending[s].swap(FAR, Relaxed);
                    let mut left = FAR;
                    for v in first..(first + PAGE).min(n) {
                        let c = s * PAGE + (v - first);
                        if changed[c].load(Relaxed) {
                            let d = self.field.dist[c].load(Relaxed);
                            if f32::from_bits(d) < horizon {
                                if changed[c].swap(false, Relaxed) {
                                    // The distance is read after the mark is taken: a neighbouring page that lowers it lowers it first and marks it after, so
                                    // reading it before would queue an old distance that the walk then drops as stale, and the lowering would never go on.
                                    heap.push(f32::from_bits(self.field.dist[c].load(Relaxed)), v as u32);
                                }
                            } else {
                                left = left.min(d);
                            }
                        }
                    }
                    if left != FAR {
                        pending[s].fetch_min(left, Relaxed);
                    }
                    self.settle(&mut heap, horizon, |a| a as usize / PAGE == page, |a, next| {
                        if let Some(c) = self.field.cell(a) {
                            mark(c, next);
                            if next < horizon {
                                dirty[slot_of(a)].store(true, Relaxed);
                            }
                        }
                    });
                    heap.give();
                });
                active = (0..pages.len()).filter(|&s| dirty[s].swap(false, Relaxed)).collect();
            }
            horizon += step;
        }
    }
}

/// How far from the first of a run of dabs (a share of the radius) the run goes on: a run of dabs is one walk, and so no longer than a
/// few of them, or the other sheet that has to be further round than the run and the ball stops being far enough.
const SPAN: f32 = 1.2;

/// Which of a run of dabs (each a centre and how far it searches, in the order they come along the stroke) share a walk: the dabs
/// in the run, by their numbers.
#[derive(Debug, PartialEq)]
pub struct Group {
    pub dabs: Vec<usize>,
}

/// Which of the dabs of a frame share a walk. A stroke lays its dabs a fraction of a radius apart, so each one walks nearly the ball the
/// last did. One walk that starts in the ball of every dab in a short run and goes over all of them (`Reach::walk_run`) measures each
/// point from the nearest dab: on flat clay that is no more than the air, so each dab's reach is its own, and what the surface has to go
/// round is as far round as it is from the run, which only lengthens it. The other sheet stays out as long as it is further round than
/// the ball plus the length of the run. A dab too far from the first of a run starts the next.
pub fn groups(dabs: &[(Vec3, f32)]) -> Vec<Group> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < dabs.len() {
        let mut j = i + 1;
        while j < dabs.len() && dabs[j].0.distance(dabs[i].0) <= SPAN * dabs[i].1.min(dabs[j].1) {
            j += 1;
        }
        out.push(Group { dabs: (i..j).collect() });
        i = j;
    }
    out
}

impl Reach {
    /// Walks from `centre` over `mesh`, to as far as `radius` through the air (`pages` are the
    /// pages that reach holds). Nothing is reached when no vertex lies within `radius`.
    pub fn walk(mesh: &SculptMesh, pages: &[usize], centre: Vec3, radius: f32) -> Reach {
        Reach::walk_unless(mesh, pages, &[(centre, radius)], OPEN_DOT, PAR_PAGES)
    }

    /// One walk for several dabs (each a centre and a radius): it starts in every one of their balls and goes over the union of them, so
    /// each point is as far as it is from the nearest dab. For a run of dabs along a stroke that is nearly each dab's own reach, for
    /// the price of a stadium of surface instead of a disc apiece.
    pub fn walk_run(mesh: &SculptMesh, pages: &[usize], balls: &[(Vec3, f32)]) -> Reach {
        Reach::walk_unless(mesh, pages, balls, OPEN_DOT, PAR_PAGES)
    }

    /// The same, with the turn that counts as open ground chosen (above 1 is never open, which the timing wants)
    /// and the size of ball that goes to the pool.
    fn walk_unless(mesh: &SculptMesh, pages: &[usize], dabs: &[(Vec3, f32)], open_dot: f32, par_pages: usize) -> Reach {
        // The vertex nearest each centre stands in for the point: the walk starts from it and its ring, each as far as it is from the
        // point itself. A dab with no vertex within its radius is left out.
        let mut balls: Vec<(Vec3, f32)> = Vec::with_capacity(dabs.len());
        let mut starts: Vec<u32> = Vec::with_capacity(dabs.len());
        for &(centre, radius) in dabs {
            let near = par_collect(pages, DAB_PAR, |&p| mesh.page_range(p).map(|v| (mesh.pos[v].distance_squared(centre), v as u32)).fold((f32::MAX, 0u32), |a, b| if b.0 < a.0 { b } else { a }));
            let (best, start) = near.into_iter().fold((f32::MAX, 0u32), |a, b| if b.0 < a.0 { b } else { a });
            if best < radius * radius {
                balls.push((centre, radius * radius));
                starts.push(start);
            }
        }
        let Some(&first) = starts.first() else { return Reach::Nothing };
        // The common case first: a ball of surface that faces one way, which needs no walk.
        let facing = mesh.nrm[first as usize];
        let turned = par_collect(pages, DAB_PAR, |&p| mesh.page_range(p).any(|v| mesh.nrm[v].dot(facing) < open_dot && balls.iter().any(|&(c, r2)| mesh.pos[v].distance_squared(c) < r2)));
        if !turned.into_iter().any(|t| t) {
            return Reach::Open;
        }
        let big = pages.len() >= par_pages;
        let limit = balls.iter().fold(0.0f32, |m, b| m.max(b.1)).sqrt() * STRETCH;
        let walk = Walk { mesh, limit, balls: &balls, starts: &starts, field: Field::new(mesh, pages), alone: !big };
        if big {
            walk.by_pages(pages);
        } else {
            walk.straight();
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
            Reach::Shared(inner, _) => inner.along(v, through_air),
        }
    }

    /// The distance the brush's falloff is measured by for vertex `v`, `through_air` being its distance
    /// from the dab through the air: never less than that, and more when the surface has to go round
    /// to get there. `None` when the surface doesn't reach it within the radius at all.
    #[inline]
    pub fn reach_of(&self, v: usize, through_air: f32) -> Option<f32> {
        match self {
            Reach::Open => Some(through_air),
            // The way from the walk's own start, less the way from there to this dab, and never less than the air's.
            Reach::Shared(inner, back) => inner.along(v, through_air).map(|g| through_air.max(g / STRETCH - back)),
            _ => self.along(v, through_air).map(|g| through_air.max(g / STRETCH)),
        }
    }

    /// What a dab `back` away from the place `anchor` was walked from may measure by: that walk, with the distance to it taken off.
    /// A ball of open ground or of nothing is the same for a dab inside it, so those need no wrapping. Only for a dab whose ball
    /// the walk's covers (the walk's radius at least this dab's, plus `back`).
    pub fn sharing(anchor: &Arc<Reach>, back: f32) -> Reach {
        match &**anchor {
            Reach::Nothing => Reach::Nothing,
            Reach::Open => Reach::Open,
            _ => Reach::Shared(anchor.clone(), back),
        }
    }

    #[cfg(test)]
    pub fn checksum(&self) -> u64 {
        match self {
            Reach::Walked(field) => field.dist.iter().map(|d| d.load(Relaxed)).enumerate().fold(0u64, |a, (i, d)| a.wrapping_add((d as u64).wrapping_mul(i as u64 | 1))),
            Reach::Shared(inner, _) => inner.checksum(),
            _ => 0,
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        match self {
            Reach::Walked(field) => field.dist.iter().filter(|d| f32::from_bits(d.load(Relaxed)).is_finite()).count(),
            Reach::Shared(inner, _) => inner.len(),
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
    fn a_run_of_close_dabs_shares_one_walk_and_a_stray_walks_alone() {
        let line = |gaps: &[f32]| -> Vec<(Vec3, f32)> {
            let mut x = 0.0;
            std::iter::once(0.0).chain(gaps.iter().map(|g| { x += g; x })).map(|x| (Vec3::new(x, 0.0, 0.0), 1.0)).collect()
        };
        // Five dabs a tenth of a radius apart: one group.
        let g = groups(&line(&[0.1, 0.1, 0.1, 0.1]));
        assert_eq!(g, vec![Group { dabs: vec![0, 1, 2, 3, 4] }]);
        // Spaced half a radius apart, a run goes on while a dab is within `SPAN` of its first, so three and then two.
        let g = groups(&line(&[0.5, 0.5, 0.5, 0.5]));
        assert_eq!(g, vec![Group { dabs: vec![0, 1, 2] }, Group { dabs: vec![3, 4] }]);
        // Every dab is in exactly one group, in the order they came.
        let seen: Vec<usize> = g.iter().flat_map(|g| g.dabs.iter().copied()).collect();
        assert_eq!(seen, vec![0, 1, 2, 3, 4]);
        // Far apart, each is a group of its own; or none at all.
        assert_eq!(groups(&line(&[2.0, 2.0])).len(), 3);
        assert!(groups(&[]).is_empty());
    }

    #[test]
    fn a_walk_for_a_run_measures_each_dab_nearly_as_its_own_does_and_keeps_the_other_sheet_out() {
        // The flat sheet, then the fold: three dabs 0.2 apart along the sheet, 0.4 of a radius.
        for (m, top) in [(flat(30, 0.1), 0.0), (folded(30, 0.1, 0.15), 0.15)] {
            let r = 0.5;
            let at = |x: f32| Vec3::new(1.2 + x, 1.5, top);
            let balls: Vec<(Vec3, f32)> = (0..3).map(|i| (at(0.2 * i as f32), r)).collect();
            let mut pages: Vec<usize> = balls.iter().flat_map(|&(c, r)| m.pages_near(c, r)).collect();
            pages.sort_unstable();
            pages.dedup();
            let shared = Arc::new(Reach::walk_run(&m, &pages, &balls));
            let mine = Reach::sharing(&shared, 0.0);
            let mut compared = 0;
            for &(member, _) in &balls {
                let own = Reach::walk(&m, &m.pages_near(member, r), member, r);
                for v in 0..m.pos.len() {
                    let air = m.pos[v].distance(member);
                    if air >= r {
                        continue;
                    }
                    let (a, b) = (own.reach_of(v, air), mine.reach_of(v, air));
                    match (a, b) {
                        (Some(a), Some(b)) => {
                            // Never further than the dab's own, and never much nearer.
                            assert!(b <= a + 0.02 * r && b >= a - 0.1 * r, "{a} against {b}");
                            compared += 1;
                        }
                        (Some(a), None) => assert!(a > 0.9 * r, "the walk lost a vertex the dab's own reached at {a}"),
                        (None, Some(b)) => assert!(b > 0.7 * r, "the walk let in a vertex the dab's own did not, at {b}"),
                        (None, None) => {}
                    }
                }
            }
            assert!(compared > 120, "{compared}");
        }
    }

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
            let straight = Reach::walk_unless(&m, &pages, &[(centre, r)], 2.0, usize::MAX);
            let by_pages = Reach::walk_unless(&m, &pages, &[(centre, r)], 2.0, 1);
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
    fn a_vertex_with_more_triangles_than_a_go_takes_still_walks_out_every_way() {
        // A hub of twelve triangles, a ring of twelve round it at one and another at two.
        let (mut pos, mut tris) = (vec![Vec3::ZERO], Vec::new());
        for ring in 1..=2 {
            for k in 0..12 {
                let a = std::f32::consts::TAU * k as f32 / 12.0;
                pos.push(Vec3::new(a.cos(), a.sin(), 0.0) * ring as f32);
            }
        }
        let at = |ring: u32, k: u32| 1 + (ring - 1) * 12 + k % 12;
        for k in 0..12 {
            tris.push([0, at(1, k), at(1, k + 1)]);
            tris.push([at(1, k), at(2, k), at(2, k + 1)]);
            tris.push([at(1, k), at(2, k + 1), at(1, k + 1)]);
        }
        let m = SculptMesh::new(pos, tris);
        assert!(m.tris_of(0).len() > LANES / 2);
        let reach = Reach::walk_unless(&m, &[0], &[(Vec3::ZERO, 2.5)], 2.0, usize::MAX);
        for ring in 1..=2u32 {
            for k in 0..12 {
                let d = reach.reach_of(at(ring, k) as usize, 0.0).expect("reached");
                assert!(d >= ring as f32 * 0.95 && d < ring as f32 * 1.1, "ring {ring} is {d} away");
            }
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
    /// `cargo test --release walk_run_timing -- --ignored --nocapture`: a frame's dabs (13, 0.4 of a radius apart along a line, as a fast
    /// stroke lays them) walked one each, and walked in runs as `groups` makes them, each walk on the one thread (`GEO_PAR=1` by pages),
    /// to say what the sharing saves in work. `RADIUS` (default 0.2) and `BARRO_BENCH` (the level, default 9) change the ball.
    #[test]
    #[ignore]
    fn walk_run_timing() {
        let level = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(9);
        let mut m = SculptMesh::icosphere(level, 1.0);
        for p in m.pos.iter_mut() {
            let q = *p * 9.0;
            *p *= 1.0 + 0.03 * (q.x.sin() * q.y.cos() + q.z.sin());
        }
        let all: Vec<u32> = (0..m.pos.len() as u32).collect();
        m.refresh_normals(&all);
        m.refit(&(0..m.pages.len()).collect::<Vec<_>>(), &all);
        let r = std::env::var("RADIUS").ok().and_then(|v| v.parse().ok()).unwrap_or(0.2f32);
        let par = if std::env::var_os("GEO_PAR").is_some() { PAR_PAGES } else { usize::MAX };
        let dabs: Vec<(Vec3, f32)> = (0..13).map(|i| (Vec3::new((i as f32 - 6.0) * 0.4 * r, 0.0, 1.0).normalize(), r)).collect();
        let pages_of = |balls: &[(Vec3, f32)]| {
            let mut pages: Vec<usize> = balls.iter().flat_map(|&(c, r)| m.pages_near(c, r)).collect();
            pages.sort_unstable();
            pages.dedup();
            pages
        };
        let report = |name: &str, runs: Vec<Vec<(Vec3, f32)>>| {
            let mut times = Vec::new();
            let mut reached = 0;
            for _ in 0..7 {
                let started = std::time::Instant::now();
                reached = runs.iter().map(|b| Reach::walk_unless(&m, &pages_of(b), b, 2.0, par).len()).sum::<usize>();
                times.push(started.elapsed().as_secs_f32() * 1000.0);
            }
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            println!("level {level} radius {r}, {name}: {} walks, {reached} reached, {:.2} ms (median of 7)", runs.len(), times[3]);
        };
        // The frame as `walks_ahead` walks it: two lines of dabs (a mirror pair), every group at once on the pool, each by pages or on its own thread.
        let lines: Vec<Vec<(Vec3, f32)>> = vec![dabs.clone(), dabs.iter().map(|&(c, r)| (Vec3::new(-c.x, c.y, c.z), r)).collect()];
        let frame: Vec<Vec<(Vec3, f32)>> = lines.iter().flat_map(|l| groups(l).into_iter().map(|g| g.dabs.iter().map(|&t| l[t]).collect::<Vec<_>>()).collect::<Vec<_>>()).collect();
        for par in [1usize, 12, 24, 48, 96, usize::MAX] {
            let mut times = Vec::new();
            for _ in 0..9 {
                let started = std::time::Instant::now();
                let _: usize = frame.par_iter().map(|b| Reach::walk_unless(&m, &pages_of(b), b, 2.0, par).len()).sum();
                times.push(started.elapsed().as_secs_f32() * 1000.0);
            }
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            println!("level {level} radius {r}, a frame of {} walks, by pages from {par} pages: {:.2} ms (median of 9)", frame.len(), times[4]);
        }
        report("one walk a dab", dabs.iter().map(|&d| vec![d]).collect());
        report("runs as grouped", groups(&dabs).iter().map(|g| g.dabs.iter().map(|&t| dabs[t]).collect()).collect());
    }

    /// One thread, the runs of a stroke's frame as grouped: the median of 15 and a checksum of the distances (it must not change when the walk is made cheaper).
    #[test]
    #[ignore]
    fn walk_point_cost() {
        let level = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(9);
        let mut m = SculptMesh::icosphere(level, 1.0);
        for p in m.pos.iter_mut() {
            let q = *p * 9.0;
            *p *= 1.0 + 0.03 * (q.x.sin() * q.y.cos() + q.z.sin());
        }
        let all: Vec<u32> = (0..m.pos.len() as u32).collect();
        m.refresh_normals(&all);
        m.refit(&(0..m.pages.len()).collect::<Vec<_>>(), &all);
        let r = std::env::var("RADIUS").ok().and_then(|v| v.parse().ok()).unwrap_or(0.2f32);
        let dabs: Vec<(Vec3, f32)> = (0..13).map(|i| (Vec3::new((i as f32 - 6.0) * 0.4 * r, 0.0, 1.0).normalize(), r)).collect();
        let runs: Vec<Vec<(Vec3, f32)>> = groups(&dabs).iter().map(|g| g.dabs.iter().map(|&t| dabs[t]).collect()).collect();
        let pages: Vec<Vec<usize>> = runs.iter().map(|b| {
            let mut p: Vec<usize> = b.iter().flat_map(|&(c, r)| m.pages_near(c, r)).collect();
            p.sort_unstable();
            p.dedup();
            p
        }).collect();
        // The thread's own run time (not the clock's), so other work on the machine doesn't count against it.
        let cpu = || std::fs::read_to_string("/proc/thread-self/schedstat").ok().and_then(|s| s.split_whitespace().next()?.parse::<u64>().ok()).unwrap_or(0) as f32 / 1e6;
        let (mut times, mut reached, mut sum) = (Vec::new(), 0, 0u64);
        for _ in 0..21 {
            let started = cpu();
            let walks: Vec<Reach> = runs.iter().zip(&pages).map(|(b, p)| Reach::walk_unless(&m, p, b, 2.0, usize::MAX)).collect();
            times.push(cpu() - started);
            reached = walks.iter().map(|w| w.len()).sum::<usize>();
            sum = walks.iter().map(|w| w.checksum()).fold(0u64, |a, b| a.wrapping_add(b));
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!("level {level} radius {r}: {} walks, {reached} reached, checksum {sum}, {:.2} ms thread time median, {:.2} min, {:.1} ns a point at the median", runs.len(), times[10], times[0], times[10] * 1e6 / reached as f32);
    }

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
                let reach = Reach::walk_unless(&m, &pages, &[(centre, r)], 2.0, if std::env::var_os("GEO_SERIAL").is_some() { usize::MAX } else { PAR_PAGES });
                times.push(started.elapsed().as_secs_f32() * 1000.0);
                n = reach.len();
                inside = (0..m.pos.len()).filter(|&v| m.pos[v].distance(centre) < r).count();
            }
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            println!("level {level} radius {r}: {n} reached of {inside} in the ball, walk {:.2} ms (median of 9)", times[4]);
        }
    }
}
