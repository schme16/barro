//! The window: a full-bleed sculpting view under a slim top bar.

use crate::theme::Menus as _;
use crate::theme::ContextMenus as _;
use std::time::{Duration, Instant};

use egui::{Color32, Margin, Pos2, Rect, Sense, Stroke as Line, Vec2};
use glam::{Affine3A, Vec3};

use crate::adjust::{self, Adjust};
use crate::automask::{Auto, Curve};
use crate::history::{self, History};
use crate::brush::{Before, Dab, Dirty, Step, Stroke, Tool};
use crate::geodesic::Reach;
use crate::layout::Flyout;
use crate::camera::OrbitCamera;
use crate::keymap::{Action, KeyMap};
use crate::mask_ui::{Ask, MaskTools, Pick};
use crate::navpreset::{Button, Device, Nav};
use crate::mesh::SculptMesh;
use crate::objects::Objects;
use crate::pen::PenInput;
use crate::penprefs::{self, Meter, PenPrefs};
use crate::stabiliser::Lazy;
use crate::pills::Pill;
use crate::strokepath::{self, Reading, Spot, Walker};
use crate::renderer::{Globals, Renderer};
use crate::sizemode;
use crate::surfring;
use crate::sym_ui::{self, Guides};
use crate::symmetry::Symmetry;
use crate::theme::{self, pal};
use crate::view::{Look, SILHOUETTE_GROUND, View};

mod bench_step;
mod recipe_play;
mod toolbar;
mod blender;
mod umber;
mod brushshape;
mod cameraview;
mod dyntopo;
mod files;
mod bakeexport;
mod transform;
mod levels;
mod layerwork;
mod layers_bench;
mod primitives;
mod printing;
mod printcheck;
mod joints;
mod printcut;
mod printsplit;
mod printbases;
mod printorient;
mod printdrain;
mod printplate;
mod printfix;
mod printdemo;
mod history_bench;
mod pose_bench;
mod rigit;
mod skeleton;
mod skinwork;
mod smoothwork;
mod skeleton_bench;
mod skinpaint;
mod pose_demo;
mod levels_bench;
mod open_bench;
pub(crate) mod curve;
mod curve_bench;
mod boolean;
mod lids;
mod compose;
mod boolean_bench;
mod cut;
mod cut_bench;
mod decimate;
mod retopo;
mod quadwire;
mod lines;
mod decimate_bench;
mod extract;
mod extract_bench;
mod border_bench;
mod picture_bench;
mod remesh;
mod prewalk;
mod quick;
mod recent;
mod refwork;
mod remesh_bench;
mod scene;
mod sceneundo;
mod border;
mod picture;
mod trace;
mod sets;
mod timeline;
mod tipwork;
mod undo;
mod timemachine;
mod updater;

pub use sets::swatch;

/// How long a frame's dabs may take before they're spaced wider (the rest of the frame needs time too).
const DAB_BUDGET_MS: f32 = 6.0;

/// The detail levels a new sphere can start at.
const LEVELS: [(u32, &str); 5] = [(5, "20k"), (6, "80k"), (7, "330k"), (8, "1.3M"), (9, "5.2M")];

/// What a pill turns off.
#[derive(Clone, Copy)]
enum Switch {
    Symmetry,
    Backface,
    Curve,
    Topological,
    FaceSet,
    Stabiliser,
    /// Shows everything again.
    Hidden,
    /// Puts the hide box or lasso away.
    HideArm,
    WorldSize,
    Dyntopo,
    /// Puts the move of a reference picture away.
    RefMove,
}

struct Active {
    stroke: Stroke,
    /// Goes along the pen's path laying dabs, carrying the gap since the last one between frames.
    walker: Walker,
    /// Grab: the depth of the plane it drags in.
    grab_depth: f32,
    /// With the stabiliser on: where the brush is on its string.
    lazy: Option<Lazy>,
    /// Where the pen last was and how it pressed there, when the brush trails behind it.
    pen_spot: Spot,
    /// The pen's eraser end began this stroke.
    eraser: bool,
    /// The stroke runs on the card (`gpubrush.rs`): its dabs are sent there, and the points here are brought up to date a few frames behind.
    gpu: bool,
}

/// What the last frames cost, for the overlay and the bench.
#[derive(Default)]
struct Stats {
    brush_ms: f32,
    finish_ms: f32,
    /// What sending the frame's changed pages to the card took the window's thread (an undo walk counts it in what a point costs).
    upload_ms: f32,
    /// Undo or redo on the UI thread this frame, for the bench.
    undo_ms: f32,
    upload_bytes: usize,
    /// What the last draw took the card (only measured by the bench).
    draw_ms: f32,
    /// The same by the card's own clock, where it has timestamp queries.
    draw_gpu_ms: Option<f32>,
    /// What the corner silhouette took the card, in a frame that drew it (only measured by the bench).
    corner_gpu_ms: Option<f32>,
    /// What the window's thread spent on saving this frame (only measured by the bench).
    save_ms: f32,
    frame_ms: f32,
    /// What the window's thread spent on the whole frame, from the start of `ui` to its end (the level bench reads it).
    work_ms: f32,
    /// Of `work_ms`, what the window's thread waited for the card to finish drawing (only when the bench times the card, which makes it wait).
    waited_ms: f32,
    last_frame: Option<Instant>,
}

pub struct BarroApp {
    mesh: SculptMesh,
    level: u32,
    renderer: Option<Renderer>,
    /// Brushes that work on the card, for models too dense to sculpt on the processor (`gpubrush.rs`).
    gpu: Option<crate::gpubrush::GpuBrush>,
    mesh_new: bool,
    /// The new mesh replaces one on the card, so it's sent a slice a frame instead of at once.
    stream_new: bool,
    /// And it's a different model (a new sphere, a file opened), so the old one isn't left on screen while it comes.
    stream_blank: bool,
    /// Subdivision levels: a step under way on a worker (`app/levels.rs`).
    levels: levels::Levels,
    levels_bench: Option<levels_bench::LevelsBench>,
    history_bench: Option<history_bench::HistoryBench>,
    pose_bench: Option<pose_bench::PoseBench>,
    skel_bench: Option<skeleton_bench::SkelBench>,
    /// Rig it and posing by grabbing the body (`rigit.rs`).
    rig: rigit::RigUi,
    pose_demo: Option<pose_demo::PoseDemo>,
    layers_bench: Option<layers_bench::LayersBench>,
    /// The voxel remesh: the size, and one under way on a worker (`app/remesh.rs`).
    remesh: remesh::Remesh,
    /// Decimate: how many triangles to keep, and one under way on a worker (`app/decimate.rs`).
    decimate: decimate::Decimate,
    /// Quad retopology: how many quads, what the loops follow, and one under way on a worker (`app/retopo.rs`).
    retopo: retopo::Retopo,
    /// The Lines tool: guide and seam lines drawn on the clay (`app/lines.rs`).
    lines: lines::LinesUi,
    /// The Cut tool: what's chosen, the outline being drawn, and a cut under way on a worker (`app/cut.rs`).
    cut: cut::Cut,
    /// The Tube and the Lathe: curves drawn in the view, built into surfaces with a live preview (`app/curve.rs`).
    curve: curve::Curve,
    /// Extract: the masked part as a shell of its own, with a live preview (`app/extract.rs`).
    extract: extract::Extract,
    remesh_bench: Option<remesh_bench::RemeshBench>,
    decimate_bench: Option<decimate_bench::DecimateBench>,
    cut_bench: Option<cut_bench::CutBench>,
    extract_bench: Option<extract_bench::ExtractBench>,
    border_bench: Option<border_bench::BorderBench>,
    picture_bench: Option<picture_bench::PictureBench>,
    /// Save a picture and Save a turntable (`app/picture.rs`).
    picture: picture::Picture,
    curve_bench: Option<curve_bench::CurveBench>,
    /// Join, subtract and intersect between two objects (`app/boolean.rs`).
    boolean: boolean::Boolean,
    /// Fitting the lids of the object in hand to an eye object (`app/lids.rs`).
    lids: lids::Lids,
    compose: compose::Compose,
    boolean_bench: Option<boolean_bench::BooleanBench>,
    open_bench: Option<open_bench::OpenBench>,
    cam: OrbitCamera,
    /// The axis gizmo, the saved views and the snap-while-turning aim (`app/cameraview.rs`).
    camui: cameraview::CameraUi,
    /// The corner silhouette of the whole model (`corner.rs`).
    corner: crate::corner::Corner,
    /// The number pad's keys, told apart from the number row (`numpad.rs`).
    numpad: crate::numpad::Numpad,
    /// Every key, pen button and the navigation preset (`keymap.rs`), and the window that changes them (`keysui.rs`).
    keys: KeyMap,
    keysui: crate::keysui::Panel,
    /// The Credits window under Help (`credits.rs`).
    credits: crate::credits::Panel,
    /// Whether the drag in hand (a slide) began with Alt held, so letting go of Alt can carry it on as a zoom (ZBrush's way).
    nav_alt: bool,
    /// Fingers on the screen (`navpreset::Device::Touch`).
    touch: crate::navpreset::Touch,
    /// Where the stack down the view's right edge ends, in window points (the gizmo, and the corner silhouette when it's on), so the updater's popup sits below it.
    right_stack: f32,
    /// The scale, the pen hand's side, compact and large targets, and what folds to the rail (`layout.rs`).
    screen: crate::layout::Screen,
    /// The quick menu round the pen (`radial.rs`, `app/quick.rs`).
    quick: crate::radial::Radial,
    /// What the last pick on the quick menu did, and when, shown a moment.
    quick_said: Option<(String, Instant)>,
    /// The View menu asked for the quick menu to open (for a pen with no button).
    quick_ask: bool,
    pen: PenInput,
    /// What the pen reported since the frame before, through the curves.
    readings: Vec<Reading>,
    /// The pen's last reading while it touched: what a reading taken as it lifts is given, so the end of a stroke stays as the pen left it.
    pen_last: Option<Reading>,
    /// The pen settings (curves, tilt, stabiliser), and the pen check's last few seconds.
    prefs: PenPrefs,
    meter: Meter,
    pen_open: bool,
    /// Where the top bar's Pen button was last drawn, for the popover to hang from.
    pen_button: Rect,
    /// Where the bar for the brush in hand put its drop-down buttons, for the drop-downs to hang from.
    drops: toolbar::Drops,
    /// An image reference was asked for from the Objects panel's Add menu.
    refs_add: bool,
    /// A pen setting changed and is waiting to be saved.
    prefs_dirty: bool,
    /// `BARRO_PEN_DEMO`: a pretend pen that sweeps its pressure and lean, for captures of the pen check.
    pen_demo: bool,
    /// What a dab has been costing, in ms (smoothed), so a frame's dabs fit its budget.
    dab_ms: f32,
    tool: Tool,
    /// The brush panel over the view (`toolpanel.rs`).
    brushes: crate::toolpanel::Panel,
    /// How each brush fades and what it stamps (`brushshape.rs`).
    shapes: brushshape::Shapes,
    /// The library of tips and stamps, and the Stamp brush's stroke (`tipwork.rs`).
    tips: tipwork::TipsState,
    /// The brush size (the ring's radius): in points on the screen, or in model units when `world_size` is on
    /// (`sizemode.rs`), so it's the same number of points across at any zoom, or the same size on the clay.
    radius: f32,
    /// Keep the size in the world rather than on the screen. A pill over the view says so while it's on.
    world_size: bool,
    /// Detail added and taken away under the brush (`topo.rs`).
    dyntopo: dyntopo::DynTopo,
    /// The painting of a model that came painted: the question before dropping it (`app/skinwork.rs`).
    skinwork: skinwork::SkinWork,
    /// Where the view was last drawn, for the size switch in the top bar to read the zoom from.
    view_rect: Rect,
    /// Hold Q and drag to change the size and strength on the model (`adjust.rs`).
    adjust: Adjust,
    /// Each brush keeps its own strength, so Shift smooths at Smooth's and Ctrl masks at Mask's.
    strengths: [f32; Tool::ALL.len()],
    /// Which copies each dab lands as (mirror planes, radial), and the guides drawn for them.
    sym: Symmetry,
    guides: Guides,
    /// The model's own transform, which local symmetry follows. An identity until the model can be moved and turned.
    object: Affine3A,
    /// Counts every change to the model's shape, so the guides know when to look again.
    rev: u64,
    /// Where the pointer rests over the clay with a Grab in hand, and the reach walked for it ahead of the press.
    rest: prewalk::Rest,
    /// Scrape: hold the plane from where the stroke began.
    lock_plane: bool,
    /// Flatten and Scrape: Trim, a flat facet cut to a plane held from the stroke's first contact.
    trim: bool,
    /// The Paint brush's colour, sRGB.
    paint: [u8; 3],
    /// What a stroke protects for itself (backface, cavity, peaks), apart from the painted mask.
    auto: Auto,
    /// Which look, silhouette and wireframe are on.
    view: View,
    mask_tools: MaskTools,
    /// Face sets: the one in hand, the menus and a split under way (`app/sets.rs`).
    sets: sets::Sets,
    active: Option<Active>,
    /// A stroke on the card still owed its last pages when the pen came down again: they land in its before picture, and its undo step is
    /// kept once they are in, while the new stroke goes on (see `GpuBrush::waiting`).
    finishing: Option<Active>,
    nav: Option<Nav>,
    dirty: Dirty,
    spare: Before,
    /// Undo and redo, packed on a worker inside a memory budget (`history.rs`).
    history: History,
    /// The points the last walk step moved and what the window spent applying them, until the frame's normals and bounds add theirs.
    walked: Option<(usize, f32)>,
    /// How long the window's frames are, for the slices of work that follow them (the scrub, an undo of dynamic topology).
    frame_clock: crate::frameclock::FrameClock,
    /// What the pose's release spent and what a frame spends beside it (`app/transform.rs`).
    pose_pace: transform::PosePace,
    timeline: timeline::Timeline,
    undo_settings: history::Settings,
    stats: Stats,
    show_stats: bool,
    /// The last view drawn, so a frame where nothing moved doesn't draw it again.
    drawn: Option<([u32; 2], Vec<u8>)>,
    /// What was drawn then (which objects, solid or ghost), since a different list is a different picture.
    drawn_draws: Vec<crate::renderer::Draw>,
    bench: Option<crate::bench::Bench>,
    /// `BARRO_RECIPE=<file>`: the recipe being played, a step at a time (`recipe_play.rs`).
    recipe_play: Option<recipe_play::Play>,
    /// When the bench started waiting for autosave to go quiet.
    bench_wait: Option<Instant>,
    files: files::Files,
    /// The bridge to Blender's add-on (`bridge.rs`).
    blender: blender::Blender,
    /// **Send to Umber** and **Bring back from Umber** (`umber.rs`, `app/umber.rs`).
    umber: umber::Umber,
    /// The scene's unit, the size readout, the scale figures and the dialogs for Set size and printer exports.
    print: printing::Printing,
    check: printcheck::Check,
    printcut: printcut::PrintCut,
    splitfit: printsplit::SplitFit,
    bases: printbases::Bases,
    orient: printorient::Orient,
    drains: printdrain::DrainUi,
    plate: printplate::PlateUi,
    fixes: printfix::Fixes,
    updater: updater::Updater,
    /// The scene: every object, which one is in hand (its mesh, history and level are this struct's own fields) and which show (`objects.rs`).
    objs: Objects,
    /// Pieces split off an object, which go and come with the undo step that cut them (`splitlink.rs`).
    splits: crate::splitlink::Splits,
    /// The scene's undo for what isn't a step on an object's history: the panel's eyes and names, the pictures, the plate.
    scene_undo: sceneundo::SceneUndo,
    objpanel: crate::objpanel::Panel,
    /// The reference pictures: the pinboard, and those laid on the front, side and top views (`app/refwork.rs`).
    refs: refwork::Refs,
    /// The sculpt layers' panel, and the points following a strength (`app/layerwork.rs`).
    layers: layerwork::LayerWork,
    /// The move, turn and scale gizmo, and the pose it makes through the mask (`app/transform.rs`).
    gizmo: transform::State,
    /// An object just added or restored, made the one in hand as soon as it is on the card (`app/scene.rs`).
    pending: Option<u64>,
    /// The shapes: what each was last made from, the one being edited and the build under way.
    prims: primitives::Prims,
    /// What a model swapped out left behind, to be let go of once the new one is on the card.
    graveyard: Vec<Box<dyn std::any::Any + Send>>,
    graveyard_since: Option<Instant>,
    egui_ctx: egui::Context,
}

/// The two choices for where the brush size is kept, as the right click on the Size slider or its switch offers them.
fn size_menu(ui: &mut egui::Ui, world: bool, chosen: &mut Option<bool>) {
    ui.label(egui::RichText::new("Brush size stays").font(theme::medium(11.5)).color(pal().text_3));
    if ui.selectable_label(!world, "The same on the screen").on_hover_text("The same number of points across at any zoom: zooming in gives finer detail").clicked() {
        *chosen = Some(false);
        ui.close();
    }
    if ui.selectable_label(world, "The same on the clay").on_hover_text("The same size on the model at any zoom: for hard surface work and set widths").clicked() {
        *chosen = Some(true);
        ui.close();
    }
}

/// `BARRO_BENCH_PLACE=1`: the bench's sphere is moved, turned and scaled, so its brush times can be set beside an identity's.
fn bench_placement() -> Option<Affine3A> {
    std::env::var_os("BARRO_BENCH_PLACE")?;
    Some(Affine3A::from_scale_rotation_translation(Vec3::splat(1.3), glam::Quat::from_rotation_y(0.7) * glam::Quat::from_rotation_x(0.4), Vec3::new(0.6, 0.3, -0.2)))
}

/// A ray through a point of the view as `cam` sees it: where it starts and its direction.
fn view_ray(cam: &OrbitCamera, rect: Rect, p: Pos2) -> (Vec3, Vec3) {
    let aspect = rect.width() / rect.height().max(1.0);
    let inv = (cam.projection(aspect) * cam.view()).inverse();
    let x = (p.x - rect.min.x) / rect.width() * 2.0 - 1.0;
    let y = 1.0 - (p.y - rect.min.y) / rect.height() * 2.0;
    let near = inv.project_point3(Vec3::new(x, y, 0.0));
    let far = inv.project_point3(Vec3::new(x, y, 1.0));
    (near, (far - near).normalize())
}

impl BarroApp {
    pub fn new(cc: &eframe::CreationContext<'_>, numpad: crate::numpad::Numpad) -> BarroApp {
        theme::install(&cc.egui_ctx, false);
        crate::smooth::load();
        crate::gpubrush::load();
        let bench = crate::bench::Bench::from_env();
        let recipe = crate::recipe::loaded().map(recipe_play::Play::new);
        // A bench or a recipe is the same on any machine: your keys, layout, pen and brush settings stay out of it, and the updater and Blender's bridge stay quiet.
        let quiet = bench.is_some() || recipe.is_some();
        // BARRO_LEVEL picks the detail a window opens at (the captures use it).
        let level = bench.as_ref().map_or_else(|| std::env::var("BARRO_LEVEL").ok().and_then(|l| l.parse().ok()).unwrap_or(7), |b| b.level);
        // BARRO_FIGURE=male (or femalestylised, child, head, hand, dog...) opens on a starter figure at its real size in millimetres (a man is 1800 across), for the captures.
        let mut mesh = match std::env::var("BARRO_FIGURE").ok().and_then(|n| {
            let plain = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
            crate::starters::Figure::ALL.into_iter().find(|f| plain(f.name()) == plain(&n))
        }) {
            Some(f) => {
                // BARRO_FIGURE_MM=300 makes it that tall in millimetres instead (a printable size, for the print captures).
                let per_m = match std::env::var("BARRO_FIGURE_MM").ok().and_then(|v| v.parse::<f32>().ok()) {
                    Some(mm) => {
                        let b = crate::starters::build_scaled(f, 1.0).bounds();
                        mm / (b.max.y - b.min.y).max(1e-6)
                    }
                    None => 1000.0,
                };
                crate::starters::build_scaled(f, per_m)
            }
            None => SculptMesh::icosphere(level, 1.0),
        };
        // BARRO_SKIN=<a painted glTF> lays its maps on the starting sphere, for the bench and the captures.
        if let Some(file) = std::env::var_os("BARRO_SKIN") {
            if let Err(e) = crate::skin::demo_paint(&mut mesh, std::path::Path::new(&file)) {
                log::error!("BARRO_SKIN: {e:#}");
            }
        }
        if bench.is_some() {
            crate::hide::hide_half_for_bench(&mut mesh);
            crate::faceset::paint_for_bench(&mut mesh);
            // BARRO_BENCH_PAINT=1 paints the whole model in bands of colour, so the bench measures the painted draw and its page updates.
            if std::env::var("BARRO_BENCH_PAINT").is_ok_and(|v| v == "1") {
                let bands: Vec<u32> = mesh.pos.iter().map(|p| crate::colour::pack(if (p.y * 6.0).floor() as i32 % 2 == 0 { [200, 60, 50, 255] } else { [60, 120, 200, 160] })).collect();
                mesh.colour.install(bands);
            }
        }
        let mut cam = OrbitCamera::default();
        let b = mesh.bounds();
        cam.frame(b.centre(), b.radius());
        let renderer = cc.wgpu_render_state.as_ref().map(|rs| Renderer::new(&rs.device, &rs.queue));
        if renderer.is_none() {
            log::error!("no wgpu render state: Barro needs the wgpu renderer");
        }
        if let Some(rs) = &cc.wgpu_render_state {
            let info = rs.adapter.get_info();
            log::info!("GPU: {} ({:?}, {:?})", info.name, info.backend, info.device_type);
        }
        let mut renderer = renderer;
        if let Some(r) = &mut renderer {
            r.time_draws = bench.is_some();
        }
        let gpu = cc.wgpu_render_state.as_ref().and_then(|rs| crate::gpubrush::GpuBrush::new(rs.device.clone(), rs.queue.clone()));
        let mut dirty = Dirty::default();
        dirty.begin(mesh.pos.len());
        let on = !quiet;
        let files = files::Files::new(on || recipe.is_some() || bench.as_ref().is_some_and(|b| b.save || std::env::var_os("BARRO_BENCH_OPEN").is_some() || crate::bridge::Args::from_env().from.is_some()));
        let undo_settings = history::Settings::load();
        let mut app = BarroApp {
            mesh,
            level,
            renderer,
            mesh_new: true,
            stream_new: false,
            stream_blank: false,
            levels: Default::default(),
            levels_bench: None,
            history_bench: None,
            pose_bench: None,
            skel_bench: None,
            rig: Default::default(),
            pose_demo: pose_demo::PoseDemo::from_env(),
            layers_bench: None,
            // BARRO_REMESH_SHARP=1 ticks Keep sharp edges from the start, for captures and the bench.
            remesh: crate::app::remesh::Remesh::with_sharp(std::env::var("BARRO_REMESH_SHARP").is_ok_and(|v| v == "1")),
            decimate: Default::default(),
            retopo: Default::default(),
            lines: Default::default(),
            cut: Default::default(),
            curve: Default::default(),
            extract: Default::default(),
            remesh_bench: None,
            decimate_bench: None,
            cut_bench: None,
            extract_bench: None,
            border_bench: None,
            picture_bench: None,
            picture: picture::Picture::default(),
            curve_bench: None,
            boolean: Default::default(),
            lids: Default::default(),
            compose: Default::default(),
            boolean_bench: None,
            open_bench: None,
            blender: Default::default(),
            umber: Default::default(),
            cam,
            camui: Default::default(),
            corner: Default::default(),
            numpad,
            keys: KeyMap::load(quiet),
            keysui: Default::default(),
            credits: crate::credits::Panel { open: std::env::var_os("BARRO_CREDITS").is_some() },
            nav_alt: false,
            touch: Default::default(),
            right_stack: 64.0,
            screen: crate::layout::Screen::new(crate::layout::Layout::from_env(quiet)),
            quick: crate::radial::Radial::new(crate::radial::Prefs::from_env(quiet)),
            quick_said: None,
            quick_ask: false,
            pen: PenInput::start(cc.egui_ctx.clone()),
            readings: Vec::new(),
            pen_last: None,
            prefs: PenPrefs::from_env(quiet),
            meter: Meter::default(),
            pen_open: std::env::var_os("BARRO_PEN_OPEN").is_some(),
            pen_button: Rect::from_min_size(Pos2::new(640.0, 8.0), Vec2::new(40.0, 32.0)),
            drops: toolbar::Drops::default(),
            refs_add: false,
            prefs_dirty: false,
            pen_demo: std::env::var_os("BARRO_PEN_DEMO").is_some(),
            gpu,
            dab_ms: 0.05,
            // BARRO_TOOL=clay opens with that brush picked (the bench and the captures use it).
            brushes: Default::default(),
            shapes: brushshape::Shapes::from_env(quiet),
            tips: tipwork::TipsState::new(quiet),
            tool: std::env::var("BARRO_TOOL").ok().and_then(|n| Tool::parse(&n)).unwrap_or(Tool::Draw),
            // BARRO_LOCK_PLANE=1 opens with Scrape's plane locked.
            lock_plane: std::env::var("BARRO_LOCK_PLANE").is_ok(),
            // BARRO_TRIM=1 opens with Trim on for Flatten and Scrape.
            trim: std::env::var("BARRO_TRIM").is_ok(),
            // BARRO_PAINT=r,g,b opens with that colour on the Paint brush (the captures use it).
            paint: std::env::var("BARRO_PAINT").ok().and_then(|s| { let v: Vec<u8> = s.split(',').filter_map(|x| x.trim().parse().ok()).collect(); (v.len() == 3).then(|| [v[0], v[1], v[2]]) }).unwrap_or([200, 60, 50]),
            // BARRO_WORLD_SIZE=1 opens with the size kept in the world, at a tenth of the model's reach (the captures use it).
            world_size: std::env::var_os("BARRO_WORLD_SIZE").is_some(),
            dyntopo: dyntopo::DynTopo::from_env(),
            skinwork: Default::default(),
            radius: if std::env::var_os("BARRO_WORLD_SIZE").is_some() { b.radius() * 0.12 } else { 60.0 },
            view_rect: Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0)),
            adjust: Adjust::default(),
            strengths: {
                let mut s = [0.5; Tool::ALL.len()];
                s[Tool::Mask as usize] = 1.0;
                // The hook's middle should go with it; less lets the clay slip behind.
                s[Tool::SnakeHook as usize] = 1.0;
                // A stamp is laid whole; less shrinks it.
                s[Tool::Stamp as usize] = 1.0;
                s
            },
            sym: Symmetry::from_env().unwrap_or_else(Symmetry::start),
            guides: Guides::default(),
            object: Affine3A::IDENTITY,
            rev: 0,
            rest: Default::default(),
            auto: Auto::from_env(),
            view: View::from_env(),
            mask_tools: MaskTools::default(),
            sets: Default::default(),
            active: None,
            finishing: None,
            nav: None,
            dirty,
            spare: Before::default(),
            history: {
                let ctx = cc.egui_ctx.clone();
                History::new(undo_settings.budget(), move || ctx.request_repaint())
            },
            walked: None,
            frame_clock: crate::frameclock::FrameClock::new(),
            pose_pace: Default::default(),
            timeline: Default::default(),
            undo_settings,
            stats: Stats::default(),
            show_stats: true,
            drawn: None,
            drawn_draws: Vec::new(),
            bench,
            recipe_play: recipe,
            bench_wait: None,
            files,
            print: printing::Printing::from_env(),
            check: printcheck::Check::from_env(),
            printcut: printcut::PrintCut::from_env(),
            splitfit: printsplit::SplitFit::from_env(),
            bases: printbases::Bases::from_env(),
            orient: printorient::Orient::from_env(),
            drains: printdrain::DrainUi::from_env(),
            plate: printplate::PlateUi::from_env(),
            fixes: Default::default(),
            updater: updater::Updater::new(on),
            objs: Objects::new("Sphere"),
            splits: Default::default(),
            scene_undo: Default::default(),
            objpanel: Default::default(),
            refs: refwork::Refs::from_env(),
            layers: Default::default(),
            gizmo: transform::State::from_env(),
            pending: None,
            prims: Default::default(),
            graveyard: Vec::new(),
            graveyard_since: None,
            egui_ctx: cc.egui_ctx.clone(),
        };
        if app.bench.is_some()
            && let Some(n) = std::env::var("BARRO_BENCH_OBJECTS").ok().and_then(|n| n.parse::<usize>().ok())
        {
            app.bench_objects(n, level);
        }
        app.history_bench = app.bench.as_ref().and_then(|_| history_bench::HistoryBench::from_env());
        app.pose_bench = app.bench.as_ref().and_then(|_| pose_bench::PoseBench::from_env());
        app.skel_bench = app.bench.as_ref().and_then(|_| skeleton_bench::SkelBench::from_env());
        // A recipe's run shows the clay without the face sets' tint, so its paint is seen as it is (the sets are still there, and exported).
        if app.recipe_play.is_some() {
            app.sets.off = true;
        }
        // BARRO_RIG=1 puts the person's skeleton in a starter figure (for the captures); BARRO_RIG_SELECT=<joint> lights one.
        // For the captures too: BARRO_NOSETS=1 takes the figure's face sets away; BARRO_BLEND=linear|dual, BARRO_SKIN_GEO=0|1 and BARRO_SKIN_SMOOTH=<n> choose how it is
        // skinned and blended; BARRO_WEIGHTS=1 opens the weight view on the lit joint's bone, with the brush; BARRO_JOINT_LOG=1 says where each joint is on the screen.
        if std::env::var_os("BARRO_NOSETS").is_some() {
            app.mesh.sets = Default::default();
        }
        if let Ok(b) = std::env::var("BARRO_BLEND") {
            app.gizmo.skel.blend = if b == "linear" { crate::pose::Blend::Linear } else { crate::pose::Blend::Dual };
        }
        if let Ok(g) = std::env::var("BARRO_SKIN_GEO") {
            app.gizmo.skel.params.geodesic = g != "0";
        }
        if let Some(n) = std::env::var("BARRO_SKIN_SMOOTH").ok().and_then(|n| n.parse().ok()) {
            app.gizmo.skel.params.smooth = n;
        }
        if let Some(n) = std::env::var("BARRO_SKIN_BLEND").ok().and_then(|n| n.parse().ok()) {
            app.gizmo.skel.params.blend = n;
        }
        app.gizmo.skel.names = std::env::var_os("BARRO_NAMES").is_some();
        if std::env::var_os("BARRO_WEIGHTS").is_some() {
            app.gizmo.skel.paint.view = true;
            app.gizmo.skel.paint.brush = true;
        }
        if std::env::var_os("BARRO_RIG").is_some() {
            app.gizmo.skel.skel = crate::skeleton::human_rig(&app.mesh);
            app.gizmo.skel.owner = Some(app.objs.current().id);
            app.gizmo.skel.skel.selected = std::env::var("BARRO_RIG_SELECT").ok().and_then(|j| j.parse().ok());
        }
        app.layers_bench = app.bench.as_ref().and_then(|_| layers_bench::LayersBench::from_env());
        if app.bench.is_some() {
            app.object = bench_placement().unwrap_or(Affine3A::IDENTITY);
            app.bench_frame();
        }
        app.levels_bench = app.bench.as_ref().and_then(|_| levels_bench::LevelsBench::from_env());
        app.remesh_bench = app.bench.as_ref().and_then(|_| remesh_bench::RemeshBench::from_env());
        app.decimate_bench = app.bench.as_ref().and_then(|_| decimate_bench::DecimateBench::from_env());
        app.cut_bench = app.bench.as_ref().and_then(|_| cut_bench::CutBench::from_env());
        app.extract_bench = app.bench.as_ref().and_then(|_| extract_bench::ExtractBench::from_env());
        app.border_bench = app.bench.as_ref().and_then(|_| border_bench::BorderBench::from_env());
        app.picture_bench = app.bench.as_ref().and_then(|_| picture_bench::PictureBench::from_env());
        app.curve_bench = app.bench.as_ref().and_then(|_| curve_bench::CurveBench::from_env());
        app.boolean_bench = app.bench.as_ref().and_then(|_| boolean_bench::BooleanBench::from_env());
        app.open_bench = app.bench.as_ref().and_then(|_| open_bench::OpenBench::from_env());
        if let Some(d) = printdemo::from_env() {
            app.object = d.object();
            app.mesh = d.mesh;
            app.files.pos_cache = crate::io::snapshot::PageCache::build(&app.mesh.pos);
            let b = app.mesh.bounds();
            app.cam.frame(app.object.transform_point3(b.centre()), b.radius() * app.object.matrix3.x_axis.length());
        }
        app.files_start(&cc.egui_ctx);
        app.blender_start(&cc.egui_ctx);
        app.update_start(&cc.egui_ctx);
        app
    }

    /// A new sphere. `stream`: the card gets it a slice a frame (the menus do; the bench's own restarts don't, so they never wait on it).
    fn new_sphere(&mut self, level: u32, stream: bool) {
        self.mesh = SculptMesh::icosphere(level, 1.0);
        if self.bench.is_some() {
            crate::hide::hide_half_for_bench(&mut self.mesh);
            crate::faceset::paint_for_bench(&mut self.mesh);
        }
        self.files.pos_cache = crate::io::snapshot::PageCache::build(&self.mesh.pos);
        self.files.mask_cache = Default::default();
        self.files.layer_cache = Default::default();
        self.level = level;
        self.mesh_new = true;
        self.stream_new = stream && std::env::var_os("BARRO_NO_STREAM").is_none();
        self.stream_blank = self.stream_new;
        self.levels.cancel();
        self.remesh.cancel();
        self.decimate.cancel();
        self.retopo.cancel();
        self.cut.cancel();
        self.extract.close();
        self.prims.cancel();
        self.boolean.cancel();
        self.lids.cancel();
        self.dirty.begin(self.mesh.pos.len());
        self.history.clear();
        self.active = None;
        self.finishing = None;
        if let Some(g) = &mut self.gpu {
            g.cancel();
        }
        self.mask_tools.reset();
        self.sets.reset();
        self.objs.reset("Sphere");
        self.pending = None;
        self.object = Affine3A::IDENTITY;
        self.gizmo.reset();
        // (The bench is out of its place while it ends a run, so the switch is the setting, not `self.bench`.)
        if let Some(placed) = bench_placement() {
            self.object = placed;
            self.objs.current_mut().transform = placed;
            self.bench_frame();
        }
        if let Some(r) = &mut self.renderer {
            r.clear_parked();
        }
    }

    /// The camera as the active object sees it, so everything a brush works out from the view (rays, depths, how big a point is)
    /// comes out in the object's own units, and a moved or turned object is sculpted where it's drawn.
    pub(crate) fn ocam(&self) -> OrbitCamera {
        self.cam.in_frame(self.object)
    }

    /// With a placement for the bench, the camera looks at the sphere as big as an unplaced one looks, so the strokes cover the same part of it.
    fn bench_frame(&mut self) {
        if self.object != Affine3A::IDENTITY {
            let b = self.mesh.bounds();
            self.cam.frame(self.object.transform_point3(b.centre()), b.radius() * self.object.matrix3.x_axis.length());
        }
    }

    /// A ray through a point of the view, in the scene.
    fn world_ray(&self, rect: Rect, p: Pos2) -> (Vec3, Vec3) {
        view_ray(&self.cam, rect, p)
    }

    /// A ray through a point of the view, in the active object's own space (where its clay is).
    fn ray(&self, rect: Rect, p: Pos2) -> (Vec3, Vec3) {
        view_ray(&self.ocam(), rect, p)
    }

    /// Where the ray through a point of the view meets the object in hand (in its own space), if it shows solid and nothing else is in front of it.
    fn hit(&self, rect: Rect, p: Pos2) -> Option<Vec3> {
        let (o, d) = self.ray(rect, p);
        let found = if self.objs.reachable(self.objs.active) { self.mesh.raycast(o, d) } else { None };
        self.hit_found(rect, p, o, d, found)
    }

    /// `hit` once the ray (`o`, `d`) has been cast: `found` is what it met on the object in hand.
    fn hit_found(&self, rect: Rect, p: Pos2, o: Vec3, d: Vec3, found: Option<(f32, u32)>) -> Option<Vec3> {
        let scale = self.object.matrix3.x_axis.length();
        found
            .filter(|(t, _)| {
                if !self.objs.many() {
                    return true;
                }
                let (wo, wd) = self.world_ray(rect, p);
                !self.covered_by_other(wo, wd, *t * scale)
            })
            .map(|(t, _)| o + d * t)
    }

    /// The object a click at this point of the view lands on: the nearest that shows solid.
    fn object_under(&self, rect: Rect, p: Pos2) -> Option<usize> {
        let (o, d) = self.world_ray(rect, p);
        self.pick_object(o, d).map(|(i, _)| i)
    }

    /// What the brush size can be right now: points on the screen, or units scaled to the model's reach in the world.
    fn size_range(&self) -> (f32, f32) {
        if self.world_size { sizemode::world_range(self.mesh.bounds().radius()) } else { sizemode::SCREEN }
    }

    /// How many world units one point is worth at `p` on the view: at the clay under it, or at the middle of the model where there's none.
    fn per_point(&self, rect: Rect, p: Pos2) -> f32 {
        let depth = self.hit(rect, p).map_or_else(|| self.ocam().depth_of(self.mesh.bounds().centre()), |h| self.ocam().depth_of(h));
        self.ocam().world_per_point(depth, rect.height())
    }

    /// How many points across the brush ring is at `p`. On the screen that's the size; in the world it follows the zoom (and the clay's depth there).
    fn ring_px(&self, rect: Rect, p: Pos2) -> f32 {
        if self.world_size { sizemode::ring_points(true, self.radius, self.per_point(rect, p)) } else { self.radius }
    }

    /// Switches the size between the screen and the world, holding the ring as it is on the clay at the middle of the view so it doesn't jump.
    fn set_world_size(&mut self, on: bool) {
        if on == self.world_size {
            return;
        }
        let rect = self.view_rect;
        let per_point = self.per_point(rect, rect.center());
        self.radius = sizemode::convert(on, self.radius, per_point, self.mesh.bounds().radius());
        self.world_size = on;
    }

    /// The size switch: a button beside the Size slider, and the same two choices when it or the word Size is right clicked.
    fn size_switch(&mut self, ui: &mut egui::Ui, label: egui::Response) {
        let (lo, hi) = self.size_range();
        let tip = if self.world_size {
            format!("Brush size in the world, {} (the same size on the clay at any zoom; {} and {}, or hold {} and drag across on the model). Click to keep it on the screen instead", self.size_label(true, self.radius), crate::keymap::hints(Action::SizeDown), crate::keymap::hints(Action::SizeUp), crate::keymap::hints(Action::Adjust))
        } else {
            format!("Brush size on the screen (the same number of points across at any zoom, so zooming in gives finer detail; {} and {}, or hold {} and drag across on the model). Right click Size or the World button to keep it in the world instead", crate::keymap::hints(Action::SizeDown), crate::keymap::hints(Action::SizeUp), crate::keymap::hints(Action::Adjust))
        };
        ui.add(egui::Slider::new(&mut self.radius, lo..=hi).logarithmic(true).show_value(false)).on_hover_text(tip);
        let mut world = self.world_size;
        let button = ui.toggle_value(&mut world, "World").on_hover_text("Keep the brush size in the world, so it stays the same size on the clay as you zoom, for hard surface work. Off keeps it on the screen, so zooming in gives finer detail");
        if world != self.world_size {
            self.set_world_size(world);
        }
        let mut chosen = None;
        // (Not on the slider itself: a right click there moves the handle.)
        label.context_menu_padded(|ui| size_menu(ui, world, &mut chosen));
        button.context_menu_padded(|ui| size_menu(ui, world, &mut chosen));
        if let Some(on) = chosen {
            self.set_world_size(on);
        }
    }

    /// The tool a stroke uses, fixed when it begins: Ctrl paints the mask and Shift smooths,
    /// whatever is picked (Ctrl wins when both are down). Alt, which inverts, is read per dab.
    fn stroke_tool(&self, ctx: &egui::Context) -> Tool {
        let m = ctx.input(|i| i.modifiers);
        if m.ctrl {
            Tool::Mask
        } else if m.shift {
            Tool::Smooth
        } else {
            self.tool
        }
    }

    /// What the pen is doing now, through the curves (a mouse is plain). A pen lifting off keeps what it last pressed, so the last
    /// dabs of a stroke (and the end of a tube) aren't laid at full size and strength as it leaves.
    fn current(&self) -> Reading {
        let pen = self.pen.status();
        if !pen.active {
            Reading::PLAIN
        } else if pen.sample.touching {
            self.through_curves(pen.sample.pressure, pen.sample.tilt)
        } else {
            Reading { at: None, ..self.pen_last.unwrap_or(Reading::PLAIN) }
        }
    }

    fn through_curves(&self, pressure: f32, tilt: [f32; 2]) -> Reading {
        Reading { strength: self.prefs.strength_at(pressure), size: self.prefs.size_at(pressure), tilt, at: None }
    }

    /// Takes what the pen reported since last frame, each reading through the curves, and gives
    /// the pen check its look. Call once a frame, before anything reads `readings`.
    fn take_readings(&mut self) {
        let pen_on = self.pen.status().active;
        let raw = self.pen.take_readings();
        self.meter.feed(&raw, Instant::now());
        if !pen_on {
            self.pen_last = None;
        }
        let mut readings = Vec::with_capacity(raw.len());
        for r in raw {
            let at = r.at.map(|a| Pos2::new(a[0], a[1]));
            let fresh = (pen_on && r.touching).then(|| self.through_curves(r.pressure, r.tilt));
            readings.push(strokepath::held(&mut self.pen_last, pen_on, fresh, at));
        }
        self.readings = readings;
    }

    /// The pretend pen: presses and eases off, leans round in a circle, and once in a while its
    /// pressure drops to nothing for a moment while it is still down, as a failing pen does.
    fn play_demo_pen(&self, ctx: &egui::Context) {
        let t = ctx.input(|i| i.time) as f32;
        self.pen.pretend("Huion Tablet Pen (demo)", 8192);
        let n = 8;
        for k in 0..n {
            let t = t + k as f32 / (n as f32 * 60.0);
            let hover = (t * 0.35).sin() > 0.8;
            let mut pressure = (0.5 - 0.5 * (t * 2.2).cos()) * 0.95;
            if (t % 3.4) > 3.2 {
                pressure = 0.0;
            }
            self.pen.push_reading(crate::pen::PenSample { pressure: if hover { 0.0 } else { pressure }, tilt: [0.6 * t.cos(), 0.6 * t.sin()], touching: !hover, ..Default::default() });
        }
        ctx.request_repaint();
    }

    /// The lean the pen has now in the model's space (the way its top points over the surface),
    /// when tilt steers the tip and the pen leans enough to tell.
    fn lean(&self, tilt: [f32; 2]) -> Option<Vec3> {
        let l = Vec2::new(tilt[0], tilt[1]);
        if !self.prefs.tilt || l.length() < penprefs::LEAN_MIN {
            return None;
        }
        let view = self.ocam().view();
        let (right, up) = (view.row(0).truncate(), view.row(1).truncate());
        // Tilting right is right on the screen, towards you is down it.
        Some((right * l.x - up * l.y).clamp_length_max(1.0))
    }

    /// Where a dab at `p` lands on the clay as it is now, and how big it is there.
    fn dab_site(&self, rect: Rect, p: Pos2, spot: &Spot) -> Option<(Vec3, f32)> {
        let centre = self.hit(rect, p)?;
        Some((centre, self.dab_radius(rect, centre, spot)))
    }

    /// How wide a dab at `centre` is in the model's space.
    fn dab_radius(&self, rect: Rect, centre: Vec3, spot: &Spot) -> f32 {
        let depth = self.ocam().depth_of(centre);
        sizemode::world_radius(self.world_size, self.radius * spot.size, self.ocam().world_per_point(depth, rect.height()))
    }

    /// `dab_site` for each of a frame's spots, the rays cast side by side (a ray looks at every page's box, which on a big model is about a tenth of a millisecond, and a frame has a dozen or more).
    fn dab_sites(&self, rect: Rect, spots: &[&Spot]) -> Vec<Option<(Vec3, f32)>> {
        use rayon::prelude::*;
        let rays: Vec<(Vec3, Vec3)> = spots.iter().map(|s| self.ray(rect, s.at)).collect();
        let mesh = &self.mesh;
        let found: Vec<Option<(f32, u32)>> = if self.objs.reachable(self.objs.active) { rays.par_iter().map(|&(o, d)| mesh.raycast(o, d)).collect() } else { vec![None; rays.len()] };
        spots
            .iter()
            .zip(rays)
            .zip(found)
            .map(|((spot, (o, d)), found)| {
                let centre = self.hit_found(rect, spot.at, o, d, found)?;
                Some((centre, self.dab_radius(rect, centre, spot)))
            })
            .collect()
    }

    /// One dab. `ahead` is the reach walked for it as its frame began, if there was one (see `Stroke::walks_ahead`), and `site` the place
    /// and radius that walk was made for (the pick is a ray down the tree, about a tenth of a millisecond on a big model, so it isn't made twice).
    fn dab_at(&mut self, rect: Rect, p: Pos2, invert: bool, spot: &Spot, boost: f32, site: Option<(Vec3, f32)>, ahead: Vec<Option<Reach>>) {
        let Some((centre, radius)) = site.or_else(|| self.dab_site(rect, p, spot)) else { return };
        let lean = self.lean(spot.tilt);
        let gain = self.active.as_ref().map_or(1.0, |a| self.gap_of(a.stroke.tool).1);
        if let Some(a) = &mut self.active {
            let strength = self.strengths[a.stroke.tool as usize] * spot.pressure;
            // Dabs merged to keep the frame in budget press harder, so the stroke lays what it would have.
            // Clay and Clay buildup's strength is the layer's height, so they go further instead (see `Stroke::merged`).
            let caps = a.stroke.tool.caps_height();
            let merged = (strength * boost).min(1.0).max(strength);
            // A tip laid at a wide spacing presses harder to stand up on its own (`Shape::gain`): Draw and Inflate take it as it is, the brushes that go
            // part of the way to a target (Smooth, Flatten) no further than the whole way.
            let gained = if matches!(a.stroke.tool, Tool::Draw | Tool::Inflate) { merged * gain } else { (merged * gain).min(1.0).max(merged) };
            let dab = Dab { centre, radius, strength: if caps { strength } else { gained }, invert };
            a.stroke.set_merged(if caps { boost * gain } else { 1.0 });
            a.stroke.set_lean(lean);
            if a.gpu {
                let job = a.stroke.gpu_dab(dab);
                if let Some(g) = &mut self.gpu {
                    g.push(job);
                }
            } else {
                a.stroke.dab_with(&mut self.mesh, dab, &mut self.dirty, ahead);
            }
        }
    }

    /// Whether a stroke of `tool` can run on the card: the model is big enough and whole there, and nothing about it or the stroke needs the processor.
    fn gpu_stroke_ok(&self, stroke: &Stroke, tool: Tool) -> bool {
        let (Some(g), Some(r)) = (&self.gpu, &self.renderer) else { return false };
        let Some(verts) = r.vertex_buffer() else { return false };
        stroke.gpu_ok()
            && self.mesh.tris.len() >= crate::gpubrush::threshold()
            && (!self.dyntopo.settings.on || matches!(tool, Tool::Mask | Tool::Grab))
            && !self.mesh.hide.any()
            && !crate::sculptlayers::has(&self.mesh)
            && g.ready(&self.mesh, verts)
    }

    /// Whether dabs dig: the brush is set to Dig on the tool bar, or Alt is held, or the pen's eraser end is on the clay and that is turned on.
    /// With Dig set, Alt (or the eraser) flips it back to building.
    fn inverting(&self, ctx: &egui::Context) -> bool {
        let tool = self.active.as_ref().map_or(self.tool, |a| a.stroke.tool);
        let flip = ctx.input(|i| i.modifiers.alt) || (self.prefs.eraser_inverts && self.active.as_ref().is_some_and(|a| a.eraser));
        flip != (tool.digs() && self.shapes.of(tool).dig)
    }

    /// A stroke of `tool` as the window's settings have it: symmetry, the auto masks, Lock plane, Trim, the colour, the set (a new one when none is in hand), the
    /// tip's shape, and the pin the History brush paints from. The window's press and a recipe's surface path both begin one this way.
    pub(super) fn fresh_stroke(&mut self, tool: Tool, pin: Option<std::sync::Arc<Vec<Vec3>>>) -> Stroke {
        let before = std::mem::take(&mut self.spare);
        let mut stroke = Stroke::begin(tool, &self.mesh, before);
        stroke.auto_mask(self.auto, &self.mesh);
        stroke.symmetry(self.sym.copies_in(self.object));
        stroke.lock_plane = self.lock_plane;
        stroke.trim = self.trim;
        stroke.paint = self.paint;
        stroke.shaped(self.shapes.of(tool).clone(), self.ocam().view().row(0).truncate());
        if let Some(pin) = pin {
            stroke.pinned(pin);
        }
        if tool == Tool::FaceSet {
            // Painting with no set in hand is painting a new one.
            if self.sets.current == 0 {
                self.sets.current = self.next_set();
            }
            stroke.set_id = self.sets.current;
        }
        stroke
    }

    fn begin_stroke(&mut self, ctx: &egui::Context, rect: Rect, p: Pos2) {
        let tool = self.stroke_tool(ctx);
        // A stroke on the card that is still waiting for its last pages to come back (the pen was lifted and put down again within a few frames)
        // is set to one side: its pages go into its own before picture as they come, and its undo step is kept once they are in. A new stroke on
        // the card waits on the card for them, so the press doesn't (it waited 20 to 60 ms at 21 million triangles); one that can't be there
        // waits here. (Any stroke still finishing from before that is finished first: one waits at most.)
        self.finish_now();
        if self.active.as_ref().is_some_and(|a| a.gpu) {
            if self.gpu.as_ref().is_some_and(|g| g.clean()) {
                self.end_stroke();
            } else if crate::gpubrush::supports(tool) {
                self.finishing = self.active.take();
                self.tips.drag = None;
            } else {
                if let (Some(g), Some(a)) = (&mut self.gpu, &mut self.active) {
                    g.flush_blocking(&mut self.mesh, Some(&mut a.stroke.before));
                }
                self.end_stroke();
            }
        }
        self.prim_commit();
        if !self.layers_allow_stroke(tool) {
            return;
        }
        // The History brush paints from the pin; with none it can use, it says why and the stroke doesn't begin.
        let pin = if tool == Tool::History {
            let Some(pin) = self.history_pin() else { return };
            Some(pin)
        } else {
            None
        };
        // The Stamp brush with no stamp picked says so, and opens the library on them.
        if tool == Tool::Stamp && !self.stamp_ready() {
            return;
        }
        let mut stroke = self.fresh_stroke(tool, pin);
        // Big enough models sculpt on the card where they can (`gpubrush.rs`), and take no dynamic topology there.
        let mut on_card = self.gpu_stroke_ok(&stroke, tool);
        if !on_card {
            self.finish_now();
        }
        if on_card {
            let shape = self.shapes.of(tool).clone();
            if tool == Tool::Mask {
                self.mesh.mask.ensure(self.mesh.pos.len());
            }
            if let Some(g) = &mut self.gpu {
                g.begin_stroke(&self.mesh, tool, &shape.weighing(), shape.stamp());
            }
            self.dab_ms = 0.05;
        } else {
            self.dyntopo_begin(&mut stroke, tool);
        }
        let mut grab_depth = 0.0;
        if tool.drags()
            && let Some(centre) = self.hit(rect, p)
        {
            grab_depth = self.ocam().depth_of(centre);
            let radius = sizemode::world_radius(self.world_size, self.radius, self.ocam().world_per_point(grab_depth, rect.height()));
            if tool == Tool::SnakeHook {
                stroke.hook_begin(centre, radius);
                stroke.grab_origin = centre;
            } else if on_card && let Some(job) = stroke.gpu_grab(&self.mesh, Dab { centre, radius, strength: 1.0, invert: false }) {
                if let Some(g) = &mut self.gpu {
                    g.push(job);
                }
            } else {
                // A grab too big for the card works here, so the last stroke's pages are all in first.
                on_card = false;
                self.finish_now();
                let ahead = self.rest.take(self.rev, self.objs.active);
                stroke.grab_with(&self.mesh, Dab { centre, radius, strength: 1.0, invert: false }, ahead.as_ref());
            }
        }
        let first = self.current();
        let spot = Spot { at: p, pressure: first.strength, size: first.size, tilt: first.tilt };
        let eraser = self.pen.status().sample.eraser && self.pen.status().active;
        self.active = Some(Active { stroke, walker: Walker::new(spot), grab_depth, lazy: Some(Lazy::new(p)), pen_spot: spot, eraser, gpu: on_card });
        if tool == Tool::Stamp {
            self.stamp_begin(ctx, rect, p, &spot);
        } else if !tool.drags() {
            let invert = self.inverting(ctx);
            self.dab_at(rect, p, invert, &spot, 1.0, None, Vec::new());
        }
    }

    /// Carries the stroke along every pointer position egui got this frame, not just the
    /// last, each with the pressure the pen reported for it, with dabs spaced a fraction of the
    /// brush apart along the path the pen took (see `strokepath`). With the stabiliser on, the
    /// brush follows those on a string (see `stabiliser`).
    fn continue_stroke(&mut self, ctx: &egui::Context, rect: Rect) {
        let points: Vec<Pos2> = ctx.input(|i| {
            let mut v: Vec<Pos2> = i.events.iter().filter_map(|e| if let egui::Event::PointerMoved(p) = e { Some(*p) } else { None }).collect();
            if v.is_empty()
                && let Some(p) = i.pointer.latest_pos()
            {
                v.push(p);
            }
            v
        });
        let invert = self.inverting(ctx);
        let Some(a) = &self.active else { return };
        if a.stroke.tool == Tool::Stamp {
            if let Some(&p) = points.last() {
                self.stamp_follow(ctx, p);
            }
            return;
        }
        if a.stroke.tool.drags() {
            let Some(&p) = points.last() else { return };
            let (o, d) = self.ray(rect, p);
            // Along the ray to the depth the grab began at.
            let along = a.grab_depth / d.dot(self.ocam().forward()).max(1e-4);
            let offset = o + d * along - a.stroke.grab_origin;
            let hook = a.stroke.tool == Tool::SnakeHook;
            let strength = self.strengths[a.stroke.tool as usize] * self.current().strength;
            let at = o + d * along;
            if a.gpu {
                if let Some(g) = &mut self.gpu {
                    g.push(crate::gpubrush::Job::Drag(offset));
                }
                return;
            }
            // A hook can take fewer, longer steps than the brushes that lay a line: the clay at its middle goes with it however far the step.
            let dabs = if hook { ((DAB_BUDGET_MS / self.dab_ms.max(1e-3)) as usize).clamp(3, strokepath::MAX_DABS_PER_FRAME) } else { 0 };
            let a = self.active.as_mut().unwrap();
            if hook {
                // The hook follows the pointer in the plane it began in, a few dabs a frame as the budget allows.
                let timed = Instant::now();
                let laid = a.stroke.hook_to(&mut self.mesh, at, strength, &mut self.dirty, dabs);
                if laid >= 4 {
                    self.dab_ms += (timed.elapsed().as_secs_f32() * 1000.0 / laid as f32 - self.dab_ms) * 0.3;
                }
                // Behind the pointer, it goes on catching up on the frames after even with the pen held still.
                if a.stroke.hook_behind() {
                    ctx.request_repaint();
                }
            } else {
                a.stroke.drag(&mut self.mesh, offset, &mut self.dirty);
            }
            return;
        }
        let spots = strokepath::spots(&points, &self.readings, self.current());
        self.lay_along(rect, spots, invert);
    }

    /// How far apart the stroke in hand lays its dabs, in radii, and how much harder each presses for it: the brush's own spacing when it stamps a tip
    /// (a row of separate stitches), the usual otherwise (`Shape::gap`).
    fn stroke_gap(&self) -> (f32, f32) {
        self.active.as_ref().map_or((crate::shape::USUAL_GAP, 1.0), |a| self.gap_of(a.stroke.tool))
    }

    /// `stroke_gap` for a brush.
    fn gap_of(&self, tool: Tool) -> (f32, f32) {
        if tool.takes_tip() && !tool.drags() {
            let shape = self.shapes.of(tool);
            (shape.gap(), shape.gain())
        } else {
            (crate::shape::USUAL_GAP, 1.0)
        }
    }

    /// Lays dabs along `spots` (the pen's path, steadied when the stabiliser is on).
    fn lay_along(&mut self, rect: Rect, mut spots: Vec<Spot>, invert: bool) {
        let px = spots.last().map_or(self.radius, |s| self.ring_px(rect, s.at));
        let spacing = (px * self.stroke_gap().0).max(1.0);
        if let Some(a) = self.active.as_mut() {
            if let Some(last) = spots.last() {
                a.pen_spot = *last;
            }
            // The string: the brush only moves once the pen pulls it tight.
            if let (Some(reach), Some(lazy)) = (self.prefs.reach(), a.lazy.as_mut()) {
                spots.retain_mut(|s| match lazy.follow(s.at, reach) {
                    Some(at) => {
                        s.at = at;
                        true
                    }
                    None => false,
                });
            }
        }
        let mut dabs = Vec::new();
        let max = strokepath::dabs_in(DAB_BUDGET_MS, self.dab_ms);
        self.active.as_mut().unwrap().walker.walk(&spots, spacing, px, max, &mut dabs);
        let timed = Instant::now();
        // With Topological on, every dab's reach along the surface is walked now, side by side, and each dab takes its own.
        // The dabs then land where the walks were made for (as the frame began), not picked again.
        let mut sites: Vec<Option<(Vec3, f32)>> = Vec::new();
        let mut ahead = match &self.active {
            Some(a) if self.auto.topological => {
                sites = self.dab_sites(rect, &dabs.iter().map(|(spot, _)| spot).collect::<Vec<_>>());
                a.stroke.walks_ahead(&self.mesh, &sites)
            }
            _ => (0..dabs.len()).map(|_| Vec::new()).collect(),
        };
        for (i, &(spot, boost)) in dabs.iter().enumerate() {
            self.dab_at(rect, spot.at, invert, &spot, boost, sites.get(i).copied().flatten(), std::mem::take(&mut ahead[i]));
        }
        // What a dab costs here and now (this card, this brush size, this mesh), for next frame's budget.
        if dabs.len() >= 4 {
            self.dab_ms += (timed.elapsed().as_secs_f32() * 1000.0 / dabs.len() as f32 - self.dab_ms) * 0.3;
        }
    }

    /// With the stabiliser's catch-up on, the brush finishes the stroke to where the pen lifted.
    /// A Snake hook a fast pull left behind the pointer is laid the rest of the way, whatever the stabiliser says.
    fn catch_up(&mut self, ctx: &egui::Context, rect: Rect) {
        if let Some(a) = &mut self.active
            && a.stroke.hook_behind()
        {
            a.stroke.hook_catch_up(&mut self.mesh, &mut self.dirty);
            return;
        }
        if !self.prefs.catch_up || self.prefs.reach().is_none() {
            return;
        }
        let Some(a) = &self.active else { return };
        let (Some(lazy), tool) = (a.lazy, a.stroke.tool) else { return };
        if tool.drags() || lazy.brush == a.pen_spot.at {
            return;
        }
        let spot = a.pen_spot;
        let invert = self.inverting(ctx);
        self.lay_along_to(rect, spot, invert);
    }

    /// One more spot straight to the pen, the string ignored.
    fn lay_along_to(&mut self, rect: Rect, spot: Spot, invert: bool) {
        let px = self.ring_px(rect, spot.at);
        let spacing = (px * self.stroke_gap().0).max(1.0);
        let mut dabs = Vec::new();
        let max = strokepath::dabs_in(DAB_BUDGET_MS, self.dab_ms);
        self.active.as_mut().unwrap().walker.walk(&[spot], spacing, px, max, &mut dabs);
        for &(s, boost) in &dabs {
            self.dab_at(rect, s.at, invert, &s, boost, None, Vec::new());
        }
    }

    fn end_stroke(&mut self) {
        // The last dabs are made the layer's own before the stroke's before picture is closed.
        self.layers_sync_stroke();
        // A stroke on the card is over once the card has sent back every page it changed (a few frames; the frames go on meanwhile).
        if self.active.as_ref().is_some_and(|a| a.gpu) {
            let Some(g) = &mut self.gpu else { return };
            if !g.clean() || self.finishing.is_some() {
                return;
            }
            // The card made every one of these points and normals itself, so they aren't sent again (a long stroke's pages went over in one frame, 244 ms at 21 million triangles).
        }
        let Some(a) = self.active.take() else { return };
        self.tips.drag = None;
        self.close_stroke(a);
    }

    /// The stroke set to one side by a press (see `finishing`), finished now: whatever pages it is still owed are waited for.
    fn finish_now(&mut self) {
        let Some(mut f) = self.finishing.take() else { return };
        if let Some(g) = &mut self.gpu {
            g.flush_blocking(&mut self.mesh, Some(&mut f.stroke.before));
        }
        self.close_stroke(f);
    }

    /// Keeps a finished stroke's undo step.
    fn close_stroke(&mut self, a: Active) {
        let tool = a.stroke.tool;
        let mut stroke = a.stroke;
        let topo = stroke.take_topo();
        let mut before = stroke.before;
        let reshaped = topo.as_ref().is_some_and(|t| t.splits + t.collapses + t.flips > 0);
        if !before.verts.is_empty() || !before.sets_tris.is_empty() {
            let step = Step::of(&mut before, topo.as_deref(), &self.mesh);
            self.keep_step(step);
            // A stroke that split or joined triangles says so in the timeline, so it is easy to tell from a plain one.
            self.history.label(if reshaped { format!("{}, dynamic topology", tool.name()) } else { tool.name().to_string() });
        }
        if let Some(t) = topo {
            if t.splits + t.collapses + t.flips > 0 {
                log::info!("dyntopo: {} splits, {} collapses and {} flips; last dab radius {:.4}, edge {:.4}; {} triangles", t.splits, t.collapses, t.flips, t.last.0, t.last.1, self.mesh.tris.len());
            }
            self.dyntopo.topo = t;
        }
        self.spare = before;
    }

    /// Adds an undo step (packed on the worker, the oldest let go when the budget is spent).
    fn keep_step(&mut self, step: Step) {
        // A stroke (or a pose that isn't the skeleton's) moves points the skeleton didn't: Rest pose keeps what it did to them.
        if !step.pos.is_empty() && self.gizmo.skel.pending_pose().is_none() {
            self.skel_sculpted(&step.verts);
        }
        self.history.push(step, &self.mesh);
        self.files.changed();
    }

    /// Adds the undo step for triangles just hidden or shown.
    fn keep_hide(&mut self, change: crate::hide::Change) {
        self.history.push_hide(change);
        self.files.changed();
    }

    /// Something from the Mask menu or a shortcut.
    fn mask_ask(&mut self, ask: Ask) {
        // Nothing of this object changes, so it works on a locked one too.
        if ask == Ask::Extract {
            self.extract_toggle();
            return;
        }
        if self.history.busy() || self.swapping() {
            return;
        }
        // Showing everything again changes what's hidden too, so it's no use on an object that can't be changed.
        if !self.editable() {
            return;
        }
        if ask == Ask::Clear {
            if let Some(step) = self.mask_tools.clear(&mut self.mesh, &mut self.dirty) {
                self.keep_step(step);
            }
        } else if ask == Ask::ShowAll {
            if let Some(change) = self.mask_tools.show_all(&mut self.mesh, &mut self.dirty) {
                self.keep_hide(change);
            }
        } else {
            self.mask_tools.begin(&self.mesh, ask);
        }
    }

    /// Paints the whole model the brush's colour (`Some`), or rubs all the paint off (`None`), where the mask leaves it free: one undo step.
    pub(super) fn paint_fill(&mut self, rgb: Option<[u8; 3]>) {
        if self.history.busy() || self.swapping() || !self.editable() || self.mask_tools.busy() {
            return;
        }
        if let Some(step) = crate::colour::fill(&mut self.mesh, &mut self.dirty, rgb) {
            self.keep_step(step);
        }
    }

    /// Asks for an undo or a redo of the whole scene's (see `journal.rs`); `history_frame` does it this frame, or when the model is free.
    fn undo(&mut self, redo: bool) {
        // A shape still being edited is made clay first, so undo takes it back rather than what was before it.
        self.prim_commit();
        // A press while the model is busy (a stroke in hand, a level or a remesh still going in, the card taking a big mesh) isn't lost: it waits and goes in when the model is free.
        self.objs.journal.press(redo);
    }

    /// Whether the model can take an undo or redo now.
    pub(super) fn undo_free(&self) -> bool {
        self.active.is_none() && self.finishing.is_none() && self.gizmo.live_is_none() && !self.swapping() && !self.layers.busy() && !self.mask_tools.busy()
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        // Read every frame, so a press while typing in a box isn't taken for a new one afterwards.
        let mut pad = self.numpad.pressed();
        let (pen_presses, pen_down) = self.pen.take_buttons();
        if !ctx.input(|i| i.focused) {
            pad.clear();
        }
        // The key editor listens to a key (or a pad key or a pen button) that is to be given to an action, and nothing acts while it does.
        let listening = self.keysui.listening();
        self.keysui.hear(&pad, &pen_presses);
        self.keys.begin_frame(if listening { Vec::new() } else { pad.clone() }, if listening { Vec::new() } else { pen_presses }, if listening { Vec::new() } else { pen_down });
        // A pad key also reaches egui as the row's key (or the sign's), which would act as well; it is taken away here.
        for (p, _) in &pad {
            if let Some(key) = crate::keymap::pad_egui_key(*p).filter(|_| *p < 10 || self.keys.pad_is_bound(*p)) {
                ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Key { key: k, .. } if *k == key)));
            }
        }
        if ctx.egui_wants_keyboard_input() || listening || crate::modal::is_open(ctx) {
            return;
        }
        if self.keys.fired(ctx, Action::Keys) {
            self.keysui.open = !self.keysui.open;
        }
        self.camera_numpad(ctx);
        self.levels_keys(ctx);
        self.remesh_keys(ctx);
        self.prim_keys(ctx);
        self.compose_keys(ctx);
        self.curve_keys(ctx);
        // Redo first: it is asked for with Ctrl+Y too, and a press is taken once.
        let (redo, undo) = (self.keys.fired(ctx, Action::Redo), self.keys.fired(ctx, Action::Undo));
        if undo {
            self.undo(false);
        }
        if redo {
            self.undo(true);
        }
        if self.keys.fired(ctx, Action::MaskInvert) {
            self.mask_ask(Ask::Invert);
        }
        if self.keys.fired(ctx, Action::MaskClear) {
            self.mask_ask(Ask::Clear);
        }
        // Hiding: one key hides what isn't masked, another what is, a third shows it all.
        for (action, ask) in [(Action::HideUnmasked, Ask::HideUnmasked), (Action::HideMasked, Ask::HideMasked), (Action::ShowAll, Ask::ShowAll)] {
            if self.keys.fired(ctx, action) {
                self.mask_ask(ask);
            }
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.cut.tool.cancel();
            self.mask_tools.hide_arm = None;
        }
        for t in Tool::ALL {
            if self.keys.fired(ctx, Action::Tool(t)) {
                self.tool = t;
            }
        }
        // The gizmo goes on or away; with it on, a second key swaps placing the object for posing the clay.
        if self.keys.fired(ctx, Action::Gizmo) {
            self.gizmo.on = !self.gizmo.on;
            self.gizmo.arming = false;
        }
        if self.keys.fired(ctx, Action::GizmoPose) && self.gizmo.on {
            self.gizmo.pose = !self.gizmo.pose;
        }
        if self.keys.fired(ctx, Action::MirrorX) {
            self.sym.mirror[0] = !self.sym.mirror[0];
        }
        if self.keys.fired(ctx, Action::LookNext) {
            self.view.look = self.view.look.step(false);
        }
        if self.keys.fired(ctx, Action::LookPrev) {
            self.view.look = self.view.look.step(true);
        }
        if self.keys.fired(ctx, Action::Wire) {
            self.view.wire = !self.view.wire;
        }
        if self.keys.fired(ctx, Action::Silhouette) {
            self.view.silhouette = !self.view.silhouette;
        }
        if self.keys.fired(ctx, Action::SizeDown) {
            self.radius = (self.radius / 1.15).max(self.size_range().0);
        }
        if self.keys.fired(ctx, Action::SizeUp) {
            self.radius = (self.radius * 1.15).min(self.size_range().1);
        }
        if self.keys.fired(ctx, Action::Stats) {
            self.show_stats = !self.show_stats;
        }
        self.tips_keys(ctx);
        if self.keys.fired(ctx, Action::Frame) {
            let b = scene::placed_bounds(&self.mesh, self.object);
            self.cam.frame(b.centre(), b.radius());
        }
    }

    /// The top bar holds the menus, the pen, symmetry, the gizmo and undo; the brush in hand's settings are in the bar under it (`app/toolbar.rs`) and the brushes in their own panel over the view (`toolpanel.rs`), so adding a brush or a menu entry never widens it.
    fn top_bar(&mut self, ui: &mut egui::Ui) {
        // The menus run out of room before anything else does: when the bar drawn in full is wider than the window (as it is under about 1500 points, and always on a small pen display) they fold under one Menu.
        let full = self.screen.bar_fits(ui.available_width());
        if !full {
            ui.spacing_mut().slider_width = 64.0;
            ui.spacing_mut().item_spacing.x = 6.0;
        }
        let start = ui.cursor().min.x;
        ui.horizontal_centered(|ui| {
            if full {
                ui.label(egui::RichText::new("Barro").font(theme::semibold(16.0)).color(pal().text));
                self.top_menus(ui);
            } else {
                let menu = ui.menu("Menu", |ui| self.top_menus(ui));
                menu.response.on_hover_text("File, Masking, Auto-mask, Levels, Remesh, Cut, Curves, Boolean, Print, View and Help");
            }
            ui.add_space(16.0);
            // Pen settings: pressure curves, tilt, the stabiliser, and a check that the pen works. The dot says something is set.
            let set = self.prefs != PenPrefs::default();
            let pen = ui.toggle_value(&mut self.pen_open, if set { "Pen \u{2022}" } else { "Pen" });
            pen.clone().on_hover_text("Pen settings: pressure curves, tilt, the stabiliser, and a check that your pen is working");
            self.pen_button = pen.rect;
            ui.add_space(8.0);
            let sym = ui.menu(if self.sym.is_on() { "Symmetry \u{2022}" } else { "Symmetry" }, |ui| sym_ui::menu(ui, &mut self.sym));
            sym.response.on_hover_text("Sculpt more than one place at once: mirror across X, Y or Z, or copy round an axis (X mirrors)");
            ui.add_space(8.0);
            let tf_label = if self.gizmo.on { "Gizmo \u{2022}" } else { "Gizmo" };
            let tf = ui.toggle_value(&mut self.gizmo.on, tf_label);
            tf.on_hover_text(crate::keymap::with_key("Move, turn and scale the object, or pose the clay the mask leaves free", Action::Gizmo));
            ui.add_space(8.0);
            self.undo_buttons(ui);
            // How wide the bar is when drawn in full, kept for the frames when it is folded.
            if full {
                self.screen.bar_need = ui.min_rect().max.x - start + 4.0;
            }
        });
    }

    /// The menus along the top bar, or in its one Menu when they don't fit.
    fn top_menus(&mut self, ui: &mut egui::Ui) {
        self.file_menu(ui);
        let masked = !self.mesh.mask.is_empty();
        let hidden = self.mesh.hide.any();
        let menu = ui.menu(if masked || hidden || self.mesh.sets.any() || self.mask_tools.busy() { "Masking \u{2022}" } else { "Masking" }, |ui| {
            if let Some(ask) = self.mask_tools.menu(ui, !masked, hidden) {
                self.mask_ask(ask);
                ui.close();
            }
            self.sets_menu(ui);
        });
        menu.response.on_hover_text("Protect parts of the model from the brushes (invert, grow, blur, box and lasso), hide parts of it, or divide it into face sets to work on one part at a time");
        let auto = ui.menu(if self.auto.is_on() { "Auto-mask \u{2022}" } else { "Auto-mask" }, |ui| self.auto_menu(ui));
        auto.response.on_hover_text("Let each stroke protect what it shouldn't touch, without painting the mask");
        self.levels_menu(ui);
        self.remesh_menu(ui);
        self.cut_menu(ui);
        self.curve_menu(ui);
        self.rig_menu(ui);
        self.boolean_menu(ui);
        self.print_menu(ui);
        self.view_menu(ui);
        self.help_menu(ui);
    }

    /// The **Help** menu: for now the credits for the models Barro ships that others made.
    fn help_menu(&mut self, ui: &mut egui::Ui) {
        let menu = ui.menu("Help", |ui| {
            if ui.button("Credits...").on_hover_text("Who made the starter models, where they came from and the licence each comes under").clicked() {
                self.credits.open = true;
                ui.close();
            }
        });
        menu.response.on_hover_text("Credits for the models Barro ships");
    }

    /// The auto-masks: the back of a surface, reach along the surface, or only hollows, or only ridges. Cavity and peaks
    /// are one choice, since nothing is both.
    fn auto_menu(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.auto.backface, "Backface").on_hover_text("Keep the brush off clay that faces away from the surface under it: the back of an ear, the far side of cloth");
        ui.checkbox(&mut self.auto.topological, "Topological").on_hover_text("Measure the brush's reach along the surface instead of through the air, so Grab on one finger never pulls the next, and the upper lip can be worked without the lower");
        ui.checkbox(&mut self.auto.face_set, "Face set border").on_hover_text("Keep the brush inside the face set it began in, so a stroke stops at the border of the part (paint sets with the Face set brush, G)");
        for (curve, name, tip) in [
            (Curve::Cavity, "Cavity", "Work only in the hollows and creases"),
            (Curve::Peaks, "Peaks", "Work only on the ridges and bumps"),
        ] {
            let on = self.auto.curve == curve;
            if ui.selectable_label(on, name).on_hover_text(tip).clicked() {
                self.auto.curve = if on { Curve::Off } else { curve };
            }
        }
        ui.separator();
        if ui.add_enabled(self.auto.is_on(), egui::Button::new("All off")).clicked() {
            self.auto = Auto::default();
            ui.close();
        }
    }

    /// What's left on that changes how a stroke lands, as the pills over the view show it.
    fn pill_list(&self) -> (Vec<Pill>, Vec<Switch>) {
        let (mut pills, mut which) = (Vec::new(), Vec::new());
        if self.sym.is_on() {
            pills.push(Pill { label: self.sym.label(), tip: "Every dab lands in each of its copies. Click to turn symmetry off (X turns the X plane on or off)" });
            which.push(Switch::Symmetry);
        }
        if self.auto.backface {
            pills.push(Pill { label: "Backface".into(), tip: "Strokes skip clay facing away from the brush. Click to turn it off" });
            which.push(Switch::Backface);
        }
        if self.auto.topological {
            pills.push(Pill { label: "Topological".into(), tip: "Reach is measured along the surface, not through the air. Click to turn it off" });
            which.push(Switch::Topological);
        }
        if self.auto.face_set {
            pills.push(Pill { label: "Face set border".into(), tip: "Strokes stay inside the face set they began in. Click to turn it off" });
            which.push(Switch::FaceSet);
        }
        match self.auto.curve {
            Curve::Cavity => {
                pills.push(Pill { label: "Cavity".into(), tip: "Strokes only work the hollows. Click to turn it off" });
                which.push(Switch::Curve);
            }
            Curve::Peaks => {
                pills.push(Pill { label: "Peaks".into(), tip: "Strokes only work the ridges. Click to turn it off" });
                which.push(Switch::Curve);
            }
            Curve::Off => {}
        }
        if self.prefs.reach().is_some() {
            pills.push(Pill { label: "Stabiliser".into(), tip: "The brush trails the pen on a string. Click to turn it off" });
            which.push(Switch::Stabiliser);
        }
        if let Some(p) = self.mask_tools.hide_arm {
            let label = if p == Pick::Lasso { "Hide: draw a lasso" } else { "Hide: drag a box" };
            pills.push(Pill { label: label.into(), tip: "Drag in the view to hide what the outline covers of the visible surface. Click to put it away (Esc)" });
            which.push(Switch::HideArm);
        }
        if self.mesh.hide.any() {
            let share = crate::hide::share(&self.mesh) * 100.0;
            let label = if share < 1.0 { "Hidden <1%".to_string() } else { format!("Hidden {:.0}%", share) };
            pills.push(Pill { label, tip: "Part of the model is hidden, and out of reach of the brushes. Click to show it all (undo brings the hiding back)" });
            which.push(Switch::Hidden);
        }
        if self.world_size {
            pills.push(Pill { label: "World size".into(), tip: "The brush stays the same size on the clay as you zoom, not on the screen. Click to keep it on the screen instead" });
            which.push(Switch::WorldSize);
        }
        if let Some(label) = self.dyntopo_pill() {
            pills.push(Pill { label, tip: "Triangles are added under the brush where you work, and taken away where they're smaller than they need to be. Click to turn it off" });
            which.push(Switch::Dyntopo);
        }
        if self.refs.moving.is_some() {
            pills.push(Pill { label: "Moving a picture".into(), tip: "Drag in the view to slide the reference picture, Ctrl+drag to resize it. Click to stop (Esc)" });
            which.push(Switch::RefMove);
        }
        (pills, which)
    }

    /// The **View** menu: the look, and the silhouette, wireframe and corner toggles. A dot says one of those is on.
    fn view_menu(&mut self, ui: &mut egui::Ui) {
        let on = self.view.silhouette || self.view.wire || self.view.corner;
        let menu = ui.menu(if on { "View \u{2022}" } else { "View" }, |ui| {
            ui.set_min_width(170.0);
            ui.label(egui::RichText::new(format!("Look ({}, {} for the one before)", crate::keymap::hints(Action::LookNext), crate::keymap::hints(Action::LookPrev))).font(theme::medium(11.5)).color(pal().text_3));
            for look in Look::ALL {
                ui.selectable_value(&mut self.view.look, look, look.name()).on_hover_text(look.about());
            }
            ui.separator();
            ui.add(egui::Checkbox::new(&mut self.view.silhouette, "Silhouette")).on_hover_text(crate::keymap::with_key("The model pure black against a light ground", Action::Silhouette));
            self.smooth_ui(ui);
            self.gpu_brush_ui(ui);
            ui.add(egui::Checkbox::new(&mut self.view.wire, "Wireframe")).on_hover_text(crate::keymap::with_key("Triangle edges over the model (a model made by Quad retopology shows its quads, with their diagonals left out); they fade out where triangles get tiny", Action::Wire));
            let mut tinted = !self.sets.off;
            if ui.add(egui::Checkbox::new(&mut tinted, "Face sets")).on_hover_text("Tint each face set a colour of its own, softly, in every lit look (the Face set brush shows them whatever this says)").changed() {
                self.sets.off = !tinted;
            }
            ui.add(egui::Checkbox::new(&mut self.view.corner, "Whole model in the corner")).on_hover_text(format!("A small black silhouette of the whole model, turned the way you look, with a box for what the view covers. Click it to frame the model{}", crate::keymap::paren(Action::Frame)));
            self.units_menu(ui);
            self.camera_menu(ui);
            ui.separator();
            self.screen_menu(ui);
            if ui.add(egui::Button::new("Keys and navigation...").shortcut_text(crate::keymap::hint(Action::Keys).unwrap_or_default())).on_hover_text("Every key and pen button, changed by pressing the new one, and how the mouse, pen and fingers move the view").clicked() {
                self.keysui.open = true;
                ui.close();
            }
        });
        menu.response.on_hover_text("How the model looks: its lighting, silhouette, wireframe and the corner view");
    }

    /// The stabiliser's string, when the brush trails the pen on one, and where the brush is: the pen's place, or the end of the string.
    fn brush_place(&self, ui: &egui::Ui, pen: Pos2) -> Pos2 {
        let painter = ui.painter();
        if let Some(a) = &self.active
            && let (Some(reach), Some(lazy)) = (self.prefs.reach(), a.lazy)
        {
            if let Some([from, to]) = lazy.string(pen, reach) {
                painter.line_segment([from, to], Line::new(3.0, Color32::from_black_alpha(90)));
                painter.line_segment([from, to], Line::new(1.2, penprefs::string_colour()));
                painter.circle(to, 3.0, penprefs::string_colour(), Line::new(1.0, Color32::from_black_alpha(120)));
            }
            return lazy.brush;
        }
        pen
    }

    /// The flat ring on the screen, for where the brush is off the model (a stroke carried past its edge). While the pen is down it
    /// shows what the pressure gives (a disc the size it makes), and leans into an ellipse when tilt steers.
    fn flat_ring(&self, ui: &egui::Ui, at: Pos2, ring: f32, col: Color32) {
        let painter = ui.painter();
        let pen_state = self.pen.status();
        let down = pen_state.active && pen_state.sample.touching;
        let tilt = if self.prefs.tilt && pen_state.active { pen_state.sample.tilt } else { [0.0, 0.0] };
        if down {
            let size = self.prefs.size_at(pen_state.sample.pressure);
            let fill = col.gamma_multiply(0.15 + 0.35 * self.prefs.strength_at(pen_state.sample.pressure));
            painter.add(egui::Shape::convex_polygon(penprefs::ring_points(at, ring * size, tilt), fill, Line::NONE));
        }
        painter.add(egui::Shape::closed_line(penprefs::ring_points(at, ring, tilt), Line::new(1.5, col)));
    }

    /// Where the brush lands at `h` on the clay: how far it reaches, which way the clay faces under it, and which way its square tip
    /// and the pen's lean point (Clay buildup turns with the pen's lean, else with the stroke's heading).
    fn landing(&self, rect: Rect, h: Vec3, tool: Tool) -> surfring::Spot {
        let radius = sizemode::world_radius(self.world_size, self.radius, self.ocam().world_per_point(self.ocam().depth_of(h), rect.height()));
        let (normal, bend) = surfring::footprint(&self.mesh, h, radius).unwrap_or_else(|| (self.ocam().towards_eye(h), None));
        let pen = self.pen.status();
        let lean = if pen.active { self.lean(pen.sample.tilt) } else { None };
        let heading = self.active.as_ref().and_then(|a| a.stroke.heading());
        // A tip turns the way a stroke would turn it: with the pen's lean, else the heading, else square to the view.
        let stamping = self.shapes.tip_of(tool).is_some() || (tool == Tool::Stamp && self.tips.stamp.is_some());
        let way = if tool == Tool::ClayBuildup {
            lean.or(heading)
        } else if tool == Tool::Stamp {
            // A stamp dragged out is turned the way it was dragged; otherwise it is square to the view (or leans with the pen).
            self.stamp_dragging().and_then(|(_, _, along)| along).or(lean).or(Some(self.ocam().view().row(0).truncate()))
        } else if stamping {
            match self.shapes.of(tool).spin {
                crate::shape::Spin::View => Some(self.ocam().view().row(0).truncate()),
                crate::shape::Spin::Stroke => lean.or(heading).or(Some(self.ocam().view().row(0).truncate())),
            }
        } else {
            heading
        };
        surfring::Spot { centre: h, normal, radius, way, lean: lean.filter(|_| matches!(tool, Tool::ClayBuildup | Tool::Flatten) || stamping), bend, mirrored: false }
    }

    /// The ring's mode: from Alt and the tool, or for Face sets the colour of the set it paints (brass for the plain first set).
    fn ring_mode(&self, tool: Tool, invert: bool) -> surfring::Mode {
        if tool == Tool::FaceSet {
            let [r, g, b] = crate::faceset::colour_of(self.sets.current);
            return surfring::Mode::Set(if self.sets.current == 0 { pal().accent } else { Color32::from_rgb(r, g, b) });
        }
        surfring::Mode::of(tool, invert)
    }

    /// How the ring is dressed for `tool`: its mode from Alt and the tool, the square for Clay buildup and, while the pen presses, the size and strength it gives.
    fn ring_look(&self, tool: Tool, invert: bool) -> surfring::Look {
        let pen = self.pen.status();
        let pressed = (pen.active && pen.sample.touching).then(|| (self.prefs.size_at(pen.sample.pressure), self.prefs.strength_at(pen.sample.pressure)));
        let shape = self.shapes.of(tool);
        // The ring's soft inside follows the falloff (the usual one's layers are the ones it always had).
        let rings = if tool.takes_falloff() && shape.falloff.profile() != Some(crate::shape::Profile::Smooth) { [shape.falloff.reach(0.2), shape.falloff.reach(0.5), shape.falloff.reach(0.83)] } else { surfring::USUAL_RINGS };
        surfring::Look { mode: self.ring_mode(tool, invert), square: tool == Tool::ClayBuildup, pressed, rings, tip: self.shapes.tip_of(tool).map(|t| t.stamp.preview()).or_else(|| (tool == Tool::Stamp).then(|| self.stamp_preview()).flatten()) }
    }

    fn viewport(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        let rect = ui.max_rect();
        self.view_rect = rect;
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        let ctx = ui.ctx().clone();
        // A question or message up over everything holds the clay and the view still until it's answered.
        let blocked = crate::modal::is_open(&ctx);
        let hover = ctx.input(|i| i.pointer.hover_pos()).filter(|p| rect.contains(*p) && !blocked);
        // A right click on the model picks the set it's on and opens what can be done with it; a right drag still turns the view.
        let quick_busy = self.quick.busy(Instant::now());
        if resp.secondary_clicked() && !quick_busy && !(self.brushes.over || (self.objpanel.over || self.layers.panel.over)) {
            self.sets.target = hover.and_then(|p| self.set_under(rect, p));
            if let Some(t) = self.sets.target {
                self.sets.current = t;
            }
        }
        if !quick_busy {
            resp.context_menu_padded(|ui| self.sets_context(ui));
        }

        // Start: sculpt on the model, move the view off it (so a pen alone can do both).
        let (pressed, down, space) = ctx.input(|i| (i.pointer.button_pressed(egui::PointerButton::Primary), i.pointer.button_down(egui::PointerButton::Primary), i.key_down(egui::Key::Space)));
        let started = Instant::now();
        let mods = ctx.input(|i| i.modifiers);
        // What moves the pointer, which the navigation preset may treat differently, and two fingers on the view, which slide and pinch it and never sculpt.
        self.touch.update(&ctx);
        let device = if self.touch.any() { Device::Touch } else if self.pen.status().active { Device::Pen } else { Device::Mouse };
        let gesture = ctx.input(|i| i.multi_touch()).is_some_and(|m| rect.contains(m.center_pos));
        let (pressed, down) = (pressed && !gesture && !blocked, down && !gesture);
        let kmods = crate::keymap::Mods::of(&mods);
        let preset = self.nav_preset();
        // Hold Q and move: size across, strength up and down. The stroke and the view's turning stand aside while it's held.
        let held = adjust::Frame {
            key_down: self.keys.held(&ctx, Action::Adjust) && !ctx.egui_wants_keyboard_input(),
            pointer: ctx.input(|i| i.pointer.latest_pos()),
            may_begin: hover.filter(|_| mods.is_none() && !(self.brushes.over || (self.objpanel.over || self.layers.panel.over)) && self.active.is_none() && self.nav.is_none() && !self.mask_tools.dragging() && !self.history.busy() && !self.swapping() && !self.picture.holding()),
            cancel: ctx.input(|i| i.key_pressed(egui::Key::Escape) || i.pointer.button_pressed(egui::PointerButton::Secondary)),
            range: self.size_range(),
        };
        if let Some((size, strength)) = self.adjust.update(&held, self.radius, self.strengths[self.tool as usize]) {
            self.radius = size;
            self.strengths[self.tool as usize] = strength;
        }
        // The quick menu holds the pointer too: a press, a turn of the view and the right click its button sends all stand aside while it is up and a moment after.
        let adjusting = self.adjust.active() || self.quick.busy(Instant::now());
        let pressed = pressed && !adjusting;
        // The gizmo takes a press that lands on one of its handles (or sets its pivot), before a stroke or the view can.
        let gizmo_took = pressed && resp.hovered() && hover.is_some_and(|p| self.gizmo_press(rect, p));
        let pressed = pressed && !gizmo_took;
        self.pose_tick(&ctx);
        self.gizmo_frame(&ctx, rect);
        self.rig_frame(&ctx, rect);
        // Painting the mask with a box or lasso: Ctrl and the Mask menu's pick, or Ctrl+Shift for a box from anywhere.
        let masking = mods.ctrl || self.tool == Tool::Mask;
        let selecting = masking && (self.mask_tools.pick != Pick::Brush || (mods.ctrl && mods.shift));
        // Hiding: a box or lasso armed from the menu, or its key held (H for a box, Shift+H for a lasso).
        let (hold_box, hold_lasso) = (self.keys.held(&ctx, Action::HideBox), self.keys.held(&ctx, Action::HideLasso));
        let hiding = self.mask_tools.hide_arm.is_some() || hold_box || hold_lasso;
        let hide_lasso = self.mask_tools.hide_arm == Some(Pick::Lasso) || hold_lasso;
        // A key or a pen button held for the view (a turn, a slide or a zoom): the drag moves the view wherever it begins.
        let held_nav = [(Action::NavOrbit, Nav::Orbit), (Action::NavPan, Nav::Pan), (Action::NavZoom, Nav::Zoom)].into_iter().find(|(a, _)| self.keys.held(&ctx, *a)).map(|(_, n)| n);
        if pressed && resp.hovered() {
            // Taking hold of the view stops a swing that's under way where it is.
            self.cam.cancel_snap();
        }
        if pressed && resp.hovered()
            && let Some(p) = hover
        {
            if let Some(n) = held_nav {
                self.nav = Some(n);
                self.nav_alt = false;
            } else if preset.takes_press(device) {
                // A finger in Nomad's way turns the view and never sculpts.
                self.nav = Some(Nav::Orbit);
                self.nav_alt = false;
            } else if self.refs.moving.is_some() && self.refs_press(space) {
                // A picture is being moved: the drag slides it (the drag itself is below).
            } else if (masking && self.mask_tools.busy()) || self.history.busy() || self.swapping() || self.remesh_holding() {
                // The mask is being worked on, or undo is rebuilding the model; wait for it.
            } else if hiding && !space {
                if self.editable() {
                    self.mask_tools.press(p, hide_lasso, true);
                }
            } else if selecting && !space {
                if self.editable() {
                    self.mask_tools.press(p, self.mask_tools.pick == Pick::Lasso && !(mods.ctrl && mods.shift), false);
                }
            } else if !space && mods.shift && mods.alt && self.objs.many() && self.object_under(rect, p).is_some() {
                // Shift+Alt on another object makes it the one the brushes work on.
                if let Some(i) = self.object_under(rect, p) {
                    self.activate(i);
                }
            } else if !space && self.curve_kind().is_none() && self.editable() && self.printcut_press(rect, p) {
                // (A curve tool's press is its own, and asking the clay in hand would say it is hidden when it is hidden to trace.)
                // A peg or a drain hole is being placed by a click.
            } else if self.tool == Tool::Cut && !space && !self.gizmo.on {
                // The Cut tool: the drag draws an outline to cut along, and nothing sculpts.
                if self.editable() {
                    self.cut.tool.press(p);
                }
            } else if self.tool == Tool::Lines && !space && !self.gizmo.on && self.lines_press(rect, p, mods.alt) {
                // The Lines tool: the press took hold of the model (or took a line away), and nothing sculpts.
            } else if self.tool == Tool::Lines && !space && !self.gizmo.on {
                // Off the model: the view turns, as it does anywhere the tool has no use for a press.
                self.nav = preset.off_model(device, kmods);
                self.nav_alt = mods.alt;
            } else if self.tool == Tool::Rig && !space && !self.gizmo.on && self.rig_press(&ctx, rect, p) {
                // The Rig tool: the press took hold of a part of the body (or was a click of the guided way), and nothing sculpts.
            } else if self.tool == Tool::Rig && !space && !self.gizmo.on {
                // Off the body: the view turns, as it does anywhere the tool has no use for a press.
                self.nav = preset.off_model(device, kmods);
                self.nav_alt = mods.alt;
            } else if self.curve_kind().is_some() && !space && !self.gizmo.on {
                // The Tube, the Lathe and Trace: the drag draws or moves points of a curve, and nothing sculpts. What they make is an
                // object of its own, so the one in hand may be hidden, ghosted or locked (hidden, most likely, to trace a picture behind it).
                self.curve_press(rect, p, mods.ctrl, mods.alt);
            } else if self.tips.cutting && !space && !self.gizmo.on {
                // Picking a square of the model to keep as a stamp: the press takes it, and nothing sculpts.
                self.tips_cut_press(&ctx, rect, p);
            } else if !space && (!self.gizmo.on || masking) && self.hit(rect, p).is_some() {
                if self.editable() {
                    self.begin_stroke(&ctx, rect, p);
                }
            } else if !space && self.objs.many() && self.object_under(rect, p).is_some_and(|i| i != self.objs.active) {
                self.files.say("That's another object. Shift+Alt click it, or pick it in the Objects panel, to work on it");
                self.nav = preset.off_model(device, kmods);
                self.nav_alt = mods.alt;
            } else {
                self.nav = preset.off_model(device, kmods);
                self.nav_alt = mods.alt;
            }
        } else if down && self.active.is_some() {
            self.continue_stroke(&ctx, rect);
        }
        self.refs_drag(&ctx, rect);
        if self.mask_tools.dragging() {
            if let Some(p) = ctx.input(|i| i.pointer.latest_pos()) {
                self.mask_tools.drag_to(p);
            }
            if !down {
                self.mask_tools.release(&self.mesh, &self.ocam(), rect, mods.alt);
            }
        }
        if self.cut.tool.dragging() {
            if let Some(p) = ctx.input(|i| i.pointer.latest_pos()) {
                self.cut.tool.drag_to(p);
            }
            if !down && let Some(drawn) = self.cut.tool.release() {
                self.cut_drawn(&ctx, rect, drawn, mods.alt);
            }
        }
        if self.lines.dragging() {
            let at = ctx.input(|i| i.pointer.latest_pos()).unwrap_or(rect.center());
            self.lines_drag(rect, at, down);
        }
        if self.curve.dragging() {
            let at = ctx.input(|i| i.pointer.latest_pos()).unwrap_or(rect.center());
            self.curve_drag(rect, at, down);
        }
        self.stamp_tick(&ctx);
        if !down {
            self.catch_up(&ctx, rect);
            // A recipe's surface stroke has no pointer to hold down: it is laid over several frames and ends when its last dab is in.
            if self.stamp_release(&ctx) && !self.recipe_laying() {
                self.end_stroke();
            }
            if self.nav.is_some() && !ctx.input(|i| i.pointer.any_down()) {
                self.nav = None;
            }
        }
        self.stats.brush_ms = started.elapsed().as_secs_f32() * 1000.0;

        // The view: right drag turns, middle drag pans, the wheel zooms, plus the primary
        // drags begun off the model.
        let delta = ctx.input(|i| i.pointer.delta());
        let pivot = self.scene_bounds().centre();
        let depth = self.cam.depth_of(pivot);
        // ZBrush's Alt-then-let-go: a slide that began with Alt turns into a zoom as Alt comes up, and stays one.
        if down && let Some(n) = self.nav {
            let carried = preset.carry_on(n, self.nav_alt, kmods);
            if carried != n {
                self.nav = Some(carried);
                self.nav_alt = false;
            }
        }
        let nav = if adjusting || gesture {
            None
        } else if resp.dragged_by(egui::PointerButton::Secondary) {
            preset.by_button(Button::Secondary, kmods)
        } else if resp.dragged_by(egui::PointerButton::Middle) {
            preset.by_button(Button::Middle, kmods)
        } else if down { self.nav } else { None };
        match nav {
            Some(Nav::Orbit) => self.camera_orbit(&ctx, delta, pivot),
            Some(Nav::Pan) => self.cam.pan(delta.x, delta.y, rect.height(), depth),
            Some(Nav::Zoom) => self.cam.zoom(-delta.y * 0.05, None),
            None => {}
        }
        if nav != Some(Nav::Orbit) {
            self.camui.aim = None;
        }
        // Two fingers slide the view and pinch it closer or away, in every preset.
        if gesture && let Some(m) = ctx.input(|i| i.multi_touch()) {
            self.cam.cancel_snap();
            self.cam.pan(m.translation_delta.x, m.translation_delta.y, rect.height(), depth);
            if m.zoom_delta != 1.0 {
                let towards = self.hit(rect, m.center_pos).map(|h| self.object.transform_point3(h));
                self.cam.zoom(m.zoom_delta.ln() * 7.8, towards);
            }
        }
        if resp.hovered() {
            let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                self.cam.cancel_snap();
                let towards = hover.and_then(|p| self.hit(rect, p).map(|h| self.object.transform_point3(h)));
                self.cam.zoom(scroll / 50.0, towards);
            }
        }

        // A snap or a recall that's under way carries on, and asks for the next frame while it moves.
        self.camera_step(&ctx);

        // What this frame's dabs changed: normals, bounds, then the GPU.
        let (more, step) = self.mask_tools.tick(&mut self.mesh, &mut self.dirty);
        if let Some(step) = step {
            self.keep_step(step);
        }
        if more {
            ctx.request_repaint();
        }
        let (more, change) = self.mask_tools.tick_hide(&mut self.mesh, &mut self.dirty);
        if let Some(change) = change {
            self.keep_hide(change);
        }
        if more {
            ctx.request_repaint();
        }
        let finish = Instant::now();
        if !self.dirty.pages.is_empty() || !self.dirty.tri_slots.is_empty() || self.mesh_new || self.dirty.hide_changed {
            self.rev += 1;
        }
        self.layers_sync_stroke();
        self.layers_tick(&ctx);
        self.dirty.finish(&mut self.mesh);
        // The pages that moved are the ones the next save has to copy again.
        let f = &mut self.files;
        crate::io::snapshot::note_moved(&mut f.pos_cache, &mut f.mask_cache, &mut f.layer_cache, &self.mesh.layers, &self.dirty.pages, self.dirty.layer_rows);
        self.stats.finish_ms = finish.elapsed().as_secs_f32() * 1000.0;
        self.stats.upload_ms = 0.0;

        let ppp = ctx.pixels_per_point();
        let size = [(rect.width() * ppp).round() as u32, (rect.height() * ppp).round() as u32];
        self.picture.window = size;
        // With no triangle in a set the shader is told there's nothing to tint, so it skips the work.
        let tint = (self.tint_sets() && self.any_sets()) || self.splitfit.tinting();
        let checks = self.check_bits();
        if let Some(rs) = frame.wgpu_render_state() {
            self.scene_upkeep(rs, &ctx);
            self.figure_upkeep(rs);
            self.extract_upkeep(rs, &ctx);
            self.curve_upkeep(rs, &ctx);
            self.quad_wire_upkeep(rs);
        }
        let draws = self.draws();
        let painted = self.painted_list();
        let card = crate::corner::card(rect, self.screen.dock.gizmo_left()).filter(|_| self.view.corner);
        self.right_stack = crate::corner::stack_bottom(rect, card.is_some());
        let weight_view_on = self.skel_shown() && !self.gizmo.posing();
        let mut finished = false;
        if let (Some(rs), Some(r)) = (frame.wgpu_render_state(), self.renderer.as_mut()) {
            // The paint of the painted models goes over a slice a frame; what is drawn changes when one is whole, or a triangle is hidden or shown.
            if r.painted_sync(rs, &painted) {
                self.drawn = None;
            }
            if !r.painted_ready() {
                ctx.request_repaint();
            }
            if std::mem::take(&mut self.mesh_new) {
                if std::mem::take(&mut self.stream_new) && r.has_mesh() {
                    r.begin_stream(&rs.device, &self.mesh);
                    // A model that replaces the one on screen leaves it drawn as it was until the new one is whole (and not drawn again: at 5.2 million triangles that is 7 ms for nothing).
                    if std::mem::take(&mut self.stream_blank) {
                        r.hide();
                        self.drawn = None;
                    }
                } else {
                    r.set_mesh(&rs.device, &rs.queue, &self.mesh);
                    self.stream_blank = false;
                    self.drawn = None;
                }
                self.dirty = Dirty::default();
            }
            if r.streaming() {
                // A new level or an undone remesh comes over a slice a frame; the old one stays on screen until it's whole.
                if r.pump_stream(&rs.device, &rs.queue, &self.mesh, crate::renderer::STREAM_BYTES) {
                    self.drawn = None;
                } else {
                    ctx.request_repaint();
                }
                self.stats.upload_bytes = r.last_upload;
            } else if !self.dirty.pages.is_empty() || !self.dirty.tri_slots.is_empty() {
                // Dynamic topology may have grown the mesh: the card gets room first, then the pages and triangles that changed.
                r.make_room(&rs.device, &rs.queue, &self.mesh);
                let sending = Instant::now();
                r.upload_pages(&rs.queue, &self.mesh, &self.dirty.pages);
                r.upload_tris(&rs.queue, &self.mesh, &mut self.dirty.tri_slots);
                r.sync_colour(&rs.device, &rs.queue, &self.mesh, &self.dirty.pages);
                self.stats.upload_ms = sending.elapsed().as_secs_f32() * 1000.0;
                self.stats.upload_bytes = r.last_upload;
                self.drawn = None;
            }
            // Triangles hidden or shown: a new list of the ones to draw goes over a slice a frame; sculpting carries on meanwhile.
            if std::mem::take(&mut self.dirty.hide_changed) && !r.streaming() {
                r.begin_indices(&rs.device, &self.mesh);
            }
            if r.indexing() {
                if r.pump_indices(&rs.device, &rs.queue, &self.mesh, crate::renderer::STREAM_BYTES) {
                    self.drawn = None;
                } else {
                    ctx.request_repaint();
                }
                self.stats.upload_bytes += r.last_index_upload;
            }
            // Let go of the old model once the card has the new one and a moment has gone by with no stroke: the memory going back to the
            // system slows every frame that asks for a fresh page (the last frame of a stream drew 25 ms with it going at once, 8 without).
            if r.streaming() {
                self.graveyard_since = None;
            } else if !self.graveyard.is_empty() {
                let since = *self.graveyard_since.get_or_insert_with(Instant::now);
                if since.elapsed() > Duration::from_millis(700) && self.active.is_none() {
                    let old = std::mem::take(&mut self.graveyard);
                    self.graveyard_since = None;
                    std::thread::spawn(move || drop(old));
                } else {
                    ctx.request_repaint_after(Duration::from_millis(250));
                }
            }
            // Brushes on the card: the model is sent over a slice a frame while no stroke is on it, the stroke's dabs go, and the pages the card
            // changed come back and are put into this copy (picking, undo and saving work from it).
            if let Some(g) = self.gpu.as_mut() {
                let big = self.mesh.tris.len() >= crate::gpubrush::threshold();
                match r.vertex_buffer().cloned() {
                    Some(vb) if big => {
                        if self.active.is_none() && self.finishing.is_none() && !r.streaming() && !g.prepare(&self.mesh, &vb) {
                            ctx.request_repaint();
                        }
                    }
                    None => {}
                    _ => g.release(),
                }
                g.time = r.time_draws;
                let on_card = self.active.as_ref().is_some_and(|a| a.gpu);
                // Clay's and Grab's copy of the points as the stroke began (168 MB at 21 million triangles), or a mirrored stroke's sums of what each copy laid, is
                // kept while a brush that uses it is in hand, so its strokes don't each make it again (3.3 ms a press), and let go of once the brush in hand doesn't
                // use it and no stroke on the card does.
                let keeps = crate::gpubrush::needs_start(self.tool) || crate::gpubrush::keeps_sums(self.tool, self.sym.copies_in(self.object).len());
                if !on_card && self.finishing.is_none() && !keeps {
                    g.let_go_of_start();
                }
                let timed = Instant::now();
                // Reads land in the stroke set to one side while there is one: they are all its own until the new stroke goes.
                let before = match &mut self.finishing {
                    Some(f) => Some(&mut f.stroke.before),
                    None => self.active.as_mut().filter(|a| a.gpu).map(|a| &mut a.stroke.before),
                };
                let landed = g.frame(&mut self.mesh, before);
                finished = self.finishing.is_some() && if self.active.as_ref().is_some_and(|a| a.gpu) { !g.waiting() } else { g.clean() };
                if on_card || !landed.is_empty() {
                    self.stats.finish_ms += (timed.elapsed().as_secs_f32() * 1000.0 - g.last_ms).max(0.0);
                    self.stats.brush_ms += g.last_ms;
                    self.drawn = None;
                }
                if !landed.is_empty() {
                    let f = &mut self.files;
                    crate::io::snapshot::note_moved(&mut f.pos_cache, &mut f.mask_cache, &mut f.layer_cache, &self.mesh.layers, &landed, 0);
                    self.rev += 1;
                }
                if !g.clean() {
                    ctx.request_repaint();
                }
            }
            self.dirty.begin(self.mesh.pos.len());
            let aspect = rect.width() / rect.height().max(1.0);
            let view = self.cam.view();
            let mut globals = Globals::new(self.cam.projection(aspect) * view, view, [0.50, 0.40, 0.33], 0.8, &self.view).with_sets(tint);
            if let Some(bits) = checks {
                globals = globals.with_checks(bits);
            }
            let mut bones = Vec::new();
            if let Some((deform, done)) = self.gizmo.on_card() {
                globals = globals.with_pose(&deform, done);
                if let crate::pose::Deform::Skin(m, blend) = &deform {
                    bones = crate::renderer::bone_floats(m, *blend);
                    globals = globals.with_bones_at(self.gizmo.pose_weights().map_or(0, |(_, w)| w.len()));
                }
            }
            // A layer's strength being dragged is added by the card to the points; its offsets go over a few pages a frame.
            if let Some((delta, longest, done)) = self.layers.card(&self.mesh) {
                globals = globals.with_layer(delta, longest, done);
            }
            self.stats.upload_bytes += self.layers.gpu_step(&self.mesh, r, &rs.device, &rs.queue);
            // A pose in hand: its weights go over once when it begins, and the card lets them go when it is done.
            let held = self.gizmo.pose_weights().or_else(|| self.gizmo.skel.paint.weights().filter(|_| weight_view_on));
            if self.gizmo.pose_weights().is_none() && held.is_some() {
                globals = globals.with_weight_view();
            }
            let sent = r.pose_weights(&rs.device, &rs.queue, held, &bones);
            self.stats.upload_bytes += sent;
            if sent > 0 && weight_view_on {
                // A new bone's numbers for the weight view: the globals are as they were, but the picture isn't.
                self.drawn = None;
            }
            if held.is_some() {
                // The brush's pages of numbers: the picture is the same as the last drawn as far as the globals go, so it is told to draw again.
                for (page, data) in self.gizmo.skel.paint.take_dirty() {
                    self.stats.upload_bytes += r.patch_pose_weights(&rs.queue, page * crate::mesh::PAGE, data);
                    self.drawn = None;
                }
            }
            if let Some(size) = self.remesh.grid() {
                globals = globals.with_grid(size);
            }
            // The reference pictures laid on the planes the camera is looking along (their card textures go over the first time each shows).
            let (quads, placed) = self.refs.quads(&self.cam);
            r.pictures.set(&rs.device, &rs.queue, glam::Mat4::from_cols_array_2d(&globals.view_proj), &quads, &placed);
            self.stats.upload_bytes += r.pictures.last_upload;
            let ref_key: Vec<_> = quads.iter().map(crate::refpics::QuadDraw::key).collect();
            if quads.len() != self.refs.drawn.len() {
                log::info!("reference pictures on the card: {} (of {} laid)", quads.len(), placed.len());
            }
            let bg = egui::Rgba::from(if self.view.silhouette { Color32::from_gray(SILHOUETTE_GROUND) } else { pal().viewport });
            // Anything that put the model in a new state left `drawn` empty; the corner silhouette needs to know.
            let model_changed = self.drawn.is_none();
            let same = self.drawn.as_ref().is_some_and(|(s, g)| *s == size && g.as_slice() == bytemuck::bytes_of(&globals)) && self.drawn_draws == draws && self.refs.drawn == ref_key;
            let id = if same {
                r.texture_id()
            } else {
                self.drawn = Some((size, bytemuck::bytes_of(&globals).to_vec()));
                self.drawn_draws.clone_from(&draws);
                self.refs.drawn = ref_key;
                let id = r.render(rs, size, &globals, [bg.r() as f64, bg.g() as f64, bg.b() as f64], self.view.wire, &draws);
                self.stats.draw_ms = r.last_draw_ms;
                if r.timing_draws() {
                    self.stats.waited_ms += r.last_draw_ms;
                }
                self.stats.draw_gpu_ms = r.last_gpu_ms;
                Some(id)
            };
            if let Some(id) = id {
                ui.painter().image(id, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            }
            // A picture or turntable being made is drawn a slice a frame, behind the view's own draw.
            self.picture.step(rs, r, &ctx);
            // A save asked for a small picture of the view: it is drawn now, and taken a frame or two later when the card has brought it.
            if let Some(tx) = self.files.thumb_ask.take() {
                // The save file's picture is small and its shape kept in range; a recipe's `shot` asks for its own width and the view's own shape.
                let (w, h) = match self.files.thumb_width.take() {
                    Some(w) => (w, ((w as f32 / aspect.max(0.01)).round() as u32).clamp(1, 8192)),
                    None => (crate::io::THUMB_WIDTH, ((crate::io::THUMB_WIDTH as f32 / aspect.clamp(0.4, 2.5)).round() as u32).clamp(64, 400)),
                };
                r.render_thumb(&rs, [w, h], &globals, [bg.r() as f64, bg.g() as f64, bg.b() as f64], &draws);
                self.files.thumb_wait = Some(tx);
            }
            if self.files.thumb_wait.is_some() {
                match r.thumb_take(&rs.device) {
                    Some(picture) => {
                        let _ = self.files.thumb_wait.take().map(|tx| tx.send(Some(picture)));
                    }
                    None => ctx.request_repaint_after(std::time::Duration::from_millis(8)),
                }
            }
            self.stats.corner_gpu_ms = None;
            match card {
                Some(card) => {
                    if model_changed {
                        self.corner.model_changed();
                    }
                    let px = (crate::corner::SIZE * ppp).round() as u32;
                    let b = scene::bounds(&self.objs, &self.mesh, self.object);
                    let (now, gap) = (Instant::now(), crate::corner::gap(self.mesh.tris.len()));
                    if self.corner.wants_fit(now, gap) {
                        self.corner.radius = scene::fit_radius(&self.objs, &self.mesh, self.object, b.centre());
                    }
                    let framing = crate::corner::Framing::new(&self.cam, b.centre(), self.corner.radius);
                    let globals = Globals::new(framing.view_proj, framing.view, [0.50, 0.40, 0.33], 0.0, &View { silhouette: true, wire: false, ..self.view });
                    let camera = bytemuck::bytes_of(&globals);
                    match self.corner.due(px, camera, now, gap) {
                        crate::corner::Due::Yes => {
                            let ground = egui::Rgba::from(Color32::from_gray(SILHOUETTE_GROUND));
                            r.render_corner(rs, px, &globals, [ground.r() as f64, ground.g() as f64, ground.b() as f64], &draws);
                            self.corner.drew(px, camera, now);
                            self.stats.corner_gpu_ms = r.last_corner_ms;
                        }
                        crate::corner::Due::Wait(wait) => ctx.request_repaint_after(wait),
                        crate::corner::Due::No => {}
                    }
                    if let Some(id) = r.corner_texture_id()
                        && self.corner.paint(ui, card, id, &framing, &self.cam, aspect)
                    {
                        let b = scene::bounds(&self.objs, &self.mesh, self.object);
                        self.cam.frame(b.centre(), b.radius());
                    }
                }
                None => self.corner.put_away(),
            }
        }
        if finished
            && let Some(f) = self.finishing.take()
        {
            self.close_stroke(f);
        }

        // The brush ring, lying on the clay where it would land, and a fainter one at each symmetry copy.
        let proj = surfring::Projector::new(&self.ocam(), rect);
        let toward = self.ocam().view().row(0).truncate();
        let shown = hover.is_some() && !self.quick.active() && (!self.gizmo.on || mods.ctrl || self.tool == Tool::Mask) && !self.gizmo.posing() && !(self.brushes.over || (self.objpanel.over || self.layers.panel.over)) && !self.camui.gizmo.over && !self.corner.over && self.nav.is_none() && !self.mask_tools.dragging() && !self.adjust.live() && self.tool != Tool::Cut && self.tool != Tool::Rig && self.tool != Tool::Lines && self.curve_kind().is_none() && !self.tips.cutting;
        if (self.tool == Tool::Cut || self.tool == Tool::Lines) && hover.is_some() && !(self.brushes.over || (self.objpanel.over || self.layers.panel.over)) && self.nav.is_none() {
            ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        let hover_hit = hover.filter(|_| shown).and_then(|p| self.hit(rect, p));
        let mut landed: Option<(surfring::Spot, surfring::Look)> = None;
        if let Some(p) = hover
            && shown
            && (self.active.is_some() || hover_hit.is_some())
        {
            let tool = self.active.as_ref().map_or_else(|| self.stroke_tool(&ctx), |a| a.stroke.tool);
            let look = self.ring_look(tool, self.inverting(&ctx));
            let at = self.brush_place(ui, p);
            let under = if at == p { hover_hit } else { self.hit(rect, at) };
            // A stamp being dragged out stays where it was pressed, as big as the drag has made it.
            let dragging = self.stamp_dragging();
            let under = dragging.map_or(under, |(centre, _, _)| Some(centre));
            match under {
                Some(h) => {
                    let mut spot = self.landing(rect, h, tool);
                    if let Some((_, radius, _)) = dragging {
                        spot.radius = radius;
                    }
                    self.rest_walk(&ctx, tool, at, h, spot.radius);
                    surfring::paint(&ui.painter().with_clip_rect(rect), &proj, &look, &spot, false, toward);
                    landed = Some((spot, look));
                }
                None => self.flat_ring(ui, at, self.ring_px(rect, at), look.mode.line()),
            }
        }

        if self.adjust.live() {
            ctx.set_cursor_icon(egui::CursorIcon::None);
            let tool = self.stroke_tool(&ctx);
            let look = self.ring_look(tool, self.inverting(&ctx));
            let col = look.mode.line();
            // The ring's place is fixed while Q is held, so one reading of the zoom there serves both the old ring and the new.
            let anchor = self.adjust.anchor();
            let per_point = anchor.map_or(1.0, |a| self.per_point(rect, a));
            let world = self.world_size;
            let under = anchor.and_then(|a| self.hit(rect, a));
            let spot = under.map(|h| self.landing(rect, h, tool));
            // On the clay when there's clay under it, else flat on the screen.
            let lying = |px: f32| spot.and_then(|s| surfring::Spot { radius: px * per_point, ..s }.circle(&proj, 1.0, toward));
            self.adjust.paint(&ui.painter().with_clip_rect(rect), rect, self.radius, self.strengths[self.tool as usize], col, &|v| sizemode::ring_points(world, v, per_point), &lying, &|v| self.size_label(world, v));
            landed = spot.map(|s| (s, surfring::Look { pressed: None, ..look }));
        }

        // The mirror planes, and where each copy of the brush lands. A pose going into the mesh changes its shape a few pages a frame, and the cut of each
        // plane through it is left until the pose has landed, as it is during a stroke (found again every frame it cost 3 ms of the release's frame).
        let landing = landed.as_ref().filter(|_| self.sym.is_on() && self.nav.is_none() && !self.mask_tools.dragging()).map(|(s, l)| (s, l, toward));
        self.guides.paint(&ui.painter().with_clip_rect(rect), rect, &self.ocam(), &self.mesh, &self.sym, self.object, self.rev, self.active.is_some() || self.gizmo.committing() || self.pose_pace.quiet > 0, landing);

        self.mask_tools.paint(ui.painter(), mods.alt);
        self.gizmo_paint(ui, rect, hover);
        self.cut.tool.paint(ui.painter(), rect, mods.alt);
        self.curve_paint(ui, rect, hover);
        self.lines_paint(&ui.painter().with_clip_rect(rect), rect, hover, mods.alt);
        self.rig_paint(ui, rect, hover);
        self.tips_cut_paint(ui, rect, hover);
        self.boolean_paint(ui.painter(), rect);
        self.check_paint(&ui.painter().with_clip_rect(rect), rect);
        self.printcut_paint(&ui.painter().with_clip_rect(rect), rect);
        self.drain_paint(&ui.painter().with_clip_rect(rect), rect);
        self.plate_paint(&ui.painter().with_clip_rect(rect), rect);
        self.splitfit_paint(&ui.painter().with_clip_rect(rect), rect);
        self.bases_paint(&ui.painter().with_clip_rect(rect), rect);
        self.camera_gizmo(ui, rect);

        // The pills, over everything else in the view. A click on one lands on it and not on the model beneath, which egui settles from the last frame's layout.
        self.size_readout(ui, rect);
        let (pills, which) = self.pill_list();
        let shown = crate::pills::show(ui, rect.left_top() + Vec2::new(self.screen.dock.pills_x(self.brushes.right), 12.0), &pills);
        match shown.clicked.map(|i| which[i]) {
            Some(Switch::Symmetry) => self.sym.off(),
            Some(Switch::Backface) => self.auto.backface = false,
            Some(Switch::Topological) => self.auto.topological = false,
            Some(Switch::FaceSet) => self.auto.face_set = false,
            Some(Switch::Curve) => self.auto.curve = Curve::Off,
            Some(Switch::Stabiliser) => {
                self.prefs.stabiliser = 0.0;
                self.prefs.save();
            }
            Some(Switch::Hidden) => self.mask_ask(Ask::ShowAll),
            Some(Switch::HideArm) => self.mask_tools.hide_arm = None,
            Some(Switch::WorldSize) => self.set_world_size(false),
            Some(Switch::Dyntopo) => self.dyntopo_set(false),
            Some(Switch::RefMove) => self.refs.moving = None,
            None => {}
        }

        // The panels dock on the side away from the pen hand (`layout.rs`). In compact they fold to a rail of icons down that side, and only the one asked for is drawn.
        let dock = self.screen.dock;
        let before = self.tool;
        let ask_quick = self.screen.rail(&ctx, rect, self.curve_kind().is_none(), true) | std::mem::take(&mut self.quick_ask);
        // The brushes; the pills sit clear of them (from last frame's width).
        if self.screen.shows(Flyout::Brushes) {
            if dock.compact {
                self.brushes.folded = false;
            }
            self.brushes.show(&ctx, rect, &mut self.tool);
            // Taking a brush from the flyout puts it away, so the view is clear to use it.
            if dock.compact && self.tool != before {
                self.screen.flyout = None;
            }
        } else {
            self.brushes.over = false;
            self.brushes.bottom = 0.0;
            self.brushes.right = dock.rail();
        }
        // A curve tool has no falloff or tip to choose.
        self.shapes.over = false;
        if self.curve_kind().is_none() && self.screen.shows(Flyout::Shape) {
            self.shape_panel(&ctx, rect);
            self.brushes.over |= self.shapes.over;
        }
        // "Browse the library..." in the tip list opens the Tips and stamps panel (in compact, its flyout).
        if std::mem::take(&mut self.shapes.browse) {
            self.tips.panel.show_tips();
            self.shapes.open = false;
            if dock.compact {
                self.screen.flyout = Some(Flyout::Tips);
            }
        }
        // The objects, layers, pictures and history down the side panel, in the order they've been dragged to (or one at a time
        // from the rail, in compact).
        let heights = [self.objpanel.height, self.layers.panel.height, self.refs.panel.height, self.timeline.height];
        self.screen.stack(&ctx, heights);
        if self.screen.shows(Flyout::Objects) {
            if dock.compact {
                self.objpanel.folded = false;
            }
            let gates = crate::objpanel::Gates { switch: self.switch_blocked(), compose: self.compose_blocked(), merge: self.merge_blocked() };
            let counts: Vec<usize> = (0..self.objs.len()).map(|i| self.tris_of_object(i)).collect();
            let actions = self.objpanel.show(&ctx, rect, self.screen.lifts[crate::layout::Card::Objects as usize], &mut self.objs, gates, &|i| counts[i]);
            self.objects_actions(&ctx, actions);
        } else {
            self.objpanel.over = false;
            self.objpanel.height = 0.0;
        }
        if self.screen.shows(Flyout::Layers) {
            if dock.compact {
                self.layers.panel.folded = false;
            }
            self.layers_panel(&ctx, rect);
        } else {
            self.layers.panel.over = false;
            self.layers.panel.height = 0.0;
        }
        if self.screen.shows(Flyout::Pictures) {
            if dock.compact {
                self.refs.panel.folded = false;
            }
            self.refs_panel(&ctx, rect);
        } else {
            self.refs.panel.over = false;
            self.refs.panel.height = 0.0;
        }
        // History last down the stack, folded to its one line until it's wanted.
        if self.screen.shows(Flyout::History) {
            if dock.compact {
                self.timeline.folded = false;
            }
            self.timeline_ui(&ctx, rect);
        } else {
            self.timeline.over = false;
            self.timeline.height = 0.0;
        }
        if self.screen.shows(Flyout::Tips) {
            if dock.compact {
                self.tips.panel.folded = false;
            }
            self.tips_panel(&ctx, rect);
        } else {
            self.tips.panel.over = false;
            self.tips.panel.height = 0.0;
        }
        self.brushes.over |= self.screen.over;
        self.quick_frame(&ctx, rect, ask_quick);
        self.refs_drop_hint(ui, rect);

        self.gizmo_panel(&ctx, rect);

        self.credits.show(&ctx);

        // The pen popover, hung from the top bar's Pen button. Put away when a question comes up over everything.
        if crate::modal::is_open(&ctx) {
            self.pen_open = false;
        }
        if self.pen_open {
            let changes = penprefs::popover(&ctx, self.pen_button, &mut self.pen_open, &mut self.prefs, &self.pen.status(), &mut self.meter);
            // Saved when the pointer lets go, so a drag along a curve writes the file once.
            self.prefs_dirty |= changes.prefs;
        }
        if self.prefs_dirty && !ctx.input(|i| i.pointer.any_down()) {
            self.prefs.save();
            self.prefs_dirty = false;
        }

        // The key editor, and (until it is answered) the first-run choice of how to move about the model.
        if self.keys.preset.is_none() && let Some(p) = crate::keysui::chooser(&ctx) {
            self.keys.set_preset(p);
            self.keys.save();
        }
        let pen_now = self.pen.status();
        let places: Vec<String> = (0..crate::radial::SLOTS).map(|s| self.quick.prefs.action(s).map_or("empty", |a| a.name()).to_lowercase()).collect();
        if self.keysui.show(&ctx, &mut self.keys, pen_now.device.as_deref().filter(|_| pen_now.problem.is_none()), &places) {
            self.keys.save();
        }
        if std::mem::take(&mut self.keysui.wants_quick) {
            self.quick.editing = true;
        }

        // The chords, always in view, the held ones lit.
        let held = ctx.input(|i| i.modifiers);
        let mut at = rect.right_bottom() + Vec2::new(-14.0, -12.0);
        for (name, what, on) in [("Shift", "smooth", held.shift), ("Ctrl", "mask", held.ctrl), ("Alt", "invert", held.alt), (&crate::keymap::hint(Action::Adjust).unwrap_or_else(|| "Hold".to_string()), "size, strength", self.adjust.active()), (&crate::keymap::hint(Action::QuickMenu).unwrap_or_else(|| "Hold".to_string()), "quick menu", self.quick.active())] {
            let col = if on { pal().accent } else { pal().text_3 };
            let r = ui.painter().text(at, egui::Align2::RIGHT_BOTTOM, format!("{name} {what}"), theme::mono(11.0), col);
            at.x = r.min.x - 14.0;
        }

        if self.show_stats {
            let now = Instant::now();
            if let Some(last) = self.stats.last_frame {
                self.stats.frame_ms = self.stats.frame_ms * 0.9 + (now - last).as_secs_f32() * 1000.0 * 0.1;
            }
            self.stats.last_frame = Some(now);
            let tris = if self.objs.many() { format!("{} triangles in {} ({} in {} objects)", group(self.mesh.tris.len()), self.objs.current().name, group((0..self.objs.len()).map(|i| self.tris_of_object(i)).sum()), self.objs.len()) } else { format!("{} triangles", group(self.mesh.tris.len())) };
            let text = format!(
                "{tris} · frame {:.1} ms · brush {:.2} ms · normals {:.2} ms · sent {:.0} KB · {}",
                self.stats.frame_ms,
                self.stats.brush_ms,
                self.stats.finish_ms,
                self.stats.upload_bytes as f32 / 1024.0,
                self.undo_line()
            );
            // A line above the chords when the view is too narrow for both on one.
            let galley = ui.painter().layout_no_wrap(text, theme::mono(11.0), pal().text_3);
            let lift = if rect.left() + 14.0 + galley.size().x + 14.0 > at.x { -28.0 } else { -12.0 };
            let pos = rect.left_bottom() + Vec2::new(14.0, lift - galley.size().y);
            ui.painter().galley(pos, galley, pal().text_3);
        }
    }
}

fn group(n: usize) -> String {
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

impl eframe::App for BarroApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        pal().ground.to_normalized_gamma_f32()
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        // A barrel button you've given an action is that action's alone: the driver also sends it as a middle or right click, which the view would turn or slide with.
        if self.pen.status().active {
            let taken: Vec<egui::PointerButton> = self.keys.pen_bound().into_iter().filter_map(crate::penbuttons::pointer_button).collect();
            if !taken.is_empty() {
                raw.events.retain(|e| !matches!(e, egui::Event::PointerButton { button, .. } if taken.contains(button)));
            }
        }
        if let Some(bench) = &mut self.bench {
            raw.events.append(&mut bench.events);
            for r in bench.pen.drain(..) {
                self.pen.push_reading(r);
            }
        }
        // A recipe's strokes come the same way.
        if let Some(play) = &mut self.recipe_play {
            raw.events.append(&mut play.events);
            for r in play.pen.drain(..) {
                self.pen.push_reading(r);
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let frame_start = Instant::now();
        crate::dialog::remember_window(frame);
        self.pen.attach_window(&*frame);
        self.pen.pump();
        let ctx = ui.ctx().clone();
        self.pen.feed_touches(&ctx);
        self.stats.undo_ms = 0.0;
        self.stats.waited_ms = 0.0;
        self.screen.begin(&ctx);
        if self.pen_demo {
            self.play_demo_pen(&ctx);
        }
        self.take_readings();
        self.shortcuts(&ctx);
        self.history_frame(&ctx);
        self.levels_frame(&ctx);
        self.levels_ui(&ctx);
        self.remesh_frame(&ctx);
        self.decimate_frame(&ctx);
        self.retopo_frame(&ctx);
        self.lines_frame(&ctx);
        self.painting_frame(&ctx);
        self.cut_frame(&ctx);
        self.compose_frame(&ctx);
        self.curve_frame(&ctx);
        self.extract_frame(&ctx);
        self.boolean_frame(&ctx);
        self.lids_frame(&ctx);
        self.print_frame(&ctx);
        self.fix_frame(&ctx);
        self.check_frame(&ctx);
        self.printcut_frame(&ctx);
        self.drain_frame(&ctx);
        self.plate_frame(&ctx);
        self.splitfit_frame(&ctx);
        self.bases_frame(&ctx);
        self.sets_frame(&ctx);
        self.border_frame(&ctx);
        self.picture_frame(&ctx);
        self.prim_frame(&ctx);
        self.rig_ui(&ctx);
        self.dyntopo_frame(&ctx);
        let saving = Instant::now();
        self.files_frame(&ctx);
        self.blender_frame(&ctx);
        self.umber_frame(&ctx);
        self.stats.save_ms = saving.elapsed().as_secs_f32() * 1000.0;
        self.update_frame(&ctx);
        self.refs_frame(&ctx);

        egui::Panel::top("top_bar")
            .exact_size(52.0)
            .resizable(false)
            .frame(egui::Frame::new().fill(pal().topbar).inner_margin(Margin::symmetric(16, 0)))
            .show(ui, |ui| self.top_bar(ui));
        egui::Panel::top("tool_bar")
            .exact_size(toolbar::HEIGHT)
            .resizable(false)
            .frame(egui::Frame::new().fill(pal().panel).stroke(egui::Stroke::new(1.0, pal().panel_line)).inner_margin(Margin::symmetric(16, 0)))
            .show(ui, |ui| self.tool_bar(ui));
        self.drops_close(&ctx);
        // The Layers side panel: the objects, their layers and the pictures, docked down the side the brushes leave (like an image
        // editor's), so the view narrows to make room and nothing floats over another. In compact they're flyouts from the rail.
        let dock = self.screen.dock;
        let side = (!dock.compact).then(|| {
            let panel = if dock.left { egui::Panel::right("layers side") } else { egui::Panel::left("layers side") };
            panel.exact_size(crate::layout::SIDE_W).resizable(false).frame(egui::Frame::new().fill(pal().topbar)).show(ui, |ui| ui.max_rect()).inner
        });
        crate::layout::set_side(&ctx, side);
        let rect = egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(pal().viewport))
            .show(ui, |ui| {
                self.viewport(ui, frame);
                ui.max_rect()
            })
            .inner;

        self.stats.work_ms = frame_start.elapsed().as_secs_f32() * 1000.0;
        self.bench_step(&ctx, rect);
        self.recipe_step(&ctx, rect);
        // Idle costs nothing: nothing here asks for another frame unless the bench runs, so
        // egui draws only when there's input.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A click on a moved, turned and scaled object lands on the clay under it, in the object's own space: the ray through the screen point
    /// a surface point is drawn at hits that very point.
    #[test]
    fn a_click_on_a_placed_object_finds_the_clay_under_it() {
        let mesh = SculptMesh::icosphere(5, 1.0);
        let object = bench_placement_for_test();
        let mut cam = OrbitCamera::default();
        let b = scene::placed_bounds(&mesh, object);
        cam.frame(b.centre(), b.radius());
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000.0, 700.0));
        let space = crate::gizmo::Space::new(&cam, rect);
        let ocam = cam.in_frame(object);
        for local in [Vec3::new(0.0, 0.0, 1.0), Vec3::new(0.6, 0.3, 0.74).normalize(), Vec3::new(-0.5, 0.5, 0.7).normalize()] {
            let spot = space.at(object.transform_point3(local)).unwrap();
            let (o, d) = view_ray(&ocam, rect, spot);
            let (t, _) = mesh.raycast(o, d).expect("a ray through the drawn point hits the clay");
            let got = o + d * t;
            // Facing the camera or not, whatever it hits is on the line through the same screen point.
            let back = object.transform_point3(got);
            assert!((space.at(back).unwrap() - spot).length() < 0.5, "{local:?}");
        }
        // And the same ray in the scene meets the same clay once placed.
        let (wo, wd) = view_ray(&cam, rect, space.at(object.transform_point3(Vec3::Z)).unwrap());
        let inv = object.inverse();
        let (t, _) = mesh.raycast(inv.transform_point3(wo), inv.transform_vector3(wd).normalize()).unwrap();
        assert!(t > 0.0);
    }

    /// The bench's wavy strokes begin where they would on an unplaced sphere framed the same way.
    #[test]
    fn the_bench_strokes_land_on_a_placed_sphere_as_on_a_plain_one() {
        let mesh = SculptMesh::icosphere(5, 1.0);
        let rect = Rect::from_min_size(Pos2::new(0.0, 52.0), egui::vec2(1600.0, 948.0));
        let hits = |object: Affine3A| {
            let mut cam = OrbitCamera::default();
            cam.frame(object.transform_point3(Vec3::ZERO), object.matrix3.x_axis.length());
            let ocam = cam.in_frame(object);
            let w = rect.height() * 0.17;
            let c = rect.center();
            let mut n = 0;
            for stroke in 0..5 {
                for k in 0..60 {
                    let t = k as f32 / 59.0;
                    let p = Pos2::new(c.x - w + 2.0 * w * t, c.y - w * 0.5 + stroke as f32 * w * 0.25 + (t * 12.0).sin() * 12.0);
                    let (o, d) = view_ray(&ocam, rect, p);
                    n += mesh.raycast(o, d).is_some() as u32;
                }
            }
            n
        };
        assert_eq!(hits(Affine3A::IDENTITY), 300);
        assert_eq!(hits(bench_placement_for_test()), 300);
    }

    fn bench_placement_for_test() -> Affine3A {
        Affine3A::from_scale_rotation_translation(Vec3::splat(1.3), glam::Quat::from_rotation_y(0.7) * glam::Quat::from_rotation_x(0.4), Vec3::new(0.6, 0.3, -0.2))
    }
}
