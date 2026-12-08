//! Mirroring one object and merging several into one: plain mesh arithmetic on the points and triangles, with the mask, hidden triangles and
//! face sets carried along. Nothing here touches the window or the card, so it is tested without either, and a worker runs it.

use std::sync::Arc;

use glam::{Affine3A, Vec3};

use crate::history::MeshData;

/// The whole mesh across the plane through the object's own origin that stands square to `axis` (0 for X, 1 for Y, 2 for Z). A mirrored mesh
/// turns inside out, so every triangle's corners are swapped to keep it facing out. The mask, hidden triangles and face sets stay with their
/// points and triangles (the order of both is kept). Subdivision levels come along, each level flipped like the screen's and its detail written
/// again for the flipped surface (`multires::mirror_levels`); a model whose levels carry sculpt layers gets none.
pub fn mirror(data: &MeshData, axis: usize) -> MeshData {
    let pos = data.pos.iter().map(|p| reflect(*p, axis)).collect();
    let tris = data.tris.iter().map(|t| [t[0], t[2], t[1]]).collect();
    let multi = data.multi.as_ref().and_then(|m| crate::multires::mirror_levels(m, &data.pos, &data.tris, axis)).map(Arc::new);
    MeshData { pos, tris: Arc::new(tris), mask: data.mask.clone(), colour: data.colour.clone(), hidden: data.hidden.clone(), sets: data.sets.clone(), multi, layers: None, skin: None }
}

fn reflect(mut p: Vec3, axis: usize) -> Vec3 {
    p[axis] = -p[axis];
    p
}

/// Where a mirror copy of an object stands, and how its points are changed to suit. About the object's own axes the copy stays put and only
/// its points flip. About the scene's, the copy is the object's mirror image across the plane through the scene's origin: its points flip along
/// the same axis (the turn of the object is then the mirror image of its turn) and it stands at the mirror image of the place the object does.
/// Either way the placement stays a plain move, turn and one scale, which never mirrors by itself.
pub fn mirrored_placement(at: Affine3A, axis: usize, world: bool) -> Affine3A {
    if !world {
        return at;
    }
    let (scale, rot, shift) = at.to_scale_rotation_translation();
    let flip = glam::Mat3::from_diagonal(Vec3::ONE - 2.0 * Vec3::AXES[axis]);
    let turned = glam::Quat::from_mat3(&(flip * glam::Mat3::from_quat(rot) * flip));
    Affine3A::from_scale_rotation_translation(scale, turned, flip * shift)
}

/// One object going into a merge: its mesh in its own space, and the move from there into the space of the object the rest join.
pub struct Piece {
    pub data: MeshData,
    pub into: Affine3A,
}

/// The pieces as one mesh, in the space they were all brought into: points and triangles end to end (a piece's triangles count from where its
/// points begin), the mask and hidden triangles carried over, and every piece its own face sets, so each source can still be picked out.
/// A piece brought over with a mirroring move has its triangles turned back to face out.
///
/// A piece's sets keep their divisions: the triangles it had in a set stay together in a set of their own, and the ones in none get one
/// too, so a merge of three plain objects has three sets. (A mesh holds up to 65535 sets; past that the rest share the last.)
///
/// Subdivision levels are kept when every piece has them, the same number on the same level, each made the same way, and none is mirrored by
/// its move or has sculpt layers or face set detail (`multires::merge_levels`); otherwise the merge has none.
pub fn merge(pieces: Vec<Piece>) -> MeshData {
    let (n, tn) = pieces.iter().fold((0usize, 0usize), |(n, tn), p| (n + p.data.pos.len(), tn + p.data.tris.len()));
    let any_mask = pieces.iter().any(|p| !p.data.mask.is_empty());
    let any_hidden = pieces.iter().any(|p| !p.data.hidden.is_empty());
    let any_colour = pieces.iter().any(|p| !p.data.colour.is_empty());
    let mut colour: Vec<u32> = if any_colour { Vec::with_capacity(n) } else { Vec::new() };
    let (mut pos, mut tris) = (Vec::with_capacity(n), Vec::with_capacity(tn));
    let mut mask = if any_mask { Vec::with_capacity(n) } else { Vec::new() };
    let mut hidden = if any_hidden { vec![0u64; tn.div_ceil(64)] } else { Vec::new() };
    let mut sets: Vec<u16> = Vec::with_capacity(tn);
    let mut next_set = 1u32;
    for piece in &pieces {
        let (base, first_tri) = (pos.len() as u32, tris.len());
        let flips = piece.into.matrix3.determinant() < 0.0;
        pos.extend(piece.data.pos.iter().map(|p| piece.into.transform_point3(*p)));
        tris.extend(piece.data.tris.iter().map(|t| if flips { [t[0] + base, t[2] + base, t[1] + base] } else { [t[0] + base, t[1] + base, t[2] + base] }));
        if any_mask {
            if piece.data.mask.is_empty() {
                mask.resize(pos.len(), 0.0);
            } else {
                mask.extend_from_slice(&piece.data.mask);
            }
        }
        if any_colour {
            if piece.data.colour.is_empty() {
                colour.resize(pos.len(), crate::colour::BARE);
            } else {
                colour.extend_from_slice(&piece.data.colour);
            }
        }
        if any_hidden && !piece.data.hidden.is_empty() {
            for t in 0..piece.data.tris.len() {
                if piece.data.hidden.get(t / 64).is_some_and(|w| w >> (t % 64) & 1 != 0) {
                    let at = first_tri + t;
                    hidden[at / 64] |= 1 << (at % 64);
                }
            }
        }
        // Each number this piece's triangles had (none included) becomes a number of its own in the merge.
        let mut renumber: std::collections::HashMap<u16, u16> = std::collections::HashMap::new();
        for t in 0..piece.data.tris.len() {
            let old = piece.data.sets.get(t).copied().unwrap_or(0);
            let new = *renumber.entry(old).or_insert_with(|| {
                let id = next_set.min(u16::MAX as u32) as u16;
                next_set += 1;
                id
            });
            sets.push(new);
        }
    }
    let multi = merged_levels(&pieces).map(Arc::new);
    MeshData { pos, tris: Arc::new(tris), mask, colour: Arc::new(colour), hidden: Arc::new(hidden), sets: Arc::new(sets), multi, layers: None, skin: None }
}

/// The one scale a move brings a piece in at, if it is a turn, a shift and one scale and doesn't mirror.
fn plain_scale(m: &glam::Mat3A) -> Option<f32> {
    let s = [m.x_axis.length(), m.y_axis.length(), m.z_axis.length()];
    let near = |a: f32, b: f32| (a - b).abs() <= 1e-3 * a.max(b);
    (m.determinant() > 0.0 && near(s[0], s[1]) && near(s[1], s[2]) && s[0] > 0.0).then_some(s[0])
}

fn merged_levels(pieces: &[Piece]) -> Option<crate::multires::Multires> {
    let parts: Option<Vec<crate::multires::Joining>> = pieces.iter().map(|p| Some(crate::multires::Joining { multi: p.data.multi.as_deref()?, scale: plain_scale(&p.into.matrix3)?, tris: p.data.tris.len() })).collect();
    let multi = crate::multires::merge_levels(&parts?)?;
    // What the stack says of the points and triangles has to be what the merge made.
    let (n, tn) = pieces.iter().fold((0usize, 0usize), |(n, tn), p| (n + p.data.pos.len(), tn + p.data.tris.len()));
    multi.check(n, tn).ok()?;
    Some(multi)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::SculptMesh;

    fn sphere(level: u32) -> MeshData {
        MeshData::of(&SculptMesh::icosphere(level, 1.0))
    }

    /// The volume a closed mesh holds, by the divergence theorem: positive when its triangles face out.
    fn volume(d: &MeshData) -> f32 {
        d.tris.iter().map(|t| d.pos[t[0] as usize].dot(d.pos[t[1] as usize].cross(d.pos[t[2] as usize])) / 6.0).sum()
    }

    #[test]
    fn a_mirror_turns_every_triangle_so_the_copy_still_faces_out() {
        let mut d = sphere(2);
        d.pos.iter_mut().for_each(|p| *p += Vec3::new(2.0, 0.3, -0.1));
        for axis in 0..3 {
            let m = mirror(&d, axis);
            assert!(volume(&m) > 0.0, "axis {axis}: the copy is inside out");
            assert!((volume(&m) - volume(&d)).abs() < 1e-3);
            assert_eq!(m.pos.len(), d.pos.len());
            for (a, b) in d.pos.iter().zip(&m.pos) {
                assert_eq!(a[axis], -b[axis]);
                assert_eq!(a[(axis + 1) % 3], b[(axis + 1) % 3]);
            }
        }
    }

    #[test]
    fn a_mirror_keeps_the_mask_the_hidden_triangles_and_the_sets_with_their_points() {
        let mut d = sphere(1);
        d.mask = (0..d.pos.len()).map(|i| i as f32 / d.pos.len() as f32).collect();
        d.hidden = Arc::new(vec![0b101]);
        d.sets = Arc::new((0..d.tris.len()).map(|t| (t % 3) as u16).collect());
        let m = mirror(&d, 0);
        assert_eq!(m.mask, d.mask);
        assert_eq!(*m.hidden, *d.hidden);
        assert_eq!(*m.sets, *d.sets);
        // The triangle is the same one with two corners swapped.
        assert_eq!(m.tris[5], [d.tris[5][0], d.tris[5][2], d.tris[5][1]]);
    }

    #[test]
    fn a_mirrored_placement_is_the_mirror_image_and_never_a_reflection() {
        let turn = glam::Quat::from_euler(glam::EulerRot::XYZ, 0.4, -0.7, 1.1);
        let at = Affine3A::from_scale_rotation_translation(Vec3::splat(1.5), turn, Vec3::new(2.0, 1.0, -3.0));
        for axis in 0..3 {
            // Mirror a point of the object two ways: in the scene, and by the copy's own placement on the flipped point.
            let was = Vec3::new(0.3, -0.2, 0.9);
            let want = reflect(at.transform_point3(was), axis);
            let copy = mirrored_placement(at, axis, true);
            assert!(copy.matrix3.determinant() > 0.0, "a placement can't be a reflection");
            let got = copy.transform_point3(reflect(was, axis));
            assert!(got.distance(want) < 1e-5, "axis {axis}: {got:?} against {want:?}");
        }
        assert_eq!(mirrored_placement(at, 0, false), at, "about its own axes the copy stays where it is");
    }

    #[test]
    fn a_merge_lays_the_pieces_end_to_end_in_the_first_ones_space() {
        let (a, b) = (sphere(1), sphere(1));
        let (n, tn) = (a.pos.len(), a.tris.len());
        let m = merge(vec![Piece { data: a, into: Affine3A::IDENTITY }, Piece { data: b, into: Affine3A::from_translation(Vec3::new(5.0, 0.0, 0.0)) }]);
        assert_eq!((m.pos.len(), m.tris.len()), (2 * n, 2 * tn));
        assert!((m.pos[n] - m.pos[0]).abs_diff_eq(Vec3::new(5.0, 0.0, 0.0), 1e-6));
        assert!(m.tris[tn].iter().all(|&v| v as usize >= n), "the second's triangles count from its own points");
        assert!(volume(&m) > 0.0 && (volume(&m) - 2.0 * volume(&sphere(1))).abs() < 1e-3);
    }

    #[test]
    fn a_merge_carries_the_mask_the_hidden_triangles_and_gives_each_piece_its_own_sets() {
        let mut a = sphere(1);
        let mut b = sphere(1);
        a.mask = vec![0.5; a.pos.len()];
        b.hidden = Arc::new(vec![1 << 3]);
        b.sets = Arc::new((0..b.tris.len()).map(|t| (t % 2) as u16).collect());
        let (n, tn) = (a.pos.len(), a.tris.len());
        let m = merge(vec![Piece { data: a, into: Affine3A::IDENTITY }, Piece { data: b, into: Affine3A::IDENTITY }]);
        assert_eq!(m.mask.len(), 2 * n);
        assert!(m.mask[..n].iter().all(|&v| v == 0.5) && m.mask[n..].iter().all(|&v| v == 0.0), "a piece with no mask is unmasked");
        // The third triangle of the second piece is hidden, and nothing else is.
        let hidden: Vec<usize> = (0..2 * tn).filter(|&t| m.hidden[t / 64] >> (t % 64) & 1 != 0).collect();
        assert_eq!(hidden, vec![tn + 3]);
        // The first piece is one set; the second keeps its two, each of them new.
        let first: std::collections::BTreeSet<u16> = m.sets[..tn].iter().copied().collect();
        let second: std::collections::BTreeSet<u16> = m.sets[tn..].iter().copied().collect();
        assert_eq!((first.len(), second.len()), (1, 2));
        assert!(first.is_disjoint(&second) && !first.contains(&0) && !second.contains(&0));
    }

    #[test]
    fn a_piece_brought_over_in_a_mirror_is_turned_back_to_face_out() {
        let a = sphere(1);
        let flipped = Affine3A::from_scale(Vec3::new(-1.0, 1.0, 1.0));
        let m = merge(vec![Piece { data: a, into: flipped }]);
        assert!(volume(&m) > 0.0);
    }

    use crate::multires::{Source, lower, raise, subdivide};

    fn source(m: &SculptMesh) -> Source<'_> {
        Source { pos: &m.pos, tris: &m.tris, adj: &m.adj, mask: m.mask.values(), colour: &[], hidden: m.hide.bits(), sets: m.sets.ids(), multi: m.multi.as_ref() }
    }

    /// A lumpy model with two levels, stepped down to the lower one, so its upper level is kept as detail (with some of it masked and hidden).
    fn levelled(seed: f32) -> SculptMesh {
        let mut base = SculptMesh::icosphere(2, 1.0);
        let pos: Vec<Vec3> = base.pos.iter().map(|p| *p * (1.0 + 0.07 * (p.x * 3.0 + seed).sin() * (p.y * 2.0 + p.z).cos())).collect();
        base.set_positions(pos);
        let mut up = subdivide(&source(&base), &|_| {}).unwrap();
        let pos: Vec<Vec3> = up.pos.iter().map(|p| *p * (1.0 + 0.01 * (p.x * 30.0 + seed).sin() * (p.z * 25.0).cos())).collect();
        up.set_positions(pos);
        let mask: Vec<f32> = (0..up.pos.len()).map(|i| if i % 5 == 0 { 0.5 } else { 0.0 }).collect();
        up.mask.install(mask);
        let mut bits = vec![0u64; up.tris.len().div_ceil(64)];
        bits[1] |= 1 << 7;
        up.hide.install(bits, &up.tris, &up.adj, up.pos.len());
        lower(&source(&up), &|_| {}).unwrap()
    }

    fn raised(d: MeshData) -> SculptMesh {
        let m = d.into_mesh();
        raise(&source(&m), &|_| {}).unwrap()
    }

    #[test]
    fn a_mirror_keeps_the_levels_and_what_they_raise_to_is_the_mirror_image() {
        let m = levelled(0.3);
        let data = MeshData::of(&m);
        let top = raised(data.clone_data());
        for axis in 0..3 {
            let mirrored = mirror(&data, axis);
            assert!(mirrored.multi.is_some(), "axis {axis}: the levels came along");
            mirrored.multi.as_ref().unwrap().check(mirrored.pos.len(), mirrored.tris.len()).unwrap();
            let up = raised(mirrored);
            assert_eq!(up.pos.len(), top.pos.len());
            let gap = top.pos.iter().zip(&up.pos).map(|(a, b)| a.distance(reflect(*b, axis))).fold(0.0, f32::max);
            assert!(gap < 1e-4, "axis {axis}: the upper level is {gap} from the mirror image");
            assert!(volume(&MeshData::of(&up)) > 0.0, "axis {axis}: the upper level faces out");
            // The mask and the hidden triangles at the upper level come along too.
            assert_eq!(up.mask.values().len(), top.mask.values().len());
            assert!(up.mask.values().iter().zip(top.mask.values()).all(|(a, b)| (a - b).abs() < 1e-6));
            assert_eq!(up.hide.bits(), top.hide.bits());
        }
    }

    #[test]
    fn a_merge_keeps_the_levels_when_the_pieces_have_matching_ones_and_each_raises_as_it_did() {
        let (a, b) = (MeshData::of(&levelled(0.1)), MeshData::of(&levelled(1.7)));
        let (top_a, top_b) = (raised(a.clone_data()), raised(b.clone_data()));
        let into = Affine3A::from_scale_rotation_translation(Vec3::splat(2.0), glam::Quat::from_rotation_y(0.7), Vec3::new(5.0, 1.0, -2.0));
        let merged = merge(vec![Piece { data: a, into: Affine3A::IDENTITY }, Piece { data: b, into }]);
        let multi = merged.multi.as_ref().expect("both had two levels on the lower one");
        multi.check(merged.pos.len(), merged.tris.len()).unwrap();
        let up = raised(merged);
        let na = top_a.pos.len();
        assert_eq!(up.pos.len(), na + top_b.pos.len());
        let gap_a = top_a.pos.iter().zip(&up.pos[..na]).map(|(x, y)| x.distance(*y)).fold(0.0, f32::max);
        let gap_b = top_b.pos.iter().zip(&up.pos[na..]).map(|(x, y)| into.transform_point3(*x).distance(*y)).fold(0.0, f32::max);
        assert!(gap_a < 1e-4 && gap_b < 1e-3, "{gap_a} {gap_b}");
        // The hidden triangle of each is still hidden, and the masks are where they were.
        let hidden = |m: &SculptMesh| (0..m.tris.len()).filter(|&t| m.hide.bits()[t / 64] >> (t % 64) & 1 != 0).count();
        assert_eq!(hidden(&up), hidden(&top_a) + hidden(&top_b));
        let masked = |m: &SculptMesh| m.mask.values().iter().filter(|v| **v > 0.0).count();
        assert_eq!(masked(&up), masked(&top_a) + masked(&top_b));
    }

    #[test]
    fn a_merge_drops_the_levels_when_they_do_not_match() {
        let with = MeshData::of(&levelled(0.1));
        let without = sphere(2);
        let m = merge(vec![Piece { data: with.clone_data(), into: Affine3A::IDENTITY }, Piece { data: without, into: Affine3A::IDENTITY }]);
        assert!(m.multi.is_none(), "one piece with levels and one without");
        // Another level on one of them, or a mirroring move, or a stretch.
        let top = raise(&source(&levelled(0.2)), &|_| {}).unwrap();
        let taller = MeshData::of(&subdivide(&source(&top), &|_| {}).unwrap());
        let m = merge(vec![Piece { data: with.clone_data(), into: Affine3A::IDENTITY }, Piece { data: taller, into: Affine3A::IDENTITY }]);
        assert!(m.multi.is_none(), "a different number of levels, on a different one");
        let flipped = Affine3A::from_scale(Vec3::new(-1.0, 1.0, 1.0));
        let m = merge(vec![Piece { data: with.clone_data(), into: Affine3A::IDENTITY }, Piece { data: with.clone_data(), into: flipped }]);
        assert!(m.multi.is_none() && volume(&m) > 0.0);
        let stretch = Affine3A::from_scale(Vec3::new(1.0, 2.0, 1.0));
        let m = merge(vec![Piece { data: with.clone_data(), into: Affine3A::IDENTITY }, Piece { data: with, into: stretch }]);
        assert!(m.multi.is_none());
    }
}
