//! Lines drawn on the clay: a path along the model's edges, picked by hand, that something else takes as a rule.
//!
//! **One kind of line, two purposes.** A line is a chain of the model's points, each joined to the next by an edge of the mesh, so it is
//! always a path the model really has. What it is *for* is a flag on it ([`Purpose`]): a **guide** is a line the quad retopology
//! (`retopo.rs`) holds to, so a loop of its edges follows a mouth or an eye; a **seam** is a line the game export's unwrap (`rebake.rs`,
//! `Seams::edges`) cuts along, so no chart crosses it. They are the same data because they are drawn the same way, snapped the same way,
//! kept, undone and saved the same way, and a line is as likely to be wanted as both as as one: the flag is the only difference, and a
//! second type would have had a second tool, a second chunk and a second undo for nothing. The tool draws in the purpose in hand and the
//! colour says which is which.
//!
//! **Kept on the model**, by point number (`SculptMesh::lines`), so a line follows the points as they are sculpted and costs nothing but
//! its own few numbers. Each line also keeps where its points stood when it was last looked at (`at`), which is what it is rebuilt from
//! when the points are renumbered:
//!
//! - Sculpting, painting, masking, layers, undo of a stroke: the line stays, and follows.
//! - Dynamic topology that splits an edge of the line: the line is snapped again from where its points are, and takes the new point.
//! - A step that builds the model again (a remesh, a decimate, a quad retopology, a level, a boolean) and its undo: the line is snapped
//!   again, by position, to the nearest points of the new mesh and joined by the shortest edge path. A line more than a couple of
//!   edges from the new surface (the model changed shape) is cut there or dropped.
//! - A different model (new, opened): none.
//!
//! **Used by position.** What takes a line in (the retopology, the export) is given the line's polyline in space and snaps it to *its*
//! mesh with [`snap`], because the mesh it works on is a copy with its own numbering (a decimated low, a retopology's working copy, the
//! top level of the model's levels).
//!
//! Nothing here touches the window or the card.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use glam::Vec3;
use serde::{Deserialize, Serialize};

use crate::mesh::{SculptMesh, is_blank};

/// What a line is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Purpose {
    /// Quad retopology puts an edge loop along it.
    Guide,
    /// The bake export's unwrap cuts along it.
    Seam,
}

impl Purpose {
    pub fn name(self) -> &'static str {
        match self {
            Purpose::Guide => "Guide",
            Purpose::Seam => "Seam",
        }
    }
}

/// A line on the model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub purpose: Purpose,
    /// The points it runs through, each joined to the next by an edge. The same point first and last makes it a loop.
    pub pts: Vec<u32>,
    /// Where each stood when the line was last made or looked at.
    pub at: Vec<[f32; 3]>,
}

impl Line {
    pub fn new(purpose: Purpose, pts: Vec<u32>, net: &impl Net) -> Line {
        let at = pts.iter().map(|&v| net.at(v).to_array()).collect();
        Line { purpose, pts, at }
    }

    pub fn closed(&self) -> bool {
        self.pts.len() > 2 && self.pts.first() == self.pts.last()
    }

    /// Where it runs now, as the points stand in `net`.
    pub fn polyline(&self, net: &impl Net) -> Vec<Vec3> {
        self.pts.iter().map(|&v| if (v as usize) < net.count() { net.at(v) } else { Vec3::ZERO }).collect()
    }

    /// Where it stood when it was last looked at.
    pub fn stood(&self) -> Vec<Vec3> {
        self.at.iter().map(|&a| Vec3::from(a)).collect()
    }

    /// Whether every point is still there and joined to the next by an edge (dynamic topology and a rebuilt model break it).
    pub fn intact(&self, net: &impl Net) -> bool {
        self.pts.len() >= 2 && self.pts.len() == self.at.len() && self.pts.iter().all(|&v| (v as usize) < net.count() && !net.links(v).is_empty()) && self.pts.windows(2).all(|w| net.links(w[0]).contains(&w[1]))
    }
}

// ---------------------------------------------------------------------------------------------
// The mesh as a graph

/// What the paths need of a mesh: where its points are and which are joined.
pub trait Net {
    fn count(&self) -> usize;
    fn at(&self, v: u32) -> Vec3;
    /// The points joined to `v` by an edge (none for a point no triangle uses).
    fn links(&self, v: u32) -> &[u32];
    /// The point nearest `p` and how far it is, if there is one.
    fn nearest(&self, p: Vec3) -> Option<(u32, f32)>;
}

impl Net for SculptMesh {
    fn count(&self) -> usize {
        self.pos.len()
    }

    fn at(&self, v: u32) -> Vec3 {
        self.pos[v as usize]
    }

    fn links(&self, v: u32) -> &[u32] {
        self.adj.neighbours(v)
    }

    /// Looks at the pages nearest first, and stops at the first the best so far is nearer than: a handful of pages whatever the model's size.
    fn nearest(&self, p: Vec3) -> Option<(u32, f32)> {
        let mut order: Vec<(f32, usize)> = self.pages.iter().enumerate().filter(|(_, b)| b.min.cmple(b.max).all()).map(|(i, b)| {
            let d = (b.min - p).max(Vec3::ZERO).max(p - b.max).max(Vec3::ZERO);
            (d.length_squared(), i)
        }).collect();
        order.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let mut best: Option<(u32, f32)> = None;
        for (d2, page) in order {
            if best.is_some_and(|(_, b)| d2 > b) {
                break;
            }
            for v in self.page_range(page) {
                if self.adj.alive(v as u32) {
                    let d = (self.pos[v] - p).length_squared();
                    if best.is_none_or(|(_, b)| d < b) {
                        best = Some((v as u32, d));
                    }
                }
            }
        }
        best.map(|(v, d)| (v, d.sqrt()))
    }
}

/// A copy of a model's points and triangles as a graph: for what works on a mesh that is not the window's (a retopology's working copy, a low).
pub struct Plain<'a> {
    pos: &'a [Vec3],
    start: Vec<u32>,
    items: Vec<u32>,
    tree: crate::bvh::Bvh<'a>,
    tris: &'a [[u32; 3]],
    /// The mean length of an edge, which is what reaches are counted in.
    pub edge: f32,
}

impl<'a> Plain<'a> {
    pub fn of(pos: &'a [Vec3], tris: &'a [[u32; 3]]) -> Plain<'a> {
        let mut pairs: Vec<(u32, u32)> = Vec::with_capacity(tris.len() * 6);
        for t in tris.iter().filter(|t| !is_blank(**t)) {
            for k in 0..3 {
                pairs.push((t[k], t[(k + 1) % 3]));
                pairs.push((t[(k + 1) % 3], t[k]));
            }
        }
        pairs.sort_unstable();
        pairs.dedup();
        let mut start = vec![0u32; pos.len() + 1];
        for &(a, _) in &pairs {
            start[a as usize + 1] += 1;
        }
        for i in 0..pos.len() {
            start[i + 1] += start[i];
        }
        let items = pairs.iter().map(|p| p.1).collect();
        let (mut sum, mut n) = (0.0f64, 0usize);
        for &(a, b) in pairs.iter().filter(|p| p.0 < p.1) {
            sum += (pos[a as usize] - pos[b as usize]).length() as f64;
            n += 1;
        }
        Plain { pos, start, items, tree: crate::bvh::Bvh::build(pos, tris), tris, edge: if n > 0 { (sum / n as f64) as f32 } else { 0.0 } }
    }
}

impl Net for Plain<'_> {
    fn count(&self) -> usize {
        self.pos.len()
    }

    fn at(&self, v: u32) -> Vec3 {
        self.pos[v as usize]
    }

    fn links(&self, v: u32) -> &[u32] {
        &self.items[self.start[v as usize] as usize..self.start[v as usize + 1] as usize]
    }

    fn nearest(&self, p: Vec3) -> Option<(u32, f32)> {
        let near = self.tree.nearest(p, f32::INFINITY, |_| false)?;
        let tri = self.tris[near.tri as usize];
        tri.iter().map(|&v| (v, (self.pos[v as usize] - p).length())).min_by(|a, b| a.1.total_cmp(&b.1))
    }
}

// ---------------------------------------------------------------------------------------------
// Paths

/// The most points a path search looks at before it gives up (a model whose two points are not joined would otherwise walk all of it).
const SEARCH_MOST: usize = 4_000_000;

/// The shortest way along the model's edges from `from` to `to` (both included), or none if they aren't joined. An A* search, so it looks
/// mostly where the answer is, whatever the size of the model.
pub fn edge_path(net: &impl Net, from: u32, to: u32) -> Option<Vec<u32>> {
    let n = net.count() as u32;
    if from >= n || to >= n {
        return None;
    }
    if from == to {
        return Some(vec![from]);
    }
    let goal = net.at(to);
    // The cost so far and the point it came from. Costs are positive, so their bits order as the numbers do.
    let mut known: HashMap<u32, (f32, u32)> = HashMap::new();
    let mut heap: BinaryHeap<Reverse<(u32, u32)>> = BinaryHeap::new();
    known.insert(from, (0.0, from));
    heap.push(Reverse(((net.at(from) - goal).length().to_bits(), from)));
    let mut looked = 0usize;
    while let Some(Reverse((_, v))) = heap.pop() {
        if v == to {
            let mut path = vec![to];
            let mut at = to;
            while at != from {
                at = known[&at].1;
                path.push(at);
            }
            path.reverse();
            return Some(path);
        }
        looked += 1;
        if looked > SEARCH_MOST {
            return None;
        }
        let (g, _) = known[&v];
        let here = net.at(v);
        for &w in net.links(v) {
            let g2 = g + (net.at(w) - here).length();
            if known.get(&w).is_none_or(|k| g2 < k.0) {
                known.insert(w, (g2, v));
                heap.push(Reverse(((g2 + (net.at(w) - goal).length()).to_bits(), w)));
            }
        }
    }
    None
}

/// Points joined in order by shortest paths, as pieces (a pair that isn't joined ends a piece and starts the next). A path that turns back on
/// itself is straightened: a spur is cut off, and a loop it went round is taken out.
pub fn trace(net: &impl Net, anchors: &[u32]) -> Vec<Vec<u32>> {
    let mut pieces: Vec<Vec<u32>> = Vec::new();
    let mut out: Vec<u32> = Vec::new();
    for &a in anchors {
        if out.last() == Some(&a) {
            continue;
        }
        let Some(&last) = out.last() else {
            out.push(a);
            continue;
        };
        match edge_path(net, last, a) {
            Some(path) => out.extend(path.into_iter().skip(1)),
            None => {
                pieces.push(std::mem::replace(&mut out, vec![a]));
            }
        }
    }
    pieces.push(out);
    pieces.into_iter().map(straighten).filter(|p| p.len() >= 2).collect()
}

/// A path with its spurs and loops taken out: when it comes back to a point it has been at, what lay between goes. A path that ends where it
/// began (a closed loop) keeps that.
pub fn straighten(path: Vec<u32>) -> Vec<u32> {
    let closed = path.len() > 3 && path.first() == path.last();
    let body = if closed { &path[..path.len() - 1] } else { &path[..] };
    let mut out: Vec<u32> = Vec::with_capacity(body.len());
    let mut at: HashMap<u32, usize> = HashMap::new();
    for &v in body {
        if let Some(&i) = at.get(&v) {
            for gone in out.drain(i + 1..) {
                at.remove(&gone);
            }
        } else {
            at.insert(v, out.len());
            out.push(v);
        }
    }
    if closed && out.len() > 2 {
        out.push(out[0]);
    }
    out
}

/// A polyline resampled so no gap is longer than `step` (its first and last points stay).
pub fn resample(poly: &[Vec3], step: f32) -> Vec<Vec3> {
    let mut out = Vec::new();
    let step = step.max(1e-9);
    for (k, w) in poly.windows(2).enumerate() {
        let (a, b) = (w[0], w[1]);
        let n = (((b - a).length() / step).ceil() as usize).clamp(1, 100_000);
        if k == 0 {
            out.push(a);
        }
        for i in 1..=n {
            out.push(a.lerp(b, i as f32 / n as f32));
        }
    }
    if out.is_empty() && let Some(&p) = poly.first() {
        out.push(p);
    }
    out
}

/// A polyline laid on a mesh: each stretch of it within `reach` of the surface becomes a path along the mesh's edges (its points taken a
/// `step` apart, each given to the nearest point of the mesh, the shortest way between neighbours between them). A stretch further than
/// `reach` ends a path, so a line drawn on another object, or over where the model no longer is, doesn't drag along the surface. Short
/// paths (one point) are left out.
pub fn snap(net: &impl Net, poly: &[Vec3], step: f32, reach: f32) -> Vec<Vec<u32>> {
    let mut runs: Vec<Vec<u32>> = Vec::new();
    let mut run: Vec<u32> = Vec::new();
    for p in resample(poly, step) {
        match net.nearest(p).filter(|&(_, d)| d <= reach) {
            Some((v, _)) => {
                if run.last() != Some(&v) {
                    run.push(v);
                }
            }
            None => {
                if !run.is_empty() {
                    runs.push(std::mem::take(&mut run));
                }
            }
        }
    }
    if !run.is_empty() {
        runs.push(run);
    }
    runs.into_iter().flat_map(|r| trace(net, &r)).collect()
}

/// The edges of paths, each as its two points with the lower first (what `Seams::edges` and the retopology's feature lines are made of).
pub fn edges_of<'a>(paths: impl IntoIterator<Item = &'a [u32]>) -> HashSet<(u32, u32)> {
    let mut out = HashSet::new();
    for p in paths {
        for w in p.windows(2) {
            if w[0] != w[1] {
                out.insert((w[0].min(w[1]), w[0].max(w[1])));
            }
        }
    }
    out
}

/// A polyline in space for each line of the purpose, from where its points stand in `net`.
pub fn polylines(lines: &[Line], purpose: Purpose, net: &impl Net) -> Vec<Vec<Vec3>> {
    lines.iter().filter(|l| l.purpose == purpose && l.intact(net)).map(|l| l.polyline(net)).collect()
}

// ---------------------------------------------------------------------------------------------
// Keeping them right as the model changes

/// The lines with every point's `at` brought up to where it stands now (lines that are not intact are left as they were).
pub fn refreshed(lines: &[Line], net: &impl Net) -> Vec<Line> {
    lines.iter().map(|l| {
        let mut l = l.clone();
        if l.pts.iter().all(|&v| (v as usize) < net.count()) {
            l.at = l.pts.iter().map(|&v| net.at(v).to_array()).collect();
        }
        l
    }).collect()
}

/// The lines laid on `net` afresh, from where their points stood (`at`): each is snapped to the nearest points and joined by the shortest edge
/// paths. A line that comes to nothing is dropped; one the model no longer runs beside for part of its length is cut there (so it can become
/// several). `edge` is the mean length of an edge of `net`, which the reach is counted in.
pub fn resnap(lines: &[Line], net: &impl Net, edge: f32) -> Vec<Line> {
    let reach = edge * REACH_EDGES;
    let mut out = Vec::new();
    for l in lines {
        let poly = l.stood();
        let closed = l.closed();
        let paths = snap(net, &poly, edge * 0.5, reach);
        let n = paths.len();
        for mut p in paths {
            // A loop that came back whole closes again.
            if closed && n == 1 && p.len() > 2 && net.links(p[0]).contains(&p[p.len() - 1]) {
                p.push(p[0]);
            }
            out.push(Line::new(l.purpose, p, net));
        }
    }
    out
}

/// How far from the new surface, in its own edges, a line may stand and still be taken along.
pub const REACH_EDGES: f32 = 2.5;

/// The mean edge length of a window mesh, from a sample of its triangles (a few thousand, so it costs the same on any size).
pub fn mean_edge(mesh: &SculptMesh) -> f32 {
    let n = mesh.tris.len();
    let step = (n / 4000).max(1);
    let (mut sum, mut count) = (0.0f64, 0usize);
    for t in mesh.tris.iter().step_by(step).filter(|t| !is_blank(**t)) {
        for k in 0..3 {
            sum += (mesh.pos[t[k] as usize] - mesh.pos[t[(k + 1) % 3] as usize]).length() as f64;
            count += 1;
        }
    }
    if count == 0 { 0.0 } else { (sum / count as f64) as f32 }
}

/// Mends a window mesh's lines after what dynamic topology or a rebuilt model did to them: the ones that are intact are left (and shared), the
/// others snapped again from where their points are (or were). `None` when nothing needed it.
pub fn mended(mesh: &SculptMesh) -> Option<Vec<Line>> {
    if mesh.lines.iter().all(|l| l.intact(mesh)) {
        return None;
    }
    let edge = mean_edge(mesh);
    let mut out = Vec::new();
    for l in mesh.lines.iter() {
        if l.intact(mesh) {
            out.push(l.clone());
            continue;
        }
        // The points still there stand where they do now; the rest where they stood.
        let mut now = l.clone();
        for (k, &v) in l.pts.iter().enumerate() {
            if (v as usize) < mesh.pos.len() && mesh.adj.alive(v) {
                now.at[k] = mesh.pos[v as usize].to_array();
            }
        }
        out.extend(resnap(std::slice::from_ref(&now), mesh, edge));
    }
    Some(out)
}

// ---------------------------------------------------------------------------------------------
// In the project

/// The lines as a project keeps them (a `lins` chunk: JSON).
pub fn to_json(lines: &[Line]) -> Vec<u8> {
    serde_json::to_vec(lines).unwrap_or_default()
}

/// The lines a project had, those that fit a mesh of `points` points. A damaged chunk gives none, as the lines are never worth refusing a project for.
pub fn from_json(bytes: &[u8], points: usize) -> Vec<Line> {
    let lines: Vec<Line> = serde_json::from_slice(bytes).unwrap_or_default();
    lines.into_iter().filter(|l| l.pts.len() >= 2 && l.pts.len() == l.at.len() && l.pts.iter().all(|&v| (v as usize) < points) && l.at.iter().all(|a| a.iter().all(|x| x.is_finite()))).take(MOST_LINES).collect()
}

/// A model keeps no more lines than this.
pub const MOST_LINES: usize = 512;

// ---------------------------------------------------------------------------------------------
// Undo

/// A change to a model's lines as one history step: the lines on the other side, swapped with the model's by undo and redo, so one object
/// serves both ways.
pub struct Edit(Mutex<Arc<Vec<Line>>>);

impl Edit {
    /// `other` is what the model's lines were before the change (the change is already made).
    pub fn new(other: Arc<Vec<Line>>) -> Edit {
        Edit(Mutex::new(other))
    }

    pub fn apply(&self, mesh: &mut SculptMesh) {
        if let Ok(mut held) = self.0.lock() {
            std::mem::swap(&mut *held, &mut mesh.lines);
        }
    }

    pub fn bytes(&self) -> usize {
        self.0.lock().map_or(64, |l| 64 + l.iter().map(|l| l.pts.len() * 16).sum::<usize>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ball(level: u32) -> SculptMesh {
        SculptMesh::icosphere(level, 1.0)
    }

    fn all_linked(net: &impl Net, path: &[u32]) -> bool {
        path.windows(2).all(|w| net.links(w[0]).contains(&w[1]))
    }

    /// Dijkstra the plain way over every point, to check the A* against.
    fn dijkstra(net: &impl Net, from: u32, to: u32) -> f32 {
        let n = net.count();
        let mut dist = vec![f32::INFINITY; n];
        let mut heap = BinaryHeap::new();
        dist[from as usize] = 0.0;
        heap.push(Reverse((0u32, from)));
        while let Some(Reverse((_, v))) = heap.pop() {
            if v == to {
                break;
            }
            for &w in net.links(v) {
                let d = dist[v as usize] + (net.at(w) - net.at(v)).length();
                if d < dist[w as usize] {
                    dist[w as usize] = d;
                    heap.push(Reverse((d.to_bits(), w)));
                }
            }
        }
        dist[to as usize]
    }

    fn length(net: &impl Net, path: &[u32]) -> f32 {
        path.windows(2).map(|w| (net.at(w[1]) - net.at(w[0])).length()).sum()
    }

    #[test]
    fn the_edge_path_between_two_points_is_joined_and_the_shortest() {
        let m = ball(3);
        let n = m.pos.len() as u32;
        let mut checked = 0;
        for (a, b) in [(0, n / 2), (5, n - 3), (n / 3, 2 * n / 3), (17, 18), (40, 40)] {
            let path = edge_path(&m, a, b).expect("a ball is one piece");
            assert_eq!((path[0], *path.last().unwrap()), (a, b));
            assert!(all_linked(&m, &path), "a step in the path is not an edge");
            let mut seen = HashSet::new();
            assert!(path.iter().all(|v| seen.insert(*v)), "the path crosses itself");
            let (got, best) = (length(&m, &path), dijkstra(&m, a, b));
            assert!((got - best).abs() < 1e-4 * best.max(1.0), "{got} is not the shortest, which is {best}");
            checked += 1;
        }
        assert_eq!(checked, 5);
    }

    #[test]
    fn a_point_in_another_piece_has_no_path() {
        // Two triangles that share no point.
        let pos = vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z * 5.0, Vec3::new(1.0, 0.0, 5.0), Vec3::new(0.0, 1.0, 5.0)];
        let tris = vec![[0, 1, 2], [3, 4, 5]];
        let net = Plain::of(&pos, &tris);
        assert!(edge_path(&net, 0, 4).is_none());
        assert_eq!(edge_path(&net, 0, 2).unwrap(), vec![0, 2]);
    }

    #[test]
    fn anchors_are_joined_into_one_path_with_no_spurs() {
        let m = ball(3);
        // Out to a point and back past the start of the way: a spur the straightening takes off.
        let (a, b, c) = (3, m.pos.len() as u32 / 2, 9);
        let pieces = trace(&m, &[a, b, a, c]);
        assert_eq!(pieces.len(), 1);
        let p = &pieces[0];
        assert!(all_linked(&m, p));
        let mut seen = HashSet::new();
        assert!(p.iter().all(|v| seen.insert(*v)), "a point is visited twice");
        assert_eq!((p[0], *p.last().unwrap()), (a, c));
    }

    #[test]
    fn a_polyline_in_space_snaps_to_a_connected_edge_path_close_to_it() {
        let m = ball(4);
        let edge = mean_edge(&m);
        // A tilted circle drawn on the ball, partly in the air (a little above it).
        let circle: Vec<Vec3> = (0..=120).map(|i| { let a = i as f32 / 120.0 * std::f32::consts::TAU; Vec3::new(a.cos(), a.sin() * 0.8, a.sin() * 0.6) * 1.01 }).collect();
        let paths = snap(&m, &circle, edge * 0.5, edge * 3.0);
        assert_eq!(paths.len(), 1);
        let p = &paths[0];
        assert!(all_linked(&m, p));
        // Every point of the path is within an edge of the circle, and the path runs all the way round (its ends meet).
        let near = |q: Vec3| circle.windows(2).map(|w| { let (a, b) = (w[0], w[1]); let t = ((q - a).dot(b - a) / (b - a).length_squared().max(1e-12)).clamp(0.0, 1.0); (a + (b - a) * t - q).length() }).fold(f32::MAX, f32::min);
        let worst = p.iter().map(|&v| near(m.pos[v as usize])).fold(0.0, f32::max);
        assert!(worst < edge * 1.2, "the path strays {} edges from the circle", worst / edge);
        assert!((m.pos[p[0] as usize] - m.pos[*p.last().unwrap() as usize]).length() < edge * 1.5, "the circle isn't closed");
        assert!(length(&m, p) > 0.8 * 2.0 * std::f32::consts::PI * 0.8, "the path is short");
    }

    #[test]
    fn a_stretch_far_from_the_model_ends_the_path() {
        let m = ball(3);
        let edge = mean_edge(&m);
        // Along the ball's skin, then out into the air, then back on.
        let mut poly: Vec<Vec3> = (0..20).map(|i| { let a = i as f32 * 0.05; Vec3::new(a.cos(), a.sin(), 0.0) }).collect();
        poly.extend((0..10).map(|i| Vec3::new(3.0, 0.1 * i as f32, 0.0)));
        poly.extend((0..20).map(|i| { let a = -1.0 + i as f32 * 0.05; Vec3::new(a.cos(), a.sin(), 0.0) }));
        let paths = snap(&m, &poly, edge * 0.5, edge * 2.0);
        assert_eq!(paths.len(), 2, "the stretch in the air should split it in two");
    }

    #[test]
    fn lines_follow_when_the_points_move_and_snap_again_on_a_new_mesh() {
        let mut m = ball(3);
        let a = 0u32;
        let b = edge_path(&m, 0, 100).unwrap();
        let line = Line::new(Purpose::Seam, b.clone(), &m);
        m.lines = Arc::new(vec![line.clone()]);
        assert!(m.lines[0].intact(&m));
        // Sculpting moves the points: the line is still intact and follows them.
        let before = m.lines[0].polyline(&m);
        m.pos[b[1] as usize] *= 1.05;
        assert!(m.lines[0].intact(&m));
        assert!(m.lines[0].polyline(&m)[1] != before[1]);
        // A finer ball has other numbers: the old line isn't intact there, and snapping it again lays it along the same path.
        let fine = ball(4);
        let _ = a;
        assert!(!line.intact(&fine) || line.pts.iter().any(|&v| (fine.pos[v as usize] - m.pos[v as usize]).length() > 1e-3));
        let edge = mean_edge(&fine);
        let back = resnap(&[line.clone()], &fine, edge);
        assert_eq!(back.len(), 1);
        assert!(back[0].intact(&fine));
        assert_eq!(back[0].purpose, Purpose::Seam);
        let first = line.stood();
        let (s, e) = (back[0].polyline(&fine)[0], *back[0].polyline(&fine).last().unwrap());
        assert!((s - first[0]).length() < edge * 1.5 && (e - *first.last().unwrap()).length() < edge * 1.5, "the ends moved");
    }

    #[test]
    fn json_round_trips_and_a_bad_chunk_gives_nothing() {
        let m = ball(2);
        let lines = vec![Line::new(Purpose::Guide, edge_path(&m, 0, 30).unwrap(), &m), Line::new(Purpose::Seam, edge_path(&m, 4, 20).unwrap(), &m)];
        let back = from_json(&to_json(&lines), m.pos.len());
        assert_eq!(back, lines);
        // Points that are not in the model leave their line out; damage leaves none.
        assert!(from_json(&to_json(&lines), 5).is_empty());
        assert!(from_json(b"{not json", 100).is_empty());
    }

    #[test]
    fn an_edit_swaps_the_lines_both_ways() {
        let mut m = ball(2);
        let line = Line::new(Purpose::Guide, edge_path(&m, 0, 30).unwrap(), &m);
        let before = m.lines.clone();
        m.lines = Arc::new(vec![line]);
        let edit = Edit::new(before);
        edit.apply(&mut m);
        assert!(m.lines.is_empty());
        edit.apply(&mut m);
        assert_eq!(m.lines.len(), 1);
    }

    #[test]
    fn nearest_by_pages_matches_looking_at_every_point() {
        let m = ball(4);
        for q in [Vec3::new(0.3, 0.2, 2.0), Vec3::new(-1.1, 0.4, 0.2), Vec3::ZERO, Vec3::new(0.0, -3.0, 0.1)] {
            let (v, d) = m.nearest(q).unwrap();
            let best = (0..m.pos.len()).map(|i| (m.pos[i] - q).length()).fold(f32::MAX, f32::min);
            assert!((d - best).abs() < 1e-5, "{d} against {best}");
            assert!(((m.pos[v as usize] - q).length() - best).abs() < 1e-5);
        }
    }
}
