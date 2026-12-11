//! Tests for Snake hook, Elastic grab, falloff curves and tips (the rest of the brushes' tests are in `brush.rs`).

use std::sync::Arc;

use super::*;
use crate::symmetry::Symmetry;
use crate::shape::{Falloff, Made, Profile, Spin, Stamp, Tip, TipId};

fn fresh(level: u32) -> (SculptMesh, Dirty) {
    let m = SculptMesh::icosphere(level, 1.0);
    let mut d = Dirty::default();
    d.begin(m.pos.len());
    (m, d)
}

/// The volume the mesh holds (a closed surface's signed volume, from its triangles).
fn volume(m: &SculptMesh) -> f32 {
    m.tris.iter().map(|t| m.pos[t[0] as usize].dot(m.pos[t[1] as usize].cross(m.pos[t[2] as usize])) / 6.0).sum()
}

fn elastic(m: &mut SculptMesh, d: &mut Dirty, tool: Tool, centre: Vec3, radius: f32, offset: Vec3, mirror: bool) {
    let mut s = Stroke::begin(tool, m, Before::default());
    s.symmetry(Symmetry { mirror: [mirror, false, false], ..Symmetry::default() }.copies(Affine3A::IDENTITY));
    s.grab(m, Dab { centre, radius, strength: 1.0, invert: false });
    s.drag(m, offset, d);
}

#[test]
fn elastic_grab_takes_the_middle_exactly_as_far_as_the_pointer() {
    let (mut m, mut d) = fresh(6);
    let c = Vec3::new(0.0, 0.0, 1.0);
    let nearest = (0..m.pos.len()).min_by(|&a, &b| m.pos[a].distance(c).total_cmp(&m.pos[b].distance(c))).unwrap();
    let start = m.pos[nearest];
    let pull = Vec3::new(0.1, 0.05, 0.3);
    elastic(&mut m, &mut d, Tool::ElasticGrab, c, 0.3, pull, false);
    // The nearest point is a hair from the middle, so it goes nearly all the way.
    let went = m.pos[nearest] - start;
    assert!((went - pull).length() < pull.length() * 0.03, "{went:?} for {pull:?}");
}

#[test]
fn elastic_grab_reaches_a_broad_area_and_then_stops() {
    let (mut m, mut d) = fresh(6);
    let start = m.pos.clone();
    let c = Vec3::new(0.0, 0.0, 1.0);
    elastic(&mut m, &mut d, Tool::ElasticGrab, c, 0.2, Vec3::new(0.0, 0.0, 0.2), false);
    let moved: Vec<f32> = (0..m.pos.len()).filter(|&v| m.pos[v] != start[v]).map(|v| start[v].distance(c)).collect();
    assert!(!moved.is_empty());
    let farthest = moved.iter().cloned().fold(0.0, f32::max);
    assert!(farthest > 0.2 * 1.8 && farthest <= 0.2 * ELASTIC_REACH + 0.02, "reached {farthest}");
    // A plain grab of the same ring stops at the ring.
    let (mut g, mut gd) = fresh(6);
    elastic(&mut g, &mut gd, Tool::Grab, c, 0.2, Vec3::new(0.0, 0.0, 0.2), false);
    let plain = (0..g.pos.len()).filter(|&v| g.pos[v] != start[v]).count();
    assert!(moved.len() > plain * 3, "{} against {plain}", moved.len());
}

#[test]
fn elastic_grab_keeps_the_volume_a_plain_grab_doesnt() {
    // Pulling a lump out of a ball with Grab adds the lump's volume; the spring pushes the clay aside instead.
    let c = Vec3::new(0.0, 0.0, 1.0);
    let pull = Vec3::new(0.0, 0.0, 0.5);
    let (mut a, mut ad) = fresh(7);
    let v0 = volume(&a);
    elastic(&mut a, &mut ad, Tool::ElasticGrab, c, 0.35, pull, false);
    let spring = (volume(&a) - v0).abs() / v0;
    let (mut b, mut bd) = fresh(7);
    elastic(&mut b, &mut bd, Tool::Grab, c, 0.35, pull, false);
    let plain = (volume(&b) - v0).abs() / v0;
    eprintln!("volume change: spring {spring:.4}, grab {plain:.4}");
    assert!(plain > 0.01, "grab changed it by only {plain}");
    assert!(spring < plain * 0.5, "spring {spring}, grab {plain}");
}

#[test]
fn the_spring_has_no_divergence_inside_its_ring() {
    // The field is divergence free (volume keeping) away from where the window takes it down.
    let (r, f) = (0.4, Vec3::new(0.3, -0.2, 0.5));
    let at = |p: Vec3| kelvin(p, p.length(), r).mul_vec3(f);
    let h = 1e-3;
    for p in [Vec3::new(0.05, 0.02, 0.1), Vec3::new(0.2, -0.1, 0.15), Vec3::new(-0.25, 0.1, 0.2), Vec3::new(0.1, 0.25, -0.2)] {
        let div = (at(p + Vec3::X * h) - at(p - Vec3::X * h)).x / (2.0 * h) + (at(p + Vec3::Y * h) - at(p - Vec3::Y * h)).y / (2.0 * h) + (at(p + Vec3::Z * h) - at(p - Vec3::Z * h)).z / (2.0 * h);
        let slope = (at(p + Vec3::X * h) - at(p - Vec3::X * h)).length() / (2.0 * h);
        assert!(div.abs() < slope * 0.02 + 1e-3, "divergence {div} against slope {slope} at {p:?}");
    }
}

#[test]
fn elastic_grab_with_mirror_pulls_the_two_sides_as_mirror_images() {
    let (mut m, mut d) = fresh(6);
    let start = m.pos.clone();
    elastic(&mut m, &mut d, Tool::ElasticGrab, Vec3::new(0.7, 0.3, 0.6).normalize(), 0.25, Vec3::new(0.2, 0.3, 0.2), true);
    let moved = |x: f32| m.pos.iter().zip(&start).filter(|(p, s)| (**p - **s).length() > 1e-4 && s.x * x > 0.0).count();
    let (right, left) = (moved(1.0), moved(-1.0));
    assert!(right > 300 && (right as f32 - left as f32).abs() < right as f32 * 0.15, "{right} {left}");
}

#[test]
fn elastic_grab_leaves_masked_clay_where_it_is() {
    let (mut m, mut d) = fresh(6);
    let c = Vec3::new(0.0, 0.0, 1.0);
    for _ in 0..3 {
        let mut s = Stroke::begin(Tool::Mask, &m, Before::default());
        s.dab(&mut m, Dab { centre: c, radius: 0.15, strength: 1.0, invert: false }, &mut d);
    }
    let start = m.pos.clone();
    elastic(&mut m, &mut d, Tool::ElasticGrab, c, 0.3, Vec3::new(0.0, 0.3, 0.2), false);
    let masked: Vec<usize> = (0..m.pos.len()).filter(|&v| m.mask.get(v) >= 1.0).collect();
    assert!(!masked.is_empty() && masked.iter().all(|&v| m.pos[v] == start[v]));
    assert!((0..m.pos.len()).any(|v| m.pos[v] != start[v]));
}

/// Topology with no time limit: a dab's topology stops at its time, and on a machine busy with the rest of the suite that leaves
/// a different mesh each run.
fn off_the_clock() -> Box<crate::topo::Topo> {
    let mut topo = Box::<crate::topo::Topo>::default();
    topo.unlimited = true;
    topo
}

/// A hook taken from the top of a ball up and out `length` radii, with dynamic topology on or off.
fn hooked(level: u32, radius: f32, length: f32, topo: bool, mirror: bool) -> (SculptMesh, Vec<Vec3>, usize) {
    hooked_with(level, radius, length, topo, mirror, 0.0)
}

/// The same, with the hook narrowing by `taper` as it goes.
fn hooked_with(level: u32, radius: f32, length: f32, topo: bool, mirror: bool, taper: f32) -> (SculptMesh, Vec<Vec3>, usize) {
    let (mut m, mut d) = fresh(level);
    let start = m.pos.clone();
    let c = Vec3::new(0.0, 0.0, 1.0);
    let mut s = Stroke::begin(Tool::SnakeHook, &m, Before::default());
    s.symmetry(Symmetry { mirror: [mirror, false, false], ..Symmetry::default() }.copies(Affine3A::IDENTITY));
    s.shaped(Shape { taper, ..Shape::default() }, Vec3::X);
    if topo {
        s.dyntopo(crate::topo::Settings { on: true, detail: 28.0, ..Default::default() }, off_the_clock(), &mut m);
    }
    s.hook_begin(c, radius);
    let mut laid = 0;
    // The pointer goes a bit further each frame, as it would.
    for i in 1..=10 {
        laid += s.hook_to(&mut m, c + Vec3::Z * (radius * length * i as f32 / 10.0), 1.0, &mut d, 64);
        d.finish(&mut m);
        d.begin(m.pos.len());
    }
    (m, start, laid)
}

fn highest(m: &SculptMesh) -> f32 {
    (0..m.pos.len()).filter(|&v| m.alive(v)).map(|v| m.pos[v].z).fold(f32::MIN, f32::max)
}

#[test]
fn snake_hook_carries_the_clay_under_it_along() {
    let (m, _, laid) = hooked(6, 0.25, 2.0, false, false);
    assert!(laid >= 10);
    // The top of the ball was a unit up; the hook went half a unit past it, and what it held went with it.
    assert!(highest(&m) > 1.0 + 0.25 * 2.0 * 0.8, "top at {}", highest(&m));
}

#[test]
fn without_dynamic_topology_the_pull_stops_at_the_limit() {
    let (m, _, _) = hooked(6, 0.25, 8.0, false, false);
    assert!(highest(&m) < 1.0 + 0.25 * HOOK_LIMIT * 1.05, "top at {}", highest(&m));
    assert!(highest(&m) > 1.0 + 0.25 * HOOK_LIMIT * 0.6);
}

#[test]
fn with_dynamic_topology_the_pull_goes_as_far_as_the_pointer_and_makes_the_points() {
    let before = SculptMesh::icosphere(6, 1.0).tris.len();
    let (m, _, _) = hooked(6, 0.25, 8.0, true, false);
    assert!(highest(&m) > 1.0 + 0.25 * 8.0 * 0.6, "top at {}", highest(&m));
    assert!(m.tris.len() > before, "no triangles were added");
}

/// How wide the pulled tendril is in a slab of heights: the furthest any point of it is from the axis through the hook's start.
fn width_between(m: &SculptMesh, lo: f32, hi: f32) -> f32 {
    (0..m.pos.len()).filter(|&v| m.alive(v) && m.pos[v].z >= lo && m.pos[v].z < hi).map(|v| m.pos[v].truncate().length()).fold(0.0, f32::max)
}

#[test]
fn a_hook_with_taper_draws_out_a_tendril_that_is_narrower_at_its_point_than_at_its_root() {
    let radius = 0.25;
    let (plain, _, _) = hooked_with(6, radius, 6.0, true, false, 0.0);
    let (tapered, _, _) = hooked_with(6, radius, 6.0, true, false, 1.0);
    // The ball's top was a unit up; the tendril stands from there. Compare a slab near its root with one just under its point.
    for (name, m) in [("plain", &plain), ("tapered", &tapered)] {
        let top = highest(m);
        assert!(top > 1.0 + radius * 3.5, "{name} only went to {top}");
    }
    let (root_lo, root_hi) = (1.0 + radius * 0.8, 1.0 + radius * 1.1);
    let tip = |m: &SculptMesh| (highest(m) - radius * 0.9, highest(m) - radius * 0.3);
    let (t_root, t_tip) = (width_between(&tapered, root_lo, root_hi), width_between(&tapered, tip(&tapered).0, tip(&tapered).1));
    let (p_root, p_tip) = (width_between(&plain, root_lo, root_hi), width_between(&plain, tip(&plain).0, tip(&plain).1));
    assert!(t_tip < t_root * 0.7, "tapered: {t_root} at its root and {t_tip} at its point");
    assert!(t_tip < p_tip * 0.7, "the point is {t_tip} tapered and {p_tip} plain");
    // (An untapered hook thins towards its point on its own, from 0.10 to 0.03 here, so the taper is judged against it, not against its root.)
    let _ = p_root;
}

#[test]
fn the_hooks_radius_goes_down_a_straight_line_to_its_least_and_no_taper_leaves_it_alone() {
    for pulled in [0.0, 0.1, 0.5, 2.0, 9.0] {
        assert_eq!(hook_radius(0.25, 0.0, pulled), 0.25);
    }
    assert_eq!(hook_radius(0.25, 1.0, 0.0), 0.25);
    let mid = hook_radius(0.25, 1.0, 0.25 * HOOK_LIMIT * 0.5);
    assert!((mid - 0.25 * 0.5).abs() < 1e-6, "{mid}");
    assert!((hook_radius(0.25, 1.0, 0.25 * HOOK_LIMIT) - 0.25 * HOOK_TIP_LEAST).abs() < 1e-6);
    assert!((hook_radius(0.25, 1.0, 100.0) - 0.25 * HOOK_TIP_LEAST).abs() < 1e-6, "it stops narrowing at its least");
    // Half the taper goes half as far in.
    assert!((hook_radius(0.25, 0.5, 0.25 * HOOK_LIMIT * 0.5) - 0.25 * 0.75).abs() < 1e-6);
}

#[test]
fn snake_hook_pulls_both_sides_with_a_mirror() {
    let (m, start, _) = hooked(6, 0.25, 1.5, false, true);
    // On the mirror plane the hook is its own copy: the top goes up once, not twice.
    assert!(highest(&m) < 1.0 + 0.25 * 1.5 * 1.1, "top at {}", highest(&m));
    let moved = |x: f32| m.pos.iter().zip(&start).filter(|(p, s)| (**p - **s).length() > 1e-4 && s.x * x > 0.0).count();
    let (right, left) = (moved(1.0), moved(-1.0));
    assert!(right > 100 && (right as f32 - left as f32).abs() < right as f32 * 0.1, "{right} {left}");
}

#[test]
fn snake_hook_leaves_masked_clay_where_it_is() {
    let (mut m, mut d) = fresh(6);
    let c = Vec3::new(0.0, 0.0, 1.0);
    for _ in 0..3 {
        let mut s = Stroke::begin(Tool::Mask, &m, Before::default());
        s.dab(&mut m, Dab { centre: c, radius: 0.2, strength: 1.0, invert: false }, &mut d);
    }
    let start = m.pos.clone();
    let mut s = Stroke::begin(Tool::SnakeHook, &m, Before::default());
    s.hook_begin(c, 0.25);
    s.hook_to(&mut m, c + Vec3::Z * 0.5, 1.0, &mut d, 64);
    let masked: Vec<usize> = (0..m.pos.len()).filter(|&v| m.mask.get(v) >= 1.0).collect();
    assert!(!masked.is_empty() && masked.iter().all(|&v| m.pos[v] == start[v]));
    assert!((0..m.pos.len()).any(|v| m.pos[v] != start[v]), "the hook moved nothing");
}

#[test]
fn a_hook_undoes_as_one_step() {
    let (mut m, mut d) = fresh(6);
    let start = m.pos.clone();
    let c = Vec3::new(0.0, 0.0, 1.0);
    let mut s = Stroke::begin(Tool::SnakeHook, &m, Before::default());
    s.hook_begin(c, 0.25);
    s.hook_to(&mut m, c + Vec3::Z * 0.6, 1.0, &mut d, 64);
    d.finish(&mut m);
    let mut before = s.before;
    let mut step = Step::of(&mut before, None, &m);
    d.begin(m.pos.len());
    step.swap(&mut m, &mut d);
    assert_eq!(m.pos, start);
}

/// The vertices a Draw dab moves, with the falloff or tip given, and how far each.
fn drawn(shape: Shape, way: Vec3) -> (SculptMesh, Vec<Vec3>) {
    let (mut m, mut d) = fresh(7);
    let start = m.pos.clone();
    let mut s = Stroke::begin(Tool::Draw, &m, Before::default());
    s.shaped(shape, way);
    s.dab(&mut m, Dab { centre: Vec3::new(0.0, 0.0, 1.0), radius: 0.3, strength: 1.0, invert: false }, &mut d);
    (m, start)
}

fn lift(m: &SculptMesh, start: &[Vec3], at: Vec3) -> f32 {
    let v = (0..m.pos.len()).min_by(|&a, &b| start[a].distance(at).total_cmp(&start[b].distance(at))).unwrap();
    (m.pos[v] - start[v]).length()
}

#[test]
fn the_usual_falloff_changes_nothing() {
    // Left as it comes, the stroke is what it was before falloffs were choosable.
    let (a, start) = drawn(Shape::default(), Vec3::X);
    let (mut b, mut d) = fresh(7);
    let mut s = Stroke::begin(Tool::Draw, &b, Before::default());
    s.dab(&mut b, Dab { centre: Vec3::new(0.0, 0.0, 1.0), radius: 0.3, strength: 1.0, invert: false }, &mut d);
    assert_eq!(a.pos, b.pos);
    assert!((0..a.pos.len()).any(|v| a.pos[v] != start[v]));
}

#[test]
fn the_falloff_shapes_reach_the_rim_their_way() {
    let at = Vec3::new(0.18, 0.0, 1.0).normalize();
    let by = |p: Profile| {
        let (m, start) = drawn(Shape { falloff: Falloff::of(p), ..Shape::default() }, Vec3::X);
        (lift(&m, &start, Vec3::new(0.0, 0.0, 1.0)), lift(&m, &start, at))
    };
    let (smooth_mid, smooth_out) = by(Profile::Smooth);
    let (flat_mid, flat_out) = by(Profile::Flat);
    let (sharp_mid, sharp_out) = by(Profile::Sharp);
    // The middle is the same strength whichever; out at 0.6 of the radius they part.
    assert!((smooth_mid - flat_mid).abs() < flat_mid * 0.1 && (smooth_mid - sharp_mid).abs() < flat_mid * 0.1);
    assert!(flat_out > smooth_out * 1.15 && smooth_out > sharp_out * 1.3, "flat {flat_out}, smooth {smooth_out}, sharp {sharp_out}");
}

#[test]
fn a_dragged_falloff_curve_is_what_the_brush_follows() {
    let mut c = Profile::Linear.curve();
    c.move_to(4, 0.5, 0.95);
    let fall = Falloff::new(c);
    assert!(fall.profile().is_none());
    let (m, start) = drawn(Shape { falloff: fall, ..Shape::default() }, Vec3::X);
    let (lin, linstart) = drawn(Shape { falloff: Falloff::of(Profile::Linear), ..Shape::default() }, Vec3::X);
    let at = Vec3::new(0.15, 0.0, 1.0).normalize();
    assert!(lift(&m, &start, at) > lift(&lin, &linstart, at) * 1.3);
}

#[test]
fn a_tip_lays_only_where_its_picture_is_and_turns_with_the_stroke() {
    // Left half bright, right half dark.
    let half = Arc::new(Stamp::from_grey(2, 1, &[255, 0]));
    let tip = Tip { id: TipId::Made(Made::Square), stamp: half };
    let shape = Shape { falloff: Falloff::default(), tip: Some(tip), spin: Spin::View, taper: 0.0, spacing: 0.0, dig: false, round: 0.0, rough: 0.0, edge: 0.0 };
    // Square to a view whose right is +X: the left, -X, is laid.
    let (m, start) = drawn(shape.clone(), Vec3::X);
    let (left, right) = (Vec3::new(-0.15, 0.0, 1.0).normalize(), Vec3::new(0.15, 0.0, 1.0).normalize());
    assert!(lift(&m, &start, left) > 0.01 && lift(&m, &start, right) < 0.002, "{} {}", lift(&m, &start, left), lift(&m, &start, right));
    // Turned a quarter, the bright half is -Y.
    let (m, start) = drawn(shape, Vec3::Y);
    let (below, above) = (Vec3::new(0.0, -0.15, 1.0).normalize(), Vec3::new(0.0, 0.15, 1.0).normalize());
    assert!(lift(&m, &start, below) > 0.01 && lift(&m, &start, above) < 0.002, "{} {}", lift(&m, &start, below), lift(&m, &start, above));
}

#[test]
fn a_tip_is_the_right_way_up_when_the_stroke_goes_right() {
    // Top row bright, bottom dark; on the view with +Z towards you and +Y up, the bright row is the +Y side.
    let top = Arc::new(Stamp::from_grey(1, 2, &[255, 0]));
    let shape = Shape { falloff: Falloff::default(), tip: Some(Tip { id: TipId::Made(Made::Square), stamp: top }), spin: Spin::View, taper: 0.0, spacing: 0.0, dig: false, round: 0.0, rough: 0.0, edge: 0.0 };
    let (m, start) = drawn(shape, Vec3::X);
    let (up, down) = (Vec3::new(0.0, 0.15, 1.0).normalize(), Vec3::new(0.0, -0.15, 1.0).normalize());
    assert!(lift(&m, &start, up) > 0.01 && lift(&m, &start, down) < 0.002, "{} {}", lift(&m, &start, up), lift(&m, &start, down));
}

#[test]
fn a_square_tip_reaches_its_corners_past_the_ring() {
    let shape = Shape { falloff: Falloff::default(), tip: Some(Tip::made(Made::Square)), spin: Spin::View, taper: 0.0, spacing: 0.0, dig: false, round: 0.0, rough: 0.0, edge: 0.0 };
    let (m, start) = drawn(shape, Vec3::X);
    // At 1.1 radii along a diagonal (the ring's own edge is nearer than that), the square is still laying.
    let corner = Vec3::new(0.3 * 0.78, 0.3 * 0.78, 1.0).normalize();
    assert!(lift(&m, &start, corner) > 1e-4, "{}", lift(&m, &start, corner));
}

#[test]
fn the_tools_that_cut_their_own_shape_ignore_a_tip() {
    for t in [Tool::DamStandard, Tool::Crease, Tool::ClayBuildup, Tool::SnakeHook, Tool::ElasticGrab] {
        assert!(!t.takes_tip(), "{}", t.name());
    }
    for t in [Tool::Draw, Tool::Clay, Tool::Smooth, Tool::Flatten, Tool::Grab, Tool::Mask, Tool::History] {
        assert!(t.takes_tip() && t.takes_falloff(), "{}", t.name());
    }
}

/// `cargo test --release elastic_timing -- --ignored --nocapture`: what Elastic grab's press and each drag frame cost against Grab's, at
/// `BARRO_BENCH`'s level (default 9) and `FRAME_RADIUS` (default 0.26, about what the default ring is on a ball filling the view).
#[test]
#[ignore]
fn elastic_timing() {
    let level = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(9);
    let radius: f32 = std::env::var("FRAME_RADIUS").ok().and_then(|v| v.parse().ok()).unwrap_or(0.26);
    let m0 = SculptMesh::icosphere(level, 1.0);
    for tool in [Tool::Grab, Tool::ElasticGrab] {
        let mut m = SculptMesh::icosphere(level, 1.0);
        let (mut press, mut drag, mut held) = (Vec::new(), Vec::new(), 0);
        for _ in 0..9 {
            let mut s = Stroke::begin(tool, &m, Before::default());
            let t = std::time::Instant::now();
            s.grab(&m, Dab { centre: Vec3::new(0.0, 0.0, 1.0), radius, strength: 1.0, invert: false });
            press.push(t.elapsed().as_secs_f32() * 1000.0);
            held = s.grabbed.iter().map(Vec::len).sum();
            let mut d = Dirty::default();
            d.begin(m.pos.len());
            let t = std::time::Instant::now();
            s.drag(&mut m, Vec3::new(0.05, 0.1, 0.2), &mut d);
            drag.push(t.elapsed().as_secs_f32() * 1000.0);
            let t = std::time::Instant::now();
            d.finish(&mut m);
            let finish = t.elapsed().as_secs_f32() * 1000.0;
            if drag.len() == 1 {
                eprintln!("{}: first finish {finish:.2} ms", tool.name());
            }
            for (p, q) in m.pos.iter_mut().zip(&m0.pos) {
                *p = *q;
            }
        }
        press.sort_by(f32::total_cmp);
        drag.sort_by(f32::total_cmp);
        eprintln!("{}: holds {held}, press median {:.2} ms, drag median {:.2} ms", tool.name(), press[4], drag[4]);
    }
}

/// A tip whose top row is bright and bottom row dark: on a view with +Z towards you and +Y up, it lays on the +Y side.
fn top_tip() -> Shape {
    Shape { falloff: Falloff::default(), tip: Some(Tip { id: TipId::Made(Made::Square), stamp: Arc::new(Stamp::from_grey(1, 2, &[255, 0])) }), spin: Spin::View, taper: 0.0, spacing: 0.0, dig: false, round: 0.0, rough: 0.0, edge: 0.0 }
}

fn nearest(m: &SculptMesh, at: Vec3) -> usize {
    (0..m.pos.len()).min_by(|&a, &b| m.pos[a].distance(at).total_cmp(&m.pos[b].distance(at))).unwrap()
}

#[test]
fn the_mask_brush_paints_the_shape_of_its_tip() {
    let (mut m, mut d) = fresh(7);
    let mut s = Stroke::begin(Tool::Mask, &m, Before::default());
    s.shaped(top_tip(), Vec3::X);
    s.dab(&mut m, Dab { centre: Vec3::new(0.0, 0.0, 1.0), radius: 0.3, strength: 1.0, invert: false }, &mut d);
    let (up, down) = (nearest(&m, Vec3::new(0.0, 0.15, 1.0).normalize()), nearest(&m, Vec3::new(0.0, -0.15, 1.0).normalize()));
    assert!(m.mask.get(up) > 0.1 && m.mask.get(down) < m.mask.get(up) * 0.05, "{} {}", m.mask.get(up), m.mask.get(down));
    // With no tip it is round, as it was.
    let (mut r, mut rd) = fresh(7);
    let mut s = Stroke::begin(Tool::Mask, &r, Before::default());
    s.dab(&mut r, Dab { centre: Vec3::new(0.0, 0.0, 1.0), radius: 0.3, strength: 1.0, invert: false }, &mut rd);
    assert!(r.mask.get(up) > 0.0 && r.mask.get(down) > 0.0);
}

#[test]
fn grab_takes_hold_in_the_shape_of_its_tip() {
    let (mut m, mut d) = fresh(7);
    let start = m.pos.clone();
    let mut s = Stroke::begin(Tool::Grab, &m, Before::default());
    s.shaped(top_tip(), Vec3::X);
    s.grab(&m, Dab { centre: Vec3::new(0.0, 0.0, 1.0), radius: 0.3, strength: 1.0, invert: false });
    s.drag(&mut m, Vec3::new(0.0, 0.0, 0.2), &mut d);
    let (up, down) = (Vec3::new(0.0, 0.15, 1.0).normalize(), Vec3::new(0.0, -0.15, 1.0).normalize());
    assert!(lift(&m, &start, up) > 0.05 && lift(&m, &start, down) < 0.002, "{} {}", lift(&m, &start, up), lift(&m, &start, down));
}

#[test]
fn the_history_brush_restores_in_the_shape_of_its_tip() {
    let (mut m, mut d) = fresh(7);
    let pin = Arc::new(m.pos.clone());
    for v in 0..m.pos.len() {
        let n = m.nrm[v];
        m.pos[v] += n * 0.05;
    }
    let moved = m.pos.clone();
    let mut s = Stroke::begin(Tool::History, &m, Before::default());
    s.pinned(pin);
    s.shaped(top_tip(), Vec3::X);
    s.dab(&mut m, Dab { centre: Vec3::new(0.0, 0.0, 1.05), radius: 0.3, strength: 1.0, invert: false }, &mut d);
    let (up, down) = (nearest(&m, Vec3::new(0.0, 0.15, 1.0).normalize()), nearest(&m, Vec3::new(0.0, -0.15, 1.0).normalize()));
    assert!(m.pos[up].distance(moved[up]) > 0.001 && m.pos[down].distance(moved[down]) < m.pos[up].distance(moved[up]) * 0.05);
}

/// A rough ball, so the walks have something to go round.
fn rough(level: u32) -> SculptMesh {
    let mut m = SculptMesh::icosphere(level, 1.0);
    for p in m.pos.iter_mut() {
        let q = *p * 20.0;
        *p *= 1.0 + 0.05 * (q.x.sin() * q.y.cos() + q.z.sin());
    }
    let all: Vec<u32> = (0..m.pos.len() as u32).collect();
    m.refresh_normals(&all);
    m.refit(&(0..m.pages.len()).collect::<Vec<_>>(), &all);
    m
}

#[test]
fn a_press_that_was_walked_ahead_holds_what_one_that_walked_for_itself_does() {
    for tool in [Tool::Grab, Tool::ElasticGrab] {
        let c = Vec3::new(0.2, 0.1, 1.0);
        let dab = Dab { centre: c, radius: 0.3, strength: 1.0, invert: false };
        let press = |ahead: Option<&Prewalk>| {
            let mut m = rough(6);
            let mut d = Dirty::default();
            d.begin(m.pos.len());
            let mut s = Stroke::begin(tool, &m, Before::default());
            s.auto_mask(Auto { topological: true, ..Auto::default() }, &m);
            s.grab_with(&m, dab, ahead);
            s.drag(&mut m, Vec3::new(0.1, 0.0, 0.2), &mut d);
            m.pos
        };
        let alone = press(None);
        let m = rough(6);
        let walked = Stroke::prewalk(tool, &m, c, 0.3, false);
        assert!(walked.is_for(c, Stroke::grab_reach(tool, 0.3, false)));
        assert_eq!(alone, press(Some(&walked)), "{}", tool.name());
        // A walk made for somewhere else, or another size, is left unused.
        let elsewhere = Stroke::prewalk(tool, &m, c + Vec3::new(0.0, 0.2, 0.0), 0.3, false);
        assert!(!elsewhere.is_for(c, Stroke::grab_reach(tool, 0.3, false)));
        assert_eq!(alone, press(Some(&elsewhere)), "{}", tool.name());
        assert!(!walked.is_for(c, Stroke::grab_reach(tool, 0.4, false)));
    }
}

/// How badly a surface is torn: triangles far thinner than they are long (needles), and edges whose two triangles face nearly opposite ways (folds).
fn torn(m: &SculptMesh) -> (usize, usize) {
    let (mut needles, mut folds) = (0, 0);
    let mut seen: std::collections::HashMap<(u32, u32), Vec3> = std::collections::HashMap::new();
    for t in m.tris.iter().filter(|t| !crate::mesh::is_blank(**t)) {
        let p = [m.pos[t[0] as usize], m.pos[t[1] as usize], m.pos[t[2] as usize]];
        let n = (p[1] - p[0]).cross(p[2] - p[0]);
        let long = [(p[1] - p[0]).length(), (p[2] - p[1]).length(), (p[0] - p[2]).length()].into_iter().fold(0.0, f32::max);
        if n.length() < long * long * 0.05 {
            needles += 1;
        }
        let n = n.normalize_or_zero();
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            match seen.get(&(a.min(b), a.max(b))) {
                Some(o) if o.dot(n) < -0.5 => folds += 1,
                Some(_) => {}
                None => {
                    seen.insert((a.min(b), a.max(b)), n);
                }
            }
        }
    }
    (needles, folds)
}

/// A hook pulled fast with dynamic topology: eight radii in four frames of three dabs, as the window gives when dabs are slow.
fn fast_hook() -> (SculptMesh, Stroke, Dirty) {
    let (mut m, mut d) = fresh(6);
    let (c, radius) = (Vec3::new(0.0, 0.0, 1.0), 0.25);
    let mut s = Stroke::begin(Tool::SnakeHook, &m, Before::default());
    s.dyntopo(crate::topo::Settings { on: true, ..Default::default() }, off_the_clock(), &mut m);
    s.hook_begin(c, radius);
    for i in 1..=4 {
        s.hook_to(&mut m, c + Vec3::Z * (radius * 8.0 * i as f32 / 4.0), 1.0, &mut d, 3);
        d.finish(&mut m);
        d.begin(m.pos.len());
    }
    (m, s, d)
}

#[test]
fn a_fast_hook_with_dynamic_topology_doesnt_tear_the_clay() {
    // Taking the steps the frame's dabs allowed (0.67 radius each), each dab searching bounds the ones before it had left stale, left 470 folded
    // edges and 1500 needles.
    let (m, s, _) = fast_hook();
    let (needles, folds) = torn(&m);
    assert!(folds == 0 && needles < 100, "{needles} needles, {folds} folds");
    assert!(s.hook_behind());
}

#[test]
fn a_hook_left_behind_is_laid_the_rest_of_the_way_when_the_pen_lifts() {
    let (mut m, mut s, mut d) = fast_hook();
    assert!(highest(&m) < 1.0 + 0.25 * 8.0 * 0.6, "top at {}", highest(&m));
    s.hook_catch_up(&mut m, &mut d);
    assert!(!s.hook_behind());
    assert!(highest(&m) > 1.0 + 0.25 * 8.0 * 0.6, "top at {}", highest(&m));
    let (needles, folds) = torn(&m);
    assert!(folds == 0 && needles < 200, "{needles} needles, {folds} folds");
}

#[test]
fn a_mirrored_copy_lays_the_tip_as_its_mirror_image() {
    // The top row bright: the dab lays on its +Y side, and so must its copy across X (it once laid on -Y, the tip turned half round, which put a
    // tiled tip's rows out of line across the mirror).
    let at = Vec3::new(0.35, 0.0, 1.0).normalize();
    let side = |x: f32, y: f32| Vec3::new(x, y, 1.0).normalize();
    for tool in [Tool::Draw, Tool::Mask, Tool::Grab] {
        let (mut m, mut d) = fresh(7);
        let start = m.pos.clone();
        let mut s = Stroke::begin(tool, &m, Before::default());
        s.symmetry(Symmetry { mirror: [true, false, false], ..Symmetry::default() }.copies(Affine3A::IDENTITY));
        s.shaped(top_tip(), Vec3::X);
        let dab = Dab { centre: at, radius: 0.25, strength: 1.0, invert: false };
        if tool == Tool::Grab {
            s.grab(&m, dab);
            s.drag(&mut m, Vec3::new(0.0, 0.0, 0.2), &mut d);
        } else {
            s.dab(&mut m, dab, &mut d);
        }
        let got = |p: Vec3| if tool == Tool::Mask { m.mask.get(nearest(&m, p)) } else { lift(&m, &start, p) };
        for x in [0.35, -0.35] {
            let (up, down) = (got(side(x, 0.12)), got(side(x, -0.12)));
            assert!(up > 0.002 && down < up * 0.1, "{tool:?} at x {x}: {up} above, {down} below");
        }
    }
}
