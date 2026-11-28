//! Sculpt brushes and the stroke that carries them.
//!
//! A dab finds the pages its sphere reaches, works out every vertex's new place a page per core
//! (reading only old positions, so the order never matters), then writes them. Each stroke keeps
//! the first position of every vertex it moved, which is all undo needs. What a frame changed is
//! gathered in `Dirty`, so normals, bounds and the GPU upload cover only that.

use glam::Vec3;
use rayon::prelude::*;

use crate::mesh::SculptMesh;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    /// Builds up (or digs, inverted) along the surface under the brush.
    Draw,
    /// Like Draw but flattens as it builds, as a layer of clay does.
    Clay,
    /// Swells along each vertex's own normal.
    Inflate,
    /// Evens out bumps.
    Smooth,
    /// Presses towards the plane under the brush.
    Flatten,
    /// Pulls towards the brush's centre, sharpening creases.
    Pinch,
    /// Drags what was under the brush when the stroke began.
    Grab,
    /// Paints the mask (inverted, rubs it out); masked clay doesn't move.
    Mask,
}

impl Tool {
    pub const ALL: [Tool; 8] = [Tool::Draw, Tool::Clay, Tool::Inflate, Tool::Smooth, Tool::Flatten, Tool::Pinch, Tool::Grab, Tool::Mask];

    pub fn name(self) -> &'static str {
        match self {
            Tool::Draw => "Draw",
            Tool::Clay => "Clay",
            Tool::Inflate => "Inflate",
            Tool::Smooth => "Smooth",
            Tool::Flatten => "Flatten",
            Tool::Pinch => "Pinch",
            Tool::Grab => "Grab",
            Tool::Mask => "Mask",
        }
    }

    pub fn key(self) -> egui::Key {
        use egui::Key::*;
        [Num1, Num2, Num3, Num4, Num5, Num6, Num7, Num8][self as usize]
    }
}

/// One dab of a brush.
#[derive(Clone, Copy, Debug)]
pub struct Dab {
    pub centre: Vec3,
    pub radius: f32,
    /// 0..1, already through the pressure curve.
    pub strength: f32,
    /// Dig instead of build, shrink instead of swell.
    pub invert: bool,
}

/// What changed this frame, for normals, bounds and upload.
#[derive(Default)]
pub struct Dirty {
    /// A stamp per vertex: equal to `stamp` when the vertex is already listed.
    seen: Vec<u32>,
    stamp: u32,
    pub moved: Vec<u32>,
    pub pages: Vec<usize>,
    /// Pages whose mask changed: they need sending, but not new normals or bounds.
    mask_pages: Vec<usize>,
}

impl Dirty {
    pub fn begin(&mut self, verts: usize) {
        if self.seen.len() != verts {
            self.seen = vec![0; verts];
            self.stamp = 0;
        }
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.seen.fill(0);
            self.stamp = 1;
        }
        self.moved.clear();
        self.pages.clear();
        self.mask_pages.clear();
    }

    /// Vertex `v`'s mask changed. Vertices of a page tend to arrive together, so a repeat of the
    /// last page isn't listed again.
    pub fn note_mask(&mut self, v: u32) {
        let page = v as usize / crate::mesh::PAGE;
        if self.mask_pages.last() != Some(&page) {
            self.mask_pages.push(page);
        }
    }

    pub fn note(&mut self, v: u32) {
        if self.seen[v as usize] != self.stamp {
            self.seen[v as usize] = self.stamp;
            self.moved.push(v);
        }
    }

    /// After the dabs: refresh normals of the moved vertices and their neighbours, refit the
    /// bounds, and list the pages to upload.
    pub fn finish(&mut self, mesh: &mut SculptMesh) {
        if !self.mask_pages.is_empty() {
            self.pages.append(&mut self.mask_pages);
            self.pages.sort_unstable();
            self.pages.dedup();
        }
        if self.moved.is_empty() {
            return;
        }
        let moved = self.moved.clone();
        let mut ring = moved.clone();
        for &v in &moved {
            for &n in mesh.neighbours(v) {
                if self.seen[n as usize] != self.stamp {
                    self.seen[n as usize] = self.stamp;
                    ring.push(n);
                }
            }
        }
        mesh.refresh_normals(&ring);
        self.pages.extend(ring.iter().map(|&v| v as usize / crate::mesh::PAGE));
        self.pages.sort_unstable();
        self.pages.dedup();
        mesh.refit(&self.pages, &moved);
        // Done with these; the pages stay listed for the upload.
        self.moved.clear();
    }
}

/// The before picture of a stroke, for undo.
#[derive(Default)]
pub struct Before {
    seen: Vec<u32>,
    stamp: u32,
    pub verts: Vec<u32>,
    pub pos: Vec<Vec3>,
    /// A mask stroke keeps the old mask values here instead of positions (a stroke is one or the
    /// other, so the two share `seen`).
    pub mask: Vec<f32>,
}

impl Before {
    fn begin(&mut self, verts: usize) {
        if self.seen.len() != verts {
            self.seen = vec![0; verts];
            self.stamp = 0;
        }
        self.stamp = self.stamp.wrapping_add(1).max(1);
        self.verts.clear();
        self.pos.clear();
        self.mask.clear();
    }

    fn keep(&mut self, v: u32, p: Vec3) {
        if self.seen[v as usize] != self.stamp {
            self.seen[v as usize] = self.stamp;
            self.verts.push(v);
            self.pos.push(p);
        }
    }

    fn keep_mask(&mut self, v: u32, m: f32) {
        if self.seen[v as usize] != self.stamp {
            self.seen[v as usize] = self.stamp;
            self.verts.push(v);
            self.mask.push(m);
        }
    }
}

/// A stroke in progress.
pub struct Stroke {
    pub tool: Tool,
    pub before: Before,
    /// Grab: the vertices it holds, their weights and where they started.
    grabbed: Vec<(u32, f32, Vec3)>,
    pub grab_origin: Vec3,
}

/// Smooth falloff: 1 at the centre, 0 at the rim, flat at both.
fn falloff(d: f32, r: f32) -> f32 {
    let t = (d / r).min(1.0);
    let s = 1.0 - t * t;
    s * s
}

impl Stroke {
    pub fn begin(tool: Tool, mesh: &SculptMesh, before: Before) -> Stroke {
        let mut before = before;
        before.begin(mesh.pos.len());
        Stroke { tool, before, grabbed: Vec::new(), grab_origin: Vec3::ZERO }
    }

    /// Grab takes hold of what's under its first dab.
    pub fn grab(&mut self, mesh: &SculptMesh, dab: Dab, mirror: bool) {
        self.grab_origin = dab.centre;
        for centre in mirrored(dab.centre, mirror) {
            for p in mesh.pages_near(centre, dab.radius) {
                for v in mesh.page_range(p) {
                    let d = mesh.pos[v].distance(centre);
                    if d < dab.radius && mesh.mask.free(v) > 0.0 && !self.grabbed.iter().any(|g| g.0 == v as u32) {
                        self.grabbed.push((v as u32, falloff(d, dab.radius) * mesh.mask.free(v), mesh.pos[v]));
                    }
                }
            }
        }
    }

    /// Grab: move what it holds by `offset` from where the stroke began.
    pub fn drag(&mut self, mesh: &mut SculptMesh, offset: Vec3, mirror: bool, dirty: &mut Dirty) {
        let mirrored_offset = Vec3::new(-offset.x, offset.y, offset.z);
        for &(v, w, start) in &self.grabbed {
            self.before.keep(v, mesh.pos[v as usize]);
            // A vertex on the far side of the mirror follows the mirrored drag.
            let o = if mirror && (start.x < 0.0) != (self.grab_origin.x < 0.0) { mirrored_offset } else { offset };
            mesh.pos[v as usize] = start + o * w;
            dirty.note(v);
        }
    }

    /// One dab, and its mirror across X when `mirror` is on.
    pub fn dab(&mut self, mesh: &mut SculptMesh, dab: Dab, mirror: bool, dirty: &mut Dirty) {
        for centre in mirrored(dab.centre, mirror) {
            self.one(mesh, Dab { centre, ..dab }, dirty);
        }
    }

    fn one(&mut self, mesh: &mut SculptMesh, dab: Dab, dirty: &mut Dirty) {
        let pages = mesh.pages_near(dab.centre, dab.radius);
        if pages.is_empty() {
            return;
        }
        let r = dab.radius;
        let sign = if dab.invert { -1.0 } else { 1.0 };
        if self.tool == Tool::Mask {
            self.paint_mask(mesh, &pages, dab, dirty);
            return;
        }

        // The surface under the brush: its average normal and point.
        let (nsum, psum, wsum) = pages
            .par_iter()
            .map(|&p| {
                let mut acc = (Vec3::ZERO, Vec3::ZERO, 0.0f32);
                for v in mesh.page_range(p) {
                    let d = mesh.pos[v].distance(dab.centre);
                    if d < r {
                        let w = falloff(d, r);
                        acc.0 += mesh.nrm[v] * w;
                        acc.1 += mesh.pos[v] * w;
                        acc.2 += w;
                    }
                }
                acc
            })
            .reduce(|| (Vec3::ZERO, Vec3::ZERO, 0.0), |a, b| (a.0 + b.0, a.1 + b.1, a.2 + b.2));
        if wsum <= 1e-6 {
            return;
        }
        let normal = nsum.normalize_or(Vec3::Y);
        let plane = psum / wsum;

        // How far a full-strength dab moves the surface: a fraction of the radius, so the brush
        // feels the same at any zoom and any model size.
        let reach = r * 0.12 * dab.strength;
        let tool = self.tool;
        let moves: Vec<(u32, Vec3)> = pages
            .par_iter()
            .flat_map_iter(|&p| {
                let mut out = Vec::new();
                for v in mesh.page_range(p) {
                    let pos = mesh.pos[v];
                    let d = pos.distance(dab.centre);
                    if d >= r {
                        continue;
                    }
                    let free = mesh.mask.free(v);
                    if free <= 0.0 {
                        continue;
                    }
                    let w = falloff(d, r) * free;
                    let new = match tool {
                        Tool::Draw => pos + normal * (reach * w * sign),
                        Tool::Inflate => pos + mesh.nrm[v] * (reach * w * sign),
                        Tool::Clay => {
                            // Build up to a plane a little above the surface, never past it.
                            let target = plane + normal * (reach * sign * 2.0);
                            let h = (pos - target).dot(normal);
                            if h * sign >= 0.0 { continue } else { pos - normal * (h * w * 0.5) }
                        }
                        Tool::Flatten => {
                            let h = (pos - plane).dot(normal);
                            pos - normal * (h * w * dab.strength * 0.5)
                        }
                        Tool::Pinch => {
                            let to = dab.centre - pos;
                            let along = to - normal * to.dot(normal);
                            pos + along * (w * dab.strength * 0.25 * sign)
                        }
                        Tool::Smooth => smooth_target(mesh, v as u32, pos, w * dab.strength.max(0.05)),
                        Tool::Grab | Tool::Mask => continue,
                    };
                    out.push((v as u32, new));
                }
                out.into_iter()
            })
            .collect();
        for (v, p) in moves {
            self.before.keep(v, mesh.pos[v as usize]);
            mesh.pos[v as usize] = p;
            dirty.note(v);
        }
    }

    /// Adds to the mask under the brush, or (inverted) rubs it out. Like the other brushes it
    /// works out the new values first, a page per core, then writes them.
    fn paint_mask(&mut self, mesh: &mut SculptMesh, pages: &[usize], dab: Dab, dirty: &mut Dirty) {
        mesh.mask.ensure(mesh.pos.len());
        let sign = if dab.invert { -1.0 } else { 1.0 };
        let amount = dab.strength * crate::mask::RATE * sign;
        let changes: Vec<(u32, f32)> = pages
            .par_iter()
            .flat_map_iter(|&p| {
                let mut out = Vec::new();
                for v in mesh.page_range(p) {
                    let d = mesh.pos[v].distance(dab.centre);
                    if d >= dab.radius {
                        continue;
                    }
                    let old = mesh.mask.get(v);
                    let new = (old + amount * falloff(d, dab.radius)).clamp(0.0, 1.0);
                    if new != old {
                        out.push((v as u32, new));
                    }
                }
                out.into_iter()
            })
            .collect();
        for (v, m) in changes {
            self.before.keep_mask(v, mesh.mask.get(v as usize));
            mesh.mask.set(v as usize, m);
            dirty.note_mask(v);
        }
    }
}

/// Where Smooth moves a vertex: towards its neighbours' average, keeping off the normal a
/// little so a smoothed sphere doesn't shrink as fast.
fn smooth_target(mesh: &SculptMesh, v: u32, pos: Vec3, amount: f32) -> Vec3 {
    let ns = mesh.neighbours(v);
    if ns.is_empty() {
        return pos;
    }
    let avg = ns.iter().map(|&n| mesh.pos[n as usize]).sum::<Vec3>() / ns.len() as f32;
    pos.lerp(avg, amount.min(1.0))
}

fn mirrored(c: Vec3, mirror: bool) -> impl Iterator<Item = Vec3> {
    let far_enough = c.x.abs() > 1e-5;
    std::iter::once(c).chain((mirror && far_enough).then(|| Vec3::new(-c.x, c.y, c.z)))
}

/// One undo step: positions to put back, or for a mask stroke the mask values.
#[derive(Default)]
pub struct Step {
    pub verts: Vec<u32>,
    pub pos: Vec<Vec3>,
    pub mask: Vec<f32>,
}

impl Step {
    /// Swaps the kept positions with the mesh's, so the same step serves undo and redo.
    /// The changes join this frame's `dirty`, to be finished with the frame's dabs.
    pub fn swap(&mut self, mesh: &mut SculptMesh, dirty: &mut Dirty) {
        for (v, p) in self.verts.iter().zip(&mut self.pos) {
            std::mem::swap(&mut mesh.pos[*v as usize], p);
            dirty.note(*v);
        }
        if !self.mask.is_empty() {
            mesh.mask.ensure(mesh.pos.len());
            for (v, m) in self.verts.iter().zip(&mut self.mask) {
                let was = mesh.mask.get(*v as usize);
                mesh.mask.set(*v as usize, *m);
                *m = was;
                dirty.note_mask(*v);
            }
        }
    }

    pub fn bytes(&self) -> usize {
        self.verts.len() * 4 + self.pos.len() * 12 + self.mask.len() * 4
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke(tool: Tool, mesh: &mut SculptMesh, invert: bool) -> (Step, Dirty) {
        let mut s = Stroke::begin(tool, mesh, Before::default());
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        s.dab(mesh, Dab { centre: Vec3::new(0.0, 0.0, 1.0), radius: 0.3, strength: 1.0, invert }, false, &mut dirty);
        dirty.finish(mesh);
        (Step { verts: s.before.verts, pos: s.before.pos, mask: s.before.mask }, dirty)
    }

    #[test]
    fn draw_builds_out_and_undo_puts_it_back() {
        let mut m = SculptMesh::icosphere(7, 1.0);
        let start = m.pos.clone();
        let (mut step, dirty) = stroke(Tool::Draw, &mut m, false);
        assert!(!dirty.pages.is_empty() && dirty.pages.len() < m.pages.len() / 4, "only nearby pages: {}", dirty.pages.len());
        let top = m.pos.iter().map(|p| p.z).fold(f32::MIN, f32::max);
        assert!(top > 1.02, "{top}");
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        step.swap(&mut m, &mut d);
        d.finish(&mut m);
        assert_eq!(m.pos, start);
    }

    #[test]
    fn the_pages_a_stroke_and_its_undo_list_are_all_a_save_needs_to_copy() {
        let mut m = SculptMesh::icosphere(7, 1.0);
        let mut cache = crate::io::snapshot::PageCache::build(&m.pos);
        let (mut step, dirty) = stroke(Tool::Draw, &mut m, false);
        cache.note(&dirty.pages);
        assert_eq!(cache.snapshot(&m.pos).flatten(), m.pos, "after the stroke");
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        step.swap(&mut m, &mut d);
        d.finish(&mut m);
        cache.note(&d.pages);
        assert_eq!(cache.snapshot(&m.pos).flatten(), m.pos, "after the undo");
    }

    #[test]
    fn inverted_draw_digs() {
        let mut m = SculptMesh::icosphere(5, 1.0);
        stroke(Tool::Draw, &mut m, true);
        let (t, _) = m.raycast(Vec3::new(0.0, 0.0, 5.0), -Vec3::Z).unwrap();
        assert!(t > 4.02, "{t}");
    }

    #[test]
    fn smooth_takes_out_a_spike() {
        let mut m = SculptMesh::icosphere(4, 1.0);
        let v = m.raycast(Vec3::new(0.0, 0.0, 5.0), -Vec3::Z).map(|(_, t)| m.tris[t as usize][0]).unwrap();
        m.pos[v as usize] *= 1.15;
        let spike = m.pos[v as usize].length();
        for _ in 0..5 {
            stroke(Tool::Smooth, &mut m, false);
        }
        assert!(m.pos[v as usize].length() < spike - 0.1);
    }

    #[test]
    fn mask_paints_under_the_brush_and_undo_clears_it() {
        let mut m = SculptMesh::icosphere(6, 1.0);
        let (mut step, dirty) = stroke(Tool::Mask, &mut m, false);
        assert!(!dirty.pages.is_empty() && dirty.pages.len() < m.pages.len() / 2);
        let near = m.raycast(Vec3::new(0.0, 0.0, 5.0), -Vec3::Z).map(|(_, t)| m.tris[t as usize][0]).unwrap();
        assert!(m.mask.get(near as usize) > 0.5, "{}", m.mask.get(near as usize));
        let far = (0..m.pos.len()).find(|&v| m.pos[v].z < -0.9).unwrap();
        assert_eq!(m.mask.get(far), 0.0);
        let mut d = Dirty::default();
        d.begin(m.pos.len());
        step.swap(&mut m, &mut d);
        d.finish(&mut m);
        assert!(m.mask.values().iter().all(|&x| x == 0.0));
        assert!(!d.pages.is_empty(), "undo sends the pages again");
        step.swap(&mut m, &mut d);
        assert!(m.mask.get(near as usize) > 0.5, "redo paints it back");
    }

    #[test]
    fn inverted_mask_rubs_it_out() {
        let mut m = SculptMesh::icosphere(6, 1.0);
        stroke(Tool::Mask, &mut m, false);
        stroke(Tool::Mask, &mut m, true);
        stroke(Tool::Mask, &mut m, true);
        assert!(m.mask.values().iter().all(|&x| x == 0.0));
    }

    #[test]
    fn masked_clay_stays_put_under_every_brush() {
        for tool in [Tool::Draw, Tool::Clay, Tool::Inflate, Tool::Smooth, Tool::Flatten, Tool::Pinch] {
            let mut m = SculptMesh::icosphere(6, 1.0);
            for _ in 0..3 {
                stroke(Tool::Mask, &mut m, false);
            }
            let start = m.pos.clone();
            let masked: Vec<usize> = (0..m.pos.len()).filter(|&v| m.mask.get(v) >= 1.0).collect();
            assert!(!masked.is_empty());
            stroke(tool, &mut m, false);
            assert!(masked.iter().all(|&v| m.pos[v] == start[v]), "{:?} moved masked clay", tool);
            if tool == Tool::Draw {
                assert!((0..m.pos.len()).any(|v| m.pos[v] != start[v]), "the soft rim of the mask still moves");
            }
        }
    }

    #[test]
    fn a_half_mask_moves_half_as_far() {
        let mut free = SculptMesh::icosphere(6, 1.0);
        let mut half = SculptMesh::icosphere(6, 1.0);
        half.mask.ensure(half.pos.len());
        for v in 0..half.pos.len() {
            half.mask.set(v, 0.5);
        }
        stroke(Tool::Draw, &mut free, false);
        stroke(Tool::Draw, &mut half, false);
        let rise = |m: &SculptMesh| m.pos.iter().map(|p| p.length()).fold(0.0f32, f32::max) - 1.0;
        assert!((rise(&half) / rise(&free) - 0.5).abs() < 0.05, "{} {}", rise(&half), rise(&free));
    }
}
