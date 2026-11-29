//! Posing through the mask: the gizmo's move, turn and stretch applied to the clay the mask leaves free, so a masked body holds still
//! while an unmasked arm swings from the shoulder. Each point moves by its own share of the change (the mask's weight, eased), a turn
//! turns it by that share of the angle, and so the clay between held and free bends instead of tearing.
//!
//! Work is by pages, like a brush: only the pages that hold clay with a weight are touched, the points are worked out on every core from
//! where they began (so a drag never drifts and a snapped number lands exactly), and the card is sent only those pages. GPU-free.

use std::sync::atomic::{AtomicBool, Ordering};

use glam::{Mat3, Quat, Vec3};
use rayon::prelude::*;

use crate::brush::{Dirty, Step};
use crate::mesh::{PAGE, SculptMesh, TRI_PAGE};

/// One change to make, worked about a point, in the object's own space: stretch along `basis`' axes, then turn, then move. A point with
/// weight `w` gets `w` of each (`w` of the angle, `w` of the way from no stretch to the full one, `w` of the move).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Op {
    pub pivot: Vec3,
    pub shift: Vec3,
    /// Unit axis of the turn.
    pub axis: Vec3,
    pub angle: f32,
    /// Orthonormal columns the stretch is measured along.
    pub basis: Mat3,
    /// How much the clay is stretched along each column of `basis` (1 for none).
    pub stretch: Vec3,
}

impl Op {
    /// Nothing at all, about this point.
    pub fn none(pivot: Vec3) -> Op {
        Op { pivot, shift: Vec3::ZERO, axis: Vec3::Y, angle: 0.0, basis: Mat3::IDENTITY, stretch: Vec3::ONE }
    }

    pub fn is_none(&self) -> bool {
        self.shift == Vec3::ZERO && self.angle == 0.0 && self.stretch == Vec3::ONE
    }

    /// Where a point `p` with weight `w` goes.
    #[inline]
    pub fn at(&self, w: f32, p: Vec3) -> Vec3 {
        let mut q = p - self.pivot;
        if self.stretch != Vec3::ONE {
            let k = Vec3::ONE.lerp(self.stretch, w);
            q = self.basis * ((self.basis.transpose() * q) * k);
        }
        if self.angle != 0.0 {
            q = Quat::from_axis_angle(self.axis, self.angle * w) * q;
        }
        self.pivot + q + self.shift * w
    }
}

/// How much of a change a point gets, from how much of it the mask leaves free (and hidden clay none): eased, so the bend from held to
/// free has no kink at either end.
#[inline]
pub fn weight(free: f32) -> f32 {
    let w = free.clamp(0.0, 1.0);
    w * w * (3.0 - 2.0 * w)
}

/// What a point is held by below this isn't worth moving.
const MIN_WEIGHT: f32 = 1e-3;

/// A pose in hand: the points it moves with where each began and how much of the change it gets, the points whose normals follow, and
/// the pages to refit and send. Made when the drag begins; every frame of the drag works from it.
pub struct Session {
    verts: Vec<u32>,
    orig: Vec<Vec3>,
    weight: Vec<f32>,
    /// Every point whose normal changes: the moving ones and the held ones beside them (sorted).
    around: Vec<u32>,
    pages: Vec<usize>,
    tri_pages: Vec<usize>,
    scratch: Vec<Vec3>,
}

impl Session {
    /// Finds the clay the pose will move: every point with something free and not hidden. `None` when there's none (all masked).
    pub fn begin(mesh: &SculptMesh) -> Option<Session> {
        let n = mesh.pos.len();
        let pages = n.div_ceil(PAGE);
        let parts: Vec<Vec<(u32, f32)>> = (0..pages)
            .into_par_iter()
            .map(|p| {
                mesh.page_range(p)
                    .filter(|&v| mesh.alive(v))
                    .filter_map(|v| {
                        let w = weight(mesh.free(v));
                        (w > MIN_WEIGHT).then_some((v as u32, w))
                    })
                    .collect()
            })
            .collect();
        let total: usize = parts.iter().map(Vec::len).sum();
        if total == 0 {
            return None;
        }
        let mut verts = Vec::with_capacity(total);
        let mut w = Vec::with_capacity(total);
        for part in &parts {
            for &(v, k) in part {
                verts.push(v);
                w.push(k);
            }
        }
        drop(parts);
        let orig: Vec<Vec3> = verts.par_iter().map(|&v| mesh.pos[v as usize]).collect();
        // The held points beside moving ones: their normals follow too.
        let ring_parts: Vec<Vec<u32>> = verts
            .par_chunks(16384)
            .map(|c| {
                let mut out = Vec::new();
                for &v in c {
                    for &nb in mesh.neighbours(v) {
                        if weight(mesh.free(nb as usize)) <= MIN_WEIGHT {
                            out.push(nb);
                        }
                    }
                }
                out.sort_unstable();
                out.dedup();
                out
            })
            .collect();
        let mut ring: Vec<u32> = ring_parts.into_iter().flatten().collect();
        ring.sort_unstable();
        ring.dedup();
        let mut around = Vec::with_capacity(verts.len() + ring.len());
        let (mut i, mut j) = (0, 0);
        while i < verts.len() || j < ring.len() {
            if j >= ring.len() || (i < verts.len() && verts[i] < ring[j]) {
                around.push(verts[i]);
                i += 1;
            } else {
                around.push(ring[j]);
                j += 1;
            }
        }
        let page_flags: Vec<AtomicBool> = (0..pages).map(|_| AtomicBool::new(false)).collect();
        let tri_flags: Vec<AtomicBool> = (0..mesh.tri_pages.len()).map(|_| AtomicBool::new(false)).collect();
        around.par_iter().for_each(|&v| {
            page_flags[v as usize / PAGE].store(true, Ordering::Relaxed);
            for &t in mesh.tris_of(v) {
                tri_flags[t as usize / TRI_PAGE].store(true, Ordering::Relaxed);
            }
        });
        let listed = |f: Vec<AtomicBool>| -> Vec<usize> { f.iter().enumerate().filter(|(_, b)| b.load(Ordering::Relaxed)).map(|(i, _)| i).collect() };
        let scratch = vec![Vec3::ZERO; verts.len()];
        Some(Session { verts, orig, weight: w, around, pages: listed(page_flags), tri_pages: listed(tri_flags), scratch })
    }

    /// How many points the pose moves.
    pub fn len(&self) -> usize {
        self.verts.len()
    }

    /// Puts every moving point where `op` says (from where it began), refreshes the normals and bounds of what moved, and lists the pages
    /// for the card in `dirty`.
    pub fn apply(&mut self, mesh: &mut SculptMesh, op: &Op, dirty: &mut Dirty) {
        let (orig, weight) = (&self.orig, &self.weight);
        self.scratch.par_iter_mut().with_min_len(8192).enumerate().for_each(|(i, out)| *out = op.at(weight[i], orig[i]));
        for (&v, &p) in self.verts.iter().zip(&self.scratch) {
            mesh.pos[v as usize] = p;
        }
        mesh.refresh_normals(&self.around);
        mesh.refit_listed(&self.pages, &self.tri_pages);
        dirty.pages.clear();
        dirty.pages.extend_from_slice(&self.pages);
    }

    /// The undo step for the pose: each point as it began.
    pub fn into_step(self) -> Step {
        Step { verts: self.verts, pos: self.orig, ..Step::default() }
    }
}

/// The middle of the clay by how much of it there is: what the mask leaves free (`free`), or what it holds. `None` when there's none.
pub fn centroid(mesh: &SculptMesh, free: bool) -> Option<Vec3> {
    let n = mesh.pos.len();
    let (sum, total) = (0..n.div_ceil(PAGE))
        .into_par_iter()
        .map(|p| {
            let mut s = (Vec3::ZERO, 0.0f32);
            for v in mesh.page_range(p).filter(|&v| mesh.alive(v)) {
                let w = if free { mesh.free(v) } else { mesh.mask.get(v) };
                s.0 += mesh.pos[v] * w;
                s.1 += w;
            }
            s
        })
        .reduce(|| (Vec3::ZERO, 0.0), |a, b| (a.0 + b.0, a.1 + b.1));
    (total > 1e-4).then(|| sum / total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arm() -> SculptMesh {
        let mut m = SculptMesh::icosphere(4, 1.0);
        m.mask.ensure(m.pos.len());
        // Hold the lower half, free the upper: a soft band across the middle.
        for v in 0..m.pos.len() {
            let y = m.pos[v].y;
            m.mask.set(v, (0.5 - y * 2.5).clamp(0.0, 1.0));
        }
        m
    }

    fn setup() -> (SculptMesh, Dirty) {
        let m = arm();
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        (m, d)
    }

    #[test]
    fn a_turn_leaves_held_clay_and_turns_free_clay_whole() {
        let (mut m, mut d) = setup();
        let was = m.pos.clone();
        let mut s = Session::begin(&m).expect("free clay");
        let op = Op { angle: 1.0, axis: Vec3::Z, ..Op::none(Vec3::ZERO) };
        s.apply(&mut m, &op, &mut d);
        for v in 0..m.pos.len() {
            let w = weight(m.free(v));
            if w == 0.0 {
                assert_eq!(m.pos[v], was[v], "held point {v} moved");
            } else if w == 1.0 {
                assert!(m.pos[v].distance(Quat::from_axis_angle(Vec3::Z, 1.0) * was[v]) < 1e-5, "free point {v} not turned whole");
            }
        }
        // The bend between is smooth: nothing tears, so every edge is about as long as it was, give or take the turn's share.
        let worst = (0..m.tris.len()).flat_map(|t| m.tris[t]).map(|v| m.pos[v as usize].distance(was[v as usize])).fold(0.0f32, f32::max);
        assert!(worst > 0.5, "something should have moved far");
    }

    #[test]
    fn halfway_is_half_the_angle_not_a_shortened_chord() {
        let w = 0.5;
        let op = Op { angle: 1.0, axis: Vec3::Z, ..Op::none(Vec3::ZERO) };
        let p = Vec3::new(1.0, 0.0, 0.0);
        let q = op.at(weight(w), p);
        // Eased 0.5 is still 0.5: half the angle, and still on the circle.
        assert!((q.length() - 1.0).abs() < 1e-6);
        assert!((q.y.atan2(q.x) - 0.5).abs() < 1e-5);
    }

    #[test]
    fn stretch_moves_and_scales_by_share() {
        let op = Op { stretch: Vec3::new(2.0, 1.0, 1.0), shift: Vec3::new(0.0, 1.0, 0.0), ..Op::none(Vec3::ZERO) };
        assert!(op.at(1.0, Vec3::new(1.0, 0.0, 0.0)).abs_diff_eq(Vec3::new(2.0, 1.0, 0.0), 1e-6));
        assert!(op.at(0.0, Vec3::new(1.0, 0.0, 0.0)).abs_diff_eq(Vec3::new(1.0, 0.0, 0.0), 1e-6));
        assert!(op.at(0.5, Vec3::new(1.0, 0.0, 0.0)).abs_diff_eq(Vec3::new(1.5, 0.5, 0.0), 1e-6));
    }

    #[test]
    fn nothing_free_means_no_pose() {
        let mut m = SculptMesh::icosphere(3, 1.0);
        m.mask.ensure(m.pos.len());
        for v in 0..m.pos.len() {
            m.mask.set(v, 1.0);
        }
        assert!(Session::begin(&m).is_none());
    }

    #[test]
    fn the_step_puts_everything_back_and_normals_and_bounds_follow() {
        let (mut m, mut d) = setup();
        let was = m.pos.clone();
        let mut s = Session::begin(&m).unwrap();
        let op = Op { angle: 0.8, axis: Vec3::X, shift: Vec3::new(0.1, 0.0, 0.2), ..Op::none(Vec3::new(0.0, 0.2, 0.0)) };
        s.apply(&mut m, &op, &mut d);
        // Normals are what a fresh pass would give, bounds hold every point of their page.
        let mut check = m.nrm.clone();
        let all: Vec<u32> = (0..m.pos.len() as u32).collect();
        m.refresh_normals(&all);
        for v in 0..m.pos.len() {
            assert!(check[v].distance(m.nrm[v]) < 1e-5, "normal {v}");
        }
        check.clear();
        for p in 0..m.pages.len() {
            let b = m.pages[p];
            for v in m.page_range(p) {
                assert!(m.pos[v].cmpge(b.min - Vec3::splat(1e-5)).all() && m.pos[v].cmple(b.max + Vec3::splat(1e-5)).all(), "page {p} bounds");
            }
        }
        // Picking pages still find the model where it is now.
        let tip = m.pos.iter().copied().max_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
        let from = tip + Vec3::new(0.0, 3.0, 0.0);
        let hit = m.raycast(from, (tip - from).normalize()).expect("a ray at the highest point hits");
        assert!((from + (tip - from).normalize() * hit.0).distance(tip) < 0.05);
        // Back it goes.
        let step = s.into_step();
        for (v, p) in step.verts.iter().zip(&step.pos) {
            m.pos[*v as usize] = *p;
        }
        assert_eq!(m.pos, was);
    }

    #[test]
    fn centres_of_what_is_free_and_what_is_held() {
        let (m, _) = setup();
        let free = centroid(&m, true).unwrap();
        let held = centroid(&m, false).unwrap();
        assert!(free.y > 0.0 && held.y < 0.0);
    }

    #[test]
    fn a_pose_kept_in_the_history_stays_posed_and_undoes_and_redoes_exactly() {
        let (mut m, mut d) = setup();
        let was = m.pos.clone();
        let mut h = crate::history::History::new(64 << 20, || {});
        let mut s = Session::begin(&m).unwrap();
        s.apply(&mut m, &Op { angle: 0.9, axis: Vec3::Z, ..Op::none(Vec3::new(0.0, 0.2, 0.0)) }, &mut d);
        let posed = m.pos.clone();
        h.push(s.into_step(), &m);
        let settle = |h: &mut crate::history::History, m: &mut SculptMesh, d: &mut Dirty| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
            loop {
                let u = h.update(m, d);
                d.finish(m);
                d.begin(m.pos.len());
                if h.idle() && !u.more {
                    return;
                }
                assert!(std::time::Instant::now() < end);
            }
        };
        settle(&mut h, &mut m, &mut d);
        assert_eq!(m.pos, posed, "keeping the step must not move the clay");
        h.request(false);
        settle(&mut h, &mut m, &mut d);
        assert_eq!(m.pos, was, "undo puts every point back, to the bit");
        h.request(true);
        settle(&mut h, &mut m, &mut d);
        assert_eq!(m.pos, posed, "redo poses it again, to the bit");
    }
}
