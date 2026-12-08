//! Opening and saving: Barro's own `.barro` project, and OBJ, STL and glTF in and out.
//!
//! Nothing here touches the window or the GPU, and nothing here runs on the UI thread: the app
//! takes a [`Scene`] (a copy of the mesh and what goes with it), hands it to a worker, and the
//! worker calls [`save`], [`export`] or [`open`]. Every file written goes through
//! [`atomic::write`], so a crash or a full disk never leaves half a file where your work was.
//!
//! A project is a 3D scene, with the reference pictures it was modelled from kept beside it (`refpics.rs`); no format here turns a flat picture into a model.

pub mod atomic;
pub mod baking;
pub mod barro;
pub mod deskthumb;
pub mod glb;
pub mod glbskin;
pub mod morph;
pub mod obj;
pub mod painted;
pub mod png;
pub mod print;
pub mod reply;
pub mod session;
pub mod snapshot;
pub mod stl;
pub mod weld;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{Context, Result, bail};
use glam::Vec3;
use serde::{Deserialize, Serialize};

/// How wide the picture saved with a project is, in pixels.
pub const THUMB_WIDTH: u32 = 256;

/// A mesh and what is saved beside it. Vertices are in the order the sculpt mesh holds them, so a
/// per-vertex layer lines up with `pos` by index.
#[derive(Clone, Default)]
pub struct Scene {
    /// What the model is called (the file name without its extension).
    pub name: String,
    pub pos: Vec<Vec3>,
    /// Shared with the mesh when saving, so the window never copies them.
    pub tris: Arc<Vec<[u32; 3]>>,
    /// Per-vertex layers (a mask, later paint): a name and one `f32` per vertex.
    pub layers: Vec<Layer>,
    /// The colour painted on each point (`colour.rs`), a word a point, or empty when nothing is painted.
    pub colour: Arc<Vec<u32>>,
    pub view: Option<View>,
    /// Brush and tool settings, as loose JSON so a new setting never breaks an old file.
    pub settings: serde_json::Value,
    /// Only in a recovery file: the project it is unsaved work on, if it was ever saved.
    pub origin: Option<String>,
    /// The subdivision levels the mesh belongs to (`multires.rs`), shared with the mesh.
    pub multires: Option<Arc<crate::multires::Multires>>,
    /// Which triangles are hidden (`hide.rs`): a bit each, or empty when none are. Shared with the mesh.
    pub hidden: Arc<Vec<u64>>,
    /// Which face set each triangle is in (`faceset.rs`), or empty when none are. Shared with the mesh.
    pub sets: Arc<Vec<u16>>,
    /// Which triangle is the other half of each one's quad (`retopo::Quads`), or empty when the model has no quads. Only while it is a pairing of `tris`.
    pub pairs: Arc<Vec<u32>>,
    /// How this object sits in the scene: whether it shows, is locked or ghosted, and where it is.
    pub props: Props,
    /// The objects after this one, each a scene of its own with no `more`; the project's camera, settings and `origin` are this one's.
    pub more: Vec<Scene>,
    /// Which object (0 is this one, then `more` in order) was in hand.
    pub active: usize,
    /// The panel's folders; the objects' `props.folder` count into this. Only the first object has them, as it has the camera.
    pub folders: Vec<FolderProps>,
    /// The skeleton to pose one object by (version 9), kept with the project as it has the folders: its joints, and which object it belongs to.
    pub skeleton: Option<crate::skeleton::Props>,
    /// A small PNG of the view as it was when this was saved (`png.rs`), kept in the file's `thmb` chunk for the recent-files list. Only a save from the window has one.
    pub thumb: Option<Arc<Vec<u8>>>,
    /// The reference pictures saved inside the project (`refpics.rs`): each one's number and its file's bytes as they came, in `rpic` chunks. Their settings are in `settings["refs"]`.
    pub pictures: Vec<(u32, Arc<Vec<u8>>)>,
    /// The maps and UVs of a model painted somewhere else (`skin.rs`), by this scene's triangles in the order they are in.
    pub painting: Option<crate::skin::Painting>,
    /// Lines drawn on the clay (`lines.rs`): guides for the quad retopology and seams for the bake export, by point number, each with where its points stood.
    pub lines: Arc<Vec<crate::lines::Line>>,
}

/// What an object keeps in the project besides its mesh. Solo is a way of looking, so it isn't kept.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Props {
    /// The first object's own name (the scene's `name` is the project's); empty in a project from before objects.
    pub name: String,
    pub visible: bool,
    pub locked: bool,
    pub ghost: bool,
    /// Its place in the scene (the columns of an affine transform), an identity until objects can be moved.
    pub transform: [f32; 12],
    /// The folder it sits in, as a place in the first object's `folders` (version 7).
    pub folder: Option<u32>,
}

/// A folder of the Objects panel as the project keeps it, in the order the panel lists them. Solo is a way of looking, so it isn't kept.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FolderProps {
    pub name: String,
    /// Whether its objects are listed under it.
    pub open: bool,
    pub visible: bool,
    pub locked: bool,
    /// Shown faint, with everything in it (version 11).
    pub ghost: bool,
    /// The folder it sits in, as a place in the same list (always an earlier one, since a folder is listed ahead of what's in it) (version 11).
    pub parent: Option<u32>,
}

impl Default for FolderProps {
    fn default() -> FolderProps {
        FolderProps { name: String::new(), open: true, visible: true, locked: false, ghost: false, parent: None }
    }
}

impl Default for Props {
    fn default() -> Props {
        Props { name: String::new(), visible: true, locked: false, ghost: false, transform: glam::Affine3A::IDENTITY.to_cols_array(), folder: None }
    }
}

impl Scene {
    /// The scene's objects as one mesh (a copy; this scene when it has only the one). Layers other than the first object's are left out.
    /// Whether this object or any after it has been moved, turned or scaled.
    pub fn any_placed(&self) -> bool {
        std::iter::once(self).chain(&self.more).any(|s| glam::Affine3A::from_cols_array(&s.props.transform) != glam::Affine3A::IDENTITY)
    }

    /// The same scene with every object's placement carried out on its points, so a file for another program shows each object where it stands.
    pub fn placed(&self) -> Scene {
        let bake = |s: &Scene| {
            let m = glam::Affine3A::from_cols_array(&s.props.transform);
            let pos = s.pos.iter().map(|&p| m.transform_point3(p)).collect();
            Scene { pos, props: Props { transform: glam::Affine3A::IDENTITY.to_cols_array(), ..s.props.clone() }, more: Vec::new(), ..s.clone() }
        };
        Scene { more: self.more.iter().map(bake).collect(), ..bake(self) }
    }

    pub fn joined(&self) -> std::borrow::Cow<'_, Scene> {
        if self.more.is_empty() {
            return std::borrow::Cow::Borrowed(self);
        }
        let mut pos = self.pos.clone();
        let mut tris: Vec<[u32; 3]> = (*self.tris).clone();
        // The colour, when any object has some: those with none are bare clay.
        let any_colour = !self.colour.is_empty() || self.more.iter().any(|s| !s.colour.is_empty());
        let mut colour: Vec<u32> = Vec::new();
        let mut add_colour = |s: &Scene, colour: &mut Vec<u32>| if any_colour {
            if s.colour.len() == s.pos.len() { colour.extend_from_slice(&s.colour) } else { colour.resize(colour.len() + s.pos.len(), crate::colour::BARE) }
        };
        add_colour(self, &mut colour);
        for s in &self.more {
            let base = pos.len() as u32;
            pos.extend_from_slice(&s.pos);
            tris.extend(s.tris.iter().map(|t| t.map(|v| v + base)));
            add_colour(s, &mut colour);
        }
        // The quads, when any object has some (each object's triangle numbers move on by those before it; one with none stands alone).
        let mut pairs: Vec<u32> = Vec::new();
        if std::iter::once(self).chain(&self.more).any(|s| !s.pairs.is_empty()) {
            for s in std::iter::once(self).chain(&self.more) {
                let base = pairs.len() as u32;
                if s.pairs.len() == s.tris.len() {
                    pairs.extend(s.pairs.iter().map(|&p| if p == crate::retopo::UNPAIRED { p } else { p + base }));
                } else {
                    pairs.resize(pairs.len() + s.tris.len(), crate::retopo::UNPAIRED);
                }
            }
        }
        std::borrow::Cow::Owned(Scene { name: self.name.clone(), pos, tris: Arc::new(tris), colour: Arc::new(colour), pairs: Arc::new(pairs), ..Scene::default() })
    }
}

#[derive(Clone)]
pub struct Layer {
    pub name: String,
    pub values: Vec<f32>,
}

/// The camera, as saved.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct View {
    pub target: [f32; 3],
    pub distance: f32,
    pub rot: [f32; 4],
    pub fov_y: f32,
    pub ortho: bool,
}

/// A whole-number share of a job's work done, for the line that says how far along it is.
#[derive(Clone, Default)]
pub struct Progress(Arc<AtomicU32>);

impl Progress {
    pub fn set(&self, fraction: f32) {
        self.0.store((fraction.clamp(0.0, 1.0) * 1000.0) as u32, Ordering::Relaxed);
    }

    pub fn get(&self) -> f32 {
        self.0.load(Ordering::Relaxed) as f32 / 1000.0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Barro,
    Obj,
    Stl,
    Gltf,
    /// Written for printers (`print.rs`); Barro doesn't open one.
    Threemf,
}

impl Format {
    pub fn from_path(path: &Path) -> Option<Format> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "barro" => Some(Format::Barro),
            "obj" => Some(Format::Obj),
            "stl" => Some(Format::Stl),
            "glb" | "gltf" => Some(Format::Gltf),
            "3mf" => Some(Format::Threemf),
            _ => None,
        }
    }
}

/// What came in, and what was tidied on the way (so the app can say so).
pub struct Opened {
    pub scene: Scene,
    pub format: Format,
    pub notes: Vec<String>,
    /// Blender's own number for each point of `scene`, when the file came from its add-on (`glb::NUMBER_ATTRIBUTE`): what lets a reply say which point is which.
    pub numbers: Option<Vec<u32>>,
    /// For a file from Blender's add-on with UVs or several materials but no pictures on them: the UVs by corner and the material of each triangle, in the order of
    /// `scene.tris`, as a painting with nothing on its materials (what a reply needs to give them back when the triangles change).
    pub layout: Option<crate::skin::Painting>,
    /// What each material slot of the file is called (from Blender's add-on only), so the reply can say which material a triangle has in Blender's own terms.
    pub material_names: Vec<String>,
}

/// Opens any file Barro reads. A `.barro` comes back as it was saved; the others are welded and
/// cleaned (see [`weld`]) and carry no camera or settings.
pub fn open(path: &Path, progress: &Progress) -> Result<Opened> {
    let Some(format) = Format::from_path(path) else {
        bail!("Barro opens .barro, .obj, .stl, .glb and .gltf files, and this isn't one of them");
    };
    if format == Format::Threemf {
        bail!("Barro writes 3MF files for printers but doesn't open them: open the .barro, or an OBJ, STL or glTF of the model");
    }
    let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Untitled".into());
    let mut notes = Vec::new();
    let mut numbers = None;
    let mut layout = None;
    let mut material_names = Vec::new();
    let mut colour: Vec<u32> = Vec::new();
    let mut morphs: Vec<(morph::Target, f32)> = Vec::new();
    let mut morphs_left = 0;
    let scene = match format {
        Format::Barro => barro::read(path, progress).with_context(|| format!("couldn't open {}", path.display()))?,
        Format::Obj | Format::Stl | Format::Gltf | Format::Threemf => {
            let (pos, tris, painting, numbered, laid): (_, _, _, _, (Option<crate::skin::Painting>, Vec<String>)) = match format {
                Format::Obj => obj::read(path, progress).map(|(p, t)| (p, t, None, false, (None, Vec::new())))?,
                Format::Stl => stl::read(path, progress).map(|(p, t)| (p, t, None, false, (None, Vec::new())))?,
                Format::Threemf => unreachable!(),
                _ => glb::read(path, progress).map(|g| { colour = g.colour; morphs = g.morphs; morphs_left = g.morphs_left; (g.pos, g.tris, g.painting, g.numbered, (g.layout, g.material_names)) })?,
            };
            progress.set(0.7);
            // The colour goes by the triangles' corners, which the weld keeps in order, so it follows the points it merges.
            let corner_colour: Vec<u32> = if colour.is_empty() { Vec::new() } else { tris.iter().flat_map(|t: &[u32; 3]| t.map(|i| colour[i as usize])).collect() };
            // The morph targets are by point, so they follow the weld by the triangles' corners as the colour does; the file's own triangles are kept for it.
            let old_tris: Vec<[u32; 3]> = if morphs.is_empty() { Vec::new() } else { tris.clone() };
            let (pos, tris, report, from) = if numbered {
                let (pos, tris, report, from, was) = weld::clean_numbered(pos, tris)?;
                numbers = Some(was);
                (pos, tris, report, from)
            } else {
                weld::clean_tracked(pos, tris)?
            };
            notes.extend(report.notes());
            // A painting's UVs are by corner, so they follow the triangles the weld kept.
            let follow = |p: crate::skin::Painting| if from.len() * 3 == p.uv.len() { p } else { p.reordered(&from) };
            let painting = painting.map(follow);
            // Only a model from Blender goes back to it, so only that one keeps its UVs and materials beside the clay.
            if numbered {
                layout = laid.0.map(follow);
                material_names = laid.1;
            }
            if let Some(p) = &painting {
                notes.push(format!("painted with {} {}, shown in the Painted look", p.source.materials.len(), if p.source.materials.len() == 1 { "material" } else { "materials" }));
            }
            let mut point_colour = Vec::new();
            if !corner_colour.is_empty() {
                point_colour = vec![crate::colour::BARE; pos.len()];
                for (t, &old) in tris.iter().zip(&from) {
                    for k in 0..3 {
                        point_colour[t[k] as usize] = corner_colour[old as usize * 3 + k];
                    }
                }
            }
            // Each target becomes a sculpt layer on the welded points (`morph.rs`), named as the file names it and as strong as its weight.
            let mut pos = pos;
            let mut layers = Vec::new();
            if !morphs.is_empty() {
                let found: Vec<(morph::Target, f32)> = morphs.into_iter().map(|(t, w)| (morph::Target { delta: morph::follow_weld(&t.delta, &old_tris, &tris, &from, pos.len()), ..t }, w)).collect();
                let made = morph::open(&mut pos, &tris, found);
                if made.kept > 0 {
                    notes.push(format!("{} morph {} came in as sculpt layers (turn them up in the Layers panel)", made.kept, if made.kept == 1 { "target" } else { "targets" }));
                }
                if made.left > 0 || morphs_left > 0 {
                    notes.push(format!("{} more morph targets were left out: a model holds {} layers at most", made.left + morphs_left, crate::sculptlayers::MAX_LAYERS));
                }
                layers = made.layers;
            }
            Scene { name, pos, tris: Arc::new(tris), layers, painting, colour: Arc::new(point_colour), ..Scene::default() }
        }
    };
    progress.set(1.0);
    Ok(Opened { scene, format, notes, numbers, layout, material_names })
}

/// Saves the project to a `.barro`, keeping the file it replaces as `name.barro~` when `backup`.
pub fn save(path: &Path, scene: &Scene, backup: bool, progress: &Progress) -> Result<()> {
    atomic::write(path, backup, |w| barro::write(w, scene, progress)).with_context(|| format!("couldn't save {}", path.display()))
}

/// Writes the mesh to an OBJ, STL or glTF (a `.glb`) file for another program.
pub fn export(path: &Path, scene: &Scene, progress: &Progress) -> Result<()> {
    let Some(format) = Format::from_path(path) else {
        bail!("Barro writes .obj, .stl, .3mf and .glb files, and this isn't one of them");
    };
    if format == Format::Threemf {
        return print::export(path, print::Kind::Threemf, scene, &print::Options::default(), progress);
    }
    // A file for another program has no placements to follow: each object goes out where it stands.
    let placed = (format != Format::Barro && scene.any_placed()).then(|| scene.placed());
    let scene = placed.as_ref().unwrap_or(scene);
    // The empty slots dynamic topology leaves aren't part of the model: a file for another program gets only the surface.
    let tidy = if format == Format::Barro || scene.multires.is_some() { None } else { crate::topo::compact(&scene.pos, &scene.tris, &scene.hidden, &scene.sets) }.map(|c| Scene {
        pos: c.pos,
        tris: c.tris,
        layers: scene.layers.iter().map(|l| Layer { name: l.name.clone(), values: crate::topo::compact_layer(&l.values, &c.from) }).collect(),
        hidden: Arc::new(c.hidden),
        sets: Arc::new(c.sets),
        // The triangles are new, so a pairing is of the old ones.
        pairs: Arc::default(),
        colour: Arc::new(crate::topo::compact_layer(&scene.colour, &c.from)),
        ..scene.clone()
    });
    let scene = tidy.as_ref().unwrap_or(scene);
    atomic::write(path, false, |w| match format {
        // OBJ keeps the objects apart; the others hold one mesh, so the objects are joined into it.
        Format::Obj => obj::write(w, scene, progress),
        Format::Stl => stl::write(w, &scene.joined(), progress),
        Format::Gltf => glb::write_with(w, &scene.joined(), morph::joined(scene).as_ref(), progress),
        Format::Barro | Format::Threemf => barro::write(w, scene, progress),
    })
    .with_context(|| format!("couldn't write {}", path.display()))
}

/// 1234567 as "1,234,567".
pub fn group_digits(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Smooth vertex normals, each triangle weighted by its area.
pub fn vertex_normals(pos: &[Vec3], tris: &[[u32; 3]]) -> Vec<Vec3> {
    let mut n = vec![Vec3::ZERO; pos.len()];
    for t in tris {
        let [a, b, c] = t.map(|i| pos[i as usize]);
        let face = (b - a).cross(c - a);
        for &i in t {
            n[i as usize] += face;
        }
    }
    for v in &mut n {
        *v = v.try_normalize().unwrap_or(Vec3::Y);
    }
    n
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A small closed mesh with some bumps, in the order the sculpt mesh would hold it.
    pub fn sample() -> Scene {
        let m = crate::mesh::SculptMesh::icosphere(3, 1.5);
        let pos: Vec<Vec3> = m.pos.iter().enumerate().map(|(i, p)| *p * (1.0 + 0.01 * (i % 7) as f32)).collect();
        let mask: Vec<f32> = (0..pos.len()).map(|i| (i % 5) as f32 / 4.0).collect();
        Scene {
            name: "ball".into(),
            pos,
            tris: m.tris.clone(),
            layers: vec![Layer { name: "mask".into(), values: mask }],
            view: Some(View { target: [0.5, 1.0, -2.0], distance: 7.0, rot: [0.0, 0.0, 0.0, 1.0], fov_y: 0.6, ortho: true }),
            settings: serde_json::json!({ "tool": "Clay", "radius": 80.0, "mirror": false }),
            origin: None,
            multires: None,
            hidden: Default::default(),
            sets: Default::default(),
            ..Scene::default()
        }
    }

    /// A file for another program has each object where it stands, and the project keeps its own placement and its own points.
    #[test]
    fn export_puts_each_object_where_it_stands() {
        let mut a = sample();
        let mut b = sample();
        b.props.transform = glam::Affine3A::from_scale_rotation_translation(Vec3::splat(2.0), glam::Quat::from_rotation_y(0.5), Vec3::new(1.0, 2.0, 3.0)).to_cols_array();
        a.more = vec![b.clone()];
        assert!(a.any_placed() && !sample().any_placed());
        let baked = a.placed();
        let m = glam::Affine3A::from_cols_array(&b.props.transform);
        assert_eq!(baked.pos, a.pos);
        assert!(baked.more[0].pos.iter().zip(&b.pos).all(|(g, p)| g.abs_diff_eq(m.transform_point3(*p), 1e-5)));
        assert!(!baked.any_placed());
        assert!(a.any_placed(), "the project's own scene is left as it was");
    }

    /// An imported model gets the same paging as the sphere: tight pages, normals, picking.
    #[test]
    fn an_imported_obj_is_paged_like_the_sphere() {
        let dir = temp_dir("open-obj");
        let path = dir.join("ball.obj");
        let m = crate::mesh::SculptMesh::icosphere(5, 1.5);
        let ball = Scene { name: "ball".into(), pos: m.pos.clone(), tris: m.tris.clone(), ..Scene::default() };
        let mut obj = Vec::new();
        obj::write(&mut obj, &ball, &Progress::default()).unwrap();
        std::fs::write(&path, obj).unwrap();
        let opened = open(&path, &Progress::default()).unwrap();
        assert_eq!((opened.format, opened.scene.name.as_str()), (Format::Obj, "ball"));
        let mesh = crate::mesh::SculptMesh::new(opened.scene.pos, (*opened.scene.tris).clone());
        assert_eq!(mesh.tris.len(), ball.tris.len());
        assert!(mesh.pages.len() > 1);
        for p in 0..mesh.pages.len() {
            for v in mesh.page_range(p) {
                assert!(mesh.pages[p].touches_sphere(mesh.pos[v], 0.0));
            }
        }
        let hit = mesh.raycast(Vec3::new(0.0, 0.0, 10.0), Vec3::NEG_Z).expect("a ray at the ball hits it");
        assert!(hit.0 > 8.0 && hit.0 < 8.6, "{hit:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A saved sculpt comes back with its vertices in the same places and order, so layers still line up.
    #[test]
    fn a_saved_mesh_keeps_its_vertex_order() {
        let dir = temp_dir("keep-order");
        let path = dir.join("a.barro");
        let scene = sample();
        save(&path, &scene, true, &Progress::default()).unwrap();
        save(&path, &scene, true, &Progress::default()).unwrap();
        assert!(atomic::backup_path(&path).exists(), "the previous save is kept");
        let opened = open(&path, &Progress::default()).unwrap();
        assert_eq!(opened.format, Format::Barro);
        let mesh = crate::mesh::SculptMesh::from_paged(opened.scene.pos, (*opened.scene.tris).clone());
        assert_eq!(mesh.pos, scene.pos);
        assert_eq!(opened.scene.layers[0].values, scene.layers[0].values);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    pub fn temp_dir(name: &str) -> std::path::PathBuf {
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("barro-test-{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
