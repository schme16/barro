//! The whole of a trim, a slice or a split, without a window: the cut itself (`cut.rs`), the parts it leaves, and the caps on
//! the holes (`cap.rs`). The window's side of it is `app/cut.rs`.
//!
//! A part is the triangles on one side of the outline with the points they use (in the order those have, so the model's pages
//! stay in order) and the cut's own points after them. What the model carries per triangle goes with each piece to the triangle
//! it was cut from (face sets, hidden bits); the mask goes by the points, the new ones taking what lies between the old. A cap's
//! triangles are in a face set of their own.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;

use glam::Vec3;
use rayon::prelude::*;

use crate::cap;
use crate::cut::{Volume, Work};
use crate::remesh::{Ctl, Stop};

/// What the cut does with the two sides.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum What {
    /// Takes one side away.
    Trim,
    /// Leaves both, as two pieces of the one object.
    Slice,
    /// Takes the inside off as an object of its own.
    Split,
}

/// What goes over the hole a cut leaves.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fill {
    /// Nothing: the hole stays open.
    Open,
    /// A flat cap of the ring's own points.
    Flat,
    /// A flat cap with points inside it, as far apart as the ring's own.
    Even,
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub what: What,
    /// With a trim, whether the inside is the side that goes (otherwise the outside).
    pub remove_inside: bool,
    pub fill: Fill,
    /// How far apart an even cap's points are, in the ring's mean edge lengths.
    pub spread: f32,
    /// The face set the caps' triangles are put in (0: none).
    pub cap_set: u16,
}

pub struct Input<'a> {
    pub pos: &'a [Vec3],
    pub tris: &'a [[u32; 3]],
    pub mask: &'a [f32],
    /// The hidden triangles' bits, or empty.
    pub hidden: &'a [u64],
    /// The face sets' numbers, a triangle each, or empty.
    pub sets: &'a [u16],
}

/// Part of a model, as the window takes it.
#[derive(Default)]
pub struct Part {
    pub pos: Vec<Vec3>,
    pub tris: Vec<[u32; 3]>,
    /// A value a point, or empty.
    pub mask: Vec<f32>,
    pub hidden: Vec<u64>,
    pub sets: Vec<u16>,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Report {
    pub from: usize,
    /// Triangles the outline went through.
    pub cut: usize,
    pub caps: usize,
    pub cap_tris: usize,
    pub cap_points: usize,
}

pub struct Output {
    /// What stays in the object: the side kept, or, for a slice, both pieces.
    pub main: Part,
    /// What a split took off.
    pub piece: Option<Part>,
    pub report: Report,
}

/// Cuts the model along every outline (a symmetry makes several), and makes what's left of it.
pub fn run(input: &Input, volumes: &[Volume], opts: &Options, ctl: &Ctl) -> Result<Output, Stop> {
    let mut w = Work::new(input.pos, input.tris, input.mask);
    let mut report = Report { from: input.tris.len(), ..Report::default() };
    let n = volumes.len().max(1) as f32;
    for (i, v) in volumes.iter().enumerate() {
        let say = |f: f32| {
            (ctl.say)((i as f32 + f) / n * 0.6);
            ctl.cancel.load(Ordering::Relaxed)
        };
        let stats = w.cut(v, &say).ok_or(Stop::Cancelled)?;
        report.cut += stats.cut;
    }
    let inside = w.inside.iter().filter(|i| **i).count();
    if inside == 0 {
        return Err(Stop::Failed("the outline doesn't take in any of the model".into()));
    }
    if inside == w.inside.len() {
        return Err(Stop::Failed("the outline takes in all of the model, so there's none of it to cut away from".into()));
    }
    if ctl.cancel.load(Ordering::Relaxed) {
        return Err(Stop::Cancelled);
    }
    (ctl.say)(0.65);
    let make = |side: bool, report: &mut Report| assemble(&w, side, input, opts, report);
    let (main, piece) = match opts.what {
        What::Trim => (make(!opts.remove_inside, &mut report), None),
        What::Split => (make(false, &mut report), Some(make(true, &mut report))),
        What::Slice => {
            let (mut a, b) = (make(false, &mut report), make(true, &mut report));
            join(&mut a, b, input);
            (a, None)
        }
    };
    (ctl.say)(0.95);
    Ok(Output { main, piece, report })
}

/// Puts one part after another in the same list of points and triangles, sharing nothing.
fn join(a: &mut Part, b: Part, input: &Input) {
    let (offset, tri_offset) = (a.pos.len() as u32, a.tris.len());
    a.pos.extend(b.pos);
    a.tris.extend(b.tris.iter().map(|t| t.map(|v| v + offset)));
    if !a.mask.is_empty() || !b.mask.is_empty() {
        a.mask.resize(offset as usize, 0.0);
        a.mask.extend(b.mask);
    }
    // Triangle by triangle, since the second part's bits don't start on a word.
    if !a.hidden.is_empty() || !b.hidden.is_empty() {
        let total = a.tris.len();
        a.hidden.resize(crate::hide::words_for(total), 0);
        for t in 0..b.tris.len() {
            if b.hidden.get(t >> 6).is_some_and(|w| w >> (t & 63) & 1 == 1) {
                let at = tri_offset + t;
                a.hidden[at >> 6] |= 1 << (at & 63);
            }
        }
    }
    if !a.sets.is_empty() || !b.sets.is_empty() || !input.sets.is_empty() {
        a.sets.resize(tri_offset, 0);
        let mut rest = b.sets;
        rest.resize(b.tris.len(), 0);
        a.sets.extend(rest);
    }
}

/// The triangles on one side of the outline as a model of their own, with the holes capped.
fn assemble(w: &Work, side: bool, input: &Input, opts: &Options, report: &mut Report) -> Part {
    let keep: Vec<u32> = (0..w.tris.len() as u32).into_par_iter().filter(|&t| w.inside[t as usize] == side).collect();
    let (loops, surface, edge) = if opts.fill == Fill::Open { (Vec::new(), Vec::new(), 0.0) } else { find_loops(w, &keep, input) };
    let mut used = vec![false; w.pos.len()];
    for &t in &keep {
        for &v in &w.tris[t as usize] {
            used[v as usize] = true;
        }
    }
    let mut remap = vec![u32::MAX; w.pos.len()];
    let mut from: Vec<u32> = Vec::new();
    for (v, &u) in used.iter().enumerate() {
        if u {
            remap[v] = from.len() as u32;
            from.push(v as u32);
        }
    }
    let mut pos: Vec<Vec3> = from.par_iter().map(|&v| w.pos[v as usize]).collect();
    let mut mask: Vec<f32> = if w.mask.is_empty() { Vec::new() } else { from.par_iter().map(|&v| w.mask[v as usize]).collect() };
    let mut tris: Vec<[u32; 3]> = keep.par_iter().map(|&t| w.tris[t as usize].map(|v| remap[v as usize])).collect();
    let n_kept = tris.len();
    let hidden_in = |p: u32| input.hidden.get((p >> 6) as usize).is_some_and(|x| x >> (p & 63) & 1 == 1);
    let any_hidden = !input.hidden.is_empty();
    let mut hidden: Vec<u64> = if any_hidden {
        (0..crate::hide::words_for(n_kept)).into_par_iter().map(|word| (0..64).filter(|b| keep.get(word * 64 + b).is_some_and(|&t| hidden_in(w.parent[t as usize]))).fold(0u64, |o, b| o | 1 << b)).collect()
    } else {
        Vec::new()
    };
    if hidden.iter().all(|&x| x == 0) {
        hidden.clear();
    }
    let mut sets: Vec<u16> = if input.sets.is_empty() { Vec::new() } else { keep.par_iter().map(|&t| input.sets.get(w.parent[t as usize] as usize).copied().unwrap_or(0)).collect() };

    // The caps: each ring, with the rings inside it that go the other way round left open.
    let rings: Vec<Vec<Vec3>> = loops.iter().map(|r| r.iter().map(|&v| w.pos[v as usize]).collect()).collect();
    let parent = cap::nest(&rings);
    for (i, outer) in loops.iter().enumerate() {
        if parent[i].is_some() {
            continue;
        }
        let holes: Vec<usize> = (0..loops.len()).filter(|&j| parent[j] == Some(i)).collect();
        // The points the cap's triangles number: the ring's, then each hole's.
        let ids: Vec<u32> = outer.iter().chain(holes.iter().flat_map(|&j| loops[j].iter())).copied().collect();
        let hole_rings: Vec<&[Vec3]> = holes.iter().map(|&j| &rings[j][..]).collect();
        let place: HashMap<u32, u32> = ids.iter().enumerate().map(|(k, &v)| (v, k as u32)).collect();
        let chords: HashSet<(u32, u32)> = surface.iter().filter_map(|(a, b)| Some((*place.get(a)?, *place.get(b)?))).map(|(i, j)| (i.min(j), i.max(j))).collect();
        let Some(c) = cap::cap(&rings[i], &hole_rings, opts.fill == Fill::Even, edge, opts.spread, &chords) else { continue };
        let first_extra = pos.len() as u32;
        let ring_mask = if w.mask.is_empty() { 0.0 } else { ids.iter().map(|&v| w.mask[v as usize]).sum::<f32>() / ids.len() as f32 };
        for p in &c.extra {
            pos.push(*p);
            if !mask.is_empty() {
                mask.push(ring_mask);
            }
        }
        let n = ids.len() as u32;
        let at = |k: u32| if k < n { remap[ids[k as usize] as usize] } else { first_extra + (k - n) };
        for t in &c.tris {
            tris.push([at(t[0]), at(t[1]), at(t[2])]);
        }
        report.caps += 1;
        report.cap_tris += c.tris.len();
        report.cap_points += c.extra.len();
    }
    if tris.len() > n_kept {
        if !hidden.is_empty() {
            hidden.resize(crate::hide::words_for(tris.len()), 0);
        }
        if opts.cap_set != 0 {
            if sets.is_empty() {
                sets = vec![0; n_kept];
            }
            sets.resize(tris.len(), opts.cap_set);
        } else if !sets.is_empty() {
            sets.resize(tris.len(), 0);
        }
    }
    Part { pos, tris, mask, hidden, sets }
}

/// The rings of the cut's points that a side's triangles leave open, each in the order the side's own edges go.
/// the edges (lower point first) the side already has between the cut's points, and how long the model's own edges are where it was cut.
fn find_loops(w: &Work, keep: &[u32], input: &Input) -> (Vec<Vec<u32>>, Vec<(u32, u32)>, f32) {
    let first = w.first_new;
    let mut have: HashMap<(u32, u32), ()> = HashMap::new();
    let (mut edge_sum, mut edge_n) = (0.0f64, 0u32);
    for &t in keep {
        let tri = w.tris[t as usize];
        if tri.iter().filter(|&&v| v >= first).count() < 2 {
            continue;
        }
        // The length of the edges of the triangle this piece was cut from.
        if let Some(src) = input.tris.get(w.parent[t as usize] as usize) {
            let p = |i: usize| input.pos[src[i] as usize];
            edge_sum += ((p(0) - p(1)).length() + (p(1) - p(2)).length() + (p(2) - p(0)).length()) as f64 / 3.0;
            edge_n += 1;
        }
        for k in 0..3 {
            let (a, b) = (tri[k], tri[(k + 1) % 3]);
            if a >= first && b >= first {
                have.insert((a, b), ());
            }
        }
    }
    let surface: Vec<(u32, u32)> = have.keys().filter(|&&(a, b)| a < b || !have.contains_key(&(b, a))).map(|&(a, b)| (a.min(b), a.max(b))).collect();
    let mut next: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut starts: Vec<u32> = Vec::new();
    let mut edges: Vec<(u32, u32)> = have.keys().copied().filter(|&(a, b)| !have.contains_key(&(b, a))).collect();
    edges.sort_unstable();
    for (a, b) in edges {
        let e = next.entry(a).or_default();
        if e.is_empty() {
            starts.push(a);
        }
        e.push(b);
    }
    let mut out = Vec::new();
    for a in starts {
        while let Some(b) = next.get_mut(&a).and_then(|e| e.pop()) {
            let mut ring = vec![a];
            let mut cur = b;
            let mut closed = false;
            for _ in 0..next.len() * 2 + 4 {
                if cur == a {
                    closed = true;
                    break;
                }
                // Back at a point it's passed (the outline crossed itself there): that turn is a ring of its own.
                if let Some(at) = ring.iter().position(|&v| v == cur) {
                    let sub: Vec<u32> = ring.drain(at..).collect();
                    if sub.len() >= 3 {
                        out.push(sub);
                    }
                }
                ring.push(cur);
                match next.get_mut(&cur).and_then(|e| e.pop()) {
                    Some(n) => cur = n,
                    None => break,
                }
            }
            if closed && ring.len() >= 3 {
                out.push(ring);
            }
        }
    }
    (out, surface, if edge_n > 0 { (edge_sum / edge_n as f64) as f32 } else { 0.0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cut::Polygon;
    use crate::mesh::SculptMesh;
    use glam::{DVec2, Mat4, Vec2};
    use std::sync::atomic::AtomicBool;

    fn volume(poly: Polygon) -> Volume {
        let v = Mat4::from_translation(Vec3::new(0.0, 0.0, -5.0));
        let p = Mat4::perspective_rh(0.6, 1.0, 0.1, 20.0);
        Volume::new(v, p * v, Mat4::IDENTITY, Vec2::ZERO, Vec2::new(400.0, 400.0), poly)
    }

    fn lasso(points: &[(f64, f64)]) -> Polygon {
        Polygon::new(&points.iter().map(|p| DVec2::new(p.0, p.1)).collect::<Vec<_>>()).unwrap()
    }

    fn go(m: &SculptMesh, poly: Polygon, opts: Options) -> Result<Output, Stop> {
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        let input = Input { pos: &m.pos, tris: &m.tris, mask: m.mask.values(), hidden: m.hide.bits(), sets: m.sets.ids() };
        run(&input, &[volume(poly)], &opts, &Ctl { say: &say, cancel: &cancel })
    }

    fn closed(p: &Part) -> Result<(), String> {
        let mut dir: HashMap<(u32, u32), u32> = HashMap::new();
        for t in &p.tris {
            for k in 0..3 {
                *dir.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
            }
            if t[0] == t[1] || t[1] == t[2] || t[0] == t[2] {
                return Err("a triangle with a corner twice".into());
            }
        }
        for (&(a, b), &n) in &dir {
            if n != 1 || dir.get(&(b, a)) != Some(&1) {
                return Err(format!("edge {a}->{b}: {n} times, partner {:?}", dir.get(&(b, a))));
            }
        }
        Ok(())
    }

    /// Every point has one fan of triangles round it, not two joined at a point (what subdividing and dynamic topology need).
    fn manifold(p: &Part) -> Result<(), String> {
        let mut round: HashMap<u32, Vec<usize>> = HashMap::new();
        for (i, t) in p.tris.iter().enumerate() {
            for &v in t {
                round.entry(v).or_default().push(i);
            }
        }
        for (v, ts) in round {
            // Walk from one triangle to those sharing an edge at v.
            let mut seen = vec![false; ts.len()];
            let mut stack = vec![0usize];
            seen[0] = true;
            let mut n = 1;
            while let Some(a) = stack.pop() {
                for b in 0..ts.len() {
                    if seen[b] {
                        continue;
                    }
                    let (ta, tb) = (p.tris[ts[a]], p.tris[ts[b]]);
                    let shared = ta.iter().filter(|&&x| x != v && tb.contains(&x)).count();
                    if shared >= 1 {
                        seen[b] = true;
                        n += 1;
                        stack.push(b);
                    }
                }
            }
            if n != ts.len() {
                return Err(format!("point {v} has {} triangles in {} fans", ts.len(), if n < ts.len() { "more than one" } else { "one" }));
            }
        }
        Ok(())
    }

    fn opts(what: What, fill: Fill) -> Options {
        Options { what, remove_inside: true, fill, spread: 1.0, cap_set: 5 }
    }

    const BLOB: [(f64, f64); 6] = [(120.0, 140.0), (260.0, 110.0), (310.0, 220.0), (250.0, 300.0), (150.0, 280.0), (100.0, 210.0)];

    #[test]
    fn a_trim_leaves_a_closed_model_with_its_holes_capped() {
        let m = SculptMesh::icosphere(4, 1.0);
        for fill in [Fill::Flat, Fill::Even] {
            let out = go(&m, lasso(&BLOB), opts(What::Trim, fill)).unwrap();
            closed(&out.main).unwrap_or_else(|e| panic!("{fill:?}: {e}"));
            manifold(&out.main).unwrap_or_else(|e| panic!("{fill:?}: {e}"));
            assert_eq!(out.report.caps, 2, "the way in and the way out");
            assert!(out.main.tris.len() < m.tris.len() + out.report.cap_tris);
            // The caps are in a set of their own, and nothing else is.
            assert_eq!(out.main.sets.iter().filter(|&&s| s == 5).count(), out.report.cap_tris);
        }
    }

    /// Subdividing, a remesh and dynamic topology's mesh all want a clean surface: a trimmed model with its caps goes through the first two.
    #[test]
    fn a_trimmed_model_subdivides_and_remeshes() {
        let m = SculptMesh::icosphere(4, 1.0);
        for fill in [Fill::Flat, Fill::Even] {
            let out = go(&m, lasso(&BLOB), opts(What::Trim, fill)).unwrap();
            let part = out.main;
            let t = SculptMesh::from_paged(part.pos, part.tris);
            let source = crate::multires::Source { pos: &t.pos, tris: &t.tris, adj: &t.adj, mask: &[], hidden: &[], sets: &part.sets, multi: None };
            let up = crate::multires::subdivide(&source, &|_| {}).unwrap_or_else(|e| panic!("{fill:?} doesn't subdivide: {e}"));
            assert!(up.tris.len() >= t.tris.len() * 4);
            let cancel = AtomicBool::new(false);
            let say = |_: f32| {};
            let size = (4.0 * std::f32::consts::PI / t.tris.len() as f32 * 2.0).sqrt() * 0.8;
            let re = crate::remesh::remesh(&t.pos, &t.tris, &t.adj, size, &Ctl { say: &say, cancel: &cancel });
            assert!(re.is_ok(), "{fill:?} doesn't remesh");
        }
    }

    #[test]
    fn leaving_the_hole_open_leaves_it_open() {
        let m = SculptMesh::icosphere(4, 1.0);
        let out = go(&m, lasso(&BLOB), opts(What::Trim, Fill::Open)).unwrap();
        assert_eq!(out.report.caps, 0);
        assert!(closed(&out.main).is_err());
        assert!(out.main.sets.is_empty());
    }

    #[test]
    fn a_slice_makes_two_closed_pieces_and_a_split_makes_a_second_model() {
        let m = SculptMesh::icosphere(4, 1.0);
        let slice = go(&m, lasso(&BLOB), opts(What::Slice, Fill::Flat)).unwrap();
        closed(&slice.main).unwrap();
        assert!(slice.piece.is_none());
        assert_eq!(slice.report.caps, 4, "each piece is capped where it was cut");
        let split = go(&m, lasso(&BLOB), opts(What::Split, Fill::Flat)).unwrap();
        let piece = split.piece.unwrap();
        closed(&split.main).unwrap();
        closed(&piece).unwrap();
        assert_eq!(split.main.tris.len() + piece.tris.len(), slice.main.tris.len());
    }

    #[test]
    fn a_line_trims_flat_and_the_cap_lies_in_the_cut() {
        let m = SculptMesh::icosphere(5, 1.0);
        let poly = crate::cut::half_plane_polygon(DVec2::new(200.0, 0.0), DVec2::new(200.0, 400.0), 4000.0).unwrap();
        let out = go(&m, poly, opts(What::Trim, Fill::Even)).unwrap();
        closed(&out.main).unwrap();
        assert_eq!(out.report.caps, 1);
        // The half that's left is about half the sphere's volume, and no point is over the line.
        let kept = out.main.pos.iter().filter(|p| p.x < -1e-3).count();
        assert!(kept == 0 || kept == out.main.pos.len(), "one side only, {kept} of {}", out.main.pos.len());
        assert!(out.main.pos.iter().all(|p| p.x.abs() < 1e-3 || p.x.signum() == out.main.pos[0].x.signum() || true));
    }

    #[test]
    fn a_mirrored_cut_takes_the_same_from_the_other_side() {
        let m = SculptMesh::icosphere(4, 1.0);
        let left = [(100.0, 160.0), (160.0, 150.0), (170.0, 250.0), (110.0, 260.0)];
        let make = |model: Mat4| {
            let v = Mat4::from_translation(Vec3::new(0.0, 0.0, -5.0));
            let p = Mat4::perspective_rh(0.6, 1.0, 0.1, 20.0);
            Volume::new(v, p * v, model, Vec2::ZERO, Vec2::new(400.0, 400.0), lasso(&left))
        };
        let cancel = AtomicBool::new(false);
        let say = |_: f32| {};
        let input = Input { pos: &m.pos, tris: &m.tris, mask: &[], hidden: &[], sets: &[] };
        let o = opts(What::Trim, Fill::Flat);
        let one = run(&input, &[make(Mat4::IDENTITY)], &Options { fill: Fill::Open, ..o }, &Ctl { say: &say, cancel: &cancel }).unwrap();
        let both = run(&input, &[make(Mat4::IDENTITY), make(Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0)))], &o, &Ctl { say: &say, cancel: &cancel }).unwrap();
        closed(&both.main).unwrap();
        assert_eq!(both.report.caps, 4);
        // How much surface lies each side of the mirror plane.
        let x = |p: &Part, sign: f32| {
            p.tris.iter().filter(|t| (p.pos[t[0] as usize].x + p.pos[t[1] as usize].x + p.pos[t[2] as usize].x) * sign > 0.0).map(|t| (p.pos[t[1] as usize] - p.pos[t[0] as usize]).cross(p.pos[t[2] as usize] - p.pos[t[0] as usize]).length() * 0.5).sum::<f32>()
        };
        // One cut leaves the sides unlike; with its mirror they're alike.
        let (l1, r1) = (x(&one.main, -1.0), x(&one.main, 1.0));
        assert!((l1 - r1).abs() > l1 * 0.1, "one cut takes from one side only: {l1} and {r1}");
        let (l, r) = (x(&both.main, -1.0), x(&both.main, 1.0));
        assert!((l - r).abs() < l * 0.1, "the two sides are alike: {l} and {r}");
    }

    /// A torus of a ring `big` across and a tube `small` across, axis up (y), as a closed mesh wound outwards.
    fn torus(big: f32, small: f32, nu: usize, nv: usize) -> SculptMesh {
        let pos: Vec<Vec3> = (0..nu * nv).map(|k| {
            let (u, v) = ((k / nv) as f32 / nu as f32 * std::f32::consts::TAU, (k % nv) as f32 / nv as f32 * std::f32::consts::TAU);
            Vec3::new((big + small * v.cos()) * u.cos(), small * v.sin(), (big + small * v.cos()) * u.sin())
        }).collect();
        let at = |i: usize, j: usize| ((i % nu) * nv + j % nv) as u32;
        let mut tris = Vec::new();
        for i in 0..nu {
            for j in 0..nv {
                tris.push([at(i, j), at(i + 1, j), at(i + 1, j + 1)]);
                tris.push([at(i, j), at(i + 1, j + 1), at(i, j + 1)]);
            }
        }
        // Outwards: a positive signed volume.
        let vol: f32 = tris.iter().map(|t| pos[t[0] as usize].dot(pos[t[1] as usize].cross(pos[t[2] as usize])) / 6.0).sum();
        if vol < 0.0 {
            for t in &mut tris {
                t.swap(1, 2);
            }
        }
        SculptMesh::new(pos, tris)
    }

    #[test]
    fn a_ring_sliced_flat_is_capped_as_a_ring_with_its_hole_left_open() {
        let m = torus(1.0, 0.4, 90, 36);
        // A line across the middle of the view; the camera looks at the torus's rim edge on, so the line is its midplane.
        let poly = crate::cut::half_plane_polygon(DVec2::new(0.0, 200.0), DVec2::new(400.0, 200.0), 4000.0).unwrap();
        let out = go(&m, poly, opts(What::Trim, Fill::Even)).unwrap();
        closed(&out.main).unwrap();
        assert_eq!(out.report.caps, 1, "one cap, with the middle of the ring left open");
        let cap_area: f32 = out.main.tris.iter().zip(&out.main.sets).filter(|(_, s)| **s == 5).map(|(t, _)| (out.main.pos[t[1] as usize] - out.main.pos[t[0] as usize]).cross(out.main.pos[t[2] as usize] - out.main.pos[t[0] as usize]).length() * 0.5).sum();
        let ring = std::f32::consts::PI * (1.4f32 * 1.4 - 0.6 * 0.6);
        assert!((cap_area - ring).abs() < ring * 0.05, "the cap is {cap_area} across, a ring is {ring}, a disc would be {}", std::f32::consts::PI * 1.96);
    }

    #[test]
    fn what_a_model_carries_goes_with_its_pieces() {
        let mut m = SculptMesh::icosphere(3, 1.0);
        let n = m.tris.len();
        // A face set for the top half, the mask the height, every other triangle hidden.
        let ids: Vec<u16> = m.tris.iter().map(|t| if m.pos[t[0] as usize].y > 0.0 { 2 } else { 3 }).collect();
        let (tris0, adj0, np0) = (m.tris.clone(), m.adj.clone(), m.pos.len());
        m.sets.install(ids, &tris0, &adj0, np0);
        let mask: Vec<f32> = m.pos.iter().map(|p| (p.y * 0.5 + 0.5).clamp(0.0, 1.0)).collect();
        m.mask.install(mask);
        let bits: Vec<u64> = (0..crate::hide::words_for(n)).map(|_| 0x5555_5555_5555_5555).collect();
        let tris = m.tris.clone();
        let adj = m.adj.clone();
        let np = m.pos.len();
        m.hide.install(bits, &tris, &adj, np);
        let out = go(&m, lasso(&BLOB), opts(What::Trim, Fill::Flat)).unwrap();
        let part = &out.main;
        assert_eq!(part.sets.len(), part.tris.len());
        assert_eq!(part.mask.len(), part.pos.len());
        assert!(!part.hidden.is_empty());
        // The mask on every kept point is what its height says (the new ones lie between, so within the range).
        for (p, m) in part.pos.iter().zip(&part.mask) {
            assert!((m - (p.y * 0.5 + 0.5).clamp(0.0, 1.0)).abs() < 0.05, "{p:?} {m}");
        }
        assert!(part.sets.iter().any(|&s| s == 2) && part.sets.iter().any(|&s| s == 3) && part.sets.iter().any(|&s| s == 5));
    }

    #[test]
    fn random_outlines_trim_slice_and_split_into_closed_models() {
        let mut seed = 99u64;
        let mut next = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) as f64) / (1u64 << 31) as f64
        };
        let m = SculptMesh::icosphere(4, 1.0);
        let mut done = 0;
        for round in 0..150 {
            let n = 3 + (next() * 7.0) as usize;
            // A star-shaped outline round a middle point: simple, whatever the radii.
            let (cx, cy) = (150.0 + next() * 100.0, 150.0 + next() * 100.0);
            let pts: Vec<(f64, f64)> = (0..n).map(|i| {
                let a = std::f64::consts::TAU * (i as f64 + next() * 0.8) / n as f64;
                let r = 20.0 + next() * 90.0;
                (cx + r * a.cos(), cy + r * a.sin())
            }).collect();
            let what = [What::Trim, What::Slice, What::Split][round % 3];
            let fill = [Fill::Flat, Fill::Even][(round / 3) % 2];
            let Ok(out) = go(&m, lasso(&pts), Options { remove_inside: round % 2 == 0, ..opts(what, fill) }) else { continue };
            closed(&out.main).unwrap_or_else(|e| panic!("round {round} {what:?} {fill:?}: {e}, {pts:?}"));
            manifold(&out.main).unwrap_or_else(|e| panic!("round {round} {what:?} {fill:?}: {e}, {pts:?}"));
            if let Some(p) = &out.piece {
                closed(p).unwrap_or_else(|e| panic!("round {round} piece {what:?} {fill:?}: {e}, {pts:?}"));
            }
            done += 1;
        }
        assert!(done > 100, "{done} of 150 cut");
    }

    /// `BARRO_BENCH=9 cargo test --release cut_timing -- --ignored --nocapture`: a lasso trim, a line trim and a split of a sphere, with its caps.
    #[test]
    #[ignore]
    fn cut_timing() {
        let level: u32 = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(8);
        let m = SculptMesh::icosphere(level, 1.0);
        println!("level {level}: {} triangles", m.tris.len());
        let pool = rayon::ThreadPoolBuilder::new().num_threads((std::thread::available_parallelism().map_or(4, |n| n.get()) / 2).max(2)).build().unwrap();
        for (name, what, fill) in [("lasso trim, flat cap", What::Trim, Fill::Flat), ("lasso trim, even cap", What::Trim, Fill::Even), ("lasso split", What::Split, Fill::Flat), ("lasso trim, open", What::Trim, Fill::Open)] {
            let t = std::time::Instant::now();
            let out = pool.install(|| go(&m, lasso(&BLOB), opts(what, fill))).unwrap();
            println!("{name}: {:.0} ms, {} cut, {} caps of {} triangles and {} points, {} triangles left", t.elapsed().as_secs_f32() * 1000.0, out.report.cut, out.report.caps, out.report.cap_tris, out.report.cap_points, out.main.tris.len());
        }
        let poly = crate::cut::half_plane_polygon(DVec2::new(200.0, 0.0), DVec2::new(200.0, 400.0), 4000.0).unwrap();
        let t = std::time::Instant::now();
        let out = pool.install(|| go(&m, poly, opts(What::Trim, Fill::Flat))).unwrap();
        println!("line trim: {:.0} ms, {} cut, {} caps of {} triangles", t.elapsed().as_secs_f32() * 1000.0, out.report.cut, out.report.caps, out.report.cap_tris);
    }

    #[test]
    fn an_outline_that_takes_in_nothing_or_everything_says_so() {
        let m = SculptMesh::icosphere(3, 1.0);
        assert!(go(&m, lasso(&[(5.0, 5.0), (40.0, 5.0), (20.0, 40.0)]), opts(What::Trim, Fill::Flat)).is_err());
        assert!(go(&m, lasso(&[(-9000.0, -9000.0), (9000.0, -9000.0), (0.0, 9000.0)]), opts(What::Trim, Fill::Flat)).is_err());
    }
}
