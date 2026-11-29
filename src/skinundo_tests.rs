//! A painted model's painting rides in the undo of every step that builds the model again: one undo brings back the clay and the painting, exactly
//! as they were (see `history::MeshData::skin`).

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use glam::Vec3;

use crate::brush::Dirty;
use crate::history::{History, MeshData};
use crate::mesh::SculptMesh;
use crate::remesh::Ctl;
use crate::skin::{MaterialSpec, Painting, Skin, Source};

/// A picture that isn't flat, so a map that came back wrong would show.
fn gradient_png(side: u32) -> Vec<u8> {
    let mut px = Vec::new();
    for y in 0..side {
        for x in 0..side {
            px.extend([(x * 255 / side) as u8, (y * 255 / side) as u8, ((x ^ y) * 4) as u8, 255]);
        }
    }
    crate::io::png::encode(side, side, &px).unwrap()
}

/// An icosphere with a painting: UVs from where each corner sits, one material, a gradient for the base colour.
pub fn painted(level: u32) -> SculptMesh {
    painted_with(level, None)
}

/// The same with a normal map of one flat tilt (`[r, g, b]` as the map holds it) over the whole of it.
pub fn painted_with(level: u32, normal: Option<[u8; 3]>) -> SculptMesh {
    let mut m = SculptMesh::icosphere(level, 1.0);
    let uv: Vec<[f32; 2]> = m.tris.iter().flatten().map(|&v| {
        let p = m.pos[v as usize];
        [p.x * 0.5 + 0.5, p.y * 0.5 + 0.5]
    }).collect();
    let mut images = vec![Arc::new(gradient_png(32))];
    let mut spec = MaterialSpec { base: Some(0), ..Default::default() };
    if let Some(n) = normal {
        images.push(Arc::new(crate::io::png::encode(8, 8, &[n[0], n[1], n[2], 255].repeat(64)).unwrap()));
        spec.normal = Some(1);
    }
    let source = Source { materials: vec![spec], images };
    let painting = Painting { uv: Arc::new(uv), mat: Arc::new(Vec::new()), source: Arc::new(source) };
    m.skin = Some(Arc::new(Skin::build(&painting, m.tris.clone()).unwrap()));
    m
}

fn settle(h: &mut History, mesh: &mut SculptMesh, dirty: &mut Dirty) -> Option<SculptMesh> {
    let end = Instant::now() + Duration::from_secs(30);
    let mut built = None;
    loop {
        let u = h.update(mesh, dirty);
        dirty.finish(mesh);
        dirty.begin(mesh.pos.len());
        let done = h.idle() && !u.more;
        built = u.rebuilt.map(|b| b.mesh).or(built);
        if done {
            return built;
        }
        assert!(Instant::now() < end, "the history never settled");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The painting on `mesh` is the very one that was (same maps, same UVs) and is laid on the mesh's own triangles.
pub fn same_painting(mesh: &SculptMesh, was: &Skin) {
    let now = mesh.skin().expect("the painting came back");
    assert_eq!(now.id, was.id);
    assert!(Arc::ptr_eq(&now.maps, &was.maps), "the maps are the same ones, not copies");
    assert_eq!(*now.uv, *was.uv);
    assert_eq!(*now.tris, *was.tris);
    assert_eq!(now.maps[0], was.maps[0]);
    assert!(Arc::ptr_eq(&now.tris, &mesh.tris));
}

/// Does what a step of the window does (`adopt_mesh`): the old mesh with its painting is one side, `new` the other, and one undo brings the old one
/// back with its painting; a redo has the new one (without), and a second undo has the painting again.
pub fn undo_brings_the_painting_back(old: SculptMesh, new: SculptMesh) {
    let was = old.skin().expect("painted to begin with").clone();
    let (pos, tris) = (old.pos.clone(), old.tris.clone());
    let new_tris = new.tris.len();
    let mut h = History::new(1 << 30, || {});
    let before = MeshData::of(&old);
    assert!(before.skin.is_some());
    let mut mesh = new;
    let mut dirty = Dirty::default();
    dirty.begin(mesh.pos.len());
    h.push_topology(before, MeshData::of(&mesh));
    settle(&mut h, &mut mesh, &mut dirty);
    h.request(false);
    let back = settle(&mut h, &mut mesh, &mut dirty).expect("the mesh came back");
    assert_eq!(back.pos, pos);
    assert_eq!(*back.tris, *tris);
    same_painting(&back, &was);
    // Redo has the new mesh, and none of the painting (it was never laid on those triangles).
    mesh = back;
    h.request(true);
    let again = settle(&mut h, &mut mesh, &mut dirty).expect("the mesh went forward");
    assert_eq!(again.tris.len(), new_tris);
    assert!(again.skin().is_none() || again.skin().unwrap().id != was.id);
    mesh = again;
    h.request(false);
    let last = settle(&mut h, &mut mesh, &mut dirty).expect("and back again");
    same_painting(&last, &was);
}

fn quiet() -> (impl Fn(f32) + Sync, AtomicBool) {
    (|_: f32| {}, AtomicBool::new(false))
}

#[test]
fn undoing_a_remesh_brings_the_painting_back() {
    let old = painted(4);
    let (say, cancel) = quiet();
    let out = crate::remesh::remesh_with(&old.pos, &old.tris, &old.adj, 0.12, crate::remesh::Sign::Local, &Ctl { say: &say, cancel: &cancel }).unwrap_or_else(|_| panic!("the remesh stopped"));
    let new = MeshData { pos: out.pos, tris: Arc::new(out.tris), mask: Vec::new(), hidden: Arc::default(), sets: Arc::default(), multi: None, layers: None, skin: None }.into_mesh();
    undo_brings_the_painting_back(old, new);
}

#[test]
fn undoing_a_decimate_brings_the_painting_back() {
    use crate::decimate::{Options, Target};
    let old = painted(5);
    let (say, cancel) = quiet();
    let (pos, tris) = crate::decimate::decimate_copy(&old.pos, &old.tris, &Options { target: Target::Tris(900), ..Options::default() }, &Ctl { say: &say, cancel: &cancel }).unwrap_or_else(|_| panic!("the decimate stopped"));
    let new = SculptMesh::from_shared(pos, Arc::new(tris));
    assert!(new.tris.len() < old.tris.len() / 2);
    undo_brings_the_painting_back(old, new);
}

#[test]
fn undoing_a_level_step_brings_the_painting_back() {
    let old = painted(3);
    let (say, _) = quiet();
    let src = crate::multires::Source { pos: &old.pos, tris: &old.tris, adj: &old.adj, mask: &[], hidden: old.hide.bits(), sets: old.sets.ids(), multi: old.multi.as_ref() };
    let new = crate::multires::subdivide(&src, &say).unwrap();
    assert!(new.tris.len() > old.tris.len());
    undo_brings_the_painting_back(old, new);
}

/// What the window does when dynamic topology goes on or a stroke starts under it: the painting goes as a step of its own, and a stroke after it is
/// one more step on top.
#[test]
fn undoing_dynamic_topology_and_its_stroke_brings_the_painting_back() {
    use crate::brush::{Before, Dab, Stroke, Tool};
    let mut mesh = painted(4);
    let was = mesh.skin().unwrap().clone();
    let first = mesh.pos.clone();
    let mut h = History::new(1 << 30, || {});
    let mut dirty = Dirty::default();
    dirty.begin(mesh.pos.len());
    let before = MeshData::of(&mesh);
    mesh.skin = None;
    h.push_topology(before, MeshData::of(&mesh));
    settle(&mut h, &mut mesh, &mut dirty);
    // A stroke on the clay.
    let mut s = Stroke::begin(Tool::Draw, &mesh, Before::default());
    s.dab(&mut mesh, Dab { centre: Vec3::Z, radius: 0.4, strength: 1.0, invert: false }, &mut dirty);
    dirty.finish(&mut mesh);
    dirty.begin(mesh.pos.len());
    h.push(crate::brush::Step { verts: s.before.verts, pos: s.before.pos, mask: s.before.mask, ..Default::default() }, &mesh);
    assert!(mesh.pos != first);
    settle(&mut h, &mut mesh, &mut dirty);
    h.request(false);
    settle(&mut h, &mut mesh, &mut dirty);
    h.request(false);
    let back = settle(&mut h, &mut mesh, &mut dirty).expect("the mesh came back");
    assert_eq!(back.pos, first);
    same_painting(&back, &was);
}

/// A level step keeps the painting (`app/levels.rs`): one undo has the old level with its painting, a redo the new level with the carried one, and one more undo the first again.
#[test]
fn a_level_step_that_carries_the_painting_undoes_and_redoes_with_it() {
    let old = painted(3);
    let (say, _) = quiet();
    let src = crate::multires::Source { pos: &old.pos, tris: &old.tris, adj: &old.adj, mask: &[], hidden: old.hide.bits(), sets: old.sets.ids(), multi: old.multi.as_ref() };
    let mut new = crate::multires::subdivide(&src, &say).unwrap();
    let made = new.multi.as_ref().and_then(|m| m.levels[m.current].made.clone());
    new.skin = crate::skincarry::up(old.skin().unwrap(), made.as_deref().map(|v| v.as_slice()), &new.tris).map(Arc::new);
    let carried = new.skin().expect("the painting came up a level").clone();
    let was = old.skin().unwrap().clone();
    let mut h = History::new(1 << 30, || {});
    let mut mesh = new;
    let mut dirty = Dirty::default();
    dirty.begin(mesh.pos.len());
    h.push_topology(MeshData::of(&old), MeshData::of(&mesh));
    settle(&mut h, &mut mesh, &mut dirty);
    h.request(false);
    let back = settle(&mut h, &mut mesh, &mut dirty).expect("the lower level came back");
    same_painting(&back, &was);
    mesh = back;
    h.request(true);
    let again = settle(&mut h, &mut mesh, &mut dirty).expect("the upper level came forward");
    let now = again.skin().expect("the carried painting came forward too");
    assert_eq!(now.id, carried.id);
    assert_eq!(*now.uv, *carried.uv);
    assert!(Arc::ptr_eq(&now.maps, &was.maps), "the level above shares the level below's maps");
}

/// A split keeps the painting on both parts, and one undo has the whole model with its painting again.
#[test]
fn a_split_that_keeps_the_painting_gives_each_part_its_own_triangles_and_one_undo_has_the_whole() {
    let old = painted(3);
    let ids: Vec<u16> = (0..old.tris.len()).map(|t| (old.pos[old.tris[t][0] as usize].y > 0.0) as u16).collect();
    let (rest, cut) = crate::faceset::separate(&old.pos, &old.tris, &ids, 1).unwrap();
    let mut parts = [rest, cut].map(|s| SculptMesh::from_shared(s.pos.clone(), Arc::new(s.tris.clone())));
    let old_skin = old.skin().unwrap();
    let from = |t: usize| -> Vec<u32> { (0..old.tris.len() as u32).filter(|&i| (ids[i as usize] == 1) == (t == 1)).collect() };
    for (k, part) in parts.iter_mut().enumerate() {
        let (say, cancel) = quiet();
        crate::skincarry::keep_part(old_skin, &old.pos, &old.tris, &from(k), part, &mut None, &Ctl { say: &say, cancel: &cancel }).unwrap();
        let skin = part.skin().expect("each part is painted");
        assert_eq!(skin.uv.len(), part.tris.len() * 3);
        for (n, &f) in from(k).iter().enumerate().take(50) {
            assert_eq!(skin.uv[n * 3..n * 3 + 3], old_skin.uv[f as usize * 3..f as usize * 3 + 3]);
        }
    }
    let [rest, _piece] = parts;
    undo_brings_the_painting_back(old, rest);
}
