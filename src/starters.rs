//! Starter figures: a man, a woman (each realistic or stylised), a child, a head, a hand, and a dog, a cat and a bird to sculpt from.
//!
//! The people, the head and the hand are Blender's CC0 Human Base Meshes (see `assets/starters/LICENCE.md`), cleaned up and packed into
//! `assets/starters/*.bstr` (`starterfile.rs` reads them): welded, one closed skin, the same on both sides of X to the last digit, sized for a
//! real person (a man 180 cm, a woman 168 cm, a child 115 cm; the figure is built in metres and the scene's unit scales it), and split into face
//! sets by part. The child is the stylised man with a bigger head and a rounder body: Blender's bundle has no child.
//!
//! The dog (Quaternius's husky) and the bird (Isa Lousberg's round crested bird) are CC0 too, and the cat is Empire's "Cat 3D Model (FREE)"
//! (CC BY 4.0, so it is credited in the app: `credit`). All three are made the same way (`scripts/starters/make_animals.sh`): the low-poly dog
//! smoothed three levels, the cat as it comes (a closed skin of quads already), the bird's loose shells (a body ball with a wing each side,
//! feet, a beak, a crest and a tail) rebuilt as one skin, then cut on the middle plane, mirrored, given face sets by part and sized as real
//! animals (a dog 95 cm nose to tail, a cat 71 cm with its tail, a bird 20 cm).
//!
//! Figures face +Z and stand on Y, and are moved to sit in the middle of the scene. GPU-free.

use glam::Vec3;
use rayon::prelude::*;

use crate::mesh::SculptMesh;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Figure {
    Male,
    Female,
    MaleStylised,
    FemaleStylised,
    Child,
    Head,
    Hand,
    Dog,
    Cat,
    Bird,
}

/// The shipped files, by name, for the tests that check every one.
pub const ASSETS: [(&str, &[u8]); 10] = [
    ("male", include_bytes!("../assets/starters/male.bstr")),
    ("female", include_bytes!("../assets/starters/female.bstr")),
    ("male_stylised", include_bytes!("../assets/starters/male_stylised.bstr")),
    ("female_stylised", include_bytes!("../assets/starters/female_stylised.bstr")),
    ("child", include_bytes!("../assets/starters/child.bstr")),
    ("head", include_bytes!("../assets/starters/head.bstr")),
    ("hand", include_bytes!("../assets/starters/hand.bstr")),
    ("dog", include_bytes!("../assets/starters/dog.bstr")),
    ("cat", include_bytes!("../assets/starters/cat.bstr")),
    ("bird", include_bytes!("../assets/starters/bird.bstr")),
];

/// The face sets of the people: what to pick in the Face sets panel to isolate a part.
const PEOPLE: &[(u16, &str)] = &[(1, "head"), (2, "torso"), (3, "arms"), (4, "legs"), (5, "hands"), (6, "feet"), (7, "eyes")];

impl Figure {
    pub const ALL: [Figure; 10] = [Figure::Male, Figure::Female, Figure::MaleStylised, Figure::FemaleStylised, Figure::Child, Figure::Head, Figure::Hand, Figure::Dog, Figure::Cat, Figure::Bird];

    pub fn name(self) -> &'static str {
        match self {
            Figure::Male => "Male",
            Figure::Female => "Female",
            Figure::MaleStylised => "Male, stylised",
            Figure::FemaleStylised => "Female, stylised",
            Figure::Child => "Child",
            Figure::Head => "Head",
            Figure::Hand => "Hand",
            Figure::Dog => "Dog",
            Figure::Cat => "Cat",
            Figure::Bird => "Bird",
        }
    }

    /// The shipped file it comes from.
    fn asset(self) -> &'static [u8] {
        let at = match self {
            Figure::Male => 0,
            Figure::Female => 1,
            Figure::MaleStylised => 2,
            Figure::FemaleStylised => 3,
            Figure::Child => 4,
            Figure::Head => 5,
            Figure::Hand => 6,
            Figure::Dog => 7,
            Figure::Cat => 8,
            Figure::Bird => 9,
        };
        ASSETS[at].1
    }

    /// The face sets it comes in, as (number, name): what to pick in the Face sets panel to isolate a part.
    pub fn parts(self) -> &'static [(u16, &'static str)] {
        match self {
            Figure::Male | Figure::Female | Figure::MaleStylised | Figure::FemaleStylised | Figure::Child => PEOPLE,
            Figure::Head => &[(1, "head"), (2, "ears"), (3, "neck and shoulders"), (4, "eyes")],
            Figure::Hand => &[(1, "palm and wrist"), (2, "thumb"), (3, "index finger"), (4, "middle finger"), (5, "ring finger"), (6, "little finger")],
            Figure::Dog | Figure::Cat => &[(1, "head"), (2, "torso"), (3, "legs"), (4, "tail")],
            Figure::Bird => &[(1, "head"), (2, "torso"), (3, "wings"), (4, "legs"), (5, "tail")],
        }
    }

    /// A line for the menu, with the face sets it comes in.
    pub fn hint(self) -> &'static str {
        match self {
            Figure::Male => "A man 180 cm tall with a realistic build, in an A pose, from Blender's CC0 base meshes. Face sets: 1 head, 2 torso, 3 arms, 4 legs, 5 hands, 6 feet, 7 eyes",
            Figure::Female => "A woman 168 cm tall with a realistic build, in an A pose, from Blender's CC0 base meshes. Face sets: 1 head, 2 torso, 3 arms, 4 legs, 5 hands, 6 feet, 7 eyes",
            Figure::MaleStylised => "A man 180 cm tall with stylised proportions and clean quad flow, from Blender's CC0 base meshes. Face sets: 1 head, 2 torso, 3 arms, 4 legs, 5 hands, 6 feet, 7 eyes",
            Figure::FemaleStylised => "A woman 168 cm tall with stylised proportions and clean quad flow, from Blender's CC0 base meshes. Face sets: 1 head, 2 torso, 3 arms, 4 legs, 5 hands, 6 feet, 7 eyes",
            Figure::Child => "A child of about six, 115 cm tall, with a big head and a round body: the stylised man reproportioned. Face sets: 1 head, 2 torso, 3 arms, 4 legs, 5 hands, 6 feet, 7 eyes",
            Figure::Head => "A realistic head, neck and shoulders with eyes, from Blender's CC0 base meshes. Face sets: 1 head, 2 ears, 3 neck and shoulders, 4 eyes",
            Figure::Hand => "A realistic hand and wrist with fingers, from Blender's CC0 base meshes. Face sets: 1 palm and wrist, 2 thumb, 3 to 6 the fingers from index to little",
            Figure::Dog => "A standing husky 95 cm long, nose to tail, from Quaternius's CC0 animals, smoothed. Face sets: 1 head, 2 torso, 3 legs, 4 tail",
            Figure::Cat => "A standing cat 71 cm long with its tail, a 46 cm body. Face sets: 1 head, 2 torso, 3 legs, 4 tail. Credit: \"Cat 3D Model (FREE)\" by Empire (@empire2ofearth), CC BY 4.0 (Help > Credits)",
            Figure::Bird => "A plump crested bird 20 cm long, with wings, a beak and tail, from Isa Lousberg's CC0 bird, rebuilt as one skin. Face sets: 1 head, 2 torso, 3 wings, 4 legs, 5 tail",
        }
    }

    /// The credit its licence asks for, if it does (CC BY): shown in its tooltip and under **Help > Credits**.
    pub fn credit(self) -> Option<&'static crate::credits::Credit> {
        match self {
            Figure::Cat => Some(&crate::credits::CREDITS[0]),
            _ => None,
        }
    }

    /// How far the figure reaches from its middle each way in metres, to stand it on a surface.
    pub fn half_extent(self) -> Vec3 {
        match self {
            Figure::Male => Vec3::new(0.4701, 0.9, 0.1548),
            Figure::Female => Vec3::new(0.4315, 0.84, 0.1457),
            Figure::MaleStylised => Vec3::new(0.4389, 0.9, 0.1532),
            Figure::FemaleStylised => Vec3::new(0.3737, 0.84, 0.1405),
            Figure::Child => Vec3::new(0.2948, 0.575, 0.1096),
            Figure::Head => Vec3::new(0.1312, 0.1825, 0.1222),
            Figure::Hand => Vec3::new(0.0752, 0.1412, 0.0323),
            Figure::Dog => Vec3::new(0.1186, 0.3902, 0.4750),
            Figure::Cat => Vec3::new(0.0731, 0.2190, 0.3545),
            Figure::Bird => Vec3::new(0.0803, 0.0803, 0.1000),
        }
    }

    /// About how many triangles it comes with, for the panel before it is made.
    pub fn triangles(self) -> usize {
        match self {
            Figure::Male => 341_000,
            Figure::Female => 341_000,
            Figure::MaleStylised | Figure::FemaleStylised | Figure::Child => 103_000,
            Figure::Head | Figure::Hand => 106_000,
            Figure::Dog => 184_000,
            Figure::Cat => 71_000,
            Figure::Bird => 111_000,
        }
    }
}

/// The figure's points and triangles in metres, sat in the middle of the scene.
pub fn solid(f: Figure) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let p = crate::starterfile::decode(f.asset()).expect("the shipped starters are whole");
    (p.pos, p.tris)
}

/// The figure as clay in metres, with each triangle in its face set.
pub fn build(f: Figure) -> SculptMesh {
    build_scaled(f, 1.0)
}

/// The figure as clay with `per_m` scene units to the metre (1000 when the scene is in millimetres), each triangle in the face set its file gives it.
pub fn build_scaled(f: Figure, per_m: f32) -> SculptMesh {
    let p = crate::starterfile::decode(f.asset()).expect("the shipped starters are whole");
    let order = crate::mesh::paged_order(&p.pos);
    let mut remap = vec![0u32; p.pos.len()];
    for (new, &old) in order.iter().enumerate() {
        remap[old as usize] = new as u32;
    }
    let pos: Vec<Vec3> = order.iter().map(|&old| p.pos[old as usize] * per_m).collect();
    // The pages want the triangles by lowest corner; the set numbers travel with them.
    let mut keyed: Vec<([u32; 3], u16)> = p.tris.iter().zip(&p.sets).map(|(t, &s)| (t.map(|v| remap[v as usize]), s)).collect();
    keyed.par_sort_unstable_by_key(|(t, _)| (t[0].min(t[1]).min(t[2]), *t));
    let (tris, ids): (Vec<[u32; 3]>, Vec<u16>) = keyed.into_iter().unzip();
    let mut mesh = SculptMesh::from_paged(pos, tris);
    mesh.sets.install(ids, &mesh.tris, &mesh.adj, mesh.pos.len());
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn closed(tris: &[[u32; 3]]) -> bool {
        let mut e: HashMap<(u32, u32), i32> = HashMap::new();
        for t in tris {
            for k in 0..3 {
                *e.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
            }
        }
        e.iter().all(|(&(a, b), &n)| n == 1 && e.get(&(b, a)) == Some(&1))
    }

    #[test]
    fn every_figure_is_one_closed_skin_facing_out() {
        for f in Figure::ALL {
            let t = std::time::Instant::now();
            let (pos, tris) = solid(f);
            let ms = t.elapsed().as_secs_f32() * 1000.0;
            eprintln!("{}: {} triangles in {ms:.0} ms", f.name(), tris.len());
            assert!(tris.len() > 50_000 && tris.len() < 400_000, "{} has {}", f.name(), tris.len());
            assert!(closed(&tris), "{} is not closed", f.name());
            let volume: f64 = tris.iter().map(|t| pos[t[0] as usize].as_dvec3().dot(pos[t[1] as usize].as_dvec3().cross(pos[t[2] as usize].as_dvec3())) / 6.0).sum();
            assert!(volume > 0.0, "{} faces in", f.name());
            assert!(pos.iter().all(|p| p.is_finite()));
        }
    }

    /// The print check from the Print menu, on every figure as it ships: no open edges, pinches, disagreeing edges or inside-out parts, no
    /// triangle passing through another (the eyeballs sit in their sockets, not through the skin), and as many separate parts as it should have.
    #[test]
    fn the_print_check_finds_nothing_wrong_with_any_figure() {
        let s = crate::printcheck::Settings { thin: 0.0, reach: 0.0, crossings: true, walls: false };
        for f in Figure::ALL {
            let (pos, tris) = solid(f);
            let r = crate::printcheck::check(&pos, &tris, &s, &|_| {}, &|| false).expect("not cancelled");
            let shells = match f {
                Figure::Male | Figure::Female | Figure::MaleStylised | Figure::FemaleStylised | Figure::Child | Figure::Head => 3,
                _ => 1,
            };
            assert!(r.open.is_empty() && r.nonmanifold.is_empty() && r.pinched.is_empty() && r.conflicts.is_empty() && r.inside_out.is_empty(), "{}: {} open, {} non-manifold, {} pinched, {} disagreeing, {} inside out", f.name(), r.open.len(), r.nonmanifold.len(), r.pinched.len(), r.conflicts.len(), r.inside_out.len());
            assert_eq!(r.parts, shells, "{}", f.name());
            // The scans have a few places where one part touches another and passes through it a hair: lips, lids, toes. The stylised eyes
            // are tight in their sockets too. A few hundred pairs is what they have; the eyes of the realistic figures sit clear.
            assert!(r.crossings.len() < 1500, "{} has {} pairs of triangles through one another", f.name(), r.crossings.len());
            if matches!(f, Figure::Male | Figure::Female | Figure::Head) {
                let ids = crate::starterfile::decode(f.asset()).expect("whole").sets;
                let eyes = if f == Figure::Head { 4 } else { 7 };
                assert!(r.crossings.iter().all(|c| ids[c[0] as usize] != eyes && ids[c[1] as usize] != eyes), "{}'s eyes poke through", f.name());
            }
        }
    }

    #[test]
    fn the_people_are_the_height_of_a_person() {
        for (f, tall) in [(Figure::Male, 1.80), (Figure::Female, 1.68), (Figure::MaleStylised, 1.80), (Figure::FemaleStylised, 1.68), (Figure::Child, 1.15)] {
            let (pos, _) = solid(f);
            let (lo, hi) = pos.iter().fold((f32::MAX, f32::MIN), |(l, h), p| (l.min(p.y), h.max(p.y)));
            assert!((hi - lo - tall).abs() < 0.002, "{} is {} m", f.name(), hi - lo);
            assert!((lo + hi).abs() < 0.002, "{} is not in the middle", f.name());
        }
    }

    #[test]
    fn the_reach_the_menu_stands_a_figure_by_is_the_reach_it_has() {
        for f in Figure::ALL {
            let (pos, _) = solid(f);
            let (lo, hi) = pos.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(l, h), p| (l.min(*p), h.max(*p)));
            let half = (hi - lo) * 0.5;
            assert!((half - f.half_extent()).abs().max_element() < 0.01, "{}: {half:?} against {:?}", f.name(), f.half_extent());
        }
    }

    #[test]
    fn every_starter_is_the_same_on_both_sides() {
        for f in [Figure::Male, Figure::Female, Figure::MaleStylised, Figure::FemaleStylised, Figure::Child, Figure::Head, Figure::Dog, Figure::Cat, Figure::Bird] {
            let (pos, _) = solid(f);
            let (mut lo, mut hi) = (f32::MAX, f32::MIN);
            for p in &pos {
                lo = lo.min(p.x);
                hi = hi.max(p.x);
            }
            assert!((lo + hi).abs() < 1e-3, "{} reaches {lo} to {hi}", f.name());
            // Each of a sample of points has a partner across the middle: exactly, for the shipped figures.
            let mut seen: HashMap<[u32; 3], u32> = HashMap::new();
            for p in &pos {
                *seen.entry([p.x.abs().to_bits(), p.y.to_bits(), p.z.to_bits()]).or_default() += 1;
            }
            assert!(seen.values().all(|&n| n <= 2), "{}", f.name());
            let pairs = seen.values().filter(|&&n| n == 2).count();
            assert!(pairs * 100 > pos.len() * 49, "{}: only {pairs} pairs among {}", f.name(), pos.len());
        }
    }

    #[test]
    fn every_part_is_a_face_set_that_has_triangles_in_it() {
        for f in Figure::ALL {
            let mesh = build(f);
            let tally = crate::faceset::tally(mesh.sets.ids());
            for (n, name) in f.parts() {
                let count = tally.iter().find(|t| t.0 == *n).map_or(0, |t| t.1);
                assert!(count * 1000 > mesh.tris.len(), "{}'s {name} has {count} of {}", f.name(), mesh.tris.len());
            }
            assert!(tally.iter().all(|t| t.0 != 0 || t.1 == 0), "{} has plain clay", f.name());
            assert_eq!(tally.len(), f.parts().len(), "{}", f.name());
        }
    }

    #[test]
    fn a_figure_made_for_a_unit_is_that_many_times_as_big() {
        let (a, b) = (build_scaled(Figure::Male, 1.0), build_scaled(Figure::Male, 1000.0));
        assert_eq!(a.tris.len(), b.tris.len());
        assert!((b.bounds().max.y - b.bounds().min.y - 1800.0).abs() < 2.0, "a man is 1800 mm");
        assert!(b.sets.any() && a.sets.any());
    }

    #[test]
    fn the_animals_are_a_real_size() {
        // (which side, how long in metres): the dog nose to tail, the cat nose to tail tip, the bird nose to tail
        for (f, side, long) in [(Figure::Dog, 2, 0.95), (Figure::Cat, 2, 0.709), (Figure::Bird, 2, 0.20)] {
            let (pos, _) = solid(f);
            let (lo, hi) = pos.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(l, h), p| (l.min(*p), h.max(*p)));
            let e = (hi - lo)[side];
            assert!((e - long).abs() < 0.003, "{} is {e} m", f.name());
        }
    }

    #[test]
    fn the_triangles_are_not_wild() {
        for f in [Figure::Dog, Figure::Cat, Figure::Bird] {
            let (pos, tris) = solid(f);
            let mut all = Vec::new();
            for t in &tris {
                for k in 0..3 {
                    all.push((pos[t[k] as usize] - pos[t[(k + 1) % 3] as usize]).length());
                }
            }
            let mean = all.iter().sum::<f32>() / all.len() as f32;
            let longest = all.iter().cloned().fold(0.0, f32::max);
            // The dog is a low-poly model smoothed, so its flat places keep big triangles beside its fine ones (a remesh evens them out).
            assert!(longest < mean * 7.0, "{}: longest edge {longest} against a mean of {mean}", f.name());
        }
    }

    /// A starter is ordinary clay once it is in: it steps up a level with its face sets carried, and a voxel remesh of it, at a size in
    /// millimetres, comes out as a whole surface.
    #[test]
    fn a_starter_takes_a_level_and_a_remesh_and_keeps_its_face_sets() {
        use std::collections::HashMap;
        let m = build_scaled(Figure::Child, 1000.0);
        let src = crate::multires::Source { pos: &m.pos, tris: &m.tris, adj: &m.adj, mask: &[], colour: &[], hidden: m.hide.bits(), sets: m.sets.ids(), multi: m.multi.as_ref() };
        let up = crate::multires::subdivide(&src, &|_| {}).expect("a level up");
        assert_eq!(up.tris.len(), m.tris.len() * 4);
        assert_eq!(crate::faceset::tally(up.sets.ids()).len(), Figure::Child.parts().len(), "every face set comes up a level with it");
        assert!(closed(&up.tris));
        assert!((up.bounds().max.y - up.bounds().min.y - 1150.0).abs() < 3.0);
        // The remesh, to about a fifth of the triangles.
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let say = |_: f32| {};
        let size = crate::remesh::size_for(crate::remesh::area_estimate(&m.pos, &m.tris), m.tris.len() / 5);
        let r = crate::remesh::remesh(&m.pos, &m.tris, &m.adj, size, &crate::remesh::Ctl { say: &say, cancel: &cancel }).expect("a remesh");
        assert!(r.tris.len() > 10_000 && r.tris.len() < m.tris.len(), "{} triangles", r.tris.len());
        let mut e: HashMap<(u32, u32), i32> = HashMap::new();
        for t in &r.tris {
            for k in 0..3 {
                *e.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
            }
        }
        // A voxel remesh of a scan leaves a few doubled edges where lids and lips touch (surface nets pinch there): a handful in thousands, not holes.
        let open = e.iter().filter(|&(&(a, b), _)| !e.contains_key(&(b, a))).count();
        let doubled = e.values().filter(|&&n| n > 1).count();
        assert!(open + doubled < r.tris.len() / 50, "{open} open and {doubled} doubled edges in {} triangles", r.tris.len());
    }
}
