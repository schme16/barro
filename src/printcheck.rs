//! Print checks: what stops a model printing, found from the points and triangles alone (no window, no card), and meant to run on a
//! worker. Each check is its own pass so each can be timed and read on its own:
//!
//! 1. **Edges.** Every triangle edge goes in a table sorted by its two ends. An edge used by one triangle is **open** (the rim of a hole
//!    or a flap), by three or more is **non-manifold**, and by two that both run the same way round is a **conflict** (the two triangles
//!    disagree about which side is out, so one of them is flipped).
//! 2. **Holes.** The open edges, chained end to end the way the triangles have them, are the rings of the holes, and a ring is what
//!    `cap.rs` closes.
//! 3. **Points.** A point whose triangles fall into more than one fan, each fan joined across edges that touch the point, is pinched: two
//!    surfaces meet at it and no closer.
//! 4. **Parts and inside out.** Triangles joined across edges are a part; a closed part whose volume comes out negative is wound inside out.
//! 5. **Crossings.** Pairs of triangles that share no point and pass through one another, found through a tree of boxes (`bvh.rs`).
//! 6. **Walls.** From each point a ray goes inward, along the opposite of the normal, to the first triangle that faces away from it: how far
//!    that is is how thick the wall is there.
//!
//! Distances are in the model's own units; the window turns them to millimetres.

use glam::Vec3;
use rayon::prelude::*;

use crate::bvh::Bvh;
use crate::mesh::is_blank;

/// What the checks are asked.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// Walls thinner than this are found (the model's units).
    pub thin: f32,
    /// How far the rays go looking for the far side of a wall: so a wall up to this thick has a number to retint by (the model's units).
    pub reach: f32,
    pub crossings: bool,
    pub walls: bool,
}

/// A ring of open edges.
#[derive(Clone, Debug)]
pub struct Hole {
    /// The points going round, each edge as the triangle that uses it has it.
    pub ring: Vec<u32>,
    pub perimeter: f32,
    pub centre: Vec3,
    /// Whether the chain came back to where it started (a ring a cap can close).
    pub closed: bool,
}

/// How long each pass took, in milliseconds.
#[derive(Clone, Copy, Debug, Default)]
pub struct Times {
    pub edges: f32,
    pub points: f32,
    pub parts: f32,
    pub tree: f32,
    pub crossings: f32,
    pub walls: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub tris: usize,
    /// Edges used by one triangle, as the triangle has them.
    pub open: Vec<[u32; 2]>,
    pub holes: Vec<Hole>,
    pub nonmanifold: Vec<[u32; 2]>,
    /// Points where two surfaces meet and no closer, and that no non-manifold edge already names.
    pub pinched: Vec<u32>,
    /// Edges whose two triangles disagree about which side is out.
    pub conflicts: Vec<[u32; 2]>,
    /// How many separate parts there are, and which closed ones are wound inside out (as a triangle count each, and the volume).
    pub parts: usize,
    pub inside_out: Vec<InsideOut>,
    /// Pairs of triangles that pass through one another (up to `MAX_CROSSINGS`).
    pub crossings: Vec<[u32; 2]>,
    /// How thick the wall is at each point, or infinity where the ray found none within its reach.
    pub thickness: Vec<f32>,
    pub times: Times,
    /// How far the wall rays reached.
    pub reach: f32,
}

#[derive(Clone, Debug)]
pub struct InsideOut {
    pub tris: Vec<u32>,
    pub volume: f64,
}

/// The most crossing pairs listed; a model that crosses itself that much is a pile of pieces.
pub const MAX_CROSSINGS: usize = 200_000;

fn ms(t: std::time::Instant) -> f32 {
    t.elapsed().as_secs_f32() * 1000.0
}

/// One entry of the edge table: the edge's two ends in number order, and which corner of which triangle it is.
#[derive(Clone, Copy)]
struct Entry {
    key: u64,
    /// `tri * 3 + corner`.
    at: u32,
}

fn key_of(a: u32, b: u32) -> u64 {
    (a.min(b) as u64) << 32 | a.max(b) as u64
}

/// The model's edges sorted, and what each says (pass 1).
struct Edges {
    table: Vec<Entry>,
}

impl Edges {
    fn build(tris: &[[u32; 3]]) -> Edges {
        let mut table: Vec<Entry> = tris
            .par_iter()
            .enumerate()
            .flat_map_iter(|(t, tri)| {
                let live = !is_blank(*tri);
                (0..3).filter(move |_| live).map(move |k| Entry { key: key_of(tri[k], tri[(k + 1) % 3]), at: (t * 3 + k) as u32 })
            })
            .collect();
        table.par_sort_unstable_by_key(|e| (e.key, e.at));
        Edges { table }
    }

    /// Each run of the same edge: where it starts and ends in the table.
    fn runs(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        let t = &self.table;
        let mut i = 0;
        std::iter::from_fn(move || {
            if i >= t.len() {
                return None;
            }
            let start = i;
            while i < t.len() && t[i].key == t[start].key {
                i += 1;
            }
            Some((start, i))
        })
    }
}

/// The triangle's edge, from corner `k` to the next.
fn directed(tris: &[[u32; 3]], at: u32) -> [u32; 2] {
    let (t, k) = ((at / 3) as usize, (at % 3) as usize);
    [tris[t][k], tris[t][(k + 1) % 3]]
}

/// Runs the checks. `cancel` is looked at between passes and now and then inside them; true gives `None`.
pub fn check(pos: &[Vec3], tris: &[[u32; 3]], s: &Settings, say: &(dyn Fn(f32) + Sync), cancel: &(dyn Fn() -> bool + Sync)) -> Option<Report> {
    let mut r = Report { tris: tris.iter().filter(|t| !is_blank(**t)).count(), reach: s.reach, ..Report::default() };

    // 1 and 2: the edges and the rings.
    let t0 = std::time::Instant::now();
    let edges = Edges::build(tris);
    let mut groups_of_two: Vec<(usize, usize)> = Vec::new();
    for (a, b) in edges.runs() {
        match b - a {
            1 => r.open.push(directed(tris, edges.table[a].at)),
            2 => {
                groups_of_two.push((a, b));
                let (d0, d1) = (directed(tris, edges.table[a].at), directed(tris, edges.table[a + 1].at));
                // A closed surface has each edge once each way; the same way twice is a pair that disagrees.
                if d0 == d1 {
                    r.conflicts.push(d0);
                }
            }
            _ => r.nonmanifold.push(directed(tris, edges.table[a].at)),
        }
    }
    r.holes = rings(&r.open, pos);
    r.times.edges = ms(t0);
    say(0.1);
    if cancel() {
        return None;
    }

    // 3: pinched points.
    let t0 = std::time::Instant::now();
    r.pinched = pinched(pos.len(), tris, &r.nonmanifold);
    r.times.points = ms(t0);
    say(0.2);
    if cancel() {
        return None;
    }

    // 4: parts, and the closed ones wound inside out.
    let t0 = std::time::Instant::now();
    let (count, inside_out) = parts(pos, tris, &edges, &groups_of_two);
    r.parts = count;
    r.inside_out = inside_out;
    r.times.parts = ms(t0);
    drop(edges);
    say(0.3);
    if cancel() {
        return None;
    }

    if s.crossings || s.walls {
        let t0 = std::time::Instant::now();
        let bvh = Bvh::build(pos, tris);
        r.times.tree = ms(t0);
        say(0.5);
        if cancel() {
            return None;
        }
        if s.crossings {
            let t0 = std::time::Instant::now();
            r.crossings = crossings(pos, tris, &bvh, cancel);
            r.times.crossings = ms(t0);
            say(0.7);
            if cancel() {
                return None;
            }
        }
        if s.walls {
            let t0 = std::time::Instant::now();
            r.thickness = walls(pos, tris, &bvh, s.reach, cancel)?;
            r.times.walls = ms(t0);
        }
    }
    say(1.0);
    Some(r)
}

// ---------------------------------------------------------------------------------------------------------------------------------------
// Rings

/// Chains the open edges into rings. Each edge goes the way its triangle has it, so a ring follows them; one that reaches a point with
/// more than one way on takes the first unused, and a chain that ends where nothing carries on is kept as it is, not closed.
fn rings(open: &[[u32; 2]], pos: &[Vec3]) -> Vec<Hole> {
    use std::collections::HashMap;
    let mut from: HashMap<u32, Vec<usize>> = HashMap::with_capacity(open.len());
    for (i, e) in open.iter().enumerate() {
        from.entry(e[0]).or_default().push(i);
    }
    let mut used = vec![false; open.len()];
    let mut out = Vec::new();
    for start in 0..open.len() {
        if used[start] {
            continue;
        }
        used[start] = true;
        let mut ring = vec![open[start][0]];
        let mut at = open[start][1];
        let mut closed = false;
        loop {
            if at == ring[0] {
                closed = true;
                break;
            }
            ring.push(at);
            let next = from.get(&at).and_then(|v| v.iter().copied().find(|&i| !used[i]));
            match next {
                Some(i) => {
                    used[i] = true;
                    at = open[i][1];
                }
                None => break,
            }
        }
        let n = ring.len();
        let perimeter: f32 = (0..if closed { n } else { n - 1 }).map(|i| (pos[ring[i] as usize] - pos[ring[(i + 1) % n] as usize]).length()).sum();
        let centre = ring.iter().map(|&v| pos[v as usize]).sum::<Vec3>() / n as f32;
        out.push(Hole { ring, perimeter, centre, closed });
    }
    // The biggest first.
    out.sort_by(|a, b| b.perimeter.total_cmp(&a.perimeter));
    out
}

// ---------------------------------------------------------------------------------------------------------------------------------------
// Points

/// Points whose triangles are in more than one fan (the ones a non-manifold edge already names are left out).
fn pinched(n: usize, tris: &[[u32; 3]], nonmanifold: &[[u32; 2]]) -> Vec<u32> {
    // The triangles round each point, by counting.
    let mut start = vec![0u32; n + 1];
    for t in tris.iter().filter(|t| !is_blank(**t)) {
        for &v in t {
            start[v as usize + 1] += 1;
        }
    }
    for i in 0..n {
        start[i + 1] += start[i];
    }
    let mut fill = start.clone();
    let mut list = vec![0u32; start[n] as usize];
    for (ti, t) in tris.iter().enumerate() {
        if is_blank(*t) {
            continue;
        }
        for &v in t {
            list[fill[v as usize] as usize] = ti as u32;
            fill[v as usize] += 1;
        }
    }
    let mut named = vec![false; n];
    for e in nonmanifold {
        named[e[0] as usize] = true;
        named[e[1] as usize] = true;
    }
    (0..n as u32)
        .into_par_iter()
        .filter(|&v| {
            if named[v as usize] {
                return false;
            }
            let ts = &list[start[v as usize] as usize..start[v as usize + 1] as usize];
            if ts.len() < 2 {
                return false;
            }
            fans(v, ts, tris) > 1
        })
        .collect()
}

/// How many fans the triangles `ts` of point `v` make: two are in one when they share an edge that goes through `v`.
fn fans(v: u32, ts: &[u32], tris: &[[u32; 3]]) -> usize {
    let others: Vec<[u32; 2]> = ts
        .iter()
        .map(|&t| {
            let c = tris[t as usize];
            let mut o = [0u32; 2];
            let mut k = 0;
            for &x in &c {
                if x != v && k < 2 {
                    o[k] = x;
                    k += 1;
                }
            }
            o
        })
        .collect();
    let mut parent: Vec<usize> = (0..ts.len()).collect();
    fn find(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    for i in 0..ts.len() {
        for j in i + 1..ts.len() {
            if others[i].iter().any(|a| others[j].contains(a)) {
                let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                parent[a] = b;
            }
        }
    }
    (0..ts.len()).filter(|&i| find(&mut parent, i) == i).count()
}

// ---------------------------------------------------------------------------------------------------------------------------------------
// Parts

/// How many parts the triangles make (joined across edges two of them share), and the closed ones that are inside out.
fn parts(pos: &[Vec3], tris: &[[u32; 3]], edges: &Edges, pairs: &[(usize, usize)]) -> (usize, Vec<InsideOut>) {
    let n = tris.len();
    let mut parent: Vec<u32> = (0..n as u32).collect();
    fn find(p: &mut [u32], mut i: u32) -> u32 {
        while p[i as usize] != i {
            p[i as usize] = p[p[i as usize] as usize];
            i = p[i as usize];
        }
        i
    }
    // Every edge joins every triangle that uses it (an open edge has one, a non-manifold edge more than two: it joins them all).
    for (a, b) in edges.runs() {
        let first = edges.table[a].at / 3;
        for e in &edges.table[a + 1..b] {
            let (x, y) = (find(&mut parent, first), find(&mut parent, e.at / 3));
            if x != y {
                parent[x as usize] = y;
            }
        }
    }
    let _ = pairs;
    let root: Vec<u32> = (0..n as u32).map(|t| if is_blank(tris[t as usize]) { u32::MAX } else { find(&mut parent, t) }).collect();
    let mut volume = std::collections::HashMap::<u32, f64>::new();
    let mut count = std::collections::HashMap::<u32, usize>::new();
    for (t, tri) in tris.iter().enumerate() {
        if root[t] == u32::MAX {
            continue;
        }
        let [a, b, c] = tri.map(|v| pos[v as usize].as_dvec3());
        *volume.entry(root[t]).or_default() += a.dot(b.cross(c)) / 6.0;
        *count.entry(root[t]).or_default() += 1;
    }
    // A part with an open edge or a non-manifold one has no volume to speak of.
    let mut loose = std::collections::HashSet::new();
    for (a, b) in edges.runs() {
        if b - a != 2 {
            loose.insert(root[(edges.table[a].at / 3) as usize]);
        }
    }
    let inside: Vec<u32> = volume.iter().filter(|(r, v)| **v < 0.0 && !loose.contains(r)).map(|(r, _)| *r).collect();
    let out = inside
        .into_iter()
        .map(|r| InsideOut { tris: (0..n as u32).filter(|&t| root[t as usize] == r).collect(), volume: volume[&r] })
        .collect();
    (count.len(), out)
}

// ---------------------------------------------------------------------------------------------------------------------------------------
// Crossings

/// Pairs of triangles with no point in common that pass through one another.
fn crossings(pos: &[Vec3], tris: &[[u32; 3]], bvh: &Bvh, cancel: &(dyn Fn() -> bool + Sync)) -> Vec<[u32; 2]> {
    let found = std::sync::atomic::AtomicUsize::new(0);
    let hits: Vec<Vec<[u32; 2]>> = tris
        .par_chunks(8192)
        .enumerate()
        .map(|(ci, chunk)| {
            let mut out = Vec::new();
            if cancel() || found.load(std::sync::atomic::Ordering::Relaxed) >= MAX_CROSSINGS {
                return out;
            }
            for (k, t) in chunk.iter().enumerate() {
                let ti = (ci * 8192 + k) as u32;
                if is_blank(*t) {
                    continue;
                }
                let a = t.map(|v| pos[v as usize]);
                let (lo, hi) = (a[0].min(a[1]).min(a[2]), a[0].max(a[1]).max(a[2]));
                bvh.overlapping(lo, hi, |u| {
                    if u <= ti {
                        return;
                    }
                    let tu = tris[u as usize];
                    if tu.iter().any(|v| t.contains(v)) {
                        return;
                    }
                    if tri_tri(a, tu.map(|v| pos[v as usize])) {
                        out.push([ti, u]);
                    }
                });
            }
            found.fetch_add(out.len(), std::sync::atomic::Ordering::Relaxed);
            out
        })
        .collect();
    let mut all: Vec<[u32; 2]> = hits.into_iter().flatten().collect();
    all.truncate(MAX_CROSSINGS);
    all
}

/// Whether two triangles pass through one another along a stretch of line (Moller's test; ones lying in one plane, or only touching, are not counted).
pub fn tri_tri(p: [Vec3; 3], q: [Vec3; 3]) -> bool {
    let scale = [p[1] - p[0], p[2] - p[0], q[1] - q[0], q[2] - q[0]].iter().map(|e| e.length()).fold(0.0, f32::max).max(1e-20);
    let eps = scale * 1e-6;
    let n2 = (q[1] - q[0]).cross(q[2] - q[0]);
    let n1 = (p[1] - p[0]).cross(p[2] - p[0]);
    let (l1, l2) = (n1.length(), n2.length());
    if l1 < 1e-20 || l2 < 1e-20 {
        return false;
    }
    let snap = |d: f32| if d.abs() <= eps { 0.0 } else { d };
    let dp = p.map(|x| snap(n2.dot(x - q[0]) / l2));
    // Each has to have corners strictly on both sides of the other's plane: one that only reaches it, or lies along it, touches and doesn't pass through.
    let both = |d: [f32; 3]| d.iter().any(|&x| x > 0.0) && d.iter().any(|&x| x < 0.0);
    if !both(dp) {
        return false;
    }
    let dq = q.map(|x| snap(n1.dot(x - p[0]) / l1));
    if !both(dq) {
        return false;
    }
    let line = n1.cross(n2);
    let axis = if line.x.abs() >= line.y.abs() && line.x.abs() >= line.z.abs() { 0 } else if line.y.abs() >= line.z.abs() { 1 } else { 2 };
    let proj = |v: Vec3| v[axis];
    let (Some(a), Some(b)) = (interval(p.map(proj), dp), interval(q.map(proj), dq)) else { return false };
    a.1.min(b.1) - a.0.max(b.0) > eps
}

/// Where a triangle (its corners' places along the line, and their distances to the other's plane) crosses that plane, as the two ends of
/// the stretch of the line it covers.
fn interval(p: [f32; 3], d: [f32; 3]) -> Option<(f32, f32)> {
    // The corner on its own side of the plane.
    let (i, j, k) = if d[0] * d[1] > 0.0 {
        (2, 0, 1)
    } else if d[0] * d[2] > 0.0 {
        (1, 0, 2)
    } else if d[1] * d[2] > 0.0 || d[0] != 0.0 {
        (0, 1, 2)
    } else if d[1] != 0.0 {
        (1, 0, 2)
    } else if d[2] != 0.0 {
        (2, 0, 1)
    } else {
        return None;
    };
    let at = |a: usize, b: usize| p[a] + (p[b] - p[a]) * d[a] / (d[a] - d[b]);
    let (x, y) = (at(i, j), at(i, k));
    Some((x.min(y), x.max(y)))
}

// ---------------------------------------------------------------------------------------------------------------------------------------
// Walls

/// How thick the wall is at each point: how far inward, along the opposite of the normal, to the first triangle that faces away.
/// The wall thickness at each point alone (by an inward ray as far as `reach`; infinity where there is no far side), for what only wants that.
pub fn wall_thickness(pos: &[Vec3], tris: &[[u32; 3]], reach: f32, cancel: &(dyn Fn() -> bool + Sync)) -> Option<Vec<f32>> {
    let bvh = Bvh::build(pos, tris);
    walls(pos, tris, &bvh, reach, cancel)
}

fn walls(pos: &[Vec3], tris: &[[u32; 3]], bvh: &Bvh, reach: f32, cancel: &(dyn Fn() -> bool + Sync)) -> Option<Vec<f32>> {
    let normals = vertex_normals(pos, tris);
    let mut used = vec![false; pos.len()];
    for t in tris.iter().filter(|t| !is_blank(**t)) {
        for &v in t {
            used[v as usize] = true;
        }
    }
    let scale = {
        let (lo, hi) = bvh.bounds();
        (hi - lo).length().max(1e-20)
    };
    let step = scale * 1e-5;
    // The triangles of each point, so the ray doesn't hit the ones it starts on.
    let mut start = vec![0u32; pos.len() + 1];
    for t in tris.iter().filter(|t| !is_blank(**t)) {
        for &v in t {
            start[v as usize + 1] += 1;
        }
    }
    for i in 0..pos.len() {
        start[i + 1] += start[i];
    }
    let mut fill = start.clone();
    let mut list = vec![0u32; start[pos.len()] as usize];
    for (ti, t) in tris.iter().enumerate() {
        if is_blank(*t) {
            continue;
        }
        for &v in t {
            list[fill[v as usize] as usize] = ti as u32;
            fill[v as usize] += 1;
        }
    }
    let out: Vec<f32> = (0..pos.len())
        .into_par_iter()
        .map(|v| {
            if !used[v] || normals[v] == Vec3::ZERO {
                return f32::INFINITY;
            }
            if v % 4096 == 0 && cancel() {
                return f32::INFINITY;
            }
            let dir = -normals[v];
            let origin = pos[v] + dir * step;
            let mine = &list[start[v] as usize..start[v + 1] as usize];
            let skip = |t: u32| {
                if mine.contains(&t) {
                    return true;
                }
                let [a, b, c] = tris[t as usize].map(|i| pos[i as usize]);
                // Only a wall seen from inside (one that faces away along the ray) is the far side of this one.
                (b - a).cross(c - a).normalize_or_zero().dot(dir) < 0.05
            };
            bvh.ray(origin, dir, reach, skip).map_or(f32::INFINITY, |h| h.t + step)
        })
        .collect();
    if cancel() {
        return None;
    }
    Some(out)
}

/// Each point's normal: the triangles round it, weighted by their area. Points no triangle uses have none (zero).
pub fn vertex_normals(pos: &[Vec3], tris: &[[u32; 3]]) -> Vec<Vec3> {
    let mut n = vec![Vec3::ZERO; pos.len()];
    for t in tris.iter().filter(|t| !is_blank(**t)) {
        let [a, b, c] = t.map(|v| pos[v as usize]);
        let f = (b - a).cross(c - a);
        for &v in t {
            n[v as usize] += f;
        }
    }
    n.par_iter_mut().for_each(|v| *v = v.normalize_or_zero());
    n
}

// ---------------------------------------------------------------------------------------------------------------------------------------
// What to show and where

/// The slots the tint uses on the card (see `check_tint` in `clay.wgsl`): 1 to 200 a wall's heat, then a fixed one for each of the others.
pub const SLOT_FLIPPED: u8 = 241;
pub const SLOT_NONMANIFOLD: u8 = 242;
pub const SLOT_CROSSING: u8 = 243;
pub const SLOT_HOLE: u8 = 244;
/// The hottest a wall's heat goes.
pub const HEAT_TOP: u8 = 200;

/// Which kinds are drawn: a bit each (the same numbers `check_tint` tests).
pub const SHOW_WALLS: u32 = 1;
pub const SHOW_HOLES: u32 = 2;
pub const SHOW_NONMANIFOLD: u32 = 4;
pub const SHOW_FLIPPED: u32 = 8;
pub const SHOW_CROSSINGS: u32 = 16;

/// A colour for the panel's swatches that matches the shader's, by the tint slot.
pub fn colour_of(slot: u8) -> [u8; 3] {
    match slot {
        SLOT_FLIPPED => [51, 115, 255],
        SLOT_NONMANIFOLD => [217, 64, 242],
        SLOT_CROSSING => [255, 140, 0],
        SLOT_HOLE => [13, 242, 217],
        s => {
            let t = (s.saturating_sub(1)) as f32 / 199.0;
            let k = t * t * (3.0 - 2.0 * t);
            let mix = |a: f32, b: f32| ((a + (b - a) * k) * 255.0) as u8;
            [mix(1.0, 0.9), mix(0.78, 0.05), mix(0.1, 0.05)]
        }
    }
}

/// The tint of every point: a slot each, 0 for none. The marks (holes, non-manifold, flipped, crossing) go on the point and the ring of points
/// round it (so they read at any distance); a wall's heat goes by how far under `thin` it is (the thinnest is the hottest).
pub fn tint(r: &Report, n: usize, tris: &[[u32; 3]], thin: f32) -> Vec<u8> {
    let mut out = vec![0u8; n];
    if !r.thickness.is_empty() && thin > 0.0 {
        out.par_iter_mut().zip(r.thickness.par_iter()).for_each(|(o, &t)| {
            if t < thin {
                let heat = 1.0 - (t / thin).clamp(0.0, 1.0);
                *o = 1 + (heat * (HEAT_TOP - 1) as f32).round() as u8;
            }
        });
    }
    let mut marks: Vec<(u8, Vec<u32>)> = Vec::new();
    marks.push((SLOT_FLIPPED, r.conflicts.iter().flat_map(|e| *e).chain(r.inside_out.iter().flat_map(|p| p.tris.iter().flat_map(|&t| tris[t as usize]))).collect()));
    marks.push((SLOT_CROSSING, r.crossings.iter().flat_map(|p| p.iter().flat_map(|&t| tris[t as usize])).collect()));
    marks.push((SLOT_HOLE, r.open.iter().flat_map(|e| *e).collect()));
    marks.push((SLOT_NONMANIFOLD, r.nonmanifold.iter().flat_map(|e| *e).chain(r.pinched.iter().copied()).collect()));
    for (slot, verts) in marks {
        for v in verts {
            if let Some(o) = out.get_mut(v as usize) {
                *o = slot;
            }
        }
    }
    out
}

/// One place to step to: where, how far across it is, and what to say of it.
#[derive(Clone, Debug)]
pub struct Place {
    pub at: Vec3,
    pub size: f32,
    pub what: String,
}

/// The thin patches: points under `thin`, joined across the edges of `tris`, as a place each (the thinnest first).
pub fn thin_places(r: &Report, tris: &[[u32; 3]], pos: &[Vec3], thin: f32) -> Vec<(Place, f32, Vec<u32>)> {
    if r.thickness.is_empty() {
        return Vec::new();
    }
    let n = pos.len();
    let is_thin = |v: usize| r.thickness.get(v).is_some_and(|&t| t < thin);
    let mut parent: Vec<u32> = (0..n as u32).collect();
    fn find(p: &mut [u32], mut i: u32) -> u32 {
        while p[i as usize] != i {
            p[i as usize] = p[p[i as usize] as usize];
            i = p[i as usize];
        }
        i
    }
    for t in tris.iter().filter(|t| !is_blank(**t)) {
        for k in 0..3 {
            let (a, b) = (t[k] as usize, t[(k + 1) % 3] as usize);
            if is_thin(a) && is_thin(b) {
                let (x, y) = (find(&mut parent, a as u32), find(&mut parent, b as u32));
                if x != y {
                    parent[x as usize] = y;
                }
            }
        }
    }
    let mut groups = std::collections::HashMap::<u32, Vec<u32>>::new();
    for v in 0..n {
        if is_thin(v) {
            let root = find(&mut parent, v as u32);
            groups.entry(root).or_default().push(v as u32);
        }
    }
    let mut out: Vec<(Place, f32, Vec<u32>)> = groups
        .into_values()
        .map(|vs| {
            let thinnest = vs.iter().map(|&v| r.thickness[v as usize]).fold(f32::INFINITY, f32::min);
            let centre = vs.iter().map(|&v| pos[v as usize]).sum::<Vec3>() / vs.len() as f32;
            let size = vs.iter().map(|&v| (pos[v as usize] - centre).length()).fold(0.0, f32::max);
            (Place { at: centre, size, what: String::new() }, thinnest, vs)
        })
        .collect();
    out.sort_by(|a, b| a.1.total_cmp(&b.1));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        Settings { thin: 1.0, reach: 4.0, crossings: true, walls: true }
    }

    fn run(pos: &[Vec3], tris: &[[u32; 3]]) -> Report {
        check(pos, tris, &settings(), &|_| {}, &|| false).unwrap()
    }

    /// A box with sides `s`, outward facing, from `at`.
    fn cuboid(at: Vec3, s: Vec3) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let pos: Vec<Vec3> = (0..8).map(|i| at + Vec3::new((i & 1) as f32, (i >> 1 & 1) as f32, (i >> 2 & 1) as f32) * s).collect();
        let quads = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        let mut tris = Vec::new();
        for q in quads {
            tris.push([q[0], q[1], q[2]]);
            tris.push([q[0], q[2], q[3]]);
        }
        (pos, tris)
    }

    #[test]
    fn a_closed_solid_has_nothing_wrong_with_it() {
        let (pos, tris) = cuboid(Vec3::ZERO, Vec3::splat(10.0));
        let r = run(&pos, &tris);
        assert!(r.open.is_empty() && r.nonmanifold.is_empty() && r.pinched.is_empty() && r.conflicts.is_empty() && r.crossings.is_empty());
        assert!(r.holes.is_empty() && r.inside_out.is_empty());
        assert_eq!(r.parts, 1);
        // 10 thick everywhere: nothing under 1.
        assert!(r.thickness.iter().all(|&t| t > 1.0), "{:?}", r.thickness);
    }

    #[test]
    fn a_missing_triangle_is_a_hole_of_three_edges_that_chains_into_a_ring() {
        let (pos, mut tris) = cuboid(Vec3::ZERO, Vec3::splat(10.0));
        tris.remove(3);
        let r = run(&pos, &tris);
        assert_eq!(r.open.len(), 3);
        assert_eq!(r.holes.len(), 1);
        assert!(r.holes[0].closed && r.holes[0].ring.len() == 3 && r.holes[0].perimeter > 20.0);
    }

    #[test]
    fn two_triangles_that_disagree_are_a_conflict_and_three_on_an_edge_are_non_manifold() {
        let (pos, mut tris) = cuboid(Vec3::ZERO, Vec3::splat(10.0));
        tris[0].swap(1, 2);
        let r = run(&pos, &tris);
        assert!(!r.conflicts.is_empty());
        // A fin: a third triangle on an edge two already use.
        let (mut pos, tris) = cuboid(Vec3::ZERO, Vec3::splat(10.0));
        let mut tris = tris;
        let e = [tris[0][0], tris[0][1]];
        pos.push(Vec3::new(-5.0, -5.0, -5.0));
        tris.push([e[0], e[1], pos.len() as u32 - 1]);
        let r = run(&pos, &tris);
        assert!(!r.nonmanifold.is_empty());
    }

    #[test]
    fn two_solids_that_meet_at_one_point_pinch_there() {
        // Two cubes sharing the one corner point (a bow tie of solids).
        let (mut pos, mut tris) = cuboid(Vec3::ZERO, Vec3::splat(10.0));
        let (pos2, tris2) = cuboid(Vec3::splat(10.0), Vec3::splat(10.0));
        let corner = 7u32;
        let base = pos.len() as u32;
        let remap = |v: u32| if v == 0 { corner } else { base + v - 1 };
        pos.extend(pos2.iter().skip(1));
        tris.extend(tris2.iter().map(|t| t.map(remap)));
        let r = run(&pos, &tris);
        assert_eq!(r.pinched, vec![corner]);
        // They share a point and no edge, so they are two parts that meet.
        assert_eq!(r.parts, 2);
    }

    #[test]
    fn a_thin_plate_shows_its_thickness_and_a_solid_one_does_not() {
        let (pos, tris) = cuboid(Vec3::ZERO, Vec3::new(20.0, 0.4, 20.0));
        let r = run(&pos, &tris);
        assert!(r.thickness.iter().all(|&t| (t - 0.4).abs() < 0.05 || !t.is_finite()), "{:?}", r.thickness);
        assert!(r.thickness.iter().any(|&t| t < 1.0));
        let t = tint(&r, pos.len(), &tris, 1.0);
        assert!(t.iter().all(|&s| s > 0 && s <= HEAT_TOP), "{t:?}");
    }

    #[test]
    fn solids_through_one_another_cross_and_apart_they_do_not() {
        let (mut pos, mut tris) = cuboid(Vec3::ZERO, Vec3::splat(10.0));
        let (p2, t2) = cuboid(Vec3::new(5.0, 5.0, 5.0), Vec3::splat(10.0));
        let base = pos.len() as u32;
        pos.extend(p2);
        tris.extend(t2.iter().map(|t| t.map(|v| v + base)));
        let r = run(&pos, &tris);
        assert!(!r.crossings.is_empty());
        assert_eq!(r.parts, 2);
        // Moved apart they don't, and a box just touching along a face doesn't either.
        for off in [Vec3::new(30.0, 0.0, 0.0), Vec3::new(10.0, 0.0, 0.0)] {
            let (mut pos, mut tris) = cuboid(Vec3::ZERO, Vec3::splat(10.0));
            let (p2, t2) = cuboid(off, Vec3::splat(10.0));
            let base = pos.len() as u32;
            pos.extend(p2);
            tris.extend(t2.iter().map(|t| t.map(|v| v + base)));
            assert!(run(&pos, &tris).crossings.is_empty(), "{off}");
        }
    }

    #[test]
    fn a_closed_part_wound_inside_out_is_found_and_the_other_is_not() {
        let (mut pos, mut tris) = cuboid(Vec3::ZERO, Vec3::splat(10.0));
        let (p2, mut t2) = cuboid(Vec3::new(30.0, 0.0, 0.0), Vec3::splat(10.0));
        for t in &mut t2 {
            t.swap(1, 2);
        }
        let base = pos.len() as u32;
        pos.extend(p2);
        tris.extend(t2.iter().map(|t| t.map(|v| v + base)));
        let r = run(&pos, &tris);
        assert_eq!(r.inside_out.len(), 1);
        assert_eq!(r.inside_out[0].tris.len(), 12);
        assert!(r.inside_out[0].tris.iter().all(|&t| t >= 12));
    }

    #[test]
    fn a_sphere_with_a_lumpy_surface_is_clean_and_thick() {
        let (pos, tris) = crate::bvh::blob(3);
        let r = run(&pos, &tris);
        assert!(r.open.is_empty() && r.nonmanifold.is_empty() && r.conflicts.is_empty() && r.pinched.is_empty());
        assert!(r.thickness.iter().all(|&t| t > 8.0 || !t.is_finite()), "min {}", r.thickness.iter().copied().fold(f32::MAX, f32::min));
    }

    #[test]
    fn the_triangle_test_calls_a_clear_crossing_a_crossing_and_a_graze_not() {
        let a = [Vec3::new(0.0, 0.0, 0.0), Vec3::new(4.0, 0.0, 0.0), Vec3::new(0.0, 4.0, 0.0)];
        let through = [Vec3::new(1.0, 1.0, -1.0), Vec3::new(1.0, 1.0, 1.0), Vec3::new(3.0, -2.0, 0.5)];
        assert!(tri_tri(a, through));
        let above = [Vec3::new(1.0, 1.0, 1.0), Vec3::new(2.0, 1.0, 2.0), Vec3::new(1.0, 2.0, 3.0)];
        assert!(!tri_tri(a, above));
        // Touching a corner only.
        let touch = [Vec3::new(0.0, 0.0, 0.0), Vec3::new(-1.0, 0.0, 1.0), Vec3::new(0.0, -1.0, 1.0)];
        assert!(!tri_tri(a, touch));
    }

    /// `cargo test --release print_check_timing -- --ignored --nocapture`: each check's time on a lumpy sphere of 330 thousand, 1.3 and 5.2 million
    /// triangles (a hole cut in it, and a thin skin: its radius is 30 and the wall limit 1, so the walls ray has real work).
    #[test]
    #[ignore]
    fn print_check_timing() {
        for level in [7u32, 8, 9] {
            let m = crate::mesh::SculptMesh::icosphere(level, 30.0);
            let pos: Vec<Vec3> = m.pos.iter().enumerate().map(|(i, p)| *p * (1.0 + 0.03 * ((i as f32) * 0.011).sin() * (p.y * 0.3).cos())).collect();
            let mut tris = m.tris.to_vec();
            // A hole: the triangles under a cap of the sphere.
            tris.retain(|t| pos[t[0] as usize].y < 28.0);
            let t = std::time::Instant::now();
            let r = check(&pos, &tris, &Settings { thin: 1.0, reach: 4.0, crossings: true, walls: true }, &|_| {}, &|| false).unwrap();
            let t = &r.times;
            println!(
                "{} tris: edges+rings {:.0} ms, points {:.0}, parts {:.0}, tree {:.0}, crossings {:.0}, walls {:.0}; all {:.0} ms; {} open edges in {} holes, {} crossings",
                crate::io::group_digits(r.tris),
                t.edges,
                t.points,
                t.parts,
                t.tree,
                t.crossings,
                t.walls,
                t.edges + t.points + t.parts + t.tree + t.crossings + t.walls,
                r.open.len(),
                r.holes.len(),
                r.crossings.len()
            );
        }
        // A hollow ball with a 0.6 wall: every wall ray hits.
        for level in [7u32, 8] {
            let m = crate::mesh::SculptMesh::icosphere(level, 30.0);
            let mut pos: Vec<Vec3> = m.pos.clone();
            let n = pos.len() as u32;
            pos.extend(m.pos.iter().map(|p| *p * (29.4 / 30.0)));
            let mut tris = m.tris.to_vec();
            tris.extend(m.tris.iter().map(|t| [t[0] + n, t[2] + n, t[1] + n]));
            let r = check(&pos, &tris, &Settings { thin: 1.0, reach: 4.0, crossings: true, walls: true }, &|_| {}, &|| false).unwrap();
            let thin = r.thickness.iter().filter(|&&t| t < 1.0).count();
            println!("hollow {} tris: tree {:.0} ms, crossings {:.0}, walls {:.0}; {} of {} points under 1", crate::io::group_digits(r.tris), r.times.tree, r.times.crossings, r.times.walls, thin, pos.len());
        }
    }
}
