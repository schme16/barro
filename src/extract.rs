//! Extract: the masked part of a model, made into a shell of its own, so a plate, a cape, a collar or a boot can be sculpted apart.
//!
//! The triangles whose points are masked from a level on are taken as they are (the **outside** of the shell). A second copy of them
//! is pushed along smoothed normals by the thickness (the **inside**, turned the other way round), and a band of side triangles
//! closes the rim between the two. What comes out is a closed surface, so remesh, the subdivision levels (Loop) and dynamic topology
//! all take it.
//!
//! - **Where the thickness goes** is the choice of side: out from the clay, in under it, or half each way.
//! - **Even triangles**: the outside and inside keep the model's own triangles, and the band is cut into as many rows as the
//!   thickness is worth in edge lengths (up to `MAX_ROWS`), so its triangles are about as big as the rest.
//! - **Rim smoothing** eases the outline along itself (Taubin steps, so it doesn't shrink); **shell smoothing** does the same to
//!   the points inside it, with the rim held.
//! - **A pinch**, a point where the picked triangles touch only by that point, is made into one point for each side of it, so
//!   the rim is a set of clean loops and the shell has no point shared by two sheets.
//! - **Face sets** go with the triangles they were on; the inside and the rim each get a set of their own, after the highest in use.
//! - **Layers** (`layers.rs`) go by point: the inside and the band take the row of the point they stand on.
//!
//! Nothing here touches the window or the card, so the whole of it is tested without either.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use glam::Vec3;
use rayon::prelude::*;

use crate::history::MeshData;
use crate::layers::Layers;
use crate::mesh::{SculptMesh, is_blank};
use crate::remesh::{Ctl, Stop};
use crate::skin::Skin;

/// The most rows the band is cut into: a thick plate on a fine model has long thin side triangles rather than a million of them.
pub const MAX_ROWS: usize = 24;

/// How many times the normals are averaged with their neighbours before the offset, so a point on a ridge doesn't push through its neighbour.
const NORMAL_PASSES: usize = 3;

const NONE: u32 = u32::MAX;

/// What the shell is made from: the model as the worker has it, flat.
pub struct Source {
    pub pos: Vec<Vec3>,
    pub tris: Arc<Vec<[u32; 3]>>,
    pub mask: Vec<f32>,
    pub hidden: Arc<Vec<u64>>,
    pub sets: Arc<Vec<u16>>,
    /// The painting the model has (`skin.rs`), when it is painted: a shell built `with_uv` says where each of its corners takes its UV from.
    pub skin: Option<Arc<Skin>>,
}

/// Which way the thickness goes from the clay.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    /// Out from the surface: the plate sits on the clay it was taken from.
    Out,
    /// In under the surface.
    In,
    /// Half each way.
    Both,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Params {
    /// The mask value from which a triangle counts as masked (the mean of its three points).
    pub level: f32,
    /// How thick, in the model's own units.
    pub thickness: f32,
    pub side: Side,
    /// Smoothing of the outline, in steps (each is a pair, one shrinking and one growing).
    pub rim: u32,
    /// The same for the points inside the outline.
    pub shell: u32,
    /// Whether the shell keeps the mask the clay had (each point takes the mask of the point it stands on). Off, the shell is free to sculpt.
    pub keep_mask: bool,
}

impl Default for Params {
    fn default() -> Params {
        Params { level: 0.5, thickness: 0.05, side: Side::Out, rim: 0, shell: 0, keep_mask: false }
    }
}

/// A finished shell, as plain lists (see `into_mesh`).
pub struct Shell {
    pub pos: Vec<Vec3>,
    pub tris: Vec<[u32; 3]>,
    /// A face set for every triangle.
    pub sets: Vec<u16>,
    /// The point of the model each point stands on or came from.
    pub from: Vec<u32>,
    /// The mask of each point, or empty when it isn't kept.
    pub mask: Vec<f32>,
    /// How many of the model's triangles were taken.
    pub picked: usize,
    /// For a painted model (built `with_uv`): the model's triangles that were taken, and for every corner of the shell (three to a triangle) the corner of the
    /// model's triangles (its number times three, and its place) it stands on, which is where it takes its UV (`skincarry::keep_shell`). Empty otherwise.
    pub taken: Vec<u32>,
    pub corner: Vec<u32>,
    /// How many rows the band has, and how many triangles it has in all.
    pub rows: usize,
    #[cfg_attr(not(test), allow(dead_code))] // the tests count them
    pub band_tris: usize,
    /// The sets the inside and the rim were given.
    #[cfg_attr(not(test), allow(dead_code))]
    pub inside_set: u16,
    #[cfg_attr(not(test), allow(dead_code))]
    pub rim_set: u16,
}

impl Shell {
    /// The mesh, with its sets and `layers` (the model's, carried over by point; none when the model has none).
    pub fn into_mesh(self, layers: &Layers) -> SculptMesh {
        let carried = carry_layers(layers, &self.from);
        let data = MeshData { pos: self.pos, tris: Arc::new(self.tris), mask: self.mask, colour: Default::default(), hidden: Arc::default(), sets: Arc::new(self.sets), multi: None, layers: None, skin: None };
        let mut mesh = data.into_mesh();
        mesh.layers = carried;
        mesh
    }
}

/// The layers of the points in `from`, in that order.
pub fn carry_layers(layers: &Layers, from: &[u32]) -> Layers {
    let mut out = Layers::default();
    for ch in 0..layers.len() {
        let c = layers.channel(ch);
        let place = out.add(&c.name, c.stride, from.len(), 0.0);
        let dst = out.channel_mut(place);
        dst.values.par_chunks_mut(c.stride).zip(from.par_iter()).for_each(|(row, &v)| row.copy_from_slice(&c.values[v as usize * c.stride..(v as usize + 1) * c.stride]));
    }
    out
}

fn stopped(ctl: &Ctl) -> Result<(), Stop> {
    if ctl.cancel.load(Ordering::Relaxed) { Err(Stop::Cancelled) } else { Ok(()) }
}

fn hidden_bit(bits: &[u64], t: usize) -> bool {
    bits.get(t / 64).is_some_and(|w| w >> (t % 64) & 1 == 1)
}

/// The triangles that count as masked: not blank, not hidden, and a mean mask of `level` or more over their points.
fn pick(src: &Source, level: f32) -> Vec<u32> {
    if src.mask.is_empty() {
        return Vec::new();
    }
    let m = |v: u32| src.mask.get(v as usize).copied().unwrap_or(0.0);
    (0..src.tris.len())
        .into_par_iter()
        .filter(|&t| {
            let tri = src.tris[t];
            !is_blank(tri) && !hidden_bit(&src.hidden, t) && (m(tri[0]) + m(tri[1]) + m(tri[2])) / 3.0 >= level - 1e-6
        })
        .map(|t| t as u32)
        .collect()
}

/// A point for each side of a pinch: `tris` are the picked triangles on the compact points `nv`, `nb[3k + j]` is the half-edge across edge
/// `j` of triangle `k` (or `NONE`), and `outdeg` how many rim edges leave each point. Returns the points added (each a copy of one that
/// was already there, which the caller gives its position and source).
fn split_pinches(tris: &mut [[u32; 3]], nb: &[u32], outdeg: &[u8], nv: usize) -> Vec<u32> {
    let mut corners: Vec<(u32, u32)> = Vec::new();
    for (k, t) in tris.iter().enumerate() {
        for j in 0..3 {
            if outdeg[t[j] as usize] >= 2 {
                corners.push((t[j], (k * 3 + j) as u32));
            }
        }
    }
    corners.sort_unstable();
    let mut copies: Vec<u32> = Vec::new();
    let mut i = 0;
    while i < corners.len() {
        let v = corners[i].0;
        let mut j = i;
        while j < corners.len() && corners[j].0 == v {
            j += 1;
        }
        let group = &corners[i..j];
        // Joined by the edges they share, the corners of one fan are one piece.
        let mut parent: Vec<usize> = (0..group.len()).collect();
        fn find(p: &mut [usize], mut x: usize) -> usize {
            while p[x] != x {
                p[x] = p[p[x]];
                x = p[x];
            }
            x
        }
        let local = |corner: u32| group.binary_search_by_key(&corner, |c| c.1).ok();
        for (gi, &(_, c)) in group.iter().enumerate() {
            let (k, jj) = ((c / 3) as usize, (c % 3) as usize);
            // The two edges of this triangle that touch the point: the one leaving it (jj) and the one arriving (jj + 2).
            for e in [jj, (jj + 2) % 3] {
                let h = nb[k * 3 + e];
                if h == NONE {
                    continue;
                }
                let (k2, e2) = ((h / 3) as usize, (h % 3) as usize);
                // The far triangle's corner on the same point: the start of its half-edge or the end of it.
                let corner = if tris[k2][e2] == v { h } else { (k2 * 3 + (e2 + 1) % 3) as u32 };
                if let Some(other) = local(corner) {
                    let (a, b) = (find(&mut parent, gi), find(&mut parent, other));
                    if a != b {
                        parent[a] = b;
                    }
                }
            }
        }
        // The first piece keeps the point; every other gets a new one.
        let mut made: Vec<(usize, u32)> = Vec::new();
        let first = find(&mut parent, 0);
        for gi in 0..group.len() {
            let r = find(&mut parent, gi);
            if r == first {
                continue;
            }
            let new = match made.iter().find(|m| m.0 == r) {
                Some(m) => m.1,
                None => {
                    let id = (nv + copies.len()) as u32;
                    copies.push(v);
                    made.push((r, id));
                    id
                }
            };
            let c = group[gi].1;
            tris[(c / 3) as usize][(c % 3) as usize] = new;
        }
        i = j;
    }
    copies
}

/// One step of Laplacian smoothing (`factor` of the way to the mean of the neighbours; a negative one grows what a positive one shrank)
/// on the points `only` says yes to, from the places they were (not from each other's new ones).
fn relax(pos: &mut Vec<Vec3>, vt_start: &[u32], vt: &[u32], tris: &[[u32; 3]], only: &(dyn Fn(usize) -> bool + Sync), factor: f32) {
    let next: Vec<Vec3> = (0..pos.len())
        .into_par_iter()
        .map(|v| {
            if !only(v) {
                return pos[v];
            }
            let (mut sum, mut n) = (Vec3::ZERO, 0.0);
            for &k in &vt[vt_start[v] as usize..vt_start[v + 1] as usize] {
                for &w in &tris[k as usize] {
                    if w as usize != v {
                        sum += pos[w as usize];
                        n += 1.0;
                    }
                }
            }
            if n == 0.0 { pos[v] } else { pos[v] + (sum / n - pos[v]) * factor }
        })
        .collect();
    *pos = next;
}

/// Makes the shell. `Err(Stop::Failed)` says why when there's nothing to take.
pub fn build(src: &Source, p: &Params, ctl: &Ctl) -> Result<Shell, Stop> {
    build_with(src, p, false, ctl)
}

/// `build`, and with `with_uv` (and a painted model) the shell also says where each corner of it takes its UV from.
pub fn build_with(src: &Source, p: &Params, with_uv: bool, ctl: &Ctl) -> Result<Shell, Stop> {
    let with_uv = with_uv && src.skin.is_some();
    let say = |f: f32| (ctl.say)(f);
    say(0.0);
    let sel = pick(src, p.level);
    if sel.is_empty() {
        return Err(Stop::Failed(if src.mask.is_empty() { "nothing is masked".to_string() } else { "nothing is masked that much".to_string() }));
    }
    stopped(ctl)?;
    say(0.1);
    let m = sel.len();
    let mut ctris: Vec<[u32; 3]> = sel.par_iter().map(|&t| src.tris[t as usize]).collect();

    // Which picked triangle is across each edge: the half-edges sorted by their two ends, and the runs of equal ends paired off.
    let mut edges: Vec<(u64, u32)> = Vec::with_capacity(m * 3);
    for (k, t) in ctris.iter().enumerate() {
        for j in 0..3 {
            let (a, b) = (t[j], t[(j + 1) % 3]);
            edges.push((((a.min(b) as u64) << 32) | a.max(b) as u64, (k * 3 + j) as u32));
        }
    }
    edges.par_sort_unstable();
    let mut nb = vec![NONE; m * 3];
    let mut i = 0;
    while i < edges.len() {
        let mut j = i + 1;
        while j < edges.len() && edges[j].0 == edges[i].0 {
            j += 1;
        }
        let mut at = i;
        while at + 1 < j {
            let (a, b) = (edges[at].1, edges[at + 1].1);
            nb[a as usize] = b;
            nb[b as usize] = a;
            at += 2;
        }
        i = j;
    }
    drop(edges);
    stopped(ctl)?;
    say(0.25);

    // The points the picked triangles use, in the model's own order (so they stay in its tight pages).
    let n_src = src.pos.len();
    let mut remap = vec![NONE; n_src];
    for t in &ctris {
        for &v in t {
            remap[v as usize] = 0;
        }
    }
    let mut bsrc: Vec<u32> = Vec::new();
    for (v, r) in remap.iter_mut().enumerate() {
        if *r == 0 {
            *r = bsrc.len() as u32;
            bsrc.push(v as u32);
        }
    }
    let mut btris: Vec<[u32; 3]> = ctris.par_iter().map(|t| t.map(|v| remap[v as usize])).collect();
    drop(remap);
    drop(std::mem::take(&mut ctris));
    let mut nv = bsrc.len();

    // A point with two or more rim edges leaving it is a pinch.
    let mut outdeg = vec![0u8; nv];
    let mut pinched = false;
    for (k, t) in btris.iter().enumerate() {
        for j in 0..3 {
            if nb[k * 3 + j] == NONE {
                let d = &mut outdeg[t[j] as usize];
                *d = d.saturating_add(1);
                pinched |= *d >= 2;
            }
        }
    }
    if pinched {
        let copies = split_pinches(&mut btris, &nb, &outdeg, nv);
        for v in copies {
            bsrc.push(bsrc[v as usize]);
        }
        nv = bsrc.len();
    }
    drop(outdeg);
    let mut pos: Vec<Vec3> = bsrc.par_iter().map(|&v| src.pos[v as usize]).collect();
    stopped(ctl)?;
    say(0.35);

    // The rim: the half-edges with no picked triangle across, which loop round head to tail.
    let mut rim: Vec<(u32, u32)> = Vec::new();
    // For a painted model, the old corners each end of a rim edge stands on (in the triangle that has the edge).
    let mut rim_src: Vec<(u32, u32)> = Vec::new();
    for (k, t) in btris.iter().enumerate() {
        for j in 0..3 {
            if nb[k * 3 + j] == NONE {
                rim.push((t[j], t[(j + 1) % 3]));
                if with_uv {
                    rim_src.push((sel[k] * 3 + j as u32, sel[k] * 3 + (j as u32 + 1) % 3));
                }
            }
        }
    }
    drop(nb);
    let (mut prev, mut next) = (vec![NONE; nv], vec![NONE; nv]);
    for &(a, b) in &rim {
        next[a as usize] = b;
        prev[b as usize] = a;
    }
    // The points on the rim, each once, with a number for the band's columns.
    let rim_pts: Vec<u32> = (0..nv as u32).filter(|&v| next[v as usize] != NONE).collect();
    let mut rim_no = vec![NONE; nv];
    for (n, &v) in rim_pts.iter().enumerate() {
        rim_no[v as usize] = n as u32;
    }

    // Which triangles touch each point, for the smoothing and the normals.
    let mut vt_start = vec![0u32; nv + 1];
    for t in &btris {
        for &v in t {
            vt_start[v as usize + 1] += 1;
        }
    }
    for v in 0..nv {
        vt_start[v + 1] += vt_start[v];
    }
    let mut vt = vec![0u32; m * 3];
    {
        let mut fill = vt_start.clone();
        for (k, t) in btris.iter().enumerate() {
            for &v in t {
                vt[fill[v as usize] as usize] = k as u32;
                fill[v as usize] += 1;
            }
        }
    }

    // The outline eased along itself, then the points inside it, each by pairs of steps that shrink and grow.
    if p.rim > 0 && !rim_pts.is_empty() {
        let on_rim = |v: usize| next[v] != NONE && prev[v] != NONE;
        for _ in 0..p.rim {
            for f in [0.5f32, -0.53] {
                let from = pos.clone();
                pos.par_iter_mut().enumerate().for_each(|(v, x)| {
                    if on_rim(v) {
                        let mid = (from[prev[v] as usize] + from[next[v] as usize]) * 0.5;
                        *x = from[v] + (mid - from[v]) * f;
                    }
                });
            }
            stopped(ctl)?;
        }
    }
    say(0.45);
    if p.shell > 0 {
        let inside = |v: usize| next[v] == NONE;
        for s in 0..p.shell {
            for f in [0.5f32, -0.53] {
                relax(&mut pos, &vt_start, &vt, &btris, &inside, f);
            }
            stopped(ctl)?;
            say(0.45 + 0.2 * (s + 1) as f32 / p.shell as f32);
        }
    }
    say(0.65);

    let t = p.thickness.max(1e-6);
    // The band's rows: as many as the thickness is edge lengths of the rim.
    let mean_edge = if rim.is_empty() { t } else { rim.iter().map(|&(a, b)| (pos[a as usize] - pos[b as usize]).length()).sum::<f32>() / rim.len() as f32 };
    let rows = ((t / mean_edge.max(1e-9)).round() as usize).clamp(1, MAX_ROWS);

    // Normals of the points as the triangles' areas see them, averaged with the neighbours a few times.
    let mut nrm: Vec<Vec3> = (0..nv)
        .into_par_iter()
        .map(|v| {
            let mut n = Vec3::ZERO;
            for &k in &vt[vt_start[v] as usize..vt_start[v + 1] as usize] {
                let t = btris[k as usize];
                n += (pos[t[1] as usize] - pos[t[0] as usize]).cross(pos[t[2] as usize] - pos[t[0] as usize]);
            }
            n.normalize_or_zero()
        })
        .collect();
    // The thicker the shell against the rim's edges, the further the normals are spread, so the sides don't fold where the outline turns in.
    for _ in 0..(NORMAL_PASSES + rows / 2).min(NORMAL_PASSES + 9) {
        let from = nrm.clone();
        nrm.par_iter_mut().enumerate().for_each(|(v, n)| {
            let mut sum = from[v];
            for &k in &vt[vt_start[v] as usize..vt_start[v + 1] as usize] {
                for &w in &btris[k as usize] {
                    if w as usize != v {
                        sum += from[w as usize] * 0.5;
                    }
                }
            }
            *n = sum.normalize_or_zero();
        });
    }
    stopped(ctl)?;
    say(0.75);

    // The two faces: the outside at `hi` along the normal, the inside at `lo`.
    let (lo, hi) = match p.side {
        Side::Out => (0.0, t),
        Side::In => (-t, 0.0),
        Side::Both => (-t * 0.5, t * 0.5),
    };
    let outer: Vec<Vec3> = pos.par_iter().zip(&nrm).map(|(p, n)| *p + *n * hi).collect();
    let inner: Vec<Vec3> = pos.par_iter().zip(&nrm).map(|(p, n)| *p + *n * lo).collect();

    // Points: the outside, the inside, then the points between them down each rim point's column.
    let between = rows - 1;
    let mut all: Vec<Vec3> = Vec::with_capacity(nv * 2 + rim_pts.len() * between);
    all.extend_from_slice(&outer);
    all.extend_from_slice(&inner);
    let mut from: Vec<u32> = Vec::with_capacity(all.capacity());
    from.extend_from_slice(&bsrc);
    from.extend_from_slice(&bsrc);
    for &v in &rim_pts {
        for s in 1..rows {
            all.push(outer[v as usize].lerp(inner[v as usize], s as f32 / rows as f32));
            from.push(bsrc[v as usize]);
        }
    }
    let col = |v: u32, s: usize| -> u32 {
        if s == 0 { v } else if s == rows { nv as u32 + v } else { (2 * nv + rim_no[v as usize] as usize * between + s - 1) as u32 }
    };

    // Triangles: the outside as it was, the inside turned over, the band cut along its shorter diagonals.
    let high = if src.sets.is_empty() { 0 } else { src.sets.par_iter().copied().max().unwrap_or(0) };
    let (inside_set, rim_set) = (high.saturating_add(1), high.saturating_add(2));
    let band: Vec<[u32; 3]> = rim
        .par_iter()
        .flat_map_iter(|&(a, b)| {
            let all = &all;
            (0..rows).flat_map(move |s| {
                let (a0, a1, b0, b1) = (col(a, s), col(a, s + 1), col(b, s), col(b, s + 1));
                let (d1, d2) = ((all[a0 as usize] - all[b1 as usize]).length_squared(), (all[a1 as usize] - all[b0 as usize]).length_squared());
                if d1 <= d2 { [[a0, a1, b1], [a0, b1, b0]] } else { [[a0, a1, b0], [a1, b1, b0]] }
            })
        })
        .collect();
    // The band's corners take the UVs of the rim edge they hang from: a corner in the column of the edge's first point has that point's, the others the second's.
    let corner: Vec<u32> = if with_uv {
        let owner = |w: u32| -> u32 {
            let (w, n) = (w as usize, nv);
            if w < n { w as u32 } else if w < 2 * n { (w - n) as u32 } else { rim_pts[(w - 2 * n) / between] }
        };
        let mut c: Vec<u32> = Vec::with_capacity((m * 2 + band.len()) * 3);
        c.extend(sel.iter().flat_map(|&t| [t * 3, t * 3 + 1, t * 3 + 2]));
        c.extend(sel.iter().flat_map(|&t| [t * 3, t * 3 + 2, t * 3 + 1]));
        c.extend(band.par_iter().enumerate().flat_map_iter(|(i, t)| {
            let (a, (sa, sb)) = (rim[i / (rows * 2)].0, rim_src[i / (rows * 2)]);
            t.map(|w| if owner(w) == a { sa } else { sb })
        }).collect::<Vec<u32>>());
        c
    } else {
        Vec::new()
    };
    let mut tris: Vec<[u32; 3]> = Vec::with_capacity(m * 2 + band.len());
    tris.extend_from_slice(&btris);
    let n = nv as u32;
    tris.extend(btris.iter().map(|t| [t[0] + n, t[2] + n, t[1] + n]));
    let band_tris = band.len();
    tris.extend(band);
    let mut sets: Vec<u16> = Vec::with_capacity(tris.len());
    if src.sets.is_empty() {
        sets.resize(m, 0);
    } else {
        sets.extend(sel.iter().map(|&t| src.sets.get(t as usize).copied().unwrap_or(0)));
    }
    sets.resize(m * 2, inside_set);
    sets.resize(tris.len(), rim_set);
    say(0.9);
    stopped(ctl)?;
    let mask: Vec<f32> = if p.keep_mask && !src.mask.is_empty() { from.par_iter().map(|&v| src.mask.get(v as usize).copied().unwrap_or(0.0)).collect() } else { Vec::new() };
    Ok(Shell { pos: all, tris, sets, from, mask, picked: m, taken: if with_uv { sel } else { Vec::new() }, corner, rows, band_tris, inside_set, rim_set })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;

    /// A sphere with the cap above `y` masked.
    pub fn capped(level: u32, cap: f32) -> Source {
        let m = SculptMesh::icosphere(level, 1.0);
        let mask = m.pos.iter().map(|p| if p.y > cap { 1.0 } else { 0.0 }).collect();
        Source { pos: m.pos.clone(), tris: m.tris.clone(), mask, hidden: Arc::default(), sets: Arc::default(), skin: None }
    }

    fn make(src: &Source, p: &Params) -> Shell {
        let (say, cancel) = (|_f: f32| {}, AtomicBool::new(false));
        match build(src, p, &Ctl { say: &say, cancel: &cancel }) {
            Ok(s) => s,
            Err(Stop::Failed(why)) => panic!("{why}"),
            Err(Stop::Cancelled) => panic!("cancelled"),
        }
    }

    /// A painted sphere with the cap above `y` masked (the painting is the gradient of `skinundo_tests::painted`).
    fn painted_cap(level: u32, cap: f32) -> (Source, SculptMesh) {
        let m = crate::skinundo_tests::painted(level);
        let mut src = capped(level, cap);
        src.skin = m.skin().cloned();
        (src, m)
    }

    fn make_uv(src: &Source, p: &Params) -> Shell {
        let (say, cancel) = (|_f: f32| {}, AtomicBool::new(false));
        build_with(src, p, true, &Ctl { say: &say, cancel: &cancel }).unwrap_or_else(|_| panic!("the build stopped"))
    }

    #[test]
    fn every_corner_of_a_painted_shell_stands_on_the_old_corner_of_its_own_point() {
        let (src, _) = painted_cap(3, 0.3);
        let old = src.skin.clone().unwrap();
        for p in [Params::default(), Params { thickness: 0.2, side: Side::Both, rim: 3, shell: 2, ..Params::default() }, Params { thickness: 0.01, side: Side::In, ..Params::default() }] {
            let s = make_uv(&src, &p);
            assert_eq!(s.corner.len(), s.tris.len() * 3);
            assert_eq!(s.taken.len(), s.picked);
            for (t, tri) in s.tris.iter().enumerate() {
                for j in 0..3 {
                    let c = s.corner[t * 3 + j] as usize;
                    // The corner is a corner of an old triangle that has the very point this one stands on.
                    assert_eq!(src.tris[c / 3][c % 3], s.from[tri[j] as usize], "triangle {t} corner {j}");
                    assert!(c < old.uv.len());
                }
            }
            // The outside is the old triangles as they were, in order: same UVs, same corners.
            for (k, &t) in s.taken.iter().enumerate() {
                assert_eq!(&s.corner[k * 3..k * 3 + 3], &[t * 3, t * 3 + 1, t * 3 + 2]);
            }
        }
        // Without asking, a shell says nothing of the painting.
        let plain = make(&src, &Params::default());
        assert!(plain.corner.is_empty() && plain.taken.is_empty());
    }

    #[test]
    fn a_shell_carries_the_maps_and_its_triangles_take_the_uvs_they_stood_on() {
        let (src, m) = painted_cap(3, 0.3);
        let old = src.skin.clone().unwrap();
        let s = make_uv(&src, &Params { thickness: 0.05, ..Params::default() });
        let (taken, corner) = (s.taken.clone(), s.corner.clone());
        let mut mesh = s.into_mesh(&Layers::default());
        let (say, cancel) = (|_f: f32| {}, AtomicBool::new(false));
        crate::skincarry::keep_shell(&old, &m.pos, &m.tris, &taken, &corner, &mut mesh, &mut None, &Ctl { say: &say, cancel: &cancel }).unwrap();
        let skin = mesh.skin().expect("the shell is painted");
        assert!(Arc::ptr_eq(&skin.maps, &old.maps), "a shell of a cap carries the maps, as the fixture's are at the least size");
        assert_eq!(skin.uv.len(), mesh.tris.len() * 3);
        for (k, &t) in taken.iter().enumerate() {
            assert_eq!(skin.uv[k * 3..k * 3 + 3], old.uv[t as usize * 3..t as usize * 3 + 3], "the outside is the old triangle's UVs");
        }
        // The inside is the same UVs turned over, so it reads the same picture from behind.
        let m_n = taken.len();
        for (k, &t) in taken.iter().enumerate().step_by(5) {
            let o = &old.uv[t as usize * 3..t as usize * 3 + 3];
            assert_eq!(skin.uv[(m_n + k) * 3..(m_n + k) * 3 + 3], [o[0], o[2], o[1]]);
        }
        assert!(Arc::ptr_eq(&skin.tris, &mesh.tris));
    }

    #[test]
    fn a_small_shell_is_baked_onto_a_map_of_its_own() {
        let (mut src, m) = painted_cap(4, 0.93);
        // Maps of a size a real painting has (the fixture's own are tiny, and nothing goes below 512).
        let big = Arc::new(crate::skin::Skin::baked([vec![128u8; 2048 * 2048 * 4], vec![128u8; 2048 * 2048 * 4], vec![128u8; 2048 * 2048 * 4]], 2048, (*m.skin().unwrap().uv).clone(), m.tris.clone()).unwrap());
        src.skin = Some(big.clone());
        let s = make_uv(&src, &Params { thickness: 0.02, ..Params::default() });
        let (taken, corner) = (s.taken.clone(), s.corner.clone());
        assert!(!taken.is_empty() && taken.len() * 20 < m.tris.len(), "a small cap: {} of {}", taken.len(), m.tris.len());
        let mut mesh = s.into_mesh(&Layers::default());
        let (say, cancel) = (|_f: f32| {}, AtomicBool::new(false));
        crate::skincarry::keep_shell(&big, &m.pos, &m.tris, &taken, &corner, &mut mesh, &mut None, &Ctl { say: &say, cancel: &cancel }).unwrap();
        let skin = mesh.skin().expect("the shell is painted");
        assert!(skin.side < big.side && skin.side >= 512, "side {} against {}", skin.side, big.side);
        assert!(!Arc::ptr_eq(&skin.maps, &big.maps));
        assert_eq!(skin.uv.len(), mesh.tris.len() * 3);
        assert!(Arc::ptr_eq(&skin.tris, &mesh.tris));
    }

    #[test]
    fn the_mask_comes_along_when_asked_and_not_otherwise() {
        let src = capped(3, 0.4);
        let plain = make(&src, &Params { thickness: 0.05, ..Params::default() });
        assert!(plain.mask.is_empty(), "off, the shell is free to sculpt");
        let kept = make(&src, &Params { thickness: 0.05, keep_mask: true, ..Params::default() });
        assert_eq!(kept.mask.len(), kept.pos.len());
        for (v, &m) in kept.mask.iter().enumerate() {
            assert_eq!(m, src.mask[kept.from[v] as usize], "point {v} takes the mask of the point it stands on");
        }
        let mesh = kept.into_mesh(&Layers::default());
        assert!(!mesh.mask.is_empty() && mesh.mask.values().iter().any(|&m| m > 0.9));
    }

    /// Every edge of a closed manifold surface has two triangles, one each way.
    fn assert_closed(s: &Shell) {
        let mut edges: HashMap<(u32, u32), u32> = HashMap::new();
        for t in &s.tris {
            for j in 0..3 {
                *edges.entry((t[j], t[(j + 1) % 3])).or_default() += 1;
            }
        }
        for (&(a, b), &n) in &edges {
            assert_eq!(n, 1, "the edge {a} to {b} is used {n} times the same way");
            assert_eq!(edges.get(&(b, a)), Some(&1), "the edge {a} to {b} has nothing coming back");
        }
    }

    fn volume(s: &Shell) -> f32 {
        s.tris.iter().map(|t| s.pos[t[0] as usize].dot(s.pos[t[1] as usize].cross(s.pos[t[2] as usize]))).sum::<f32>() / 6.0
    }

    #[test]
    fn a_capped_sphere_gives_a_closed_shell_of_the_thickness_asked() {
        let src = capped(4, 0.3);
        let s = make(&src, &Params { thickness: 0.06, ..Params::default() });
        assert_closed(&s);
        // Out from the clay: every point on the outside is 0.06 further out than the one it stands on, to a smoothed normal's error.
        let radii: Vec<f32> = s.pos.iter().map(|p| p.length()).collect();
        assert!(radii.iter().cloned().fold(0.0, f32::max) > 1.05 && radii.iter().cloned().fold(0.0, f32::max) < 1.07);
        assert!(volume(&s) > 0.0, "the shell is turned inside out: {}", volume(&s));
        // A cap of height 0.7 on a unit sphere is 2 pi h = 4.4 of area, so a shell 0.06 thick is about 0.26 of volume.
        assert!((volume(&s) - 0.26).abs() < 0.08, "{}", volume(&s));
    }

    #[test]
    fn inward_and_both_put_the_thickness_where_they_say() {
        let src = capped(4, 0.3);
        let out = make(&src, &Params { thickness: 0.1, side: Side::Out, ..Params::default() });
        let inn = make(&src, &Params { thickness: 0.1, side: Side::In, ..Params::default() });
        let both = make(&src, &Params { thickness: 0.1, side: Side::Both, ..Params::default() });
        let reach = |s: &Shell| (s.pos.iter().map(|p| p.length()).fold(0.0f32, f32::max), s.pos.iter().map(|p| p.length()).fold(f32::MAX, f32::min));
        let ((out_hi, out_lo), (in_hi, in_lo), (both_hi, both_lo)) = (reach(&out), reach(&inn), reach(&both));
        assert!(out_hi > 1.09 && out_lo > 0.99, "{out_hi} {out_lo}");
        assert!(in_hi < 1.01 && in_lo < 0.91, "{in_hi} {in_lo}");
        assert!(both_hi > 1.04 && both_hi < 1.06 && both_lo < 0.96 && both_lo > 0.94, "{both_hi} {both_lo}");
        assert_closed(&inn);
        assert_closed(&both);
    }

    #[test]
    fn the_band_has_rows_enough_to_keep_its_triangles_even() {
        let src = capped(4, 0.3);
        let thin = make(&src, &Params { thickness: 0.001, ..Params::default() });
        let thick = make(&src, &Params { thickness: 0.2, ..Params::default() });
        assert_eq!(thin.rows, 1);
        assert!(thick.rows >= 3 && thick.rows <= MAX_ROWS, "{}", thick.rows);
        assert_closed(&thick);
        // No band triangle is far longer than the model's own edge.
        let edge = 2.0 * std::f32::consts::PI / (4.0 * 2f32.powi(4)) * 0.9;
        let longest = thick.tris[thick.picked * 2..].iter().map(|t| (0..3).map(|j| (thick.pos[t[j] as usize] - thick.pos[t[(j + 1) % 3] as usize]).length()).fold(0.0, f32::max)).fold(0.0, f32::max);
        assert!(longest < edge * 3.0, "{longest} against an edge of {edge}");
    }

    #[test]
    fn the_inside_and_the_rim_get_sets_of_their_own_after_the_ones_there_are() {
        let mut src = capped(4, 0.3);
        let ids: Vec<u16> = (0..src.tris.len()).map(|t| if t % 2 == 0 { 3 } else { 0 }).collect();
        src.sets = Arc::new(ids);
        let s = make(&src, &Params::default());
        assert_eq!((s.inside_set, s.rim_set), (4, 5));
        let outside = &s.sets[..s.picked];
        assert!(outside.iter().all(|&i| i == 0 || i == 3) && outside.contains(&3));
        assert!(s.sets[s.picked..s.picked * 2].iter().all(|&i| i == 4));
        assert!(s.sets[s.picked * 2..].iter().all(|&i| i == 5));
        assert_eq!(s.sets.len(), s.tris.len());
    }

    #[test]
    fn nothing_masked_or_masked_too_lightly_says_so() {
        let mut src = capped(3, 0.3);
        let (say, cancel) = (|_f: f32| {}, AtomicBool::new(false));
        let ctl = Ctl { say: &say, cancel: &cancel };
        for m in &mut src.mask {
            *m *= 0.3;
        }
        assert!(matches!(build(&src, &Params::default(), &ctl), Err(Stop::Failed(_))));
        assert!(build(&src, &Params { level: 0.2, ..Params::default() }, &ctl).is_ok());
        src.mask.clear();
        assert!(matches!(build(&src, &Params::default(), &ctl), Err(Stop::Failed(_))));
    }

    #[test]
    fn hidden_triangles_are_left_out() {
        let mut src = capped(4, 0.3);
        let all = pick(&src, 0.5).len();
        let mut bits = vec![0u64; crate::hide::words_for(src.tris.len())];
        let picked = pick(&src, 0.5);
        for &t in picked.iter().step_by(2) {
            bits[t as usize / 64] |= 1 << (t % 64);
        }
        src.hidden = Arc::new(bits);
        let fewer = pick(&src, 0.5).len();
        assert!(fewer < all && fewer > all / 3, "{fewer} of {all}");
    }

    #[test]
    fn a_pinch_becomes_two_points_and_the_shell_is_still_closed() {
        // Two squares of a flat grid that touch only at one corner, picked by masking the points along a diagonal.
        let n = 4;
        let mut pos = Vec::new();
        for y in 0..=n {
            for x in 0..=n {
                pos.push(Vec3::new(x as f32, 0.0, -(y as f32)));
            }
        }
        let id = |x: usize, y: usize| (y * (n + 1) + x) as u32;
        let mut tris = Vec::new();
        for y in 0..n {
            for x in 0..n {
                tris.push([id(x, y), id(x + 1, y), id(x + 1, y + 1)]);
                tris.push([id(x, y), id(x + 1, y + 1), id(x, y + 1)]);
            }
        }
        let mut mask = vec![0.0; pos.len()];
                for k in 1..=3 {
            mask[id(k, k) as usize] = 1.0;
        }
        let src = Source { pos, tris: Arc::new(tris), mask, hidden: Arc::default(), sets: Arc::default(), skin: None };
        let s = make(&src, &Params { thickness: 0.2, ..Params::default() });
        assert_closed(&s);
        assert_eq!(volume(&s).signum(), 1.0, "up is out");
        // Seven points are used and one of them is the pinch, so there are eight a side.
        assert_eq!(s.pos.len(), 16);
    }

    #[test]
    fn smoothing_the_rim_and_the_shell_keeps_it_closed_and_the_size() {
        let src = capped(4, 0.3);
        let plain = make(&src, &Params { thickness: 0.05, ..Params::default() });
        let eased = make(&src, &Params { thickness: 0.05, rim: 4, shell: 6, ..Params::default() });
        assert_closed(&eased);
        assert_eq!(plain.tris.len(), eased.tris.len());
        assert!((volume(&plain) - volume(&eased)).abs() < volume(&plain) * 0.15, "{} against {}", volume(&plain), volume(&eased));
    }

    #[test]
    fn layers_follow_the_points_they_stand_on() {
        let src = capped(3, 0.3);
        let mut layers = Layers::default();
        layers.add("weight", 1, src.pos.len(), 0.0);
        layers.add("colour", 3, src.pos.len(), 0.0);
        for v in 0..src.pos.len() {
            layers.channel_mut(0).values[v] = v as f32;
            layers.channel_mut(1).values[v * 3 + 2] = v as f32 * 2.0;
        }
        let s = make(&src, &Params::default());
        let from = s.from.clone();
        let mesh = s.into_mesh(&layers);
        assert_eq!(mesh.layers.channel(0).values.len(), mesh.pos.len());
        for (i, &v) in from.iter().enumerate().step_by(7) {
            assert_eq!(mesh.layers.channel(0).values[i], v as f32);
            assert_eq!(mesh.layers.channel(1).values[i * 3 + 2], v as f32 * 2.0);
        }
    }

    #[test]
    fn a_whole_masked_sphere_is_a_hollow_shell_with_no_rim() {
        let mut src = capped(3, -2.0);
        src.mask.iter_mut().for_each(|m| *m = 1.0);
        let s = make(&src, &Params { thickness: 0.1, side: Side::In, ..Params::default() });
        assert_eq!(s.band_tris, 0);
        assert_closed(&s);
        // A unit ball less one of 0.9 is 4/3 pi (1 - 0.729) = 1.13.
        assert!((volume(&s) - 1.13).abs() < 0.1, "{}", volume(&s));
    }

    #[test]
    fn the_mesh_it_makes_is_ready_to_work_on() {
        let src = capped(4, 0.3);
        let s = make(&src, &Params { thickness: 0.05, ..Params::default() });
        let (tris, picked) = (s.tris.len(), s.picked);
        let mesh = s.into_mesh(&Layers::default());
        assert_eq!(mesh.tris.len(), tris);
        assert!(mesh.sets.any());
        assert_eq!(mesh.sets.id(picked * 2), mesh.sets.highest());
        assert!(mesh.mask.is_empty());
        assert!(mesh.nrm.iter().all(|n| n.is_finite()));
    }

    #[test]
    #[ignore]
    fn extract_timing() {
        let level: u32 = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(8);
        let m = SculptMesh::icosphere(level, 1.0);
        let mask: Vec<f32> = m.pos.iter().map(|p| if p.x > 0.0 && p.y > 0.0 { 1.0 } else { 0.0 }).collect();
        let src = Source { pos: m.pos.clone(), tris: m.tris.clone(), mask, hidden: Arc::default(), sets: Arc::default(), skin: None };
        println!("level {level}: {} triangles, a quarter masked", src.tris.len());
        let pool = rayon::ThreadPoolBuilder::new().num_threads((std::thread::available_parallelism().map_or(4, |n| n.get()) / 2).max(2)).build().unwrap();
        let (say, cancel) = (|_f: f32| {}, AtomicBool::new(false));
        for (name, p) in [
            ("thin plate", Params { thickness: 0.02, ..Params::default() }),
            ("thick plate", Params { thickness: 0.12, side: Side::Both, ..Params::default() }),
            ("smoothed rim and shell", Params { thickness: 0.05, rim: 6, shell: 8, ..Params::default() }),
        ] {
            let t = std::time::Instant::now();
            let shell = pool.install(|| build(&src, &p, &Ctl { say: &say, cancel: &cancel })).ok().unwrap();
            let built = t.elapsed().as_secs_f32() * 1000.0;
            let (picked, tris, rows) = (shell.picked, shell.tris.len(), shell.rows);
            let t = std::time::Instant::now();
            let mesh = pool.install(|| shell.into_mesh(&Layers::default()));
            let meshed = t.elapsed().as_secs_f32() * 1000.0;
            println!("{name}: {picked} picked, {tris} triangles, {rows} rows: shell {built:.0} ms, mesh {meshed:.0} ms ({} points)", mesh.pos.len());
        }
    }
}
