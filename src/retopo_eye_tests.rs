//! Task 166: the quad retopology of an eye (sclera, iris and pupil as face sets 1, 2 and 3) keeps each set's border as one smooth loop of edges.
//! Built with the same code the app's Eye shape uses, at about the 15 thousand triangles the clay of one has, and remade as 2000 quads with the defaults.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicBool;

use glam::Vec3;

use crate::primitives::{Kind, Settings};
use crate::remesh::Ctl;
use crate::retopo::{quadrangulate, Input, Options, Quadded};

/// The eye the app makes (the shape's own mesh, face sets and all), with the detail that gives about `want` triangles.
fn eye(shape: &Settings, want: usize) -> (Vec<Vec3>, Vec<[u32; 3]>, Vec<u16>) {
    let mut best: Option<(usize, crate::mesh::SculptMesh)> = None;
    for detail in 20..140 {
        let mesh = Settings { detail, ..*shape }.build();
        let gap = mesh.tris.len().abs_diff(want);
        if best.as_ref().is_none_or(|(g, _)| gap < *g) {
            best = Some((gap, mesh));
        }
    }
    let mesh = best.unwrap().1;
    (mesh.pos.clone(), mesh.tris.to_vec(), mesh.sets.ids().to_vec())
}

fn retopo(pos: &[Vec3], tris: &[[u32; 3]], sets: &[u16], opts: &Options) -> (Quadded, f64) {
    let cancel = AtomicBool::new(false);
    let t = std::time::Instant::now();
    let out = quadrangulate(&Input { pos, tris, mask: &[], hidden: &[], sets }, opts, &Ctl { say: &|_| {}, cancel: &cancel }).unwrap();
    (out, t.elapsed().as_secs_f64())
}

fn on_segment(p: Vec3, a: Vec3, b: Vec3) -> Vec3 {
    let ab = b - a;
    let t = if ab.length_squared() > 0.0 { ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
    a + ab * t
}

/// The edges with a different set each side, as (a, b, lower set, higher set).
fn borders(tris: &[[u32; 3]], sets: &[u16]) -> Vec<(u32, u32, u16, u16)> {
    let mut by: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (t, tri) in tris.iter().enumerate() {
        for k in 0..3 {
            by.entry((tri[k].min(tri[(k + 1) % 3]), tri[k].max(tri[(k + 1) % 3]))).or_default().push(t);
        }
    }
    let mut out: Vec<(u32, u32, u16, u16)> = by.into_iter().filter(|(_, ts)| ts.len() == 2 && sets[ts[0]] != sets[ts[1]]).map(|((a, b), ts)| (a, b, sets[ts[0]].min(sets[ts[1]]), sets[ts[0]].max(sets[ts[1]]))).collect();
    out.sort_unstable();
    out
}

fn find(p: &mut HashMap<u32, u32>, a: u32) -> u32 {
    let q = *p.entry(a).or_insert(a);
    if q == a {
        a
    } else {
        let r = find(p, q);
        p.insert(a, r);
        r
    }
}

type Loop = ((u16, u16), Vec<(u32, u32)>, bool);

/// A border's edges grouped into loops that are joined end to end: the pair of sets they part, the edges, and whether every point has two.
fn loops(border: &[(u32, u32, u16, u16)]) -> Vec<Loop> {
    let mut parent: HashMap<u32, u32> = HashMap::new();
    let mut degree: HashMap<u32, usize> = HashMap::new();
    for &(a, b, _, _) in border {
        let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
        parent.insert(ra, rb);
        *degree.entry(a).or_default() += 1;
        *degree.entry(b).or_default() += 1;
    }
    let mut by: HashMap<u32, Loop> = HashMap::new();
    for &(a, b, s, u) in border {
        let r = find(&mut parent, a);
        let e = by.entry(r).or_insert(((s, u), Vec::new(), true));
        e.1.push((a, b));
        e.2 &= degree[&a] == 2 && degree[&b] == 2;
    }
    let mut out: Vec<Loop> = by.into_values().collect();
    out.sort_by_key(|l| (l.0, l.1.len()));
    out
}

struct Numbers {
    /// Per loop: the sets it parts, its edges, whether it is closed, and how far its points are from the model's own border between those sets and
    /// from the circle the shape drew (the iris's or the pupil's angle), the farthest and the mean in edge lengths, and its length over the circle's.
    loops: Vec<Round>,
    touching: usize,
    /// Quads with a half in one set and a half in another.
    straddling: usize,
    share: f32,
    secs: f64,
    quads: usize,
}

struct Round {
    pair: (u16, u16),
    edges: usize,
    closed: bool,
    old: (f32, f32),
    circle: (f32, f32),
    length: f32,
}

/// The angle from the eye's front of the iris's border and of the pupil's, in the shape's own numbers.
fn ring_angle(s: &Settings, pair: (u16, u16)) -> f32 {
    (if pair == (2, 3) { s.pupil } else { s.iris }).to_radians()
}

fn measure(shape: &Settings, pos: &[Vec3], tris: &[[u32; 3]], sets: &[u16], o: &Quadded, secs: f64) -> Numbers {
    let old = borders(tris, sets);
    let new = borders(&o.tris, &o.sets);
    let mut out = Vec::new();
    for (pair, edges, closed) in loops(&new) {
        let segs: Vec<(Vec3, Vec3)> = old.iter().filter(|e| (e.2, e.3) == pair).map(|e| (pos[e.0 as usize], pos[e.1 as usize])).collect();
        let pts: HashSet<u32> = edges.iter().flat_map(|e| [e.0, e.1]).collect();
        let d: Vec<f32> = pts.iter().map(|&v| { let p = o.pos[v as usize]; segs.iter().map(|&(a, b)| (on_segment(p, a, b) - p).length()).fold(f32::MAX, f32::min) / o.stats.edge }).collect();
        let ring = ring_angle(shape, pair);
        let c: Vec<f32> = pts.iter().map(|&v| { let p = o.pos[v as usize]; ((p.z / p.length()).clamp(-1.0, 1.0).acos() - ring).abs() * p.length() / o.stats.edge }).collect();
        let oc: Vec<f32> = segs.iter().map(|&(a, _)| ((a.z / a.length()).clamp(-1.0, 1.0).acos() - ring).abs() * a.length() / o.stats.edge).collect();
        println!("  the model's own border {:?}: {} edges, off the circle {:.3} farthest {:.3} mean (new edge lengths)", pair, segs.len(), oc.iter().cloned().fold(0.0, f32::max), oc.iter().sum::<f32>() / oc.len() as f32);
        let length: f32 = edges.iter().map(|e| (o.pos[e.0 as usize] - o.pos[e.1 as usize]).length()).sum();
        let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len() as f32;
        out.push(Round { pair, edges: edges.len(), closed, old: (d.iter().cloned().fold(0.0, f32::max), mean(&d)), circle: (c.iter().cloned().fold(0.0, f32::max), mean(&c)), length: length / (std::f32::consts::TAU * ring.sin() * pts.iter().map(|&v| o.pos[v as usize].length()).sum::<f32>() * (1.0 / pts.len() as f32)) });
    }
    // A point that a pupil triangle and a sclera triangle share.
    let mut sets_at: HashMap<u32, HashSet<u16>> = HashMap::new();
    for (t, tri) in o.tris.iter().enumerate() {
        for &v in tri {
            sets_at.entry(v).or_default().insert(o.sets[t]);
        }
    }
    let touching = sets_at.values().filter(|s| s.contains(&3) && s.contains(&1)).count();
    let straddling = o.pair.iter().enumerate().filter(|&(t, &u)| u != crate::retopo::UNPAIRED && o.sets[t] != o.sets[u as usize]).count();
    Numbers { loops: out, touching, straddling, share: o.quad_share(), secs, quads: o.stats.quads }
}

fn show(name: &str, n: &Numbers) {
    println!("{name}: {} quads, {:.1}% of faces quads, {:.2} s, points shared by sets 3 and 1: {}", n.quads, n.share * 100.0, n.secs, n.touching);
    for r in &n.loops {
        println!("  border {:?}: {} edges, closed {}, off the model's border {:.3} farthest {:.3} mean, off the circle {:.3} farthest {:.3} mean (edge lengths), {:.2} of the circle's length", r.pair, r.edges, r.closed, r.old.0, r.old.1, r.circle.0, r.circle.1, r.length);
    }
}

/// The eye made clay the way the app does: the shape's mesh remeshed (Remesh) at a voxel size for about `want` triangles, its face sets carried across.
fn clay(shape: &Settings, want: usize) -> (Vec<Vec3>, Vec<[u32; 3]>, Vec<u16>) {
    let mesh = shape.build();
    let size = crate::remesh::size_for(crate::remesh::area_estimate(&mesh.pos, &mesh.tris), want);
    let cancel = AtomicBool::new(false);
    let out = crate::remesh::remesh(&mesh.pos, &mesh.tris, &mesh.adj, size, &Ctl { say: &|_| {}, cancel: &cancel }).unwrap();
    let sets = crate::faceset::carry_remesh(mesh.sets.ids(), &out.tris, &out.source);
    (out.pos, out.tris, sets)
}

/// What every eye's result has: two closed loops (the iris's and the pupil's) on the old borders, the pupil's of eight edges or more, and no pupil triangle touching the sclera.
fn check(name: &str, shape: &Settings, pos: &[Vec3], tris: &[[u32; 3]], sets: &[u16]) -> Numbers {
    let (o, secs) = retopo(pos, tris, sets, &Options { target: 2000, ..Default::default() });
    let n = measure(shape, pos, tris, sets, &o, secs);
    println!("{name} of {} triangles", tris.len());
    show("  result", &n);
    assert_eq!(n.loops.len(), 2, "{name}: the borders are not two loops (one round the iris, one round the pupil)");
    for r in &n.loops {
        assert!(r.closed, "{name}: the border {:?} has loose ends or forks", r.pair);
        assert!(r.old.0 < 0.3, "{name}: the border {:?} strays {} of an edge from the model's", r.pair, r.old.0);
        assert!(r.circle.0 < 0.3, "{name}: the border {:?} strays {} of an edge from its circle", r.pair, r.circle.0);
        // Smooth: a loop of about one lattice step an edge, not a zigzag (which is a good deal longer than the circle).
        assert!(r.length < 1.12, "{name}: the border {:?} is {:.2} times as long as its circle", r.pair, r.length);
    }
    let pupil = n.loops.iter().find(|l| l.pair == (2, 3)).expect("a pupil border");
    assert!(pupil.edges >= 8, "{name}: the pupil border is {} edges", pupil.edges);
    assert_eq!(n.touching, 0, "{name}: a pupil triangle touches the sclera");
    assert_eq!(n.straddling, 0, "{name}: a quad has a half in each of two sets");
    assert!(n.share > 0.9, "{name}: only {:.0}% quads", n.share * 100.0);
    n
}


#[test]
fn an_eyes_face_set_borders_stay_smooth_loops_and_the_pupil_is_followed() {
    let shape = Settings::starting(Kind::Eye);
    let (pos, tris, sets) = eye(&shape, 15000);
    check("shape", &shape, &pos, &tris, &sets);
}

#[test]
fn the_borders_of_an_eye_made_clay_are_smooth_too() {
    // The shape remeshed to about 15 thousand triangles (what the app's clay of it is) and to twice as many: the model's own borders step by a voxel or two.
    let shape = Settings::starting(Kind::Eye);
    for want in [15000usize, 30000] {
        let (pos, tris, sets) = clay(&shape, want);
        let n = check("clay", &shape, &pos, &tris, &sets);
        // About a lattice step to the edge: 3.6 and 1.2 of length for an edge of 0.079.
        let iris = n.loops.iter().find(|l| l.pair == (1, 2)).expect("an iris border");
        assert!(iris.edges >= 40 && iris.edges <= 56, "the iris border is {} edges", iris.edges);
    }
}

#[test]
fn a_small_pupil_still_gets_a_ring_of_eight_edges() {
    for pupil in [8.0f32, 5.0, 3.0] {
        let shape = Settings { pupil, ..Settings::starting(Kind::Eye) };
        let (pos, tris, sets) = eye(&shape, 15000);
        check(&format!("pupil of {pupil} degrees"), &shape, &pos, &tris, &sets);
        // A pupil of 3 degrees is a few voxels across at 15 thousand triangles: remeshed, it has little left to follow.
        if pupil >= 5.0 {
            let (pos, tris, sets) = clay(&shape, 15000);
            check(&format!("clay with a pupil of {pupil} degrees"), &shape, &pos, &tris, &sets);
        }
    }
}
