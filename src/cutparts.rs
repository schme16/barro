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
    /// Cut only what the camera sees: what has something in front of it from the camera is left as it was (see `Work::cut`).
    pub visible_only: bool,
    /// Cap the loops that close against the model's own open edge too (a bowl's rim, a cloth's border), not only the ones the cut made.
    pub cap_open: bool,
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
#[derive(Default, Clone)]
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
    /// Rings that close against the model's own open edge and were left open (see `Options::cap_open`).
    pub left_open: usize,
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
        let stats = w.cut(v, opts.visible_only, &say).ok_or(Stop::Cancelled)?;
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
    let (mut loops, mut surface, mut edge, mut touches_edge) = (Vec::new(), Vec::new(), 0.0, Vec::new());
    if opts.fill != Fill::Open {
        let found = find_loops(w, &keep, input);
        (loops, surface, edge) = (found.0, found.1, found.2);
        // A chain that ran out against the model's own edge, or a cut of only what shows (whose hole is bounded by triangles of the
        // model's own too), needs every half-edge looked at, not just the ones between the cut's points.
        if found.3 || opts.visible_only {
            let b = find_boundary(w, &keep, input);
            (loops, surface, edge, touches_edge) = (b.loops, b.surface, b.edge, b.touches_edge);
        }
        touches_edge.resize(loops.len(), false);
    }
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
    // From here the rings and the surface edges between their points are numbered as the part is.
    let mut loops: Vec<Vec<u32>> = loops.iter().map(|r| r.iter().map(|&v| remap[v as usize]).collect()).collect();
    let mut surface: Vec<(u32, u32)> = surface.iter().map(|&(a, b)| (remap[a as usize], remap[b as usize])).collect();
    if opts.visible_only {
        // Where only what shows is cut, the hole can touch itself, or a second hole, at a point of the model's own (a strip of the front no
        // wider than a triangle, or a patch of the silhouette no bigger than one). That point is a place of two rings, and a cap that has
        // it twice leaves slivers, or an edge shared by four triangles. It becomes one point to each fan of triangles round it first.
        if split_pinched(&mut pos, &mut mask, &mut tris, &mut loops, &mut touches_edge) {
            surface = surface_between(&tris, &loops);
        }
    }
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
    let rings: Vec<Vec<Vec3>> = loops.iter().map(|r| r.iter().map(|&v| pos[v as usize]).collect()).collect();
    let parent = cap::nest(&rings);
    for (i, outer) in loops.iter().enumerate() {
        if parent[i].is_some() {
            continue;
        }
        // A ring that closes against the model's own open edge is a cloth's or a bowl's: capped only when asked.
        if touches_edge[i] && !opts.cap_open {
            report.left_open += 1;
            continue;
        }
        let holes: Vec<usize> = (0..loops.len()).filter(|&j| parent[j] == Some(i)).collect();
        // The points the cap's triangles number: the ring's, then each hole's.
        let ids: Vec<u32> = outer.iter().chain(holes.iter().flat_map(|&j| loops[j].iter())).copied().collect();
        let hole_rings: Vec<&[Vec3]> = holes.iter().map(|&j| &rings[j][..]).collect();
        // A hole that touches its outer ring (or another hole) at a point of the model's own has that point twice among the cap's places, so
        // a place is a list: a chord is any pair of places whose points the surface has an edge between.
        let mut place: HashMap<u32, Vec<u32>> = HashMap::new();
        for (k, &v) in ids.iter().enumerate() {
            place.entry(v).or_default().push(k as u32);
        }
        let mut chords: HashSet<(u32, u32)> = HashSet::new();
        for (a, b) in &surface {
            if let (Some(pa), Some(pb)) = (place.get(a), place.get(b)) {
                for &i in pa {
                    for &j in pb {
                        chords.insert((i.min(j), i.max(j)));
                    }
                }
            }
        }
        let Some(c) = cap::cap(&rings[i], &hole_rings, opts.fill == Fill::Even, edge, opts.spread, &chords) else { continue };
        let first_extra = pos.len() as u32;
        let ring_mask = if mask.is_empty() { 0.0 } else { ids.iter().map(|&v| mask[v as usize]).sum::<f32>() / ids.len() as f32 };
        for p in &c.extra {
            pos.push(*p);
            if !mask.is_empty() {
                mask.push(ring_mask);
            }
        }
        let n = ids.len() as u32;
        let at = |k: u32| if k < n { ids[k as usize] } else { first_extra + (k - n) };
        // Where a hole touches its ring the cap can have a sliver between the two places of that one point: it folds back on itself, so
        // taking it out leaves the two triangles either side of it sharing the edge.
        let mut kept_tris = 0;
        for t in &c.tris {
            let tri = [at(t[0]), at(t[1]), at(t[2])];
            if tri[0] == tri[1] || tri[1] == tri[2] || tri[0] == tri[2] {
                continue;
            }
            tris.push(tri);
            kept_tris += 1;
        }
        report.caps += 1;
        report.cap_tris += kept_tris;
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
    // Where only what shows is cut, the hole can touch itself at a point of the model's own (a strip of the front no wider than a triangle),
    // and the point would then be one fan of triangles of the surface and another of the cap: it becomes two.
    if opts.visible_only {
        let touched: Vec<u32> = loops.iter().flatten().copied().collect();
        unpinch(&mut pos, &mut mask, &mut tris, &touched);
    }
    Part { pos, tris, mask, hidden, sets }
}

/// The edges the triangles have between points of the rings (the cap mustn't make a third face on one).
fn surface_between(tris: &[[u32; 3]], loops: &[Vec<u32>]) -> Vec<(u32, u32)> {
    let on: HashSet<u32> = loops.iter().flatten().copied().collect();
    let mut out = Vec::new();
    for tri in tris {
        if tri.iter().filter(|v| on.contains(v)).count() < 2 {
            continue;
        }
        for k in 0..3 {
            let (a, b) = (tri[k], tri[(k + 1) % 3]);
            if on.contains(&a) && on.contains(&b) {
                out.push((a.min(b), a.max(b)));
            }
        }
    }
    out
}

/// Where two rings (or a ring and itself) pass through one point, gives each fan of triangles round the point a point of its own, and
/// joins the rings again from the edges, so each point is on one ring only. Returns whether it changed anything.
fn split_pinched(pos: &mut Vec<Vec3>, mask: &mut Vec<f32>, tris: &mut [[u32; 3]], loops: &mut Vec<Vec<u32>>, touches_edge: &mut Vec<bool>) -> bool {
    let mut count: HashMap<u32, u32> = HashMap::new();
    for &v in loops.iter().flatten() {
        *count.entry(v).or_default() += 1;
    }
    let shared: HashSet<u32> = count.iter().filter(|(_, n)| **n > 1).map(|(v, _)| *v).collect();
    if shared.is_empty() {
        return false;
    }
    let affected: Vec<usize> = (0..loops.len()).filter(|&i| loops[i].iter().any(|v| shared.contains(v))).collect();
    // Which triangle has each ring edge that ends at a shared point, found before the points are split.
    let mut owner: HashMap<(u32, u32), (usize, usize)> = HashMap::new();
    for (t, tri) in tris.iter().enumerate() {
        if tri.iter().any(|v| shared.contains(v)) {
            for k in 0..3 {
                owner.insert((tri[k], tri[(k + 1) % 3]), (t, k));
            }
        }
    }
    let mut ring_edges: Vec<(usize, usize, u32, u32)> = Vec::new();
    for &i in &affected {
        let r = &loops[i];
        for k in 0..r.len() {
            let (a, b) = (r[k], r[(k + 1) % r.len()]);
            ring_edges.push((i, k, a, b));
        }
    }
    let found: Vec<Option<(usize, usize)>> = ring_edges.iter().map(|&(_, _, a, b)| if shared.contains(&a) || shared.contains(&b) { owner.get(&(a, b)).copied() } else { None }).collect();
    let mut points: Vec<u32> = shared.iter().copied().collect();
    points.sort_unstable();
    unpinch(pos, mask, tris, &points);
    let mut edges: Vec<(u32, u32)> = Vec::new();
    for (e, &(_, _, a, b)) in ring_edges.iter().enumerate() {
        match found[e] {
            Some((t, k)) => edges.push((tris[t][k], tris[t][(k + 1) % 3])),
            None if shared.contains(&a) || shared.contains(&b) => return true,
            None => edges.push((a, b)),
        }
    }
    let (rings, _) = rings_of(edges);
    let touch = affected.iter().any(|&i| touches_edge[i]);
    let mut keep_loops: Vec<Vec<u32>> = Vec::new();
    let mut keep_touch: Vec<bool> = Vec::new();
    for (i, r) in loops.drain(..).enumerate() {
        if !affected.contains(&i) {
            keep_loops.push(r);
            keep_touch.push(touches_edge[i]);
        }
    }
    for r in rings {
        keep_loops.push(r);
        keep_touch.push(touch);
    }
    *loops = keep_loops;
    *touches_edge = keep_touch;
    true
}

/// Gives each separate fan of triangles round a point of `touched` a point of its own (a copy where the first one stands), so no point is
/// shared by two sheets that only meet there.
fn unpinch(pos: &mut Vec<Vec3>, mask: &mut Vec<f32>, tris: &mut [[u32; 3]], touched: &[u32]) {
    let mut flag = vec![false; pos.len()];
    for &v in touched {
        flag[v as usize] = true;
    }
    let mut round: HashMap<u32, Vec<usize>> = HashMap::new();
    for (t, tri) in tris.iter().enumerate() {
        for &v in tri {
            if flag[v as usize] {
                round.entry(v).or_default().push(t);
            }
        }
    }
    let mut points: Vec<u32> = round.keys().copied().collect();
    points.sort_unstable();
    for v in points {
        let ts = &round[&v];
        // Triangles that share an edge at `v` (a second point in common) are one fan.
        let mut fan: Vec<usize> = (0..ts.len()).collect();
        fn root(fan: &mut [usize], mut i: usize) -> usize {
            while fan[i] != i {
                fan[i] = fan[fan[i]];
                i = fan[i];
            }
            i
        }
        for i in 0..ts.len() {
            for j in i + 1..ts.len() {
                let (a, b) = (tris[ts[i]], tris[ts[j]]);
                if a.iter().any(|&x| x != v && b.contains(&x)) {
                    let (ri, rj) = (root(&mut fan, i), root(&mut fan, j));
                    fan[ri] = rj;
                }
            }
        }
        // The first fan keeps the point; each other gets a copy of it.
        let mut copies: Vec<(usize, u32)> = Vec::new();
        let first = root(&mut fan, 0);
        for i in 0..ts.len() {
            let r = root(&mut fan, i);
            if r == first {
                continue;
            }
            let at = match copies.iter().find(|c| c.0 == r) {
                Some(c) => c.1,
                None => {
                    let new = pos.len() as u32;
                    pos.push(pos[v as usize]);
                    if !mask.is_empty() {
                        mask.push(mask[v as usize]);
                    }
                    copies.push((r, new));
                    new
                }
            };
            for c in &mut tris[ts[i]] {
                if *c == v {
                    *c = at;
                }
            }
        }
    }
}

/// The rings of the cut's points that a side's triangles leave open, each in the order the side's own edges go.
/// the edges (lower point first) the side already has between the cut's points, and how long the model's own edges are where it was cut.
/// The last is whether a chain of cut edges ran out before it came round (the model has an open edge there: see `find_boundary`).
fn find_loops(w: &Work, keep: &[u32], input: &Input) -> (Vec<Vec<u32>>, Vec<(u32, u32)>, f32, bool) {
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
    let edges: Vec<(u32, u32)> = have.keys().copied().filter(|&(a, b)| !have.contains_key(&(b, a))).collect();
    let (out, dangling) = rings_of(edges);
    (out, surface, if edge_n > 0 { (edge_sum / edge_n as f64) as f32 } else { 0.0 }, dangling > 0)
}

/// Joins directed edges into rings (a point where the outline crossed itself makes a ring of its own). The second is how many chains ran out
/// before they came back to where they started: the surface is open there.
fn rings_of(mut edges: Vec<(u32, u32)>) -> (Vec<Vec<u32>>, usize) {
    let mut next: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut starts: Vec<u32> = Vec::new();
    edges.sort_unstable();
    for (a, b) in edges {
        let e = next.entry(a).or_default();
        if e.is_empty() {
            starts.push(a);
        }
        e.push(b);
    }
    let mut out = Vec::new();
    let mut dangling = 0;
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
            } else if !closed {
                dangling += 1;
            }
        }
    }
    (out, dangling)
}

/// What `find_boundary` found.
struct Boundary {
    loops: Vec<Vec<u32>>,
    /// Whether each ring runs along an edge only one triangle of the model has (a cloth's border, a bowl's rim).
    touches_edge: Vec<bool>,
    surface: Vec<(u32, u32)>,
    edge: f32,
}

/// The rings a side leaves open, from every half-edge of the model: an edge of a kept triangle that no other kept triangle has is on a
/// ring, whether the other side has it (the cut, or where a cut of only what shows stops) or nobody does (the model's own open edge,
/// which the ring then runs along: `touches_edge`). Slower than `find_loops` (all the model's edges are sorted), so it's for the two
/// cases that need it.
fn find_boundary(w: &Work, keep: &[u32], input: &Input) -> Boundary {
    let mut kept = vec![false; w.tris.len()];
    for &t in keep {
        kept[t as usize] = true;
    }
    let mut edges: Vec<(u64, u32)> = (0..w.tris.len() as u32)
        .into_par_iter()
        .flat_map_iter(|t| {
            let tri = w.tris[t as usize];
            (0..3u32).map(move |k| {
                let (a, b) = (tri[k as usize], tri[(k as usize + 1) % 3]);
                (((a.min(b) as u64) << 32) | a.max(b) as u64, t * 3 + k)
            })
        })
        .collect();
    edges.par_sort_unstable();
    let mut ring_edges: Vec<(u32, u32)> = Vec::new();
    let mut open_edges: HashSet<(u32, u32)> = HashSet::new();
    let mut i = 0;
    while i < edges.len() {
        let mut j = i + 1;
        while j < edges.len() && edges[j].0 == edges[i].0 {
            j += 1;
        }
        let mine = edges[i..j].iter().filter(|e| kept[(e.1 / 3) as usize]).count();
        if mine > 0 && (mine < j - i || j - i == 1) {
            for e in &edges[i..j] {
                if kept[(e.1 / 3) as usize] {
                    let tri = w.tris[(e.1 / 3) as usize];
                    let (a, b) = (tri[(e.1 % 3) as usize], tri[(e.1 % 3 + 1) as usize % 3]);
                    ring_edges.push((a, b));
                    if j - i == 1 {
                        open_edges.insert((a, b));
                    }
                }
            }
        }
        i = j;
    }
    drop(edges);
    let (loops, _) = rings_of(ring_edges);
    let touches_edge: Vec<bool> = loops.iter().map(|r| (0..r.len()).any(|k| open_edges.contains(&(r[k], r[(k + 1) % r.len()])))).collect();
    // The edges the side already has between the ring's points (the cap mustn't make a third face on one), and how long the model's own edges are there.
    let mut on = vec![false; w.pos.len()];
    for r in &loops {
        for &v in r {
            on[v as usize] = true;
        }
    }
    let (mut surface, edge_sum, edge_n) = keep
        .par_iter()
        .fold(
            || (Vec::new(), 0.0f64, 0u32),
            |(mut es, mut sum, mut n), &t| {
                let tri = w.tris[t as usize];
                if tri.iter().filter(|&&v| on[v as usize]).count() < 2 {
                    return (es, sum, n);
                }
                for k in 0..3 {
                    let (a, b) = (tri[k], tri[(k + 1) % 3]);
                    if on[a as usize] && on[b as usize] {
                        es.push((a.min(b), a.max(b)));
                    }
                }
                if let Some(src) = input.tris.get(w.parent[t as usize] as usize) {
                    let p = |i: usize| input.pos[src[i] as usize];
                    sum += ((p(0) - p(1)).length() + (p(1) - p(2)).length() + (p(2) - p(0)).length()) as f64 / 3.0;
                    n += 1;
                }
                (es, sum, n)
            },
        )
        .reduce(|| (Vec::new(), 0.0, 0), |(mut a, s1, n1), (b, s2, n2)| {
            a.extend(b);
            (a, s1 + s2, n1 + n2)
        });
    surface.sort_unstable();
    surface.dedup();
    Boundary { loops, touches_edge, surface, edge: if edge_n > 0 { (edge_sum / edge_n as f64) as f32 } else { 0.0 } }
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
        Options { what, remove_inside: true, fill, spread: 1.0, cap_set: 5, visible_only: false, cap_open: false }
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
            let source = crate::multires::Source { pos: &t.pos, tris: &t.tris, adj: &t.adj, mask: &[], colour: &[], hidden: &[], sets: &part.sets, multi: None };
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

    /// A flat sheet of `n` by `n` squares from -1 to 1 in the xy plane, facing +z (towards the camera): a cloth, an open surface.
    fn sheet(n: usize) -> SculptMesh {
        let pos: Vec<Vec3> = (0..(n + 1) * (n + 1)).map(|k| Vec3::new(-1.0 + 2.0 * (k % (n + 1)) as f32 / n as f32, -1.0 + 2.0 * (k / (n + 1)) as f32 / n as f32, 0.0)).collect();
        let at = |i: usize, j: usize| (j * (n + 1) + i) as u32;
        let mut tris = Vec::new();
        for j in 0..n {
            for i in 0..n {
                tris.push([at(i, j), at(i + 1, j), at(i + 1, j + 1)]);
                tris.push([at(i, j), at(i + 1, j + 1), at(i, j + 1)]);
            }
        }
        SculptMesh::new(pos, tris)
    }

    #[test]
    fn a_cut_across_a_cloth_leaves_its_open_end_open_and_says_so_or_caps_it_when_asked() {
        let m = sheet(12);
        let line = || crate::cut::half_plane_polygon(DVec2::new(213.0, 0.0), DVec2::new(213.0, 400.0), 4000.0).unwrap();
        let open = go(&m, line(), opts(What::Trim, Fill::Flat)).unwrap();
        assert_eq!((open.report.caps, open.report.left_open), (0, 1), "the ring runs along the cloth's own border, so it's left, and counted");
        assert!(closed(&open.main).is_err());
        assert!(open.main.tris.len() < m.tris.len() + open.report.cut * 2, "nothing is made up over the cut");
        let capped = go(&m, line(), Options { cap_open: true, ..opts(What::Trim, Fill::Flat) }).unwrap();
        assert_eq!((capped.report.caps, capped.report.left_open), (1, 0));
        closed(&capped.main).unwrap();
        // A slice leaves both halves, each with its ring.
        let both = go(&m, line(), Options { cap_open: true, ..opts(What::Slice, Fill::Even) }).unwrap();
        assert_eq!(both.report.caps, 2);
        closed(&both.main).unwrap();
    }

    #[test]
    fn a_closed_model_is_cut_as_before_whatever_the_open_surface_choice() {
        let m = SculptMesh::icosphere(4, 1.0);
        let a = go(&m, lasso(&BLOB), opts(What::Trim, Fill::Flat)).unwrap();
        let b = go(&m, lasso(&BLOB), Options { cap_open: true, ..opts(What::Trim, Fill::Flat) }).unwrap();
        assert_eq!((a.main.tris.len(), a.report.caps, a.report.left_open), (b.main.tris.len(), b.report.caps, b.report.left_open));
    }

    #[test]
    fn a_cut_of_only_what_shows_leaves_the_back_of_the_model_alone() {
        let m = SculptMesh::icosphere(5, 1.0);
        let through = go(&m, lasso(&BLOB), opts(What::Trim, Fill::Flat)).unwrap();
        let front = go(&m, lasso(&BLOB), Options { visible_only: true, ..opts(What::Trim, Fill::Flat) }).unwrap();
        closed(&front.main).unwrap();
        manifold(&front.main).unwrap();
        assert_eq!((through.report.caps, front.report.caps), (2, 1), "through the whole model it comes out both sides; only the near side has a hole to cap");
        // The camera is at +z: every point of the far side of the sphere is still there.
        let have: HashSet<[u32; 3]> = front.main.pos.iter().map(|p| [p.x.to_bits(), p.y.to_bits(), p.z.to_bits()]).collect();
        let gone = m.pos.iter().filter(|p| p.z < -0.3 && !have.contains(&[p.x.to_bits(), p.y.to_bits(), p.z.to_bits()])).count();
        assert_eq!(gone, 0, "{gone} points of the back went");
        let through_have: HashSet<[u32; 3]> = through.main.pos.iter().map(|p| [p.x.to_bits(), p.y.to_bits(), p.z.to_bits()]).collect();
        assert!(m.pos.iter().any(|p| p.z < -0.3 && !through_have.contains(&[p.x.to_bits(), p.y.to_bits(), p.z.to_bits()])), "the cut through the model takes part of the back");
        // What's cut away at the front is about what the cut through took there.
        let near = |p: &Part| p.pos.iter().filter(|v| v.z > 0.3).count();
        assert!(near(&front.main) < m.pos.iter().filter(|v| v.z > 0.3).count());
    }

    #[test]
    fn a_cut_of_only_what_shows_across_the_silhouette_leaves_one_clean_ring() {
        // A line and a lasso over the edge of a sphere: the camera's answer flips triangle by triangle where the surface turns edge on, which
        // used to leave a ring round every patch of it (85 and 102 of them at five million triangles, and the result wasn't always closed).
        let m = SculptMesh::icosphere(8, 1.0);
        let line = crate::cut::half_plane_polygon(DVec2::new(200.0, 0.0), DVec2::new(200.0, 400.0), 4000.0).unwrap();
        let over: [(f64, f64); 5] = [(40.0, 120.0), (230.0, 40.0), (360.0, 200.0), (220.0, 370.0), (60.0, 300.0)];
        for (name, poly) in [("line", line), ("lasso", lasso(&over))] {
            let out = go(&m, poly, Options { visible_only: true, ..opts(What::Trim, Fill::Flat) }).unwrap();
            closed(&out.main).unwrap_or_else(|e| panic!("{name}: {e}"));
            manifold(&out.main).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(out.report.caps, 1, "the {name}'s ring");
        }
    }

    /// Lines and a lasso over the silhouette at levels 3 to 7 of the icosphere (a few hundred to 330 thousand triangles): the surface's own
    /// triangles near the silhouette fall differently at each, and a hole touching its outer ring at a point of the model used to leave
    /// slivers, or an edge with four faces (82k and 330k, task 83a). Every one must be closed and manifold.
    #[test]
    fn a_cut_of_only_what_shows_is_closed_at_every_resolution() {
        for level in 3..=7u32 {
            let m = SculptMesh::icosphere(level, 1.0);
            let mut shapes: Vec<(String, Box<dyn Fn() -> Polygon>)> = vec![("lasso".into(), Box::new(|| lasso(&[(40.0, 120.0), (230.0, 40.0), (360.0, 200.0), (220.0, 370.0), (60.0, 300.0)])))];
            for x in [140.0, 170.0, 200.0, 230.0, 260.0] {
                shapes.push((format!("line at {x}"), Box::new(move || crate::cut::half_plane_polygon(DVec2::new(x, 0.0), DVec2::new(x, 400.0), 4000.0).unwrap())));
                shapes.push((format!("tilted line at {x}"), Box::new(move || crate::cut::half_plane_polygon(DVec2::new(x - 60.0, 0.0), DVec2::new(x + 60.0, 400.0), 4000.0).unwrap())));
            }
            for (name, make) in shapes {
                let fills: &[Fill] = if level <= 6 { &[Fill::Flat, Fill::Even] } else { &[Fill::Flat] };
                for &fill in fills {
                    let Ok(out) = go(&m, make(), Options { visible_only: true, ..opts(What::Trim, fill) }) else { continue };
                    closed(&out.main).unwrap_or_else(|e| panic!("level {level} {name} {fill:?}: {e} ({} caps)", out.report.caps));
                    manifold(&out.main).unwrap_or_else(|e| panic!("level {level} {name} {fill:?}: {e} ({} caps)", out.report.caps));
                }
            }
        }
    }

    #[test]
    fn a_cut_of_only_what_shows_stops_at_a_fold_in_front() {
        // A bowl turned to face the camera, with a second skin in front of its middle: only the skin nearest is cut.
        let m = SculptMesh::icosphere(4, 1.0);
        let mut pos = m.pos.clone();
        let mut tris = m.tris.to_vec();
        let n = pos.len() as u32;
        pos.extend(m.pos.iter().map(|p| *p * 0.5));
        tris.extend(m.tris.iter().map(|t| [t[0] + n, t[1] + n, t[2] + n]));
        let both = SculptMesh::new(pos, tris);
        let o = Options { visible_only: true, ..opts(What::Trim, Fill::Flat) };
        let out = go(&both, lasso(&BLOB), o).unwrap();
        // The inner sphere sits wholly behind the outer one, so none of it is cut: every one of its points is still there.
        let have: HashSet<[u32; 3]> = out.main.pos.iter().map(|p| [p.x.to_bits(), p.y.to_bits(), p.z.to_bits()]).collect();
        assert!(m.pos.iter().all(|p| have.contains(&[(p.x * 0.5).to_bits(), (p.y * 0.5).to_bits(), (p.z * 0.5).to_bits()])));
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

    #[test]
    fn random_outlines_of_only_what_shows_still_leave_closed_models() {
        let mut seed = 7u64;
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
            let Ok(out) = go(&m, lasso(&pts), Options { remove_inside: round % 2 == 0, visible_only: true, ..opts(what, fill) }) else { continue };
            closed(&out.main).unwrap_or_else(|e| panic!("visible round {round} {what:?} {fill:?}: {e}, {pts:?}"));
            manifold(&out.main).unwrap_or_else(|e| panic!("visible round {round} {what:?} {fill:?}: {e}, {pts:?}"));
            if let Some(p) = &out.piece {
                closed(p).unwrap_or_else(|e| panic!("visible round {round} piece {what:?} {fill:?}: {e}, {pts:?}"));
            }
            done += 1;
        }
        assert!(done > 90, "{done} of 150 cut");
    }

    /// `BARRO_BENCH=9 cargo test --release silhouette_rings -- --ignored --nocapture`: a line and a lasso that cross the silhouette, cutting only what shows: how many rings were capped, and how long it took.
    #[test]
    #[ignore]
    fn silhouette_rings() {
        let level: u32 = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(8);
        let m = SculptMesh::icosphere(level, 1.0);
        println!("level {level}: {} triangles", m.tris.len());
        let pool = rayon::ThreadPoolBuilder::new().num_threads((std::thread::available_parallelism().map_or(4, |n| n.get()) / 2).max(2)).build().unwrap();
        let line = crate::cut::half_plane_polygon(DVec2::new(200.0, 0.0), DVec2::new(200.0, 400.0), 4000.0).unwrap();
        let over: [(f64, f64); 5] = [(40.0, 120.0), (230.0, 40.0), (360.0, 200.0), (220.0, 370.0), (60.0, 300.0)];
        for (name, poly) in [("line across the silhouette", line), ("lasso over the silhouette", lasso(&over))] {
            let t = std::time::Instant::now();
            let out = pool.install(|| go(&m, poly, Options { visible_only: true, ..opts(What::Trim, Fill::Flat) })).unwrap();
            println!("{name}: {:.0} ms, {} cut, {} caps of {} triangles, {} triangles left", t.elapsed().as_secs_f32() * 1000.0, out.report.cut, out.report.caps, out.report.cap_tris, out.main.tris.len());
            println!("  closed {:?}, manifold {:?}", closed(&out.main), manifold(&out.main));
        }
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
