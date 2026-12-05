//! A stamp laid a few pages at a time, over as many frames as it takes. A stamp dragged out to the size of the whole ball at level 9 asks 26 ms of the
//! brush and 170 ms of normals in one frame, so the lay goes over the pages in slices that fit a frame: the normal the stamp stands on is found first,
//! then each slice takes its pages back to where the stroke found them and lays the stamp on them, and the frame's normals and upload cover just those
//! pages. A lay of another size (the drag went on) waits until the one in hand is whole, so no frame shows two sizes at once on one page.
//!
//! With dynamic topology on, the points under the stamp are split to the detail first (before the first lay, and again when the drag lets go, once the
//! lay has been taken back, since a point born on laid clay would be born in the wrong place), so a thin horn made on coarse clay has the points it needs.

use std::time::{Duration, Instant};

use super::*;

/// A footprint of this many pages or fewer is laid in one go, as the frame it is asked in (about 3 ms of brush and normals at level 9).
pub const DIRECT_PAGES: usize = 40;

/// How long a frame may spend splitting under a stamp that is laid in one go.
const SPLIT_MS: Duration = Duration::from_millis(3);

/// A call that splits fewer edges than this has done the splitting (see `stamp_split`).
const SPLIT_TAIL: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    /// The pages the last lay changed go back to where the stroke found them (before a split, which must find the clay as it was).
    Restore,
    /// Edges longer than the detail, under the stamp, are split.
    Split,
    /// The normal each copy stands on is found.
    Surface,
    /// The stamp is laid.
    Lay,
}

/// Where one copy of the stamp lands, and the normal it stands on.
struct Site {
    k: usize,
    centre: Vec3,
    sums: (Vec3, Vec3, f32),
    normal: Option<Vec3>,
    held: Option<u16>,
}

/// A lay in hand.
pub struct Sweep {
    dab: Dab,
    way: Vec3,
    stage: Stage,
    sites: Vec<Site>,
    reaching: bool,
    /// The pages to go over, and whether the stamp lies on each (the others, where the last lay was, are only taken back).
    pages: Vec<(usize, bool)>,
    at: usize,
}

impl Stroke {
    /// Whether this stroke's stamp can be laid over several frames (backface masking and the topological walk each look at the whole footprint at once).
    pub fn stamp_sweepable(&self) -> bool {
        self.tool == Tool::Stamp && self.vdm.is_some() && !self.auto.backface && !self.auto.topological
    }

    /// Whether a stamp this big is laid over several frames: its footprint, with the pages the last lay changed, is more pages than `DIRECT_PAGES`.
    pub fn stamp_sliced(&mut self, mesh: &SculptMesh, dab: Dab) -> bool {
        if !self.stamp_sweepable() {
            return false;
        }
        if !self.sliced {
            let search = dab.radius * self.reach_of();
            let mut pages = self.laid.clone();
            for (_, at) in self.landings(dab.centre, dab.radius) {
                pages.extend(mesh.pages_near(at, search));
            }
            pages.sort_unstable();
            pages.dedup();
            self.sliced = pages.len() > DIRECT_PAGES;
        }
        self.sliced
    }

    /// Whether a lay is in hand.
    pub fn stamp_sweeping(&self) -> bool {
        self.sweep.is_some()
    }

    /// Whether the points under a stamp of this size and place are already split to the detail.
    pub fn stamp_refined(&self, dab: Dab) -> bool {
        self.landings(dab.centre, dab.radius).iter().all(|&(_, at)| self.refined.iter().any(|&(c, r)| c.distance(at) + dab.radius <= r * 1.001))
    }

    /// Whether dynamic topology is on for this stroke.
    pub fn stamp_splits(&self) -> bool {
        self.topo.is_some()
    }

    /// Takes up laying `dab` (the stamp it has, turned the way it is told now). `split` has the points under it split to the detail first, if the stroke has
    /// dynamic topology and they are not yet. Whatever lay was in hand is let go (the caller waits for it to be whole before asking for another).
    pub fn stamp_sweep_begin(&mut self, mesh: &SculptMesh, dab: Dab, split: bool) {
        let landings = self.landings(dab.centre, dab.radius);
        let way = self.turn.or(self.lean).or(self.view_way).unwrap_or(Vec3::ZERO);
        if self.auto.face_set {
            for &(k, at) in &landings {
                if self.held.len() <= k {
                    self.held.resize(k + 1, None);
                }
                if self.held[k].is_none() {
                    self.held[k] = Some(set_under(mesh, at, dab.radius));
                }
            }
        }
        let sites: Vec<Site> = landings.iter().map(|&(k, centre)| Site { k, centre, sums: (Vec3::ZERO, Vec3::ZERO, 0.0), normal: self.stamp_normals.get(k).copied().flatten(), held: self.held.get(k).copied().flatten() }).collect();
        let search = dab.radius * self.reach_of();
        let reaching = landings.iter().enumerate().any(|(i, a)| landings[i + 1..].iter().any(|b| a.1.distance(b.1) < search * 2.0));
        let split = split && self.topo.is_some() && !self.stamp_refined(dab);
        let stage = if !split {
            Stage::Surface
        } else if self.laid.is_empty() {
            Stage::Split
        } else {
            Stage::Restore
        };
        let pages = if stage == Stage::Restore { self.laid.iter().map(|&p| (p, false)).collect() } else { Vec::new() };
        self.sweep = Some(Box::new(Sweep { dab, way, stage, sites, reaching, pages, at: 0 }));
    }

    /// Carries the lay in hand on for about `budget` (none: to the end, however long), `unit` pages at a time. Returns true when the stamp is whole on the clay
    /// (or there was no lay), and false when it has more to do: the caller sends the pages it changed and asks again next frame.
    pub fn stamp_sweep_step(&mut self, mesh: &mut SculptMesh, dirty: &mut Dirty, budget: Option<Duration>, unit: usize) -> bool {
        let Some(mut sw) = self.sweep.take() else { return true };
        let began = Instant::now();
        let unit = unit.max(1);
        loop {
            match sw.stage {
                Stage::Restore => {
                    let end = (sw.at + unit).min(sw.pages.len());
                    let pages: Vec<usize> = sw.pages[sw.at..end].iter().map(|p| p.0).collect();
                    self.take_back(mesh, &pages, dirty);
                    sw.at = end;
                    if end == sw.pages.len() {
                        self.laid.clear();
                        sw.stage = Stage::Split;
                        sw.at = 0;
                        sw.pages.clear();
                        // The frame's normals settle the clay as it was before the points are split.
                        self.sweep = Some(sw);
                        return false;
                    }
                }
                Stage::Split => {
                    // A split is never done in one go, however small the stamp (a coarse patch under a big detail is thousands of splits): a few milliseconds a frame.
                    let more = self.stamp_split(mesh, &sw, dirty, Some(budget.map_or(SPLIT_MS, |b| b.saturating_sub(began.elapsed()).max(Duration::from_micros(500)))));
                    if !more {
                        for s in &sw.sites {
                            self.refined.push((s.centre, sw.dab.radius));
                        }
                        sw.stage = Stage::Surface;
                    }
                    // The points just made get their normals from the frame's finish before the normal the stamp stands on is read from them.
                    self.sweep = Some(sw);
                    return false;
                }
                Stage::Surface => {
                    if sw.pages.is_empty() && sw.at == 0 {
                        // The pages, from the mesh as it is now (a split may have added some): the stamp's footprint, and where the last lay was.
                        let search = sw.dab.radius * self.reach_of();
                        let mut on: Vec<usize> = sw.sites.iter().flat_map(|s| mesh.pages_near(s.centre, search)).collect();
                        on.sort_unstable();
                        on.dedup();
                        let mut all: Vec<(usize, bool)> = on.iter().map(|&p| (p, true)).collect();
                        all.extend(self.laid.iter().filter(|p| on.binary_search(p).is_err()).map(|&p| (p, false)));
                        all.sort_unstable();
                        sw.pages = all;
                    }
                    // The normal each copy stands on is found at the stroke's first lay and kept.
                    if sw.sites.iter().all(|s| s.normal.is_some()) {
                        sw.stage = Stage::Lay;
                        sw.at = 0;
                        continue;
                    }
                    let end = (sw.at + unit).min(sw.pages.len());
                    let pages: Vec<usize> = sw.pages[sw.at..end].iter().filter(|p| p.1).map(|p| p.0).collect();
                    for s in &mut sw.sites {
                        let (n, p, w) = self.surface_sums(mesh, &pages, 4, Dab { centre: s.centre, ..sw.dab }, None, None);
                        s.sums = (s.sums.0 + n, s.sums.1 + p, s.sums.2 + w);
                    }
                    sw.at = end;
                    if end == sw.pages.len() {
                        for s in &mut sw.sites {
                            if s.normal.is_none() {
                                s.normal = (s.sums.2 > 1e-6).then(|| s.sums.0.normalize_or(Vec3::Y));
                            }
                            if self.stamp_normals.len() <= s.k {
                                self.stamp_normals.resize(s.k + 1, None);
                            }
                            self.stamp_normals[s.k] = s.normal;
                        }
                        sw.stage = Stage::Lay;
                        sw.at = 0;
                    }
                }
                Stage::Lay => {
                    let end = (sw.at + unit).min(sw.pages.len());
                    let chunk = &sw.pages[sw.at..end];
                    let all: Vec<usize> = chunk.iter().map(|p| p.0).collect();
                    let on: Vec<usize> = chunk.iter().filter(|p| p.1).map(|p| p.0).collect();
                    self.take_back(mesh, &all, dirty);
                    let moves = self.sweep_moves(mesh, &sw, &on);
                    for &m in &moves {
                        if !m.fresh.is_nan() {
                            self.before.curve[m.v as usize] = m.fresh;
                        }
                        if m.w_sum <= 0.0 {
                            continue;
                        }
                        let v = m.v as usize;
                        self.before.keep(m.v, mesh.pos[v], mesh.nrm[v], &mesh.layers);
                        mesh.pos[v] += m.delta();
                        dirty.note(m.v);
                    }
                    sw.at = end;
                    if end == sw.pages.len() {
                        self.laid = sw.pages.iter().filter(|p| p.1).map(|p| p.0).collect();
                        return true;
                    }
                }
            }
            if budget.is_some_and(|b| began.elapsed() >= b) {
                break;
            }
        }
        self.sweep = Some(sw);
        false
    }

    /// Puts every kept point on these pages back where the stroke found it.
    fn take_back(&self, mesh: &mut SculptMesh, pages: &[usize], dirty: &mut Dirty) {
        let before = &self.before;
        for &p in pages {
            for v in mesh.page_range(p) {
                if before.seen[v] == before.stamp {
                    let was = before.pos[before.slot[v] as usize];
                    if mesh.pos[v] != was {
                        mesh.pos[v] = was;
                        dirty.note(v as u32);
                    }
                }
            }
        }
    }

    /// What each copy of the stamp asks of these pages, the copies that reach one another merged so the seam isn't laid twice.
    fn sweep_moves(&self, mesh: &SculptMesh, sw: &Sweep, pages: &[usize]) -> Vec<Move> {
        if pages.is_empty() {
            return Vec::new();
        }
        let mut lists: Vec<Vec<Move>> = sw
            .sites
            .iter()
            .map(|s| match s.normal {
                Some(normal) => {
                    let t = &self.copies[s.k];
                    self.stamp_moves_with(mesh, pages, 4, Dab { centre: s.centre, ..sw.dab }, None, normal, t.transform_vector3(sw.way), t.matrix3.determinant() < 0.0, s.held)
                }
                None => Vec::new(),
            })
            .collect();
        if sw.reaching {
            while lists.len() > 1 {
                let mut next = Vec::with_capacity(lists.len().div_ceil(2));
                let mut it = lists.into_iter();
                while let Some(a) = it.next() {
                    next.push(match it.next() {
                        Some(b) => merge_moves(a, b),
                        None => a,
                    });
                }
                lists = next;
            }
        }
        lists.into_iter().next().unwrap_or_default()
    }

    /// Splits what is longer than the detail under each copy of the stamp (no joining: the lay is taken back and laid again on the points as they are, and
    /// a point that was joined away would be one it lays on). Returns true while there is more to split (it is called again next frame, after the normals).
    fn stamp_split(&mut self, mesh: &mut SculptMesh, sw: &Sweep, dirty: &mut Dirty, budget: Option<Duration>) -> bool {
        let Some((settings, topo)) = &mut self.topo else { return false };
        let began = Instant::now();
        let target = settings.target(sw.dab.radius);
        self.before.grow(mesh.pos.len());
        dirty.grow(mesh.pos.len());
        // One call for each copy, and then the frame's normals before the next: the points a call makes are placed by the normals round them, and the ones it
        // has just made have none yet (called again at once they were put off the surface, which made edges to split, which...).
        let mut changed = false;
        let mut splits = 0;
        for s in &sw.sites {
            // What is left of the frame's time goes to the call (a call that is given less spends it finding what to split).
            topo.budget = budget.map(|b| b.saturating_sub(began.elapsed()).max(Duration::from_micros(500)));
            let made = topo.splits;
            changed |= topo.dab(mesh, s.centre, sw.dab.radius, target, false, &mut self.before, dirty);
            splits += topo.splits - made;
            topo.budget = None;
            self.before.grow(mesh.pos.len());
            dirty.grow(mesh.pos.len());
        }
        // Done when a call finds next to nothing to split: a split can leave a turned edge that is longer than the detail, and that one split again, without end, so the tail
        // of a few edges a call is left as it is.
        changed && splits >= SPLIT_TAIL
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vdm::MadeStamp;

    /// A flat sheet, 2 across, `n` squares each way.
    fn flat(n: usize) -> SculptMesh {
        let pos: Vec<Vec3> = (0..=n).flat_map(|j| (0..=n).map(move |i| Vec3::new(-1.0 + 2.0 * i as f32 / n as f32, -1.0 + 2.0 * j as f32 / n as f32, 0.0))).collect();
        let id = |i: usize, j: usize| (j * (n + 1) + i) as u32;
        let tris = (0..n).flat_map(|j| (0..n).map(move |i| (i, j))).flat_map(|(i, j)| [[id(i, j), id(i + 1, j), id(i + 1, j + 1)], [id(i, j), id(i + 1, j + 1), id(i, j + 1)]]).collect();
        let mut m = SculptMesh::new(pos, tris);
        settle(&mut m);
        m
    }

    fn settle(m: &mut SculptMesh) {
        let all: Vec<u32> = (0..m.pos.len() as u32).collect();
        m.refresh_normals(&all);
        m.refit(&(0..m.pages.len()).collect::<Vec<_>>(), &all);
    }

    fn stroke(m: &SculptMesh) -> Stroke {
        let mut s = Stroke::begin(Tool::Stamp, m, Before::default());
        s.stamp_with(Arc::new(Vdm::made(MadeStamp::Horn)));
        s.stamp_turn(Some(Vec3::X));
        s
    }

    fn unlimited() -> Box<crate::topo::Topo> {
        let mut topo = Box::<crate::topo::Topo>::default();
        topo.unlimited = true;
        topo
    }

    fn dab(radius: f32) -> Dab {
        Dab { centre: Vec3::ZERO, radius, strength: 1.0, invert: false }
    }

    /// Lays `dab` the way the window does, a unit of `unit` pages a frame (no time to spend: one unit a frame), the frame's normals between; returns how many frames.
    fn sweep(s: &mut Stroke, m: &mut SculptMesh, dab: Dab, split: bool, unit: usize) -> usize {
        s.stamp_sweep_begin(m, dab, split);
        let mut dirty = Dirty::default();
        for frame in 1..10_000 {
            dirty.begin(m.pos.len());
            let done = s.stamp_sweep_step(m, &mut dirty, Some(Duration::ZERO), unit);
            dirty.finish(m);
            if done {
                return frame;
            }
        }
        panic!("the lay never finished");
    }

    #[test]
    fn a_stamp_laid_a_few_pages_a_frame_is_the_stamp_laid_in_one_go() {
        let mut whole = flat(160);
        let mut sliced = flat(160);
        assert!(whole.pages.len() > 10);
        let mut a = stroke(&whole);
        let mut d = Dirty::default();
        d.begin(whole.pos.len());
        a.restamp(&mut whole, dab(0.6), &mut d);
        d.finish(&mut whole);
        let mut b = stroke(&sliced);
        let frames = sweep(&mut b, &mut sliced, dab(0.6), false, 2);
        assert!(frames > 3, "it took {frames} frames");
        let worst = whole.pos.iter().zip(&sliced.pos).map(|(a, b)| a.distance(*b)).fold(0.0, f32::max);
        assert!(worst < 1e-5, "{worst} apart");
        assert!(sliced.pos.iter().any(|p| p.z > 0.1));
    }

    #[test]
    fn a_lay_of_another_size_takes_the_last_back_and_leaves_no_trace_of_it() {
        let mut m = flat(160);
        let before = m.pos.clone();
        let mut s = stroke(&m);
        sweep(&mut s, &mut m, dab(0.8), false, 3);
        sweep(&mut s, &mut m, dab(0.3), false, 3);
        // As if the small one had been laid alone.
        let mut alone = flat(160);
        let mut t = stroke(&alone);
        sweep(&mut t, &mut alone, dab(0.3), false, 3);
        let worst = m.pos.iter().zip(&alone.pos).map(|(a, b)| a.distance(*b)).fold(0.0, f32::max);
        assert!(worst < 1e-5, "{worst} apart");
        // And undo (the kept points) takes it all back.
        for (&v, &p) in s.before.verts.iter().zip(&s.before.pos) {
            m.pos[v as usize] = p;
        }
        assert_eq!(m.pos, before);
    }

    #[test]
    fn a_footprint_of_many_pages_is_laid_over_frames_and_a_small_one_is_not() {
        let m = flat(300);
        let mut s = stroke(&m);
        assert!(!s.stamp_sliced(&m, dab(0.1)));
        assert!(s.stamp_sliced(&m, dab(1.5)));
        // Once the stroke has gone over to it, it stays so.
        assert!(s.stamp_sliced(&m, dab(0.05)));
    }

    #[test]
    fn dynamic_topology_gives_a_horn_on_coarse_clay_the_points_its_tip_needs() {
        let tip_of = |split: bool| {
            let mut m = flat(14);
            let mut s = stroke(&m);
            if split {
                let settings = crate::topo::Settings { on: true, detail: 40.0, collapse: false, ..Default::default() };
                s.dyntopo(settings, unlimited(), &mut m);
            }
            let tris = m.tris.len();
            let frames = sweep(&mut s, &mut m, dab(0.5), split, 4);
            // How many points stand high in the horn: the tip of a thin horn is a few points on coarse clay and many on fine.
            let top = m.pos.iter().filter(|p| p.z > 0.25).count() as f32;
            (m.tris.len() - tris, top, frames)
        };
        let (plain_new, plain_top, _) = tip_of(false);
        let (split_new, split_top, frames) = tip_of(true);
        assert_eq!(plain_new, 0);
        assert!(split_new > 100, "only {split_new} triangles were made");
        assert!(split_top > plain_top * 3.0, "{split_top} points stand high with the split and {plain_top} without");
        assert!(frames > 2);
    }

    #[test]
    fn splitting_is_done_once_for_a_footprint_and_not_again_inside_it() {
        let mut m = flat(14);
        let mut s = stroke(&m);
        let settings = crate::topo::Settings { on: true, detail: 40.0, collapse: false, ..Default::default() };
        s.dyntopo(settings, unlimited(), &mut m);
        sweep(&mut s, &mut m, dab(0.5), true, 4);
        let tris = m.tris.len();
        assert!(s.stamp_refined(dab(0.4)));
        assert!(!s.stamp_refined(dab(0.9)));
        sweep(&mut s, &mut m, dab(0.4), true, 4);
        assert_eq!(m.tris.len(), tris);
        // Grown, and let go: the lay is taken back, the bigger footprint split, and laid again.
        sweep(&mut s, &mut m, dab(0.9), true, 4);
        assert!(m.tris.len() > tris);
        assert!(s.stamp_refined(dab(0.9)));
    }

    #[test]
    fn a_stamp_let_go_after_a_drag_splits_the_bigger_footprint_on_the_clay_as_it_was() {
        // The window's order on a coarse ball: split and lay at the press, lay bigger over the drag, let go (take back, split the bigger footprint, lay again). A point
        // made by a split has no place from before the stroke, and mustn't be taken back to what its slot held (the origin): that made spikes, which made edges to
        // split, without end.
        let mut m = SculptMesh::icosphere(4, 1.0);
        let mut s = stroke(&m);
        let settings = crate::topo::Settings { on: true, detail: 60.0, collapse: false, ..Default::default() };
        s.dyntopo(settings, unlimited(), &mut m);
        let at = Vec3::Z;
        let lay = |s: &mut Stroke, m: &mut SculptMesh, radius: f32, split: bool| {
            let d = Dab { centre: at, radius, strength: 1.0, invert: false };
            sweep(s, m, d, split, 8)
        };
        lay(&mut s, &mut m, 0.229, true);
        let first = m.tris.len();
        lay(&mut s, &mut m, 0.4, false);
        lay(&mut s, &mut m, 0.573, false);
        assert_eq!(m.tris.len(), first, "a lay in the drag splits nothing");
        let frames = lay(&mut s, &mut m, 0.573, true);
        assert!(frames < 100, "it took {frames} frames");
        assert!(m.tris.len() > first && m.tris.len() < first * 4, "{first} then {} triangles", m.tris.len());
        // Every point is on the ball or lifted by the stamp, none flung to the origin.
        let lost = (0..m.pos.len()).filter(|&v| m.alive(v) && m.pos[v].length() < 0.5).count();
        assert_eq!(lost, 0);
    }
}
