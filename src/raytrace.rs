//! What the ray-traced picture works from: the visible objects' triangles gathered into one scene in the scene's own space, and a bounding
//! volume hierarchy over them for the card to walk (`tracer.rs`, `shaders/trace.wgsl`). Nothing here needs a card; the BVH is built on a
//! worker (`build`), 5.2 million triangles in about a second on a few threads.
//!
//! The BVH is a binary tree in depth-first order: a node's left child is the next node, its right child is where `a` says, and a leaf is a node
//! with `b` triangles from `a` on (the triangles are put in the order the leaves go through them, so a leaf is a run).
//! It splits at the median of the triangles' centres along the longest side of their box, so every leaf is at the same depth give or take one and the number
//! of nodes is known before the tree is built (which is what lets the subtrees be built on different threads, each into its own slice of one array).

use std::collections::HashMap;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use glam::{Affine3A, Vec3};
use rayon::prelude::*;

/// Triangles a leaf holds at most.
pub const LEAF: usize = 4;

/// A node as the card reads it: 32 bytes.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug, Default, PartialEq)]
pub struct Node {
    pub lo: [f32; 3],
    /// An inner node: where its right child is. A leaf: its first triangle.
    pub a: u32,
    pub hi: [f32; 3],
    /// A leaf: how many triangles. An inner node: 0.
    pub b: u32,
}

/// One object's share of the picture, copied off the model so a worker can read it.
pub struct Part {
    pub pos: Vec<Vec3>,
    pub nrm: Vec<Vec3>,
    pub tris: Arc<Vec<[u32; 3]>>,
    /// The hidden triangles' bits (empty for none hidden).
    pub hidden: Arc<Vec<u64>>,
    /// Where the object is in the scene.
    pub place: Affine3A,
    /// A colour, a roughness and a metalness a point, if the clay has been painted (see `layers.rs`: the channels named `colour`, `roughness` and `metal`).
    pub paint: Option<Paint>,
    /// The maps and UVs of a model painted somewhere else (`skin.rs`), if it has them for these triangles.
    pub skin: Option<Arc<crate::skin::Skin>>,
}

#[derive(Default, Clone)]
pub struct Paint {
    pub colour: Vec<[f32; 3]>,
    pub rough: Vec<f32>,
    pub metal: Vec<f32>,
}

impl Part {
    /// Reads on from point `from`, up to `count` more of them, off `mesh` (the caller keeps the same `Part` and `mesh` from one call to the next).
    pub fn read(&mut self, mesh: &crate::mesh::SculptMesh, count: usize) -> bool {
        let from = self.pos.len();
        let to = (from + count).min(mesh.pos.len());
        self.pos.extend_from_slice(&mesh.pos[from..to]);
        let lim = crate::smooth::Limits::now();
        self.nrm.extend((from..to).map(|v| mesh.shading_normal(v, lim)));
        if let Some(p) = &mut self.paint {
            let ch = |name: &str| (0..mesh.layers.len()).map(|i| mesh.layers.channel(i)).find(|c| c.name == name);
            let (colour, rough, metal) = (ch("colour"), ch("roughness"), ch("metal"));
            for v in from..to {
                p.colour.push(colour.map_or([1.0; 3], |c| [c.values[v * c.stride], c.values[v * c.stride + 1], c.values[v * c.stride + 2]]));
                p.rough.push(rough.map_or(-1.0, |c| c.values[v * c.stride]));
                p.metal.push(metal.map_or(0.0, |c| c.values[v * c.stride]));
            }
        }
        to == mesh.pos.len()
    }

    /// Whether the mesh has any paint to carry (a colour channel).
    pub fn painted(mesh: &crate::mesh::SculptMesh) -> bool {
        (0..mesh.layers.len()).any(|i| mesh.layers.channel(i).name == "colour")
    }

    pub fn begin(mesh: &crate::mesh::SculptMesh, place: Affine3A) -> Part {
        let n = mesh.pos.len();
        Part { pos: Vec::with_capacity(n), nrm: Vec::with_capacity(n), tris: mesh.tris.clone(), hidden: mesh.hide.bits().clone(), place, paint: Part::painted(mesh).then(Paint::default), skin: mesh.skin().cloned() }
    }
}

/// Every visible object's triangles in one list, and the tree over them.
pub struct Scene {
    pub pos: Vec<Vec3>,
    pub nrm: Vec<Vec3>,
    /// In the order the leaves go through them.
    pub tris: Vec<[u32; 3]>,
    pub nodes: Vec<Node>,
    /// Per point: its colour and roughness (xyz, w; a negative roughness is the look's own), then its metalness (x): two entries a point. Empty when nothing is painted.
    pub paint: Vec<[f32; 4]>,
    pub lo: Vec3,
    pub hi: Vec3,
    /// For models painted somewhere else: which layer of the maps each triangle has (counting from 1, 0 for none), and its three corners' UVs, in the
    /// tree's order; both empty when nothing is painted. `skins` says which skin each run of layers is.
    pub layer: Vec<u32>,
    pub uv: Vec<[f32; 2]>,
    pub skins: Vec<(Arc<crate::skin::Skin>, u32)>,
}

/// The most layers of maps the ray tracer holds, over all the skins in the picture (a card holds them at full size, with no smaller pictures of them).
pub const MAX_LAYERS: u32 = 8;

impl Scene {
    pub fn radius(&self) -> f32 {
        ((self.hi - self.lo) * 0.5).length().max(1e-6)
    }

    pub fn centre(&self) -> Vec3 {
        (self.lo + self.hi) * 0.5
    }
}

fn hidden(bits: &[u64], t: usize) -> bool {
    bits.get(t >> 6).is_some_and(|w| w >> (t & 63) & 1 == 1)
}

/// Gathers the parts into one scene (points and normals into the scene's space) and builds the tree over the triangles that show.
pub fn build(parts: Vec<Part>) -> Scene {
    let mut pos: Vec<Vec3> = Vec::new();
    let mut nrm: Vec<Vec3> = Vec::new();
    let mut tris: Vec<[u32; 3]> = Vec::new();
    let any_paint = parts.iter().any(|p| p.paint.is_some());
    let mut paint: Vec<[f32; 4]> = Vec::new();
    // The skins that fit, each with the first of its layers' numbers over all of them (counting from 1).
    let mut skins: Vec<(Arc<crate::skin::Skin>, u32)> = Vec::new();
    let mut next_layer = 1u32;
    let mut skin_of: Vec<Option<usize>> = Vec::with_capacity(parts.len());
    for p in &parts {
        let take = p.skin.as_ref().filter(|s| next_layer - 1 + s.layers <= MAX_LAYERS && Arc::ptr_eq(&s.tris, &p.tris));
        skin_of.push(take.map(|s| {
            skins.push((s.clone(), next_layer));
            next_layer += s.layers;
            skins.len() - 1
        }));
    }
    let mut layer: Vec<u32> = Vec::new();
    let mut uv: Vec<[f32; 2]> = Vec::new();
    for (k, p) in parts.iter().enumerate() {
        let base = pos.len() as u32;
        let turn = p.place.matrix3.inverse().transpose();
        pos.extend(p.pos.par_iter().map(|&v| p.place.transform_point3(v)).collect::<Vec<_>>());
        nrm.extend(p.nrm.par_iter().map(|&n| (turn * n).normalize_or_zero()).collect::<Vec<_>>());
        if any_paint {
            for v in 0..p.pos.len() {
                match &p.paint {
                    Some(c) => {
                        paint.push([c.colour[v][0], c.colour[v][1], c.colour[v][2], c.rough[v]]);
                        paint.push([c.metal[v], 0.0, 0.0, 0.0]);
                    }
                    None => {
                        paint.push([1.0, 1.0, 1.0, -1.0]);
                        paint.push([0.0; 4]);
                    }
                }
            }
        }
        let shown: Vec<(u32, [u32; 3])> = p.tris.par_iter().enumerate().filter(|(t, tri)| !crate::mesh::is_blank(**tri) && !hidden(&p.hidden, *t)).map(|(t, tri)| (t as u32, [tri[0] + base, tri[1] + base, tri[2] + base])).collect();
        if !skins.is_empty() {
            // A painted part's triangles carry their layer and UVs (an unpainted one's carry none), so they can go through the tree's reordering with them.
            match skin_of[k] {
                Some(i) => {
                    let (skin, first) = &skins[i];
                    layer.extend(shown.iter().map(|&(t, _)| first + skin.material_of(t as usize)));
                    for &(t, _) in &shown {
                        uv.extend_from_slice(&skin.uv[t as usize * 3..t as usize * 3 + 3]);
                    }
                }
                None => {
                    layer.extend(std::iter::repeat_n(0, shown.len()));
                    uv.extend(std::iter::repeat_n([0.0; 2], shown.len() * 3));
                }
            }
        }
        tris.extend(shown.into_iter().map(|(_, t)| t));
    }
    let (lo, hi) = pos.par_iter().fold(|| (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), &p| (lo.min(p), hi.max(p))).reduce(|| (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |a, b| (a.0.min(b.0), a.1.max(b.1)));
    let (nodes, order) = build_tree_ordered(&pos, &mut tris);
    if !skins.is_empty() {
        layer = order.iter().map(|&i| layer[i as usize]).collect();
        uv = order.iter().flat_map(|&i| uv[i as usize * 3..i as usize * 3 + 3].iter().copied()).collect();
    }
    Scene { pos, nrm, tris, nodes, paint, lo, hi, layer, uv, skins }
}

fn node_count(n: usize, memo: &mut HashMap<usize, usize>) -> usize {
    if n <= LEAF {
        return 1;
    }
    if let Some(&c) = memo.get(&n) {
        return c;
    }
    let c = 1 + node_count(n / 2, memo) + node_count(n - n / 2, memo);
    memo.insert(n, c);
    c
}

/// Builds the tree over `tris` and puts them in the leaves' order.
pub fn build_tree(pos: &[Vec3], tris: &mut Vec<[u32; 3]>) -> Vec<Node> {
    build_tree_ordered(pos, tris).0
}

/// The same, and which of the old triangles each of the new ones is (`order[new]` is the old number), for what goes with a triangle.
pub fn build_tree_ordered(pos: &[Vec3], tris: &mut Vec<[u32; 3]>) -> (Vec<Node>, Vec<u32>) {
    let n = tris.len();
    if n == 0 {
        return (vec![Node::default()], Vec::new());
    }
    let cent: Vec<Vec3> = tris.par_iter().map(|t| (pos[t[0] as usize] + pos[t[1] as usize] + pos[t[2] as usize]) / 3.0).collect();
    let mut idx: Vec<u32> = (0..n as u32).collect();
    let mut memo = HashMap::new();
    let total = node_count(n, &mut memo);
    let mut nodes = vec![Node::default(); total];
    let ctx = Ctx { pos, tris, cent: &cent, memo: &memo };
    rec(&ctx, &mut idx, &mut nodes, 0, 0);
    let ordered: Vec<[u32; 3]> = idx.par_iter().map(|&i| tris[i as usize]).collect();
    *tris = ordered;
    (nodes, idx)
}

struct Ctx<'a> {
    pos: &'a [Vec3],
    tris: &'a [[u32; 3]],
    cent: &'a [Vec3],
    memo: &'a HashMap<usize, usize>,
}

fn count_of(ctx: &Ctx, n: usize) -> usize {
    if n <= LEAF { 1 } else { ctx.memo[&n] }
}

/// Builds the subtree over `idx` (triangle numbers) into `out` (its nodes, the root first), which starts at node `base` of the whole tree and whose
/// triangles start at `first` in the final order. Returns the box of the triangles.
fn rec(ctx: &Ctx, idx: &mut [u32], out: &mut [Node], base: usize, first: usize) -> (Vec3, Vec3) {
    let n = idx.len();
    if n <= LEAF {
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for &t in idx.iter() {
            for &v in &ctx.tris[t as usize] {
                let p = ctx.pos[v as usize];
                lo = lo.min(p);
                hi = hi.max(p);
            }
        }
        out[0] = Node { lo: lo.to_array(), a: first as u32, hi: hi.to_array(), b: n as u32 };
        return (lo, hi);
    }
    // The longest side of the box of the centres.
    let (mut clo, mut chi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    if n > 1 << 16 {
        let (a, b) = idx.par_iter().fold(|| (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), &t| (lo.min(ctx.cent[t as usize]), hi.max(ctx.cent[t as usize]))).reduce(|| (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |a, b| (a.0.min(b.0), a.1.max(b.1)));
        (clo, chi) = (a, b);
    } else {
        for &t in idx.iter() {
            clo = clo.min(ctx.cent[t as usize]);
            chi = chi.max(ctx.cent[t as usize]);
        }
    }
    let size = chi - clo;
    let axis = if size.x >= size.y && size.x >= size.z { 0 } else if size.y >= size.z { 1 } else { 2 };
    let mid = n / 2;
    idx.select_nth_unstable_by(mid, |&a, &b| ctx.cent[a as usize][axis].total_cmp(&ctx.cent[b as usize][axis]));
    let (left, right) = idx.split_at_mut(mid);
    let nl = count_of(ctx, left.len());
    let (head, tail) = out.split_at_mut(1);
    let (lout, rout) = tail.split_at_mut(nl);
    let (lbase, rbase) = (base + 1, base + 1 + nl);
    let ((llo, lhi), (rlo, rhi)) = if n > 1 << 15 {
        rayon::join(|| rec(ctx, left, lout, lbase, first), || rec(ctx, right, rout, rbase, first + mid))
    } else {
        (rec(ctx, left, lout, lbase, first), rec(ctx, right, rout, rbase, first + mid))
    };
    let (lo, hi) = (llo.min(rlo), lhi.max(rhi));
    head[0] = Node { lo: lo.to_array(), a: rbase as u32, hi: hi.to_array(), b: 0 };
    (lo, hi)
}

/// The nearest hit of a ray (for the tests: the card does this itself): the distance and the triangle, in the order of `tris`.
pub fn closest(scene: &Scene, o: Vec3, d: Vec3) -> Option<(f32, usize)> {
    let inv = Vec3::new(1.0 / nz(d.x), 1.0 / nz(d.y), 1.0 / nz(d.z));
    let mut best: Option<(f32, usize)> = None;
    let mut tmax = f32::MAX;
    let mut stack = vec![0usize];
    while let Some(i) = stack.pop() {
        let n = scene.nodes[i];
        let (t0, t1) = ((Vec3::from(n.lo) - o) * inv, (Vec3::from(n.hi) - o) * inv);
        let (near, far) = (t0.min(t1).max_element().max(0.0), t0.max(t1).min_element().min(tmax));
        if near > far {
            continue;
        }
        if n.b > 0 {
            for k in n.a..n.a + n.b {
                let t = scene.tris[k as usize];
                if let Some(h) = tri_hit(o, d, scene.pos[t[0] as usize], scene.pos[t[1] as usize], scene.pos[t[2] as usize]).filter(|&h| h < tmax) {
                    tmax = h;
                    best = Some((h, k as usize));
                }
            }
        } else {
            stack.push(n.a as usize);
            stack.push(i + 1);
        }
    }
    best
}

fn nz(x: f32) -> f32 {
    if x.abs() < 1e-20 { 1e-20f32.copysign(x) } else { x }
}

/// Moller-Trumbore, both faces.
pub fn tri_hit(o: Vec3, d: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let (e1, e2) = (b - a, c - a);
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-20 {
        return None;
    }
    let inv = 1.0 / det;
    let s = o - a;
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = d.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv;
    (t > 0.0).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::SculptMesh;

    fn scene_of(m: &SculptMesh) -> Scene {
        let mut part = Part::begin(m, Affine3A::IDENTITY);
        part.read(m, usize::MAX);
        build(vec![part])
    }

    #[test]
    fn the_node_count_is_known_before_the_tree_is_built_and_every_triangle_is_in_one_leaf() {
        let m = SculptMesh::icosphere(4, 1.0);
        let s = scene_of(&m);
        assert_eq!(s.tris.len(), m.tris.len());
        let mut seen = vec![0u8; s.tris.len()];
        let mut stack = vec![0usize];
        let mut leaves = 0;
        while let Some(i) = stack.pop() {
            let n = s.nodes[i];
            if n.b > 0 {
                leaves += 1;
                assert!(n.b as usize <= LEAF);
                for k in n.a..n.a + n.b {
                    seen[k as usize] += 1;
                }
            } else {
                assert!(n.a as usize > i + 1 && (n.a as usize) < s.nodes.len());
                stack.push(n.a as usize);
                stack.push(i + 1);
            }
        }
        assert!(seen.iter().all(|&c| c == 1));
        assert!(leaves > s.tris.len() / LEAF / 2);
        // A parent's box holds its children's.
        for (i, n) in s.nodes.iter().enumerate() {
            if n.b == 0 {
                for c in [i + 1, n.a as usize] {
                    let k = s.nodes[c];
                    assert!((0..3).all(|ax| n.lo[ax] <= k.lo[ax] + 1e-6 && n.hi[ax] >= k.hi[ax] - 1e-6));
                }
            }
        }
    }

    #[test]
    fn rays_find_what_a_brute_force_search_finds() {
        let mut m = SculptMesh::icosphere(3, 1.0);
        // A bumpy sphere, so the tree isn't just a ball.
        for v in 0..m.pos.len() {
            let p = m.pos[v];
            m.pos[v] = p * (1.0 + 0.15 * (p.x * 5.0).sin() * (p.y * 4.0).cos());
        }
        let s = scene_of(&m);
        let mut rng = 12345u32;
        let mut next = || {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            (rng >> 8) as f32 / (1u32 << 24) as f32
        };
        let (mut hit, mut miss) = (0, 0);
        for _ in 0..300 {
            let o = Vec3::new(next() - 0.5, next() - 0.5, next() - 0.5).normalize_or_zero() * 3.0;
            let d = (Vec3::new(next() - 0.5, next() - 0.5, next() - 0.5) * 3.0 - o).normalize();
            let brute = s.tris.iter().enumerate().filter_map(|(k, t)| tri_hit(o, d, s.pos[t[0] as usize], s.pos[t[1] as usize], s.pos[t[2] as usize]).map(|h| (h, k))).min_by(|a, b| a.0.total_cmp(&b.0));
            let tree = closest(&s, o, d);
            match (brute, tree) {
                (Some(a), Some(b)) => {
                    assert!((a.0 - b.0).abs() < 1e-4, "{a:?} {b:?}");
                    hit += 1;
                }
                (None, None) => miss += 1,
                other => panic!("{other:?}"),
            }
        }
        assert!(hit > 30 && miss > 30, "{hit} {miss}");
    }

    #[test]
    fn hidden_and_blank_triangles_are_left_out_and_a_placed_object_is_in_the_scenes_space() {
        let mut m = SculptMesh::icosphere(2, 1.0);
        let n = m.tris.len();
        let mut bits = vec![0u64; n.div_ceil(64)];
        for t in 0..n / 2 {
            bits[t >> 6] |= 1 << (t & 63);
        }
        m.set_hidden(bits);
        let mut part = Part::begin(&m, Affine3A::from_translation(Vec3::new(10.0, 0.0, 0.0)));
        part.read(&m, usize::MAX);
        let s = build(vec![part]);
        assert_eq!(s.tris.len(), n - n / 2);
        assert!(s.pos.iter().all(|p| (p.x - 10.0).abs() <= 1.0 + 1e-4));
        assert!((s.centre().x - 10.0).abs() < 0.2);
    }

    #[test]
    fn two_parts_share_one_tree_and_one_list_of_points() {
        let a = SculptMesh::icosphere(2, 1.0);
        let b = SculptMesh::icosphere(2, 0.5);
        let mut pa = Part::begin(&a, Affine3A::IDENTITY);
        pa.read(&a, usize::MAX);
        let mut pb = Part::begin(&b, Affine3A::from_translation(Vec3::new(3.0, 0.0, 0.0)));
        pb.read(&b, usize::MAX);
        let s = build(vec![pa, pb]);
        assert_eq!(s.pos.len(), a.pos.len() + b.pos.len());
        assert_eq!(s.tris.len(), a.tris.len() + b.tris.len());
        // A ray along x from the left reaches the first sphere, and one that skims past it reaches the second.
        let hit = closest(&s, Vec3::new(-5.0, 0.0, 0.0), Vec3::X).unwrap();
        assert!((hit.0 - 4.0).abs() < 0.05, "{hit:?}");
        let hit = closest(&s, Vec3::new(3.0, 0.0, -5.0), Vec3::Z).unwrap();
        assert!((hit.0 - 4.5).abs() < 0.05, "{hit:?}");
    }

    /// `BARRO_BENCH=9 cargo test --release bvh_timing -- --ignored --nocapture`: the tree over a model, on the threads rayon has.
    #[test]
    #[ignore]
    fn bvh_timing() {
        let level = std::env::var("BARRO_BENCH").ok().and_then(|v| v.parse().ok()).unwrap_or(9);
        let m = SculptMesh::icosphere(level, 1.0);
        let mut part = Part::begin(&m, Affine3A::IDENTITY);
        part.read(&m, usize::MAX);
        let t = std::time::Instant::now();
        let s = build(vec![part]);
        println!("level {level}: {} triangles, {} nodes ({:.0} MB), built in {:.0} ms", s.tris.len(), s.nodes.len(), s.nodes.len() as f32 * 32.0 / 1e6, t.elapsed().as_secs_f32() * 1000.0);
    }

    /// A painted part's UVs and layers go through the tree's reordering with their triangles, and a hidden triangle's are left out with it.
    #[test]
    fn a_painted_models_uvs_follow_their_triangles_through_the_tree() {
        use crate::skin::{MaterialSpec, Painting, Skin, Source};
        let mut m = SculptMesh::icosphere(2, 1.0);
        let n = m.tris.len();
        // Corner c of triangle t has the UV (t, c), and the triangle's material is its number mod 2.
        let uv: Vec<[f32; 2]> = (0..n).flat_map(|t| (0..3).map(move |c| [t as f32, c as f32])).collect();
        let mat: Vec<u8> = (0..n).map(|t| (t % 2) as u8).collect();
        let painting = Painting { uv: Arc::new(uv), mat: Arc::new(mat), source: Arc::new(Source { materials: vec![MaterialSpec::default(); 2], images: vec![] }) };
        m.skin = Some(Arc::new(Skin::build(&painting, m.tris.clone()).unwrap()));
        let mut part = Part::begin(&m, Affine3A::IDENTITY);
        part.read(&m, usize::MAX);
        let scene = build(vec![part]);
        assert_eq!((scene.tris.len(), scene.layer.len(), scene.uv.len()), (n, n, n * 3));
        for (k, tri) in scene.tris.iter().enumerate() {
            let t = scene.uv[3 * k][0] as usize;
            assert_eq!(*tri, m.tris[t], "triangle {k}");
            assert_eq!((scene.uv[3 * k][1], scene.uv[3 * k + 1][1], scene.uv[3 * k + 2][1]), (0.0, 1.0, 2.0));
            // Layers count from 1 over all the skins in the picture.
            assert_eq!(scene.layer[k], 1 + (t % 2) as u32);
        }
        // An unpainted part beside it has no layer, and its UVs are nothing.
        let plain = SculptMesh::icosphere(1, 1.0);
        let mut a = Part::begin(&m, Affine3A::IDENTITY);
        a.read(&m, usize::MAX);
        let mut b = Part::begin(&plain, Affine3A::from_translation(Vec3::new(3.0, 0.0, 0.0)));
        b.read(&plain, usize::MAX);
        let both = build(vec![a, b]);
        assert_eq!(both.layer.iter().filter(|&&l| l == 0).count(), plain.tris.len());
        assert_eq!(both.uv.len(), both.tris.len() * 3);
    }
}
