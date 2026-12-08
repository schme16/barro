//! The glTF of the game export (`baking.rs`): one node and mesh for each part, with its points, normals, UVs (the low) and painted colour (`COLOR_0`).
//!
//! UVs are by corner here and a glTF's are by point, so a point that has more than one UV (a seam) is written once for each, with the same normal and colour,
//! and the triangles use the copies. A point with one UV is written once. This writer is its own so the pair's files change nothing about the writers that
//! were there before (`glb.rs`, `painted.rs`, `print.rs`).
//!
//! **Hard edges in the high.** [`write_with`] can split the normals past an angle ([`split_normals`]): each point is written once for every smoothing group
//! round it (the faces that meet through folds under the angle), with the same position and colour and the group's own normal. A cube's corner is three
//! points, one for each face it touches, and a ball's are all one, so a ball's file is what it was. The positions don't move, so Umber's bake (which welds
//! the high's corners by place and reads the normal it interpolates) sees the same surface with its hard edges kept. The low is written smooth ([`write`]):
//! Umber bakes in the low's tangent space and casts along its averaged normals, and a low that is smooth over its hard edges is what a normal map is made for.

use std::collections::HashMap;
use std::io::Write;

use anyhow::{Result, bail};
use glam::Vec3;

use super::Progress;

/// One part to write.
pub struct Node<'a> {
    /// Names the node and its mesh.
    pub name: &'a str,
    pub pos: &'a [Vec3],
    pub tris: &'a [[u32; 3]],
    /// Three UVs for each triangle (glTF's way up), or none for a mesh with no UVs (the high).
    pub uv: Option<&'a [[f32; 2]]>,
    /// The painted colour of each point (`colour.rs`), or empty when nothing is painted.
    pub colour: &'a [u32],
    /// For each triangle, the one that is the other half of its quad (`retopo::Quads`), or empty for none. A glTF has no quads, so a pair's two triangles are
    /// written next to each other (a pair where its lower triangle stands, then its other half), and a reader that wants the quads back finds them there.
    pub pair: &'a [u32],
}

/// An sRGB value (0 to 1) in linear light, which is what glTF's `COLOR_0` holds.
fn to_linear(x: f32) -> f32 {
    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}

/// The binary part under construction: each piece 4-byte aligned, with the view that names it.
#[derive(Default)]
struct Bin {
    bytes: Vec<u8>,
    views: Vec<serde_json::Value>,
    accessors: Vec<serde_json::Value>,
}

impl Bin {
    /// Adds a piece of data and the accessor that reads it, and says which accessor that is.
    fn add(&mut self, data: &[u8], target: u32, mut spec: serde_json::Value) -> usize {
        self.views.push(serde_json::json!({ "buffer": 0, "byteOffset": self.bytes.len(), "byteLength": data.len(), "target": target }));
        self.bytes.extend_from_slice(data);
        while self.bytes.len() % 4 != 0 {
            self.bytes.push(0);
        }
        spec["bufferView"] = (self.views.len() - 1).into();
        self.accessors.push(spec);
        self.accessors.len() - 1
    }
}

/// Writes the parts as one glTF binary: a node and a mesh each, in the order given.
pub fn write(w: &mut impl Write, nodes: &[Node], progress: &Progress) -> Result<()> {
    write_with(w, nodes, None, progress)
}

/// Where each corner of a mesh sits among the smoothing groups of its point, and the normal of that group: see [`split_normals`].
pub struct Split {
    /// For each corner (three a triangle, in the triangles' order), which group of its point it is in, counted from 0 for each point.
    pub group: Vec<u32>,
    /// For each corner, the normal of its group: the faces' normals weighted by their area, as `vertex_normals` has them, but over the group alone.
    pub normal: Vec<Vec3>,
}

/// The smoothing groups of every point: two faces that meet at a point and share an edge there are in one group when the fold between them is no sharper than
/// `crease_deg` (the angle between their normals), and a group is whatever such folds join, so two faces a hard fold parts are still one group when a smooth
/// way round the point joins them. Empty slots are left alone (their corners are group 0 with a zero normal).
pub fn split_normals(pos: &[Vec3], tris: &[[u32; 3]], crease_deg: f32) -> Split {
    let cos = crease_deg.to_radians().cos();
    // Each triangle's normal times twice its area (for the weighting), and the plain normal.
    let raw: Vec<Vec3> = tris.iter().map(|t| if crate::mesh::is_blank(*t) { Vec3::ZERO } else { let [a, b, c] = t.map(|i| pos[i as usize]); (b - a).cross(c - a) }).collect();
    let unit: Vec<Vec3> = raw.iter().map(|n| n.try_normalize().unwrap_or(Vec3::ZERO)).collect();
    // The corners at each point, as in a compressed row list.
    let live = |t: usize| !crate::mesh::is_blank(tris[t]);
    let mut start = vec![0u32; pos.len() + 1];
    for t in (0..tris.len()).filter(|&t| live(t)) {
        for &v in &tris[t] {
            start[v as usize + 1] += 1;
        }
    }
    for i in 0..pos.len() {
        start[i + 1] += start[i];
    }
    let mut fill = start.clone();
    let mut corners = vec![0u32; start[pos.len()] as usize];
    for t in (0..tris.len()).filter(|&t| live(t)) {
        for (c, &v) in tris[t].iter().enumerate() {
            corners[fill[v as usize] as usize] = (t * 3 + c) as u32;
            fill[v as usize] += 1;
        }
    }
    let mut group = vec![0u32; tris.len() * 3];
    let mut normal = vec![Vec3::ZERO; tris.len() * 3];
    let mut parent: Vec<u32> = Vec::new();
    fn root(parent: &mut [u32], mut a: u32) -> u32 {
        while parent[a as usize] != a {
            parent[a as usize] = parent[parent[a as usize] as usize];
            a = parent[a as usize];
        }
        a
    }
    for v in 0..pos.len() {
        let list = &corners[start[v] as usize..start[v + 1] as usize];
        if list.is_empty() {
            continue;
        }
        parent.clear();
        parent.extend(0..list.len() as u32);
        for i in 0..list.len() {
            let (ti, ci) = (list[i] as usize / 3, list[i] as usize % 3);
            let others = [tris[ti][(ci + 1) % 3], tris[ti][(ci + 2) % 3]];
            for j in i + 1..list.len() {
                let (tj, cj) = (list[j] as usize / 3, list[j] as usize % 3);
                let theirs = [tris[tj][(cj + 1) % 3], tris[tj][(cj + 2) % 3]];
                // Two faces that share no edge at this point aren't neighbours here.
                if !others.iter().any(|o| theirs.contains(o)) {
                    continue;
                }
                // A triangle with no area has no fold to speak of.
                if unit[ti] == Vec3::ZERO || unit[tj] == Vec3::ZERO || unit[ti].dot(unit[tj]) >= cos {
                    let (a, b) = (root(&mut parent, i as u32), root(&mut parent, j as u32));
                    parent[a.max(b) as usize] = a.min(b);
                }
            }
        }
        // The groups are counted in the order their first corner comes, and each one's normal is the sum of its faces'.
        let mut roots: Vec<u32> = Vec::new();
        let mut sums: Vec<Vec3> = Vec::new();
        let mut of = Vec::with_capacity(list.len());
        for i in 0..list.len() {
            let r = root(&mut parent, i as u32);
            let g = roots.iter().position(|&x| x == r).unwrap_or_else(|| {
                roots.push(r);
                sums.push(Vec3::ZERO);
                roots.len() - 1
            });
            sums[g] += raw[list[i] as usize / 3];
            of.push(g);
        }
        for (i, &g) in of.iter().enumerate() {
            group[list[i] as usize] = g as u32;
            normal[list[i] as usize] = sums[g].try_normalize().unwrap_or(Vec3::Y);
        }
    }
    Split { group, normal }
}

/// Writes the parts like [`write`], with the normals split where a fold is sharper than `crease_deg` degrees when that is given (see [`split_normals`]).
pub fn write_with(w: &mut impl Write, nodes: &[Node], crease_deg: Option<f32>, progress: &Progress) -> Result<()> {
    let mut bin = Bin::default();
    let (mut meshes, mut scene_nodes) = (Vec::new(), Vec::new());
    for (k, part) in nodes.iter().enumerate() {
        progress.set(0.8 * k as f32 / nodes.len().max(1) as f32);
        if let Some(uv) = part.uv {
            if uv.len() != part.tris.len() * 3 {
                bail!("{} doesn't have a UV for every corner of its triangles", part.name);
            }
        }
        let with_colour = part.colour.len() == part.pos.len();
        let split = crease_deg.map(|d| split_normals(part.pos, part.tris, d));
        let normals = if split.is_some() { Vec::new() } else { super::vertex_normals(part.pos, part.tris) };
        let (mut pos, mut nrm, mut uvs, mut col): (Vec<Vec3>, Vec<Vec3>, Vec<[f32; 2]>, Vec<[u8; 4]>) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut indices: Vec<u32> = Vec::with_capacity(part.tris.len() * 3);
        // A point, a UV and a smoothing group make one written point; the first time they come up it is made.
        let mut made: HashMap<(u32, [u32; 2], u32), u32> = HashMap::with_capacity(part.pos.len() * 2);
        // The triangles in the order they are written (a high has no pairing and is written as it stands, with nothing made to say so).
        let order: Option<Vec<u32>> = (!part.pair.is_empty()).then(|| crate::retopo::paired_order(part.pair, part.tris.len()));
        for (t, tri) in (0..part.tris.len()).map(|k| order.as_ref().map_or(k, |o| o[k] as usize)).map(|t| (t, &part.tris[t])).filter(|(_, t)| !crate::mesh::is_blank(**t)) {
            for c in 0..3 {
                let v = tri[c];
                let at = part.uv.map_or([0.0, 0.0], |uv| uv[t * 3 + c]);
                let g = split.as_ref().map_or(0, |s| s.group[t * 3 + c]);
                let id = *made.entry((v, [at[0].to_bits(), at[1].to_bits()], g)).or_insert_with(|| {
                    pos.push(part.pos[v as usize]);
                    nrm.push(split.as_ref().map_or_else(|| normals[v as usize], |s| s.normal[t * 3 + c]));
                    if part.uv.is_some() {
                        uvs.push(at);
                    }
                    if with_colour {
                        // The paint over white, in linear light as glTF has it, with how much paint in the fourth byte.
                        let g = crate::colour::to_glb(part.colour[v as usize]);
                        let lin = |x: u8| (to_linear(x as f32 / 255.0) * 255.0).round() as u8;
                        col.push([lin(g[0]), lin(g[1]), lin(g[2]), g[3]]);
                    }
                    pos.len() as u32 - 1
                });
                indices.push(id);
            }
        }
        if pos.is_empty() {
            bail!("{} has no triangles to write", part.name);
        }
        let bounds = crate::mesh::Bounds::of(pos.iter().copied());
        let mut attributes = serde_json::Map::new();
        attributes.insert("POSITION".into(), bin.add(bytemuck::cast_slice(&pos), 34962, serde_json::json!({ "componentType": 5126, "count": pos.len(), "type": "VEC3", "min": bounds.min.to_array(), "max": bounds.max.to_array() })).into());
        attributes.insert("NORMAL".into(), bin.add(bytemuck::cast_slice(&nrm), 34962, serde_json::json!({ "componentType": 5126, "count": nrm.len(), "type": "VEC3" })).into());
        if part.uv.is_some() {
            attributes.insert("TEXCOORD_0".into(), bin.add(bytemuck::cast_slice(&uvs), 34962, serde_json::json!({ "componentType": 5126, "count": uvs.len(), "type": "VEC2" })).into());
        }
        if with_colour {
            attributes.insert("COLOR_0".into(), bin.add(bytemuck::cast_slice(&col), 34962, serde_json::json!({ "componentType": 5121, "normalized": true, "count": col.len(), "type": "VEC4" })).into());
        }
        let indices = bin.add(bytemuck::cast_slice(&indices), 34963, serde_json::json!({ "componentType": 5125, "count": indices.len(), "type": "SCALAR" }));
        meshes.push(serde_json::json!({ "name": part.name, "primitives": [{ "attributes": attributes, "indices": indices, "mode": 4 }] }));
        scene_nodes.push(serde_json::json!({ "mesh": meshes.len() - 1, "name": part.name }));
    }
    let doc = serde_json::json!({
        "asset": { "version": "2.0", "generator": "Barro" },
        "scene": 0,
        "scenes": [{ "nodes": (0..scene_nodes.len()).collect::<Vec<_>>() }],
        "nodes": scene_nodes,
        "meshes": meshes,
        "buffers": [{ "byteLength": bin.bytes.len() }],
        "bufferViews": bin.views,
        "accessors": bin.accessors,
    });
    let mut json = serde_json::to_vec(&doc)?;
    while json.len() % 4 != 0 {
        json.push(b' ');
    }
    let total = 12 + 8 + json.len() + 8 + bin.bytes.len();
    if total > u32::MAX as usize {
        bail!("this is too big for one glTF file (4 GB); thin the high or export fewer parts");
    }
    w.write_all(b"glTF")?;
    w.write_all(&2u32.to_le_bytes())?;
    w.write_all(&(total as u32).to_le_bytes())?;
    w.write_all(&(json.len() as u32).to_le_bytes())?;
    w.write_all(b"JSON")?;
    w.write_all(&json)?;
    progress.set(0.9);
    w.write_all(&(bin.bytes.len() as u32).to_le_bytes())?;
    w.write_all(b"BIN\0")?;
    w.write_all(&bin.bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unit cube: the corner `x + 2y + 4z` is at (x, y, z), twelve triangles facing out, two to a face (-z, +z, -y, +y, -x, +x).
    fn cube() -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let pos = (0..8).map(|i| Vec3::new((i & 1) as f32, (i >> 1 & 1) as f32, (i >> 2 & 1) as f32)).collect();
        let tris = vec![[0, 2, 3], [0, 3, 1], [4, 5, 7], [4, 7, 6], [0, 1, 5], [0, 5, 4], [2, 6, 7], [2, 7, 3], [0, 4, 6], [0, 6, 2], [1, 3, 7], [1, 7, 5]];
        (pos, tris)
    }

    fn written(pos: &[Vec3], tris: &[[u32; 3]], colour: &[u32], crease: Option<f32>) -> Vec<u8> {
        let mut bytes = Vec::new();
        write_with(&mut bytes, &[Node { name: "Part_high", pos, tris, uv: None, colour, pair: &[] }], crease, &Progress::default()).unwrap();
        bytes
    }

    /// The first primitive's points, normals, colour (when it has some) and triangles as the file holds them.
    #[allow(clippy::type_complexity)]
    fn read(bytes: &[u8]) -> (Vec<Vec3>, Vec<Vec3>, Vec<[u8; 4]>, Vec<[u32; 3]>) {
        let doc = gltf::Gltf::from_slice(bytes).unwrap();
        let blob = doc.blob.clone().unwrap();
        let prim = doc.meshes().next().unwrap().primitives().next().unwrap();
        let r = prim.reader(|_| Some(&blob[..]));
        let idx: Vec<u32> = r.read_indices().unwrap().into_u32().collect();
        (
            r.read_positions().unwrap().map(Vec3::from).collect(),
            r.read_normals().unwrap().map(Vec3::from).collect(),
            r.read_colors(0).map(|c| c.into_rgba_u8().collect()).unwrap_or_default(),
            idx.chunks(3).map(|c| [c[0], c[1], c[2]]).collect(),
        )
    }

    #[test]
    fn a_cubes_corners_are_three_points_each_with_the_three_face_normals_and_no_point_moves() {
        let (pos, tris) = cube();
        let colour: Vec<u32> = (0..8).map(|i| crate::colour::pack([i as u8 * 30, 40, 200, 255])).collect();
        let (p, n, c, t) = read(&written(&pos, &tris, &colour, Some(70.0)));
        assert_eq!((p.len(), t.len()), (24, 12), "three points at each of the eight corners");
        for (k, tri) in t.iter().enumerate() {
            let [a, b, d] = tri.map(|i| p[i as usize]);
            assert_eq!([a, b, d], tris[k].map(|i| pos[i as usize]), "the triangles are the same places in the same order");
            let face = (b - a).cross(d - a).normalize();
            for &i in tri {
                assert!((n[i as usize] - face).length() < 1e-5, "triangle {k}: a corner's normal is its face's, {} against {face}", n[i as usize]);
            }
        }
        // Each corner of the cube holds the three axis normals, once each, and the paint is the same on all three copies (and differs from the next corner's).
        let mut paints = Vec::new();
        for (i, q) in pos.iter().enumerate() {
            let copies: Vec<usize> = (0..p.len()).filter(|&k| p[k] == *q).collect();
            let mut here: Vec<[i32; 3]> = copies.iter().map(|&k| n[k].round().to_array().map(|x| x as i32)).collect();
            here.sort();
            here.dedup();
            assert_eq!((copies.len(), here.len()), (3, 3), "corner {i}");
            assert!(here.iter().all(|v| v.iter().map(|x| x.abs()).sum::<i32>() == 1), "corner {i}: {here:?}");
            assert!(copies.iter().all(|&k| c[k] == c[copies[0]]), "corner {i}: the copies keep the colour");
            paints.push(c[copies[0]]);
        }
        paints.sort();
        paints.dedup();
        assert_eq!(paints.len(), 8, "and each corner keeps its own");
        // Without the split the cube is eight points, each normal leaning over the edges as it did.
        let (p, n, _, _) = read(&written(&pos, &tris, &colour, None));
        assert_eq!(p.len(), 8);
        assert!(n.iter().all(|v| v.abs().min_element() > 0.1), "the corners lean every way, smoothed over the edges");
    }

    #[test]
    fn a_ball_has_no_splits_and_keeps_the_normals_it_had() {
        let m = crate::mesh::SculptMesh::icosphere(3, 10.0);
        let (smooth_p, smooth_n, _, smooth_t) = read(&written(&m.pos, &m.tris, &[], None));
        let (p, n, _, t) = read(&written(&m.pos, &m.tris, &[], Some(70.0)));
        assert_eq!(p.len(), m.pos.len());
        assert_eq!((&p, &t), (&smooth_p, &smooth_t));
        assert!(n.iter().zip(&smooth_n).all(|(a, b)| (*a - *b).length() < 1e-5));
        let split = split_normals(&m.pos, &m.tris, 70.0);
        assert!(split.group.iter().all(|&g| g == 0));
    }

    #[test]
    fn a_fold_splits_a_point_only_past_the_angle() {
        // Two faces on one edge (a to b), their normals 60 degrees apart.
        let (a, b, c) = (Vec3::ZERO, Vec3::Z, Vec3::X);
        let d = Vec3::new(120f32.to_radians().cos(), 120f32.to_radians().sin(), 0.0);
        let (pos, tris) = (vec![a, b, c, d], vec![[0u32, 2, 1], [0, 1, 3]]);
        let groups = |deg: f32| split_normals(&pos, &tris, deg).group;
        assert!(groups(70.0).iter().all(|&g| g == 0), "60 degrees is softer than 70");
        let hard = groups(50.0);
        // Corners 0 and 3 are the first triangle's point a and the second's; 2 and 4 are their point b.
        assert_eq!((hard[0], hard[3]), (0, 1), "and sharper than 50: the point at a is two");
        assert_eq!((hard[2], hard[4]), (0, 1), "and so is the one at b");
    }

    #[test]
    fn the_file_reads_back_through_the_importer_as_the_same_welded_surface() {
        let (pos, tris) = cube();
        let dir = std::env::temp_dir().join(format!("barro-split-normals-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, crease) in [("cube_split.glb", Some(70.0)), ("cube_smooth.glb", None)] {
            std::fs::write(dir.join(name), written(&pos, &tris, &[], crease)).unwrap();
            let got = crate::io::open(&dir.join(name), &Progress::default()).unwrap().scene;
            assert_eq!(got.pos.len(), 8, "{name}: the copies are welded back to one point each");
            assert_eq!(got.tris.len(), 12);
            let mut a: Vec<[i32; 3]> = got.pos.iter().map(|p| p.to_array().map(|x| x.round() as i32)).collect();
            a.sort();
            let mut b: Vec<[i32; 3]> = pos.iter().map(|p| p.to_array().map(|x| x as i32)).collect();
            b.sort();
            assert_eq!(a, b);
            let area: f32 = got.tris.iter().map(|t| { let [p, q, r] = t.map(|i| got.pos[i as usize]); (q - p).cross(r - p).length() * 0.5 }).sum();
            assert!((area - 6.0).abs() < 1e-4, "{name}: the cube's six faces");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
