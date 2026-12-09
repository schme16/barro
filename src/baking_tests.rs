//! The game export pair (`baking.rs`): names that match, UVs that fit and never overlap, seams on the face sets' borders, a high and a low of the same surface, and
//! files the importer reads back. No window and no card.

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use glam::{Vec2, Vec3};

use crate::baking::*;
use crate::decimate::Target;
use crate::io::{Progress, Scene};
use crate::mesh::SculptMesh;
use crate::multires::{self, Source};
use crate::remesh::{Ctl, Stop};

/// A sphere with a little wobble so it is not too regular.
fn ball(level: u32) -> SculptMesh {
    let mut m = SculptMesh::icosphere(level, 10.0);
    let pos: Vec<Vec3> = m.pos.iter().map(|p| *p * (1.0 + 0.04 * (0.7 * p.x + 0.4 * p.y).sin() * (0.5 * p.z).cos())).collect();
    m.set_positions(pos);
    m
}

/// The same with a different wobble at every point: rough clay, which folds a chart unless the unwrap watches for it.
fn rough(level: u32) -> SculptMesh {
    let mut m = SculptMesh::icosphere(level, 10.0);
    let pos: Vec<Vec3> = m.pos.iter().enumerate().map(|(i, p)| *p * (1.0 + 0.04 * ((i as f32) * 0.37).sin())).collect();
    m.set_positions(pos);
    m
}

/// Face sets by where each triangle's middle is.
fn with_sets(m: &mut SculptMesh, f: impl Fn(Vec3) -> u16) {
    let ids: Vec<u16> = m.tris.iter().map(|t| f((m.pos[t[0] as usize] + m.pos[t[1] as usize] + m.pos[t[2] as usize]) / 3.0)).collect();
    let n = m.pos.len();
    m.sets.install(ids, &m.tris, &m.adj, n);
}

/// Paint on the points with x above zero.
fn with_colour(m: &mut SculptMesh) {
    let c: Vec<u32> = m.pos.iter().map(|p| if p.x > 0.0 { crate::colour::pack([200, (p.y * 10.0 + 100.0).clamp(0.0, 255.0) as u8, 40, 255]) } else { crate::colour::BARE }).collect();
    m.colour.install(c);
}

/// The model at `top` levels, standing on its lowest (sphere level 2).
fn levelled(top: u32) -> SculptMesh {
    let mut m = ball(2);
    for _ in 2..top {
        let src = Source { pos: &m.pos, tris: &m.tris, adj: &m.adj, mask: &[], colour: m.colour.values(), hidden: &[], sets: m.sets.ids(), multi: m.multi.as_ref() };
        m = multires::subdivide(&src, &|_| {}).unwrap();
    }
    m
}

fn lowered(m: &SculptMesh) -> SculptMesh {
    let src = Source { pos: &m.pos, tris: &m.tris, adj: &m.adj, mask: &[], colour: m.colour.values(), hidden: &[], sets: m.sets.ids(), multi: m.multi.as_ref() };
    multires::lower(&src, &|_| {}).unwrap()
}

fn scene_of(m: &SculptMesh, name: &str) -> Scene {
    Scene { name: name.into(), pos: m.pos.clone(), tris: m.tris.clone(), multires: m.multi.clone(), sets: m.sets.ids().clone(), colour: m.colour.shared().clone(), hidden: m.hide.bits().clone(), ..Scene::default() }
}

fn run(scene: &Scene, opts: &Options) -> Built {
    let (cancel, say) = (AtomicBool::new(false), |_: f32| {});
    build(scene, opts, &Ctl { say: &say, cancel: &cancel }).unwrap()
}

fn options() -> Options {
    Options { low: LowFrom::Decimate(Target::Percent(10.0)), side: 1024, to: crate::units::Unit::Mm, ..Options::default() }
}

/// Umber's rule for which parts bake onto which (`highpoly::match_name` there), as it is today.
fn match_name(name: &str) -> String {
    let mut s = name.trim().to_lowercase();
    if let Some((head, tail)) = s.rsplit_once('.')
        && !tail.is_empty()
        && tail.bytes().all(|b| b.is_ascii_digit())
    {
        s = head.to_string();
    }
    for marker in ["lowpoly", "highpoly", "low", "high", "lp", "hp"] {
        if let Some(head) = s.strip_suffix(marker)
            && let Some(head) = head.strip_suffix(['_', '-', '.', ' '])
            && !head.trim().is_empty()
        {
            return head.trim().to_string();
        }
    }
    s
}

/// How many texel centres lie inside the middle of more than one triangle.
fn overlapping_texels(uv: &[[f32; 2]], side: usize) -> usize {
    let mut hits = vec![0u8; side * side];
    for q in uv.chunks(3) {
        let p: Vec<Vec2> = q.iter().map(|c| Vec2::from(*c) * side as f32).collect();
        let area = (p[1] - p[0]).perp_dot(p[2] - p[0]);
        if area.abs() < 1e-6 {
            continue;
        }
        let (lo, hi) = (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2]));
        for y in (lo.y.floor().max(0.0) as usize)..=(hi.y.ceil() as usize).min(side - 1) {
            for x in (lo.x.floor().max(0.0) as usize)..=(hi.x.ceil() as usize).min(side - 1) {
                let c = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                let w = [(p[1] - p[0]).perp_dot(c - p[0]) / area, (p[2] - p[1]).perp_dot(c - p[1]) / area, (p[0] - p[2]).perp_dot(c - p[2]) / area];
                if w.iter().all(|&w| w > 0.002) {
                    hits[y * side + x] = hits[y * side + x].saturating_add(1);
                }
            }
        }
    }
    hits.iter().filter(|&&h| h > 1).count()
}

/// Three balls side by side, each its own object, the first with face sets and some paint.
fn three_objects() -> Scene {
    let mut a = ball(3);
    with_sets(&mut a, |c| if c.x > 0.0 { 1 } else { 2 });
    with_colour(&mut a);
    let (b, c) = (ball(3), ball(3));
    let mut scene = scene_of(&a, "Head");
    scene.more = vec![scene_of(&b, "Torso"), scene_of(&c, "Arm.001")];
    scene.more[0].props.transform = glam::Affine3A::from_translation(Vec3::new(30.0, 0.0, 0.0)).to_cols_array();
    scene.more[1].props.transform = glam::Affine3A::from_translation(Vec3::new(0.0, 30.0, 0.0)).to_cols_array();
    scene
}

#[test]
fn every_low_has_a_high_of_the_same_name_and_umbers_match_pairs_them() {
    let built = run(&three_objects(), &options());
    assert_eq!(built.parts.len(), 3);
    let lows: Vec<String> = built.parts.iter().map(|p| p.name.clone()).collect();
    let highs: Vec<String> = built.parts.iter().map(|p| format!("{}_high", p.name)).collect();
    // What Umber makes of each name: one low for each high and one high for each low.
    let (l, h): (BTreeSet<String>, BTreeSet<String>) = (lows.iter().map(|n| match_name(n)).collect(), highs.iter().map(|n| match_name(n)).collect());
    assert_eq!(l.len(), 3);
    assert_eq!(l, h, "{lows:?} against {highs:?}");
    // "Arm.001" would have lost its ending (and "Arm" would match the wrong part): the dot is gone.
    assert!(lows.contains(&"Arm_001".to_string()), "{lows:?}");
}

#[test]
fn names_are_made_safe_for_the_match() {
    let mut taken = BTreeSet::new();
    let names: Vec<String> = ["Rock.001", "Arm_low", "arm", "Arm", "Leg high", "", "Hand_hp", "Hip"].iter().map(|n| unique_name_for_test(n, &mut taken)).collect();
    assert_eq!(names, ["Rock_001", "Arm_low_part", "arm", "Arm_2", "Leg high_part", "Part", "Hand_hp_part", "Hip"]);
    for n in &names {
        // The low and the high of a name match each other and nothing else.
        assert_eq!(match_name(n), match_name(&format!("{n}_high")), "{n}");
    }
    assert_eq!(names.iter().map(|n| match_name(n)).collect::<BTreeSet<_>>().len(), names.len(), "two names match the same part");
}

fn unique_name_for_test(wanted: &str, taken: &mut BTreeSet<String>) -> String {
    crate::baking::unique_name(wanted, taken)
}

#[test]
fn the_lows_uvs_fit_the_square_and_no_two_charts_overlap() {
    let opts = options();
    let built = run(&three_objects(), &opts);
    let mut all = Vec::new();
    for p in &built.parts {
        assert_eq!(p.uv.len(), p.low.tris.len() * 3);
        all.extend_from_slice(&p.uv);
    }
    assert!(all.iter().all(|q| q[0] >= 0.0 && q[0] <= 1.0 && q[1] >= 0.0 && q[1] <= 1.0), "a corner is off the map");
    assert!(built.charts >= 3);
    assert_eq!(overlapping_texels(&all, opts.side as usize), 0, "charts overlap");
    // The packing is fair: the parts use a good share of the square.
    assert!(built.coverage > 0.15 && built.coverage < 1.0, "{:.0}% of the map", built.coverage * 100.0);
}

#[test]
fn texels_are_the_same_size_on_every_part() {
    // A big ball and a small one: a triangle's share of the map is as its share of the surface.
    let mut scene = scene_of(&ball(3), "Big");
    let mut small = scene_of(&ball(3), "Small");
    small.pos.iter_mut().for_each(|p| *p *= 0.5);
    scene.more = vec![small];
    let built = run(&scene, &Options { low: LowFrom::Decimate(Target::Percent(25.0)), ..options() });
    let ratio = |p: &Part| -> f32 {
        let flat: f32 = p.uv.chunks(3).map(|q| (Vec2::from(q[1]) - Vec2::from(q[0])).perp_dot(Vec2::from(q[2]) - Vec2::from(q[0])).abs() * 0.5).sum();
        flat / p.low.area()
    };
    let (a, b) = (ratio(&built.parts[0]), ratio(&built.parts[1]));
    assert!((a / b - 1.0).abs() < 0.08, "{a} against {b}");
}

#[test]
fn seams_fall_on_the_face_set_borders() {
    let mut a = ball(4);
    with_sets(&mut a, |c| if c.x > 0.0 { 1 } else { 2 });
    let scene = scene_of(&a, "Ball");
    // How many low edges lie between two sets, and of those how many keep one UV on both sides (a chart running across the border).
    let across = |built: &Built| -> (usize, usize) {
        let p = &built.parts[0];
        let mut seen = std::collections::HashMap::new();
        for (t, tri) in p.low.tris.iter().enumerate() {
            for k in 0..3 {
                let (u, v) = (tri[k], tri[(k + 1) % 3]);
                let uvs = (p.uv[t * 3 + k].map(f32::to_bits), p.uv[t * 3 + (k + 1) % 3].map(f32::to_bits));
                seen.entry((u.min(v), u.max(v))).or_insert_with(Vec::new).push((p.low.sets[t], if u < v { uvs } else { (uvs.1, uvs.0) }));
            }
        }
        let border: Vec<_> = seen.values().filter(|s| s.len() == 2 && s[0].0 != s[1].0).collect();
        (border.len(), border.iter().filter(|s| s[0].1 == s[1].1).count())
    };
    let on = run(&scene, &options());
    let (edges, joined) = across(&on);
    assert!(edges > 10, "{edges} edges between the sets");
    assert_eq!(joined, 0, "a chart crosses a face set border");
    // And the option is what does it: with it off the same border has charts running across.
    let off = run(&scene, &Options { sets_as_seams: false, ..options() });
    let (edges, joined) = across(&off);
    assert!(joined * 2 > edges, "only {joined} of {edges} border edges are joined with the option off");
}

#[test]
fn chosen_edges_cut_the_charts_too() {
    use crate::rebake::{Seams, unwrap_seamed};
    // A flat strip of squares: one chart, until an edge down the middle is chosen.
    let n = 6u32;
    let mut pos = Vec::new();
    for y in 0..2 {
        for x in 0..=n {
            pos.push(Vec3::new(x as f32, y as f32, 0.0));
        }
    }
    let mut tris = Vec::new();
    for x in 0..n {
        let (a, b, c, d) = (x, x + 1, x + n + 1, x + n + 2);
        tris.push([a, b, d]);
        tris.push([a, d, c]);
    }
    let (cancel, say) = (AtomicBool::new(false), |_: f32| {});
    let ctl = Ctl { say: &say, cancel: &cancel };
    assert_eq!(unwrap_seamed(&pos, &tris, 512, &Seams::default(), &ctl).unwrap().charts, 1);
    // The edge between points 3 and 3 + n + 1 runs across the strip.
    let edges: HashSet<(u32, u32)> = [(3, 3 + n + 1)].into_iter().collect();
    let got = unwrap_seamed(&pos, &tris, 512, &Seams { sets: &[], edges: Some(&edges) }, &ctl).unwrap();
    assert_eq!(got.charts, 2);
    assert_eq!(got.chart[0], got.chart[1]);
    assert_ne!(got.chart[0], got.chart[tris.len() - 1]);
}

#[test]
fn the_high_and_the_low_are_the_same_surface() {
    let scene = scene_of(&ball(5), "Ball");
    let built = run(&scene, &options());
    let p = &built.parts[0];
    assert!(p.low.tris.len() * 6 < p.high.tris.len(), "{} low triangles of {}", p.low.tris.len(), p.high.tris.len());
    let (hl, hh) = p.high.bounds().unwrap();
    let (ll, lh) = p.low.bounds().unwrap();
    let size = (hh - hl).length();
    assert!((hl - ll).length() < size * 0.03 && (hh - lh).length() < size * 0.03, "the boxes differ");
    // Each low point is near the high surface, and each high point near the low one.
    let near = |from: &Piece, to: &Piece| -> f32 {
        let tree = crate::bvh::Bvh::build(&to.pos, &to.tris);
        from.pos.iter().map(|&q| tree.nearest(q, f32::INFINITY, |_| false).unwrap().dist2.sqrt()).fold(0.0, f32::max)
    };
    assert!(near(&p.low, &p.high) < size * 0.01, "a low point is {} from the high", near(&p.low, &p.high));
    assert!(near(&p.high, &p.low) < size * 0.03, "a high point is {} from the low", near(&p.high, &p.low));
    let (a, b) = (p.low.area(), p.high.area());
    assert!((a / b - 1.0).abs() < 0.08, "areas {a} and {b}");
}

#[test]
fn paint_goes_to_the_low_from_the_high() {
    let mut m = ball(4);
    with_colour(&mut m);
    let built = run(&scene_of(&m, "Ball"), &options());
    let p = &built.parts[0];
    assert_eq!(p.high.colour.len(), p.high.pos.len());
    assert_eq!(p.low.colour.len(), p.low.pos.len());
    // The low's paint is where the high's is: points on the painted side are painted, the far side bare.
    let painted = |c: u32| crate::colour::unpack(c)[3] == 255;
    let side_agrees = p.low.pos.iter().zip(&p.low.colour).filter(|(q, c)| (q.x > 1.0 && painted(**c)) || (q.x < -1.0 && !painted(**c))).count();
    let sides = p.low.pos.iter().filter(|q| q.x.abs() > 1.0).count();
    assert!(side_agrees * 100 >= sides * 97, "{side_agrees} of {sides}");
    // A model with no paint has none on either.
    let plain = run(&scene_of(&ball(4), "Ball"), &options());
    assert!(plain.parts[0].low.colour.is_empty() && plain.parts[0].high.colour.is_empty());
}

#[test]
fn each_face_set_can_be_a_part_and_they_still_pair() {
    let mut a = ball(4);
    with_sets(&mut a, |c| if c.x > 3.0 { 1 } else if c.x < -3.0 { 2 } else { 0 });
    let scene = scene_of(&a, "Body");
    let built = run(&scene, &Options { parts: Parts::FaceSets, ..options() });
    let names: Vec<&str> = built.parts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["Body_rest", "Body_set1", "Body_set2"], "{:?}", built.notes);
    let whole = run(&scene, &options());
    // The parts together are the whole: the high's triangles add up, and the areas.
    let (tris, area): (usize, f32) = built.parts.iter().fold((0, 0.0), |(t, a), p| (t + p.high.tris.len(), a + p.high.area()));
    assert_eq!(tris, whole.parts[0].high.tris.len());
    assert!((area / whole.parts[0].high.area() - 1.0).abs() < 1e-3);
    // Every part's low has triangles and stays inside its own set's place.
    for p in &built.parts {
        assert!(!p.low.tris.is_empty() && !p.high.tris.is_empty(), "{}", p.name);
    }
    let set1 = built.parts.iter().find(|p| p.name == "Body_set1").unwrap();
    let least = set1.low.pos.iter().map(|q| q.x).fold(f32::MAX, f32::min);
    assert!(least > 1.5, "the set low strayed to x = {least}");
    let mut all = Vec::new();
    built.parts.iter().for_each(|p| all.extend_from_slice(&p.uv));
    assert_eq!(overlapping_texels(&all, 1024), 0);
}

#[test]
fn a_level_of_the_multires_is_the_low_and_the_top_is_the_high() {
    // Four levels (a sphere of 320, 1280, 5120 and 20480 triangles), with the model standing on its second: a low from the first level and a high from the top, stepped to on the worker.
    let top = levelled(5);
    let mut m = top;
    for _ in 0..2 {
        m = lowered(&m);
    }
    assert_eq!(m.multi.as_ref().map(|x| (x.current, x.top())), Some((1, 3)));
    let scene = scene_of(&m, "Ball");
    let built = run(&scene, &Options { low: LowFrom::Level(0), high: HighFrom::TopLevel, ..options() });
    let p = &built.parts[0];
    assert_eq!(p.low.tris.len(), 20 * 4usize.pow(2));
    assert_eq!(p.high.tris.len(), 20 * 4usize.pow(5));
    // As sculpted, the high is the level on screen, and a level below it is the low.
    let sculpt = run(&scene_of(&lowered(&levelled(5)), "Ball"), &Options { low: LowFrom::Level(0), high: HighFrom::Sculpt, ..options() });
    assert_eq!(sculpt.parts[0].high.tris.len(), 20 * 4usize.pow(4));
    assert_eq!(sculpt.parts[0].low.tris.len(), 20 * 4usize.pow(2));
    // The low sits on the high's surface.
    let tree = crate::bvh::Bvh::build(&p.high.pos, &p.high.tris);
    let worst = p.low.pos.iter().map(|&q| tree.nearest(q, f32::INFINITY, |_| false).unwrap().dist2.sqrt()).fold(0.0, f32::max);
    assert!(worst < 10.0 * 0.05, "a low point is {worst} from the high");
}

#[test]
fn a_model_with_no_levels_says_so_and_is_thinned_instead() {
    let built = run(&scene_of(&ball(4), "Ball"), &Options { low: LowFrom::Level(1), ..options() });
    assert!(built.notes.iter().any(|n| n.contains("no level below")), "{:?}", built.notes);
    let p = &built.parts[0];
    assert!(p.low.tris.len() < p.high.tris.len() / 2);
}

/// A stand-in for a retopology: it keeps every other triangle's worth by thinning, and says what it is.
struct Fake;

impl LowMaker for Fake {
    fn name(&self) -> String {
        "Fake retopology".into()
    }

    fn make(&self, high: &Piece, ctl: &Ctl) -> Result<Piece, Stop> {
        let input = crate::decimate::Input { pos: &high.pos, tris: &high.tris, mask: &[], hidden: &[], sets: &[] };
        let done = crate::decimate::decimate(&input, &crate::decimate::Options { target: Target::Percent(20.0), ..Default::default() }, ctl)?;
        // No sets and no colour: the export gives them from the high.
        Ok(Piece::tidy(&done.pos, &done.tris, &[], &[], &[], |_| true))
    }
}

#[test]
fn a_retopology_plugs_in_as_a_low_maker_and_gets_its_sets_and_paint_from_the_high() {
    let mut m = ball(4);
    with_sets(&mut m, |c| if c.y > 0.0 { 1 } else { 2 });
    with_colour(&mut m);
    let maker = Arc::new(Fake);
    assert_eq!(maker.name(), "Fake retopology");
    let built = run(&scene_of(&m, "Ball"), &Options { low: LowFrom::Made(maker), parts: Parts::FaceSets, ..options() });
    let names: BTreeSet<&str> = built.parts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, BTreeSet::from(["Ball_set1", "Ball_set2"]));
    for p in &built.parts {
        assert!(p.low.tris.len() > 20 && p.low.tris.len() < p.high.tris.len());
        assert_eq!(p.low.colour.len(), p.low.pos.len(), "the paint didn't reach the low");
    }
    let up = built.parts.iter().find(|p| p.name == "Ball_set1").unwrap();
    assert!(up.low.pos.iter().all(|q| q.y > -1.5), "a triangle took the wrong set");
}

#[test]
fn the_quad_retopology_makes_a_low_whose_names_pair_up_and_whose_uvs_fit() {
    let mut m = ball(5);
    with_sets(&mut m, |c| if c.y > 0.0 { 1 } else { 2 });
    with_colour(&mut m);
    let maker = Arc::new(crate::retopo::QuadLow::new(300));
    assert_eq!(maker.name(), "Quad retopology to 300 quads");
    let built = run(&scene_of(&m, "Ball"), &Options { low: LowFrom::Made(maker), parts: Parts::FaceSets, ..options() });
    // Each low is called what its high is, with `_high` after it, so the bake pairs them.
    let names: BTreeSet<&str> = built.parts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, BTreeSet::from(["Ball_set1", "Ball_set2"]));
    for p in &built.parts {
        assert!(p.low.tris.len() > 100 && p.low.tris.len() < p.high.tris.len() / 4, "{} triangles in the low", p.low.tris.len());
        assert_eq!(p.low.colour.len(), p.low.pos.len(), "the paint didn't reach the low");
        assert_eq!(p.uv.len(), p.low.tris.len() * 3);
        assert!(p.uv.iter().all(|q| q[0] >= 0.0 && q[0] <= 1.0 && q[1] >= 0.0 && q[1] <= 1.0), "a UV is out of the square");
    }
    let up = built.parts.iter().find(|p| p.name == "Ball_set1").unwrap();
    assert!(up.low.pos.iter().all(|q| q.y > -1.5), "a triangle took the wrong set");
    // The quads' loops follow the border, so each half has a ring of points on it.
    for p in &built.parts {
        let ring = p.low.pos.iter().filter(|q| q.y.abs() < 0.03).count();
        assert!(ring > 8, "{} has {ring} points on the border", p.name);
    }
}

/// Whether a part's low has a pairing of its own triangles in it, and how many quads it makes.
fn quads_in(p: &Part) -> usize {
    assert_eq!(p.low.pair.len(), p.low.tris.len(), "{} has a pairing of the wrong length", p.name);
    assert!(crate::retopo::is_pairing(&p.low.tris, &p.low.pair), "{}'s pairing isn't of its triangles", p.name);
    crate::retopo::quads_of(&p.low.tris, &p.low.pair).len()
}

#[test]
fn the_quad_low_keeps_its_pairing_through_the_parts_and_the_export_writes_a_pair_side_by_side() {
    let mut m = ball(5);
    with_sets(&mut m, |c| if c.y > 0.0 { 1 } else { 2 });
    let maker = Arc::new(crate::retopo::QuadLow::new(300));
    // Split by face set, the low is cut into two meshes; the pairs inside each stay pairs, and a pair split by the cut is two triangles on their own.
    let built = run(&scene_of(&m, "Ball"), &Options { low: LowFrom::Made(maker.clone()), parts: Parts::FaceSets, ..options() });
    let total: usize = built.parts.iter().map(quads_in).sum();
    assert!(total > 60, "{total} quads in the low");
    for p in &built.parts {
        assert!(quads_in(p) > 20, "{} kept {} quads", p.name, quads_in(p));
    }
    // Whole, the low's pairing is the maker's (it is the same as the retopology of the ball makes).
    let whole = run(&scene_of(&m, "Ball"), &Options { low: LowFrom::Made(maker), parts: Parts::Objects, ..options() });
    assert_eq!(whole.parts.len(), 1);
    let low = &whole.parts[0].low;
    let n = quads_in(&whole.parts[0]);
    assert!(n > 100 && n >= total, "{n} quads in the whole low and {total} in its parts");
    // The high and a thinned low have none.
    assert!(whole.parts[0].high.pair.is_empty());
    let thinned = run(&scene_of(&m, "Ball"), &Options { low: LowFrom::Decimate(Target::Percent(10.0)), ..options() });
    assert!(thinned.parts[0].low.pair.is_empty());
    // The glTF of the low has each pair's two triangles one after the other.
    let dir = crate::io::tests::temp_dir("barro-quad-bake");
    let (low_path, _) = write(&dir.join("ball.glb"), &whole, &Progress::default()).unwrap();
    let (pos, tris) = crate::io::glb::parse(&std::fs::read(&low_path).unwrap(), None).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(tris.len(), low.tris.len());
    let order = crate::retopo::paired_order(&low.pair, low.tris.len());
    for (k, &t) in order.iter().enumerate() {
        let wrote = tris[k].map(|v| pos[v as usize]);
        let had = low.tris[t as usize].map(|v| low.pos[v as usize]);
        assert!(wrote == had, "written triangle {k} isn't low triangle {t}");
    }
    let place: Vec<usize> = { let mut p = vec![0; order.len()]; for (k, &t) in order.iter().enumerate() { p[t as usize] = k; } p };
    for (t, &u) in low.pair.iter().enumerate().filter(|(_, u)| **u != crate::retopo::UNPAIRED) {
        assert_eq!(place[t].abs_diff(place[u as usize]), 1);
    }
}

#[test]
fn exploded_parts_clear_each_other_and_a_part_moves_whole() {
    let scene = three_objects();
    // Bring the three balls to the middle so they overlap, as parts of a figure do.
    let mut scene2 = scene.clone();
    scene2.more.iter_mut().for_each(|s| s.props.transform = glam::Affine3A::from_translation(Vec3::new(2.0, 1.0, 0.5)).to_cols_array());
    let mut near = run(&scene2, &options());
    let box_of = |p: &Part| {
        let (a, b) = (p.low.bounds().unwrap(), p.high.bounds().unwrap());
        (a.0.min(b.0), a.1.max(b.1))
    };
    let overlaps = |parts: &[Part]| -> usize {
        let mut n = 0;
        for i in 0..parts.len() {
            for j in i + 1..parts.len() {
                let (a, b) = (box_of(&parts[i]), box_of(&parts[j]));
                if a.0.cmplt(b.1).all() && b.0.cmplt(a.1).all() {
                    n += 1;
                }
            }
        }
        n
    };
    assert!(overlaps(&near.parts) > 0);
    // The option does it in the export.
    let with = run(&scene2, &Options { explode: Some(0.1), ..options() });
    assert_eq!(overlaps(&with.parts), 0, "parts still overlap");
    // A part moves whole: its low and its high by the same amount, so a baker that ignores names still finds each high over its low.
    let before: Vec<(Vec3, Vec3)> = near.parts.iter().map(|p| (p.low.pos[0], p.high.pos[0])).collect();
    let moved = explode(&mut near.parts, 0.1);
    assert_eq!(overlaps(&near.parts), 0);
    for ((p, b), m) in near.parts.iter().zip(&before).zip(&moved) {
        assert!((p.low.pos[0] - b.0 - *m).length() < 1e-4 && (p.high.pos[0] - b.1 - *m).length() < 1e-4, "{} moved apart", p.name);
    }
    // The biggest stays, and nothing moves if the parts were already clear.
    assert!(moved.iter().any(|m| m.length() == 0.0));
    let mut clear = run(&scene, &options());
    assert!(explode(&mut clear.parts, 0.1).iter().all(|m| m.length() == 0.0));
}

#[test]
fn hidden_triangles_are_left_out_when_asked() {
    let mut m = ball(3);
    let n = m.tris.len();
    let bits: Vec<u64> = (0..n.div_ceil(64)).map(|w| if w % 2 == 0 { u64::MAX } else { 0 }).collect();
    let words = crate::hide::words_for(n);
    let mut bits = bits;
    bits.truncate(words);
    let tris = m.tris.clone();
    let adj = m.adj.clone();
    m.hide.install(bits, &tris, &adj, m.pos.len());
    let scene = scene_of(&m, "Ball");
    let all = run(&scene, &Options { visible_only: false, low: LowFrom::Decimate(Target::Percent(50.0)), ..options() });
    let some = run(&scene, &Options { visible_only: true, low: LowFrom::Decimate(Target::Percent(50.0)), ..options() });
    assert_eq!(all.parts[0].high.tris.len(), n);
    assert!(some.parts[0].high.tris.len() < n * 6 / 10, "{} of {n}", some.parts[0].high.tris.len());
}

#[test]
fn a_placed_object_is_written_where_it_stands_and_mirroring_keeps_it_facing_out() {
    let mut scene = scene_of(&ball(3), "Ball");
    scene.props.transform = (glam::Affine3A::from_translation(Vec3::new(100.0, 0.0, 0.0)) * glam::Affine3A::from_scale(Vec3::new(-1.0, 1.0, 1.0))).to_cols_array();
    let built = run(&scene, &options());
    let p = &built.parts[0];
    let (lo, hi) = p.high.bounds().unwrap();
    assert!(lo.x > 85.0 && hi.x < 115.0, "{lo} {hi}");
    let centre = (lo + hi) * 0.5;
    let outward = p.high.tris.iter().filter(|t| { let [a, b, c] = t.map(|i| p.high.pos[i as usize]); (b - a).cross(c - a).dot((a + b + c) / 3.0 - centre) > 0.0 }).count();
    assert!(outward * 100 > p.high.tris.len() * 99, "{outward} of {} face out", p.high.tris.len());
    // The default unit turns millimetres into metres.
    let metres = run(&scene, &Options { to: crate::units::Unit::M, ..options() });
    assert!((metres.parts[0].high.bounds().unwrap().1.x - hi.x * 0.001).abs() < 1e-5);
}

#[test]
fn the_files_are_written_named_and_read_back_by_the_importer() {
    let scene = three_objects();
    let dir = std::env::temp_dir().join(format!("barro-baking-{}", std::process::id()));
    let path = dir.join("Figure.glb");
    let (low_path, high_path, built) = export(&path, &scene, &options(), &Progress::default()).unwrap();
    assert_eq!((low_path.file_name().unwrap().to_str().unwrap(), high_path.file_name().unwrap().to_str().unwrap()), ("Figure_low.glb", "Figure_high.glb"));
    let (low, high) = (std::fs::read(&low_path).unwrap(), std::fs::read(&high_path).unwrap());
    // Node names: the low's are the parts', the high's are the same with _high.
    let names = |bytes: &[u8]| -> Vec<String> { gltf::Gltf::from_slice(bytes).unwrap().nodes().map(|n| n.name().unwrap().to_string()).collect() };
    let (ln, hn) = (names(&low), names(&high));
    assert_eq!(ln.len(), 3);
    assert_eq!(hn, ln.iter().map(|n| format!("{n}_high")).collect::<Vec<_>>());
    // The importer reads them: all the triangles, the UVs for the low, none for the high, and the paint on both.
    let lo = crate::io::glb::parse_painted(&low, None).unwrap();
    let hi = crate::io::glb::parse_painted(&high, None).unwrap();
    assert_eq!(lo.tris.len(), built.parts.iter().map(|p| p.low.tris.len()).sum::<usize>());
    assert_eq!(hi.tris.len(), built.parts.iter().map(|p| p.high.tris.len()).sum::<usize>());
    let layout = lo.layout.expect("the low has UVs");
    assert_eq!(layout.uv.len(), lo.tris.len() * 3);
    assert!(layout.uv.iter().all(|q| q[0] >= 0.0 && q[0] <= 1.0 && q[1] >= 0.0 && q[1] <= 1.0));
    assert!(hi.layout.is_none(), "the high has no UVs");
    assert_eq!(lo.colour.len(), lo.pos.len());
    assert_eq!(hi.colour.len(), hi.pos.len());
    assert!(lo.colour.iter().any(|&c| crate::colour::unpack(c)[3] == 255) && hi.colour.iter().any(|&c| crate::colour::unpack(c)[3] == 255));
    // The same surface through the file: the importer's points are metres, the scene's were millimetres.
    let area = |pos: &[Vec3], tris: &[[u32; 3]]| -> f32 { tris.iter().map(|t| { let [a, b, c] = t.map(|i| pos[i as usize]); (b - a).cross(c - a).length() * 0.5 }).sum() };
    let (a, b) = (area(&lo.pos, &lo.tris), area(&hi.pos, &hi.tris));
    assert!((a / b - 1.0).abs() < 0.08, "{a} and {b}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Timing, in release (the test profile is optimised): the unwrap on a million triangles, and the whole job from a high that size.
#[test]
#[ignore]
fn timing_the_unwrap_and_the_whole_pair_on_a_big_mesh() {
    use std::time::Instant;
    let t = Instant::now();
    let mut m = SculptMesh::icosphere(8, 10.0);
    let pos: Vec<Vec3> = m.pos.iter().map(|p| *p * (1.0 + 0.04 * (0.7 * p.x + 0.4 * p.y).sin() * (0.5 * p.z).cos())).collect();
    m.set_positions(pos);
    with_sets(&mut m, |c| if c.x > 0.0 { 1 } else { 2 });
    eprintln!("made {} triangles in {:.2} s", m.tris.len(), t.elapsed().as_secs_f32());
    let (cancel, say) = (AtomicBool::new(false), |_: f32| {});
    let ctl = Ctl { say: &say, cancel: &cancel };
    for side in [2048u32, 4096] {
        let t = Instant::now();
        let got = crate::rebake::unwrap_seamed(&m.pos, &m.tris, side, &crate::rebake::Seams { sets: m.sets.ids(), edges: None }, &ctl).unwrap();
        eprintln!("unwrap of {} triangles at {side}: {} charts in {:.0} ms", m.tris.len(), got.charts, t.elapsed().as_secs_f32() * 1000.0);
    }
    let scene = scene_of(&m, "Big");
    // Five million triangles, unwrapped as they are (nobody would, but it shows how the unwrap grows).
    let mut huge = SculptMesh::icosphere(9, 10.0);
    let pos: Vec<Vec3> = huge.pos.iter().map(|p| *p * (1.0 + 0.04 * (0.7 * p.x + 0.4 * p.y).sin() * (0.5 * p.z).cos())).collect();
    huge.set_positions(pos);
    let t = Instant::now();
    let got = crate::rebake::unwrap_seamed(&huge.pos, &huge.tris, 4096, &crate::rebake::Seams::default(), &ctl).unwrap();
    eprintln!("unwrap of {} triangles at 4096: {} charts in {:.0} ms", huge.tris.len(), got.charts, t.elapsed().as_secs_f32() * 1000.0);
    drop(huge);
    let dir = std::env::temp_dir().join(format!("barro-baking-big-{}", std::process::id()));
    for (label, low) in [("decimate to 10000", LowFrom::Decimate(Target::Tris(10_000))), ("decimate to 50000", LowFrom::Decimate(Target::Tris(50_000)))] {
        let t = Instant::now();
        let (a, b, built) = export(&dir.join("Big.glb"), &scene, &Options { low, side: 2048, ..Options::default() }, &Progress::default()).unwrap();
        eprintln!("whole pair, {label}: {} charts, {:.1}% of the map, {:.1} s ({} and {} bytes)", built.charts, built.coverage * 100.0, t.elapsed().as_secs_f32(), std::fs::metadata(a).unwrap().len(), std::fs::metadata(b).unwrap().len());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rough_clay_is_laid_flat_without_a_chart_crossing_itself() {
    // The low of rough clay has points whose fan of triangles turns more than a full turn in the flat: those charts are grown again, tighter.
    let mut m = rough(3);
    with_sets(&mut m, |c| if c.x > 0.0 { 1 } else { 2 });
    let built = run(&scene_of(&m, "Rough"), &options());
    let mut all = Vec::new();
    built.parts.iter().for_each(|p| all.extend_from_slice(&p.uv));
    assert!(all.iter().all(|q| q[0] >= 0.0 && q[0] <= 1.0 && q[1] >= 0.0 && q[1] <= 1.0));
    assert_eq!(overlapping_texels(&all, 1024), 0, "{} charts, and some cross themselves", built.charts);
}

/// A spiral ramp that winds twice round a point: every triangle faces up and is laid the right way in the flat, but the flat covers itself.
#[test]
fn a_chart_that_winds_twice_round_a_point_is_cut_where_it_would_cross_itself() {
    use crate::rebake::{Seams, unwrap_seamed};
    let mut pos = vec![Vec3::ZERO];
    for i in 0..=12 {
        let a = i as f32 * std::f32::consts::TAU / 6.0;
        pos.push(Vec3::new(a.cos(), 0.05 * i as f32, a.sin()) * Vec3::new(1.0, 1.0, 1.0));
    }
    // x and z are the ground, y is up: the points go round twice (12 steps of 60 degrees) while rising a little.
    let tris: Vec<[u32; 3]> = (1..=12u32).map(|i| [0, i + 1, i]).collect();
    let up = |t: &[u32; 3]| { let [a, b, c] = t.map(|i| pos[i as usize]); (b - a).cross(c - a).y };
    assert!(tris.iter().all(|t| up(t) > 0.0), "the ramp should face up");
    let (cancel, say) = (AtomicBool::new(false), |_: f32| {});
    let got = unwrap_seamed(&pos, &tris, 1024, &Seams::default(), &Ctl { say: &say, cancel: &cancel }).unwrap();
    assert!(got.charts > 1, "it was laid as one chart");
    assert_eq!(overlapping_texels(&got.uv, 1024), 0);
}

/// A closed seam line round a ball, laid on it as the Lines tool lays one (a tilted circle drawn on the clay), and the plane's normal it lies in.
fn seam_round(m: &SculptMesh) -> (crate::lines::Line, Vec<Vec3>, Vec3) {
    let (u, v) = (Vec3::X, Vec3::new(0.0, 0.8, 0.6));
    let circle: Vec<Vec3> = (0..=160).map(|i| { let a = i as f32 / 160.0 * std::f32::consts::TAU; (u * a.cos() + v * a.sin()) * 10.0 }).collect();
    let edge = crate::lines::mean_edge(m);
    let paths = crate::lines::snap(m, &circle, edge * 0.5, edge * 3.0);
    assert_eq!(paths.len(), 1, "the circle should lay as one path");
    (crate::lines::Line::new(crate::lines::Purpose::Seam, paths[0].clone(), m), circle, u.cross(v))
}

/// Whether two triangles of a part's low are laid as one piece along their shared edge: the same two UVs there.
fn joined_in_uv(low: &Piece, uv: &[[f32; 2]], x: usize, y: usize, a: u32, b: u32) -> bool {
    let at = |t: usize, v: u32| { let k = low.tris[t].iter().position(|&c| c == v).unwrap(); Vec2::from(uv[t * 3 + k]) };
    (at(x, a) - at(y, a)).length() < 1e-6 && (at(x, b) - at(y, b)).length() < 1e-6
}

#[test]
fn a_seam_line_cuts_the_charts_of_the_low() {
    let m = ball(5);
    let (line, _circle, normal) = seam_round(&m);
    let mut scene = scene_of(&m, "Ball");
    scene.lines = Arc::new(vec![line.clone()]);
    let on = run(&scene, &Options { seam_lines: true, ..options() });
    let off = run(&scene, &Options { seam_lines: false, ..options() });
    assert!(on.charts >= 2, "{} charts with the seam, {} without", on.charts, off.charts);
    let part = &on.parts[0];
    let (low, uv) = (&part.low, &part.uv);
    // The seam's edges on this low, laid the way the export lays them.
    let net = crate::lines::Plain::of(&low.pos, &low.tris);
    let paths = crate::lines::snap(&net, &line.stood(), net.edge * 0.5, net.edge * crate::lines::REACH_EDGES);
    let seam = crate::lines::edges_of(paths.iter().map(|p| &p[..]));
    assert!(seam.len() > 20, "{} seam edges on a low of {} triangles", seam.len(), low.tris.len());
    // The triangles each side of every edge.
    let mut across: std::collections::HashMap<(u32, u32), Vec<usize>> = std::collections::HashMap::new();
    for (t, tri) in low.tris.iter().enumerate() {
        for k in 0..3 {
            let (a, b) = (tri[k], tri[(k + 1) % 3]);
            across.entry((a.min(b), a.max(b))).or_default().push(t);
        }
    }
    // No seam edge has a chart across it, and (as a check on the test) the same edges are mostly joined when the lines are left off.
    for e in &seam {
        let ts = &across[e];
        assert_eq!(ts.len(), 2, "a closed ball has two triangles to an edge");
        assert!(!joined_in_uv(low, uv, ts[0], ts[1], e.0, e.1), "a chart runs across the seam at edge {e:?}");
    }
    let lo = &off.parts[0];
    let joined_off = if lo.low.tris == low.tris { seam.iter().filter(|e| { let ts = &across[e]; joined_in_uv(&lo.low, &lo.uv, ts[0], ts[1], e.0, e.1) }).count() } else { 0 };
    println!("{} seam edges cut; {joined_off} of them are joined with the seam lines off; {} charts on, {} off", seam.len(), on.charts, off.charts);
    assert!(joined_off * 3 > seam.len(), "with the lines off only {joined_off} of {} seam edges are joined, so the test shows nothing", seam.len());
    // No chart holds clay from both sides of the circle: flood across the edges that are joined in the UVs.
    let side = |t: usize| { let [a, b, c] = low.tris[t].map(|v| low.pos[v as usize]); ((a + b + c) / 3.0).dot(normal) };
    let mut chart = vec![usize::MAX; low.tris.len()];
    let mut charts = 0;
    for first in 0..low.tris.len() {
        if chart[first] != usize::MAX {
            continue;
        }
        let mut stack = vec![first];
        chart[first] = charts;
        let (mut lo_side, mut hi_side) = (f32::MAX, f32::MIN);
        while let Some(t) = stack.pop() {
            lo_side = lo_side.min(side(t));
            hi_side = hi_side.max(side(t));
            for k in 0..3 {
                let (a, b) = (low.tris[t][k], low.tris[t][(k + 1) % 3]);
                for &u in &across[&(a.min(b), a.max(b))] {
                    if u != t && chart[u] == usize::MAX && joined_in_uv(low, uv, t, u, a, b) {
                        chart[u] = charts;
                        stack.push(u);
                    }
                }
            }
        }
        assert!(!(lo_side < -1.0 && hi_side > 1.0), "chart {charts} reaches from {lo_side} to {hi_side} either side of the seam");
        charts += 1;
    }
    assert!(charts >= 2);
}

#[test]
fn seam_lines_are_left_to_the_object_they_were_drawn_on() {
    // Two balls apart; the seam is on the first only, so the second keeps the charts it has without it.
    let a = ball(4);
    let (line, ..) = seam_round(&a);
    let mut first = scene_of(&a, "A");
    first.lines = Arc::new(vec![line]);
    let mut second = scene_of(&ball(4), "B");
    second.props.transform = glam::Affine3A::from_translation(Vec3::new(40.0, 0.0, 0.0)).to_cols_array();
    first.more = vec![second];
    let plain = Scene { lines: Arc::default(), ..first.clone() };
    // (With the planar charts, whose count the seam raises; with islands the count is the one asked for, seam or not.)
    let with = run(&first, &Options { seam_lines: true, islands: 0, ..options() });
    let without = run(&plain, &Options { seam_lines: true, islands: 0, ..options() });
    let solo = |s: &Scene| run(&Scene { more: Vec::new(), ..s.clone() }, &Options { seam_lines: true, islands: 0, ..options() }).charts;
    assert_eq!(with.parts.len(), 2);
    assert!(with.charts > without.charts, "the seam added no charts ({} and {})", with.charts, without.charts);
    // The charts the seam added are all the first ball's: the first ball alone gains the same number.
    assert_eq!(with.charts - without.charts, solo(&first) - solo(&plain), "the second ball's charts changed");
}

// ---------------------------------------------------------------------------------------------
// The budget (task 175) and the size (task 170)

#[test]
fn a_tiny_part_gets_the_floor_and_the_rest_share_what_is_left() {
    // Shared by size alone, a pupil of 500 beside a body of 100000 gets 5 of 1000.
    assert_eq!(share_budget(1000, &[100_000, 500], &[0, 0], &[None, None]), [995, 5]);
    // With a floor of 200 the pupil has 200 and the body the other 800: the total is kept.
    assert_eq!(share_budget(1000, &[100_000, 500], &[200, 200], &[None, None]), [800, 200]);
    // Four parts: the two small ones take the floor, the big two share the rest by size (and the sum is the asked one).
    let s = share_budget(2000, &[60_000, 30_000, 400, 300], &[300; 4], &[None; 4]);
    assert_eq!((s[2], s[3]), (300, 300));
    assert_eq!(s.iter().sum::<usize>(), 2000);
    assert!((s[0] as f32 / s[1] as f32 - 2.0).abs() < 0.02, "{s:?}");
    // A part whose high has fewer than the floor keeps what it has.
    let s = share_budget(1000, &[100, 5000, 5000], &[200; 3], &[None; 3]);
    assert_eq!(s[0], 100);
    assert_eq!(s.iter().sum::<usize>(), 1000);
    // Nothing goes over its high: what it can't take goes to the others.
    let s = share_budget(25_000, &[100, 400, 20_000], &[0; 3], &[None; 3]);
    assert_eq!((s[0], s[1], s[2]), (100, 400, 20_000));
    let s = share_budget(3000, &[1000, 1000, 100_000], &[900; 3], &[None, None, Some(50_000)]);
    assert_eq!(s, [900, 900, 50_000]);
    // An object with a count of its own gets it, out of the total.
    let s = share_budget(1000, &[100_000, 50_000, 500], &[100; 3], &[None, Some(400), None]);
    assert_eq!((s[1], s[2]), (400, 100));
    assert_eq!(s.iter().sum::<usize>(), 1000);
    // Floors that cost more than the total win.
    let s = share_budget(300, &[9000, 9000, 9000], &[200; 3], &[None; 3]);
    assert_eq!(s, [200, 200, 200]);
}

/// A big ball and a small one side by side (the small one is a pupil, the big one a head).
fn big_and_small() -> Scene {
    let mut scene = scene_of(&ball(4), "Head");
    let small = scene_of(&ball(2), "Pupil");
    scene.more = vec![small];
    scene.more[0].props.transform = glam::Affine3A::from_translation(Vec3::new(40.0, 0.0, 0.0)).to_cols_array();
    scene
}

#[test]
fn a_small_object_keeps_its_floor_in_the_thinned_low() {
    let scene = big_and_small();
    let tris = |b: &Built, n: &str| b.parts.iter().find(|p| p.name == n).unwrap().low.tris.len();
    let opts = Options { low: LowFrom::Decimate(Target::Tris(400)), min_tris: 0, ..options() };
    let none = run(&scene, &opts);
    // By size alone the pupil (320 of 5440 triangles) is left with about 24.
    assert!(tris(&none, "Pupil") < 60, "{} triangles without a floor", tris(&none, "Pupil"));
    let floored = run(&scene, &Options { min_tris: 150, ..opts.clone() });
    assert!((tris(&floored, "Pupil") as i32 - 150).abs() <= 25, "{} triangles with a floor of 150", tris(&floored, "Pupil"));
    let total = tris(&floored, "Head") + tris(&floored, "Pupil");
    assert!((total as i32 - 400).abs() <= 40, "{total} triangles in all for 400");
    // A count of its own, in any case, comes out about as asked, and the head has the rest.
    let own = run(&scene, &Options { budgets: vec![("pupil".into(), 100)], ..opts.clone() });
    assert!((tris(&own, "Pupil") as i32 - 100).abs() <= 20, "{} triangles with 100 asked", tris(&own, "Pupil"));
    let total = tris(&own, "Head") + tris(&own, "Pupil");
    assert!((total as i32 - 400).abs() <= 40, "{total} triangles in all for 400");
    // A name no object has is said.
    let odd = run(&scene, &Options { budgets: vec![("iris".into(), 100)], ..opts });
    assert!(odd.notes.iter().any(|n| n.contains("no object called iris")), "{:?}", odd.notes);
}

#[test]
fn face_sets_as_parts_each_keep_the_floor_and_floors_over_the_total_are_said() {
    let mut m = ball(4);
    with_sets(&mut m, |c| if c.x > 0.0 { 1 } else { 2 });
    let scene = scene_of(&m, "Ball");
    let opts = Options { low: LowFrom::Decimate(Target::Tris(100)), parts: Parts::FaceSets, min_tris: 120, ..options() };
    let built = run(&scene, &opts);
    // Two parts at 120 each: the object is thinned to 240, which is more than the 100 asked, and the note says so.
    let total: usize = built.parts.iter().map(|p| p.low.tris.len()).sum();
    assert!(total > 200, "{total}");
    assert!(built.notes.iter().any(|n| n.contains("not the 100 asked for")), "{:?}", built.notes);
}

/// The bounds of every node of a glTF, in the metres the file says.
fn file_bounds(bytes: &[u8]) -> (Vec3, Vec3) {
    let p = crate::io::glb::parse_painted(bytes, None).unwrap();
    p.pos.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(l, h), v| (l.min(*v), h.max(*v)))
}

#[test]
fn both_files_come_out_at_the_size_asked_for() {
    use crate::units::Unit;
    // A ball about 20 tall.
    let scene = scene_of(&ball(3), "Ball");
    let dir = crate::io::tests::temp_dir("barro-bake-size");
    let reference = {
        let b = run(&scene, &Options { to: Unit::Mm, ..options() });
        let (l, h) = b.parts[0].high.bounds().unwrap();
        h.y - l.y
    };
    assert!((reference - 20.0).abs() < 1.5, "{reference}");
    for (name, size, per_unit) in [("scene", Size::Scene, 0.001), ("mm", Size::Unit(Unit::Mm), 0.001), ("cm", Size::Unit(Unit::Cm), 0.01), ("m", Size::Unit(Unit::M), 1.0), ("in", Size::Unit(Unit::In), 0.0254)] {
        // The scene says millimetres here, so only `Size::Scene` follows it.
        let opts = Options { size, from: Unit::Mm, to: Unit::M, ..options() };
        let (low, high, _) = export(&dir.join(format!("{name}.glb")), &scene, &opts, &Progress::default()).unwrap();
        for f in [low, high] {
            let (lo, hi) = file_bounds(&std::fs::read(&f).unwrap());
            let tall = hi.y - lo.y;
            assert!((tall - reference * per_unit).abs() < reference * per_unit * 0.06, "{name}: {tall} m tall in {}", f.display());
        }
    }
    // The scene's own unit moves the default.
    let cm = Options { size: Size::Scene, from: Unit::Cm, to: Unit::M, ..options() };
    let (low, _, _) = export(&dir.join("scene_cm.glb"), &scene, &cm, &Progress::default()).unwrap();
    let (lo, hi) = file_bounds(&std::fs::read(&low).unwrap());
    assert!(((hi.y - lo.y) - reference * 0.01).abs() < reference * 0.0006);
    // A height: both files are that tall, whatever the scene's unit.
    for from in [Unit::Mm, Unit::M] {
        let opts = Options { size: Size::Height(1.2), from, ..options() };
        let (low, high, _) = export(&dir.join(format!("tall_{}.glb", from.short())), &scene, &opts, &Progress::default()).unwrap();
        let (hl, hh) = file_bounds(&std::fs::read(&high).unwrap());
        assert!(((hh.y - hl.y) - 1.2).abs() < 1e-4, "{} m", hh.y - hl.y);
        let (ll, lh) = file_bounds(&std::fs::read(&low).unwrap());
        assert!(((lh.y - ll.y) - 1.2).abs() < 0.08, "{} m", lh.y - ll.y);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_model_that_comes_out_a_speck_or_a_giant_is_said() {
    use crate::units::Unit;
    let scene = scene_of(&ball(2), "Ball");
    let mut tiny = ball(2);
    let shrunk: Vec<Vec3> = tiny.pos.iter().map(|p| *p * 0.1).collect();
    tiny.set_positions(shrunk);
    let small = run(&scene_of(&tiny, "Ball"), &Options { to: Unit::M, ..options() });
    assert!(small.notes.first().is_some_and(|n| n.contains("tall in the files") && n.contains("speck")), "{:?}", small.notes);
    let fine = run(&scene, &Options { size: Size::Unit(Unit::Cm), to: Unit::M, ..options() });
    assert!(fine.notes.iter().all(|n| !n.contains("tall in the files")), "{:?}", fine.notes);
    let mut big = ball(2);
    let grown: Vec<Vec3> = big.pos.iter().map(|p| *p * 20.0).collect();
    big.set_positions(grown);
    let giant = run(&scene_of(&big, "Ball"), &Options { size: Size::Unit(Unit::M), to: Unit::M, ..options() });
    assert!(giant.notes.first().is_some_and(|n| n.contains("enormous")), "{:?}", giant.notes);
    let asked = run(&scene, &Options { size: Size::Height(1.7), to: Unit::M, ..options() });
    assert!(asked.notes.is_empty(), "{:?}", asked.notes);
}

#[test]
fn a_quad_retopology_takes_a_count_for_an_object_named() {
    let scene = big_and_small();
    let mut maker = crate::retopo::QuadLow::new(300);
    maker.budgets = vec![("PUPIL".into(), 60)];
    let built = run(&scene, &Options { low: LowFrom::Made(Arc::new(maker)), ..options() });
    let quads = |n: &str| quads_in(built.parts.iter().find(|p| p.name == n).unwrap());
    assert!(quads("Head") > 150, "{} quads in the head", quads("Head"));
    assert!(quads("Pupil") < 110, "{} quads in the pupil", quads("Pupil"));
}
