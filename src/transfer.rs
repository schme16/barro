//! Carries a model's UVs and materials from one set of triangles to another that sits on the same surface: a decimated copy painted in Umber coming
//! home to the full sculpt, or a Blender mesh's UVs following the triangles Barro made from it.
//!
//! UVs go by corner, so each new triangle takes its **island** (a piece of the old UVs that is all in one chart: triangles that share an edge with the same UVs on
//! both sides) from the old triangle nearest its middle, and each of its corners is placed on the nearest point of that island (as weights of the corners of the
//! old triangle there) and takes the UV there. A new triangle never straddles a seam (all three corners read the one island), and a big new triangle over many
//! small old ones still gets each corner right, since each reads where it is and not where the middle is. Where the triangles are the very same ones, each corner
//! lands on its own corner and the UVs come out exactly as they went in.

use std::collections::HashMap;

use glam::Vec3;
use rayon::prelude::*;

use crate::bvh::Bvh;

/// UVs (three to a triangle) and a material for each triangle (empty when the model has the one).
pub struct Laid {
    pub uv: Vec<[f32; 2]>,
    pub mat: Vec<u8>,
}

/// The island of each triangle: triangles joined by an edge that has the same UVs on both sides are in one, numbered from 0.
fn islands(tris: &[[u32; 3]], uv: &[[f32; 2]]) -> Vec<u32> {
    let mut parent: Vec<u32> = (0..tris.len() as u32).collect();
    fn find(parent: &mut [u32], mut a: u32) -> u32 {
        while parent[a as usize] != a {
            parent[a as usize] = parent[parent[a as usize] as usize];
            a = parent[a as usize];
        }
        a
    }
    let bits = |c: [f32; 2]| [c[0].to_bits(), c[1].to_bits()];
    // An edge by its points, and the triangle and the two UVs it had it with (lower point's first).
    let mut seen: HashMap<(u32, u32), (u32, [[u32; 2]; 2])> = HashMap::with_capacity(tris.len() * 2);
    for (t, tri) in tris.iter().enumerate() {
        if crate::mesh::is_blank(*tri) {
            continue;
        }
        for k in 0..3 {
            let (a, b) = (tri[k], tri[(k + 1) % 3]);
            let (ua, ub) = (bits(uv[t * 3 + k]), bits(uv[t * 3 + (k + 1) % 3]));
            let (key, ends) = if a < b { ((a, b), [ua, ub]) } else { ((b, a), [ub, ua]) };
            match seen.get(&key) {
                Some(&(other, theirs)) if theirs == ends => {
                    let (x, y) = (find(&mut parent, t as u32), find(&mut parent, other));
                    parent[x as usize] = y;
                }
                Some(_) => {}
                None => {
                    seen.insert(key, (t as u32, ends));
                }
            }
        }
    }
    (0..tris.len() as u32).map(|t| find(&mut parent, t)).collect()
}

/// The old surface's UVs and materials laid on the new triangles. `from_uv` has three pairs for each of `from_tris`; `from_mat` is a material for each of
/// them or empty. A new triangle that is a blank slot (dynamic topology's empty ones) gets the corner (0, 0) three times.
pub fn lay_over(from_pos: &[Vec3], from_tris: &[[u32; 3]], from_uv: &[[f32; 2]], from_mat: &[u8], to_pos: &[Vec3], to_tris: &[[u32; 3]]) -> Laid {
    let bvh = Bvh::build(from_pos, from_tris);
    let island = islands(from_tris, from_uv);
    let live = |t: &[u32; 3]| !crate::mesh::is_blank(*t);
    let rows: Vec<([[f32; 2]; 3], u8)> = to_tris
        .par_iter()
        .map(|t| {
            if !live(t) {
                return ([[0.0; 2]; 3], 0);
            }
            let [a, b, c] = t.map(|i| to_pos[i as usize]);
            let middle = (a + b + c) / 3.0;
            let Some(near) = bvh.nearest(middle, 1e30, |_| false) else { return ([[0.0; 2]; 3], 0) };
            let mine = island[near.tri as usize];
            let uv_at = |p: Vec3| {
                // The nearest triangle of the same island, so a corner never reads across a seam.
                let t = bvh.nearest(p, 1e30, |t| island[t as usize] != mine).map_or(near.tri, |n| n.tri);
                let [oa, ob, oc] = from_tris[t as usize].map(|i| from_pos[i as usize]);
                let k = t as usize * 3;
                let (_, w, _, _) = crate::remesh::closest(p, oa, ob, oc);
                let mix = |axis: usize| w[0] * from_uv[k][axis] + w[1] * from_uv[k + 1][axis] + w[2] * from_uv[k + 2][axis];
                [mix(0), mix(1)]
            };
            ([uv_at(a), uv_at(b), uv_at(c)], from_mat.get(near.tri as usize).copied().unwrap_or(0))
        })
        .collect();
    let mut uv = Vec::with_capacity(rows.len() * 3);
    for (corners, _) in &rows {
        uv.extend_from_slice(corners);
    }
    let mat = if from_mat.is_empty() { Vec::new() } else { rows.iter().map(|r| r.1).collect() };
    Laid { uv, mat }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unit square of two triangles, split down the middle into two charts (the right triangle's UVs are shifted by one in u).
    fn square() -> (Vec<Vec3>, Vec<[u32; 3]>, Vec<[f32; 2]>) {
        let pos = vec![Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 0.0, 0.0), Vec3::new(1.0, 1.0, 0.0), Vec3::new(0.0, 1.0, 0.0)];
        let tris = vec![[0, 1, 2], [0, 2, 3]];
        let uv = vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [1.5, 0.0], [2.5, 1.0], [1.5, 1.0]];
        (pos, tris, uv)
    }

    #[test]
    fn the_same_triangles_keep_their_uvs_exactly() {
        let (pos, tris, uv) = square();
        let got = lay_over(&pos, &tris, &uv, &[0, 1], &pos, &tris);
        for (g, w) in got.uv.iter().zip(&uv) {
            assert!((g[0] - w[0]).abs() < 1e-5 && (g[1] - w[1]).abs() < 1e-5, "{g:?} != {w:?}");
        }
        assert_eq!(got.mat, [0, 1]);
    }

    #[test]
    fn a_finer_set_of_triangles_reads_between_the_corners() {
        // One triangle, and the same triangle cut in two at its longest edge's middle.
        let pos = vec![Vec3::new(0.0, 0.0, 0.0), Vec3::new(2.0, 0.0, 0.0), Vec3::new(0.0, 2.0, 0.0)];
        let uv = vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
        let fine_pos = vec![pos[0], pos[1], pos[2], Vec3::new(1.0, 1.0, 0.0)];
        let fine = vec![[0, 1, 3], [0, 3, 2]];
        let got = lay_over(&pos, &[[0, 1, 2]], &uv, &[], &fine_pos, &fine);
        assert!(got.mat.is_empty());
        // The new middle point (1, 1) is half way along the edge from (1, 0) to (0, 1) in UV.
        for k in [2, 4] {
            assert!((got.uv[k][0] - 0.5).abs() < 1e-5 && (got.uv[k][1] - 0.5).abs() < 1e-5, "{:?}", got.uv[k]);
        }
    }

    /// A coarse triangle over many fine ones reads each corner where it is: a ball of UV (longitude, latitude) cut to a third of its triangles keeps the globe at
    /// every corner, which reading one old triangle for all three corners could not.
    #[test]
    fn big_new_triangles_over_small_old_ones_read_each_corner_where_it_is() {
        let m = crate::mesh::SculptMesh::icosphere(4, 1.0);
        let globe = |p: Vec3| [p.z.atan2(p.x) / std::f32::consts::TAU + 0.5, p.y.clamp(-1.0, 1.0).acos() / std::f32::consts::PI];
        // Triangles across the seam take the first corner's side of it, so each is in one piece of the picture.
        let uv: Vec<[f32; 2]> = m.tris.iter().flat_map(|t| {
            let c = t.map(|v| globe(m.pos[v as usize]));
            let u0 = c[0][0];
            c.map(|c| [if (c[0] - u0).abs() > 0.5 { u0 } else { c[0] }, c[1]])
        }).collect();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let say = |_: f32| {};
        let (pos, tris) = crate::decimate::decimate_copy(&m.pos, &m.tris, &crate::decimate::Options { target: crate::decimate::Target::Tris(m.tris.len() / 8), ..Default::default() }, &crate::remesh::Ctl { say: &say, cancel: &cancel }).unwrap_or_else(|_| panic!("stopped"));
        let got = lay_over(&m.pos, &m.tris, &uv, &[], &pos, &tris);
        let (mut checked, mut close) = (0, 0);
        for (t, tri) in tris.iter().enumerate() {
            for c in 0..3 {
                let want = globe(pos[tri[c] as usize]);
                // Away from the poles and the seam, where the globe itself is not one piece.
                if want[0] < 0.15 || want[0] > 0.85 || want[1] < 0.15 || want[1] > 0.85 {
                    continue;
                }
                checked += 1;
                let g = got.uv[t * 3 + c];
                close += ((g[0] - want[0]).abs() < 0.03 && (g[1] - want[1]).abs() < 0.03) as usize;
            }
        }
        assert!(checked > 100 && close * 10 > checked * 9, "{close} of {checked} corners within 0.03");
    }

    #[test]
    fn a_seam_makes_two_islands_and_a_shared_edge_with_the_same_uvs_one() {
        // Four triangles in a row: the first two share an edge and its UVs, the second and third share the edge but not the UVs, the last two share both.
        let tris = vec![[0, 1, 2], [1, 3, 2], [3, 4, 2], [4, 5, 2]];
        let u = |x: f32| [x, 0.0];
        let mut uv = vec![u(0.0), u(1.0), u(2.0), u(1.0), u(3.0), u(2.0)];
        // the third triangle's corners 3, 4, 2 with the edge (3, 2) given other UVs than the second triangle gave it
        uv.extend([u(30.0), u(40.0), u(20.0)]);
        uv.extend([u(40.0), u(50.0), u(20.0)]);
        let island = islands(&tris, &uv);
        assert_eq!(island[0], island[1]);
        assert_ne!(island[1], island[2]);
        assert_eq!(island[2], island[3]);
    }

    #[test]
    fn blank_slots_are_left_at_the_origin() {
        let (pos, tris, uv) = square();
        let got = lay_over(&pos, &tris, &uv, &[], &pos, &[[0, 1, 2], [3, 3, 3]]);
        assert_eq!(&got.uv[3..], &[[0.0; 2]; 3]);
    }
}
