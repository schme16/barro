//! Keeping a painting through a step that keeps the surface and only changes its triangles: a level step (each triangle cut into four, or four joined
//! back into one) and a split (a part of the triangles, as they were). The maps are the maps and every point of the surface is still where its paint is,
//! so nothing is baked: the new triangles take their UVs from the old ones, and the maps are shared, so it is instant and loses nothing.
//!
//! A subdivision cuts a triangle into four by the middles of its edges (`multires.rs`), and a UV is flat, so a corner at the middle of an edge has the
//! middle of the two UVs. Stepping down is the same read backwards: a triangle's corners are the corners of the children that sit on them. When the
//! UVs of the level above are not that (a painting laid on it in Umber, with a seam through the middle of a triangle), stepping down can't get them
//! back from the corners alone and says so, and `rebake.rs` bakes it instead.

use std::sync::Arc;

use glam::{Vec2, Vec3};
use rayon::prelude::*;

use crate::mesh::SculptMesh;
use crate::rebake::Rebaker;
use crate::remesh::{Ctl, Stop};
use crate::skin::Skin;

/// Where each child triangle sits in the order they were made: triangle `t` of the level below splits into `4t` to `4t + 3`.
fn made_at(made: Option<&[u32]>, i: usize) -> usize {
    made.map_or(i, |m| m[i] as usize)
}

/// The UVs of the four children of a triangle, in the order they are made (`[a, ab, ca]`, `[b, bc, ab]`, `[c, ca, bc]`, `[ab, bc, ca]`).
fn children(q: [Vec2; 3]) -> [[Vec2; 3]; 4] {
    let (ab, bc, ca) = ((q[0] + q[1]) * 0.5, (q[1] + q[2]) * 0.5, (q[2] + q[0]) * 0.5);
    [[q[0], ab, ca], [q[1], bc, ab], [q[2], ca, bc], [ab, bc, ca]]
}

fn corners(uv: &[[f32; 2]], t: usize) -> [Vec2; 3] {
    std::array::from_fn(|k| Vec2::from(uv[t * 3 + k]))
}

/// The painting on the level above `old`'s triangles: `tris` are the new ones, and `made` says which child of which triangle each is (`None` when they are in the
/// order they were made). `None` when the counts don't fit.
pub fn up(old: &Skin, made: Option<&[u32]>, tris: &Arc<Vec<[u32; 3]>>) -> Option<Skin> {
    let n = tris.len();
    if old.uv.len() * 4 != n * 3 || made.is_some_and(|m| m.len() != n) {
        return None;
    }
    let mut uv = vec![[0.0f32; 2]; n * 3];
    uv.par_chunks_mut(3).enumerate().for_each(|(i, out)| {
        let nat = made_at(made, i);
        let kids = children(corners(&old.uv, nat / 4));
        for (o, q) in out.iter_mut().zip(kids[nat % 4]) {
            *o = q.to_array();
        }
    });
    let mat = if old.mat.is_empty() { Vec::new() } else { (0..n).into_par_iter().map(|i| old.mat[made_at(made, i) / 4]).collect() };
    Some(old.relaid(uv, mat, tris.clone()))
}

/// The painting on the level below `old`'s triangles, which `tris` are: the corners of each triangle are those of the children that sit on them. `made` is the
/// upper level's, as for `up`. `None` when the counts don't fit or the UVs aren't what a subdivision of them would be (to a quarter of a texel).
pub fn down(old: &Skin, made: Option<&[u32]>, tris: &Arc<Vec<[u32; 3]>>) -> Option<Skin> {
    let n = tris.len();
    let kids = old.uv.len() / 3;
    if kids != n * 4 || old.uv.len() % 3 != 0 || made.is_some_and(|m| m.len() != kids) {
        return None;
    }
    // Which of the level's triangles each child (in the order they were made) is.
    let mut at = vec![0u32; kids];
    for i in 0..kids {
        at[made_at(made, i)] = i as u32;
    }
    let mut uv = vec![[0.0f32; 2]; n * 3];
    uv.par_chunks_mut(3).enumerate().for_each(|(p, out)| {
        for k in 0..3 {
            out[k] = old.uv[at[p * 4 + k] as usize * 3];
        }
    });
    // Cut up again, they have to give the UVs the level above has.
    let slack = 0.25 / old.side.max(1) as f32;
    let fits = (0..n).into_par_iter().all(|p| {
        let again = children(corners(&uv, p));
        (0..4).all(|k| {
            let had = corners(&old.uv, at[p * 4 + k] as usize);
            (0..3).all(|c| (had[c] - again[k][c]).abs().max_element() <= slack)
        })
    });
    if !fits {
        return None;
    }
    let mat = if old.mat.is_empty() { Vec::new() } else { (0..n).into_par_iter().map(|p| old.mat[at[p * 4] as usize]).collect() };
    Some(old.relaid(uv, mat, tris.clone()))
}

/// The painting on some of `old`'s triangles, as they were: triangle `k` of `tris` is triangle `from[k]` of the old ones (what a split leaves each part).
pub fn part(old: &Skin, from: &[u32], tris: &Arc<Vec<[u32; 3]>>) -> Option<Skin> {
    if from.len() != tris.len() || old.uv.len() % 3 != 0 || from.iter().any(|&f| f as usize * 3 + 3 > old.uv.len()) {
        return None;
    }
    let mut uv = vec![[0.0f32; 2]; from.len() * 3];
    uv.par_chunks_mut(3).zip(from.par_iter()).for_each(|(out, &f)| out.copy_from_slice(&old.uv[f as usize * 3..f as usize * 3 + 3]));
    let mat = if old.mat.is_empty() { Vec::new() } else { from.iter().map(|&f| old.mat[f as usize]).collect() };
    Some(old.relaid(uv, mat, tris.clone()))
}

/// How much of the map the triangles `from` of `old` lie on, from nothing to one: a part that uses a small share of the maps would carry the rest for nothing.
pub fn share(old: &Skin, from: &[u32]) -> f32 {
    let area: f64 = from
        .par_iter()
        .map(|&f| {
            let q = corners(&old.uv, f as usize);
            ((q[1] - q[0]).perp_dot(q[2] - q[0]).abs() * 0.5) as f64
        })
        .sum();
    area as f32
}

/// The map side a part needs to be as sharp as the old one was, if its charts were packed again: the share of the old map it lies on, with room for the packing
/// (about half is lost between charts), taken up to a power of two. A part that needs less than the old side is baked at that; the rest carry the old maps whole.
fn side_for(old: &Skin, from: &[u32]) -> u32 {
    let need = old.side as f32 * (share(old, from) * 2.0).max(0.0).sqrt();
    (need.ceil() as u32).next_power_of_two().clamp(512, old.side.max(512))
}

/// Gives `mesh`, a part of the model `old` is painted on (`from` says which old triangle each of its triangles is), the painting it had there. A part that
/// uses most of the maps carries them as they are (`part`); a small one is baked onto a map of its own at a smaller side (`rebake.rs`), so a hundred
/// pieces of a model don't each hold the whole of its maps. `baker` is made the first time it is needed and kept for the next part.
#[allow(clippy::too_many_arguments)]
pub fn keep_part<'a>(old: &'a Arc<Skin>, pos: &'a [Vec3], tris: &'a [[u32; 3]], from: &[u32], mesh: &mut SculptMesh, baker: &mut Option<Rebaker<'a>>, ctl: &Ctl) -> Result<(), Stop> {
    let side = side_for(old, from);
    if side >= old.side {
        mesh.skin = part(old, from, &mesh.tris).map(Arc::new);
        if mesh.skin.is_some() {
            return Ok(());
        }
    }
    if baker.is_none() {
        *baker = Some(Rebaker::new(old, pos, tris)?);
    }
    let skin = baker.as_ref().expect("made above").bake_at(&mesh.pos, &mesh.tris, side.min(old.side), ctl)?;
    mesh.skin = Some(Arc::new(skin));
    Ok(())
}

/// Gives `mesh`, a shell made from some of `old`'s triangles (extract: the triangles as they were on the outside, turned over on the inside, and a band between
/// them), the painting they had. `from` are the old triangles it was made from, for how much of the maps it uses, and `corner[3k + j]` is the old corner (triangle
/// times three plus its place) that corner `j` of the shell's triangle `k` stands on, which is where it takes its UV. A shell that uses most of the maps shares
/// them, as a part does; a small one is baked onto a map of its own at the size it needs (`rebake.rs`).
#[allow(clippy::too_many_arguments)]
pub fn keep_shell<'a>(old: &'a Arc<Skin>, pos: &'a [Vec3], tris: &'a [[u32; 3]], from: &[u32], corner: &[u32], mesh: &mut SculptMesh, baker: &mut Option<Rebaker<'a>>, ctl: &Ctl) -> Result<(), Stop> {
    let side = side_for(old, from);
    if side >= old.side && corner.len() == mesh.tris.len() * 3 && corner.iter().all(|&c| (c as usize) < old.uv.len()) {
        let mut uv = vec![[0.0f32; 2]; corner.len()];
        uv.par_iter_mut().zip(corner.par_iter()).for_each(|(out, &c)| *out = old.uv[c as usize]);
        let mat = if old.mat.is_empty() { Vec::new() } else { corner.par_chunks(3).map(|c| old.mat[c[0] as usize / 3]).collect() };
        mesh.skin = Some(Arc::new(old.relaid(uv, mat, mesh.tris.clone())));
        return Ok(());
    }
    if baker.is_none() {
        *baker = Some(Rebaker::new(old, pos, tris)?);
    }
    let skin = baker.as_ref().expect("made above").bake_at(&mesh.pos, &mesh.tris, side.min(old.side), ctl)?;
    mesh.skin = Some(Arc::new(skin));
    Ok(())
}

/// Gives `mesh`, a part of a model that was cut up (split to fit: new triangles at the cuts, so no triangle of the part is the old one throughout), a painting baked
/// from `baker`'s, on a map of the size the part needs (`Rebaker::side_for`).
pub fn bake_piece(baker: &Rebaker, mesh: &mut SculptMesh, ctl: &Ctl) -> Result<(), Stop> {
    let side = baker.side_for(&mesh.pos, &mesh.tris);
    mesh.skin = Some(Arc::new(baker.bake_at(&mesh.pos, &mesh.tris, side, ctl)?));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::SculptMesh;
    use crate::multires::{self, Rule, Source};
    use crate::skinundo_tests::painted;

    fn level_above(m: &SculptMesh) -> SculptMesh {
        let src = Source { pos: &m.pos, tris: &m.tris, adj: &m.adj, mask: &[], colour: &[], hidden: &[], sets: &[], multi: None };
        multires::subdivide_with(&src, Rule::Simple, &|_| {}).unwrap()
    }

    fn made_of(m: &SculptMesh) -> Option<Arc<Vec<u32>>> {
        let multi = m.multi.as_ref().unwrap();
        multi.levels[multi.current].made.clone()
    }

    /// The fixture's UVs are where each corner sits, flat: a subdivision made the simple way puts a point halfway along its edge, so the UVs that come out of
    /// the carry are where the new corners sit, to the last digit.
    #[test]
    fn a_level_up_has_the_uvs_of_where_its_corners_sit() {
        let m = painted(2);
        let above = level_above(&m);
        let made = made_of(&above);
        let skin = up(m.skin().unwrap(), made.as_deref().map(|v| v.as_slice()), &above.tris).unwrap();
        assert_eq!(skin.uv.len(), above.tris.len() * 3);
        for (t, tri) in above.tris.iter().enumerate() {
            for k in 0..3 {
                let p = above.pos[tri[k] as usize];
                let want = Vec2::new(p.x * 0.5 + 0.5, p.y * 0.5 + 0.5);
                assert!((Vec2::from(skin.uv[t * 3 + k]) - want).abs().max_element() < 1e-5, "triangle {t} corner {k}");
            }
        }
        assert!(Arc::ptr_eq(&skin.maps, &m.skin().unwrap().maps), "the maps aren't shared");
        assert!(Arc::ptr_eq(&skin.tris, &above.tris));
    }

    #[test]
    fn a_step_down_gives_back_the_uvs_it_came_from() {
        let m = painted(2);
        let above = level_above(&m);
        let made = made_of(&above);
        let made = made.as_deref().map(|v| v.as_slice());
        let skin = Arc::new(up(m.skin().unwrap(), made, &above.tris).unwrap());
        let back = down(&skin, made, &m.tris).unwrap();
        assert_eq!(*back.uv, *m.skin().unwrap().uv);
    }

    #[test]
    fn a_step_down_won_t_guess_uvs_that_were_not_made_by_a_subdivision() {
        let m = painted(2);
        let above = level_above(&m);
        let made = made_of(&above);
        let made = made.as_deref().map(|v| v.as_slice());
        let skin = up(m.skin().unwrap(), made, &above.tris).unwrap();
        // A seam through the middle of a triangle: one corner of one child is somewhere else on the map.
        let mut uv = (*skin.uv).clone();
        uv[7][0] += 0.2;
        let odd = skin.relaid(uv, Vec::new(), above.tris.clone());
        assert!(down(&odd, made, &m.tris).is_none());
    }

    #[test]
    fn a_big_part_carries_the_maps_and_a_small_one_gets_smaller_maps_of_its_own() {
        let m = painted(3);
        // Maps of a size a real painting has (the fixture's own are tiny, and nothing goes below 512).
        let old = Arc::new(Skin::baked([vec![128u8; 1024 * 1024 * 4], vec![128u8; 1024 * 1024 * 4], vec![128u8; 1024 * 1024 * 4]], 1024, (*m.skin().unwrap().uv).clone(), m.tris.clone()).unwrap());
        let (say, cancel) = (|_: f32| {}, std::sync::atomic::AtomicBool::new(false));
        let ctl = Ctl { say: &say, cancel: &cancel };
        let mut baker = None;
        let take = |every: u32| -> (Vec<u32>, SculptMesh) {
            let from: Vec<u32> = (0..m.tris.len() as u32).filter(|t| t % every == 0).collect();
            let tris: Vec<[u32; 3]> = from.iter().map(|&t| m.tris[t as usize]).collect();
            (from, SculptMesh::from_shared(m.pos.clone(), Arc::new(tris)))
        };
        let (from, mut big) = take(1);
        keep_part(&old, &m.pos, &m.tris, &from, &mut big, &mut baker, &ctl).unwrap();
        let got = big.skin().unwrap();
        assert!(Arc::ptr_eq(&got.maps, &old.maps) && baker.is_none(), "the whole of the model should carry its maps");
        let (from, mut small) = take(40);
        keep_part(&old, &m.pos, &m.tris, &from, &mut small, &mut baker, &ctl).unwrap();
        let got = small.skin().unwrap();
        assert!(got.side < old.side && got.side >= 512, "side {} against {}", got.side, old.side);
        assert!(baker.is_some() && !Arc::ptr_eq(&got.maps, &old.maps));
    }

    #[test]
    fn a_part_keeps_the_uvs_and_materials_of_the_triangles_it_has() {
        let m = painted(2);
        let old = m.skin().unwrap();
        let from: Vec<u32> = (0..m.tris.len() as u32).filter(|t| t % 3 == 0).collect();
        let tris = Arc::new(from.iter().map(|&t| m.tris[t as usize]).collect::<Vec<_>>());
        let part = part(old, &from, &tris).unwrap();
        for (k, &f) in from.iter().enumerate() {
            assert_eq!(part.uv[k * 3..k * 3 + 3], old.uv[f as usize * 3..f as usize * 3 + 3]);
        }
        let all: Vec<u32> = (0..m.tris.len() as u32).collect();
        let s = share(old, &all);
        assert!(s > 0.1, "{s}");
        assert!(share(old, &from) < s * 0.5);
    }
}
