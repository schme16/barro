//! The UV islands of the game export (`uvislands.rs`): a smooth creature comes out in about the islands asked for, laid flat without folds or much stretch, packed
//! tight and apart. No window and no card.

use std::sync::atomic::AtomicBool;

use glam::{Vec2, Vec3};

use crate::baking::*;
use crate::blobs::{Ball, Blobs};
use crate::decimate::Target;
use crate::io::Scene;
use crate::mesh::SculptMesh;
use crate::remesh::Ctl;

/// A cute creature of merged balls: a body, a head with a muzzle, two ears, two feet and a tail, melted together.
fn creature() -> SculptMesh {
    let mut balls = [Ball::ball(Vec3::ZERO, 0.5); crate::blobs::MAX_BALLS];
    let list = [
        Ball::ball(Vec3::new(0.0, 0.0, 0.0), 1.0),
        Ball::ball(Vec3::new(0.0, 1.1, 0.35), 0.75),
        Ball::ball(Vec3::new(0.0, 1.0, 1.0), 0.28),
        Ball::ball(Vec3::new(-0.5, 1.8, 0.2), 0.28),
        Ball::ball(Vec3::new(0.5, 1.8, 0.2), 0.28),
        Ball::ball(Vec3::new(-0.5, -0.9, 0.4), 0.35),
        Ball::ball(Vec3::new(0.5, -0.9, 0.4), 0.35),
        Ball::ball(Vec3::new(0.0, -0.4, -1.0), 0.3),
    ];
    balls[..list.len()].copy_from_slice(&list);
    let (pos, tris) = Blobs { balls, count: list.len(), picked: 0, blend: 0.3 }.mesh(90);
    SculptMesh::new(pos, tris)
}

fn scene_of(m: &SculptMesh, name: &str) -> Scene {
    Scene { name: name.into(), pos: m.pos.clone(), tris: m.tris.clone(), sets: m.sets.ids().clone(), ..Scene::default() }
}

fn run(scene: &Scene, opts: &Options) -> Built {
    let (cancel, say) = (AtomicBool::new(false), |_: f32| {});
    build(scene, opts, &Ctl { say: &say, cancel: &cancel }).unwrap()
}

fn options(islands: usize) -> Options {
    Options { low: LowFrom::Decimate(Target::Tris(3000)), side: 2048, to: crate::units::Unit::Mm, islands, ..Options::default() }
}

/// Which chart each triangle is in: triangles whose corners sit at the same UV and the same point are joined.
fn charts_of(tris: &[[u32; 3]], uv: &[[f32; 2]]) -> Vec<usize> {
    let n = tris.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    let mut at: std::collections::HashMap<(u32, [u32; 2]), usize> = std::collections::HashMap::new();
    for t in 0..n {
        for k in 0..3 {
            let key = (tris[t][k], uv[t * 3 + k].map(f32::to_bits));
            if let Some(&o) = at.get(&key) {
                let (a, b) = (find(&mut parent, t), find(&mut parent, o));
                parent[a] = b;
            } else {
                at.insert(key, t);
            }
        }
    }
    let mut ids = std::collections::HashMap::new();
    (0..n)
        .map(|t| {
            let r = find(&mut parent, t);
            let next = ids.len();
            *ids.entry(r).or_insert(next)
        })
        .collect()
}

/// Draws the UV layout (charts in colours) and the creature from several sides with the same colours, as PPM files in the folder `BARRO_UV_DUMP` names.
fn dump(name: &str, built: &Built) {
    let Ok(dir) = std::env::var("BARRO_UV_DUMP") else { return };
    let part = &built.parts[0];
    let size = 1024usize;
    let mut img = vec![30u8; size * size * 3];
    let colour = |c: usize| -> [u8; 3] {
        let h = (c as f32 * 0.618034).fract() * 6.0;
        let (i, f) = (h as usize, h.fract());
        let (p, q, t) = (60.0, 255.0 * (1.0 - f), 255.0 * f);
        let (r, g, b) = match i {
            0 => (255.0, t, p),
            1 => (q, 255.0, p),
            2 => (p, 255.0, t),
            3 => (p, q, 255.0),
            4 => (t, p, 255.0),
            _ => (255.0, p, q),
        };
        [r as u8, g as u8, b as u8]
    };
    let chart = charts_of(&part.low.tris, &part.uv);
    for (t, q) in part.uv.chunks(3).enumerate() {
        let tri = [0, 1, 2].map(|k| Vec2::from(q[k]) * size as f32);
        let (lo, hi) = (tri[0].min(tri[1]).min(tri[2]), tri[0].max(tri[1]).max(tri[2]));
        let area = (tri[1] - tri[0]).perp_dot(tri[2] - tri[0]);
        if area.abs() < 1e-9 {
            continue;
        }
        for y in (lo.y.floor().max(0.0) as usize)..=(hi.y.ceil() as usize).min(size - 1) {
            for x in (lo.x.floor().max(0.0) as usize)..=(hi.x.ceil() as usize).min(size - 1) {
                let c = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                let w = [(tri[1] - tri[0]).perp_dot(c - tri[0]) / area, (tri[2] - tri[1]).perp_dot(c - tri[1]) / area, (tri[0] - tri[2]).perp_dot(c - tri[2]) / area];
                if w.iter().all(|&w| w >= 0.0) {
                    let shade = if w.iter().any(|&w| w < 0.06) { 0.7 } else { 1.0 };
                    img[(y * size + x) * 3..(y * size + x) * 3 + 3].copy_from_slice(&colour(chart[t]).map(|v| (v as f32 * shade) as u8));
                }
            }
        }
    }
    let mut file = format!("P6 {size} {size} 255\n").into_bytes();
    file.extend_from_slice(&img);
    std::fs::write(format!("{dir}/{name}_uv.ppm"), file).unwrap();
    // The creature from five sides, flat shaded in its chart colours (the nearest triangle wins).
    let views = [Vec3::Z, -Vec3::Z, Vec3::X, Vec3::Y, -Vec3::Y];
    let panel = 512usize;
    let mut sheet = vec![30u8; panel * views.len() * panel * 3];
    let (lo, hi) = part.low.bounds().unwrap();
    let centre = (lo + hi) * 0.5;
    let span = (hi - lo).max_element() * 0.55;
    for (vi, &fwd) in views.iter().enumerate() {
        let up = if fwd.y.abs() > 0.9 { Vec3::Z } else { Vec3::Y };
        let right = up.cross(fwd).normalize();
        let up = fwd.cross(right);
        let mut depth = vec![f32::MIN; panel * panel];
        for (t, tri) in part.low.tris.iter().enumerate() {
            let p = tri.map(|v| part.low.pos[v as usize] - centre);
            let n = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
            if n.dot(fwd) <= 0.0 {
                continue;
            }
            let shade = 0.45 + 0.55 * n.dot(fwd);
            let s = p.map(|q| Vec2::new((q.dot(right) / span * 0.5 + 0.5) * panel as f32, (0.5 - q.dot(up) / span * 0.5) * panel as f32));
            let z = p.map(|q| q.dot(fwd));
            let (lo2, hi2) = (s[0].min(s[1]).min(s[2]), s[0].max(s[1]).max(s[2]));
            let area = (s[1] - s[0]).perp_dot(s[2] - s[0]);
            if area.abs() < 1e-9 {
                continue;
            }
            for y in (lo2.y.floor().max(0.0) as usize)..=(hi2.y.ceil() as usize).min(panel - 1) {
                for x in (lo2.x.floor().max(0.0) as usize)..=(hi2.x.ceil() as usize).min(panel - 1) {
                    let c = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                    let w = [(s[1] - s[0]).perp_dot(c - s[0]) / area, (s[2] - s[1]).perp_dot(c - s[1]) / area, (s[0] - s[2]).perp_dot(c - s[2]) / area];
                    if w.iter().all(|&w| w >= 0.0) {
                        let d = w[1] * z[2] + w[2] * z[0] + w[0] * z[1];
                        if d > depth[y * panel + x] {
                            depth[y * panel + x] = d;
                            let col = colour(chart[t]).map(|v| (v as f32 * shade) as u8);
                            let o = (y * panel * views.len() + vi * panel + x) * 3;
                            sheet[o..o + 3].copy_from_slice(&col);
                        }
                    }
                }
            }
        }
    }
    let mut file = format!("P6 {} {panel} 255\n", panel * views.len()).into_bytes();
    file.extend_from_slice(&sheet);
    std::fs::write(format!("{dir}/{name}_views.ppm"), file).unwrap();
}

/// How many triangles' UVs run the wrong way round (the picture has v down, so a triangle facing out has a negative area).
fn flipped(uv: &[[f32; 2]]) -> usize {
    uv.chunks(3).filter(|q| (Vec2::from(q[1]) - Vec2::from(q[0])).perp_dot(Vec2::from(q[2]) - Vec2::from(q[0])) > 1e-12).count()
}

/// How many texel centres lie inside the middle of more than one triangle.
fn overlapping(uv: &[[f32; 2]], side: usize) -> usize {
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

/// The same creature with lumpy clay: every point pushed along its normal by a smooth noise, the way a sculpt leaves it.
fn lumpy() -> SculptMesh {
    let mut m = creature();
    let n = crate::rebake::vertex_normals(&m.pos, &m.tris);
    let pos: Vec<Vec3> = m.pos.iter().zip(&n).map(|(p, n)| *p + *n * 0.05 * ((p.x * 9.0).sin() * (p.y * 7.0 + 1.0).sin() * (p.z * 8.0).cos() + 0.5 * (p.x * 23.0 + p.z * 19.0).sin())).collect();
    m.set_positions(pos);
    m
}

/// Clay with a fine grain too, as a remesh of a sculpt leaves it: small bumps all over, a few triangles across, on top of the lumps.
fn grainy() -> SculptMesh {
    let mut m = lumpy();
    let n = crate::rebake::vertex_normals(&m.pos, &m.tris);
    let pos: Vec<Vec3> = m.pos.iter().enumerate().zip(&n).map(|((i, p), n)| *p + *n * 0.018 * ((i as f32 * 12.9898).sin() * 43758.5453).fract()).collect();
    m.set_positions(pos);
    m
}

/// A ring of balls melted into a doughnut: a surface with a hole through it, which no single chart can cover.
fn doughnut() -> SculptMesh {
    let mut balls = [Ball::ball(Vec3::ZERO, 0.5); crate::blobs::MAX_BALLS];
    for (i, b) in balls.iter_mut().enumerate().take(10) {
        let a = i as f32 / 10.0 * std::f32::consts::TAU;
        *b = Ball::ball(Vec3::new(a.cos() * 1.5, 0.0, a.sin() * 1.5), 0.55);
    }
    let (pos, tris) = Blobs { balls, count: 10, picked: 0, blend: 0.3 }.mesh(90);
    SculptMesh::new(pos, tris)
}

fn report(name: &str, scene: &Scene, opts: &Options) -> Built {
    let start = std::time::Instant::now();
    let built = run(scene, opts);
    let took = start.elapsed();
    let low = &built.parts[0];
    let habits = seam_habits(&low.low, &low.uv);
    println!("           seams on the front {:.0}% (the surface's edges {:.0}%), in creases {:.0}% (edges {:.0}%)", habits.0 * 100.0, habits.1 * 100.0, habits.2 * 100.0, habits.3 * 100.0);
    println!(
        "{name:<10} islands {:>2}: {} triangles, {} charts, {:.1}% of the map, stretch worst {:.2} mean {:.2}, {} flipped, {} overlapping texels, {:?}",
        opts.islands,
        built.parts.iter().map(|p| p.low.tris.len()).sum::<usize>(),
        built.charts,
        built.coverage * 100.0,
        built.worst_stretch,
        built.mean_stretch,
        flipped(&low.uv),
        overlapping(&low.uv, opts.side as usize),
        took
    );
    built
}

/// How much of the seams (the edges between two charts) faces the front (+Z) or looks into a crease: (the front's share of the seams' length, of all edges' length,
/// the share of the seams' length on concave edges, of all edges').
fn seam_habits(low: &Piece, uv: &[[f32; 2]]) -> (f32, f32, f32, f32) {
    let chart = charts_of(&low.tris, uv);
    let mut across: std::collections::HashMap<(u32, u32), Vec<usize>> = std::collections::HashMap::new();
    for (t, tri) in low.tris.iter().enumerate() {
        for k in 0..3 {
            let (a, b) = (tri[k], tri[(k + 1) % 3]);
            across.entry((a.min(b), a.max(b))).or_default().push(t);
        }
    }
    let normal = |t: usize| {
        let [a, b, c] = low.tris[t].map(|v| low.pos[v as usize]);
        (b - a).cross(c - a).normalize_or_zero()
    };
    let mid = |t: usize| low.tris[t].iter().map(|&v| low.pos[v as usize]).sum::<Vec3>() / 3.0;
    let (mut seam, mut all, mut seam_front, mut all_front, mut seam_concave, mut all_concave) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    for (&(a, b), ts) in &across {
        if ts.len() != 2 {
            continue;
        }
        let len = (low.pos[a as usize] - low.pos[b as usize]).length();
        let front = (normal(ts[0]) + normal(ts[1])).z > 0.6;
        let concave = (mid(ts[1]) - mid(ts[0])).dot(normal(ts[0])) > 0.0 && normal(ts[0]).dot(normal(ts[1])) < 0.99;
        all += len;
        all_front += if front { len } else { 0.0 };
        all_concave += if concave { len } else { 0.0 };
        if chart[ts[0]] != chart[ts[1]] {
            seam += len;
            seam_front += if front { len } else { 0.0 };
            seam_concave += if concave { len } else { 0.0 };
        }
    }
    (seam_front / seam, all_front / all, seam_concave / seam, all_concave / all)
}

#[test]
#[ignore]
fn measure_the_creatures_islands() {
    let cases = [("creature", creature()), ("lumpy", lumpy()), ("grainy", grainy()), ("doughnut", doughnut()), ("ball", SculptMesh::icosphere(4, 10.0))];
    for (name, mesh) in &cases {
        let scene = scene_of(mesh, name);
        for islands in [0usize, 10] {
            let built = report(name, &scene, &options(islands));
            dump(&format!("{name}{islands}"), &built);
        }
    }
}

/// What a layout must be, whatever the model: every corner on the map, every triangle facing the way the surface does, no two charts over each other.
fn assert_sound(name: &str, built: &Built, side: usize) {
    let mut all = Vec::new();
    for p in &built.parts {
        assert_eq!(p.uv.len(), p.low.tris.len() * 3);
        all.extend_from_slice(&p.uv);
    }
    assert!(all.iter().all(|q| (0.0..=1.0).contains(&q[0]) && (0.0..=1.0).contains(&q[1])), "{name}: a corner is off the map");
    assert_eq!(flipped(&all), 0, "{name}: a triangle's UVs run the wrong way round");
    assert_eq!(overlapping(&all, side), 0, "{name}: charts overlap");
    assert!(built.worst_stretch <= crate::uvislands::STRETCH + 1e-3, "{name}: stretch {:.2}", built.worst_stretch);
}

#[test]
fn a_smooth_creature_comes_out_in_about_ten_islands_that_pack_tight_and_lie_flat() {
    let scene = scene_of(&creature(), "Creature");
    let built = run(&scene, &options(10));
    assert_sound("creature", &built, 2048);
    let low = &built.parts[0];
    // About the islands asked for (the old planar charts made a good many more of a creature, and stretched it more).
    assert!((8..=14).contains(&built.charts), "{} charts", built.charts);
    assert_eq!(built.charts, charts_of(&low.low.tris, &low.uv).into_iter().collect::<std::collections::HashSet<_>>().len());
    // Packed: over half the map (a measured 61 to 71% on these shapes, against 32% for the planar charts).
    assert!(built.coverage > 0.55, "{:.0}% of the map", built.coverage * 100.0);
    let planar = run(&scene, &options(0));
    assert!(built.charts < planar.charts && built.coverage > planar.coverage + 0.1, "{} charts {:.0}% against {} charts {:.0}%", built.charts, built.coverage * 100.0, planar.charts, planar.coverage * 100.0);
    // Stretch bounded on the real triangles too, and small on average.
    let (worst, mean) = crate::uvislands::stretch_of(&low.low.pos, &low.low.tris, &low.uv);
    assert!(worst < 3.0 && mean < 1.3, "worst {worst:.2}, mean {mean:.2}");
    assert!(built.mean_stretch < 1.3, "mean {:.2}", built.mean_stretch);
}

#[test]
fn the_islands_asked_for_set_how_many_there_are() {
    let scene = scene_of(&creature(), "Creature");
    let counts: Vec<usize> = [3usize, 10, 24].iter().map(|&n| run(&scene, &options(n)).charts).collect();
    assert!(counts[0] < counts[1] && counts[1] < counts[2], "{counts:?}");
    assert!((3..=6).contains(&counts[0]) && (18..=34).contains(&counts[2]), "{counts:?}");
}

#[test]
fn seams_keep_off_the_front_and_into_the_creases() {
    let scene = scene_of(&creature(), "Creature");
    let built = run(&scene, &options(10));
    let low = &built.parts[0];
    let (seam_front, all_front, seam_crease, all_crease) = seam_habits(&low.low, &low.uv);
    // The front (+Z) is one chart or nearly: far less of the seams look at the viewer than of the surface, and more of them lie in creases than of the surface.
    assert!(seam_front < all_front * 0.6, "{:.0}% of the seams face the front, {:.0}% of the edges do", seam_front * 100.0, all_front * 100.0);
    assert!(seam_crease > all_crease, "{:.0}% of the seams are in creases, {:.0}% of the edges", seam_crease * 100.0, all_crease * 100.0);
}

#[test]
fn a_doughnut_is_cut_into_disks_that_lie_flat() {
    let built = run(&scene_of(&doughnut(), "Ring"), &options(10));
    assert_sound("doughnut", &built, 2048);
    assert!((8..=16).contains(&built.charts), "{} charts", built.charts);
    assert!(built.coverage > 0.5, "{:.0}% of the map", built.coverage * 100.0);
}

#[test]
fn grainy_clay_still_comes_out_in_few_islands_without_overlap() {
    let scene = scene_of(&grainy(), "Clay");
    let planar = run(&scene, &options(0));
    let built = run(&scene, &options(10));
    assert_sound("grainy", &built, 2048);
    // (53 islands before small charts that will not join a neighbour all the way along were let hang off one by a hinge.)
    assert!(built.charts <= 50 && built.charts * 10 < planar.charts, "{} charts against {} planar", built.charts, planar.charts);
    assert!(built.coverage > planar.coverage + 0.15, "{:.0}% against {:.0}%", built.coverage * 100.0, planar.coverage * 100.0);
}

#[test]
fn face_sets_stay_apart_and_each_object_gets_an_island_at_least() {
    // A creature with two face sets (left and right): no island holds both.
    let mut m = creature();
    let ids: Vec<u16> = m.tris.iter().map(|t| if (m.pos[t[0] as usize] + m.pos[t[1] as usize] + m.pos[t[2] as usize]).x > 0.0 { 1 } else { 2 }).collect();
    let n = m.pos.len();
    m.sets.install(ids, &m.tris, &m.adj, n);
    let built = run(&scene_of(&m, "Creature"), &options(10));
    assert_sound("sets", &built, 2048);
    let low = &built.parts[0];
    let chart = charts_of(&low.low.tris, &low.uv);
    let mut sets_of: std::collections::HashMap<usize, std::collections::HashSet<u16>> = std::collections::HashMap::new();
    for (t, &c) in chart.iter().enumerate() {
        sets_of.entry(c).or_default().insert(low.low.sets[t]);
    }
    assert!(sets_of.values().all(|s| s.len() == 1), "an island crosses a face set border");
    assert!(built.charts >= 8, "{} charts", built.charts);
    // A small object beside a big one is an island of its own, not a share of the ten.
    let mut scene = scene_of(&creature(), "Body");
    let mut eye = SculptMesh::icosphere(2, 0.1);
    let moved: Vec<Vec3> = eye.pos.iter().map(|p| *p + Vec3::new(0.3, 1.2, 1.2)).collect();
    eye.set_positions(moved);
    scene.more = vec![scene_of(&eye, "Eye")];
    let built = run(&scene, &Options { min_tris: 100, ..options(10) });
    assert_eq!(built.parts.len(), 2);
    assert!((9..=14).contains(&built.charts), "{} charts", built.charts);
}

#[test]
fn chosen_edges_stay_seams_with_islands() {
    use crate::rebake::Seams;
    use std::collections::HashSet;
    // A flat strip of squares: one island, until an edge across the middle is chosen.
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
    let one = crate::uvislands::unwrap_islands(&pos, &tris, 512, &Seams::default(), 1, &ctl).unwrap();
    assert_eq!(one.charts, 1);
    assert_eq!(flipped(&one.uv), 0);
    let edges: HashSet<(u32, u32)> = [(3, 3 + n + 1)].into_iter().collect();
    let two = crate::uvislands::unwrap_islands(&pos, &tris, 512, &Seams { sets: &[], edges: Some(&edges) }, 1, &ctl).unwrap();
    assert_eq!(two.charts, 2);
    assert_eq!(flipped(&two.uv), 0);
    // Nothing is shared across the cut: the triangles each side of it keep no corner in common in the picture.
    let corner = |t: usize, v: u32| two.uv[t * 3 + tris[t].iter().position(|&p| p == v).unwrap()];
    assert_ne!(corner(4, 3), corner(6, 3));
}

#[test]
#[ignore]
fn timing_the_islands_on_a_big_low() {
    let say = |_: f32| {};
    let cancel = AtomicBool::new(false);
    let ctl = Ctl { say: &say, cancel: &cancel };
    for (name, mesh) in [("ball 80k", SculptMesh::icosphere(6, 10.0)), ("creature", big_creature())] {
        for target in [10usize, 60] {
            let start = std::time::Instant::now();
            let got = crate::uvislands::unwrap_islands(&mesh.pos, &mesh.tris, 4096, &crate::rebake::Seams::default(), target, &ctl).unwrap();
            println!("{name}: {} triangles, target {target}: {} charts, {:.1}% of the map, stretch worst {:.2} mean {:.2}, {} flipped, {:?}", mesh.tris.len(), got.charts, got.coverage * 100.0, got.worst, got.mean, flipped(&got.uv), start.elapsed());
        }
    }
}

fn big_creature() -> SculptMesh {
    let mut balls = [Ball::ball(Vec3::ZERO, 0.5); crate::blobs::MAX_BALLS];
    balls[0] = Ball::ball(Vec3::ZERO, 1.0);
    balls[1] = Ball::ball(Vec3::new(0.0, 1.1, 0.35), 0.75);
    balls[2] = Ball::ball(Vec3::new(-0.5, 1.8, 0.2), 0.28);
    let (pos, tris) = Blobs { balls, count: 3, picked: 0, blend: 0.3 }.mesh(200);
    SculptMesh::new(pos, tris)
}

#[test]
fn a_recipes_bake_can_say_how_many_islands() {
    use crate::recipe::{Recipe, Step};
    let islands = |extra: &str| match &Recipe::parse(&format!(r#"[ {{ "step": "bake", "path": "out/x"{extra} }} ]"#)).unwrap().steps[0] {
        Step::Bake(b) => b.islands,
        _ => panic!("not a bake"),
    };
    assert_eq!(islands(""), None);
    assert_eq!(islands(r#", "islands": 12"#), Some(12));
    assert_eq!(islands(r#", "islands": 0"#), Some(0));
    assert!(Recipe::parse(r#"[ { "step": "bake", "path": "out/x", "islands": 5000 } ]"#).unwrap_err().contains("islands"));
}

/// The islands of a bare triangle mesh, with no face sets or seam lines: (islands, worst stretch, triangles flipped, overlapping texels).
fn unwrap_bare(pos: &[Vec3], tris: &[[u32; 3]], islands: usize) -> (usize, f32, usize, usize) {
    let (cancel, say) = (AtomicBool::new(false), |_: f32| {});
    let got = crate::uvislands::unwrap_islands(pos, tris, 1024, &crate::rebake::Seams::default(), islands, &Ctl { say: &say, cancel: &cancel }).unwrap();
    (got.charts, got.worst, flipped(&got.uv), overlapping(&got.uv, 1024))
}

/// A cone with its tip at the top, `rings` rings of `around` points down to a base circle of radius 1, `slope` the sine of its half angle (a flat disk is 1).
fn cone(rings: usize, around: usize, slope: f32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let height = (1.0 - slope * slope).sqrt() / slope;
    let mut pos = vec![Vec3::new(0.0, height, 0.0)];
    for r in 1..=rings {
        let f = r as f32 / rings as f32;
        pos.extend((0..around).map(|i| {
            let a = i as f32 / around as f32 * std::f32::consts::TAU;
            Vec3::new(a.cos() * f, height * (1.0 - f), a.sin() * f)
        }));
    }
    let at = |r: usize, i: usize| 1 + (r - 1) * around + i % around;
    let mut tris: Vec<[u32; 3]> = (0..around).map(|i| [0, at(1, i + 1) as u32, at(1, i) as u32]).collect();
    for r in 1..rings {
        for i in 0..around {
            tris.push([at(r, i) as u32, at(r, i + 1) as u32, at(r + 1, i) as u32]);
            tris.push([at(r, i + 1) as u32, at(r + 1, i + 1) as u32, at(r + 1, i) as u32]);
        }
    }
    (pos, tris)
}

#[test]
fn a_cone_is_slit_open_and_lies_flat_in_one_island() {
    // The surface of a cone has all its curve in the tip, so a slit from the tip to the rim opens it into a sector with no stretch; before, the tip was spread
    // over every triangle and the cone cut into wedges.
    for slope in [0.3f32, 0.45, 0.6] {
        let (pos, tris) = cone(6, 24, slope);
        let (charts, worst, flips, overlaps) = unwrap_bare(&pos, &tris, 1);
        assert_eq!((charts, flips, overlaps), (1, 0, 0), "slope {slope}: {charts} islands, {flips} flipped, {overlaps} overlapping texels");
        assert!(worst < 1.7, "slope {slope}: stretch {worst:.2}");
    }
}

/// A flat square grid of `n` by `n` squares with the middle `hole` by `hole` squares left out: a ring that no disk covers.
fn square_ring(n: usize, hole: usize) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let pos: Vec<Vec3> = (0..=n).flat_map(|y| (0..=n).map(move |x| Vec3::new(x as f32, y as f32, 0.0))).collect();
    let at = |x: usize, y: usize| (y * (n + 1) + x) as u32;
    let mut tris = Vec::new();
    for y in 0..n {
        for x in 0..n {
            if (n - hole) / 2 <= x && x < (n + hole) / 2 && (n - hole) / 2 <= y && y < (n + hole) / 2 {
                continue;
            }
            tris.push([at(x, y), at(x + 1, y + 1), at(x + 1, y)]);
            tris.push([at(x, y), at(x, y + 1), at(x + 1, y + 1)]);
        }
    }
    (pos, tris)
}

#[test]
fn a_ring_is_slit_from_its_hole_to_its_rim_and_stays_one_island() {
    // Flat, so one slit lays it out with no stretch; before, a ring was halved into two bent strips.
    let (pos, tris) = square_ring(16, 6);
    let (charts, worst, flips, overlaps) = unwrap_bare(&pos, &tris, 1);
    assert_eq!((charts, flips, overlaps), (1, 0, 0), "{charts} islands, {flips} flipped, {overlaps} overlapping texels");
    assert!(worst < 1.1, "stretch {worst:.2}");
}

/// The creature with the features the lids and the fur make: two sharp conical sockets in the face and five cones standing on the head, pulled out of the clay
/// along its normals.
fn featured() -> SculptMesh {
    let mut m = creature();
    let n = crate::rebake::vertex_normals(&m.pos, &m.tris);
    let head = Vec3::new(0.0, 1.1, 0.35);
    let on_head = |d: Vec3| {
        let q = head + d.normalize() * 0.75;
        m.pos.iter().copied().min_by(|a, b| a.distance(q).total_cmp(&b.distance(q))).unwrap()
    };
    let mut features = vec![(on_head(Vec3::new(0.5, 0.35, 1.0)), 0.3, -0.5), (on_head(Vec3::new(-0.5, 0.35, 1.0)), 0.3, -0.5)];
    for d in [Vec3::new(0.0, 1.0, 0.3), Vec3::new(0.5, 0.9, 0.0), Vec3::new(-0.5, 0.9, 0.0), Vec3::new(0.3, 0.8, 0.6), Vec3::new(-0.3, 0.8, 0.6)] {
        features.push((on_head(d), 0.18, 0.7));
    }
    // A thin raised lip round each socket, as a lid has.
    let lip = |p: Vec3| features[..2].iter().map(|(c, r, _)| 0.12 * (1.0 - (p.distance(*c) - r).abs() / 0.04).max(0.0)).sum::<f32>();
    let pos: Vec<Vec3> = m.pos.iter().zip(&n).map(|(p, n)| *p + *n * (lip(*p) + features.iter().map(|(c, r, h)| h * (1.0 - p.distance(*c) / r).max(0.0)).sum::<f32>())).collect();
    m.set_positions(pos);
    m
}

#[test]
fn sharp_sockets_and_cones_come_out_sound_in_a_few_islands() {
    // Two sockets with a lip and five cones: each cone is one island (slit open), not wedges, so a creature with fur and lids stays in the tens. Stretch stayed
    // above the bound here before (4.1: a lone triangle of a chart was judged against the smoothed surface it was not laid out on).
    let scene = scene_of(&featured(), "Featured");
    let built = run(&scene, &options(10));
    assert_sound("featured", &built, 2048);
    let low = &built.parts[0];
    let n = charts_of(&low.low.tris, &low.uv).into_iter().collect::<std::collections::HashSet<_>>().len();
    assert!(n <= 32, "{n} islands");
    assert!(built.coverage > 0.5, "{:.0}% of the map", built.coverage * 100.0);
}
