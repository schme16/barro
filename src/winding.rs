//! The winding number of a triangle mesh at any point: how many times the surface wraps round it,
//! as the sum over every triangle of the solid angle it covers from there, over 4 pi.
//!
//! On a closed mesh that is 1 inside and 0 outside (-1 and 0 if it faces inwards). On a mesh with a
//! hole in it the number doesn't jump at the hole, it fades through it, so "more than a half" still
//! says inside right up to the rim and across a small gap, where asking which side of the nearest
//! triangle you are on gets it wrong. That is what the voxel remesh needs to sign its distances
//! on an imported mesh that isn't watertight (`remesh.rs`).
//!
//! Summing every triangle for every point is far too slow, so the triangles sit in a tree (cut on a
//! Morton order of their centres, so a branch is a compact lump) and a branch far enough away
//! from the point stands in for all its triangles as one dipole: the total area-weighted normal,
//! placed at the area-weighted centre. "Far enough" is twice the branch's radius, where that
//! leaves an error of a few hundredths, which a test at a half can't feel (Barill et al., fast winding numbers).
//! A branch that is too near is opened, and a leaf is summed triangle by triangle, exactly.

use glam::Vec3;
use rayon::prelude::*;

/// Triangles in a leaf.
const LEAF: usize = 4;
/// How many radii away a branch has to be to count as one dipole.
const BETA: f32 = 2.0;

struct Node {
    /// Where the branch's dipole sits: the area-weighted centre of its triangles.
    centre: Vec3,
    /// The total of each triangle's area times its outward normal.
    normal: Vec3,
    /// How far from `centre` the branch's farthest corner is, at most.
    radius: f32,
    /// A leaf holds `count` triangles from `first` on; a branch has `count` zero, and its children are in `Winding::kids`.
    first: u32,
    count: u32,
    /// Total area, for weighting the centre when two branches join.
    area: f32,
}

pub struct Winding {
    nodes: Vec<Node>,
    /// The triangles in the tree's order.
    tris: Vec<[Vec3; 3]>,
    /// The children of each branch (indices into `nodes`), parallel to it; unused for a leaf.
    kids: Vec<[u32; 2]>,
}

/// Spreads the low 10 bits of `v` two apart, for a Morton code.
#[inline]
fn spread(v: u32) -> u32 {
    let mut x = v & 0x3ff;
    x = (x | (x << 16)) & 0x0300_00ff;
    x = (x | (x << 8)) & 0x0300_f00f;
    x = (x | (x << 4)) & 0x030c_30c3;
    x = (x | (x << 2)) & 0x0924_9249;
    x
}

impl Winding {
    /// A tree over these triangles.
    pub fn new(pos: &[Vec3], tris: &[[u32; 3]]) -> Winding {
        let (lo, hi) = pos
            .par_chunks(16384)
            .map(|c| c.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(a, b), &p| (a.min(p), b.max(p))))
            .reduce(|| (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(a, b), (c, d)| (a.min(c), b.max(d)));
        let scale = 1023.0 / (hi - lo).max_element().max(1e-20);
        let mut order: Vec<(u32, u32)> = tris
            .par_iter()
            .enumerate()
            .map(|(i, t)| {
                let c = (pos[t[0] as usize] + pos[t[1] as usize] + pos[t[2] as usize]) / 3.0;
                let q = ((c - lo) * scale).max(Vec3::ZERO);
                (spread(q.x as u32) | spread(q.y as u32) << 1 | spread(q.z as u32) << 2, i as u32)
            })
            .collect();
        order.par_sort_unstable();
        let sorted: Vec<[Vec3; 3]> = order.par_iter().map(|&(_, i)| tris[i as usize].map(|v| pos[v as usize])).collect();
        let mut w = Winding { nodes: Vec::with_capacity(sorted.len() / LEAF * 2 + 2), tris: sorted, kids: Vec::new() };
        w.kids = Vec::with_capacity(w.nodes.capacity());
        if !w.tris.is_empty() {
            w.build(0, w.tris.len());
        }
        w
    }

    /// Makes the node for triangles `a..b` (and its children first), returning its index.
    fn build(&mut self, a: usize, b: usize) -> u32 {
        if b - a <= LEAF {
            let (mut area, mut normal, mut sum) = (0.0f32, Vec3::ZERO, Vec3::ZERO);
            for t in &self.tris[a..b] {
                let n = (t[1] - t[0]).cross(t[2] - t[0]) * 0.5;
                let ar = n.length();
                area += ar;
                normal += n;
                sum += (t[0] + t[1] + t[2]) / 3.0 * ar;
            }
            let centre = if area > 0.0 { sum / area } else { (self.tris[a][0] + self.tris[a][1] + self.tris[a][2]) / 3.0 };
            let radius = self.tris[a..b].iter().flat_map(|t| t.iter()).map(|p| (*p - centre).length()).fold(0.0, f32::max);
            self.nodes.push(Node { centre, normal, radius, first: a as u32, count: (b - a) as u32, area });
            self.kids.push([0, 0]);
            return self.nodes.len() as u32 - 1;
        }
        let mid = (a + b) / 2;
        let l = self.build(a, mid);
        let r = self.build(mid, b);
        let (nl, nr) = (&self.nodes[l as usize], &self.nodes[r as usize]);
        let area = nl.area + nr.area;
        let centre = if area > 0.0 { (nl.centre * nl.area + nr.centre * nr.area) / area } else { (nl.centre + nr.centre) * 0.5 };
        let radius = ((centre - nl.centre).length() + nl.radius).max((centre - nr.centre).length() + nr.radius);
        let normal = nl.normal + nr.normal;
        self.nodes.push(Node { centre, normal, radius, first: 0, count: 0, area });
        self.kids.push([l, r]);
        self.nodes.len() as u32 - 1
    }

    /// The winding number at `p`.
    pub fn at(&self, p: Vec3) -> f32 {
        if self.nodes.is_empty() {
            return 0.0;
        }
        let mut sum = 0.0f32;
        let mut stack = [0u32; 64];
        let mut top = 1;
        stack[0] = self.nodes.len() as u32 - 1;
        while top > 0 {
            top -= 1;
            let i = stack[top] as usize;
            let n = &self.nodes[i];
            let d = n.centre - p;
            let d2 = d.length_squared();
            if n.count > 0 {
                for t in &self.tris[n.first as usize..(n.first + n.count) as usize] {
                    sum += solid_angle(p, t);
                }
            } else if d2 > (BETA * n.radius) * (BETA * n.radius) {
                sum += n.normal.dot(d) / (d2 * d2.sqrt());
            } else {
                stack[top] = self.kids[i][0];
                stack[top + 1] = self.kids[i][1];
                top += 2;
            }
        }
        sum / (4.0 * std::f32::consts::PI)
    }

    /// Triangles held, for a test.
    #[cfg(test)]
    fn len(&self) -> usize {
        self.tris.len()
    }
}

/// The solid angle a triangle covers seen from `p` (Van Oosterom and Strackee), signed by which way the triangle faces.
#[inline]
fn solid_angle(p: Vec3, t: &[Vec3; 3]) -> f32 {
    let (a, b, c) = (t[0] - p, t[1] - p, t[2] - p);
    let (la, lb, lc) = (a.length(), b.length(), c.length());
    let num = a.dot(b.cross(c));
    let den = la * lb * lc + a.dot(b) * lc + b.dot(c) * la + c.dot(a) * lb;
    2.0 * num.atan2(den)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::SculptMesh;

    fn brute(pos: &[Vec3], tris: &[[u32; 3]], p: Vec3) -> f32 {
        tris.iter().map(|t| solid_angle(p, &t.map(|v| pos[v as usize]))).sum::<f32>() / (4.0 * std::f32::consts::PI)
    }

    #[test]
    fn a_closed_sphere_wraps_once_inside_and_not_at_all_outside() {
        let m = SculptMesh::icosphere(4, 1.0);
        let w = Winding::new(&m.pos, &m.tris);
        assert_eq!(w.len(), m.tris.len());
        for p in [Vec3::ZERO, Vec3::new(0.3, -0.2, 0.5), Vec3::new(0.0, 0.9, 0.0)] {
            assert!((w.at(p) - 1.0).abs() < 0.02, "{p:?}: {}", w.at(p));
        }
        for p in [Vec3::new(1.5, 0.0, 0.0), Vec3::new(-3.0, 2.0, 1.0), Vec3::new(0.0, 0.0, 1.2)] {
            assert!(w.at(p).abs() < 0.02, "{p:?}: {}", w.at(p));
        }
    }

    #[test]
    fn a_mesh_facing_inwards_wraps_minus_one() {
        let mut m = SculptMesh::icosphere(3, 1.0);
        let flipped: Vec<[u32; 3]> = m.tris.iter().map(|t| [t[0], t[2], t[1]]).collect();
        m.tris = std::sync::Arc::new(flipped);
        let w = Winding::new(&m.pos, &m.tris);
        assert!((w.at(Vec3::ZERO) + 1.0).abs() < 0.02);
        assert!(w.at(Vec3::new(2.0, 0.0, 0.0)).abs() < 0.02);
    }

    #[test]
    fn the_tree_agrees_with_adding_up_every_triangle() {
        let mut m = SculptMesh::icosphere(4, 1.0);
        let bumped: Vec<Vec3> = m.pos.iter().map(|p| *p * (1.0 + 0.1 * (p.x * 7.0).sin() * (p.y * 5.0).cos())).collect();
        m.set_positions(bumped);
        let w = Winding::new(&m.pos, &m.tris);
        let mut worst = 0.0f32;
        for i in 0..400 {
            let f = i as f32;
            let p = Vec3::new((f * 0.37).sin() * 1.4, (f * 0.91).cos() * 1.4, (f * 0.53).sin() * 1.4);
            worst = worst.max((w.at(p) - brute(&m.pos, &m.tris, p)).abs());
        }
        assert!(worst < 0.03, "{worst}");
    }

    #[test]
    fn a_hole_fades_the_number_and_does_not_break_inside_from_outside() {
        // A sphere with a patch of triangles taken out round the top.
        let m = SculptMesh::icosphere(4, 1.0);
        let kept: Vec<[u32; 3]> = m.tris.iter().copied().filter(|t| (t.iter().map(|&v| m.pos[v as usize]).sum::<Vec3>() / 3.0).y < 0.93).collect();
        assert!(kept.len() < m.tris.len());
        let w = Winding::new(&m.pos, &kept);
        // Away from the hole it is as for a closed shell; under and over the hole it fades but keeps its side of a half.
        assert!(w.at(Vec3::new(0.0, -0.9, 0.0)) > 0.9);
        assert!(w.at(Vec3::new(0.0, -1.1, 0.0)) < 0.1);
        assert!(w.at(Vec3::new(0.0, 0.5, 0.0)) > 0.5, "{}", w.at(Vec3::new(0.0, 0.5, 0.0)));
        assert!(w.at(Vec3::new(0.0, 1.3, 0.0)) < 0.5, "{}", w.at(Vec3::new(0.0, 1.3, 0.0)));
    }
}
