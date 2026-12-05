//! The fixes the print check offers where they are safe: closing small holes, and thickening what is too thin. No window, no card.
//!
//! **Holes** are closed the way a cut's hole is (`cap.rs`): a flat cap of triangles as big as the ones round the rim, over each ring the
//! check found that is closed, small enough, and not pinched. A big opening (a bowl's rim, a vase's mouth) is left, since it's meant.
//!
//! **Thin walls** are thickened by moving each point outward along its normal by how much the wall lacks, so the near side moves away from
//! the far one. The amount is spread to the points round it (so no spike is left where one point was thin and its neighbour wasn't) and
//! never less than what a point itself needs.

use std::collections::HashSet;

use glam::Vec3;

use crate::cap;
use crate::mesh::Adjacency;
use crate::printcheck::Hole;

/// What closing holes made: the new points (after the model's own) and the new triangles, over the model's points and these.
pub struct Closed {
    pub points: Vec<Vec3>,
    pub tris: Vec<[u32; 3]>,
    pub closed: usize,
    /// Rings left as they were: too big, open ended, or with nothing to lay a cap on.
    pub skipped: usize,
}

/// Caps every ring of `holes` whose perimeter is at most `largest` (and that closes on itself without touching itself).
pub fn close_holes(pos: &[Vec3], holes: &[Hole], largest: f32) -> Closed {
    let mut out = Closed { points: Vec::new(), tris: Vec::new(), closed: 0, skipped: 0 };
    for h in holes {
        let distinct = h.ring.iter().copied().collect::<HashSet<u32>>().len() == h.ring.len();
        if !h.closed || h.ring.len() < 3 || !distinct || h.perimeter > largest {
            out.skipped += 1;
            continue;
        }
        let ring: Vec<Vec3> = h.ring.iter().map(|&v| pos[v as usize]).collect();
        let edge = h.perimeter / h.ring.len() as f32;
        // The ring's edges run across the rim's triangles, so they are a little shorter than the model's own: `cap` is told the model's mean.
        let Some(c) = cap::cap(&ring, &[], true, edge, 1.0, &HashSet::new()) else {
            out.skipped += 1;
            continue;
        };
        let first = pos.len() as u32 + out.points.len() as u32;
        let n = h.ring.len() as u32;
        let at = |k: u32| if k < n { h.ring[k as usize] } else { first + (k - n) };
        out.points.extend(c.extra.iter().copied());
        out.tris.extend(c.tris.iter().map(|t| [at(t[0]), at(t[1]), at(t[2])]));
        out.closed += 1;
    }
    out
}

/// How far each point has to move outward for the wall at it to be `target`: where it is thinner than that, the difference, then spread to the
/// points round it `rings` times (each takes the larger of its own and most of its neighbours' average), and never less than its own.
/// `weight` limits it to where it's more than nothing (a mask), by that much.
pub fn thicken_by(thickness: &[f32], target: f32, adj: &Adjacency, rings: usize, weight: &[f32]) -> Vec<f32> {
    let n = thickness.len();
    let raw: Vec<f32> = (0..n).map(|v| if thickness[v] < target { target - thickness[v] } else { 0.0 }).collect();
    let mut cur = raw.clone();
    for _ in 0..rings {
        let next: Vec<f32> = (0..n)
            .map(|v| {
                let nb = adj.neighbours(v as u32);
                if nb.is_empty() {
                    return cur[v];
                }
                let mean = nb.iter().map(|&w| cur[w as usize]).sum::<f32>() / nb.len() as f32;
                cur[v].max(mean * 0.9)
            })
            .collect();
        cur = next;
    }
    (0..n).map(|v| (cur[v].max(raw[v])) * weight.get(v).copied().unwrap_or(1.0)).collect()
}

/// The points moved outward by `by`, along `normals`.
pub fn thickened(pos: &[Vec3], normals: &[Vec3], by: &[f32]) -> Vec<Vec3> {
    (0..pos.len()).map(|v| pos[v] + normals[v] * by[v]).collect()
}

/// A mask (0 to 1 a point) that holds the thin points, softened out `rings` rings so it is a patch and not dots.
pub fn thin_mask(thickness: &[f32], thin: f32, adj: &Adjacency, rings: usize) -> Vec<f32> {
    let n = thickness.len();
    let mut cur: Vec<f32> = thickness.iter().map(|&t| if t < thin { 1.0 } else { 0.0 }).collect();
    for _ in 0..rings {
        let next: Vec<f32> = (0..n)
            .map(|v| {
                let nb = adj.neighbours(v as u32);
                let mean = if nb.is_empty() { 0.0 } else { nb.iter().map(|&w| cur[w as usize]).sum::<f32>() / nb.len() as f32 };
                cur[v].max(mean * 0.85)
            })
            .collect();
        cur = next;
    }
    cur
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::printcheck::{self, Settings};

    fn run(pos: &[Vec3], tris: &[[u32; 3]]) -> printcheck::Report {
        printcheck::check(pos, tris, &Settings { thin: 1.0, reach: 4.0, crossings: true, walls: true }, &|_| {}, &|| false).unwrap()
    }

    #[test]
    fn a_small_hole_in_a_ball_is_closed_and_a_big_one_is_left() {
        let m = crate::mesh::SculptMesh::icosphere(4, 20.0);
        let (pos, tris) = (m.pos.clone(), m.tris.to_vec());
        // A hole at the top (triangles whose first point is within 6 of it) and a bigger one at the bottom (within 14).
        let keep: Vec<[u32; 3]> = tris.iter().copied().filter(|t| pos[t[0] as usize].distance(Vec3::new(0.0, 20.0, 0.0)) > 6.0 && pos[t[0] as usize].distance(Vec3::new(0.0, -20.0, 0.0)) > 14.0).collect();
        let before = run(&pos, &keep);
        assert_eq!(before.holes.len(), 2, "{:?}", before.holes.iter().map(|h| h.perimeter).collect::<Vec<_>>());
        let small = before.holes.iter().map(|h| h.perimeter).fold(f32::MAX, f32::min);
        let fixed = close_holes(&pos, &before.holes, small + 1.0);
        assert_eq!((fixed.closed, fixed.skipped), (1, 1));
        let mut pos2 = pos.clone();
        pos2.extend(fixed.points.iter().copied());
        let mut tris2 = keep.clone();
        tris2.extend(fixed.tris.iter().copied());
        let after = run(&pos2, &tris2);
        assert_eq!(after.holes.len(), 1);
        assert!(after.nonmanifold.is_empty() && after.conflicts.is_empty() && after.pinched.is_empty(), "{} {} {}", after.nonmanifold.len(), after.conflicts.len(), after.pinched.len());
        // The big one closes when it is allowed to, and the ball is whole.
        let all = close_holes(&pos, &before.holes, 1e9);
        let mut pos3 = pos.clone();
        pos3.extend(all.points.iter().copied());
        let mut tris3 = keep;
        tris3.extend(all.tris.iter().copied());
        let whole = run(&pos3, &tris3);
        assert!(whole.open.is_empty() && whole.conflicts.is_empty() && whole.nonmanifold.is_empty(), "{} open {} conflicts", whole.open.len(), whole.conflicts.len());
        assert!(whole.inside_out.is_empty());
    }

    #[test]
    fn thickening_a_thin_plate_makes_it_the_wall_that_was_asked_for() {
        // A plate 20 by 0.4 by 20 cut into triangles fine enough to bend, with a thin check of 1.
        let (pos, tris) = plate(0.4);
        let before = run(&pos, &tris);
        assert!(before.thickness.iter().filter(|t| t.is_finite()).all(|&t| t < 1.0) && before.thickness.iter().filter(|t| t.is_finite()).count() > pos.len() / 2);
        let adj = Adjacency::build(&tris, pos.len());
        let normals = printcheck::vertex_normals(&pos, &tris);
        let by = thicken_by(&before.thickness, 1.0, &adj, 3, &[]);
        let after_pos = thickened(&pos, &normals, &by);
        let after = run(&after_pos, &tris);
        let thin = after.thickness.iter().filter(|&&t| t < 0.95).count();
        assert_eq!(thin, 0, "{:?}", after.thickness.iter().copied().fold(f32::MAX, f32::min));
        // Masked off (a weight of nothing) it moves nothing.
        let none = thicken_by(&before.thickness, 1.0, &adj, 3, &vec![0.0; pos.len()]);
        assert!(none.iter().all(|&x| x == 0.0));
        // The thin points make a mask that is whole where they are.
        let mask = thin_mask(&before.thickness, 1.0, &adj, 2);
        assert!(mask.iter().filter(|&&m| m == 1.0).count() > pos.len() / 2);
    }

    /// A slab of `thick` (20 by 20, divided into 8 by 8 squares on each side), closed.
    fn plate(thick: f32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let m = crate::mesh::SculptMesh::icosphere(2, 1.0);
        let _ = m;
        let n = 8usize;
        let mut pos = Vec::new();
        let mut tris = Vec::new();
        // Two grids (bottom and top) and a wall round the rim, built as a closed box with `n` cells a side on each large face.
        let grid = |y: f32, up: bool, pos: &mut Vec<Vec3>, tris: &mut Vec<[u32; 3]>| {
            let base = pos.len() as u32;
            for j in 0..=n {
                for i in 0..=n {
                    pos.push(Vec3::new(i as f32 * 20.0 / n as f32, y, j as f32 * 20.0 / n as f32));
                }
            }
            for j in 0..n {
                for i in 0..n {
                    let a = base + (j * (n + 1) + i) as u32;
                    let (b, c, d) = (a + 1, a + (n + 1) as u32 + 1, a + (n + 1) as u32);
                    if up {
                        tris.push([a, d, c]);
                        tris.push([a, c, b]);
                    } else {
                        tris.push([a, c, d]);
                        tris.push([a, b, c]);
                    }
                }
            }
            base
        };
        let bottom = grid(0.0, false, &mut pos, &mut tris);
        let top = grid(thick, true, &mut pos, &mut tris);
        // The rim: along each side, join the bottom's edge points to the top's.
        let at = |base: u32, i: usize, j: usize| base + (j * (n + 1) + i) as u32;
        for k in 0..n {
            // x = 0 side, x = 20 side, z = 0 side, z = 20 side.
            let sides: [((usize, usize), (usize, usize), bool); 4] = [((0, k), (0, k + 1), true), ((n, k), (n, k + 1), false), ((k, 0), (k + 1, 0), false), ((k, n), (k + 1, n), true)];
            for (p, q, flip) in sides {
                let (b0, b1, t0, t1) = (at(bottom, p.0, p.1), at(bottom, q.0, q.1), at(top, p.0, p.1), at(top, q.0, q.1));
                if flip {
                    tris.push([b0, t0, t1]);
                    tris.push([b0, t1, b1]);
                } else {
                    tris.push([b0, t1, t0]);
                    tris.push([b0, b1, t1]);
                }
            }
        }
        (pos, tris)
    }
}
