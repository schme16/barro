//! Sculpt layers as glTF morph targets (blend shapes), out and in. An expression made as a layer (smile, blink, brow up) leaves as a morph target named
//! after the layer, so Blender (shape keys), Umber and game engines get it as a blend shape; a file with morph targets opens with each as a layer.
//!
//! **Out.** A layer holds, for every point, how far it sits from where the layers below put it, in the point's own frame (`sculptlayers.rs`). A morph
//! target holds, for every point, how far it moves in the world at weight 1. So each layer's offsets are carried to the world through the frames of
//! the base (the clay under every layer), which is the same carrying the card does while a strength is dragged. The mesh's `POSITION` is the *base*, not
//! the shape on screen, so a weight of 0 is the neutral clay and a weight of 1 is the layer as it was sculpted (a layer turned up to 150 per cent is
//! a weight of 1.5). The layers add, as morph targets do. The deltas are written in the points the file has, so on a lower multires level they are the layers as
//! carried down to that level (`multilayers.rs`): the layer on screen is what goes out. The mesh's `weights` are all 0 and its `extras.targetNames` the
//! layers' names (the convention Blender and the engines read).
//!
//! Each target is a `POSITION` accessor of float `VEC3` with its `min` and `max` set. A layer that reaches under half the points is written as a sparse
//! accessor (the points it moves and how far), so a smile on a million-point head isn't twelve megabytes. No `NORMAL` deltas are written: the engines blend
//! the base normals and Blender ignores them, and a second accessor for each layer would double the file for a difference only a big shape shows.
//!
//! **In.** The file's targets (by the mesh's `targetNames`, or "Morph 1", "Morph 2"...) come in as layers, a target to a layer, up to the most layers a
//! model holds ([`crate::sculptlayers::MAX_LAYERS`]); the mesh's own `weights` are the layers' strengths. The points go through the weld like any other
//! per-point number (`io/mod.rs`), then each delta is put into the point's frame.
//!
//! Everything here is GPU-free.

use std::sync::Arc;

use glam::Vec3;
use rayon::prelude::*;
use serde_json::{Value, json};

use crate::mesh::Adjacency;
use crate::multires::frame;
use crate::sculptlayers as sl;

/// One morph target: its name and how far each point moves at weight 1, in the world.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Target {
    pub name: String,
    pub delta: Vec<Vec3>,
}

/// A model's layers ready for a file: the clay under them (what `POSITION` holds), the targets, and how far each layer is turned up on screen.
#[derive(Clone, Debug, Default)]
pub struct Morphs {
    pub base: Vec<Vec3>,
    pub targets: Vec<Target>,
    /// Each layer's strength as shown (0 while hidden), for what a program that wants the model as it looks needs.
    pub effs: Vec<f32>,
}

impl Morphs {
    /// What the layers add to the base as they stand on screen: the points as shown are `base + this`.
    pub fn shown_sum(&self) -> Vec<Vec3> {
        let mut out = vec![Vec3::ZERO; self.base.len()];
        for (t, &e) in self.targets.iter().zip(&self.effs) {
            if e != 0.0 {
                out.par_iter_mut().zip(t.delta.par_iter()).for_each(|(o, d)| *o += *d * e);
            }
        }
        out
    }
}

/// A model's layers as the file holds them, by points: kept as the frames' ingredients so the work of carrying them to the world is done where it is
/// wanted (on a worker), not where the layers are copied (the window).
pub struct Source {
    names: Vec<String>,
    effs: Vec<f32>,
    base: Vec<Vec3>,
    /// Each layer's offsets in the points' own frames, three numbers a point.
    offsets: Vec<Vec<f32>>,
    tris: Arc<Vec<[u32; 3]>>,
    adj: Arc<Adjacency>,
}

impl Source {
    /// The layers a mesh holds (a copy of their numbers), or `None` with no layers.
    pub fn of_mesh(mesh: &crate::mesh::SculptMesh) -> Option<Source> {
        let s = sl::stack(mesh).filter(|s| !s.list.is_empty())?;
        if mesh.layers.len() != s.list.len() + 1 {
            return None;
        }
        Some(Source {
            names: s.list.iter().map(|l| l.name.clone()).collect(),
            effs: s.effs(),
            base: sl::base(mesh).to_vec(),
            offsets: (0..s.list.len()).map(|k| mesh.layers.channel(k + 1).values.clone()).collect(),
            tris: mesh.tris.clone(),
            adj: mesh.adj.clone(),
        })
    }

    /// The layers a scene's per-point layers hold (`sl.*`, see `sculptlayers::export`), or `None` when it has none that fit its points.
    pub fn of_scene(scene: &super::Scene) -> Option<Source> {
        let layers = sl::layers_from_files(&scene.layers, scene.pos.len())?;
        let s = layers.stack.as_ref().filter(|s| !s.list.is_empty())?;
        let base: Vec<Vec3> = bytemuck::cast_slice::<f32, Vec3>(&layers.channel(0).values).to_vec();
        Some(Source {
            names: s.list.iter().map(|l| l.name.clone()).collect(),
            effs: s.effs(),
            base,
            offsets: (0..s.list.len()).map(|k| layers.channel(k + 1).values.clone()).collect(),
            adj: Arc::new(Adjacency::build(&scene.tris, scene.pos.len())),
            tris: scene.tris.clone(),
        })
    }

    /// Every layer carried to the world: the base and a target each.
    pub fn morphs(&self) -> Morphs {
        let names = unique(&self.names);
        let targets = names
            .into_iter()
            .zip(&self.offsets)
            .map(|(name, o)| {
                let o: &[Vec3] = bytemuck::cast_slice(o);
                let delta = (0..o.len())
                    .into_par_iter()
                    .map(|v| if o[v] == Vec3::ZERO { Vec3::ZERO } else { sl::to_world(&frame(&self.base, &self.tris, &self.adj, v as u32), o[v]) })
                    .collect();
                Target { name, delta }
            })
            .collect();
        Morphs { base: self.base.clone(), targets, effs: self.effs.clone() }
    }
}

/// The layers of every object of a scene (the first, then `more`) as one mesh's, the points one object after another as `Scene::joined` has them: a name
/// that two objects share is one target (it moves the points of whichever objects have it), and an object with no layers has the points as they are.
pub fn joined(scene: &super::Scene) -> Option<Morphs> {
    let all: Vec<&super::Scene> = std::iter::once(scene).chain(scene.more.iter()).collect();
    let each: Vec<Option<Morphs>> = all.iter().map(|s| Source::of_scene(s).map(|src| src.morphs())).collect();
    if each.iter().all(Option::is_none) {
        return None;
    }
    let total: usize = all.iter().map(|s| s.pos.len()).sum();
    let mut out = Morphs { base: Vec::with_capacity(total), targets: Vec::new(), effs: Vec::new() };
    let mut at = 0;
    for (s, m) in all.iter().zip(&each) {
        match m {
            Some(m) => out.base.extend_from_slice(&m.base),
            None => out.base.extend_from_slice(&s.pos),
        }
        if let Some(m) = m {
            for (t, &e) in m.targets.iter().zip(&m.effs) {
                let k = match out.targets.iter().position(|o| o.name == t.name) {
                    Some(k) => k,
                    None => {
                        out.targets.push(Target { name: t.name.clone(), delta: Vec::new() });
                        out.effs.push(e);
                        out.targets.len() - 1
                    }
                };
                let d = &mut out.targets[k].delta;
                d.resize(at, Vec3::ZERO);
                d.extend_from_slice(&t.delta);
            }
        }
        at += s.pos.len();
    }
    for t in &mut out.targets {
        t.delta.resize(total, Vec3::ZERO);
    }
    Some(out)
}

/// Targets joined into one mesh: `parts` are each part's targets and how many points it has. A name two parts share is one target.
pub fn merge(parts: &[(&[Target], usize)]) -> Vec<Target> {
    let total: usize = parts.iter().map(|p| p.1).sum();
    let mut out: Vec<Target> = Vec::new();
    let mut at = 0;
    for (targets, n) in parts {
        for t in *targets {
            let k = match out.iter().position(|o| o.name == t.name) {
                Some(k) => k,
                None => {
                    out.push(Target { name: t.name.clone(), delta: Vec::new() });
                    out.len() - 1
                }
            };
            out[k].delta.resize(at, Vec3::ZERO);
            out[k].delta.extend_from_slice(&t.delta);
        }
        at += n;
    }
    for t in &mut out {
        t.delta.resize(total, Vec3::ZERO);
    }
    out
}

/// Names that no two share, and none is empty: a repeat gets a number ("Smile 2").
pub fn unique(names: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::<String>::new();
    names
        .iter()
        .enumerate()
        .map(|(k, n)| {
            let base = if n.trim().is_empty() { format!("Layer {}", k + 1) } else { n.clone() };
            let mut name = base.clone();
            let mut c = 1;
            while !seen.insert(name.clone()) {
                c += 1;
                name = format!("{base} {c}");
            }
            name
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Out

/// The targets as glTF pieces, to be added to a document being written.
pub struct Encoded {
    /// Buffer views, their offsets from the start of the buffer.
    pub views: Vec<Value>,
    pub accessors: Vec<Value>,
    /// What the views hold, to go in the buffer at `byte_at` (every piece a multiple of four bytes long).
    pub bytes: Vec<u8>,
    /// The accessor of each target's `POSITION` (an index into the document's accessors).
    pub accessor_of: Vec<usize>,
}

/// Writes `targets` for a mesh of `count` points. `origin` says which point of the targets each written point is (when the writer made copies of points
/// or left some out), none when they are the same. The pieces go where the document has `first_view` views and `first_accessor` accessors, and the bytes
/// where its buffer is `byte_at` long.
pub fn encode(targets: &[Target], origin: Option<&[u32]>, count: usize, first_view: usize, first_accessor: usize, byte_at: usize) -> Encoded {
    let mut e = Encoded { views: Vec::new(), accessors: Vec::new(), bytes: Vec::new(), accessor_of: Vec::new() };
    for t in targets {
        let at = |i: usize| {
            let d = t.delta.get(origin.map_or(i, |o| o[i] as usize)).copied().unwrap_or(Vec3::ZERO);
            if d.is_finite() { d } else { Vec3::ZERO }
        };
        let moved: Vec<u32> = (0..count).filter(|&i| at(i) != Vec3::ZERO).map(|i| i as u32).collect();
        // The box the deltas fill, with the zero the points it doesn't move make.
        let (mut lo, mut hi) = if moved.len() < count || count == 0 { (Vec3::ZERO, Vec3::ZERO) } else { (at(0), at(0)) };
        for &i in &moved {
            lo = lo.min(at(i as usize));
            hi = hi.max(at(i as usize));
        }
        let push = |e: &mut Encoded, data: &[u8], target: Option<u32>| {
            let mut v = json!({ "buffer": 0, "byteOffset": byte_at + e.bytes.len(), "byteLength": data.len() });
            if let Some(t) = target {
                v["target"] = t.into();
            }
            e.bytes.extend_from_slice(data);
            e.views.push(v);
            first_view + e.views.len() - 1
        };
        let mut a = json!({ "componentType": 5126, "count": count, "type": "VEC3", "min": lo.to_array(), "max": hi.to_array() });
        if moved.len() * 2 < count || (moved.is_empty() && count > 0) {
            // A layer that moves nothing is one zero at the first point: an accessor with no data at all isn't one a reader takes.
            let moved = if moved.is_empty() { vec![0u32] } else { moved };
            let values: Vec<Vec3> = moved.iter().map(|&i| at(i as usize)).collect();
            let indices = push(&mut e, bytemuck::cast_slice(&moved), None);
            let values = push(&mut e, bytemuck::cast_slice(&values), None);
            a["sparse"] = json!({ "count": moved.len(), "indices": { "bufferView": indices, "componentType": 5125 }, "values": { "bufferView": values } });
        } else {
            let all: Vec<Vec3> = (0..count).map(at).collect();
            a["bufferView"] = push(&mut e, bytemuck::cast_slice(&all), Some(34962)).into();
        }
        e.accessors.push(a);
        e.accessor_of.push(first_accessor + e.accessors.len() - 1);
    }
    e
}

/// Puts the targets on a mesh object of the document: each primitive lists them, the mesh has the weights (all 0) and the names.
pub fn attach(mesh: &mut Value, enc: &Encoded, names: &[String]) {
    if enc.accessor_of.is_empty() {
        return;
    }
    let list: Vec<Value> = enc.accessor_of.iter().map(|&a| json!({ "POSITION": a })).collect();
    for prim in mesh["primitives"].as_array_mut().into_iter().flatten() {
        prim["targets"] = Value::Array(list.clone());
    }
    mesh["weights"] = Value::Array(vec![json!(0.0); list.len()]);
    mesh["extras"] = json!({ "targetNames": names });
}

// ---------------------------------------------------------------------------------------------
// In

/// The target names a mesh (or one of its primitives) says in its `extras`: `targetNames`, as Blender writes it.
pub fn names_in(extras: &Option<Box<serde_json::value::RawValue>>) -> Vec<String> {
    let Some(raw) = extras else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<Value>(raw.get()) else { return Vec::new() };
    v["targetNames"].as_array().into_iter().flatten().map(|n| n.as_str().unwrap_or("").to_string()).collect()
}

/// A delta for each point of a welded mesh from one for each point the file had: the welded triangles `tris` came from `old_tris` (the file's, `from` saying
/// which for each), corner by corner, as colour does.
pub fn follow_weld(delta: &[Vec3], old_tris: &[[u32; 3]], tris: &[[u32; 3]], from: &[u32], n: usize) -> Vec<Vec3> {
    let mut out = vec![Vec3::ZERO; n];
    for (t, &old) in tris.iter().zip(from) {
        for k in 0..3 {
            out[t[k] as usize] = delta.get(old_tris[old as usize][k] as usize).copied().unwrap_or(Vec3::ZERO);
        }
    }
    out
}

/// What opening a file with morph targets makes of them.
pub struct Imported {
    /// The model's per-point layers (`sl.*`, as a project holds them), for `Scene::layers`.
    pub layers: Vec<super::Layer>,
    /// How many came in as layers, and how many were left out for the most a model holds.
    pub kept: usize,
    pub left: usize,
}

/// The file's targets as layers on the points `pos` (the clay), which become the model as the file's own weights show it. A target is a delta a point, as
/// the welded points have it; its weight is the layer's strength. Layers go in the order the file lists them.
pub fn open(pos: &mut Vec<Vec3>, tris: &[[u32; 3]], found: Vec<(Target, f32)>) -> Imported {
    let n = pos.len();
    let left = found.len().saturating_sub(sl::MAX_LAYERS);
    let found: Vec<(Target, f32)> = found.into_iter().filter(|(t, _)| t.delta.len() == n).take(sl::MAX_LAYERS).collect();
    if found.is_empty() || n == 0 {
        return Imported { layers: Vec::new(), kept: 0, left };
    }
    let base = std::mem::take(pos);
    let adj = Adjacency::build(tris, n);
    let mut stack = sl::Stack::default();
    let mut channels: Vec<Vec<f32>> = vec![base.iter().flat_map(|p| p.to_array()).collect()];
    let mut shown = base.clone();
    let names = unique(&found.iter().map(|(t, _)| t.name.clone()).collect::<Vec<_>>());
    for (k, ((t, w), name)) in found.iter().zip(names).enumerate() {
        let strength = if w.is_finite() { w.clamp(0.0, sl::MAX_STRENGTH) } else { 0.0 };
        stack.list.push(sl::Layer { id: k as u32, name, strength, visible: true });
        let frames: Vec<[Vec3; 3]> = (0..n).into_par_iter().map(|v| if t.delta[v] == Vec3::ZERO { [Vec3::ZERO; 3] } else { frame(&base, tris, &adj, v as u32) }).collect();
        let local: Vec<Vec3> = t.delta.iter().zip(&frames).map(|(d, f)| if *d == Vec3::ZERO { Vec3::ZERO } else { sl::to_local(f, *d) }).collect();
        if strength != 0.0 {
            // The model starts as the file shows it at its weights: the clay with each turned-up layer on it, carried back out of the frame it was put in.
            shown.par_iter_mut().zip(local.par_iter().zip(&frames)).for_each(|(s, (l, f))| {
                if *l != Vec3::ZERO {
                    *s += sl::to_world(f, *l) * strength;
                }
            });
        }
        channels.push(local.iter().flat_map(|p| p.to_array()).collect());
    }
    stack.next_id = stack.list.len() as u32;
    stack.active = None;
    let all: Vec<&[f32]> = channels.iter().map(|c| c.as_slice()).collect();
    let layers = sl::files_of(&sl::meta_of(&stack), &all, n);
    *pos = shown;
    Imported { layers, kept: stack.list.len(), left }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::SculptMesh;
    use base64::Engine;

    /// A sphere with two layers, "Smile" bumping some of the points along their normals and "Blink" along their headings, and one turned up to 150 per cent.
    fn two_layers() -> SculptMesh {
        let mut m = SculptMesh::icosphere(3, 1.0);
        sl::add_layer(&mut m).unwrap();
        sl::add_layer(&mut m).unwrap();
        let n = m.pos.len();
        for v in 0..n {
            if v % 3 != 0 {
                m.layers.channel_mut(1).values[v * 3 + 2] = 0.02 * ((v % 7) as f32 - 3.0);
            }
            if v % 5 == 0 {
                m.layers.channel_mut(2).values[v * 3] = 0.03;
                m.layers.channel_mut(2).values[v * 3 + 1] = -0.01;
            }
        }
        let mut st = sl::stack(&m).unwrap().clone();
        st.list[0].name = "Smile".into();
        st.list[1].name = "Blink".into();
        st.list[1].strength = 1.5;
        sl::set_stack(&mut m, st);
        let effs = sl::stack(&m).unwrap().effs();
        let pos: Vec<Vec3> = (0..n).map(|v| sl::shown(&m, &effs, v)).collect();
        m.set_positions(pos);
        m
    }

    #[test]
    fn a_layers_world_deltas_are_its_offsets_through_the_frames_of_the_base() {
        let m = two_layers();
        let morphs = Source::of_mesh(&m).unwrap().morphs();
        assert_eq!(morphs.targets.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Smile", "Blink"]);
        assert_eq!(morphs.effs, [1.0, 1.5]);
        assert_eq!(morphs.base, sl::base(&m));
        let (o, base) = (&m.layers.channel(1).values, sl::base(&m));
        for v in (0..m.pos.len()).step_by(7) {
            let want = sl::to_world(&frame(base, &m.tris, &m.adj, v as u32), Vec3::new(o[v * 3], o[v * 3 + 1], o[v * 3 + 2]));
            assert!((morphs.targets[0].delta[v] - want).length() < 1e-7, "point {v}");
        }
        // The shape on screen is the base and the layers as turned up.
        let sum = morphs.shown_sum();
        for v in 0..m.pos.len() {
            assert!((morphs.base[v] + sum[v] - m.pos[v]).length() < 1e-5, "point {v}");
        }
    }

    /// Names that repeat or are empty are told apart, as a file needs.
    #[test]
    fn target_names_are_told_apart() {
        let n = |a: &[&str]| unique(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(n(&["Smile", "Smile", "", "Smile"]), ["Smile", "Smile 2", "Layer 3", "Smile 3"]);
    }

    #[test]
    fn a_layer_in_a_scene_carries_the_same_as_on_the_mesh() {
        let m = two_layers();
        let scene = super::super::Scene { pos: m.pos.clone(), tris: m.tris.clone(), layers: sl::export(&m), ..Default::default() };
        let (a, b) = (Source::of_mesh(&m).unwrap().morphs(), Source::of_scene(&scene).unwrap().morphs());
        assert_eq!(a.targets, b.targets);
        assert_eq!(a.base, b.base);
        assert!(Source::of_scene(&super::super::Scene { pos: m.pos.clone(), tris: m.tris.clone(), ..Default::default() }).is_none());
    }

    /// Two objects, only the second with layers: the first's points are as they are and move in no target.
    #[test]
    fn objects_join_with_their_targets_by_name() {
        let m = two_layers();
        let plain = SculptMesh::icosphere(2, 1.0);
        let first = super::super::Scene { pos: plain.pos.clone(), tris: plain.tris.clone(), ..Default::default() };
        let second = super::super::Scene { pos: m.pos.clone(), tris: m.tris.clone(), layers: sl::export(&m), ..Default::default() };
        let scene = super::super::Scene { more: vec![second], ..first };
        let j = joined(&scene).unwrap();
        let (n1, n2) = (plain.pos.len(), m.pos.len());
        assert_eq!((j.base.len(), j.targets.len()), (n1 + n2, 2));
        assert_eq!(&j.base[..n1], &plain.pos[..]);
        assert!(j.targets.iter().all(|t| t.delta.len() == n1 + n2 && t.delta[..n1].iter().all(|d| *d == Vec3::ZERO)));
        assert!(j.targets[0].delta[n1..].iter().any(|d| *d != Vec3::ZERO));
        assert!(joined(&super::super::Scene { pos: plain.pos.clone(), tris: plain.tris.clone(), ..Default::default() }).is_none());
    }

    /// A layer that reaches a few points is sparse, one that reaches most is dense, one that reaches none has no data; each has the box of its deltas.
    #[test]
    fn a_target_is_sparse_when_it_reaches_few_points_and_always_has_its_box() {
        let n = 100;
        let few = Target { name: "Few".into(), delta: (0..n).map(|i| if i == 7 || i == 40 { Vec3::new(0.5, -1.0, 2.0) } else { Vec3::ZERO }).collect() };
        let most = Target { name: "Most".into(), delta: (0..n).map(|i| Vec3::new(1.0 + i as f32, 2.0, 3.0)).collect() };
        let none = Target { name: "None".into(), delta: vec![Vec3::ZERO; n] };
        let e = encode(&[few, most, none], None, n, 3, 10, 400);
        assert_eq!(e.accessor_of, [10, 11, 12]);
        assert!(e.accessors[0]["sparse"]["count"] == 2 && e.accessors[0].get("bufferView").is_none());
        assert_eq!(e.accessors[0]["min"], json!([0.0, -1.0, 0.0]));
        assert_eq!(e.accessors[0]["max"], json!([0.5, 0.0, 2.0]));
        assert!(e.accessors[1].get("sparse").is_none() && e.accessors[1].get("bufferView").is_some());
        // The dense one fills its box exactly (no zero in it that the points don't have).
        assert_eq!(e.accessors[1]["min"], json!([1.0, 2.0, 3.0]));
        assert_eq!(e.accessors[1]["max"], json!([100.0, 2.0, 3.0]));
        assert!(e.accessors[2].get("bufferView").is_none() && e.accessors[2]["sparse"]["count"] == 1);
        assert_eq!(e.accessors[2]["max"], json!([0.0, 0.0, 0.0]));
        assert_eq!(e.bytes.len() % 4, 0);
        // The views are where the buffer says: after the 400 bytes there already are, and the first view of the document's 3 is the sparse indices.
        assert_eq!(e.views[0]["byteOffset"], 400);
        assert_eq!(e.accessors[0]["sparse"]["indices"]["bufferView"], 3);
        assert_eq!(e.accessors[0]["sparse"]["values"]["bufferView"], 4);
        assert_eq!(e.accessors[1]["bufferView"], 5);
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("barro-morph-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    fn scene_of(m: &SculptMesh) -> super::super::Scene {
        super::super::Scene { name: "face".into(), pos: m.pos.clone(), tris: m.tris.clone(), layers: sl::export(m), ..Default::default() }
    }

    /// The `.glb`'s JSON chunk.
    fn json_of(bytes: &[u8]) -> Value {
        let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        serde_json::from_slice(&bytes[20..20 + len]).unwrap()
    }

    /// Each target of the file's first mesh as the importer's reader sees it, a delta each point (sparse and empty ones too).
    fn targets_in(bytes: &[u8]) -> Vec<Vec<Vec3>> {
        let g = gltf::Gltf::from_slice(bytes).unwrap();
        let blob = g.blob.clone().unwrap();
        let prim = g.meshes().next().unwrap().primitives().next().unwrap();
        let n = prim.get(&gltf::Semantic::Positions).unwrap().count();
        prim.reader(|_| Some(&blob[..])).read_morph_targets().map(|(p, _, _)| p.map_or(vec![Vec3::ZERO; n], |p| p.map(Vec3::from_array).collect())).collect()
    }

    /// What an exported layer is, in the file: named after the layer, the weights 0, the clay as the mesh's points, each delta exact and each box set.
    #[test]
    fn layers_go_out_as_named_morph_targets_with_exact_deltas_and_come_back_as_layers() {
        let m = two_layers();
        let scene = scene_of(&m);
        let path = temp("two.glb");
        crate::io::export(&path, &scene, &crate::io::Progress::default()).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let json = json_of(&bytes);
        assert_eq!(json["meshes"][0]["extras"]["targetNames"], json!(["Smile", "Blink"]));
        assert_eq!(json["meshes"][0]["weights"], json!([0.0, 0.0]));
        let prim = &json["meshes"][0]["primitives"][0];
        assert_eq!(prim["targets"].as_array().unwrap().len(), 2);
        let want = Source::of_mesh(&m).unwrap().morphs();
        // The mesh's points are the clay under the layers, not what is on screen.
        let g = gltf::Gltf::from_slice(&bytes).unwrap();
        let blob = g.blob.clone().unwrap();
        let p = g.meshes().next().unwrap().primitives().next().unwrap();
        let points: Vec<Vec3> = p.reader(|_| Some(&blob[..])).read_positions().unwrap().map(Vec3::from_array).collect();
        assert_eq!(points, want.base);
        assert!(points.iter().zip(&m.pos).any(|(a, b)| a != b), "the layers are not in the points");
        // Every target's POSITION is a float VEC3 with its box, and holds exactly the layer's world deltas.
        for (k, t) in prim["targets"].as_array().unwrap().iter().enumerate() {
            let a = &json["accessors"][t["POSITION"].as_u64().unwrap() as usize];
            assert_eq!((a["componentType"].as_u64(), a["type"].as_str()), (Some(5126), Some("VEC3")));
            assert_eq!(a["count"].as_u64().unwrap() as usize, points.len());
            let (lo, hi) = (a["min"].as_array().unwrap(), a["max"].as_array().unwrap());
            let d = &want.targets[k].delta;
            for c in 0..3 {
                assert_eq!(lo[c].as_f64().unwrap() as f32, d.iter().map(|v| v[c]).fold(f32::MAX, f32::min));
                assert_eq!(hi[c].as_f64().unwrap() as f32, d.iter().map(|v| v[c]).fold(f32::MIN, f32::max));
            }
        }
        let read = targets_in(&bytes);
        assert_eq!(read.len(), 2);
        assert_eq!(read[0], want.targets[0].delta);
        assert_eq!(read[1], want.targets[1].delta);
        // Smile reaches two thirds of the points, Blink a fifth: one is dense, the other sparse.
        let kind = |k: usize| json["accessors"][prim["targets"][k]["POSITION"].as_u64().unwrap() as usize].get("sparse").is_some();
        assert_eq!((kind(0), kind(1)), (false, true));
        // And it opens with the layers back: the clay as the shape, the names, the weights as strengths, the same deltas through the points' frames.
        let opened = crate::io::open(&path, &crate::io::Progress::default()).unwrap();
        assert!(opened.notes.iter().any(|n| n.contains("2 morph targets came in as sculpt layers")), "{:?}", opened.notes);
        let scene = opened.scene;
        assert_eq!(scene.pos, want.base);
        let back = Source::of_scene(&scene).unwrap();
        assert_eq!(back.names, ["Smile", "Blink"]);
        assert_eq!(back.effs, [0.0, 0.0]);
        let again = back.morphs();
        for k in 0..2 {
            let worst = again.targets[k].delta.iter().zip(&want.targets[k].delta).map(|(a, b)| (*a - *b).length()).fold(0.0f32, f32::max);
            assert!(worst < 1e-6, "target {k} comes back to within rounding, worst {worst}");
        }
    }

    /// A model with no layers writes no targets, no weights and no names.
    #[test]
    fn a_mesh_with_no_layers_writes_no_targets() {
        let m = SculptMesh::icosphere(2, 1.0);
        let scene = super::super::Scene { name: "ball".into(), pos: m.pos.clone(), tris: m.tris.clone(), ..Default::default() };
        let mut bytes = Vec::new();
        crate::io::glb::write(&mut bytes, &scene, &crate::io::Progress::default()).unwrap();
        let json = json_of(&bytes);
        assert!(json["meshes"][0].get("weights").is_none() && json["meshes"][0].get("extras").is_none());
        assert!(json["meshes"][0]["primitives"][0].get("targets").is_none());
        assert_eq!(json["accessors"].as_array().unwrap().len(), 3);
        assert_eq!(json["buffers"][0]["byteLength"].as_u64().unwrap() as usize, m.pos.len() * 24 + m.tris.len() * 12);
        // A layer made and left empty is still a target (its name is what a file keeps), with nothing to move.
        let mut e = SculptMesh::icosphere(2, 1.0);
        sl::add_layer(&mut e).unwrap();
        let mut out = Vec::new();
        crate::io::glb::write(&mut out, &scene_of(&e), &crate::io::Progress::default()).unwrap();
        let json = json_of(&out);
        assert_eq!(json["meshes"][0]["extras"]["targetNames"], json!(["Layer 1"]));
        assert_eq!(targets_in(&out)[0], vec![Vec3::ZERO; e.pos.len()]);
    }

    /// A glTF with `names` as its targets: an octahedron with a point of its own for every triangle corner (so the importer welds it), the first target moving the
    /// top point up (dense), the second the bottom point down (sparse, with no data for the rest), the third nothing at all.
    fn octahedron_with_targets(names: Option<Vec<&str>>, weights: Option<Vec<f32>>, extra_targets: usize) -> Vec<u8> {
        let v = [[1.0f32, 0.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0, -1.0]];
        let faces = [[0, 2, 4], [2, 1, 4], [1, 3, 4], [3, 0, 4], [2, 0, 5], [1, 2, 5], [3, 1, 5], [0, 3, 5]];
        let mut pos = Vec::new();
        let mut up = Vec::new();
        let mut down: Vec<[f32; 3]> = Vec::new();
        for f in faces {
            for c in f {
                pos.push(v[c]);
                up.push(if c == 2 { [0.0f32, 0.5, 0.0] } else { [0.0; 3] });
                if c == 3 {
                    down.push([0.0, -0.25, 0.0]);
                }
            }
        }
        let bytes = |a: &[[f32; 3]]| a.iter().flat_map(|p| p.iter().flat_map(|x| x.to_le_bytes())).collect::<Vec<u8>>();
        let n = pos.len();
        // Which corners are the bottom point: the sparse target's indices.
        let idx: Vec<u32> = faces.iter().flatten().enumerate().filter(|(_, c)| **c == 3).map(|(i, _)| i as u32).collect();
        let mut buf = bytes(&pos);
        let up_at = buf.len();
        buf.extend(bytes(&up));
        let idx_at = buf.len();
        buf.extend(idx.iter().flat_map(|i| i.to_le_bytes()));
        let down_at = buf.len();
        buf.extend(bytes(&down));
        let tri_at = buf.len();
        buf.extend((0..n as u32).flat_map(|i| i.to_le_bytes()));
        let views = vec![
            json!({ "buffer": 0, "byteOffset": 0, "byteLength": up_at }),
            json!({ "buffer": 0, "byteOffset": up_at, "byteLength": idx_at - up_at }),
            json!({ "buffer": 0, "byteOffset": idx_at, "byteLength": down_at - idx_at }),
            json!({ "buffer": 0, "byteOffset": down_at, "byteLength": tri_at - down_at }),
            json!({ "buffer": 0, "byteOffset": tri_at, "byteLength": n * 4 }),
            json!({ "buffer": 0, "byteOffset": up_at, "byteLength": 12 }),
        ];
        let accessors = vec![
            json!({ "bufferView": 0, "componentType": 5126, "count": n, "type": "VEC3", "min": [-1, -1, -1], "max": [1, 1, 1] }),
            json!({ "bufferView": 1, "componentType": 5126, "count": n, "type": "VEC3", "min": [0, 0, 0], "max": [0, 0.5, 0] }),
            json!({ "componentType": 5126, "count": n, "type": "VEC3", "min": [0, -0.25, 0], "max": [0, 0, 0], "sparse": { "count": idx.len(), "indices": { "bufferView": 2, "componentType": 5125 }, "values": { "bufferView": 3 } } }),
            json!({ "componentType": 5126, "count": n, "type": "VEC3", "min": [0, 0, 0], "max": [0, 0, 0], "sparse": { "count": 1, "indices": { "bufferView": 2, "componentType": 5125 }, "values": { "bufferView": 5 } } }),
            json!({ "bufferView": 4, "componentType": 5125, "count": n, "type": "SCALAR" }),
        ];
        let mut targets = vec![json!({ "POSITION": 1 }), json!({ "POSITION": 2 }), json!({ "POSITION": 3 })];
        for _ in 0..extra_targets {
            targets.push(json!({ "POSITION": 1 }));
        }
        let mut mesh = json!({ "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 4, "targets": targets }] });
        if let Some(names) = names {
            mesh["extras"] = json!({ "targetNames": names });
        }
        if let Some(w) = weights {
            mesh["weights"] = json!(w);
        }
        let doc = json!({
            "asset": { "version": "2.0" }, "scene": 0, "scenes": [{ "nodes": [0] }], "nodes": [{ "mesh": 0 }], "meshes": [mesh],
            "buffers": [{ "byteLength": buf.len(), "uri": format!("data:application/octet-stream;base64,{}", base64::engine::general_purpose::STANDARD.encode(&buf)) }],
            "bufferViews": views, "accessors": accessors,
        });
        doc.to_string().into_bytes()
    }

    /// A file from another program: its targets by `targetNames`, dense, sparse and empty, over a mesh with a point for each corner, come in as layers on the
    /// welded points, strengths from the mesh's weights, the model shown as the file shows it at those weights.
    #[test]
    fn a_file_from_outside_with_targets_opens_with_layers() {
        let path = temp("outside.gltf");
        std::fs::write(&path, octahedron_with_targets(Some(vec!["Brow up", "Jaw down", "Nothing"]), Some(vec![0.5, 0.0, 1.0]), 0)).unwrap();
        let opened = crate::io::open(&path, &crate::io::Progress::default()).unwrap();
        let scene = opened.scene;
        assert_eq!((scene.pos.len(), scene.tris.len()), (6, 8), "welded to the octahedron");
        let layers = sl::layers_from_files(&scene.layers, scene.pos.len()).expect("the layers are in the scene");
        let stack = layers.stack.as_ref().unwrap();
        assert_eq!(stack.list.iter().map(|l| (l.name.as_str(), l.strength, l.visible)).collect::<Vec<_>>(), [("Brow up", 0.5, true), ("Jaw down", 0.0, true), ("Nothing", 1.0, true)]);
        // The file's points are the clay; the shape shown has the first target on at half.
        let base: &[Vec3] = bytemuck::cast_slice(&layers.channel(0).values);
        let top = base.iter().position(|p| *p == Vec3::Y).unwrap();
        let bottom = base.iter().position(|p| *p == -Vec3::Y).unwrap();
        assert!((scene.pos[top] - Vec3::new(0.0, 1.25, 0.0)).length() < 1e-6, "{:?}", scene.pos[top]);
        assert_eq!(scene.pos[bottom], -Vec3::Y);
        // The deltas, carried back out through the frames, are the file's.
        let src = Source::of_scene(&scene).unwrap().morphs();
        assert!((src.targets[0].delta[top] - Vec3::new(0.0, 0.5, 0.0)).length() < 1e-6);
        assert!((src.targets[1].delta[bottom] - Vec3::new(0.0, -0.25, 0.0)).length() < 1e-6);
        assert!(src.targets[1].delta[top] == Vec3::ZERO && src.targets[2].delta.iter().all(|d| *d == Vec3::ZERO));
        assert!(opened.notes.iter().any(|n| n.contains("3 morph targets")), "{:?}", opened.notes);
        // On a mesh the window makes of it, the layers are there to sculpt.
        let mut mesh = SculptMesh::new(scene.pos.clone(), (*scene.tris).clone());
        sl::import(&mut mesh, &scene.layers);
        assert!(sl::has(&mesh) && mesh.layers.len() == 4);
    }

    /// Without `targetNames` the targets are "Morph 1"... ; past the most layers a model holds the rest are left out, and the note says so.
    #[test]
    fn unnamed_targets_are_numbered_and_too_many_are_left_out() {
        let path = temp("many.gltf");
        std::fs::write(&path, octahedron_with_targets(None, None, sl::MAX_LAYERS - 1)).unwrap();
        let opened = crate::io::open(&path, &crate::io::Progress::default()).unwrap();
        // Two more targets than a model holds, all unnamed ("Morph 1" on), and the first MAX_LAYERS stay.
        let layers = sl::layers_from_files(&opened.scene.layers, opened.scene.pos.len()).unwrap();
        let st = layers.stack.unwrap();
        assert_eq!(st.list.len(), sl::MAX_LAYERS);
        assert_eq!((st.list[0].name.as_str(), st.list[sl::MAX_LAYERS - 1].name.as_str()), ("Morph 1", format!("Morph {}", sl::MAX_LAYERS).as_str()));
        assert!(st.list.iter().all(|l| l.strength == 0.0));
        assert!(opened.notes.iter().any(|n| n.contains("2 more morph targets were left out")), "{:?}", opened.notes);
    }

    /// The glTF a printer-style export writes (the Export dialog's): a mesh for each object, each with the targets of its layers in the unit asked for, the clay as
    /// its points; face sets split it into primitives that share the targets; merged, the objects' names for a layer make one target; thinned, there are none
    /// (the new points have no layers).
    #[test]
    fn the_export_dialogs_glb_carries_the_layers_as_targets_in_its_unit_and_way_up() {
        use crate::io::print::{Kind, Options, export};
        use crate::units::Unit;
        let m = two_layers();
        let mut a = scene_of(&m);
        a.sets = std::sync::Arc::new((0..a.tris.len()).map(|t| (t % 3) as u16).collect());
        let plain = SculptMesh::icosphere(2, 1.0);
        a.more = vec![super::super::Scene { name: "head".into(), pos: plain.pos.clone(), tris: plain.tris.clone(), ..Default::default() }];
        let want = Source::of_mesh(&m).unwrap().morphs();
        let o = Options { from: Unit::Mm, to: Unit::M, z_up: false, visible_only: false, decimate: None, merge: false, sets: true };
        let scale = o.from.to(o.to, 1.0);
        let path = temp("print.glb");
        export(&path, Kind::Gltf, &a, &o, &crate::io::Progress::default()).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let json = json_of(&bytes);
        let (body, head) = (&json["meshes"][0], &json["meshes"][1]);
        assert_eq!(body["extras"]["targetNames"], json!(["Smile", "Blink"]));
        assert_eq!(body["primitives"].as_array().unwrap().len(), 3);
        assert!(body["primitives"].as_array().unwrap().iter().all(|p| p["targets"] == body["primitives"][0]["targets"]), "face sets share the targets");
        assert!(head.get("extras").is_none() && head["primitives"][0].get("targets").is_none());
        let read = targets_in(&bytes);
        assert_eq!(read.len(), 2);
        for k in 0..2 {
            let worst = read[k].iter().zip(&want.targets[k].delta).map(|(r, w)| (*r - *w * scale).length()).fold(0.0f32, f32::max);
            assert!(worst < 1e-9, "target {k} is in metres, worst {worst}");
        }
        let g = gltf::Gltf::from_slice(&bytes).unwrap();
        let blob = g.blob.clone().unwrap();
        let first = g.meshes().next().unwrap().primitives().next().unwrap();
        let points: Vec<Vec3> = first.reader(|_| Some(&blob[..])).read_positions().unwrap().map(Vec3::from_array).collect();
        assert!(points.iter().zip(&want.base).all(|(p, b)| (*p - *b * scale).length() < 1e-9), "the clay under the layers");
        // Turned to z up, the deltas turn with the points.
        export(&path, Kind::Gltf, &a, &Options { z_up: true, ..o.clone() }, &crate::io::Progress::default()).unwrap();
        let up = targets_in(&std::fs::read(&path).unwrap());
        assert!(up[0].iter().zip(&read[0]).all(|(u, r)| (*u - Vec3::new(r.x, -r.z, r.y)).length() < 1e-9));
        // Merged: one mesh, the head's points move in no target.
        export(&path, Kind::Gltf, &a, &Options { merge: true, sets: false, ..o.clone() }, &crate::io::Progress::default()).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(json_of(&bytes)["meshes"].as_array().unwrap().len(), 1);
        let merged = targets_in(&bytes);
        assert_eq!(merged[0].len(), m.pos.len() + plain.pos.len());
        assert!(merged[0][m.pos.len()..].iter().all(|d| *d == Vec3::ZERO));
        assert_eq!(&merged[0][..m.pos.len()], &read[0][..]);
        // Thinned: the model as it shows, with no targets.
        export(&path, Kind::Gltf, &a, &Options { decimate: Some(50.0), sets: false, ..o }, &crate::io::Progress::default()).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(json_of(&bytes)["meshes"][0].get("extras").is_none());
        assert!(targets_in(&bytes).is_empty());
    }

    /// A painted model (UVs with a seam, so a point is written twice) carries its targets to both copies.
    #[test]
    fn a_painted_glb_carries_the_targets_to_a_points_copies() {
        use crate::io::painted::{Part, write};
        let pos = vec![Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 0.0, 0.0), Vec3::new(1.0, 1.0, 0.0), Vec3::new(0.0, 1.0, 0.0)];
        let tris = vec![[0, 1, 2], [0, 2, 3]];
        // The two triangles' UVs don't meet at points 0 and 2, so those are written twice.
        let uv = vec![[0.0, 0.0], [0.5, 0.0], [0.5, 0.5], [0.6, 0.0], [1.0, 0.5], [0.6, 0.5]];
        let paint = crate::skin::Painting { uv: std::sync::Arc::new(uv), mat: std::sync::Arc::default(), source: std::sync::Arc::default() };
        let smile = Target { name: "Smile".into(), delta: vec![Vec3::new(0.0, 0.0, 1.0), Vec3::ZERO, Vec3::new(0.0, 0.0, 3.0), Vec3::new(0.0, 0.5, 0.0)] };
        let mut bytes = Vec::new();
        write(&mut bytes, &[Part { name: "Hero", pos: &pos, tris: &tris, paint: Some(&paint), morphs: std::slice::from_ref(&smile) }], &crate::io::Progress::default()).unwrap();
        let json = json_of(&bytes);
        assert_eq!(json["meshes"][0]["extras"]["targetNames"], json!(["Smile"]));
        let g = gltf::Gltf::from_slice(&bytes).unwrap();
        let blob = g.blob.clone().unwrap();
        let prim = g.meshes().next().unwrap().primitives().next().unwrap();
        let points: Vec<Vec3> = prim.reader(|_| Some(&blob[..])).read_positions().unwrap().map(Vec3::from_array).collect();
        let deltas = &targets_in(&bytes)[0];
        assert_eq!(points.len(), 6);
        // Every written point moves as the point it is a copy of.
        for (p, d) in points.iter().zip(deltas) {
            let at = pos.iter().position(|q| q == p).unwrap();
            assert_eq!(*d, smile.delta[at]);
        }
    }

    /// The rigged export takes the layers too, scaled to metres, for the points the triangles use in their order.
    #[test]
    fn a_rigged_glb_carries_the_layers_as_targets() {
        use crate::io::glbskin::{Bone, write};
        let pos = vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::new(9.0, 9.0, 9.0), Vec3::Z];
        let tris = vec![[0, 1, 2], [0, 2, 4]];
        // Point 3 is an empty slot dynamic topology left; the written points are 0, 1, 2, 4.
        let words = vec![0u32; pos.len() * 2];
        let bones = vec![Bone { name: "Root".into(), head: Vec3::ZERO, parent: None }];
        let smile = Target { name: "Smile".into(), delta: vec![Vec3::new(1.0, 0.0, 0.0), Vec3::ZERO, Vec3::new(0.0, 2.0, 0.0), Vec3::splat(7.0), Vec3::new(0.0, 0.0, 4.0)] };
        let mut bytes = Vec::new();
        write(&mut bytes, "Hero", &pos, &tris, &words, &bones, 0.001, std::slice::from_ref(&smile), &crate::io::Progress::default()).unwrap();
        let json = json_of(&bytes);
        assert_eq!(json["meshes"][0]["extras"]["targetNames"], json!(["Smile"]));
        assert_eq!(json["meshes"][0]["weights"], json!([0.0]));
        assert!(json["skins"][0]["joints"].is_array(), "the skin is still there");
        assert_eq!(json["meshes"][0]["primitives"][0]["attributes"]["JOINTS_0"], 2);
        let d = &targets_in(&bytes)[0];
        assert_eq!(d.len(), 4);
        assert_eq!(d, &[Vec3::new(0.001, 0.0, 0.0), Vec3::ZERO, Vec3::new(0.0, 0.002, 0.0), Vec3::new(0.0, 0.0, 0.004)]);
    }

    /// The generic export joins objects into one mesh and still keeps the layers of the one that has them.
    #[test]
    fn the_generic_glb_export_of_several_objects_keeps_their_layers() {
        let m = two_layers();
        let plain = SculptMesh::icosphere(2, 1.0);
        let mut scene = scene_of(&m);
        scene.more = vec![super::super::Scene { name: "head".into(), pos: plain.pos.clone(), tris: plain.tris.clone(), ..Default::default() }];
        let path = temp("joined.glb");
        crate::io::export(&path, &scene, &crate::io::Progress::default()).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(json_of(&bytes)["meshes"][0]["extras"]["targetNames"], json!(["Smile", "Blink"]));
        let read = targets_in(&bytes);
        assert_eq!(read[0].len(), m.pos.len() + plain.pos.len());
        assert_eq!(&read[0][..m.pos.len()], &Source::of_mesh(&m).unwrap().morphs().targets[0].delta[..]);
        assert!(read[0][m.pos.len()..].iter().all(|d| *d == Vec3::ZERO));
    }
}
