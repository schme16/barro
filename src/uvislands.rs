//! UV islands an artist can paint on: a few big charts with seams where a person would put them, laid flat with as little stretch as they go, packed tight.
//! GPU-free, and run on a worker with the rest of the game export (`baking.rs`).
//!
//! The planar unwrap a re-bake uses (`rebake.rs`) grows a chart only while its triangles face about one way, so a round creature falls into hundreds of
//! confetti pieces. This one works the other way round, in four steps:
//!
//! 1. **Regions.** A border between face sets, or an edge named in [`Seams`], is a cut that stays: the surface is split into the pieces those leave.
//! 2. **Charts.** Each piece is cut into about its share of the wanted islands by a variational clustering (Cohen-Steiner, Alliez and Desbrun's shape
//!    approximation, with a Potts smoothness term as in Katz and Tal's mesh segmentation): farthest-point seeds, then rounds of moving triangles to the
//!    neighbouring chart they fit better (a chart's own mean normal and middle) with the border's length counted at a price per edge. An edge is cheap
//!    where a seam hides: a concave crease, a sharp fold, the back and the underside (the front is +Z), so borders settle there.
//! 3. **Flattening.** Each chart is laid flat by least squares conformal maps (Levy, Petitjean, Ray and Maillot), solved by conjugate gradients from a
//!    planar start. A slit is cut inside a chart first where one saves a chart: from each hole to the rim, and from each cone (a sharp tip, such as a lid's
//!    socket or a tuft of fur) to the rim or another slit, which a conformal map could not lay flat otherwise (`slit_cuts`). A chart that still is not a disk
//!    (a handle, a pinched point), folds over itself or stretches the surface past [`STRETCH`] is cut in two and tried again; then small charts are folded into
//!    the neighbour they share most with while the result still flattens well, down towards the count asked, and one that will not join all the way along
//!    hangs off its neighbour by a hinge instead, the rest of their border a slit (`hinge_cuts`).
//! 4. **Packing.** Each chart is turned to a handful of angles, drawn as a bitmap of cells (with room round it for the gutter), and set in the lowest place
//!    on the map where it fits (a bit field kept as the distance to the next filled cell along each row), at the biggest one scale for all the charts.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use glam::{Vec2, Vec3};
use rayon::prelude::*;

use crate::mesh::is_blank;
use crate::rebake::Seams;
use crate::remesh::{Ctl, Stop};

/// How much a chart may stretch the surface: the most a texel is allowed to be too coarse or too fine, in any direction, on any triangle of a chart
/// once it is scaled to the surface's area. 1 is a perfect map.
pub const STRETCH: f32 = 2.0;
/// The empty texels round every chart in the packing.
const PAD: f32 = 4.0;
/// How much a border costs per edge length, as a share of an average triangle's area.
const BORDER: f32 = 10.0;
/// How many times the normals and middles are averaged with the neighbours' before a crease is judged.
const SOFTEN: usize = 6;
/// How many times the points are smoothed along their normals to flatten and judge a chart on.
const GRAIN: usize = 3;
/// How much shorter distances are across the front (+Z), where seeds are spread, and how much dearer a border is there.
const FRONT_SHRINK: f32 = 0.85;
const FRONT_COST: f32 = 5.0;
/// How much the distance from a chart's middle counts against a triangle, beside how far its normal is from the chart's.
const COMPACT: f32 = 1.5;
/// How far the corner angles round a point may fall short of (or run over) a full turn before it is a cone to slit open, and the most cones one chart is slit for.
const CONE: f32 = 2.0;
const MAX_CONES: usize = 6;
/// A chart smaller than this share of an average chart (the whole's area over the islands asked for) that will not merge into a neighbour all the way along may
/// hang off one by a hinge, as long a stretch of their border as each of these says (a share of the longest run of it).
const HINGE_BELOW: f32 = 0.4;
const HINGES: [f32; 2] = [0.5, 0.2];

/// How hard the packing tries for `charts` charts: how many angles each is turned to, how many orders they are set down in, and how many cells a side the grid has.
/// A few big charts get all the effort there is; hundreds of small ones pack well enough with little.
fn effort(charts: usize) -> (usize, usize, u32) {
    match charts {
        0..=24 => (16, 4, 512),
        25..=80 => (8, 4, 512),
        81..=300 => (4, 2, 512),
        _ => (2, 1, 256),
    }
}

/// What the unwrap made.
pub struct Islands {
    /// Three UVs a triangle in the picture's way up (v counts down, as a glTF has it), as the surface looks from outside; (0, 0) three times for a blank slot.
    pub uv: Vec<[f32; 2]>,
    /// How many charts there are.
    pub charts: usize,
    /// The share of the square the triangles cover.
    pub coverage: f32,
    /// How badly the worst triangle is stretched, and the average (weighted by area), judged on the surface with the clay's grain taken off (so a bump a few
    /// triangles across is not counted): 1 is a perfect map, and no chart is let past [`STRETCH`]. [`stretch_of`] measures the real triangles.
    pub worst: f32,
    pub mean: f32,
}

// ---------------------------------------------------------------------------------------------
// The surface

/// The triangles' normals, areas and middles, and the edges a chart may grow across.
struct Ctx<'a> {
    pos: &'a [Vec3],
    /// The points with the grain of the clay taken off, by pulling each along its normal towards where its neighbours lie (the points do not slide, so the
    /// triangles keep their sizes): what a chart is flattened and judged on, since bumps a few triangles across are not the shape.
    spos: Vec<Vec3>,
    tris: &'a [[u32; 3]],
    normal: Vec<Vec3>,
    area: Vec<f32>,
    mid: Vec<Vec3>,
    /// The same smoothed over a few rings of triangles, so a crease is a crease of the shape and not of the clay's lumps.
    soft_normal: Vec<Vec3>,
    soft_mid: Vec<Vec3>,
    /// The triangle across edge `k` of triangle `t` (from corner `k` to `k + 1`), or `u32::MAX` where there is none or a seam cuts it.
    nbr: Vec<u32>,
    /// What it costs to put a chart border on that edge.
    cost: Vec<f32>,
    /// The average edge length and triangle area.
    edge: f32,
    mean_area: f32,
}

impl<'a> Ctx<'a> {
    fn new(pos: &'a [Vec3], tris: &'a [[u32; 3]], seams: &Seams, ctl: &Ctl) -> Result<Ctx<'a>, Stop> {
        let n = tris.len();
        let per: Vec<(Vec3, f32, Vec3)> = tris
            .par_iter()
            .map(|t| {
                if is_blank(*t) {
                    return (Vec3::Z, 0.0, Vec3::ZERO);
                }
                let [a, b, c] = t.map(|v| pos[v as usize]);
                let f = (b - a).cross(c - a);
                let l = f.length();
                (if l > 1e-20 { f / l } else { Vec3::Z }, l * 0.5, (a + b + c) / 3.0)
            })
            .collect();
        let normal: Vec<Vec3> = per.iter().map(|p| p.0).collect();
        let area: Vec<f32> = per.iter().map(|p| p.1).collect();
        let mid: Vec<Vec3> = per.iter().map(|p| p.2).collect();
        let mut edges: Vec<(u64, u32)> = (0..n as u32)
            .into_par_iter()
            .filter(|&t| !is_blank(tris[t as usize]))
            .flat_map_iter(|t| {
                let tri = tris[t as usize];
                (0..3u32).map(move |k| {
                    let (a, b) = (tri[k as usize], tri[(k as usize + 1) % 3]);
                    (((a.min(b) as u64) << 32) | a.max(b) as u64, t * 3 + k)
                })
            })
            .collect();
        edges.par_sort_unstable();
        ctl.check()?;
        let live = area.iter().filter(|&&a| a > 0.0).count().max(1);
        let mean_area = area.iter().sum::<f32>() / live as f32;
        let mut cx = Ctx { pos, spos: smoothed(pos, tris), tris, soft_normal: normal.clone(), soft_mid: mid.clone(), normal, area, mid, nbr: vec![u32::MAX; n * 3], cost: vec![0.0; n * 3], edge: (mean_area * 2.3).sqrt().max(1e-12), mean_area: mean_area.max(1e-20) };
        for pair in edges.windows(2) {
            if pair[0].0 != pair[1].0 {
                continue;
            }
            let (x, y) = (pair[0].1 as usize, pair[1].1 as usize);
            let (a, b) = ((pair[0].0 >> 32) as u32, pair[0].0 as u32);
            let (tx, ty) = (x / 3, y / 3);
            let cut = (!seams.sets.is_empty() && seams.sets[tx] != seams.sets[ty]) || seams.edges.is_some_and(|e| e.contains(&(a.min(b), a.max(b))));
            if cut || cx.nbr[x] != u32::MAX || cx.nbr[y] != u32::MAX {
                continue;
            }
            cx.nbr[x] = ty as u32;
            cx.nbr[y] = tx as u32;
        }
        for _ in 0..SOFTEN {
            let (sn, sm): (Vec<Vec3>, Vec<Vec3>) = (0..n)
                .into_par_iter()
                .map(|t| {
                    let (mut nn, mut mm, mut c) = (cx.soft_normal[t], cx.soft_mid[t], 1.0);
                    for k in 0..3 {
                        let nb = cx.nbr[t * 3 + k];
                        if nb != u32::MAX {
                            nn += cx.soft_normal[nb as usize];
                            mm += cx.soft_mid[nb as usize];
                            c += 1.0;
                        }
                    }
                    ((nn / c).normalize_or_zero(), mm / c)
                })
                .unzip();
            cx.soft_normal = sn;
            cx.soft_mid = sm;
        }
        for t in 0..n {
            for k in 0..3 {
                let nb = cx.nbr[t * 3 + k];
                if nb != u32::MAX {
                    let (a, b) = (tris[t][k] as usize, tris[t][(k + 1) % 3] as usize);
                    cx.cost[t * 3 + k] = cx.border_cost(t, nb as usize, (pos[a] - pos[b]).length());
                }
            }
        }
        Ok(cx)
    }

    /// What a border costs along an edge of this length between two triangles: cheap in a concave crease or along a sharp fold, dear on the front.
    fn border_cost(&self, x: usize, y: usize, len: f32) -> f32 {
        let (nx, ny) = (self.soft_normal[x], self.soft_normal[y]);
        let turn = nx.dot(ny).clamp(-1.0, 1.0).acos();
        let concave = (self.soft_mid[y] - self.soft_mid[x]).dot(nx) > 0.0;
        let shape = if concave { 1.0 - 0.8 * (turn / 0.1).min(1.0) } else { 1.0 - 0.4 * (turn / 0.6).min(1.0) };
        let m = (self.normal[x] + self.normal[y]).normalize_or_zero();
        let seen = 1.0 + FRONT_COST * m.z.max(0.0) + 0.3 * m.y.max(0.0) - 0.2 * (-m.y).max(0.0);
        shape * seen * len / self.edge
    }

    fn live(&self, t: usize) -> bool {
        !is_blank(self.tris[t])
    }
}

/// The points with each pulled half way along its normal to the average of its neighbours, a few times.
fn smoothed(pos: &[Vec3], tris: &[[u32; 3]]) -> Vec<Vec3> {
    let mut now = pos.to_vec();
    for _ in 0..GRAIN {
        let normal = crate::rebake::vertex_normals(&now, tris);
        let mut sum = vec![Vec3::ZERO; pos.len()];
        let mut count = vec![0.0f32; pos.len()];
        for t in tris.iter().filter(|t| !is_blank(**t)) {
            for k in 0..3 {
                let (a, b) = (t[k] as usize, t[(k + 1) % 3] as usize);
                sum[a] += now[b];
                sum[b] += now[a];
                count[a] += 1.0;
                count[b] += 1.0;
            }
        }
        now = (0..pos.len()).map(|v| if count[v] > 0.0 { now[v] + normal[v] * (sum[v] / count[v] - now[v]).dot(normal[v]) * 0.5 } else { now[v] }).collect();
    }
    now
}

/// The pieces the seams leave: the triangles of each, joined across the edges that are not cut.
fn regions(cx: &Ctx) -> Vec<Vec<u32>> {
    let n = cx.tris.len();
    let mut seen = vec![false; n];
    let mut out = Vec::new();
    for s in 0..n {
        if seen[s] || !cx.live(s) {
            continue;
        }
        seen[s] = true;
        let mut list = vec![s as u32];
        let mut i = 0;
        while i < list.len() {
            let t = list[i] as usize;
            i += 1;
            for k in 0..3 {
                let nb = cx.nbr[t * 3 + k];
                if nb != u32::MAX && !seen[nb as usize] {
                    seen[nb as usize] = true;
                    list.push(nb);
                }
            }
        }
        out.push(list);
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Charts

/// Working room for clustering a few triangles of a big mesh without making arrays the size of the mesh each time.
struct Scratch {
    local: Vec<u32>,
}

impl Scratch {
    fn new(n: usize) -> Scratch {
        Scratch { local: vec![u32::MAX; n] }
    }
}

/// A float that sorts as it compares, for the heap (distances are never negative).
fn key(d: f32) -> u32 {
    d.to_bits()
}

/// Cuts `faces` (joined across edges) into `k` charts: seeds spread out by distance over the surface, then rounds of moving each triangle to the neighbouring
/// chart that suits it better, the border between two charts costing what its edges cost. Every chart that comes back is one connected piece.
fn cluster(cx: &Ctx, sc: &mut Scratch, faces: &[u32], k: usize) -> Vec<Vec<u32>> {
    let m = faces.len();
    let k = k.clamp(1, m.max(1));
    if k <= 1 || m <= 1 {
        return vec![faces.to_vec()];
    }
    for (i, &f) in faces.iter().enumerate() {
        sc.local[f as usize] = i as u32;
    }
    let step = |i: usize, s: usize| -> Option<(usize, f32)> {
        // The neighbours of triangle `faces[i]` in the set, and the distance to each: shorter across the front, so fewer seeds are spread there and the
        // charts that meet in the middle of two seeds meet round the back.
        let t = faces[i] as usize;
        let nb = cx.nbr[t * 3 + s];
        (nb != u32::MAX && sc.local[nb as usize] != u32::MAX).then(|| (sc.local[nb as usize] as usize, (cx.mid[nb as usize] - cx.mid[t]).length() * (1.0 + 2.0 * (1.0 - cx.normal[nb as usize].dot(cx.normal[t]))) * (1.0 - FRONT_SHRINK * (cx.normal[nb as usize].z + cx.normal[t].z).max(0.0) * 0.5)))
    };
    // Seeds: the first at the front-most triangle, each next the one furthest from those so far.
    let mut seeds = vec![(0..m).max_by(|&a, &b| cx.mid[faces[a] as usize].z.total_cmp(&cx.mid[faces[b] as usize].z)).unwrap_or(0)];
    let mut dist = vec![f32::MAX; m];
    let mut label = vec![u32::MAX; m];
    let spread = |dist: &mut Vec<f32>, from: usize| {
        let mut heap = BinaryHeap::new();
        dist[from] = 0.0;
        heap.push(Reverse((0u32, from)));
        while let Some(Reverse((d, i))) = heap.pop() {
            if f32::from_bits(d) > dist[i] {
                continue;
            }
            for s in 0..3 {
                if let Some((j, w)) = step(i, s) {
                    let nd = dist[i] + w;
                    if nd < dist[j] {
                        dist[j] = nd;
                        heap.push(Reverse((key(nd), j)));
                    }
                }
            }
        }
    };
    spread(&mut dist, seeds[0]);
    while seeds.len() < k {
        let far = (0..m).filter(|&i| dist[i] < f32::MAX).max_by(|&a, &b| dist[a].total_cmp(&dist[b])).unwrap_or(0);
        if dist[far] <= 0.0 {
            break;
        }
        seeds.push(far);
        spread(&mut dist, far);
    }
    // Each triangle to its nearest seed.
    dist.iter_mut().for_each(|d| *d = f32::MAX);
    for (id, &s) in seeds.iter().enumerate() {
        // One front per seed, each keeping what it reaches first: a single pass with all the seeds in the heap.
        dist[s] = 0.0;
        label[s] = id as u32;
    }
    {
        let mut heap: BinaryHeap<Reverse<(u32, usize)>> = seeds.iter().map(|&s| Reverse((0u32, s))).collect();
        while let Some(Reverse((d, i))) = heap.pop() {
            if f32::from_bits(d) > dist[i] {
                continue;
            }
            for s in 0..3 {
                if let Some((j, w)) = step(i, s) {
                    let nd = dist[i] + w;
                    if nd < dist[j] {
                        dist[j] = nd;
                        label[j] = label[i];
                        heap.push(Reverse((key(nd), j)));
                    }
                }
            }
        }
    }
    let k = seeds.len();
    let total: f32 = faces.iter().map(|&f| cx.area[f as usize]).sum();
    let reach2 = (total / (k as f32 * std::f32::consts::PI)).max(1e-20);
    for _round in 0..24 {
        // Each chart's own normal and middle, by area.
        let mut sum = vec![(Vec3::ZERO, Vec3::ZERO, 0.0f32); k];
        let mut count = vec![0usize; k];
        for (i, &f) in faces.iter().enumerate() {
            let (a, c) = (cx.area[f as usize], label[i] as usize);
            sum[c].0 += cx.normal[f as usize] * a;
            sum[c].1 += cx.mid[f as usize] * a;
            sum[c].2 += a;
            count[c] += 1;
        }
        let proxy: Vec<(Vec3, Vec3)> = sum.iter().map(|s| (s.0.normalize_or_zero(), if s.2 > 0.0 { s.1 / s.2 } else { Vec3::ZERO })).collect();
        let fit = |i: usize, c: usize| -> f32 {
            let f = faces[i] as usize;
            cx.area[f] * ((1.0 - cx.normal[f].dot(proxy[c].0)) + COMPACT * (cx.mid[f] - proxy[c].1).length_squared() / reach2)
        };
        let border = BORDER * cx.mean_area;
        let mut moved = 0;
        for pass in 0..4 {
            for q in 0..m {
                let i = if pass % 2 == 0 { q } else { m - 1 - q };
                let own = label[i] as usize;
                if count[own] <= 1 {
                    continue;
                }
                let mut near = [u32::MAX; 3];
                for s in 0..3 {
                    if let Some((j, _)) = step(i, s) {
                        near[s] = label[j];
                    }
                }
                let price = |c: usize| -> f32 {
                    let mut e = fit(i, c);
                    for s in 0..3 {
                        if let Some((j, _)) = step(i, s)
                            && label[j] as usize != c
                        {
                            e += border * cx.cost[faces[i] as usize * 3 + s];
                        }
                    }
                    e
                };
                let mut best = (price(own), own);
                for &l in near.iter().filter(|&&l| l != u32::MAX && l as usize != own) {
                    let p = price(l as usize);
                    if p < best.0 - 1e-12 {
                        best = (p, l as usize);
                    }
                }
                if best.1 != own {
                    count[own] -= 1;
                    count[best.1] += 1;
                    label[i] = best.1 as u32;
                    moved += 1;
                }
            }
        }
        if moved == 0 {
            break;
        }
    }
    // Every chart one piece: what is cut off from its chart goes to the neighbour it shares the most border with.
    for _ in 0..8 {
        let mut piece = vec![u32::MAX; m];
        let mut pieces: Vec<(usize, f32, Vec<usize>)> = Vec::new();
        for s in 0..m {
            if piece[s] != u32::MAX {
                continue;
            }
            let id = pieces.len() as u32;
            let mut list = vec![s];
            piece[s] = id;
            let mut i = 0;
            while i < list.len() {
                for q in 0..3 {
                    if let Some((j, _)) = step(list[i], q)
                        && piece[j] == u32::MAX
                        && label[j] == label[s]
                    {
                        piece[j] = id;
                        list.push(j);
                    }
                }
                i += 1;
            }
            let a = list.iter().map(|&i| cx.area[faces[i] as usize]).sum();
            pieces.push((label[s] as usize, a, list));
        }
        let mut biggest = vec![usize::MAX; k];
        for (p, piece) in pieces.iter().enumerate() {
            if biggest[piece.0] == usize::MAX || piece.1 > pieces[biggest[piece.0]].1 {
                biggest[piece.0] = p;
            }
        }
        let mut changed = false;
        for (p, piece) in pieces.iter().enumerate() {
            if biggest[piece.0] == p {
                continue;
            }
            let mut share: HashMap<u32, f32> = HashMap::new();
            for &i in &piece.2 {
                for s in 0..3 {
                    if let Some((j, _)) = step(i, s)
                        && label[j] != piece.0 as u32
                    {
                        *share.entry(label[j]).or_default() += 1.0;
                    }
                }
            }
            if let Some((&l, _)) = share.iter().max_by(|a, b| a.1.total_cmp(b.1).then(b.0.cmp(a.0))) {
                piece.2.iter().for_each(|&i| label[i] = l);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut out: Vec<Vec<u32>> = vec![Vec::new(); k];
    for (i, &f) in faces.iter().enumerate() {
        out[label[i] as usize].push(f);
    }
    for &f in faces {
        sc.local[f as usize] = u32::MAX;
    }
    out.retain(|c| !c.is_empty());
    if out.len() < 2 && m >= 2 && k >= 2 {
        // Everything fell to one chart: halve by the order of a walk from the first triangle.
        let half = m / 2;
        let (a, b) = faces.split_at(half);
        return vec![a.to_vec(), b.to_vec()];
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Flattening

/// A chart laid flat.
struct Flat {
    /// The points it lays flat, and where each lies in the flat, scaled so the flat's area is the surface's. A point a slit runs through is there twice or more
    /// (once for each side), so these are not sorted or unique; `tris` is each triangle's corners in this numbering.
    verts: Vec<u32>,
    tris: Vec<[usize; 3]>,
    uv: Vec<Vec2>,
    /// The edges (as point pairs, the lower first) a slit runs along inside the chart, so a cone lies flat.
    cuts: Vec<(u32, u32)>,
    /// The worst stretch among its triangles, and the stretch averaged by area.
    worst: f32,
    mean: f32,
    area: f32,
}

/// Where a chart of this direction is flattened to as a start: u across and v down, as an artist sees the surface from outside.
fn basis_of(axis: Vec3) -> (Vec3, Vec3) {
    let reference = if axis.x.abs() < 0.8 { Vec3::X } else { Vec3::Y };
    let u = reference.cross(axis).normalize_or_zero();
    let u = if u == Vec3::ZERO { Vec3::X } else { u };
    (u, u.cross(axis))
}

/// How much one triangle is stretched going from the flat (`q`) to the surface (`p`): the biggest of how much too coarse and how much too fine its texels are
/// in any direction, 1 for a perfect map. The flat must already be at the surface's scale.
fn stretch_tri(p: [Vec3; 3], q: [Vec2; 3]) -> f32 {
    let a2 = (q[1] - q[0]).perp_dot(q[2] - q[0]);
    if a2.abs() < 1e-20 {
        return 1.0;
    }
    let ss = (p[0] * (q[1].y - q[2].y) + p[1] * (q[2].y - q[0].y) + p[2] * (q[0].y - q[1].y)) / a2;
    let st = (p[0] * (q[2].x - q[1].x) + p[1] * (q[0].x - q[2].x) + p[2] * (q[1].x - q[0].x)) / a2;
    let (a, b, c) = (ss.dot(ss), ss.dot(st), st.dot(st));
    let root = ((a - c) * (a - c) + 4.0 * b * b).sqrt();
    let big = (0.5 * (a + c + root)).max(0.0).sqrt();
    let small = (0.5 * (a + c - root)).max(0.0).sqrt();
    big.max(1.0 / small.max(1e-6))
}

/// The worst stretch and the average (by area) over every triangle of a layout, taking the layout at the scale that gives it the surface's total area.
pub fn stretch_of(pos: &[Vec3], tris: &[[u32; 3]], uv: &[[f32; 2]]) -> (f32, f32) {
    let (mut surface, mut flat) = (0.0f64, 0.0f64);
    for (t, tri) in tris.iter().enumerate() {
        if is_blank(*tri) {
            continue;
        }
        let [a, b, c] = tri.map(|v| pos[v as usize]);
        surface += ((b - a).cross(c - a).length() * 0.5) as f64;
        let q: Vec<Vec2> = (0..3).map(|k| Vec2::from(uv[t * 3 + k])).collect();
        flat += ((q[1] - q[0]).perp_dot(q[2] - q[0]).abs() * 0.5) as f64;
    }
    let scale = if flat > 0.0 { (surface / flat).sqrt() as f32 } else { 1.0 };
    let (mut worst, mut sum, mut area) = (1.0f32, 0.0f64, 0.0f64);
    for (t, tri) in tris.iter().enumerate() {
        if is_blank(*tri) {
            continue;
        }
        let p = tri.map(|v| pos[v as usize]);
        let q = [0, 1, 2].map(|k| Vec2::from(uv[t * 3 + k]) * scale);
        let s = stretch_tri(p, q);
        let a = ((p[1] - p[0]).cross(p[2] - p[0]).length() * 0.5) as f64;
        worst = worst.max(s);
        sum += s as f64 * a;
        area += a;
    }
    (worst, if area > 0.0 { (sum / area) as f32 } else { 1.0 })
}

/// The chart's points and each triangle's corners in them. With no cut that is every point once, in order; a cut edge parts the corners on its two sides, so
/// a point on a slit is one point for each side, and the chart (a disk with a slit) is still one piece joined across every other edge.
fn corners(cx: &Ctx, faces: &[u32], cuts: &[(u32, u32)]) -> (Vec<u32>, Vec<[usize; 3]>) {
    if cuts.is_empty() {
        let mut verts: Vec<u32> = faces.iter().flat_map(|&f| cx.tris[f as usize]).collect();
        verts.sort_unstable();
        verts.dedup();
        let tris = faces.iter().map(|&f| cx.tris[f as usize].map(|v| verts.binary_search(&v).unwrap())).collect();
        return (verts, tris);
    }
    let cut: HashSet<(u32, u32)> = cuts.iter().copied().collect();
    let mut parent: Vec<usize> = (0..faces.len() * 3).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    // The corner of a triangle (as its index in `faces` and the corner's number) on each side of an edge, joined with the other triangle's when the edge is not cut.
    let mut seen: HashMap<(u32, u32), (usize, usize)> = HashMap::new();
    for (i, &f) in faces.iter().enumerate() {
        let t = cx.tris[f as usize];
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            let key = (a.min(b), a.max(b));
            match seen.get(&key) {
                Some(&(j, kj)) if !cut.contains(&key) => {
                    let u = cx.tris[faces[j] as usize];
                    for (v, ci) in [(a, k), (b, (k + 1) % 3)] {
                        let cj = if u[kj] == v { kj } else { (kj + 1) % 3 };
                        let (x, y) = (find(&mut parent, i * 3 + ci), find(&mut parent, j * 3 + cj));
                        parent[x] = y;
                    }
                }
                Some(_) => {}
                None => {
                    seen.insert(key, (i, k));
                }
            }
        }
    }
    let (mut ids, mut verts): (HashMap<usize, usize>, Vec<u32>) = (HashMap::new(), Vec::new());
    let tris = faces
        .iter()
        .enumerate()
        .map(|(i, &f)| {
            let t = cx.tris[f as usize];
            [0, 1, 2].map(|k| {
                let r = find(&mut parent, i * 3 + k);
                *ids.entry(r).or_insert_with(|| {
                    verts.push(t[k]);
                    verts.len() - 1
                })
            })
        })
        .collect();
    (verts, tris)
}

/// Lays a chart flat, or says no: it must be a disk (one edge loop round it and no hole), and flatten without folding over itself or stretching more than [`STRETCH`].
/// A slit along each of `cuts` is part of the chart: the disk is judged with it opened.
fn flatten(cx: &Ctx, faces: &[u32], cuts: &[(u32, u32)]) -> Option<Flat> {
    let (verts, tris) = corners(cx, faces, cuts);
    // A disk: Euler's number is one, and every point on the rim has exactly two rim edges (so the rim is one loop that never touches itself).
    let mut count: HashMap<(usize, usize), u8> = HashMap::new();
    for t in &tris {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            *count.entry((a.min(b), a.max(b))).or_default() += 1;
        }
    }
    if verts.len() as i64 - count.len() as i64 + tris.len() as i64 != 1 {
        return None;
    }
    let mut rim = vec![0u8; verts.len()];
    for (&(a, b), &c) in &count {
        if c == 1 {
            rim[a] += 1;
            rim[b] += 1;
        }
    }
    if rim.iter().any(|&r| r != 0 && r != 2) {
        return None;
    }
    // Where it is flattened to as a start: along its mean normal.
    let (mut sum, mut area3) = (Vec3::ZERO, 0.0f32);
    for &f in faces {
        sum += cx.normal[f as usize] * cx.area[f as usize];
        area3 += cx.area[f as usize];
    }
    let (bu, bv) = basis_of(sum.normalize_or_zero().max_or(Vec3::Z));
    let start: Vec<Vec2> = verts.iter().map(|&v| Vec2::new(cx.spos[v as usize].dot(bu), cx.spos[v as usize].dot(bv))).collect();
    let rim_points: Vec<usize> = (0..verts.len()).filter(|&v| rim[v] != 0).collect();
    let far = |from: usize| rim_points.iter().copied().max_by(|&a, &b| start[a].distance_squared(start[from]).total_cmp(&start[b].distance_squared(start[from]))).unwrap_or(from);
    let first = far(far(rim_points[0]));
    let second = far(first);
    let (pin_a, pin_b) = if first == second { (rim_points[0], *rim_points.last().unwrap()) } else { (first, second) };
    let flat = if tris.len() == 1 { fan_of_one(cx, faces[0] as usize, &tris[0], verts.len()) } else { lscm(cx, &verts, &tris, &start, [pin_a, pin_b])? };
    // To the surface's scale, the right way round (the way the old unwrap faces), and checked.
    let mut uv: Vec<Vec2> = flat;
    let signed: Vec<f32> = tris.iter().map(|t| (uv[t[1]] - uv[t[0]]).perp_dot(uv[t[2]] - uv[t[0]])).collect();
    let (neg, pos_) = (signed.iter().filter(|&&s| s < 0.0).count(), signed.iter().filter(|&&s| s > 0.0).count());
    if pos_ > neg {
        uv.iter_mut().for_each(|q| q.y = -q.y);
    }
    let flat_area: f32 = tris.iter().map(|t| ((uv[t[1]] - uv[t[0]]).perp_dot(uv[t[2]] - uv[t[0]])).abs() * 0.5).sum();
    // The scale of the smoothed surface, which is what the stretch is judged against.
    let tri_area = |t: &[usize; 3]| (cx.spos[verts[t[1]] as usize] - cx.spos[verts[t[0]] as usize]).cross(cx.spos[verts[t[2]] as usize] - cx.spos[verts[t[0]] as usize]).length() * 0.5;
    let soft_area: f32 = tris.iter().map(tri_area).sum();
    if flat_area <= 1e-30 || area3 <= 0.0 || soft_area <= 1e-30 {
        return None;
    }
    let scale = (soft_area / flat_area).sqrt();
    uv.iter_mut().for_each(|q| *q *= scale);
    let (mut worst, mut sum) = (1.0f32, 0.0f32);
    let floor = cx.mean_area * 1e-4;
    for (i, t) in tris.iter().enumerate() {
        let f = faces[i] as usize;
        let q = t.map(|v| uv[v]);
        let s = (q[1] - q[0]).perp_dot(q[2] - q[0]);
        if tris.len() > 1 && cx.area[f] > floor && s > -cx.area[f] * 2.0 * 1e-4 {
            // Folded over, or flat as a line though the surface is not.
            return None;
        }
        // A lone triangle is laid out as it is, so its stretch is none (the smoothed surface it is judged against is not its own shape).
        let st = if tris.len() == 1 { 1.0 } else { stretch_tri(t.map(|v| cx.spos[verts[v] as usize]), q) };
        worst = worst.max(st);
        sum += st * cx.area[f];
    }
    if tris.len() > 1 && (worst > STRETCH || crosses_itself(&count, &uv)) {
        return None;
    }
    // Back out to the real surface's area, so every chart has the texel size the model's skin calls for.
    let back = (area3 / soft_area).sqrt();
    uv.iter_mut().for_each(|q| *q *= back);
    Some(Flat { verts, tris, uv, cuts: cuts.to_vec(), worst, mean: sum / area3.max(1e-30), area: area3 })
}

/// Where slits should open a chart so it lies flat. A chart with a hole in it (another chart sits there, or the surface has a gap) is cut from the hole to the
/// outer rim, which turns the ring into a disk with a slit. A point where the surface comes to a point (a cone: the corner angles of the smoothed surface round
/// it fall short of, or run over, a full turn by more than [`CONE`]) is cut to the nearest rim or slit, and the sharpest [`MAX_CONES`] are cut: opening a cone
/// along one path lays it flat with no stretch at all, where a conformal map of the whole cone spreads the missing angle over every triangle round the tip.
/// The paths run along cheap edges, so a slit takes a crease where one is near and keeps off the front.
fn slit_cuts(cx: &Ctx, faces: &[u32], have: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut angle: HashMap<u32, f32> = HashMap::new();
    let mut edge: HashMap<(u32, u32), (u8, f32)> = HashMap::new();
    for &f in faces {
        let t = cx.tris[f as usize];
        let p = t.map(|v| cx.spos[v as usize]);
        for k in 0..3 {
            let (a, b) = ((p[(k + 1) % 3] - p[k]).normalize_or_zero(), (p[(k + 2) % 3] - p[k]).normalize_or_zero());
            *angle.entry(t[k]).or_default() += a.dot(b).clamp(-1.0, 1.0).acos();
            let (u, v) = (t[k], t[(k + 1) % 3]);
            let e = edge.entry((u.min(v), u.max(v))).or_default();
            e.0 += 1;
            e.1 = e.1.max(cx.cost[f as usize * 3 + k]);
        }
    }
    // The rim's loops, each as its points and its length.
    let mut rim: HashMap<u32, Vec<u32>> = HashMap::new();
    for (&(a, b), &(n, _)) in &edge {
        if n == 1 {
            rim.entry(a).or_default().push(b);
            rim.entry(b).or_default().push(a);
        }
    }
    let mut loops: Vec<(f32, Vec<u32>)> = Vec::new();
    let mut seen: HashSet<u32> = HashSet::new();
    let mut starts: Vec<u32> = rim.keys().copied().collect();
    starts.sort_unstable();
    for s in starts {
        if !seen.insert(s) {
            continue;
        }
        let (mut list, mut len, mut i) = (vec![s], 0.0, 0);
        while i < list.len() {
            for &w in &rim[&list[i]] {
                if seen.insert(w) {
                    len += (cx.pos[w as usize] - cx.pos[list[i] as usize]).length();
                    list.push(w);
                }
            }
            i += 1;
        }
        loops.push((len, list));
    }
    if loops.is_empty() {
        return Vec::new();
    }
    let mut next: HashMap<u32, Vec<(u32, f32)>> = HashMap::new();
    for (&(a, b), &(n, cost)) in &edge {
        if n == 2 {
            let w = cost + 0.05 * (cx.pos[a as usize] - cx.pos[b as usize]).length() / cx.edge;
            next.entry(a).or_default().push((b, w));
            next.entry(b).or_default().push((a, w));
        }
    }
    // The cheapest path of edges from any of `from` to a point of `goal`, as the edges and the points on it.
    let cheapest = |from: &[u32], goal: &HashSet<u32>| -> Option<(Vec<(u32, u32)>, Vec<u32>)> {
        let mut dist: HashMap<u32, f32> = from.iter().map(|&v| (v, 0.0)).collect();
        let mut back: HashMap<u32, u32> = HashMap::new();
        let mut heap: BinaryHeap<Reverse<(u32, u32)>> = from.iter().map(|&v| Reverse((0u32, v))).collect();
        while let Some(Reverse((d, v))) = heap.pop() {
            if f32::from_bits(d) > dist[&v] {
                continue;
            }
            if goal.contains(&v) {
                let (mut edges, mut points, mut at) = (Vec::new(), vec![v], v);
                while let Some(&before) = back.get(&at) {
                    edges.push((at.min(before), at.max(before)));
                    points.push(before);
                    at = before;
                }
                return Some((edges, points));
            }
            for &(w, c) in next.get(&v).into_iter().flatten() {
                let nd = f32::from_bits(d) + c;
                if dist.get(&w).is_none_or(|&o| nd < o) {
                    dist.insert(w, nd);
                    back.insert(w, v);
                    heap.push(Reverse((key(nd), w)));
                }
            }
        }
        None
    };
    let mut out: Vec<(u32, u32)> = Vec::new();
    // Holes first: each joined to the outer rim, or to a slit that is.
    loops.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut goal: HashSet<u32> = loops[0].1.iter().copied().chain(have.iter().flat_map(|&(a, b)| [a, b])).collect();
    for hole in &loops[1..] {
        if hole.1.iter().any(|v| goal.contains(v)) {
            continue;
        }
        if let Some((edges, points)) = cheapest(&hole.1, &goal) {
            out.extend(edges);
            goal.extend(points);
            goal.extend(hole.1.iter().copied());
        }
    }
    // Then the cones, each to the nearest rim or slit.
    goal.extend(loops.iter().flat_map(|l| l.1.iter().copied()));
    // A cone is where the angles come up short over a point and the points next to it together: smoothing the grain off spreads a tip's missing angle over its
    // ring, so the ring is counted with it (and the clay's own noise, some points too little and some too much, cancels over a ring).
    let defect: HashMap<u32, f32> = angle.iter().filter(|(v, _)| !goal.contains(v)).map(|(&v, &a)| (v, std::f32::consts::TAU - a)).collect();
    let mut cones: Vec<(f32, u32)> = defect
        .iter()
        .map(|(&v, &d)| (v, d + next.get(&v).into_iter().flatten().map(|(w, _)| defect.get(w).copied().unwrap_or(0.0)).sum::<f32>()))
        .filter(|c| c.1.abs() > CONE)
        .map(|(v, d)| (d.abs(), v))
        .collect();
    cones.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    // One cone to a tip: the points round one already taken are not taken too.
    let mut taken: HashSet<u32> = HashSet::new();
    cones.retain(|&(_, v)| {
        let free = !taken.contains(&v);
        if free {
            taken.insert(v);
            taken.extend(next.get(&v).into_iter().flatten().map(|n| n.0));
        }
        free
    });
    cones.truncate(MAX_CONES);
    for &(_, from) in &cones {
        if goal.contains(&from) {
            continue;
        }
        if let Some((edges, points)) = cheapest(&[from], &goal) {
            out.extend(edges);
            goal.extend(points);
        }
    }
    out
}

/// [`flatten`] with the slits [`slit_cuts`] finds, besides the cuts the chart has already.
fn flatten_cut(cx: &Ctx, faces: &[u32], have: &[(u32, u32)]) -> Option<Flat> {
    let mut cuts = have.to_vec();
    cuts.extend(slit_cuts(cx, faces, have));
    flatten(cx, faces, &cuts)
}

trait MaxOr {
    fn max_or(self, fallback: Vec3) -> Vec3;
}

impl MaxOr for Vec3 {
    fn max_or(self, fallback: Vec3) -> Vec3 {
        if self == Vec3::ZERO { fallback } else { self }
    }
}

/// Whether the rim of a flat chart crosses itself: with every triangle the right way round, a rim that does not is a chart that does not overlap itself.
fn crosses_itself(edges: &HashMap<(usize, usize), u8>, uv: &[Vec2]) -> bool {
    let mut seg: Vec<(f32, f32, usize, usize)> = edges.iter().filter(|(_, c)| **c == 1).map(|(&(a, b), _)| (uv[a].x.min(uv[b].x), uv[a].x.max(uv[b].x), a, b)).collect();
    seg.sort_by(|a, b| a.0.total_cmp(&b.0));
    let side = |a: Vec2, b: Vec2, p: Vec2| (b - a).perp_dot(p - a);
    for i in 0..seg.len() {
        let (_, hi, a, b) = seg[i];
        for &(lo2, _, c, d) in &seg[i + 1..] {
            if lo2 > hi {
                break;
            }
            if a == c || a == d || b == c || b == d {
                continue;
            }
            let (pa, pb, pc, pd) = (uv[a], uv[b], uv[c], uv[d]);
            if side(pa, pb, pc) * side(pa, pb, pd) < 0.0 && side(pc, pd, pa) * side(pc, pd, pb) < 0.0 {
                return true;
            }
        }
    }
    false
}

/// One triangle as it is: put down on a plane with its corners in order, as the surface looks from outside (v down).
fn fan_of_one(cx: &Ctx, f: usize, t: &[usize; 3], count: usize) -> Vec<Vec2> {
    let p = cx.tris[f].map(|v| cx.pos[v as usize]);
    let e = p[1] - p[0];
    let l = e.length().max(1e-20);
    let (ex, nrm) = (e / l, cx.normal[f]);
    let ey = nrm.cross(ex);
    let mut out = vec![Vec2::ZERO; count];
    for k in 0..3 {
        let d = p[k] - p[0];
        // x along the first edge, y to the right of it seen from outside, so the corners run clockwise on a picture whose v is down.
        out[t[k]] = Vec2::new(d.dot(ex), d.dot(ey));
    }
    out
}

/// Least squares conformal maps: the flat that comes closest to keeping every triangle's angles, with two points held where `start` has them. Solved by
/// conjugate gradients on the normal equations, from the planar start.
fn lscm(cx: &Ctx, verts: &[u32], tris: &[[usize; 3]], start: &[Vec2], pins: [usize; 2]) -> Option<Vec<Vec2>> {
    let nv = verts.len();
    // Each triangle as the numbers of its two equations: a weight (wr, wi) for each corner.
    let mut rows: Vec<[(f64, f64); 3]> = Vec::with_capacity(tris.len());
    for t in tris {
        let p = t.map(|v| cx.spos[verts[v] as usize].as_dvec3());
        let e = p[1] - p[0];
        let l = e.length();
        let a2 = e.cross(p[2] - p[0]).length();
        if l < 1e-20 || a2 < 1e-20 {
            // A sliver with no area: no equation (it will not bend its neighbours).
            rows.push([(0.0, 0.0); 3]);
            continue;
        }
        let x = [0.0, l, (p[2] - p[0]).dot(e) / l];
        let y = [0.0, 0.0, a2 / l];
        let c = 1.0 / (a2 * 0.5).sqrt();
        let w = |i: usize| ((x[(i + 1) % 3] - x[(i + 2) % 3]) * c, (y[(i + 1) % 3] - y[(i + 2) % 3]) * c);
        rows.push([w(0), w(1), w(2)]);
    }
    let mut x: Vec<[f64; 2]> = start.iter().map(|q| [q.x as f64, q.y as f64]).collect();
    let mut fixed = vec![false; nv];
    fixed[pins[0]] = true;
    fixed[pins[1]] = true;
    // A^T A applied to a vector (the pinned entries come out zero).
    let apply = |v: &[[f64; 2]], out: &mut Vec<[f64; 2]>| {
        out.iter_mut().for_each(|o| *o = [0.0; 2]);
        for (t, w) in tris.iter().zip(&rows) {
            let (mut r1, mut r2) = (0.0, 0.0);
            for i in 0..3 {
                let [u, vv] = v[t[i]];
                r1 += w[i].0 * u - w[i].1 * vv;
                r2 += w[i].1 * u + w[i].0 * vv;
            }
            for i in 0..3 {
                out[t[i]][0] += w[i].0 * r1 + w[i].1 * r2;
                out[t[i]][1] += -w[i].1 * r1 + w[i].0 * r2;
            }
        }
        for (o, &f) in out.iter_mut().zip(&fixed) {
            if f {
                *o = [0.0; 2];
            }
        }
    };
    let mut diag = vec![[1e-30f64; 2]; nv];
    for (t, w) in tris.iter().zip(&rows) {
        for i in 0..3 {
            let d = w[i].0 * w[i].0 + w[i].1 * w[i].1;
            diag[t[i]][0] += d;
            diag[t[i]][1] += d;
        }
    }
    let mut g = vec![[0.0; 2]; nv];
    apply(&x, &mut g);
    let mut r: Vec<[f64; 2]> = g.iter().map(|g| [-g[0], -g[1]]).collect();
    let dot = |a: &[[f64; 2]], b: &[[f64; 2]]| a.iter().zip(b).map(|(a, b)| a[0] * b[0] + a[1] * b[1]).sum::<f64>();
    let mut z: Vec<[f64; 2]> = r.iter().zip(&diag).map(|(r, d)| [r[0] / d[0], r[1] / d[1]]).collect();
    let mut p = z.clone();
    let mut rz = dot(&r, &z);
    let r0 = dot(&r, &r).sqrt().max(1e-300);
    let mut q = vec![[0.0; 2]; nv];
    for _ in 0..(40 + 4 * nv).min(4000) {
        if dot(&r, &r).sqrt() <= 1e-9 * r0 {
            break;
        }
        apply(&p, &mut q);
        let pq = dot(&p, &q);
        if pq.abs() < 1e-300 {
            break;
        }
        let alpha = rz / pq;
        for i in 0..nv {
            x[i][0] += alpha * p[i][0];
            x[i][1] += alpha * p[i][1];
            r[i][0] -= alpha * q[i][0];
            r[i][1] -= alpha * q[i][1];
            z[i] = [r[i][0] / diag[i][0], r[i][1] / diag[i][1]];
        }
        let next = dot(&r, &z);
        let beta = next / rz;
        rz = next;
        for i in 0..nv {
            p[i][0] = z[i][0] + beta * p[i][0];
            p[i][1] = z[i][1] + beta * p[i][1];
        }
    }
    x.iter().all(|v| v[0].is_finite() && v[1].is_finite()).then(|| x.iter().map(|v| Vec2::new(v[0] as f32, v[1] as f32)).collect())
}

// ---------------------------------------------------------------------------------------------
// Making the charts

/// How many edges two triangle sets share, by which set each triangle is in.
fn borders(cx: &Ctx, of: &[u32]) -> HashMap<(u32, u32), f32> {
    let mut out: HashMap<(u32, u32), f32> = HashMap::new();
    for t in 0..cx.tris.len() {
        if of[t] == u32::MAX {
            continue;
        }
        for k in 0..3 {
            let nb = cx.nbr[t * 3 + k];
            if nb != u32::MAX && of[nb as usize] != u32::MAX && of[nb as usize] != of[t] && (t as u32) < nb {
                let (a, b) = (of[t].min(of[nb as usize]), of[t].max(of[nb as usize]));
                let (p, q) = (cx.tris[t][k], cx.tris[t][(k + 1) % 3]);
                *out.entry((a, b)).or_default() += (cx.pos[p as usize] - cx.pos[q as usize]).length();
            }
        }
    }
    out
}

/// The edges two charts share (`of` says which chart each triangle is in), less a stretch of them `keep` of the way round the longest run of them (0 to 1) that stays
/// joined: the cuts that tie a small chart to its neighbour by a hinge, so it hangs off it flat without being pulled to its shape all the way along.
fn hinge_cuts(cx: &Ctx, of: &[u32], a: u32, b: u32, keep: f32) -> Vec<(u32, u32)> {
    let mut shared: Vec<(u32, u32)> = Vec::new();
    for t in 0..cx.tris.len() {
        if of[t] != a {
            continue;
        }
        for k in 0..3 {
            let nb = cx.nbr[t * 3 + k];
            if nb != u32::MAX && of[nb as usize] == b {
                let (p, q) = (cx.tris[t][k], cx.tris[t][(k + 1) % 3]);
                shared.push((p.min(q), p.max(q)));
            }
        }
    }
    shared.sort_unstable();
    shared.dedup();
    let mut at: HashMap<u32, Vec<usize>> = HashMap::new();
    for (i, &(p, q)) in shared.iter().enumerate() {
        at.entry(p).or_default().push(i);
        at.entry(q).or_default().push(i);
    }
    // The longest run of joined edges, walked from one end (or anywhere, if it is a loop).
    let mut seen = vec![false; shared.len()];
    let mut best: Vec<usize> = Vec::new();
    let mut best_len = -1.0f32;
    let len_of = |i: usize| (cx.pos[shared[i].0 as usize] - cx.pos[shared[i].1 as usize]).length();
    for first in 0..shared.len() {
        if seen[first] {
            continue;
        }
        // Everything joined to it, to find an end.
        let (mut comp, mut stack) = (vec![first], vec![first]);
        seen[first] = true;
        while let Some(e) = stack.pop() {
            for v in [shared[e].0, shared[e].1] {
                for &o in &at[&v] {
                    if !seen[o] {
                        seen[o] = true;
                        comp.push(o);
                        stack.push(o);
                    }
                }
            }
        }
        let start = comp.iter().copied().find(|&e| [shared[e].0, shared[e].1].iter().any(|v| at[v].len() == 1)).unwrap_or(first);
        let (mut walk, mut used, mut e) = (vec![start], HashSet::from([start]), start);
        // Walk on from the end that has no other edge, through points with just two.
        let mut v = if at[&shared[start].0].len() == 1 { shared[start].1 } else { shared[start].0 };
        loop {
            let Some(&o) = at[&v].iter().find(|&&o| !used.contains(&o)) else { break };
            used.insert(o);
            walk.push(o);
            v = if shared[o].0 == v { shared[o].1 } else { shared[o].0 };
            e = o;
        }
        let _ = e;
        let len: f32 = walk.iter().map(|&i| len_of(i)).sum();
        if len > best_len {
            best_len = len;
            best = walk;
        }
    }
    let total: f32 = best.iter().map(|&i| len_of(i)).sum();
    let (lo, hi) = (total * (0.5 - keep * 0.5), total * (0.5 + keep * 0.5));
    let (mut run, mut hinge) = (0.0f32, HashSet::new());
    for &i in &best {
        let mid = run + len_of(i) * 0.5;
        if mid >= lo && mid <= hi {
            hinge.insert(i);
        }
        run += len_of(i);
    }
    (0..shared.len()).filter(|i| !hinge.contains(i)).map(|i| shared[i]).collect()
}

/// The charts of the whole surface, each laid flat: about `target` of them.
fn make_charts(cx: &Ctx, target: usize, ctl: &Ctl) -> Result<Vec<(Vec<u32>, Flat)>, Stop> {
    let mut sc = Scratch::new(cx.tris.len());
    let pieces = regions(cx);
    let total: f32 = cx.area.iter().sum();
    let mut work: Vec<Vec<u32>> = Vec::new();
    for piece in &pieces {
        let a: f32 = piece.iter().map(|&f| cx.area[f as usize]).sum();
        let k = ((target as f32 * a / total.max(1e-30)).round() as usize).max(1);
        work.extend(cluster(cx, &mut sc, piece, k));
        ctl.check()?;
    }
    // A chart that will not lie flat is cut in two, until every one does.
    let mut done: Vec<(Vec<u32>, Flat)> = Vec::new();
    while !work.is_empty() {
        ctl.check()?;
        let tried: Vec<Option<Flat>> = work.par_iter().map(|faces| flatten_cut(cx, faces, &[])).collect();
        let mut next = Vec::new();
        for (faces, got) in work.into_iter().zip(tried) {
            match got {
                Some(flat) => done.push((faces, flat)),
                None if faces.len() <= 1 => unreachable!("one triangle always lies flat"),
                None => {
                    let halves = cluster(cx, &mut sc, &faces, 2);
                    next.extend(halves);
                }
            }
        }
        work = next;
    }
    // Then the small ones are folded into a neighbour while the two still lie flat, down towards the count asked.
    let mut live: Vec<Option<(Vec<u32>, Flat)>> = done.into_iter().map(Some).collect();
    let mut stuck = vec![false; live.len()];
    loop {
        ctl.check()?;
        let count = live.iter().flatten().count();
        let mean = total / target.max(1) as f32;
        let mut of = vec![u32::MAX; cx.tris.len()];
        for (c, l) in live.iter().enumerate() {
            if let Some((faces, _)) = l {
                faces.iter().for_each(|&f| of[f as usize] = c as u32);
            }
        }
        let next = borders(cx, &of);
        let mut order: Vec<usize> = (0..live.len()).filter(|&c| live[c].is_some() && !stuck[c]).collect();
        order.sort_by(|&a, &b| live[a].as_ref().unwrap().1.area.total_cmp(&live[b].as_ref().unwrap().1.area));
        let Some(&small) = order.first() else { break };
        let area = live[small].as_ref().unwrap().1.area;
        if count <= target && area >= mean * 0.12 {
            break;
        }
        let mut mates: Vec<(u32, f32)> = next.iter().filter_map(|(&(a, b), &w)| if a as usize == small { Some((b, w)) } else if b as usize == small { Some((a, w)) } else { None }).collect();
        mates.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let tried: Vec<Option<(Vec<u32>, Flat)>> = mates
            .par_iter()
            .map(|&(m, _)| {
                let (mut faces, mut cuts) = (live[small].as_ref().unwrap().0.clone(), live[small].as_ref().unwrap().1.cuts.clone());
                faces.extend_from_slice(&live[m as usize].as_ref().unwrap().0);
                cuts.extend_from_slice(&live[m as usize].as_ref().unwrap().1.cuts);
                flatten_cut(cx, &faces, &cuts).map(|f| (faces, f))
            })
            .collect();
        let mut found = tried.into_iter().zip(&mates).find_map(|(t, &(m, _))| t.map(|t| (t, m)));
        // A small chart that will not lie flat joined all the way along may still hang off a neighbour by a hinge, the rest of their border a slit.
        if found.is_none() && area < mean * HINGE_BELOW {
            let attempts: Vec<(u32, f32)> = mates.iter().take(4).flat_map(|&(m, _)| HINGES.iter().map(move |&h| (m, h))).collect();
            let tried: Vec<Option<(Vec<u32>, Flat)>> = attempts
                .par_iter()
                .map(|&(m, keep)| {
                    let (mut faces, mut cuts) = (live[small].as_ref().unwrap().0.clone(), live[small].as_ref().unwrap().1.cuts.clone());
                    faces.extend_from_slice(&live[m as usize].as_ref().unwrap().0);
                    cuts.extend_from_slice(&live[m as usize].as_ref().unwrap().1.cuts);
                    cuts.extend(hinge_cuts(cx, &of, small as u32, m, keep));
                    flatten_cut(cx, &faces, &cuts).map(|f| (faces, f))
                })
                .collect();
            found = tried.into_iter().zip(&attempts).find_map(|(t, &(m, _))| t.map(|t| (t, m)));
        }
        match found {
            Some((merged, m)) => {
                live[small] = None;
                live[m as usize] = Some(merged);
                // The merged chart and its neighbours may merge with something now.
                stuck[m as usize] = false;
                for (&(a, b), _) in next.iter() {
                    if a == m || b == m {
                        stuck[a as usize] = false;
                        stuck[b as usize] = false;
                    }
                }
            }
            None => stuck[small] = true,
        }
    }
    Ok(live.into_iter().flatten().collect())
}

// ---------------------------------------------------------------------------------------------
// Packing

/// A chart turned to an angle, its triangles with the lower left corner of its box at the origin.
struct Turned {
    tris: Vec<[Vec2; 3]>,
    size: Vec2,
}

fn turned(flat: &Flat, tris: &[[usize; 3]], angle: f32) -> Turned {
    let (s, c) = angle.sin_cos();
    let r: Vec<Vec2> = flat.uv.iter().map(|q| Vec2::new(q.x * c - q.y * s, q.x * s + q.y * c)).collect();
    let (mut lo, mut hi) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
    for q in &r {
        lo = lo.min(*q);
        hi = hi.max(*q);
    }
    Turned { tris: tris.iter().map(|t| t.map(|v| r[v] - lo)).collect(), size: hi - lo }
}

/// The distance in texels from a point to a triangle, zero inside.
fn distance(p: Vec2, q: [Vec2; 3]) -> f32 {
    let area = (q[1] - q[0]).perp_dot(q[2] - q[0]);
    let s = area.signum();
    if (0..3).all(|i| (q[(i + 1) % 3] - q[i]).perp_dot(p - q[i]) * s >= 0.0) {
        return 0.0;
    }
    (0..3)
        .map(|i| {
            let (a, b) = (q[i], q[(i + 1) % 3]);
            let ab = b - a;
            let t = if ab.length_squared() > 0.0 { ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
            (p - (a + ab * t)).length()
        })
        .fold(f32::MAX, f32::min)
}

/// A chart drawn as the runs of filled cells on each row of the grid (`(row, from, to)`), with room round it for the gutter.
fn bitmap(shape: &Turned, scale: f32, cell: f32) -> (Vec<(usize, usize, usize)>, usize, usize) {
    let cols = ((shape.size.x * scale + 2.0 * PAD) / cell).ceil() as usize + 1;
    let rows = ((shape.size.y * scale + 2.0 * PAD) / cell).ceil() as usize + 1;
    let mut filled = vec![false; cols * rows];
    let reach = PAD + cell * 0.7072;
    for t in &shape.tris {
        let q = t.map(|p| p * scale + Vec2::splat(PAD));
        let (lo, hi) = (q[0].min(q[1]).min(q[2]) - Vec2::splat(reach), q[0].max(q[1]).max(q[2]) + Vec2::splat(reach));
        let (x0, x1) = (((lo.x / cell).floor().max(0.0)) as usize, ((hi.x / cell).ceil() as usize).min(cols));
        let (y0, y1) = (((lo.y / cell).floor().max(0.0)) as usize, ((hi.y / cell).ceil() as usize).min(rows));
        for y in y0..y1 {
            for x in x0..x1 {
                if !filled[y * cols + x] && distance(Vec2::new((x as f32 + 0.5) * cell, (y as f32 + 0.5) * cell), q) <= reach {
                    filled[y * cols + x] = true;
                }
            }
        }
    }
    let mut runs = Vec::new();
    for y in 0..rows {
        let mut x = 0;
        while x < cols {
            if filled[y * cols + x] {
                let from = x;
                while x < cols && filled[y * cols + x] {
                    x += 1;
                }
                runs.push((y, from, x));
            } else {
                x += 1;
            }
        }
    }
    (runs, cols, rows)
}

/// The map as it fills: for each cell, how far along its row the next filled cell is.
struct Grid {
    side: usize,
    next: Vec<u16>,
}

impl Grid {
    fn new(side: usize) -> Grid {
        Grid { side, next: (0..side * side).map(|i| (side - i % side) as u16).collect() }
    }

    /// The lowest, then leftmost, place the runs fit at, or none.
    fn find(&self, runs: &[(usize, usize, usize)], cols: usize, rows: usize) -> Option<(usize, usize)> {
        if cols > self.side || rows > self.side {
            return None;
        }
        for y in 0..=(self.side - rows) {
            let mut x = 0;
            'across: while x + cols <= self.side {
                for &(r, a, b) in runs {
                    let gap = self.next[(y + r) * self.side + x + a] as usize;
                    // `gap` cells from here to the next filled one: a run longer than that hits it.
                    if gap < b - a {
                        // Step past the filled cell.
                        let hit = x + a + gap;
                        x = hit + 1 - a;
                        continue 'across;
                    }
                }
                return Some((x, y));
            }
        }
        None
    }

    fn put(&mut self, runs: &[(usize, usize, usize)], at: (usize, usize)) {
        let s = self.side;
        let mut touched = Vec::new();
        for &(r, a, b) in runs {
            let row = at.1 + r;
            for x in at.0 + a..at.0 + b {
                self.next[row * s + x] = 0;
            }
            touched.push(row);
        }
        touched.sort_unstable();
        touched.dedup();
        for row in touched {
            for x in (0..s).rev() {
                let i = row * s + x;
                if self.next[i] != 0 {
                    self.next[i] = if x + 1 < s { self.next[i + 1] + 1 } else { 1 };
                }
            }
        }
    }
}

/// Where each chart lands (which turn of it, and its cell) at this scale, or none if they do not all fit.
fn place(shapes: &[Vec<Turned>], order: &[usize], scale: f32, side: usize, cell: f32) -> Option<Vec<(usize, (usize, usize))>> {
    let mut grid = Grid::new(side);
    let mut at = vec![(0, (0, 0)); shapes.len()];
    for &c in order {
        let tries: Vec<_> = shapes[c].par_iter().enumerate().map(|(i, s)| (i, bitmap(s, scale, cell))).collect();
        let found: Vec<Option<(usize, usize, usize, (usize, usize))>> = tries.par_iter().map(|(i, (runs, cols, rows))| grid.find(runs, *cols, *rows).map(|p| (p.1 + rows, p.0, *i, p))).collect();
        let (_, _, i, p) = found.into_iter().flatten().min_by_key(|b| (b.0, b.1, b.2))?;
        grid.put(&tries[i].1.0, p);
        at[c] = (i, p);
    }
    Some(at)
}

// ---------------------------------------------------------------------------------------------
// The whole

/// Lays the triangles flat in a unit square of UVs for a `side` by `side` map, in about `target` islands, with charts that stop at the seams.
pub fn unwrap_islands(pos: &[Vec3], tris: &[[u32; 3]], side: u32, seams: &Seams, target: usize, ctl: &Ctl) -> Result<Islands, Stop> {
    let cx = Ctx::new(pos, tris, seams, ctl)?;
    let charts = make_charts(&cx, target.max(1), ctl)?;
    ctl.check()?;
    let n = tris.len();
    // Each chart's triangles in its own numbering, and turned to the angle that boxes it tightest, and from there by eighths of a turn.
    let (turns, orders_count, grid) = effort(charts.len());
    let locals: Vec<&Vec<[usize; 3]>> = charts.iter().map(|(_, f)| &f.tris).collect();
    let shapes: Vec<Vec<Turned>> = charts
        .par_iter()
        .zip(&locals)
        .map(|((_, flat), local)| {
            let tight = (0..18)
                .map(|i| i as f32 * std::f32::consts::FRAC_PI_2 / 18.0)
                .map(|a| {
                    let t = turned(flat, local, a);
                    (t.size.x * t.size.y, a)
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map_or(0.0, |b| b.1);
            (0..turns).map(|j| turned(flat, local, tight + j as f32 * std::f32::consts::TAU / turns as f32)).collect()
        })
        .collect();
    ctl.check()?;
    // The biggest scale (texels to a unit of the model) at which every chart fits, by halving between one that does and one that cannot.
    let cell = (side as f32 / grid as f32).floor().max(1.0);
    let cells = (side as f32 / cell).floor() as usize;
    let used: f32 = charts.iter().map(|c| c.1.area).sum();
    let ceiling = (side as f32 * side as f32 / used.max(1e-30)).sqrt();
    let mut order: Vec<usize> = (0..charts.len()).collect();
    // Several orders to set the charts down in (the biggest first, then the same shaken a little): a layout is as good as the best of them at that scale.
    order.sort_by(|&a, &b| charts[b].1.area.total_cmp(&charts[a].1.area));
    let mut orders = vec![order.clone()];
    let mut seed = 0x9e37_79b9u32;
    for _ in 1..orders_count {
        let mut weighted: Vec<(f32, usize)> = order
            .iter()
            .map(|&c| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (charts[c].1.area * (0.6 + 0.8 * (seed >> 8) as f32 / (1u32 << 24) as f32), c)
            })
            .collect();
        weighted.sort_by(|a, b| b.0.total_cmp(&a.0));
        orders.push(weighted.into_iter().map(|w| w.1).collect());
    }
    let fits = |scale: f32| orders.par_iter().find_map_first(|o| place(&shapes, o, scale, cells, cell));
    let (mut good, mut bad) = (0.0f32, ceiling);
    let mut best = None;
    // Start from a scale most layouts fit at and come down until one does, so the halving is short.
    let mut probe = ceiling * 0.75;
    for _ in 0..40 {
        if let Some(at) = fits(probe) {
            good = probe;
            best = Some(at);
            break;
        }
        bad = probe;
        probe *= 0.75;
        ctl.check()?;
    }
    if best.is_some() {
        for _ in 0..8 {
            if bad - good < good * 0.003 {
                break;
            }
            let mid = (good + bad) * 0.5;
            match fits(mid) {
                Some(at) => {
                    good = mid;
                    best = Some(at);
                }
                None => bad = mid,
            }
            ctl.check()?;
        }
    }
    let at = best.ok_or_else(|| Stop::Failed("the charts of the new surface don't fit on a map".to_string()))?;
    let scale = good;
    let inv = 1.0 / side as f32;
    let mut uv = vec![[0.0f32; 2]; n * 3];
    for (c, (faces, _)) in charts.iter().enumerate() {
        let (turn, (x, y)) = at[c];
        let shape = &shapes[c][turn];
        for (i, &f) in faces.iter().enumerate() {
            for k in 0..3 {
                let q = shape.tris[i][k] * scale + Vec2::splat(PAD) + Vec2::new(x as f32, y as f32) * cell;
                uv[f as usize * 3 + k] = [q.x * inv, q.y * inv];
            }
        }
    }
    let coverage: f32 = uv.chunks(3).map(|q| (Vec2::from(q[1]) - Vec2::from(q[0])).perp_dot(Vec2::from(q[2]) - Vec2::from(q[0])).abs() * 0.5).sum();
    let worst = charts.iter().map(|c| c.1.worst).fold(1.0, f32::max);
    let mean = charts.iter().map(|c| c.1.mean * c.1.area).sum::<f32>() / used.max(1e-30);
    Ok(Islands { uv, charts: charts.len(), coverage, worst, mean })
}
