//! Open, save, export and recovery, on the window's side.
//!
//! Every job that touches the disk (reading a file, writing one, building the mesh from it) runs
//! on a worker thread, so the view keeps turning while a big model opens or saves. The window
//! only copies the mesh when a save starts (a few milliseconds even at five million triangles),
//! hands the copy over, and shows how far along the worker is.

use crate::theme::Menus as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use egui::{Context, RichText};
use glam::{Quat, Vec3};

use super::BarroApp;
use crate::keymap::Action;
use crate::brush::Tool;
use crate::io::session::{self, Edits, Recoverable};
use crate::io::snapshot::{ChannelCaches, PageCache, PageSnap};
use crate::io::{self, Format, Layer, Progress, Props, Scene, View};
use crate::objects::Objects;
use crate::mesh::SculptMesh;
use crate::theme::{self, pal};

/// What to do once the unsaved work is dealt with.
#[derive(Clone)]
pub enum After {
    NewSphere(u32),
    /// A new scene that is this shape, still open to its settings.
    NewShape(crate::primitives::Kind),
    Open,
    /// Open this file (from the recent list).
    OpenPath(PathBuf),
    Quit,
    /// Close, and start the new build that an update put in place.
    Restart,
}

enum Purpose {
    Open,
    SaveAs(Option<After>),
    Export(Format),
    /// Where the pair for baking goes (`bakeexport.rs`).
    Bake,
    Import,
}

enum Kind {
    Open { path: PathBuf, recovered: bool },
    Save { path: PathBuf, after: Option<After>, count: u64 },
    Export { path: PathBuf },
    /// The low and high for baking; the worker leaves a line about what it made for the toast.
    Bake { path: PathBuf, said: Arc<std::sync::Mutex<String>> },
    Import { path: PathBuf },
    Autosave { count: u64 },
    /// The sculpt written for Blender's add-on to bring back.
    SendBack { path: PathBuf },
}

/// A scene waiting for its points to be stitched together, which the worker does.
pub(super) struct Snapshot {
    pub(super) scene: Scene,
    pos: PageSnap<Vec3>,
    mask: Option<PageSnap<f32>>,
    /// The sculpt layers' channels, and what the file says about them (`sculptlayers::meta`).
    sculpt: Option<(serde_json::Value, Vec<PageSnap<f32>>)>,
    /// The objects after this one.
    more: Vec<Snapshot>,
}

impl Snapshot {
    pub(super) fn into_scene(self) -> Scene {
        let Snapshot { mut scene, pos, mask, sculpt, more } = self;
        scene.pos = pos.flatten();
        if let Some((meta, channels)) = sculpt {
            let flat: Vec<Vec<f32>> = channels.iter().map(|c| c.flatten()).collect();
            let all: Vec<&[f32]> = flat.iter().map(|c| c.as_slice()).collect();
            scene.layers.extend(crate::sculptlayers::files_of(&meta, &all, scene.pos.len()));
        }
        if let Some(m) = mask {
            scene.layers.push(Layer { name: crate::mask::LAYER.into(), values: m.flatten() });
        }
        scene.more = more.into_iter().map(Snapshot::into_scene).collect();
        scene
    }
}

/// One mesh as a worker will write it: its triangles shared, and only the pages of points (and mask) that moved since the last copy taken.
fn object_snapshot(mesh: &SculptMesh, pos_cache: &mut PageCache<Vec3>, mask_cache: &mut PageCache<f32>, mask_epoch: &mut u32, layer_cache: &mut ChannelCaches) -> Snapshot {
    let pos = pos_cache.snapshot(&mesh.pos);
    // The mask only has a layer once something is masked; a whole new mask starts its copy over.
    let mask = if mesh.mask.is_empty() {
        *mask_cache = PageCache::default();
        None
    } else {
        if *mask_epoch != mesh.mask.epoch() {
            *mask_cache = PageCache::default();
            *mask_epoch = mesh.mask.epoch();
        }
        Some(mask_cache.snapshot(mesh.mask.values()))
    };
    let scene = Scene {
        // Per-vertex layers (later paint too) are stitched in by the worker, in the mesh's vertex order, and so are the sculpt layers.
        tris: mesh.tris.clone(),
        multires: mesh.multi.clone(),
        hidden: mesh.hide.bits().clone(),
        sets: mesh.sets.ids().clone(),
        // The quads of a retopology, while the model still has the triangles it made them for.
        pairs: mesh.quad_pairing().cloned().unwrap_or_default(),
        // The colour is shared, not copied: the next paint after this copies it once (`colour.rs`).
        colour: mesh.colour.shared().clone(),
        // The painting of a model that came painted: shared, never copied (it doesn't change while you sculpt).
        painting: mesh.skin().map(|s| s.painting()),
        // Each line with where its points stand now, so a project and an export have them where they are drawn.
        lines: if mesh.lines.is_empty() { Arc::default() } else { Arc::new(crate::lines::refreshed(&mesh.lines, mesh)) },
        ..Scene::default()
    };
    // The sculpt layers go the same way as the points: pages that moved are copied, the rest shared, the worker stitches.
    let sculpt = crate::sculptlayers::meta(mesh).map(|m| (m, layer_cache.snapshot(&mesh.layers)));
    if sculpt.is_none() {
        *layer_cache = ChannelCaches::default();
    }
    Snapshot { scene, pos, mask, sculpt, more: Vec::new() }
}

/// An object of a file other than the one in hand, built on the worker and ready to be parked.
pub(super) struct Placed {
    pub(super) at: usize,
    pub(super) name: String,
    pub(super) props: Props,
    pub(super) mesh: SculptMesh,
    pub(super) pos_cache: PageCache<Vec3>,
}

/// A mesh read from a file, built on the worker so the window only has to swap it in.
pub(super) struct Loaded {
    pub(super) mesh: SculptMesh,
    /// The mesh's points in pages, ready for the first save to share.
    pub(super) pos_cache: PageCache<Vec3>,
    pub(super) name: String,
    pub(super) view: Option<View>,
    pub(super) settings: serde_json::Value,
    pub(super) origin: Option<String>,
    pub(super) format: Format,
    pub(super) notes: Vec<String>,
    /// The object in hand: its name, how it sits, and where it is in the scene's list.
    pub(super) object: String,
    pub(super) props: Props,
    pub(super) at: usize,
    /// Every other object of the file.
    pub(super) others: Vec<Placed>,
    /// The panel's folders (an object's `props.folder` counts into them).
    pub(super) folders: Vec<io::FolderProps>,
    /// The skeleton the project was saved with, and the object (by its place in the file) it belongs to.
    pub(super) skeleton: Option<crate::skeleton::Props>,
    /// The reference pictures of the project, read (see `refpics::open`): whether they are kept inside it, and each picture.
    pub(super) refs: (bool, Vec<crate::refpics::Opened>),
    /// Blender's number for each point of the mesh, when the file came from its add-on (`bridge.rs`).
    pub(super) numbers: Option<Vec<u32>>,
    /// The UVs and materials of a model from Blender that had no pictures on them, in the mesh's triangle order, and what its materials are called.
    pub(super) layout: Option<crate::skin::Painting>,
    pub(super) material_names: Vec<String>,
}

enum Output {
    Opened(Box<Loaded>),
    Wrote,
}

struct Job {
    kind: Kind,
    progress: Progress,
    rx: Receiver<Result<Output, String>>,
    started: Instant,
}

pub struct Files {
    /// The project's file, once it has one.
    path: Option<PathBuf>,
    name: String,
    pub edits: Edits,
    job: Option<Job>,
    picking: Option<(Purpose, Receiver<Option<PathBuf>>)>,
    /// This session's copy in the recovery folder, while there's unsaved work.
    recovery: Option<PathBuf>,
    /// Work a crashed Barro left behind, offered at the start.
    offer: Vec<Recoverable>,
    /// Unsaved work stands between you and this.
    ask: Option<After>,
    toast: Option<(String, Instant)>,
    pub(super) problem: Option<String>,
    /// The folder the last file dialog was in.
    pub(super) dir: Option<PathBuf>,
    title: String,
    quit: bool,
    quit_when_idle: bool,
    /// The points as of the last save, in pages, so the next one copies only what moved.
    pub pos_cache: PageCache<Vec3>,
    /// The same for the mask, and the mask's `epoch` it was copied at.
    pub mask_cache: PageCache<f32>,
    pub(super) mask_epoch: u32,
    /// The same for the sculpt layers' channels.
    pub layer_cache: ChannelCaches,
    /// Off for the bench, which closes itself and shouldn't write to your recovery folder (unless
    /// it's asked to bench autosave, and then it writes to a folder of its own).
    on: bool,
    /// Autosaves started this session, which the bench counts.
    pub saves: u32,
    /// The last ten files, for **File > Open recent**.
    pub(super) recent: super::recent::RecentUi,
    /// A save wants a picture of the view: the draw that comes next makes it, and the worker writing the project waits for it.
    pub(super) thumb_ask: Option<Sender<Option<(u32, u32, Vec<u8>)>>>,
    /// The picture has been asked of the card and is on its way back.
    pub(super) thumb_wait: Option<Sender<Option<(u32, u32, Vec<u8>)>>>,
    /// How wide the picture asked for is, in pixels, when it isn't the save file's small one (a recipe's `shot`).
    pub(super) thumb_width: Option<u32>,
}

impl Files {
    pub fn new(on: bool) -> Files {
        Files {
            path: None,
            name: "Untitled".into(),
            edits: Edits::new(),
            job: None,
            picking: None,
            recovery: None,
            offer: Vec::new(),
            ask: None,
            toast: None,
            problem: None,
            dir: None,
            title: String::new(),
            quit: false,
            quit_when_idle: false,
            pos_cache: PageCache::default(),
            mask_cache: PageCache::default(),
            mask_epoch: 0,
            layer_cache: ChannelCaches::default(),
            on,
            saves: 0,
            recent: super::recent::RecentUi::default(),
            thumb_ask: None,
            thumb_wait: None,
            thumb_width: None,
        }
    }

    /// The work changed (a stroke ended, an undo, a redo): a copy will be kept for recovery.
    pub fn changed(&mut self) {
        if self.on {
            self.edits.changed(Instant::now());
        }
    }

    /// A question or a problem is on screen, so other windows wait their turn.
    pub fn modal(&self) -> bool {
        self.ask.is_some() || !self.offer.is_empty() || self.problem.is_some()
    }

    fn busy(&self) -> bool {
        self.job.is_some() || self.picking.is_some()
    }

    /// Files work in this window (the bench turns them off), so a send from Blender can be opened.
    pub(super) fn on_for_blender(&self) -> bool {
        self.on
    }

    /// Nothing is being read, written or asked about, so a send from Blender can be opened now.
    pub(super) fn ready_for_blender(&self) -> bool {
        !self.busy() && self.ask.is_none()
    }

    /// The project's name and the folder its last dialog was in, for a picture's save dialog.
    pub(super) fn name_for_picture(&self) -> String {
        self.name.clone()
    }

    pub(super) fn dir_for_picture(&self) -> Option<PathBuf> {
        self.dir.clone().or_else(|| self.path.as_ref().and_then(|p| p.parent().map(Path::to_path_buf)))
    }

    /// Whether a file is being read, written or exported on a worker.
    pub fn working(&self) -> bool {
        self.job.is_some()
    }

    /// For the bench: no job in flight and nothing left for an autosave to catch up on, so the
    /// recovery file is the work as it stands.
    pub fn quiet(&self) -> bool {
        self.job.is_none() && self.edits.next_autosave(Instant::now(), true).is_none()
    }

    /// For the bench: this session's recovery file.
    pub fn recovery_file(&self) -> Option<&Path> {
        self.recovery.as_deref()
    }

    /// For the bench, which is done: the work and its recovery copy are let go, so closing doesn't ask.
    pub fn let_go(&mut self) {
        self.drop_recovery();
        self.edits.reset();
    }

    /// A new model is the work now: no file, no recovery copy, nothing unsaved.
    pub(super) fn untitled(&mut self) {
        self.drop_recovery();
        self.path = None;
        self.name = "Untitled".into();
        self.edits.reset();
    }

    fn drop_recovery(&mut self) {
        if let Some(p) = self.recovery.take() {
            let _ = std::fs::remove_file(p);
        }
    }

    pub(super) fn say(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now()));
    }
}

fn stem(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Untitled".into())
}

fn with_extension(path: PathBuf, ext: &str) -> PathBuf {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)) { path } else { path.with_extension(ext) }
}

fn short(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// A mesh from a scene's parts, as the sculpt mesh wants it (a project's points are already in page order).
fn mesh_of(format: Format, pos: Vec<Vec3>, tris: Arc<Vec<[u32; 3]>>, multires: Option<Arc<crate::multires::Multires>>, hidden: &Arc<Vec<u64>>, sets: &Arc<Vec<u16>>, layers: Vec<Layer>, colour: &Arc<Vec<u32>>, painting: Option<crate::skin::Painting>) -> (SculptMesh, Option<crate::skin::Painting>) {
    // A file other than a project has its points sorted into pages below, so its colours (a `.glb`'s) go through the same sort.
    let colour: Arc<Vec<u32>> = if colour.len() != pos.len() || format == Format::Barro { colour.clone() } else { Arc::new(crate::mesh::paged_order(&pos).iter().map(|&old| colour[old as usize]).collect()) };
    // Read fresh, so nothing else holds the triangles yet.
    let tris = Arc::try_unwrap(tris).unwrap_or_else(|shared| (*shared).clone());
    // A painting's UVs go by triangle, so they are put in the order the mesh sorts its triangles into.
    let (mut mesh, painting) = match (format == Format::Barro, painting) {
        (true, p) => (SculptMesh::from_paged(pos, tris), p),
        (false, Some(p)) => {
            let (mesh, from) = SculptMesh::new_tracked(pos, tris);
            (mesh, Some(p.reordered(&from)))
        }
        (false, None) => (SculptMesh::new(pos, tris), None),
    };
    mesh.multi = multires;
    if !hidden.is_empty() {
        mesh.hide.install((**hidden).clone(), &mesh.tris, &mesh.adj, mesh.pos.len());
    }
    if !sets.is_empty() {
        mesh.sets.install((**sets).clone(), &mesh.tris, &mesh.adj, mesh.pos.len());
    }
    crate::sculptlayers::import(&mut mesh, &layers);
    mesh.mask = crate::mask::Mask::from_layers(layers, mesh.pos.len());
    if colour.len() == mesh.pos.len() {
        mesh.colour.install_shared(colour);
    }
    (mesh, painting)
}

/// Gives a mesh back its quads (a project's `qpar`): only if they are a pairing of the triangles it ended up with (a file other than a project has none).
fn quads_on(mesh: &mut SculptMesh, pairs: &Arc<Vec<u32>>) {
    if !pairs.is_empty() {
        mesh.quads = crate::retopo::Quads::new(mesh.tris.clone(), pairs.clone());
    }
}

/// Lays a painting on a mesh (decoding its pictures, which is slow: this is on the worker). A painting that can't be laid is left off and says why.
fn paint_mesh(mesh: &mut SculptMesh, painting: Option<crate::skin::Painting>, name: &str, notes: &mut Vec<String>) {
    let Some(p) = painting else { return };
    match crate::skin::Skin::build(&p, mesh.tris.clone()) {
        Ok(skin) => mesh.skin = Some(Arc::new(skin)),
        Err(e) => notes.push(format!("{name}: its painting was left off ({e:#})")),
    }
}

/// Reads a file on a worker: every object in it, built into sculpt meshes, the one in hand set apart from the rest.
fn load(path: &Path, progress: &Progress) -> anyhow::Result<Loaded> {
    let io::Opened { mut scene, format, mut notes, numbers, layout, material_names } = io::open(path, progress)?;
    // A file saved before it was put in order (a recovery copy, an older save) of a model worked with dynamic topology: closed up and sorted now.
    if format == Format::Barro {
        crate::tidy::tidy_scene(&mut scene);
    }
    let refs = crate::refpics::open(&scene.settings, &scene.pictures, path.parent());
    let Scene { name, pos, tris, layers, colour, view, settings, origin, multires, hidden, sets, pairs, props, more, active, folders, skeleton, thumb: _, pictures: _, painting, lines } = scene;
    let first_name = if props.name.is_empty() { name.clone() } else { props.name.clone() };
    // The mesh sorts its points into pages; Blender's numbers are carried through the same sort.
    let numbers = numbers.filter(|n| n.len() == pos.len() && more.is_empty()).map(|n| super::blender::numbers_in_mesh_order(&pos, &n));
    // Every object's mask is applied here, on the worker, in its mesh's vertex order: the window only swaps meshes in.
    // A layout goes through the mesh's sort of its triangles as a painting does, so it is carried as one for that.
    let (mut mesh, painting) = mesh_of(format, pos, tris, multires, &hidden, &sets, layers, &colour, painting.or(layout));
    quads_on(&mut mesh, &pairs);
    // A project's points are already in page order, so the lines' numbers hold; a file of another kind has none.
    mesh.lines = lines;
    let layout = match painting {
        Some(p) if p.source.materials.is_empty() => Some(p),
        p => {
            paint_mesh(&mut mesh, p, &first_name, &mut notes);
            None
        }
    };
    let mut parts = vec![(first_name, props, mesh)];
    for s in more {
        let (mut mesh, painting) = mesh_of(format, s.pos, s.tris, s.multires, &s.hidden, &s.sets, s.layers, &s.colour, s.painting);
        quads_on(&mut mesh, &s.pairs);
        paint_mesh(&mut mesh, painting, &s.name, &mut notes);
        mesh.lines = s.lines;
        parts.push((s.name, s.props, mesh));
    }
    let at = active.min(parts.len() - 1);
    let mut others = Vec::new();
    let mut mine = None;
    for (k, (object, props, mesh)) in parts.into_iter().enumerate() {
        if k == at {
            mine = Some((object, props, mesh));
        } else {
            let pos_cache = PageCache::build(&mesh.pos);
            others.push(Placed { at: k, name: object, props, mesh, pos_cache });
        }
    }
    let (object, props, mesh) = mine.expect("one of the objects is the one in hand");
    let pos_cache = PageCache::build(&mesh.pos);
    Ok(Loaded { mesh, pos_cache, name, view, settings, origin, format, notes, object, props, at, others, folders, skeleton, refs, numbers, layout, material_names })
}

impl BarroApp {
    /// Called once the window exists: offers back crashed work, and opens a file given on the command line.
    pub fn files_start(&mut self, ctx: &Context) {
        if !self.files.on {
            return;
        }
        session::sweep();
        self.files.recent = super::recent::RecentUi::new();
        self.files.offer = session::recoverable();
        if let Some(arg) = std::env::args_os().nth(1).map(PathBuf::from).filter(|p| p.is_file()) {
            // Said on the command line, so it's what you want; the offer waits behind it.
            self.start_open(ctx, arg, false);
        }
    }

    /// The scene as it stands, for a worker to write. The triangles are shared and only the pages
    /// of points that moved since the last one are copied, so this costs the window next to nothing
    /// (the worker stitches the points into one list; see `io::snapshot`).
    pub(super) fn snapshot(&mut self) -> Snapshot {
        self.snapshot_of(|_, _| true)
    }

    /// Only the objects `wanted` says yes to, in the scene's order (the first of them carries the camera and the settings).
    /// With none wanted, the active one.
    pub(super) fn snapshot_of(&mut self, wanted: impl Fn(&Objects, usize) -> bool) -> Snapshot {
        // The active object's place is kept in the window while it's in hand.
        self.objs.current_mut().transform = self.object;
        // An undo or a topology step may have moved points earlier in this frame than the list of changed pages is made: the active object's copy
        // hears of them now, so the file is the model as it stands.
        let f = &mut self.files;
        crate::io::snapshot::note_moved(&mut f.pos_cache, &mut f.mask_cache, &mut f.layer_cache, &self.mesh.layers, &self.dirty.pending_pages(), self.dirty.layer_rows);
        let mut order: Vec<usize> = (0..self.objs.len()).filter(|&i| wanted(&self.objs, i)).collect();
        if order.is_empty() {
            order.push(self.objs.active);
        }
        let mut parts: Vec<Snapshot> = Vec::new();
        for &i in &order {
            let mut part = if i == self.objs.active {
                let f = &mut self.files;
                object_snapshot(&self.mesh, &mut f.pos_cache, &mut f.mask_cache, &mut f.mask_epoch, &mut f.layer_cache)
            } else {
                let slot = self.objs.list[i].parked.as_mut().expect("an object that isn't active is parked");
                object_snapshot(&slot.mesh, &mut slot.pos_cache, &mut slot.mask_cache, &mut slot.mask_epoch, &mut slot.layer_cache)
            };
            let o = &self.objs.list[i];
            part.scene.name = o.name.clone();
            part.scene.props = Props { name: String::new(), visible: o.visible, locked: o.locked, ghost: o.ghost, transform: o.transform.to_cols_array(), folder: self.objs.folder_place(i) };
            parts.push(part);
        }
        let mut first = parts.remove(0);
        // The first object's own name is kept in its props, because its `name` is the project's.
        first.scene.props.name = std::mem::replace(&mut first.scene.name, self.files.name.clone());
        let c = &self.cam;
        first.scene.view = Some(View { target: c.target.to_array(), distance: c.distance, rot: c.rot.to_array(), fov_y: c.fov_y, ortho: c.ortho });
        first.scene.settings = serde_json::json!({
            "tool": self.tool.name(),
            "radius": self.radius,
            "world_size": self.world_size,
            "strengths": Tool::ALL.iter().map(|t| (t.name().to_string(), serde_json::json!(self.strengths[*t as usize]))).collect::<serde_json::Map<_, _>>(),
            "symmetry": self.sym.to_json(),
            "auto": serde_json::json!({ "backface": self.auto.backface, "curve": self.auto.curve_name() }),
            "views": self.camui.views.to_json(),
            "print": self.print.to_json(),
            "refs": self.refs.book.to_json(),
        });
        first.scene.pictures = self.refs.book.blobs();
        first.scene.origin = self.files.path.as_ref().map(|p| p.to_string_lossy().into_owned());
        first.scene.folders = self.objs.folder_props();
        first.scene.skeleton = self.skeleton_props(&order);
        first.scene.active = order.iter().position(|&i| i == self.objs.active).unwrap_or(0);
        first.more = parts;
        first
    }

    /// Only the active object, which is what a worker that rebuilds the mesh (levels, remesh, a split) starts from.
    pub(super) fn snapshot_active(&mut self) -> Snapshot {
        self.snapshot_of(|o, i| i == o.active)
    }

    fn apply_loaded(&mut self, mut l: Loaded, path: Option<PathBuf>, recovered: bool) {
        self.level = 0;
        self.install_mesh(l.mesh, l.pos_cache, true, true);
        self.levels.cancel();
        self.prims.cancel();
        self.history.clear();
        self.sets.reset();
        self.pending = None;
        self.assemble_scene(l.object.clone(), &l.props, l.at, std::mem::take(&mut l.others), &l.folders);
        self.skeleton_loaded(l.skeleton.take());
        // The project's reference pictures replace the last project's, already read on the worker.
        self.refs_clear();
        let (inside, opened) = std::mem::take(&mut l.refs);
        self.refs.book.install(inside, opened);
        self.refs.panel.folded = self.refs.book.is_empty();
        let b = self.scene_bounds();
        match &l.view {
            Some(v) => {
                self.cam.target = Vec3::from_array(v.target);
                self.cam.distance = v.distance.max(1e-4);
                self.cam.rot = Quat::from_array(v.rot).normalize();
                self.cam.fov_y = v.fov_y.clamp(0.05, 2.5);
                self.cam.ortho = v.ortho;
            }
            None => self.cam.frame(b.centre(), b.radius()),
        }
        let s = &l.settings;
        if let Some(t) = s["tool"].as_str().and_then(|n| Tool::ALL.into_iter().find(|t| t.name() == n)) {
            self.tool = t;
        }
        // The size is in points or in units by how it was saved; a file from before the switch is on the screen.
        self.print.load(s);
        self.world_size = s["world_size"].as_bool().unwrap_or(false);
        if let Some(r) = s["radius"].as_f64() {
            let (lo, hi) = crate::sizemode::range(self.world_size, b.radius());
            self.radius = (r as f32).clamp(lo, hi);
        } else if self.world_size {
            self.radius = b.radius() * 0.12;
        }
        for t in Tool::ALL {
            if let Some(v) = s["strengths"][t.name()].as_f64() {
                self.strengths[t as usize] = (v as f32).clamp(0.0, 1.0);
            }
        }
        if let Some(sym) = crate::symmetry::Symmetry::from_saved(s) {
            self.sym = sym;
        }
        // A project without saved views has none; the ones typed for the last project don't carry over.
        self.camui.views = crate::camviews::SavedViews::from_json(&s["views"]);
        self.camui.aim = None;
        self.cam.cancel_snap();
        if let Some(a) = crate::automask::Auto::from_saved(&s["auto"]) {
            self.auto = a;
        }
        let f = &mut self.files;
        f.drop_recovery();
        f.name = l.name;
        f.path = path;
        f.edits.reset();
        if recovered {
            // Work back from a crash is unsaved work until you save it.
            f.changed();
        }
    }

    fn start_job(&mut self, ctx: &Context, kind: Kind, work: impl FnOnce(&Progress) -> anyhow::Result<Output> + Send + 'static) {
        let progress = Progress::default();
        let (tx, rx) = channel();
        let (p, ctx2) = (progress.clone(), ctx.clone());
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&p)));
            let done = match done {
                Ok(Ok(o)) => Ok(o),
                Ok(Err(e)) => Err(format!("{e:#}")),
                Err(_) => Err("something went wrong inside Barro while doing this; the work in the window is untouched".to_string()),
            };
            let _ = tx.send(done);
            ctx2.request_repaint();
        });
        self.files.job = Some(Job { kind, progress, rx, started: Instant::now() });
    }

    pub(super) fn start_open(&mut self, ctx: &Context, path: PathBuf, recovered: bool) {
        let p = path.clone();
        self.start_job(ctx, Kind::Open { path, recovered }, move |progress| Ok(Output::Opened(Box::new(load(&p, progress)?))));
    }

    /// Reads a model and adds it to the scene as a new object (or objects, from a project of several).
    pub(super) fn start_import(&mut self, ctx: &Context, path: PathBuf) {
        let p = path.clone();
        self.start_job(ctx, Kind::Import { path }, move |progress| Ok(Output::Opened(Box::new(load(&p, progress)?))));
    }

    pub(super) fn start_save(&mut self, ctx: &Context, path: PathBuf, after: Option<After>) {
        // A big undo going in over a few frames leaves the model half way; a copy taken now would keep it so.
        if self.history.busy() {
            self.files.say("Wait a moment: the undo is still going in");
            return;
        }
        let t = Instant::now();
        let mut snap = self.snapshot();
        snap.scene.name = stem(&path);
        log::info!("took the mesh for saving in {:.2} ms", t.elapsed().as_secs_f32() * 1000.0);
        let count = self.files.edits.count();
        let p = path.clone();
        // The next draw makes a small picture of the view as it is now (nothing waits for the card); the worker joins the points
        // meanwhile, and takes the picture when it has them. With no window to draw it, or none within a few seconds, the project is
        // saved without one.
        let (tx, rx) = channel();
        let drawing = self.renderer.is_some();
        if drawing {
            self.files.thumb_ask = Some(tx);
            ctx.request_repaint();
        }
        self.start_job(ctx, Kind::Save { path, after, count }, move |progress| {
            // A model worked with dynamic topology goes to the file with its empty slots closed up and its pages tight again (here, on the worker, not in the window).
            let mut scene = snap.into_scene();
            crate::tidy::tidy_scene(&mut scene);
            let picture = if drawing { rx.recv_timeout(Duration::from_secs(5)).ok().flatten() } else { None };
            if let Some((w, h, px)) = &picture {
                scene.thumb = io::png::encode(*w, *h, px).ok().map(Arc::new);
            }
            io::save(&p, &scene, true, progress)?;
            // The same picture for the file manager, now that the file it belongs to is there.
            if let Some((w, h, px)) = picture {
                io::deskthumb::file(&p, w, h, &px);
            }
            Ok(Output::Wrote)
        });
    }

    fn start_export(&mut self, ctx: &Context, path: PathBuf) {
        if self.history.busy() {
            self.files.say("Wait a moment: the undo is still going in");
            return;
        }
        // What's showing goes out (or only what's soloed); an OBJ keeps the objects apart, the others hold the one mesh they're joined into.
        let order: Vec<usize> = (0..self.objs.len()).filter(|&i| self.objs.exported(i)).collect();
        let order = if order.is_empty() { vec![self.objs.active] } else { order };
        // Plates (see `printplate.rs`): one file for each, if the Plate panel asked for it.
        let plates = self.plate_groups(&order);
        let mut snap = self.snapshot_of(|o, i| o.exported(i));
        if !snap.more.is_empty() {
            snap.scene.name = snap.scene.props.name.clone();
        }
        let p = path.clone();
        // Every format but .barro takes what the export dialog asked (size, up, hidden, thinning).
        let print = match Format::from_path(&path) {
            Some(Format::Stl | Format::Obj | Format::Threemf | Format::Gltf) => self.export_choices(),
            _ => None,
        };
        self.start_job(ctx, Kind::Export { path }, move |progress| {
            match (print, plates) {
                (Some((kind, opts)), Some((groups, shift))) => {
                    io::print::export_plates(&p, kind, &snap.into_scene(), &groups, &shift, &opts, progress)?;
                }
                (Some((kind, opts)), None) => io::print::export(&p, kind, &snap.into_scene(), &opts, progress)?,
                (None, _) => io::export(&p, &snap.into_scene(), progress)?,
            }
            Ok(Output::Wrote)
        });
    }

    /// The low and high for baking (`baking.rs`) from what the dialog chose, written beside `path` as `name_low.glb` and `name_high.glb`.
    pub(super) fn start_bake(&mut self, ctx: &Context, path: PathBuf) {
        let Some(ask) = self.print.bake.take() else { return };
        if self.history.busy() {
            self.files.say("Wait a moment: the undo is still going in");
            return;
        }
        let opts = ask.options(self.print.unit);
        let snap = self.snapshot_of(|o, i| o.exported(i));
        let said = Arc::new(std::sync::Mutex::new(String::new()));
        let (p, line) = (path.clone(), said.clone());
        self.start_job(ctx, Kind::Bake { path, said }, move |progress| {
            let (low, high, built) = crate::baking::export(&p, &snap.into_scene(), &opts, progress)?;
            let mut text = format!("Exported {} and {} ({} parts, {} charts, {:.0}% of the map, texels {:.1} times too coarse or fine at worst, {:.1} on average)", short(&low), short(&high), built.parts.len(), built.charts, built.coverage * 100.0, built.worst_stretch, built.mean_stretch);
            for note in &built.notes {
                log::warn!("export for baking: {note}");
            }
            if let Some(first) = built.notes.first() {
                text.push_str(&format!("; {first}"));
            }
            if let Ok(mut l) = line.lock() {
                *l = text;
            }
            Ok(Output::Wrote)
        });
    }

    /// Writes the sculpt for Blender's add-on: `numbers` and `sent` are what the model was when Blender sent it (see `blender.rs`).
    pub(super) fn start_send_back(&mut self, ctx: &Context, path: PathBuf, numbers: Option<Vec<u32>>, sent: Arc<Vec<[u32; 3]>>, layout: Option<Arc<io::reply::Sent>>) {
        if self.history.busy() {
            self.files.say("Wait a moment: the undo is still going in");
            return;
        }
        let snap = self.snapshot_of(|o, i| o.exported(i));
        let p = path.clone();
        self.start_job(ctx, Kind::SendBack { path }, move |progress| {
            let (scene, numbers) = io::reply::prepare(snap.into_scene(), numbers.as_deref(), &sent);
            let laid = io::reply::layout_for(&scene, numbers.as_deref(), layout.as_deref());
            io::atomic::write(&p, false, |w| io::reply::write(w, &scene, numbers.as_deref(), laid.as_ref(), progress)).map_err(|e| e.context(format!("couldn't write {}", p.display())))?;
            Ok(Output::Wrote)
        });
    }

    fn start_autosave(&mut self, ctx: &Context) {
        if self.history.busy() {
            return;
        }
        let Some(path) = self.files.recovery.clone().or_else(|| session::new_recovery_path(&self.files.name)) else { return };
        self.files.recovery = Some(path.clone());
        self.files.saves += 1;
        let t = Instant::now();
        let snap = self.snapshot();
        log::info!("took the mesh for the recovery file in {:.2} ms", t.elapsed().as_secs_f32() * 1000.0);
        let count = self.files.edits.count();
        self.start_job(ctx, Kind::Autosave { count }, move |progress| {
            io::save(&path, &snap.into_scene(), false, progress)?;
            Ok(Output::Wrote)
        });
    }

    pub(super) fn import_pick(&mut self, ctx: &Context) {
        if !self.files.busy() {
            self.pick(ctx, Purpose::Import);
        }
    }

    fn pick(&mut self, ctx: &Context, purpose: Purpose) {
        let (tx, rx) = channel();
        let ctx2 = ctx.clone();
        let dir = self.files.dir.clone();
        let name = self.files.name.clone();
        let (open, save_as) = (matches!(purpose, Purpose::Open | Purpose::Import), matches!(purpose, Purpose::SaveAs(_)));
        let import = matches!(purpose, Purpose::Import);
        let export = if let Purpose::Export(f) = &purpose { Some(*f) } else { None };
        let bake = matches!(purpose, Purpose::Bake);
        std::thread::spawn(move || {
            let mut d = crate::dialog::file();
            if let Some(dir) = dir {
                d = d.set_directory(dir);
            }
            let picked = if open {
                d.set_title(if import { "Add a model to the scene" } else { "Open" }).add_filter("Barro projects and 3D models", &["barro", "obj", "stl", "glb", "gltf"]).add_filter("Barro project", &["barro"]).add_filter("OBJ", &["obj"]).add_filter("STL", &["stl"]).add_filter("glTF", &["glb", "gltf"]).pick_file()
            } else if save_as {
                d.set_title("Save as").add_filter("Barro project", &["barro"]).set_file_name(format!("{name}.barro")).save_file().map(|p| with_extension(p, "barro"))
            } else if bake {
                d.set_title("Export the low and high for baking").add_filter("glTF", &["glb"]).set_file_name(format!("{name}.glb")).save_file().map(|p| with_extension(p, "glb"))
            } else {
                let (title, label, ext) = match export {
                    Some(Format::Obj) => ("Export as OBJ", "OBJ", "obj"),
                    Some(Format::Stl) => ("Export as STL", "STL", "stl"),
                    Some(Format::Threemf) => ("Export as 3MF", "3MF", "3mf"),
                    _ => ("Export as glTF", "glTF", "glb"),
                };
                d.set_title(title).add_filter(label, &[ext]).set_file_name(format!("{name}.{ext}")).save_file().map(|p| with_extension(p, ext))
            };
            let _ = tx.send(picked);
            ctx2.request_repaint();
        });
        self.files.picking = Some((purpose, rx));
    }

    /// Opens the file dialog for an export whose options are already chosen (the export dialog's button).
    pub(super) fn pick_export(&mut self, ctx: &Context, f: Format) {
        self.pick(ctx, Purpose::Export(f));
    }

    /// Opens the file dialog for the pair for baking, whose options are already chosen (`bakeexport.rs`).
    pub(super) fn pick_bake(&mut self, ctx: &Context) {
        self.pick(ctx, Purpose::Bake);
    }

    /// Whether a file dialog is open.
    pub(super) fn picking_a_file(&self) -> bool {
        self.files.picking.is_some()
    }

    /// Does what was asked, now that nothing unsaved is in the way.
    fn proceed(&mut self, ctx: &Context, what: After) {
        match what {
            // Made on a worker; the file's own state is put back to Untitled when the shape arrives (`prim_arrived`).
            After::NewSphere(level) => self.prim_new_sphere(ctx, level),
            After::NewShape(kind) => self.prim_new_scene(ctx, kind),
            After::Open => self.pick(ctx, Purpose::Open),
            After::OpenPath(path) => self.start_open(ctx, path, false),
            After::Restart => {
                if self.update_restart() {
                    self.files.drop_recovery();
                    self.files.quit = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            After::Quit => {
                self.files.drop_recovery();
                self.files.quit = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    /// Asks first if closing over this would lose work.
    pub fn replace_with(&mut self, ctx: &Context, what: After) {
        if !self.files.on {
            match what {
                After::NewSphere(level) => self.new_sphere(level, true),
                After::NewShape(kind) => self.prim_new_scene(ctx, kind),
                _ => {}
            }
            return;
        }
        if self.files.edits.unsaved() {
            self.files.ask = Some(what);
        } else {
            self.proceed(ctx, what);
        }
    }

    fn save(&mut self, ctx: &Context, after: Option<After>) {
        match self.files.path.clone() {
            Some(p) => self.start_save(ctx, p, after),
            None => self.pick(ctx, Purpose::SaveAs(after)),
        }
    }

    fn poll_files(&mut self, ctx: &Context) {
        if let Some((_, rx)) = &self.files.picking {
            if let Ok(picked) = rx.try_recv() {
                let (purpose, _) = self.files.picking.take().unwrap();
                // Backing out of a dialog leaves things as they were.
                if let Some(path) = picked {
                    self.files.dir = path.parent().map(Path::to_path_buf);
                    match purpose {
                        Purpose::Open => self.start_open(ctx, path, false),
                        Purpose::SaveAs(after) => self.start_save(ctx, path, after),
                        Purpose::Export(_) => self.start_export(ctx, path),
                        Purpose::Bake => self.start_bake(ctx, path),
                        Purpose::Import => self.start_import(ctx, path),
                    }
                }
            }
        }
        let Some(job) = &self.files.job else { return };
        let Ok(done) = job.rx.try_recv() else {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        };
        let Job { kind, started, .. } = self.files.job.take().unwrap();
        let took = started.elapsed().as_secs_f32();
        match (kind, done) {
            (Kind::Open { path, recovered }, Ok(Output::Opened(mut l))) => {
                let notes = std::mem::take(&mut l.notes);
                let tris = l.mesh.tris.len() + l.others.iter().map(|p| p.mesh.tris.len()).sum::<usize>();
                let project = if recovered {
                    // The project it was work on, if that was ever saved and its folder is still there.
                    l.origin.as_deref().map(PathBuf::from).filter(|p| p.parent().is_some_and(|d| d.is_dir()))
                } else {
                    l.name = stem(&path);
                    (l.format == Format::Barro).then(|| path.clone())
                };
                // A model that came painted opens in the look that shows its painting.
                let painted = l.mesh.skin.is_some() || l.others.iter().any(|p| p.mesh.skin.is_some());
                let numbers = l.numbers.take();
                let layout = (l.layout.take(), std::mem::take(&mut l.material_names));
                self.apply_loaded(*l, project, recovered);
                self.blender_opened(&path, numbers, layout);
                if painted {
                    self.view.look = crate::view::Look::Painted;
                }
                if !recovered {
                    self.files.recent.list.add(&path, crate::update::now_secs());
                }
                // A recovery file stays this session's copy, so the next autosave updates it.
                self.files.recovery = recovered.then(|| path.clone());
                let mut text = if recovered { format!("Got back {}: {} triangles", self.files.name, io::group_digits(tris)) } else { format!("Opened {}: {} triangles in {took:.1} s", short(&path), io::group_digits(tris)) };
                if !notes.is_empty() {
                    text.push_str(&format!(" ({})", notes.join(", ")));
                }
                self.files.say(text);
            }
            (Kind::Import { path }, Ok(Output::Opened(mut l))) => {
                let notes = std::mem::take(&mut l.notes);
                let tris = l.mesh.tris.len() + l.others.iter().map(|p| p.mesh.tris.len()).sum::<usize>();
                let painted = l.mesh.skin.is_some() || l.others.iter().any(|p| p.mesh.skin.is_some());
                let n = self.import_loaded(*l);
                if painted {
                    self.view.look = crate::view::Look::Painted;
                }
                let mut text = format!("Added {}{}: {} triangles in {took:.1} s", short(&path), if n > 1 { format!(" ({n} objects)") } else { String::new() }, io::group_digits(tris));
                if !notes.is_empty() {
                    text.push_str(&format!(" ({})", notes.join(", ")));
                }
                self.files.say(text);
            }
            (Kind::Import { path }, Err(e)) => self.files.problem = Some(format!("Couldn't add {}: {e}", short(&path))),
            (Kind::Save { path, after, count }, Ok(_)) => {
                self.files.edits.mark_saved(count);
                self.files.name = stem(&path);
                self.files.path = Some(path.clone());
                self.files.recent.list.add(&path, crate::update::now_secs());
                self.files.dir = path.parent().map(Path::to_path_buf);
                if !self.files.edits.unsaved() {
                    self.files.drop_recovery();
                }
                self.files.say(format!("Saved {} in {took:.1} s", short(&path)));
                if let Some(a) = after {
                    self.proceed(ctx, a);
                } else if self.files.quit_when_idle {
                    self.files.quit_when_idle = false;
                    self.replace_with(ctx, After::Quit);
                }
            }
            (Kind::Export { path }, Ok(_)) => {
                self.files.say(format!("Exported {} in {took:.1} s", short(&path)));
            }
            (Kind::Bake { said, .. }, Ok(_)) => {
                let line = said.lock().map(|s| s.clone()).unwrap_or_default();
                self.files.say(format!("{line} in {took:.1} s"));
            }
            (Kind::Bake { path, .. }, Err(e)) => self.files.problem = Some(format!("Couldn't export the pair for baking from {}: {e}", short(&path))),
            (Kind::SendBack { .. }, Ok(_)) => self.files.say(format!("Sent back to Blender in {took:.1} s: press Bring back from Barro there")),
            (Kind::SendBack { .. }, Err(e)) => self.files.problem = Some(format!("Couldn't send back to Blender: {e}")),
            (Kind::Autosave { count }, Ok(_)) => {
                self.files.edits.mark_recovered(count, Instant::now());
                if self.files.quit_when_idle {
                    self.files.quit_when_idle = false;
                    self.replace_with(ctx, After::Quit);
                }
            }
            (Kind::Autosave { .. }, Err(e)) => {
                log::warn!("couldn't keep a recovery copy: {e}");
                self.files.edits.postpone(Instant::now());
                self.files.say(format!("Couldn't keep a recovery copy: {e}"));
            }
            (Kind::Open { path, .. }, Err(e)) => self.files.problem = Some(format!("Couldn't open {}: {e}", short(&path))),
            (Kind::Save { path, .. }, Err(e)) => {
                self.files.quit_when_idle = false;
                self.files.problem = Some(format!("Couldn't save {}: {e}\n\nYour work is still open here and nothing was lost. Try saving somewhere else with Save as.", short(&path)));
            }
            (Kind::Export { path }, Err(e)) => self.files.problem = Some(format!("Couldn't export {}: {e}", short(&path))),
            (_, Ok(_)) => {}
        }
        ctx.request_repaint();
    }

    /// Called every frame from `ui`: shortcuts, finished jobs, autosave, the window title, the close button and the little windows.
    pub fn files_frame(&mut self, ctx: &Context) {
        if !self.files.on {
            return;
        }
        self.poll_files(ctx);

        if !ctx.egui_wants_keyboard_input() && !crate::modal::is_open(ctx) && self.files.ask.is_none() && self.files.offer.is_empty() {
            let (save_as, open, save) = (self.keys.fired(ctx, Action::SaveAs), self.keys.fired(ctx, Action::Open), self.keys.fired(ctx, Action::Save));
            if !self.files.busy() {
                if open {
                    self.replace_with(ctx, After::Open);
                } else if save_as {
                    self.pick(ctx, Purpose::SaveAs(None));
                } else if save {
                    self.save(ctx, None);
                }
            }
        }

        // The close button: asks first if there's unsaved work, and waits for a save in flight.
        if ctx.input(|i| i.viewport().close_requested()) && !self.files.quit {
            if self.files.job.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.files.quit_when_idle = true;
            } else if self.files.edits.unsaved() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.files.ask = Some(After::Quit);
            } else {
                self.files.drop_recovery();
            }
        }

        // Keep the work safe while you sculpt: a copy in the recovery folder once the pen rests.
        let idle = self.active.is_none() && !ctx.input(|i| i.pointer.any_down()) && !self.history.busy();
        if idle {
            // A little of the next save's copying at a time, so none of it lands on one frame.
            self.files.pos_cache.top_up(&self.mesh.pos, 64);
            self.files.mask_cache.top_up(self.mesh.mask.values(), 64);
            self.files.layer_cache.top_up(&self.mesh.layers, 64);
        }
        if self.files.job.is_none() && self.files.picking.is_none() {
            match self.files.edits.next_autosave(Instant::now(), idle) {
                Some(d) if d.is_zero() => self.start_autosave(ctx),
                Some(d) => ctx.request_repaint_after(d),
                None => {}
            }
        }

        let title = format!("{}{} - Barro", self.files.name, if self.files.edits.unsaved() { " *" } else { "" });
        if title != self.files.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.files.title = title;
        }
        self.files_windows(ctx);
    }

    fn files_windows(&mut self, ctx: &Context) {
        let p = pal();
        // Crashed work, offered back.
        if !self.files.offer.is_empty() && self.files.ask.is_none() {
            let mut restore = None;
            let mut discard = None;
            let mut later = false;
            crate::modal::Modal::new("Barro found work that wasn't saved").show(ctx, |ui| {
                ui.label("Barro closed before this was saved. You can get it back now.");
                ui.add_space(8.0);
                for r in &self.files.offer {
                    ui.horizontal(|ui| {
                        let age = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()).saturating_sub(r.saved);
                        ui.label(RichText::new(&r.name).color(p.text));
                        let of = r.origin.as_deref().map(|o| format!(", work on {}", short(Path::new(o)))).unwrap_or_default();
                        ui.label(RichText::new(format!("{} triangles, {}{of}", io::group_digits(r.tris as usize), ago(age))).color(p.text_2));
                        if ui.button("Get it back").clicked() {
                            restore = Some(r.path.clone());
                        }
                        if ui.button("Delete").clicked() {
                            discard = Some(r.path.clone());
                        }
                    });
                }
                ui.add_space(8.0);
                if ui.button("Not now").on_hover_text("It stays here, and Barro asks again next time").clicked() {
                    later = true;
                }
            });
            if let Some(path) = restore {
                self.files.offer.clear();
                self.start_open(ctx, path, true);
            } else if let Some(path) = discard {
                let _ = std::fs::remove_file(&path);
                self.files.offer.retain(|r| r.path != path);
            } else if later {
                self.files.offer.clear();
            }
        }

        // Unsaved work in the way of something.
        if let Some(what) = self.files.ask.clone() {
            let verb = match what {
                After::Quit => "closing",
                After::Restart => "restarting",
                After::NewSphere(_) | After::NewShape(_) => "starting a new model",
                After::Open | After::OpenPath(_) => "opening another file",
            };
            let mut choice = None;
            crate::modal::Modal::new(format!("Save {} first?", self.files.name)).show(ctx, |ui| {
                ui.label(format!("You have changes that aren't saved. Save them before {verb}, or they're gone."));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add_enabled(!self.files.busy(), egui::Button::new(RichText::new("Save").color(p.on_accent)).fill(p.accent)).clicked() {
                        choice = Some(0);
                    }
                    if ui.button("Don't save").clicked() {
                        choice = Some(1);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(2);
                    }
                });
            });
            match choice {
                Some(0) => {
                    self.files.ask = None;
                    self.save(ctx, Some(what));
                }
                Some(1) => {
                    self.files.ask = None;
                    self.proceed(ctx, what);
                }
                Some(2) => self.files.ask = None,
                _ => {}
            }
        }

        // Something went wrong: said plainly, and stays until you've read it.
        if let Some(text) = self.files.problem.clone() {
            let mut ok = false;
            crate::modal::Modal::new("That didn't work").show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.label(text);
                ui.add_space(8.0);
                ok = ui.button("OK").clicked();
            });
            if ok {
                self.files.problem = None;
            }
        }

        // The line at the bottom: a job's progress, or what just happened.
        let line = if let Some(j) = &self.files.job {
            let what = match &j.kind {
                Kind::Open { path, .. } => format!("Opening {}", short(path)),
                Kind::Save { path, .. } => format!("Saving {}", short(path)),
                Kind::Export { path } => format!("Exporting {}", short(path)),
                Kind::Bake { path, .. } => format!("Making the pair for baking from {}", short(path)),
                Kind::Import { path } => format!("Adding {}", short(path)),
                Kind::Autosave { .. } => String::new(),
                Kind::SendBack { .. } => "Sending back to Blender".to_string(),
            };
            (!what.is_empty()).then(|| format!("{what}: {:.0}%", j.progress.get() * 100.0))
        } else {
            match &self.files.toast {
                Some((t, at)) if at.elapsed() < Duration::from_secs(6) => {
                    ctx.request_repaint_after(Duration::from_secs(6).saturating_sub(at.elapsed()) + Duration::from_millis(50));
                    Some(t.clone())
                }
                _ => None,
            }
        };
        if let Some(text) = line {
            crate::layout::note(ctx, egui::Area::new(egui::Id::unique("files line")), -44.0).interactable(false).show(ctx, |ui| {
                egui::Frame::new().fill(p.panel).stroke(egui::Stroke::new(1.0, p.panel_line)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(text).font(theme::medium(13.0)).color(p.text)).extend());
                });
            });
        }
    }

    /// The **File** menu in the top bar.
    pub fn file_menu(&mut self, ui: &mut egui::Ui) {
        if !self.files.on {
            return;
        }
        let ctx = ui.ctx().clone();
        let idle = !self.files.busy();
        ui.menu("File", |ui| {
            ui.set_min_width(190.0);
            if ui.add_enabled(idle, egui::Button::new("Open...").shortcut_text(crate::keymap::hint(Action::Open).unwrap_or_default())).clicked() {
                self.replace_with(&ctx, After::Open);
                ui.close();
            }
            self.recent_menu(ui, idle);
            if self.blender.reply().is_some() {
                if ui.add_enabled(idle, egui::Button::new("Send back to Blender")).on_hover_text("Writes this sculpt for Blender's Send to Barro add-on: press Bring back from Barro there. While the points are the ones Blender sent, it can become a shape key; the mask and face sets go with it").clicked() {
                    self.send_back(&ctx);
                    ui.close();
                }
            }
            if ui.add_enabled(idle, egui::Button::new("Save").shortcut_text(crate::keymap::hint(Action::Save).unwrap_or_default())).clicked() {
                self.save(&ctx, None);
                ui.close();
            }
            if ui.add_enabled(idle, egui::Button::new("Save as...").shortcut_text(crate::keymap::hint(Action::SaveAs).unwrap_or_default())).clicked() {
                self.pick(&ctx, Purpose::SaveAs(None));
                ui.close();
            }
            ui.separator();
            if ui.add_enabled(idle, egui::Button::new("Import model...")).on_hover_text("Add an OBJ, STL, glTF or Barro file to this scene as a new object").clicked() {
                self.import_pick(&ctx);
                ui.close();
            }
            ui.add_enabled_ui(idle, |ui| {
                let label = super::LEVELS.iter().find(|l| l.0 == self.level).map_or("?", |l| l.1);
                ui.menu("New", |ui| {
                    ui.menu(if self.level == 0 { "Sphere".to_string() } else { format!("Sphere ({label})") }, |ui| {
                        for (level, name) in super::LEVELS {
                            if ui.selectable_label(level == self.level, format!("{name} triangles")).clicked() {
                                self.replace_with(&ctx, After::NewSphere(level));
                                ui.close();
                            }
                        }
                    });
                    for kind in crate::primitives::Kind::ALL.into_iter().filter(|k| *k != crate::primitives::Kind::Sphere) {
                        if ui.button(kind.name()).on_hover_text(kind.hint()).clicked() {
                            self.replace_with(&ctx, After::NewShape(kind));
                            ui.close();
                        }
                    }
                    ui.menu("Starter figures", |ui| {
                        for kind in crate::primitives::Kind::STARTERS {
                            if ui.button(kind.name()).on_hover_text(kind.hint()).clicked() {
                                self.replace_with(&ctx, After::NewShape(kind));
                                ui.close();
                            }
                        }
                    });
                });
                self.umber_menu(ui, idle);
                ui.menu("Export", |ui| {
                    for (f, label, tip) in [
                        (Format::Gltf, "glTF (.glb)\u{2026}", "For game engines and viewers, in metres; asks about the unit, up, hidden parts, thinning and face sets first"),
                        (Format::Obj, "OBJ\u{2026}", "For other 3D programs; asks about size, up, hidden parts and face sets first"),
                        (Format::Stl, "STL\u{2026}", "For a slicer, at true size; asks about the unit, which way is up, hidden parts and thinning first"),
                        (Format::Threemf, "3MF\u{2026}", "For a slicer, at true size with its unit in the file, one part for each object, and face sets as materials"),
                    ] {
                        if ui.button(label).on_hover_text(tip).clicked() {
                            self.export_options_open(f);
                            ui.close();
                        }
                    }
                    ui.separator();
                    if ui.button("For baking (low and high)\u{2026}").on_hover_text("A low mesh with UVs and its high for Umber's bake, one pair of files, each part named so they match; asks about the parts, where the low comes from and whether to move them apart").clicked() {
                        self.bake_open();
                        ui.close();
                    }
                });
            });
            ui.separator();
            if ui.add(egui::Button::new("Keys and navigation...").shortcut_text(crate::keymap::hint(Action::Keys).unwrap_or_default())).on_hover_text("Every key and pen button, changed by pressing the new one, and how the mouse, pen and fingers move the view").clicked() {
                self.keysui.open = true;
                ui.close();
            }
            self.picture_menu(ui, idle);
            self.update_menu(ui);
        });
    }
}

/// "3 minutes ago".
pub(super) fn ago(secs: u64) -> String {
    let (n, unit) = match secs {
        0..=59 => return "just now".into(),
        60..=3599 => (secs / 60, "minute"),
        3600..=86399 => (secs / 3600, "hour"),
        _ => (secs / 86400, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two objects as the window would hold them (one parked), taken, written, read and built into meshes again: each comes back with its own
    /// A model's quads go into a save while the model has the triangles they are of, come back with the model built from the file, and are let go of the
    /// moment the triangles change.
    #[test]
    fn a_models_quads_go_into_a_save_and_come_back_while_its_triangles_are_the_same() {
        let (pos, tris, pair) = crate::retopo::sample_quads();
        let scene = Scene { name: "quads".into(), pos, tris: Arc::new(tris), pairs: Arc::new(pair), ..Scene::default() };
        let mut bytes = Vec::new();
        io::barro::write(&mut bytes, &scene, &Progress::default()).unwrap();
        let dir = io::tests::temp_dir("barro-quads-window");
        let path = dir.join("q.barro");
        std::fs::write(&path, &bytes).unwrap();
        let loaded = load(&path, &Progress::default()).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let mut mesh = loaded.mesh;
        assert_eq!(*mesh.tris, *scene.tris, "the mesh keeps the triangles in the order they were saved");
        assert_eq!(mesh.quad_pairing().map(|p| (**p).clone()), Some((*scene.pairs).clone()), "the window has its quads back");
        // A save takes them again, and a stroke (points only) doesn't change that.
        let (mut pos_cache, mut mask_cache, mut epoch, mut layers) = (PageCache::build(&mesh.pos), PageCache::default(), 0, ChannelCaches::default());
        mesh.pos[3] += Vec3::new(0.01, 0.0, 0.0);
        let saved = object_snapshot(&mesh, &mut pos_cache, &mut mask_cache, &mut epoch, &mut layers).into_scene();
        assert_eq!(*saved.pairs, *scene.pairs);
        // The same triangles in a new list (a step that copied them) still hold it, and then it follows the list.
        mesh.tris = Arc::new((*mesh.tris).clone());
        assert!(mesh.quad_pairing().is_some() && mesh.settle_quads());
        // Other triangles: let go, saved with none.
        let mut changed = (*mesh.tris).clone();
        changed[0] = [changed[0][2], changed[0][1], changed[0][0]];
        mesh.tris = Arc::new(changed);
        assert!(mesh.quad_pairing().is_none());
        assert!(object_snapshot(&mesh, &mut pos_cache, &mut mask_cache, &mut epoch, &mut layers).into_scene().pairs.is_empty());
        assert!(!mesh.settle_quads() && mesh.quads.is_none(), "a pairing the triangles have left is let go of");
    }

    /// A save's copy of the sculpt layers, kept by page, comes out as the layers themselves after strokes, a merge and an undo of it.
    #[test]
    fn sculpt_layers_in_a_snapshot_match_the_mesh() {
        use crate::sculptlayers as sl;
        let mut m = SculptMesh::icosphere(4, 1.0);
        let (mut pos, mut mask, mut epoch, mut layers) = (PageCache::build(&m.pos), PageCache::default(), 0, ChannelCaches::default());
        let same = |m: &SculptMesh, pos: &mut PageCache<Vec3>, mask: &mut PageCache<f32>, epoch: &mut u32, layers: &mut ChannelCaches| {
            let got = object_snapshot(m, pos, mask, epoch, layers).into_scene().layers;
            let want = sl::export(m);
            assert_eq!(got.len(), want.len());
            for (g, w) in got.iter().zip(&want) {
                assert_eq!((&g.name, &g.values), (&w.name, &w.values));
            }
        };
        same(&m, &mut pos, &mut mask, &mut epoch, &mut layers);
        sl::add_layer(&mut m);
        sl::add_layer(&mut m);
        m.layers.channel_mut(2).values[(crate::mesh::PAGE + 4) * 3 + 1] = 0.25;
        let mut cheap = ChannelCaches::default();
        same(&m, &mut pos, &mut mask, &mut epoch, &mut layers);
        same(&m, &mut pos, &mut mask, &mut epoch, &mut cheap);
        // A row of the top layer moves on the second page, and the frame says so.
        m.layers.channel_mut(2).values[(crate::mesh::PAGE + 9) * 3] = -0.5;
        layers.note(&m.layers, &[1], 0b100);
        same(&m, &mut pos, &mut mask, &mut epoch, &mut layers);
        // A row nobody noted isn't looked for.
        m.layers.channel_mut(1).values[7] = 3.0;
        let first = |ls: Vec<Layer>| ls.into_iter().find(|l| l.name.starts_with("sl.0.1")).unwrap().values;
        assert_ne!(first(object_snapshot(&m, &mut pos, &mut mask, &mut epoch, &mut layers).into_scene().layers), first(sl::export(&m)));
        layers.note(&m.layers, &[0], 0b10);
        same(&m, &mut pos, &mut mask, &mut epoch, &mut layers);
        // A layer merged down puts a whole channel in its place; the one under it keeps its copy.
        sl::merge_down(&mut m, 1);
        same(&m, &mut pos, &mut mask, &mut epoch, &mut layers);
        // No layers any more: nothing is saved and the copies are let go.
        while m.layers.len() > 0 {
            m.layers.remove(0);
        }
        m.layers.stack = None;
        same(&m, &mut pos, &mut mask, &mut epoch, &mut layers);
    }

    /// points, mask, hidden triangles and face sets, and the one that was in hand is the one that's in hand.
    #[test]
    fn two_objects_survive_being_taken_written_and_opened() {
        let mut body = SculptMesh::icosphere(3, 1.0);
        body.mask = crate::mask::Mask::from_layers(vec![Layer { name: crate::mask::LAYER.into(), values: (0..body.pos.len()).map(|i| (i % 3) as f32 / 2.0).collect() }], body.pos.len());
        let mut head = SculptMesh::icosphere(2, 0.5);
        let ids: Vec<u16> = (0..head.tris.len()).map(|t| (t % 4) as u16).collect();
        head.sets.install(ids, &head.tris, &head.adj, head.pos.len());
        let moved: Vec<Vec3> = head.pos.iter().map(|p| *p + Vec3::Y * 2.0).collect();
        head.set_positions(moved);

        let (mut c1, mut c2, mut c3, mut c4, mut e1, mut e2) = (PageCache::build(&body.pos), PageCache::default(), PageCache::build(&head.pos), PageCache::default(), 0, 0);
        let mut first = object_snapshot(&body, &mut c1, &mut c2, &mut e1, &mut Default::default());
        first.scene.name = "Project".into();
        first.scene.props.name = "Body".into();
        first.scene.active = 1;
        let mut second = object_snapshot(&head, &mut c3, &mut c4, &mut e2, &mut Default::default());
        second.scene.name = "Head".into();
        second.scene.props = Props { locked: true, ..Props::default() };
        first.more = vec![second];

        let dir = std::env::temp_dir().join(format!("barro-scene-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("two.barro");
        io::save(&path, &first.into_scene(), false, &Progress::default()).unwrap();
        let loaded = load(&path, &Progress::default()).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!((loaded.at, loaded.object.as_str(), loaded.name.as_str()), (1, "Head", "Project"));
        assert!(loaded.props.locked);
        // The one in hand is the head; its mask layer comes back as a layer for `apply_loaded`, and its sets are installed.
        assert_eq!(loaded.mesh.pos, head.pos);
        assert_eq!(loaded.mesh.sets.ids(), head.sets.ids());
        assert_eq!(loaded.others.len(), 1);
        let other = &loaded.others[0];
        assert_eq!((other.at, other.name.as_str()), (0, "Body"));
        assert_eq!(other.mesh.pos, body.pos);
        assert_eq!(other.mesh.mask.values(), body.mask.values(), "a parked object's mask is applied on the worker");
        assert!(other.props.visible && !other.props.locked);
    }
}
