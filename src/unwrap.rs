//! A simple UV unwrap, for a model that has none and is going to be painted: **Send to Umber** needs UVs, and Umber needs them before it can paint.
//!
//! The surface is cut into **charts**, patches that face about the same way, and each chart is laid flat by looking straight at it (a planar projection). Charts
//! are grown from a triangle outwards, taking a neighbour while it faces within about 60 degrees of the chart's average; that keeps every triangle of a chart facing
//! the camera it is projected from, so none folds over. The charts are turned to the tightest box, scaled all alike (so the paint is as sharp on one as on another)
//! and packed in rows into the unit square with a gap between them.
//!
//! It is not a clever unwrap: a chart stretches towards its edges (up to twice, at 60 degrees), and a sculpt gets a few dozen charts. Umber has its own unwrap with
//! seams you choose, for a model that is worth more care; this one is what a model gets so that painting can start.

use glam::{Vec2, Vec3};

/// The widest a triangle may turn from its chart's average direction, as a cosine.
const CHART_COS: f32 = 0.5;
/// The space left between charts and round the edge, as a share of the picture's side: four pixels in a thousand.
const GAP: f32 = 0.004;

/// What the unwrap made.
pub struct Unwrapped {
    /// Three UVs for each triangle, in glTF's way up (v counts down from the top). A blank slot has (0, 0) three times.
    pub uv: Vec<[f32; 2]>,
    pub charts: usize,
}

const NONE: u32 = u32::MAX;

/// The neighbour across each edge of each triangle (edge `k` runs from corner `k` to corner `k + 1`), or `NONE`. Where an edge has more than two triangles
/// each is joined to the next round, which keeps them connected.
fn neighbours(tris: &[[u32; 3]]) -> Vec<[u32; 3]> {
    let mut edges: Vec<(u32, u32, u32, u8)> = Vec::with_capacity(tris.len() * 3);
    for (t, tri) in tris.iter().enumerate() {
        if crate::mesh::is_blank(*tri) {
            continue;
        }
        for k in 0..3 {
            let (a, b) = (tri[k], tri[(k + 1) % 3]);
            edges.push((a.min(b), a.max(b), t as u32, k as u8));
        }
    }
    edges.sort_unstable();
    let mut adj = vec![[NONE; 3]; tris.len()];
    let mut i = 0;
    while i < edges.len() {
        let mut j = i + 1;
        while j < edges.len() && edges[j].0 == edges[i].0 && edges[j].1 == edges[i].1 {
            j += 1;
        }
        let run = &edges[i..j];
        if run.len() > 1 {
            for (n, e) in run.iter().enumerate() {
                adj[e.2 as usize][e.3 as usize] = run[(n + 1) % run.len()].2;
            }
        }
        i = j;
    }
    adj
}

/// A basis (u, v) for the plane facing `n`, with u x v = n.
fn basis(n: Vec3) -> (Vec3, Vec3) {
    let axis = if n.x.abs() < 0.6 { Vec3::X } else { Vec3::Y };
    let u = n.cross(axis).normalize_or_zero();
    (u, n.cross(u))
}

/// Unwraps the triangles. `pos` and `tris` are the model's own; the result has a UV for every corner.
pub fn unwrap(pos: &[Vec3], tris: &[[u32; 3]]) -> Unwrapped {
    let m = tris.len();
    let corners = |t: usize| tris[t].map(|i| pos[i as usize]);
    let normal_area: Vec<Vec3> = (0..m)
        .map(|t| {
            let [a, b, c] = corners(t);
            (b - a).cross(c - a)
        })
        .collect();
    let adj = neighbours(tris);
    let mut chart_of = vec![NONE; m];
    let mut charts: Vec<Vec<u32>> = Vec::new();
    let mut seen = vec![false; m];
    for seed in 0..m {
        if seen[seed] || crate::mesh::is_blank(tris[seed]) || normal_area[seed].length_squared() == 0.0 {
            continue;
        }
        // Grown outwards from the seed: a neighbour joins while it faces within the limit of the chart's average so far.
        let mut members = vec![seed as u32];
        let mut sum = normal_area[seed];
        seen[seed] = true;
        let mut at = 0;
        while at < members.len() {
            let t = members[at] as usize;
            at += 1;
            for &n in &adj[t] {
                let n = n as usize;
                if n == NONE as usize || seen[n] || normal_area[n].length_squared() == 0.0 {
                    continue;
                }
                if normal_area[n].normalize().dot(sum.normalize()) >= CHART_COS {
                    seen[n] = true;
                    sum += normal_area[n];
                    members.push(n as u32);
                }
            }
        }
        // The average moved while the chart grew: a triangle that now faces away from it would fold over, so it is left for a chart of its own.
        let facing = sum.normalize();
        let (keep, out): (Vec<u32>, Vec<u32>) = members.iter().partition(|&&t| t as usize == seed || normal_area[t as usize].normalize().dot(facing) >= 0.2);
        for t in out {
            seen[t as usize] = false;
        }
        for &t in &keep {
            chart_of[t as usize] = charts.len() as u32;
        }
        charts.push(keep);
    }

    // Each chart looked at straight on, turned to the tightest box.
    struct Flat {
        /// Each triangle's corners, as (x, y) from the box's corner.
        at: Vec<[Vec2; 3]>,
        w: f32,
        h: f32,
    }
    let flats: Vec<Flat> = charts
        .iter()
        .map(|members| {
            let n = members.iter().map(|&t| normal_area[t as usize]).sum::<Vec3>().normalize_or_zero();
            let (u, v) = basis(if n == Vec3::ZERO { Vec3::Y } else { n });
            let flat: Vec<[Vec2; 3]> = members.iter().map(|&t| corners(t as usize).map(|p| Vec2::new(p.dot(u), p.dot(v)))).collect();
            let mut best: Option<(f32, f32, Vec2, Vec2)> = None;
            for step in 0..9 {
                let a = (step as f32 * 10.0).to_radians();
                let (s, c) = a.sin_cos();
                let (lo, hi) = flat.iter().flatten().fold((Vec2::splat(f32::MAX), Vec2::splat(f32::MIN)), |(lo, hi), p| {
                    let q = Vec2::new(p.x * c - p.y * s, p.x * s + p.y * c);
                    (lo.min(q), hi.max(q))
                });
                let (w, h) = (hi.x - lo.x, hi.y - lo.y);
                if best.is_none_or(|b| w * h < b.0 * b.1) {
                    best = Some((w, h, lo, Vec2::new(c, s)));
                }
            }
            let (w, h, lo, cs) = best.expect("nine angles were tried");
            let at = flat.iter().map(|t| t.map(|p| Vec2::new(p.x * cs.x - p.y * cs.y, p.x * cs.y + p.y * cs.x) - lo)).collect();
            Flat { at, w, h }
        })
        .collect();

    // All charts at one scale, as big as the square holds them.
    let sizes: Vec<(f32, f32)> = flats.iter().map(|f| (f.w.max(1e-9), f.h.max(1e-9))).collect();
    let area: f32 = sizes.iter().map(|s| s.0 * s.1).sum::<f32>().max(1e-12);
    let (mut lo, mut hi) = (0.0f32, (1.0 / area).sqrt());
    let mut placed = pack(&sizes, lo.max(1e-6), GAP).unwrap_or_default();
    for _ in 0..24 {
        let mid = (lo + hi) * 0.5;
        match pack(&sizes, mid, GAP) {
            Some(p) => {
                lo = mid;
                placed = p;
            }
            None => hi = mid,
        }
    }
    let scale = lo.max(1e-6);
    if placed.len() != sizes.len() {
        placed = vec![Vec2::ZERO; sizes.len()];
    }
    let mut uv = vec![[0.0f32; 2]; m * 3];
    for (k, members) in charts.iter().enumerate() {
        for (i, &t) in members.iter().enumerate() {
            for c in 0..3 {
                let p = placed[k] + flats[k].at[i][c] * scale;
                // Counted up from the bottom while it is made, and down from the top as a glTF holds it.
                uv[t as usize * 3 + c] = [p.x, 1.0 - p.y];
            }
        }
    }
    Unwrapped { uv, charts: charts.len() }
}

/// Rows of charts, tallest first, each with `gap` round it, in the unit square: where each one's corner goes, or none if they don't fit at this `scale`.
fn pack(sizes: &[(f32, f32)], scale: f32, gap: f32) -> Option<Vec<Vec2>> {
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by(|&a, &b| sizes[b].1.total_cmp(&sizes[a].1));
    let mut out = vec![Vec2::ZERO; sizes.len()];
    let (mut x, mut y, mut row) = (0.0f32, 0.0f32, 0.0f32);
    for i in order {
        let (w, h) = (sizes[i].0 * scale + gap, sizes[i].1 * scale + gap);
        if w > 1.0 {
            return None;
        }
        if x + w > 1.0 {
            y += row;
            x = 0.0;
            row = 0.0;
        }
        if y + h > 1.0 {
            return None;
        }
        out[i] = Vec2::new(x + gap * 0.5, y + gap * 0.5);
        x += w;
        row = row.max(h);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::SculptMesh;

    /// The area of a triangle's UVs (signed, in the picture's own way up: a glTF counts v down, so the sign is flipped).
    fn uv_area(uv: &[[f32; 2]]) -> f32 {
        let (a, b, c) = (Vec2::from(uv[0]), Vec2::from(uv[1]), Vec2::from(uv[2]));
        -0.5 * (b - a).perp_dot(c - a)
    }

    #[test]
    fn a_ball_unwraps_into_charts_that_fit_the_square_and_never_fold_over() {
        let m = SculptMesh::icosphere(3, 1.0);
        let got = unwrap(&m.pos, &m.tris);
        assert_eq!(got.uv.len(), m.tris.len() * 3);
        assert!(got.charts >= 4 && got.charts < 80, "{} charts", got.charts);
        for c in &got.uv {
            assert!(c[0] >= 0.0 && c[0] <= 1.0 && c[1] >= 0.0 && c[1] <= 1.0, "{c:?} is off the square");
        }
        // Every triangle faces the way its UVs wind (an outward triangle seen from outside goes round the same way as its UVs seen in the picture).
        for (t, tri) in m.tris.iter().enumerate() {
            let [a, b, c] = tri.map(|i| m.pos[i as usize]);
            assert!(uv_area(&got.uv[t * 3..t * 3 + 3]) * (b - a).cross(c - a).dot(a + b + c).signum() > 0.0, "triangle {t} is mirrored or folded");
        }
        // The charts use the square well: the triangles' UV area is a good share of it.
        let used: f32 = (0..m.tris.len()).map(|t| uv_area(&got.uv[t * 3..t * 3 + 3]).abs()).sum();
        assert!(used > 0.3, "only {used} of the picture is used");
    }

    /// Texels per unit of surface are alike on every chart: a triangle of the same size has the same area in the picture wherever it is.
    #[test]
    fn every_chart_has_the_same_scale() {
        // Two flat squares facing away from each other, one twice the size of the other: the picture's area is as the surface's.
        let pos = vec![
            Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 0.0, 0.0), Vec3::new(1.0, 1.0, 0.0), Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, 0.0, 5.0), Vec3::new(2.0, 0.0, 5.0), Vec3::new(2.0, 2.0, 5.0), Vec3::new(0.0, 2.0, 5.0),
        ];
        let tris = vec![[0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7]];
        let got = unwrap(&pos, &tris);
        assert_eq!(got.charts, 2);
        let small = uv_area(&got.uv[0..3]).abs() + uv_area(&got.uv[3..6]).abs();
        let big = uv_area(&got.uv[6..9]).abs() + uv_area(&got.uv[9..12]).abs();
        assert!((big / small - 4.0).abs() < 0.05, "areas {small} and {big}");
    }

    #[test]
    fn blank_slots_and_nothing_at_all_are_fine() {
        let pos = vec![Vec3::ZERO, Vec3::X, Vec3::Y];
        let got = unwrap(&pos, &[[0, 1, 2], [1, 1, 1]]);
        assert_eq!(&got.uv[3..], &[[0.0; 2]; 3]);
        assert_eq!(unwrap(&[], &[]).uv.len(), 0);
    }
}
