//! Hollowing a model to a wall thickness, and the drain holes that let the resin out of it. No window, no card.
//!
//! Like a voxel remesh (`remesh.rs`) it works on a grid of samples a voxel apart, but it asks a different question: not "where is the
//! surface" but "where is it more than the wall's thickness from the surface, inside". Each sample inside the model (told by counting the
//! surface crossed along a line of samples, so it needs a closed model) has the exact distance to the nearest triangle from the tree of
//! boxes (`bvh.rs`), and that less the wall is the field. A sample deeper than the reach of that question is simply deep. The cavity is the
//! surface where the field is zero, found by surface nets (one point in each cell the surface goes through, one quad across each lattice
//! edge it crosses), and each of its points is then moved to be exactly the wall's thickness from the nearest point of the outside, so the
//! wall is the thickness asked for and not what a grid happens to give. The cavity's triangles face into the cavity.
//!
//! Drain holes are small prisms from outside the surface through the wall into the cavity, taken out of the result by the exact subtract of
//! `boolean.rs`.

use glam::{IVec3, Vec3};
use rayon::prelude::*;

use crate::boolean::{self, Op};
use crate::bvh::Bvh;
use crate::cutparts::{Input, Part};
use crate::printkey::{prism, profile, Shape};
use crate::remesh::{Ctl, Stop};

/// The most samples the grid may hold; the voxel grows to keep to it.
const MAX_NODES: usize = 24_000_000;

/// A drain hole: where it starts on the surface, and the way the surface faces there (out).
#[derive(Clone, Copy, Debug)]
pub struct Drain {
    pub at: Vec3,
    pub normal: Vec3,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub wall: f32,
    /// The voxel's size; none picks a third of the wall.
    pub voxel: Option<f32>,
    pub holes: Vec<Drain>,
    pub hole_radius: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Report {
    pub voxel: f32,
    pub nodes: usize,
    pub cavity_tris: usize,
    /// Separate cavities (a model with a thin neck can have more than one).
    pub cavities: usize,
    pub holes: usize,
    /// Milliseconds in the field, the surface and the holes.
    pub field_ms: f32,
    pub surface_ms: f32,
    pub holes_ms: f32,
}

fn fail<T>(s: &str) -> Result<T, Stop> {
    Err(Stop::Failed(s.to_string()))
}

/// The model hollowed. `pos` and `tris` have to be closed.
pub fn hollow(input: &Input, o: &Options, ctl: &Ctl) -> Result<(Part, Report), Stop> {
    if !(o.wall > 0.0) {
        return fail("the wall has to be thicker than nothing");
    }
    // The empty slots dynamic topology leaves are not part of the model.
    let mut tris: Vec<[u32; 3]> = input.tris.iter().copied().filter(|t| !crate::mesh::is_blank(*t)).collect();
    let pos = input.pos;
    if tris.len() < 4 {
        return fail("there's too little of the model to hollow");
    }
    let report = crate::printcheck::check(pos, &tris, &crate::printcheck::Settings { thin: 0.0, reach: 0.0, crossings: false, walls: false }, &|_| {}, &|| false);
    if let Some(r) = report {
        if !r.open.is_empty() || !r.nonmanifold.is_empty() {
            return fail(&format!("the model has to be closed to be hollowed, and it has {} open edges and {} non-manifold ones (the print check lists them)", r.open.len(), r.nonmanifold.len()));
        }
    }
    let volume: f64 = tris.iter().map(|t| pos[t[0] as usize].as_dvec3().dot(pos[t[1] as usize].as_dvec3().cross(pos[t[2] as usize].as_dvec3())) / 6.0).sum();
    if volume < 0.0 {
        for t in &mut tris {
            t.swap(1, 2);
        }
    }
    let bvh = Bvh::build(pos, &tris);
    let (lo, hi) = bvh.bounds();
    let size = hi - lo;
    let mut h = o.voxel.unwrap_or(o.wall / 3.0).max(1e-6);
    let need = ((size.x / h + 5.0) * (size.y / h + 5.0) * (size.z / h + 5.0)) as f64;
    if need > MAX_NODES as f64 {
        h *= (need / MAX_NODES as f64).cbrt() as f32;
    }
    if o.wall < h * 1.2 {
        return fail("the wall is thinner than the model's voxels allow: the model is too big for this wall in one go");
    }
    let started = std::time::Instant::now();
    let origin = lo - Vec3::splat(h * 2.0);
    let dims = ((hi - lo) / h).ceil().as_ivec3() + IVec3::splat(5);
    let (nx, ny, nz) = (dims.x as usize, dims.y as usize, dims.z as usize);
    let node = |i: usize, j: usize, k: usize| origin + Vec3::new(i as f32, j as f32, k as f32) * h;
    (ctl.say)(0.05);

    // Inside or out: along each line of samples in x, the surface crossed before a sample, odd is in. The lines are nudged off the grid so none
    // runs along an edge of the mesh.
    let jitter = Vec3::new(0.0, 0.0137 * h, 0.0291 * h);
    let columns: Vec<Vec<f32>> = (0..ny * nz)
        .into_par_iter()
        .map(|c| {
            let (j, k) = (c % ny, c / ny);
            let p = node(0, j, k) + jitter;
            let mut o2 = Vec3::new(origin.x - h, p.y, p.z);
            let mut hits = Vec::new();
            while let Some(hit) = bvh.ray(o2, Vec3::X, f32::MAX, |_| false) {
                let x = o2.x + hit.t;
                hits.push(x);
                o2.x = x + 1e-4 * h;
                if hits.len() > 10_000 {
                    break;
                }
            }
            hits
        })
        .collect();
    if ctl.cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(Stop::Cancelled);
    }
    (ctl.say)(0.15);
    // The field: how far inside, less the wall (negative in the wall and outside, positive in the cavity).
    let reach = o.wall + 2.0 * h;
    let mut field = vec![-1.0f32; nx * ny * nz];
    field.par_chunks_mut(nx).enumerate().for_each(|(row, out)| {
        let (j, k) = (row % ny, row / ny);
        let xs = &columns[k * ny + j];
        let mut crossed = 0;
        for (i, f) in out.iter_mut().enumerate() {
            let x = origin.x + i as f32 * h;
            while crossed < xs.len() && xs[crossed] < x {
                crossed += 1;
            }
            if crossed % 2 == 1 {
                let p = node(i, j, k);
                *f = match bvh.nearest(p, reach, |_| false) {
                    Some(n) => n.dist2.sqrt() - o.wall,
                    None => 2.0 * h,
                };
            }
        }
    });
    drop(columns);
    if ctl.cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(Stop::Cancelled);
    }
    let field_ms = started.elapsed().as_secs_f32() * 1000.0;
    (ctl.say)(0.5);

    // The cavity's surface.
    let t1 = std::time::Instant::now();
    let (mut cpos, ctris) = surface_nets(&field, [nx, ny, nz], origin, h);
    if ctris.is_empty() {
        return fail("the walls leave no room for a cavity: the model is thinner than twice the wall everywhere");
    }
    // Each point exactly one wall from the outside.
    cpos.par_iter_mut().for_each(|p| {
        if let Some(n) = bvh.nearest(*p, o.wall * 3.0 + 3.0 * h, |_| false) {
            let d = n.dist2.sqrt();
            if d > 1e-9 {
                *p = n.point + (*p - n.point) / d * o.wall;
            }
        }
    });
    drop(field);
    let cavities = components(cpos.len(), &ctris);
    let surface_ms = t1.elapsed().as_secs_f32() * 1000.0;
    (ctl.say)(0.8);

    let base = pos.len() as u32;
    let mut out_pos = pos.to_vec();
    out_pos.extend(cpos);
    let mut out_tris = tris.clone();
    out_tris.extend(ctris.iter().map(|t| t.map(|v| v + base)));
    let mut part = Part { pos: out_pos, tris: out_tris, mask: Vec::new(), hidden: Vec::new(), sets: Vec::new() };
    if !input.mask.is_empty() {
        part.mask = input.mask.to_vec();
        part.mask.resize(part.pos.len(), 0.0);
    }
    let cavity_tris = ctris.len();
    let mut report = Report { voxel: h, nodes: nx * ny * nz, cavity_tris, cavities, field_ms, surface_ms, ..Report::default() };

    // The drain holes.
    if !o.holes.is_empty() {
        let t2 = std::time::Instant::now();
        let outline = profile(Shape::Round, o.hole_radius);
        let mut cut: Vec<(Vec<Vec3>, Vec<[u32; 3]>)> = Vec::new();
        for d in &o.holes {
            let Some(n) = d.normal.try_normalize() else { continue };
            let axis = -n;
            let u = axis.any_orthonormal_vector();
            let v = axis.cross(u);
            // From outside the surface, in through the wall and a good way into the cavity.
            cut.push(prism(&outline, d.at, axis, u, v, -o.hole_radius * 2.0, o.wall * 2.0 + o.hole_radius * 2.0));
        }
        if !cut.is_empty() {
            let (mut cpos, mut ctris) = (Vec::new(), Vec::new());
            for (p, t) in &cut {
                let b = cpos.len() as u32;
                cpos.extend_from_slice(p);
                ctris.extend(t.iter().map(|t| t.map(|v| v + b)));
            }
            let a = Input { pos: &part.pos, tris: &part.tris, mask: &part.mask, hidden: &[], sets: &[] };
            let b = Input { pos: &cpos, tris: &ctris, mask: &[], hidden: &[], sets: &[] };
            let out = boolean::run(&a, &b, &boolean::Options { op: Op::Subtract, seam_set: 0 }, &Ctl { say: &|f| (ctl.say)(0.8 + f * 0.19), cancel: ctl.cancel })?;
            part = out.part;
            report.holes = cut.len();
        }
        report.holes_ms = t2.elapsed().as_secs_f32() * 1000.0;
    }
    (ctl.say)(1.0);
    Ok((part, report))
}

/// How many separate pieces the triangles make.
fn components(n: usize, tris: &[[u32; 3]]) -> usize {
    let mut parent: Vec<u32> = (0..n as u32).collect();
    fn find(p: &mut [u32], mut i: u32) -> u32 {
        while p[i as usize] != i {
            p[i as usize] = p[p[i as usize] as usize];
            i = p[i as usize];
        }
        i
    }
    for t in tris {
        for k in 0..3 {
            let (x, y) = (find(&mut parent, t[k]), find(&mut parent, t[(k + 1) % 3]));
            if x != y {
                parent[x as usize] = y;
            }
        }
    }
    let used: std::collections::HashSet<u32> = tris.iter().flatten().copied().collect();
    let roots: std::collections::HashSet<u32> = used.iter().map(|&v| find(&mut parent, v)).collect();
    roots.len()
}

/// The surface where `field` crosses zero (above it is the inside of the cavity), as points and triangles whose normals point towards the
/// higher side. `dims` are the samples along each axis, the first at `origin`, `h` apart.
pub fn surface_nets(field: &[f32], dims: [usize; 3], origin: Vec3, h: f32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let [nx, ny, nz] = dims;
    let at = |i: usize, j: usize, k: usize| field[(k * ny + j) * nx + i];
    let (cx, cy, cz) = (nx - 1, ny - 1, nz - 1);
    let cell = |i: usize, j: usize, k: usize| (k * cy + j) * cx + i;
    let mut index = vec![u32::MAX; cx * cy * cz];
    let mut pos: Vec<Vec3> = Vec::new();
    const CORNERS: [[usize; 3]; 8] = [[0, 0, 0], [1, 0, 0], [0, 1, 0], [1, 1, 0], [0, 0, 1], [1, 0, 1], [0, 1, 1], [1, 1, 1]];
    const EDGES: [[usize; 2]; 12] = [[0, 1], [2, 3], [4, 5], [6, 7], [0, 2], [1, 3], [4, 6], [5, 7], [0, 4], [1, 5], [2, 6], [3, 7]];
    for k in 0..cz {
        for j in 0..cy {
            for i in 0..cx {
                let f: [f32; 8] = std::array::from_fn(|c| at(i + CORNERS[c][0], j + CORNERS[c][1], k + CORNERS[c][2]));
                let high = f.iter().filter(|&&x| x > 0.0).count();
                if high == 0 || high == 8 {
                    continue;
                }
                let (mut sum, mut n) = (Vec3::ZERO, 0.0);
                for e in EDGES {
                    let (a, b) = (f[e[0]], f[e[1]]);
                    if (a > 0.0) != (b > 0.0) {
                        let t = (a / (a - b)).clamp(0.0, 1.0);
                        let pa = Vec3::new(CORNERS[e[0]][0] as f32, CORNERS[e[0]][1] as f32, CORNERS[e[0]][2] as f32);
                        let pb = Vec3::new(CORNERS[e[1]][0] as f32, CORNERS[e[1]][1] as f32, CORNERS[e[1]][2] as f32);
                        sum += pa + (pb - pa) * t;
                        n += 1.0;
                    }
                }
                index[cell(i, j, k)] = pos.len() as u32;
                pos.push(origin + (Vec3::new(i as f32, j as f32, k as f32) + sum / n) * h);
            }
        }
    }
    let mut tris = Vec::new();
    // One quad across each lattice edge where the field changes sign, from the four cells round it; going round the edge's axis the way that
    // gives a normal along it (towards the higher end).
    for k in 0..nz {
        for j in 0..ny {
            for i in 0..nx {
                let here = at(i, j, k) > 0.0;
                for axis in 0..3 {
                    let step = [(i + 1, j, k), (i, j + 1, k), (i, j, k + 1)][axis];
                    if step.0 >= nx || step.1 >= ny || step.2 >= nz {
                        continue;
                    }
                    let there = at(step.0, step.1, step.2) > 0.0;
                    if here == there {
                        continue;
                    }
                    // The four cells share the edge: this node's cell and the three before it in the other two axes.
                    let (b, c) = ((axis + 1) % 3, (axis + 2) % 3);
                    let p = [i, j, k];
                    if p[b] == 0 || p[c] == 0 || p[axis] >= [cx, cy, cz][axis] {
                        continue;
                    }
                    let at_cell = |db: usize, dc: usize| {
                        let mut q = p;
                        q[b] -= 1 - db;
                        q[c] -= 1 - dc;
                        if q[0] >= cx || q[1] >= cy || q[2] >= cz { u32::MAX } else { index[cell(q[0], q[1], q[2])] }
                    };
                    let quad = [at_cell(0, 0), at_cell(1, 0), at_cell(1, 1), at_cell(0, 1)];
                    if quad.contains(&u32::MAX) {
                        continue;
                    }
                    // Counter-clockwise about the axis points the quad's normal along +axis; the normal wants to go from the low end to the high.
                    let q = if here { [quad[0], quad[3], quad[2], quad[1]] } else { quad };
                    tris.push([q[0], q[1], q[2]]);
                    tris.push([q[0], q[2], q[3]]);
                }
            }
        }
    }
    (pos, tris)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn ball(level: u32, r: f32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let m = crate::mesh::SculptMesh::icosphere(level, r);
        (m.pos.clone(), m.tris.to_vec())
    }

    fn volume(pos: &[Vec3], tris: &[[u32; 3]]) -> f64 {
        tris.iter().map(|t| pos[t[0] as usize].as_dvec3().dot(pos[t[1] as usize].as_dvec3().cross(pos[t[2] as usize].as_dvec3())) / 6.0).sum()
    }

    fn run(pos: &[Vec3], tris: &[[u32; 3]], o: &Options) -> Result<(Part, Report), Stop> {
        let cancel = AtomicBool::new(false);
        hollow(&Input { pos, tris, mask: &[], hidden: &[], sets: &[] }, o, &Ctl { say: &|_| {}, cancel: &cancel })
    }

    #[test]
    fn a_ball_hollowed_to_two_has_a_cavity_with_the_volume_of_a_smaller_ball() {
        let (pos, tris) = ball(4, 30.0);
        let outer = volume(&pos, &tris);
        let (part, report) = run(&pos, &tris, &Options { wall: 2.0, voxel: None, holes: vec![], hole_radius: 1.5 }).unwrap();
        assert_eq!(report.cavities, 1);
        let v = volume(&part.pos, &part.tris);
        // What's left is the shell: the ball less a ball 2 smaller in radius (the triangles of a sphere hold a little under the real thing).
        let want = outer - outer * (28.0f64 / 30.0).powi(3);
        assert!((v - want).abs() < want * 0.04, "{v} against {want}");
        // Every point of the cavity is 2 from the outside, and the outside's thickness there is 2.
        let inner: Vec<Vec3> = part.pos[pos.len()..].to_vec();
        assert!(inner.iter().all(|p| (p.length() - 28.0).abs() < 0.2), "{:?}", inner.iter().map(|p| p.length()).fold((f32::MAX, f32::MIN), |(a, b), x| (a.min(x), b.max(x))));
        // Closed: each edge once each way.
        let mut dir = std::collections::HashMap::<(u32, u32), u32>::new();
        for t in &part.tris {
            for k in 0..3 {
                *dir.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
            }
        }
        assert!(dir.iter().all(|(&(a, b), &n)| n == 1 && dir.contains_key(&(b, a))));
    }

    #[test]
    fn the_wall_the_print_check_measures_is_the_wall_that_was_asked_for() {
        let (pos, tris) = ball(4, 30.0);
        let (part, _) = run(&pos, &tris, &Options { wall: 2.0, voxel: None, holes: vec![], hole_radius: 1.5 }).unwrap();
        let r = crate::printcheck::check(&part.pos, &part.tris, &crate::printcheck::Settings { thin: 3.0, reach: 6.0, crossings: true, walls: true }, &|_| {}, &|| false).unwrap();
        assert!(r.crossings.is_empty());
        let mut seen: Vec<f32> = r.thickness.iter().copied().filter(|t| t.is_finite()).collect();
        seen.sort_by(|a, b| a.total_cmp(b));
        let (lo, hi) = (seen[seen.len() / 100], seen[seen.len() * 99 / 100]);
        assert!(lo > 1.8 && hi < 2.3, "wall {lo} to {hi}");
    }

    #[test]
    fn drain_holes_open_the_cavity_to_the_outside() {
        let (pos, tris) = ball(4, 30.0);
        let holes = vec![Drain { at: Vec3::new(0.0, -30.0, 0.0), normal: -Vec3::Y }, Drain { at: Vec3::new(30.0, 0.0, 0.0), normal: Vec3::X }];
        let (plain, _) = run(&pos, &tris, &Options { wall: 2.0, voxel: None, holes: vec![], hole_radius: 1.5 }).unwrap();
        let (part, report) = run(&pos, &tris, &Options { wall: 2.0, voxel: None, holes, hole_radius: 1.5 }).unwrap();
        assert_eq!(report.holes, 2);
        // Each hole takes about pi r^2 times the wall out of the shell, and the part is still closed.
        let taken = volume(&plain.pos, &plain.tris) - volume(&part.pos, &part.tris);
        let one = std::f64::consts::PI * 1.5 * 1.5 * 2.0;
        assert!(taken > one * 1.2 && taken < one * 5.0, "{taken} against {one} each");
        let r = crate::printcheck::check(&part.pos, &part.tris, &crate::printcheck::Settings { thin: 0.0, reach: 0.0, crossings: false, walls: false }, &|_| {}, &|| false).unwrap();
        assert!(r.open.is_empty() && r.nonmanifold.is_empty());
        // The cavity and the outside are now one surface (a hole through the wall joins them), so there is a single part.
        assert_eq!(r.parts, 1);
    }

    #[test]
    fn a_wall_too_thick_for_the_model_says_so_and_an_open_model_is_refused() {
        let (pos, tris) = ball(3, 5.0);
        let e = run(&pos, &tris, &Options { wall: 6.0, voxel: None, holes: vec![], hole_radius: 1.0 }).err().unwrap();
        assert!(matches!(&e, Stop::Failed(s) if s.contains("no room")), "{e:?}");
        let (pos, mut tris) = ball(3, 20.0);
        tris.remove(5);
        let e = run(&pos, &tris, &Options { wall: 2.0, voxel: None, holes: vec![], hole_radius: 1.0 }).err().unwrap();
        assert!(matches!(&e, Stop::Failed(s) if s.contains("closed")), "{e:?}");
    }

    /// `cargo test --release hollow_timing -- --ignored --nocapture`: hollowing at 2 mm a model 60 mm across, with and without drain holes.
    #[test]
    #[ignore]
    fn hollow_timing() {
        for level in [5u32, 6, 7] {
            let (pos, tris) = ball(level, 30.0);
            let pos: Vec<Vec3> = pos.iter().map(|p| *p * (1.0 + 0.04 * (p.x * 0.4).sin() * (p.y * 0.3).cos())).collect();
            for holes in [0usize, 2] {
                let hs: Vec<Drain> = (0..holes).map(|i| Drain { at: Vec3::new(0.0, -30.0 - i as f32, 0.0), normal: -Vec3::Y }).take(1).collect();
                let hs = if holes == 2 { vec![hs[0], Drain { at: Vec3::new(30.0, 0.0, 0.0), normal: Vec3::X }] } else { hs };
                let t = std::time::Instant::now();
                let (part, r) = run(&pos, &tris, &Options { wall: 2.0, voxel: None, holes: hs, hole_radius: 1.5 }).unwrap();
                println!(
                    "{} tris in, 60 mm, wall 2 mm, {} holes: voxel {:.2} mm, {} samples, field {:.0} ms, surface {:.0} ms ({} tris), holes {:.0} ms; {} tris out, all {:.0} ms",
                    tris.len(),
                    r.holes,
                    r.voxel,
                    r.nodes,
                    r.field_ms,
                    r.surface_ms,
                    r.cavity_tris,
                    r.holes_ms,
                    part.tris.len(),
                    t.elapsed().as_secs_f32() * 1000.0
                );
            }
        }
    }
}
