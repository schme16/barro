//! Recipes: a file that drives Barro with no hands (`BARRO_RECIPE=<file>` or `barro --recipe <file>`), for an agent or a script that
//! sculpts a model end to end. The file is read here and checked whole before a window opens, so a mistake in step 12 is found before
//! step 1 has run; the window then plays it a step at a time (`app/recipe_play.rs`), through the same code the buttons and the pen use.
//!
//! A recipe is JSON (what Barro already reads), with two kindnesses for people who write it by hand: `//` and `/* */` comments, and a
//! comma left after the last item. The format is described in `docs/RECIPES.md`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use egui::Pos2;
use glam::{Affine3A, Quat, Vec3};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::blobs::{Ball, MAX_BALLS};
use crate::brush::Tool;
use crate::primitives::{Kind, Settings};
use crate::surfacepath::Point;

/// How long a step may take before the run gives up on it, in seconds, unless the recipe says otherwise.
pub const DEFAULT_TIMEOUT: f32 = 600.0;
/// How many points of the screen a stroke moves a frame, unless the step says otherwise (`spacing`).
pub const DEFAULT_SPACING: f32 = 6.0;
/// How wide a `shot` is, in pixels, unless the step says otherwise.
pub const DEFAULT_SHOT_WIDTH: u32 = 1024;
/// The narrowest and widest a `shot` may be.
pub const SHOT_WIDTH: (u32, u32) = (64, 4096);

#[derive(Clone, Debug)]
pub struct Recipe {
    pub steps: Vec<Step>,
    /// Seconds one step may take.
    pub timeout: f32,
}

#[derive(Clone, Debug)]
pub enum Step {
    Primitive(Primitive),
    Merge(Merge),
    Remesh(Remesh),
    Select(Select),
    Camera(Camera),
    Stroke(Stroke),
    Lids(Lids),
    Fur(Fur),
    Save(Save),
    Bake(Bake),
    Open(Open),
    FaceSets(FaceSets),
    Wait(Wait),
    Shot(Shot),
    Fill(Fill),
}

impl Step {
    /// The name the file calls it by, for the lines the run prints.
    pub fn kind(&self) -> &'static str {
        match self {
            Step::Primitive(_) => "primitive",
            Step::Merge(_) => "merge",
            Step::Remesh(_) => "remesh",
            Step::Select(_) => "select",
            Step::Camera(_) => "camera",
            Step::Stroke(s) => s.label,
            Step::Lids(_) => "lids",
            Step::Fur(_) => "fur",
            Step::Save(_) => "save",
            Step::Bake(_) => "bake",
            Step::Open(_) => "open",
            Step::FaceSets(_) => "face_sets",
            Step::Wait(_) => "wait",
            Step::Shot(_) => "shot",
            Step::Fill(_) => "fill",
        }
    }
}

/// A new object (or, as the first step, a new scene) made the way the Add menu makes one.
#[derive(Clone, Debug)]
pub struct Primitive {
    /// What the object is called, kept apart from the other objects so later steps can find it.
    pub name: String,
    /// The whole scene is replaced by it (File > New) instead of it being added beside what is there.
    pub new_scene: bool,
    pub settings: Settings,
    pub transform: Affine3A,
}

#[derive(Clone, Debug)]
pub struct Merge {
    pub objects: Vec<String>,
    /// What the joined object is called; the first object's name if none.
    pub name: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Remesh {
    pub object: Option<String>,
    /// The cell size, in the object's own units.
    pub voxel: f32,
    pub keep_sharp: bool,
}

#[derive(Clone, Debug)]
pub struct Select {
    pub object: String,
}

#[derive(Clone, Debug)]
pub struct Camera {
    pub yaw: Option<f32>,
    pub pitch: Option<f32>,
    pub frame: Frame,
    /// Multiplies the distance after framing: under 1 comes closer.
    pub zoom: f32,
    pub ortho: Option<bool>,
}

/// What the camera is pointed at.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Frame {
    /// Stays where it is looking.
    Keep,
    /// The whole scene.
    Scene,
    /// The object in hand, where it stands.
    Object,
}

/// How big the brush is.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Size {
    /// Points across the ring on the screen, like the Size slider.
    Screen(f32),
    /// Model units, like the Size slider with World on.
    World(f32),
}

/// Where a stroke goes.
#[derive(Clone, PartialEq, Debug)]
pub enum Route {
    /// Points on the model, in the scene's space, projected to the screen through the camera.
    Model(Vec<Vec3>),
    /// Points of the view, each 0 to 1 across and down it.
    Screen(Vec<[f32; 2]>),
    /// Points on (or near) the clay in the scene's space, with no camera: the brush is laid there directly (`surfacepath.rs`), and the size is `Size::World`.
    Surface(Vec<Point>),
}

impl Route {
    pub fn len(&self) -> usize {
        match self {
            Route::Model(p) => p.len(),
            Route::Screen(p) => p.len(),
            Route::Surface(p) => p.len(),
        }
    }
}

/// A stroke of a brush: a `stroke` step, or the `paint` and `face_set` steps, which are a stroke with a brush and its one setting chosen.
#[derive(Clone, Debug)]
pub struct Stroke {
    /// Which step it was written as.
    pub label: &'static str,
    pub object: Option<String>,
    pub tool: Tool,
    pub size: Size,
    pub strength: Option<f32>,
    pub path: Route,
    /// A pressure for each point of the path (empty: no pen, so a full press all the way).
    pub pressure: Vec<f32>,
    /// Screen points a frame (`spacing`).
    pub spacing: f32,
    /// Alt held: what the brush adds it takes away, and Paint rubs colour off.
    pub invert: bool,
    /// Flatten and Scrape: Trim on or off for this stroke (the window's own if left out).
    pub trim: Option<bool>,
    /// The Paint brush's colour.
    pub colour: Option<[u8; 3]>,
    /// The Face set brush's set.
    pub set: Option<u16>,
    /// A point that finds no clay is allowed (a Grab that pulls out into the air starts on the clay but is not asked to stay there).
    pub allow_miss: bool,
}

#[derive(Clone, Debug)]
pub struct Lids {
    pub object: Option<String>,
    pub eye: String,
    pub clearance: Option<f32>,
    pub reach: Option<f32>,
    /// With an `upper` or a `lower` lid, the lids are skin over the eyeball (see `lids::Skin`); with neither, the plain fit.
    pub upper: Option<LidEdge>,
    pub lower: Option<LidEdge>,
    /// Degrees the lids' edges are turned about the way the eye looks.
    pub tilt: Option<f32>,
}

/// One lid of a `lids` step: how far it comes over the eyeball and how thick its rolled rim is, each as a share of the eye's radius.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LidEdge {
    pub cover: f32,
    pub rim: f32,
}

/// A clump's radius when the recipe gives none, a share of the scene's size: the Tube's own 0.03 makes a lens a scratch on a creature.
pub const FUR_RADIUS: f32 = 0.08;
/// A clump's lift when the recipe gives none, in radii: most of the lens above the clay, its underside a little into it so the join holds.
pub const FUR_LIFT: f32 = 0.2;
/// A clump's taper when the recipe gives none: the Clump of hair button's, all the way to a point.
pub const FUR_TAPER: f32 = 1.0;

/// One clump of hair or fur: the Tube tool with the Clump of hair button's settings, drawn along a path on the model and made clay (joined).
#[derive(Clone, Debug)]
pub struct Fur {
    pub object: Option<String>,
    pub path: Vec<Vec3>,
    /// The tube's radius as a share of the scene's size (the Radius slider).
    pub radius: f32,
    /// How far the curve sits above the clay, in radii (the Lift slider): the lens is a quarter of its radius thick, so 0 half buries it.
    pub lift: f32,
    /// The join is the smooth blend, not a plain union.
    pub blend: bool,
    /// How much the tube narrows along its length, 0 to 1 (the Taper slider; the Clump of hair button's 1).
    pub taper: f32,
    /// Screen points a frame (`spacing`).
    pub spacing: f32,
}

#[derive(Clone, Debug)]
pub struct Save {
    pub path: PathBuf,
}

#[derive(Clone, Debug)]
pub struct Bake {
    /// `name` makes `name_low.glb` and `name_high.glb`.
    pub path: PathBuf,
    pub triangles: Option<usize>,
    pub quads: Option<usize>,
    pub side: Option<u32>,
    /// About how many UV islands the low is cut into (`islands`); 0 keeps the planar charts a re-bake makes. With none, the dialog's own (10).
    pub islands: Option<usize>,
    pub explode: bool,
    /// The parts are the objects only, whatever face sets they have (`"split": "objects"`), not each face set of each object when there are sets.
    pub objects_only: bool,
    /// What one scene unit is in the files (`mm`, `cm`, `m` or `in`), or the model's height in metres; at most one. With neither, the scene's own unit.
    pub unit: Option<crate::units::Unit>,
    pub height: Option<f32>,
    /// The fewest triangles a part of a thinned low may have, and a count for each object named (triangles, or quads with `quads`).
    pub min_triangles: Option<usize>,
    pub budgets: Vec<(String, usize)>,
}

/// File > Open: a project (or a model Barro reads) replaces the scene.
#[derive(Clone, Debug)]
pub struct Open {
    pub path: PathBuf,
}

/// What a `face_sets` step does to the sets of an object.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SetsDo {
    /// Every triangle out of its set (the Face sets menu's Clear all).
    Clear,
    /// The triangles of the sets in `sets` go into the set `into` (0 is plain clay, out of any set).
    Merge { sets: Vec<u16>, into: u16 },
}

#[derive(Clone, Debug)]
pub struct FaceSets {
    pub object: Option<String>,
    pub what: SetsDo,
}

/// Where a `fill` puts its colour.
#[derive(Clone, PartialEq, Debug)]
pub enum Region {
    /// All of the object, whatever the mask says.
    Object,
    /// The points of the triangles in these face sets (0 is the clay in no set).
    FaceSets(Vec<u16>),
    /// Where the mask is, by how much it is (`"mask": true`), or (`outside`) what the mask leaves free, as the Paint bar's Fill does.
    Mask { outside: bool },
    /// A designed shape (`"shape"`), drawn as a distance field in the scene's world space; a point is in it by how far inside it is (see `feather`).
    Shape(crate::shapefield::Shape),
}

/// What a `fill` puts in its region.
#[derive(Clone, PartialEq, Debug)]
pub enum Paint {
    /// All of a colour (red, green, blue).
    Colour([u8; 3]),
    /// One channel (0 red, 1 green, 2 blue) towards `value` (0 to 1); the other two stay as they are.
    Channel { channel: usize, value: f32 },
    /// One channel towards a field of the distance from a line (an eye's axis).
    Radial { channel: usize, field: crate::shapefield::Radial },
    /// One channel towards a field of the angle round a line (an iris's fibres).
    Angular { channel: usize, field: crate::shapefield::Angular },
}

/// Colours a whole region at once, as the Paint bar's Fill does the free clay: one undo step.
#[derive(Clone, Debug)]
pub struct Fill {
    pub object: Option<String>,
    pub paint: Paint,
    pub region: Region,
    /// How far each point goes towards the colour, 0 to 1 (1: all the way).
    pub strength: f32,
    /// The soft edge of a `shape`, in scene units (0 is hard).
    pub feather: f32,
}

/// Lets the run go a while with nothing asked of the window.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Wait {
    Seconds(f32),
    Frames(u32),
}

/// A picture of the view (the clay as drawn, with no panels or gizmos on it) written as a PNG.
#[derive(Clone, Debug)]
pub struct Shot {
    pub path: PathBuf,
    /// Pixels across; the height follows the view's shape.
    pub width: u32,
}

// ---- reading the file ----

impl Recipe {
    pub fn load(path: &Path) -> Result<Recipe, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("couldn't read {}: {e}", path.display()))?;
        Recipe::parse(&text)
    }

    /// The recipe a text says, or the first thing wrong with it, said so a person can find it: the step's number and kind, and what.
    pub fn parse(text: &str) -> Result<Recipe, String> {
        let clean = strip_comments(text);
        let root: Value = serde_json::from_str(&clean).map_err(|e| format!("the recipe isn't valid JSON: {e}"))?;
        let (list, timeout) = match root {
            Value::Array(list) => (list, DEFAULT_TIMEOUT),
            Value::Object(mut map) => {
                map.remove("note");
                map.remove("recipe");
                let timeout = match map.remove("timeout") {
                    None => DEFAULT_TIMEOUT,
                    Some(v) => v.as_f64().filter(|t| *t > 0.0 && t.is_finite()).map(|t| t as f32).ok_or("`timeout` has to be a number of seconds over 0")?,
                };
                let steps = map.remove("steps").ok_or("the recipe has no `steps`")?;
                if let Some(extra) = map.keys().next() {
                    return Err(format!("the recipe has a `{extra}` that isn't one of `steps`, `timeout`, `recipe`, `note`"));
                }
                match steps {
                    Value::Array(list) => (list, timeout),
                    _ => return Err("`steps` has to be a list".to_string()),
                }
            }
            _ => return Err("a recipe is a list of steps, or an object with a `steps` list".to_string()),
        };
        if list.is_empty() {
            return Err("the recipe has no steps".to_string());
        }
        let mut names = Names::new(timeout);
        let mut steps = Vec::with_capacity(list.len());
        for (i, v) in list.into_iter().enumerate() {
            let n = i + 1;
            let Value::Object(map) = v else { return Err(format!("step {n}: a step is an object with a `step` that says what it is")) };
            let kind = match map.get("step") {
                Some(Value::String(k)) => k.trim().to_lowercase().replace([' ', '-'], "_"),
                Some(_) => return Err(format!("step {n}: `step` has to be a word such as \"stroke\"")),
                None => return Err(format!("step {n}: it has no `step` to say what it is (one of {})", KINDS.join(", "))),
            };
            let step = Step::read(&kind, map, &mut names, i).map_err(|why| format!("step {n} ({kind}): {why}"))?;
            steps.push(step);
        }
        Ok(Recipe { steps, timeout })
    }
}

const KINDS: [&str; 17] = ["primitive", "merge", "remesh", "select", "camera", "stroke", "paint", "face_set", "face_sets", "lids", "fur", "open", "save", "bake", "wait", "shot", "fill"];

/// Reads a step's other fields as `T`, with the words serde gives for a field that is missing, unknown or the wrong kind of value.
fn fields<T: for<'de> Deserialize<'de>>(mut map: Map<String, Value>) -> Result<T, String> {
    map.remove("step");
    map.remove("note");
    serde_json::from_value(Value::Object(map)).map_err(|e| e.to_string())
}

/// The names of the objects the steps so far leave in the scene, so a step that names one that isn't there is found at the start.
struct Names {
    list: Vec<String>,
    /// An `open` put the objects its file holds in the scene, which aren't known until it is played: a name is taken on trust until a step makes a new scene.
    unknown: bool,
    /// Seconds one step may take, for a `wait` that couldn't finish inside it.
    timeout: f32,
}

impl Names {
    fn new(timeout: f32) -> Names {
        // The sphere Barro opens on.
        Names { list: vec!["Sphere".to_string()], unknown: false, timeout }
    }

    fn has(&self, name: &str) -> Result<(), String> {
        if self.unknown || self.list.iter().any(|n| n == name) { Ok(()) } else { Err(format!("there is no object called \"{name}\" by then (the objects are {})", quoted(&self.list))) }
    }

    fn check(&self, object: &Option<String>) -> Result<(), String> {
        object.as_deref().map_or(Ok(()), |o| self.has(o))
    }
}

fn quoted(names: &[String]) -> String {
    names.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", ")
}

impl Step {
    fn read(kind: &str, map: Map<String, Value>, names: &mut Names, index: usize) -> Result<Step, String> {
        match kind {
            "primitive" => Primitive::read(map, names, index == 0).map(Step::Primitive),
            "merge" => {
                let raw: MergeRaw = fields(map)?;
                if raw.objects.len() < 2 {
                    return Err("`objects` needs the names of two objects or more".to_string());
                }
                for (i, o) in raw.objects.iter().enumerate() {
                    names.has(o)?;
                    if raw.objects[..i].contains(o) {
                        return Err(format!("\"{o}\" is in `objects` twice"));
                    }
                }
                // The first object takes the others in, and keeps its place in the scene.
                let first = raw.objects[0].clone();
                names.list.retain(|n| !raw.objects[1..].contains(n));
                if let Some(name) = &raw.name {
                    if name.trim().is_empty() {
                        return Err("`name` is empty".to_string());
                    }
                    if name != &first && names.list.contains(name) {
                        return Err(format!("there is an object called \"{name}\" already"));
                    }
                    if let Some(n) = names.list.iter_mut().find(|n| **n == first) {
                        *n = name.clone();
                    }
                }
                Ok(Step::Merge(Merge { objects: raw.objects, name: raw.name }))
            }
            "remesh" => {
                let raw: RemeshRaw = fields(map)?;
                names.check(&raw.object)?;
                positive("voxel", raw.voxel)?;
                Ok(Step::Remesh(Remesh { object: raw.object, voxel: raw.voxel, keep_sharp: raw.keep_sharp }))
            }
            "select" => {
                let raw: SelectRaw = fields(map)?;
                names.has(&raw.object)?;
                Ok(Step::Select(Select { object: raw.object }))
            }
            "camera" => {
                let raw: CameraRaw = fields(map)?;
                let frame = match raw.frame.as_deref().map(|f| f.trim().to_lowercase()) {
                    None => Frame::Keep,
                    Some(f) if f == "scene" || f == "all" => Frame::Scene,
                    Some(f) if f == "object" => Frame::Object,
                    Some(f) if f == "keep" || f == "none" => Frame::Keep,
                    Some(f) => return Err(format!("`frame` is \"{f}\", which isn't \"scene\", \"object\" or \"keep\"")),
                };
                for (name, v) in [("yaw", raw.yaw), ("pitch", raw.pitch)] {
                    if v.is_some_and(|v| !v.is_finite()) {
                        return Err(format!("`{name}` has to be a number of degrees"));
                    }
                }
                if raw.pitch.is_some_and(|p| p.abs() > 89.0) {
                    return Err("`pitch` has to be between -89 and 89 degrees".to_string());
                }
                let zoom = raw.zoom.unwrap_or(1.0);
                positive("zoom", zoom)?;
                Ok(Step::Camera(Camera { yaw: raw.yaw, pitch: raw.pitch, frame, zoom, ortho: raw.ortho }))
            }
            "stroke" | "paint" | "face_set" => Stroke::read(kind, map, names).map(Step::Stroke),
            "lids" => {
                let raw: LidsRaw = fields(map)?;
                names.check(&raw.object)?;
                names.has(&raw.eye)?;
                if raw.object.as_deref() == Some(raw.eye.as_str()) {
                    return Err("the eye can't be the object it is fitted to".to_string());
                }
                for (name, v) in [("clearance", raw.clearance), ("reach", raw.reach)] {
                    if let Some(v) = v {
                        if !v.is_finite() || !(0.0..=3.0).contains(&v) {
                            return Err(format!("`{name}` has to be a share of the eye's radius between 0 and 3"));
                        }
                    }
                }
                let mut edges = [None, None];
                for (i, (name, edge)) in [("upper", &raw.upper), ("lower", &raw.lower)].into_iter().enumerate() {
                    let Some(e) = edge else { continue };
                    if !e.cover.is_finite() || !(e.cover > 0.0 && e.cover <= 1.0) {
                        return Err(format!("`{name}`'s `cover` has to be a share of the eye's radius above 0 and up to 1 (1 comes as far as the eyeball's middle)"));
                    }
                    let rim = e.rim.unwrap_or(crate::lids::RIM);
                    if !rim.is_finite() || !(0.0..=0.3).contains(&rim) {
                        return Err(format!("`{name}`'s `rim` has to be a share of the eye's radius between 0 and 0.3"));
                    }
                    edges[i] = Some(LidEdge { cover: e.cover, rim });
                }
                if let Some(t) = raw.tilt {
                    if edges.iter().all(Option::is_none) {
                        return Err("`tilt` turns the lids' edges, so it needs an `upper` or a `lower` lid".to_string());
                    }
                    if !t.is_finite() || t.abs() > 60.0 {
                        return Err("`tilt` is degrees between -60 and 60".to_string());
                    }
                }
                Ok(Step::Lids(Lids { object: raw.object, eye: raw.eye, clearance: raw.clearance, reach: raw.reach, upper: edges[0], lower: edges[1], tilt: raw.tilt }))
            }
            "fur" => {
                let raw: FurRaw = fields(map)?;
                names.check(&raw.object)?;
                if raw.path.len() < 2 {
                    return Err("`path` needs two points on the model or more".to_string());
                }
                let radius = raw.radius.unwrap_or(FUR_RADIUS);
                if !radius.is_finite() || !(0.001..=0.5).contains(&radius) {
                    return Err("`radius` has to be between 0.001 and 0.5, a share of the scene's size".to_string());
                }
                let lift = raw.lift.unwrap_or(FUR_LIFT);
                if !lift.is_finite() || !(0.0..=1.5).contains(&lift) {
                    return Err("`lift` has to be between 0 and 1.5, in radii".to_string());
                }
                let taper = raw.taper.unwrap_or(FUR_TAPER);
                if !taper.is_finite() || !(0.0..=1.0).contains(&taper) {
                    return Err("`taper` has to be between 0 (as thick all along) and 1 (to a point)".to_string());
                }
                let spacing = spacing_of(raw.spacing)?;
                Ok(Step::Fur(Fur { object: raw.object, path: raw.path.into_iter().map(Vec3::from_array).collect(), radius, lift, blend: raw.blend, taper, spacing }))
            }
            "open" => {
                let raw: OpenRaw = fields(map)?;
                if raw.path.trim().is_empty() {
                    return Err("`path` is empty".to_string());
                }
                let path = PathBuf::from(raw.path.trim());
                if path.file_name().is_none() {
                    return Err(format!("`path` \"{}\" has no file name", raw.path));
                }
                // The objects of the file are its own, so a later step's names are taken on trust until a new scene is made.
                names.unknown = true;
                Ok(Step::Open(Open { path }))
            }
            "face_sets" => {
                let raw: FaceSetsRaw = fields(map)?;
                names.check(&raw.object)?;
                let what = match raw.action.trim().to_lowercase().as_str() {
                    "clear" | "clear_all" => {
                        if raw.sets.is_some() || raw.into.is_some() {
                            return Err("`clear` takes every triangle out of its set, so it has no `sets` or `into` (use \"merge\" to move some sets into another)".to_string());
                        }
                        SetsDo::Clear
                    }
                    "merge" => {
                        let sets = raw.sets.ok_or("\"merge\" needs `sets`, the numbers of the sets to move, such as [2, 3]")?;
                        let into = raw.into.ok_or("\"merge\" needs `into`, the number of the set they go into (0 is plain clay)")?;
                        if sets.is_empty() {
                            return Err("`sets` has no numbers".to_string());
                        }
                        if let Some(z) = sets.iter().position(|s| *s == 0) {
                            return Err(format!("`sets` has a 0 (number {}): plain clay isn't a set to merge; give the sets' numbers, from 1", z + 1));
                        }
                        for (i, s) in sets.iter().enumerate() {
                            if sets[..i].contains(s) {
                                return Err(format!("set {s} is in `sets` twice"));
                            }
                        }
                        if sets.contains(&into) {
                            return Err(format!("set {into} is in `sets` and is the set they go `into`"));
                        }
                        SetsDo::Merge { sets, into }
                    }
                    other => return Err(format!("`do` is \"{other}\", which isn't \"clear\" or \"merge\"")),
                };
                Ok(Step::FaceSets(FaceSets { object: raw.object, what }))
            }
            "fill" => Fill::read(map, names).map(Step::Fill),
            "wait" => {
                let raw: WaitRaw = fields(map)?;
                let wait = match (raw.seconds, raw.frames) {
                    (Some(s), None) => {
                        if !s.is_finite() || s <= 0.0 {
                            return Err("`seconds` has to be a number over 0".to_string());
                        }
                        if s >= names.timeout {
                            return Err(format!("{s} seconds is no shorter than the recipe's `timeout` ({} s), which would give the wait up", names.timeout));
                        }
                        Wait::Seconds(s)
                    }
                    (None, Some(f)) => {
                        if f == 0 {
                            return Err("`frames` has to be 1 or more".to_string());
                        }
                        Wait::Frames(f)
                    }
                    (Some(_), Some(_)) => return Err("give `seconds` or `frames`, not both".to_string()),
                    (None, None) => return Err("it needs `seconds` (such as 1.5) or `frames`".to_string()),
                };
                Ok(Step::Wait(wait))
            }
            "shot" => {
                let raw: ShotRaw = fields(map)?;
                let path = out_path(&raw.path, "png")?;
                if path.extension().is_none_or(|e| !e.eq_ignore_ascii_case("png")) {
                    return Err(format!("`path` has to end in .png, not \"{}\"", raw.path));
                }
                let width = raw.width.unwrap_or(DEFAULT_SHOT_WIDTH);
                if !(SHOT_WIDTH.0..=SHOT_WIDTH.1).contains(&width) {
                    return Err(format!("`width` is pixels across, between {} and {}", SHOT_WIDTH.0, SHOT_WIDTH.1));
                }
                Ok(Step::Shot(Shot { path, width }))
            }
            "save" => {
                let raw: SaveRaw = fields(map)?;
                let path = out_path(&raw.path, "barro")?;
                if path.extension().is_none_or(|e| !e.eq_ignore_ascii_case("barro")) {
                    return Err(format!("`path` has to end in .barro, not \"{}\"", raw.path));
                }
                Ok(Step::Save(Save { path }))
            }
            "bake" | "export_for_baking" => {
                let raw: BakeRaw = fields(map)?;
                let path = out_path(&raw.path, "glb")?;
                if raw.triangles.is_some() && raw.quads.is_some() {
                    return Err("`triangles` (the high thinned) and `quads` (a quad retopology) are two ways to make the low: give one".to_string());
                }
                if raw.triangles.is_some_and(|t| t < 24) || raw.quads.is_some_and(|q| q < 24) {
                    return Err("the low can't be under 24 triangles or quads".to_string());
                }
                if raw.side.is_some_and(|s| ![512, 1024, 2048, 4096].contains(&s)) {
                    return Err("`side` is the map's width, 512, 1024, 2048 or 4096".to_string());
                }
                if raw.islands.is_some_and(|n| n > 1000) {
                    return Err("`islands` is about how many UV islands to cut the low into, 1 to 1000 (0 for the planar charts a re-bake makes)".to_string());
                }
                let objects_only = match raw.split.as_deref().map(|s| s.trim().to_lowercase().replace([' ', '-'], "_")).as_deref() {
                    None | Some("face_sets") | Some("sets") => false,
                    Some("objects") | Some("object") => true,
                    Some(other) => return Err(format!("`split` is \"{other}\", which isn't \"objects\" (one part for each object) or \"face_sets\" (each face set of each object, when there are sets)")),
                };
                                let unit = match &raw.unit {
                    None => None,
                    Some(u) => Some(crate::units::Unit::from_slug(&u.trim().to_ascii_lowercase()).ok_or_else(|| format!("`unit` is what one unit of the scene is: mm, cm, m or in, not \"{u}\""))?),
                };
                if unit.is_some() && raw.height.is_some() {
                    return Err("`unit` (what one unit of the scene is) and `height` (how tall the model is in metres) are two ways to set the size: give one".to_string());
                }
                if let Some(h) = raw.height {
                    positive("height", h)?;
                }
                let budgets: Vec<(String, usize)> = raw.budgets.unwrap_or_default().into_iter().collect();
                if let Some((name, _)) = budgets.iter().find(|(_, n)| *n < 24) {
                    return Err(format!("`budgets` gives {name} under 24: a low can't be under 24 triangles or quads"));
                }
                Ok(Step::Bake(Bake { path, triangles: raw.triangles, quads: raw.quads, side: raw.side, islands: raw.islands, explode: raw.explode, unit, height: raw.height, min_triangles: raw.min_triangles, budgets, objects_only }))
            }
            other => Err(format!("there is no step called \"{other}\" (the steps are {})", KINDS.join(", "))),
        }
    }
}

// What the file says for each step, before it is checked.

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PrimitiveRaw {
    shape: String,
    name: Option<String>,
    mode: Option<String>,
    position: Option<[f32; 3]>,
    /// Degrees about X, then Y, then Z (Blender's XYZ Euler).
    rotation: Option<[f32; 3]>,
    scale: Option<f32>,
    radius: Option<f32>,
    size: Option<[f32; 3]>,
    rounding: Option<f32>,
    thickness: Option<f32>,
    detail: Option<u32>,
    level: Option<u32>,
    caps: Option<bool>,
    iris: Option<f32>,
    pupil: Option<f32>,
    dish: Option<f32>,
    cap: Option<f32>,
    /// The Blobs shape's balls and capsules: each `[x, y, z, radius]`, or `[ax, ay, az, bx, by, bz, radius]` for a capsule.
    balls: Option<Vec<Vec<f32>>>,
    /// How far the Blobs melt into each other.
    blend: Option<f32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MergeRaw {
    objects: Vec<String>,
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemeshRaw {
    object: Option<String>,
    voxel: f32,
    #[serde(default)]
    keep_sharp: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectRaw {
    object: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CameraRaw {
    yaw: Option<f32>,
    pitch: Option<f32>,
    frame: Option<String>,
    zoom: Option<f32>,
    ortho: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FillRaw {
    object: Option<String>,
    colour: Option<Value>,
    color: Option<Value>,
    face_set: Option<Value>,
    mask: Option<Value>,
    shape: Option<Value>,
    feather: Option<f32>,
    channel: Option<Value>,
    value: Option<f32>,
    radial: Option<Value>,
    angular: Option<Value>,
    strength: Option<f32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StrokeRaw {
    object: Option<String>,
    tool: Option<String>,
    radius: Option<f32>,
    world_radius: Option<f32>,
    strength: Option<f32>,
    path: Option<Vec<[f32; 3]>>,
    screen: Option<Vec<[f32; 2]>>,
    surface: Option<Vec<Vec<f32>>>,
    pressure: Option<Value>,
    spacing: Option<f32>,
    #[serde(default)]
    invert: bool,
    trim: Option<bool>,
    colour: Option<Value>,
    color: Option<Value>,
    set: Option<u16>,
    #[serde(default)]
    allow_miss: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LidsRaw {
    object: Option<String>,
    eye: String,
    clearance: Option<f32>,
    reach: Option<f32>,
    upper: Option<LidEdgeRaw>,
    lower: Option<LidEdgeRaw>,
    tilt: Option<f32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LidEdgeRaw {
    cover: f32,
    rim: Option<f32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FurRaw {
    object: Option<String>,
    path: Vec<[f32; 3]>,
    radius: Option<f32>,
    lift: Option<f32>,
    #[serde(default)]
    blend: bool,
    taper: Option<f32>,
    spacing: Option<f32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenRaw {
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FaceSetsRaw {
    object: Option<String>,
    /// What to do: `clear` or `merge` (`do` is a word in Rust).
    #[serde(rename = "do")]
    action: String,
    sets: Option<Vec<u16>>,
    into: Option<u16>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WaitRaw {
    seconds: Option<f32>,
    frames: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShotRaw {
    path: String,
    width: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveRaw {
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BakeRaw {
    path: String,
    triangles: Option<usize>,
    quads: Option<usize>,
    side: Option<u32>,
    islands: Option<usize>,
    #[serde(default)]
    explode: bool,
    /// `objects` or `face_sets`: what a part is.
    split: Option<String>,
    unit: Option<String>,
    height: Option<f32>,
    min_triangles: Option<usize>,
    budgets: Option<std::collections::BTreeMap<String, usize>>,
}

fn positive(name: &str, v: f32) -> Result<(), String> {
    if v.is_finite() && v > 0.0 { Ok(()) } else { Err(format!("`{name}` has to be a number over 0")) }
}

fn spacing_of(spacing: Option<f32>) -> Result<f32, String> {
    let s = spacing.unwrap_or(DEFAULT_SPACING);
    if s.is_finite() && (0.5..=200.0).contains(&s) { Ok(s) } else { Err("`spacing` has to be between 0.5 and 200 points of the screen a frame".to_string()) }
}

/// A file the recipe writes: the path as it is given (relative to where Barro was started), with an extension if it has none.
fn out_path(text: &str, ext: &str) -> Result<PathBuf, String> {
    if text.trim().is_empty() {
        return Err("`path` is empty".to_string());
    }
    let p = PathBuf::from(text.trim());
    if p.file_name().is_none() {
        return Err(format!("`path` \"{text}\" has no file name"));
    }
    Ok(if p.extension().is_some() { p } else { p.with_extension(ext) })
}

/// A shape's name as the Add menu says it, ignoring case, spaces and dashes.
pub fn kind_named(name: &str) -> Option<Kind> {
    let squash = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    let want = squash(name);
    Kind::EVERY.into_iter().find(|k| squash(k.name()) == want)
}

impl Primitive {
    fn read(map: Map<String, Value>, names: &mut Names, first: bool) -> Result<Primitive, String> {
        let raw: PrimitiveRaw = fields(map)?;
        let kind = kind_named(&raw.shape).ok_or_else(|| format!("there is no shape called \"{}\" (the shapes are {})", raw.shape, Kind::EVERY.map(|k| k.name().to_lowercase()).join(", ")))?;
        // The first step replaces the sphere Barro opens on, unless it says to add beside it.
        let new_scene = match raw.mode.as_deref().map(|m| m.trim().to_lowercase()).as_deref() {
            None => first,
            Some("new") | Some("new_scene") => true,
            Some("add") => false,
            Some(m) => return Err(format!("`mode` is \"{m}\", which isn't \"add\" or \"new\"")),
        };
        let name = match raw.name {
            Some(n) if n.trim().is_empty() => return Err("`name` is empty".to_string()),
            Some(n) => n,
            None => {
                let base = kind.name().to_string();
                let taken: &[String] = if new_scene { &[] } else { &names.list };
                (1..).map(|i| if i == 1 { base.clone() } else { format!("{base} {i}") }).find(|c| !taken.contains(c)).unwrap_or(base)
            }
        };
        let mut s = Settings::starting(kind);
        for (field, v, slot) in [("radius", raw.radius, &mut s.radius), ("thickness", raw.thickness, &mut s.thickness), ("rounding", raw.rounding, &mut s.rounding), ("iris", raw.iris, &mut s.iris), ("pupil", raw.pupil, &mut s.pupil), ("dish", raw.dish, &mut s.dish), ("cap", raw.cap, &mut s.cap)] {
            if let Some(v) = v {
                if !v.is_finite() || v < 0.0 {
                    return Err(format!("`{field}` has to be a number of 0 or more"));
                }
                *slot = v;
            }
        }
        if let Some(size) = raw.size {
            if size.iter().any(|v| !v.is_finite() || *v <= 0.0) {
                return Err("`size` has to be three numbers over 0 (across, up, deep)".to_string());
            }
            s.size = Vec3::from_array(size);
        }
        if raw.radius.is_some_and(|r| r <= 0.0) {
            return Err("`radius` has to be over 0".to_string());
        }
        if raw.balls.is_some() || raw.blend.is_some() {
            if kind != Kind::Blobs {
                return Err(format!("`balls` and `blend` are for the Blobs shape, not {}", kind.name().to_lowercase()));
            }
            if let Some(list) = &raw.balls {
                s.blobs.balls = blob_balls(list, s.blobs.balls)?;
                s.blobs.count = list.len();
                s.blobs.picked = 0;
            }
            if let Some(b) = raw.blend {
                if !b.is_finite() || !(0.0..=20.0).contains(&b) {
                    return Err("`blend` has to be between 0 (a plain union) and 20, how wide the fillet between two surfaces is".to_string());
                }
                s.blobs.blend = b;
            }
        }
        if let Some(d) = raw.detail {
            s.detail = d;
        }
        if let Some(l) = raw.level {
            if l > crate::primitives::MAX_LEVEL {
                return Err(format!("`level` is at most {}", crate::primitives::MAX_LEVEL));
            }
            s.level = l;
        }
        if let Some(c) = raw.caps {
            s.caps = c;
        }
        let scale = raw.scale.unwrap_or(1.0);
        positive("scale", scale)?;
        let position = Vec3::from_array(raw.position.unwrap_or([0.0; 3]));
        let rotation = raw.rotation.unwrap_or([0.0; 3]);
        if !position.is_finite() || rotation.iter().any(|r| !r.is_finite()) {
            return Err("`position` and `rotation` have to be numbers".to_string());
        }
        // Not under the name of another object the recipe made (an object that is added is called what it says, or the scene is rebuilt).
        if new_scene {
            names.unknown = false;
            names.list.clear();
        } else if !names.unknown && names.list.contains(&name) {
            return Err(format!("there is an object called \"{name}\" already: give this one another `name`"));
        }
        names.list.push(name.clone());
        Ok(Primitive { name, new_scene, settings: s.fitted(), transform: placement(position, rotation, scale) })
    }
}

/// The Blobs shape's balls from a list: `[x, y, z, radius]` is a ball and `[ax, ay, az, bx, by, bz, radius]` a capsule from one end to the other. `slots` is
/// what the blob holds now, whose spare slots are kept as they are.
fn blob_balls(list: &[Vec<f32>], mut slots: [Ball; MAX_BALLS]) -> Result<[Ball; MAX_BALLS], String> {
    if list.is_empty() || list.len() > MAX_BALLS {
        return Err(format!("`balls` needs 1 to {MAX_BALLS} balls, not {}", list.len()));
    }
    for (i, b) in list.iter().enumerate() {
        let n = i + 1;
        if b.iter().any(|v| !v.is_finite()) {
            return Err(format!("ball {n} of `balls` has a number that isn't usable"));
        }
        let (a, e, radius) = match b.as_slice() {
            [x, y, z, r] => (Vec3::new(*x, *y, *z), Vec3::new(*x, *y, *z), *r),
            [ax, ay, az, bx, by, bz, r] => (Vec3::new(*ax, *ay, *az), Vec3::new(*bx, *by, *bz), *r),
            other => return Err(format!("ball {n} of `balls` has {} numbers: a ball is [x, y, z, radius] and a capsule [x, y, z, x, y, z, radius]", other.len())),
        };
        if !(0.02..=100.0).contains(&radius) {
            return Err(format!("ball {n} of `balls` has a radius of {radius}: it has to be between 0.02 and 100"));
        }
        slots[i] = Ball { a, b: e, radius };
    }
    Ok(slots)
}

/// Where an object stands: turned about X, then Y, then Z (degrees), scaled all round, and moved.
pub fn placement(position: Vec3, rotation_degrees: [f32; 3], scale: f32) -> Affine3A {
    let [x, y, z] = rotation_degrees.map(f32::to_radians);
    Affine3A::from_scale_rotation_translation(Vec3::splat(scale), Quat::from_euler(glam::EulerRot::ZYX, z, y, x), position)
}

impl Fill {
    fn read(map: Map<String, Value>, names: &Names) -> Result<Fill, String> {
        let raw: FillRaw = fields(map)?;
        names.check(&raw.object)?;
        if raw.strength.is_some_and(|s| !s.is_finite() || !(0.0..=1.0).contains(&s)) {
            return Err("`strength` has to be between 0 (nothing) and 1 (all the way to the colour)".to_string());
        }
        // What goes in: a whole colour, or (with `channel`) one channel of it, a number or a field.
        let channel = match &raw.channel {
            None => None,
            Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
                "r" | "red" => Some(0),
                "g" | "green" => Some(1),
                "b" | "blue" => Some(2),
                _ => return Err(format!("`channel` is \"r\", \"g\" or \"b\", not \"{s}\"")),
            },
            Some(_) => return Err("`channel` is \"r\", \"g\" or \"b\"".to_string()),
        };
        if raw.value.is_some_and(|v| !v.is_finite() || !(0.0..=1.0).contains(&v)) {
            return Err("`value` is how far up the channel goes, between 0 and 1".to_string());
        }
        let has_colour = raw.colour.is_some() || raw.color.is_some();
        if raw.radial.is_some() && raw.angular.is_some() {
            return Err("give a `radial` or an `angular` field, not both (two fills write one after the other)".to_string());
        }
        let angular = raw.angular.as_ref().map(|a| crate::shapefield::read_angular(a, "`angular`")).transpose()?;
        let paint = match (channel, &raw.radial) {
            (None, None) if angular.is_some() => return Err("an `angular` field is written to one `channel` (\"r\", \"g\" or \"b\"): say which".to_string()),
            (Some(_), None) if angular.is_some() && has_colour => return Err("give a `colour` (all three channels) or a `channel` (one of them), not both".to_string()),
            (Some(_), None) if angular.is_some() && raw.value.is_some() => return Err("an `angular` field gives the value at each point: give it or a `value`, not both".to_string()),
            (Some(channel), None) if angular.is_some() => Paint::Angular { channel, field: angular.expect("looked at just above") },
            (None, None) => {
                if raw.value.is_some() {
                    return Err("`value` goes with a `channel` (the one it is written to)".to_string());
                }
                match raw.colour.or(raw.color) {
                    Some(v) => Paint::Colour(colour_of(&v)?),
                    None => return Err("it needs a `colour`, \"#rrggbb\" or [red, green, blue] (or a `channel` with a `value`, or a `radial`)".to_string()),
                }
            }
            (None, Some(_)) => return Err("a `radial` field is written to one `channel` (\"r\", \"g\" or \"b\"): say which".to_string()),
            (Some(_), _) if has_colour => return Err("give a `colour` (all three channels) or a `channel` (one of them), not both".to_string()),
            (Some(channel), None) => Paint::Channel { channel, value: raw.value.unwrap_or(1.0) },
            (Some(channel), Some(r)) => {
                if raw.value.is_some() {
                    return Err("a `radial` field gives the value at each point: give it or a `value`, not both".to_string());
                }
                Paint::Radial { channel, field: crate::shapefield::read_radial(r, "`radial`")? }
            }
        };
        let sets = match raw.face_set {
            None => None,
            Some(Value::Number(n)) => Some(vec![set_number(&n)?]),
            Some(Value::Array(a)) => {
                if a.is_empty() {
                    return Err("`face_set` is a list with no numbers".to_string());
                }
                let mut list = Vec::new();
                for v in &a {
                    let Value::Number(n) = v else { return Err("`face_set` has to be a set's number, or a list of them".to_string()) };
                    list.push(set_number(n)?);
                }
                Some(list)
            }
            Some(_) => return Err("`face_set` has to be a set's number, or a list of them".to_string()),
        };
        let mask = match raw.mask {
            None | Some(Value::Bool(false)) => None,
            Some(Value::Bool(true)) => Some(false),
            Some(Value::String(s)) if s.trim().eq_ignore_ascii_case("outside") => Some(true),
            Some(Value::String(s)) if s.trim().eq_ignore_ascii_case("inside") => Some(false),
            Some(_) => return Err("`mask` is true (where the mask is, weighted by it) or \"outside\" (where it isn't, as the Paint bar's Fill does)".to_string()),
        };
        if raw.feather.is_some_and(|f| !f.is_finite() || f < 0.0) {
            return Err("`feather` is the width of the shape's soft edge in scene units, 0 (a hard edge) or more".to_string());
        }
        if raw.feather.is_some() && raw.shape.is_none() {
            return Err("`feather` is the soft edge of a `shape`: there is no shape to give it to".to_string());
        }
        let shape = raw.shape.as_ref().map(|v| crate::shapefield::Shape::read(v, "`shape`")).transpose()?;
        let region = match (sets, mask, shape) {
            (None, None, None) => Region::Object,
            (Some(sets), None, None) => Region::FaceSets(sets),
            (None, Some(outside), None) => Region::Mask { outside },
            (None, None, Some(shape)) => Region::Shape(shape),
            _ => return Err("give one of `face_set` (the points of a set), `mask` or `shape`, not more: a fill has one region".to_string()),
        };
        Ok(Fill { object: raw.object, paint, region, strength: raw.strength.unwrap_or(1.0), feather: raw.feather.unwrap_or(0.0) })
    }
}

/// A face set's number in a `fill`: 0 (the clay in no set) up to what a set can be.
fn set_number(n: &serde_json::Number) -> Result<u16, String> {
    n.as_u64().and_then(|v| u16::try_from(v).ok()).ok_or_else(|| format!("`face_set` has {n}, which isn't a set's number (0 is the clay in no set, then 1 and up)"))
}

impl Stroke {
    fn read(kind: &str, map: Map<String, Value>, names: &Names) -> Result<Stroke, String> {
        let raw: StrokeRaw = fields(map)?;
        names.check(&raw.object)?;
        let label: &'static str = match kind {
            "paint" => "paint",
            "face_set" => "face_set",
            _ => "stroke",
        };
        let tool = match (kind, raw.tool.as_deref()) {
            ("paint", None) => Tool::Paint,
            ("face_set", None) => Tool::FaceSet,
            (_, None) => return Err(format!("it has no `tool` (the brushes are {})", brushes())),
            (_, Some(name)) => Tool::parse(name).ok_or_else(|| format!("there is no brush called \"{name}\" (the brushes are {})", brushes()))?,
        };
        if !is_brush(tool) {
            return Err(format!("{} isn't a brush that a stroke can use (the brushes are {})", tool.name(), brushes()));
        }
        if kind == "paint" && tool != Tool::Paint || kind == "face_set" && tool != Tool::FaceSet {
            return Err(format!("this step uses the {} brush, not {}", if kind == "paint" { "Paint" } else { "Face set" }, tool.name()));
        }
        let surface = raw.surface.is_some();
        if surface && raw.radius.is_some() {
            return Err("a `surface` path needs `world_radius` (in model units), not `radius`: a radius in points of the screen means nothing when there is no view of the path".to_string());
        }
        if surface && raw.spacing.is_some() {
            return Err("`spacing` is points of the screen, which a `surface` path has none of: its dabs are spaced as the brush spaces them, a share of the radius".to_string());
        }
        if surface && (tool.drags() || tool == Tool::Stamp) {
            return Err(format!("{} can't follow a `surface` path: it takes hold of the clay and drags it along the screen, so it needs a `path` or a `screen` the camera sees", tool.name()));
        }
        let size = match (raw.radius, raw.world_radius) {
            (Some(r), None) => {
                if !r.is_finite() || !(1.0..=1000.0).contains(&r) {
                    return Err("`radius` is points of the screen, between 1 and 1000 (use `world_radius` for model units)".to_string());
                }
                Size::Screen(r)
            }
            (None, Some(r)) => {
                positive("world_radius", r)?;
                Size::World(r)
            }
            (Some(_), Some(_)) => return Err("give `radius` (points of the screen) or `world_radius` (model units), not both".to_string()),
            (None, None) if surface => return Err("a `surface` path needs a `world_radius` (model units): the brush's size on the clay".to_string()),
            (None, None) => return Err("it needs a `radius` (points of the screen) or a `world_radius` (model units)".to_string()),
        };
        if raw.strength.is_some_and(|s| !s.is_finite() || !(0.0..=1.0).contains(&s)) {
            return Err("`strength` has to be between 0 and 1".to_string());
        }
        let path = match (raw.path, raw.screen, raw.surface) {
            (Some(p), None, None) => Route::Model(p.into_iter().map(Vec3::from_array).collect()),
            (None, Some(p), None) => Route::Screen(p),
            (None, None, Some(p)) => Route::Surface(surface_points(&p)?),
            (None, None, None) => return Err("it needs a `path` (points on the model, each [x, y, z], seen through the camera), a `screen` (points of the view, each [across, down], 0 to 1) or a `surface` (points on the clay in the scene's space, each [x, y, z] or [x, y, z, nx, ny, nz])".to_string()),
            (Some(_), Some(_), None) => return Err("give `path` (points on the model) or `screen` (points of the view), not both".to_string()),
            _ => return Err("give one of `path` (points on the model, seen through the camera), `screen` (points of the view) or `surface` (points on the clay, no camera), not more than one".to_string()),
        };
        if path.len() == 0 {
            return Err("the path has no points".to_string());
        }
        let bad = match &path {
            Route::Model(p) => p.iter().position(|p| !p.is_finite()),
            Route::Screen(p) => p.iter().position(|p| p.iter().any(|v| !v.is_finite() || !(-0.5..=1.5).contains(v))),
            Route::Surface(_) => None,
        };
        if let Some(i) = bad {
            return Err(format!("point {} of the path isn't a usable place (a screen point is 0 to 1 across and down the view)", i + 1));
        }
        let pressure = match raw.pressure {
            None => Vec::new(),
            Some(Value::Number(n)) => vec![n.as_f64().unwrap_or(1.0) as f32; path.len()],
            Some(Value::Array(a)) => {
                let list: Vec<f32> = a.iter().filter_map(|v| v.as_f64().map(|f| f as f32)).collect();
                if list.len() != a.len() {
                    return Err("`pressure` has to be numbers".to_string());
                }
                if list.len() != path.len() {
                    return Err(format!("`pressure` has {} numbers for {} points: give one for each point, or one number for all", list.len(), path.len()));
                }
                list
            }
            Some(_) => return Err("`pressure` has to be a number or a list of numbers, one for each point".to_string()),
        };
        if pressure.iter().any(|p| !p.is_finite() || !(0.0..=1.0).contains(p)) {
            return Err("`pressure` has to be between 0 and 1".to_string());
        }
        let colour = match (raw.colour.or(raw.color), tool) {
            (Some(v), Tool::Paint) => Some(colour_of(&v)?),
            (Some(_), _) => return Err("`colour` is for the Paint brush".to_string()),
            (None, Tool::Paint) => return Err("the Paint brush needs a `colour`, \"#rrggbb\" or [red, green, blue]".to_string()),
            (None, _) => None,
        };
        let set = match (raw.set, tool) {
            (Some(0), _) => return Err("`set` has to be 1 or more (take clay out of a set with `invert`)".to_string()),
            (Some(s), Tool::FaceSet) => Some(s),
            (Some(_), _) => return Err("`set` is for the Face set brush".to_string()),
            (None, Tool::FaceSet) => return Err("the Face set brush needs a `set`, the number of the set to paint".to_string()),
            (None, _) => None,
        };
        Ok(Stroke { label, object: raw.object, tool, size, strength: raw.strength, path, pressure, spacing: spacing_of(raw.spacing)?, invert: raw.invert, trim: raw.trim, colour, set, allow_miss: raw.allow_miss })
    }
}

/// What is left of a path's points (or the pressures that go with them) once the ones that found no clay (`missed`) are left out, in order: with `allow_miss`
/// the stroke then begins at the first point that is on the clay and goes straight on from one to the next.
pub fn keep_hits<T: Copy>(items: &[T], missed: &[bool]) -> Vec<T> {
    items.iter().zip(missed).filter(|(_, m)| !**m).map(|(v, _)| *v).collect()
}

/// A `surface` path's points: `[x, y, z]` or `[x, y, z, nx, ny, nz]`, with the way the clay faces there.
fn surface_points(list: &[Vec<f32>]) -> Result<Vec<Point>, String> {
    list.iter()
        .enumerate()
        .map(|(i, p)| {
            if p.len() != 3 && p.len() != 6 {
                return Err(format!("point {} of `surface` has {} numbers: give [x, y, z], or [x, y, z, nx, ny, nz] with the clay's normal", i + 1, p.len()));
            }
            if p.iter().any(|v| !v.is_finite()) {
                return Err(format!("point {} of `surface` isn't a usable place", i + 1));
            }
            let normal = if p.len() == 6 {
                let n = Vec3::new(p[3], p[4], p[5]);
                if n.length() < 1e-6 {
                    return Err(format!("point {} of `surface` has a normal of no length ([nx, ny, nz] can't be 0, 0, 0)", i + 1));
                }
                Some(n.normalize())
            } else {
                None
            };
            Ok(Point { at: Vec3::new(p[0], p[1], p[2]), normal })
        })
        .collect()
}

/// The brushes a stroke can use: the ones that sculpt, paint or mark the clay under the pen (not the tools that draw an outline or a curve).
pub fn is_brush(tool: Tool) -> bool {
    !matches!(tool, Tool::Cut | Tool::Tube | Tool::Lathe | Tool::Trace | Tool::Rig | Tool::Lines)
}

fn brushes() -> String {
    Tool::ALL.into_iter().filter(|t| is_brush(*t)).map(|t| t.name().to_lowercase()).collect::<Vec<_>>().join(", ")
}

/// A colour as "#rrggbb" (or "#rgb"), or three numbers of 0 to 255.
pub fn colour_of(v: &Value) -> Result<[u8; 3], String> {
    match v {
        Value::String(s) => {
            let hex = s.trim().trim_start_matches('#');
            let digits: Option<Vec<u8>> = hex.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect();
            match (digits, hex.len()) {
                (Some(d), 6) => Ok([d[0] * 16 + d[1], d[2] * 16 + d[3], d[4] * 16 + d[5]]),
                (Some(d), 3) => Ok([d[0] * 17, d[1] * 17, d[2] * 17]),
                _ => Err(format!("the colour \"{s}\" isn't \"#rrggbb\"")),
            }
        }
        Value::Array(a) if a.len() == 3 => {
            let mut out = [0u8; 3];
            for (o, v) in out.iter_mut().zip(a) {
                *o = v.as_u64().filter(|n| *n <= 255).ok_or("a colour's numbers are whole numbers from 0 to 255")? as u8;
            }
            Ok(out)
        }
        _ => Err("the colour has to be \"#rrggbb\" or [red, green, blue] (0 to 255)".to_string()),
    }
}

// ---- comments and trailing commas ----

/// The text with `//` and `/* */` comments and the comma before a `]` or `}` blanked out (with spaces, so the line and column serde reports are
/// the file's own). What is inside a string is left alone.
pub fn strip_comments(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    let (mut i, mut in_string) = (0, false);
    while i < chars.len() {
        let c = chars[i];
        if in_string {
            out.push(c);
            if c == '\\' && i + 1 < chars.len() {
                out.push(chars[i + 1]);
                i += 1;
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
            out.push(c);
        } else if c == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                out.push(' ');
                i += 1;
            }
            continue;
        } else if c == '/' && chars.get(i + 1) == Some(&'*') {
            out.extend([' ', ' ']);
            i += 2;
            while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                out.push(if chars[i] == '\n' { '\n' } else { ' ' });
                i += 1;
            }
            if i < chars.len() {
                out.extend([' ', ' ']);
                i += 2;
            }
            continue;
        } else if c == ']' || c == '}' {
            // A comma left before it (with only blanks between) goes.
            if let Some(at) = out.iter().rposition(|c| !c.is_whitespace()) {
                if out[at] == ',' {
                    out[at] = ' ';
                }
            }
            out.push(c);
        } else {
            out.push(c);
        }
        i += 1;
    }
    out.into_iter().collect()
}

// ---- the stroke's path on the screen ----

/// One pen sample of a stroke: where it is on the screen and how hard it presses (0 to 1).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Sample {
    pub at: Pos2,
    pub pressure: f32,
}

/// The points of a path laid out a frame apiece: no two further than `step` apart, the first and the last of the path always there, the
/// pressure eased from one given point to the next (one for each point of `points`, or none, which is a full press).
pub fn plan(points: &[Pos2], pressure: &[f32], step: f32) -> Vec<Sample> {
    let at = |i: usize| Sample { at: points[i], pressure: pressure.get(i).copied().unwrap_or(1.0) };
    if points.is_empty() {
        return Vec::new();
    }
    let mut out = vec![at(0)];
    for i in 1..points.len() {
        let (a, b) = (at(i - 1), at(i));
        let n = ((b.at - a.at).length() / step.max(0.1)).ceil().max(1.0) as usize;
        if (b.at - a.at).length() < 1e-3 && (b.pressure - a.pressure).abs() < 1e-6 {
            continue;
        }
        for k in 1..=n {
            let t = k as f32 / n as f32;
            out.push(Sample { at: a.at + (b.at - a.at) * t, pressure: a.pressure + (b.pressure - a.pressure) * t });
        }
    }
    out
}

// ---- how a run is asked for ----

static LOADED: OnceLock<Recipe> = OnceLock::new();
static SCRATCH: OnceLock<PathBuf> = OnceLock::new();

/// The recipe file asked for: `BARRO_RECIPE=<file>`, or `--recipe <file>` (or `--recipe=<file>`) on the command line.
pub fn requested() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("BARRO_RECIPE").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    asked_on(std::env::args_os().skip(1))
}

fn asked_on(args: impl IntoIterator<Item = std::ffi::OsString>) -> Option<PathBuf> {
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.to_str() {
            Some("--recipe") => return it.next().map(PathBuf::from),
            Some(s) if s.starts_with("--recipe=") => return Some(PathBuf::from(&s["--recipe=".len()..])),
            _ => {}
        }
    }
    None
}

/// Called first thing in `main`, before any other thread exists (setting variables isn't safe after): a recipe's run keeps its preferences and its
/// recovery copies in a scratch folder of its own, so it is the same on any machine and never touches yours, and its autosave stays quiet.
pub fn prepare_env() {
    if requested().is_none() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("barro-recipe-{}", std::process::id()));
    // SAFETY: nothing else is running yet.
    unsafe {
        if std::env::var_os("BARRO_CONFIG_DIR").is_none() {
            std::env::set_var("BARRO_CONFIG_DIR", dir.join("config"));
            let _ = SCRATCH.set(dir.clone());
        }
        if std::env::var_os("BARRO_RECOVERY_DIR").is_none() {
            std::env::set_var("BARRO_RECOVERY_DIR", dir.join("recovery"));
            let _ = SCRATCH.set(dir.clone());
        }
        if std::env::var_os("BARRO_AUTOSAVE_SECS").is_none() {
            std::env::set_var("BARRO_AUTOSAVE_SECS", "1000000");
        }
    }
}

/// Reads the file asked for, once, and keeps it for the window. `None` when no recipe was asked for; an error is said and the run stops.
pub fn load_requested() -> Option<Result<(), String>> {
    let path = requested()?;
    Some(Recipe::load(&path).map(|r| {
        let _ = LOADED.set(r);
    }))
}

/// The recipe this run plays, if one was asked for and read.
pub fn loaded() -> Option<&'static Recipe> {
    LOADED.get()
}

/// Takes the scratch folder away at the end of a run.
pub fn clean_up() {
    if let Some(dir) = SCRATCH.get() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Recipe, String> {
        Recipe::parse(text)
    }

    fn fails(text: &str, words: &[&str]) {
        let why = parse(text).expect_err("this recipe should be refused");
        for w in words {
            assert!(why.contains(w), "`{why}` should say `{w}`");
        }
    }

    const GOOD: &str = r##"{
        // a small creature
        "steps": [
            { "step": "primitive", "shape": "sphere", "name": "body", "radius": 1.0, "level": 4 },
            { "step": "primitive", "shape": "Rounded cube", "name": "head", "size": [1, 0.8, 0.8], "position": [0, 1.2, 0.1], "rotation": [10, 0, 0], "scale": 0.9 },
            { "step": "merge", "objects": ["body", "head"], "name": "creature" },
            { "step": "remesh", "voxel": 0.05, "keep_sharp": true },
            { "step": "camera", "yaw": 20, "pitch": 15, "frame": "scene", "zoom": 0.8 },
            { "step": "stroke", "tool": "clay buildup", "radius": 40, "strength": 0.5, "path": [[0, 0, 1], [0.5, 0, 0.9]], "pressure": [0.3, 1.0] },
            { "step": "paint", "colour": "#e0a040", "radius": 30, "screen": [[0.4, 0.5], [0.6, 0.5]] },
            { "step": "face_set", "set": 2, "world_radius": 0.1, "path": [[0, 0, 1]] },
            { "step": "save", "path": "out/creature.barro" },
            { "step": "bake", "path": "out/creature", "triangles": 2000, "side": 1024 },
        ],
    }"##;

    #[test]
    fn a_good_recipe_reads() {
        let r = parse(GOOD).unwrap();
        let kinds: Vec<&str> = r.steps.iter().map(Step::kind).collect();
        assert_eq!(kinds, ["primitive", "primitive", "merge", "remesh", "camera", "stroke", "paint", "face_set", "save", "bake"]);
        assert_eq!(r.timeout, DEFAULT_TIMEOUT);
        let Step::Primitive(first) = &r.steps[0] else { panic!() };
        assert!(first.new_scene, "the first primitive replaces the sphere Barro opens on");
        assert_eq!(first.settings.level, 4);
        let Step::Primitive(second) = &r.steps[1] else { panic!() };
        assert!(!second.new_scene);
        assert_eq!(second.settings.kind, Kind::RoundedCube);
        assert_eq!(second.transform.translation, glam::Vec3A::new(0.0, 1.2, 0.1));
        let Step::Stroke(s) = &r.steps[5] else { panic!() };
        assert_eq!(s.tool, Tool::ClayBuildup);
        assert_eq!(s.size, Size::Screen(40.0));
        assert_eq!(s.pressure, vec![0.3, 1.0]);
        assert_eq!(s.spacing, DEFAULT_SPACING);
        let Step::Stroke(p) = &r.steps[6] else { panic!() };
        assert_eq!((p.tool, p.colour), (Tool::Paint, Some([0xe0, 0xa0, 0x40])));
        assert!(matches!(p.path, Route::Screen(_)));
        let Step::Stroke(f) = &r.steps[7] else { panic!() };
        assert_eq!((f.tool, f.set, f.size), (Tool::FaceSet, Some(2), Size::World(0.1)));
        let Step::Bake(b) = &r.steps[9] else { panic!() };
        assert_eq!((b.triangles, b.side, b.path.as_path()), (Some(2000), Some(1024), Path::new("out/creature.glb")));
    }

    #[test]
    fn a_bare_list_of_steps_is_a_recipe_too() {
        let r = parse(r#"[ { "step": "camera", "yaw": 10 } ]"#).unwrap();
        assert_eq!(r.steps.len(), 1);
    }

    #[test]
    fn comments_and_trailing_commas_go_but_strings_stay() {
        let text = "{ \"steps\": [ /* the lot */ { \"step\": \"save\", \"path\": \"a//b/c.barro\", }, // done\n ] }";
        let r = parse(text).unwrap();
        let Step::Save(s) = &r.steps[0] else { panic!() };
        assert_eq!(s.path, Path::new("a//b/c.barro"));
        // Line numbers survive, so a complaint from the JSON reader points at the right line.
        assert_eq!(strip_comments("a // b\nc").lines().count(), 2);
    }

    #[test]
    fn a_file_that_is_not_json_says_where() {
        fails("{ \"steps\": [ { \"step\": ", &["isn't valid JSON"]);
        fails("", &["isn't valid JSON"]);
    }

    #[test]
    fn the_top_level_is_checked() {
        fails("{}", &["no `steps`"]);
        fails(r#"{ "steps": [] }"#, &["no steps"]);
        fails(r#"{ "steps": 3 }"#, &["has to be a list"]);
        fails(r#"{ "steps": [ { "step": "camera" } ], "extra": 1 }"#, &["`extra`"]);
        fails(r#"{ "steps": [ { "step": "camera" } ], "timeout": -3 }"#, &["`timeout`"]);
        fails("7", &["list of steps"]);
    }

    #[test]
    fn every_bad_step_says_its_number_and_kind_and_what() {
        fails(r#"[ 5 ]"#, &["step 1", "an object"]);
        fails(r#"[ { "yaw": 3 } ]"#, &["step 1", "no `step`"]);
        fails(r#"[ { "step": 4 } ]"#, &["step 1", "has to be a word"]);
        fails(r#"[ { "step": "dance" } ]"#, &["step 1 (dance)", "no step called \"dance\""]);
        // A wrong kind of value and a field that isn't there, in the words serde uses.
        fails(r#"[ { "step": "remesh", "voxel": "big" } ]"#, &["step 1 (remesh)", "invalid type"]);
        fails(r#"[ { "step": "remesh" } ]"#, &["step 1 (remesh)", "missing field `voxel`"]);
        fails(r#"[ { "step": "remesh", "voxel": 0.1, "voxle": 3 } ]"#, &["unknown field `voxle`"]);
        fails(r#"[ { "step": "remesh", "voxel": 0 } ]"#, &["`voxel`", "over 0"]);
    }

    #[test]
    fn primitives_are_checked() {
        fails(r#"[ { "step": "primitive", "shape": "teapot" } ]"#, &["step 1 (primitive)", "no shape called \"teapot\"", "sphere"]);
        fails(r#"[ { "step": "primitive", "shape": "sphere", "radius": -1 } ]"#, &["`radius`"]);
        fails(r#"[ { "step": "primitive", "shape": "sphere", "mode": "later" } ]"#, &["`mode`"]);
        fails(r#"[ { "step": "primitive", "shape": "sphere", "level": 40 } ]"#, &["`level`"]);
        fails(r#"[ { "step": "primitive", "shape": "cylinder", "size": [1, 0, 1] } ]"#, &["`size`"]);
        fails(r#"[ { "step": "primitive", "shape": "sphere", "scale": 0 } ]"#, &["`scale`"]);
        fails(r#"[ { "step": "primitive", "shape": "sphere", "name": "a" }, { "step": "primitive", "shape": "sphere", "name": "a" } ]"#, &["step 2", "\"a\" already"]);
    }

    #[test]
    fn unnamed_primitives_get_names_a_later_step_can_use() {
        let r = parse(r#"[ { "step": "primitive", "shape": "sphere" }, { "step": "primitive", "shape": "sphere" }, { "step": "merge", "objects": ["Sphere", "Sphere 2"] } ]"#).unwrap();
        let Step::Primitive(b) = &r.steps[1] else { panic!() };
        assert_eq!(b.name, "Sphere 2");
    }

    #[test]
    fn steps_that_name_an_object_must_name_one_that_is_there() {
        fails(r#"[ { "step": "primitive", "shape": "sphere", "name": "body" }, { "step": "remesh", "voxel": 0.1, "object": "tail" } ]"#, &["step 2 (remesh)", "no object called \"tail\"", "\"body\""]);
        fails(r#"[ { "step": "select", "object": "ghost" } ]"#, &["no object called \"ghost\""]);
        fails(r#"[ { "step": "lids", "eye": "ghost" } ]"#, &["no object called \"ghost\""]);
        // A merged-away object is gone, and the first one carries the new name.
        let text = r#"[ { "step": "primitive", "shape": "sphere", "name": "a" }, { "step": "primitive", "shape": "sphere", "name": "b" }, { "step": "merge", "objects": ["a", "b"], "name": "ab" }, { "step": "select", "object": "OBJ" } ]"#;
        parse(&text.replace("OBJ", "ab")).unwrap();
        fails(&text.replace("OBJ", "b"), &["step 4", "no object called \"b\""]);
        fails(&text.replace("OBJ", "a"), &["step 4", "no object called \"a\""]);
    }

    #[test]
    fn merges_are_checked() {
        fails(r#"[ { "step": "merge", "objects": ["Sphere"] } ]"#, &["step 1 (merge)", "two objects or more"]);
        fails(r#"[ { "step": "merge", "objects": ["Sphere", "Sphere"] } ]"#, &["twice"]);
        fails(r#"[ { "step": "merge" } ]"#, &["missing field `objects`"]);
    }

    #[test]
    fn fills_are_read_and_checked() {
        let fill = |extra: &str| format!(r##"[ {{ "step": "fill", {extra} }} ]"##);
        let read = |extra: &str| match parse(&fill(extra)).unwrap().steps.remove(0) {
            Step::Fill(f) => f,
            _ => panic!("not a fill"),
        };
        // No region is all of the object; the colour is a hex string or three numbers, `color` too.
        let f = read(r##""colour": "#e8a96a""##);
        assert_eq!((f.paint.clone(), f.region.clone(), f.strength, f.object.clone(), f.feather), (Paint::Colour([0xe8, 0xa9, 0x6a]), Region::Object, 1.0, None, 0.0));
        assert_eq!(read(r#""color": [1, 2, 3], "object": "Sphere", "strength": 0.25"#).strength, 0.25);
        // A face set is a number or a list of them, 0 being the clay in no set.
        assert_eq!(read(r##""colour": "#fff", "face_set": 3"##).region, Region::FaceSets(vec![3]));
        assert_eq!(read(r##""colour": "#fff", "face_set": [2, 0, 5]"##).region, Region::FaceSets(vec![2, 0, 5]));
        // The mask: where it is, or (outside) where it isn't.
        assert_eq!(read(r##""colour": "#fff", "mask": true"##).region, Region::Mask { outside: false });
        assert_eq!(read(r##""colour": "#fff", "mask": "outside""##).region, Region::Mask { outside: true });
        assert_eq!(read(r##""colour": "#fff", "mask": false"##).region, Region::Object);
        fails(&fill(r#""face_set": 2"#), &["step 1 (fill)", "needs a `colour`"]);
        fails(&fill(r##""colour": "#ggg""##), &["step 1 (fill)", "isn't \"#rrggbb\""]);
        fails(&fill(r##""colour": "#fff", "strength": 1.5"##), &["`strength`", "0 (nothing) and 1"]);
        fails(&fill(r##""colour": "#fff", "face_set": 2, "mask": true"##), &["`face_set`", "`mask`", "`shape`", "not more"]);
        fails(&fill(r##""colour": "#fff", "face_set": []"##), &["`face_set` is a list with no numbers"]);
        fails(&fill(r##""colour": "#fff", "face_set": -1"##), &["`face_set` has -1", "isn't a set's number"]);
        fails(&fill(r##""colour": "#fff", "face_set": 70000"##), &["`face_set` has 70000"]);
        fails(&fill(r##""colour": "#fff", "face_set": "head""##), &["`face_set` has to be a set's number"]);
        fails(&fill(r##""colour": "#fff", "face_set": [1, "x"]"##), &["`face_set` has to be a set's number"]);
        fails(&fill(r##""colour": "#fff", "mask": "inverted""##), &["`mask` is true", "\"outside\""]);
        fails(&fill(r##""colour": "#fff", "object": "ghost""##), &["step 1 (fill)", "no object called \"ghost\""]);
        fails(&fill(r##""colour": "#fff", "radius": 3"##), &["step 1 (fill)", "unknown field `radius`"]);
    }

    #[test]
    fn fills_by_shape_and_by_channel_are_read_and_checked() {
        let fill = |extra: &str| format!(r##"[ {{ "step": "fill", {extra} }} ]"##);
        let read = |extra: &str| match parse(&fill(extra)).unwrap().steps.remove(0) {
            Step::Fill(f) => f,
            _ => panic!("not a fill"),
        };
        // A shape is the region, with its feather in scene units; the muzzle is a smooth union of a mirrored ellipse and one more.
        let f = read(
            r##""colour": "#f4e6cc", "feather": 0.025, "shape": { "union": [
                { "ellipse": { "centre": [0.2, 0.02, 0.5], "radii": [0.27, 0.22], "rotate": 0, "view": [0, 0, 1], "facing": 0.15 }, "mirror": "x" },
                { "ellipse": { "centre": [0, -0.12, 0.5], "radii": [0.22, 0.16] } } ], "smooth": 0.08 }"##,
        );
        assert_eq!((f.feather, f.paint.clone()), (0.025, Paint::Colour([0xf4, 0xe6, 0xcc])));
        let Region::Shape(shape) = &f.region else { panic!("not a shape") };
        let crate::shapefield::Kind::Union { items, smooth } = &shape.kind else { panic!("not a union") };
        assert_eq!((items.len(), *smooth, items[0].mirror, items[1].mirror), (2, 0.08, Some(crate::shapefield::Axis::X), None));
        // A channel moves one channel towards a value (1 unless said), the colour left out.
        assert_eq!(read(r#""channel": "g", "shape": { "sphere": { "centre": [0, 0, 0], "radius": 1 } }"#).paint, Paint::Channel { channel: 1, value: 1.0 });
        assert_eq!(read(r#""channel": "R", "value": 0.25"#).paint, Paint::Channel { channel: 0, value: 0.25 });
        assert_eq!(read(r#""channel": "blue", "value": 0"#).region, Region::Object);
        // A radial field writes the distance from an axis into a channel.
        let f = read(r#""object": "Sphere", "channel": "r", "radial": { "point": [0.42, 0.6, 1.0], "axis": [0, 0, 1], "radius": 0.3, "invert": true }"#);
        let Paint::Radial { channel, field } = f.paint else { panic!("not a radial") };
        assert_eq!((channel, field.radius, field.invert, field.axis), (0, 0.3, true, Vec3::Z));
        // An angular field writes noise round an axis into a channel; it needs a channel, and goes alone.
        let f = read(r#""channel": "g", "angular": { "point": [0.42, 0.6, 1.0], "axis": [0, 0, 1], "count": 23 }"#);
        let Paint::Angular { channel, field } = f.paint else { panic!("not an angular") };
        assert_eq!((channel, field.count, field.seed), (1, 23, 0));
        fails(&fill(r#""angular": { "point": [0, 0, 0], "axis": [0, 0, 1], "count": 9 }"#), &["`angular`", "`channel`"]);
        fails(&fill(r#""channel": "g", "value": 1, "angular": { "point": [0, 0, 0], "axis": [0, 0, 1], "count": 9 }"#), &["`angular`", "not both"]);
        fails(&fill(r#""channel": "g", "radial": { "point": [0, 0, 0], "axis": [0, 0, 1], "radius": 1 }, "angular": { "point": [0, 0, 0], "axis": [0, 0, 1], "count": 9 }"#), &["`radial`", "`angular`", "not both"]);
        // Mistakes name the field.
        fails(&fill(r##""colour": "#fff", "shape": { "ellipse": { "centre": [0, 0, 0], "radi": [1, 1] } }"##), &["step 1 (fill)", "`shape`.ellipse", "unknown field `radi`"]);
        fails(&fill(r##""colour": "#fff", "shape": { "ball": 1 }"##), &["`shape`", "unknown field `ball`"]);
        fails(&fill(r##""colour": "#fff", "shape": { "sphere": { "centre": [0, 0, 0], "radius": 1 } }, "face_set": 2"##), &["`face_set`", "`shape`", "not more"]);
        fails(&fill(r##""colour": "#fff", "feather": 0.1"##), &["`feather`", "no shape"]);
        fails(&fill(r##""colour": "#fff", "feather": -1, "shape": { "sphere": { "centre": [0, 0, 0], "radius": 1 } }"##), &["`feather`", "0 (a hard edge) or more"]);
        fails(&fill(r##""colour": "#fff", "channel": "r""##), &["`colour`", "`channel`", "not both"]);
        fails(&fill(r#""channel": "alpha""#), &["`channel` is", "\"alpha\""]);
        fails(&fill(r#""channel": "r", "value": 2"#), &["`value`", "between 0 and 1"]);
        fails(&fill(r#""value": 0.5"#), &["`value` goes with a `channel`"]);
        fails(&fill(r#""radial": { "point": [0, 0, 0], "axis": [0, 0, 1], "radius": 1 }"#), &["`radial`", "`channel`"]);
        fails(&fill(r#""channel": "r", "value": 1, "radial": { "point": [0, 0, 0], "axis": [0, 0, 1], "radius": 1 }"#), &["`radial`", "not both"]);
        fails(&fill(r#""channel": "r", "radial": { "point": [0, 0, 0], "axis": [0, 0, 1], "radius": 0 }"#), &["step 1 (fill)", "`radial`", "`radius`"]);
        fails(&fill(r#""channel": "r", "radial": { "point": [0, 0, 0], "axis": [0, 0, 1], "radius": 1, "reach": 2 }"#), &["`radial`", "unknown field `reach`"]);
    }

    #[test]
    fn surface_paths_are_read_and_checked() {
        let stroke = |extra: &str| format!(r#"[ {{ "step": "stroke", "tool": "inflate", {extra} }} ]"#);
        let read = |extra: &str| match parse(&stroke(extra)).unwrap().steps.remove(0) {
            Step::Stroke(s) => s,
            _ => panic!("not a stroke"),
        };
        // Three numbers a point, or six with the clay's normal (which is made a unit length).
        let s = read(r#""world_radius": 0.1, "surface": [[0, 0, 1], [0, 2, 0, 0, 0, 3]]"#);
        assert_eq!(s.size, Size::World(0.1));
        let Route::Surface(p) = &s.path else { panic!("not a surface path") };
        assert_eq!((p.len(), p[0].normal, p[1].at, p[1].normal), (2, None, Vec3::new(0.0, 2.0, 0.0), Some(Vec3::Z)));
        assert_eq!(s.path.len(), 2);
        // The paint and face set steps take one too, and pressure goes with the points.
        let paint = parse(r##"[ { "step": "paint", "colour": "#fff", "world_radius": 0.1, "surface": [[0, 0, 1], [0, 1, 1]], "pressure": [0.2, 1], "allow_miss": true } ]"##).unwrap();
        let Step::Stroke(p) = &paint.steps[0] else { panic!("not a stroke") };
        assert!(matches!(p.path, Route::Surface(_)) && p.allow_miss && p.pressure == vec![0.2, 1.0] && p.tool == Tool::Paint);
        parse(r#"[ { "step": "face_set", "set": 2, "world_radius": 0.1, "surface": [[0, 0, 1]] } ]"#).unwrap();
        // The size has to be in model units: there is no view for a radius in points to mean anything in.
        fails(&stroke(r#""radius": 30, "surface": [[0, 0, 1]]"#), &["step 1 (stroke)", "`surface`", "needs `world_radius`", "points of the screen means nothing"]);
        fails(&stroke(r#""surface": [[0, 0, 1]]"#), &["`surface`", "needs a `world_radius`"]);
        fails(&stroke(r#""world_radius": 0.1, "surface": [[0, 0, 1]], "spacing": 4"#), &["`spacing`", "`surface`"]);
        fails(&stroke(r#""world_radius": 0.1, "surface": [[0, 0, 1]], "path": [[0, 0, 1]]"#), &["not more than one"]);
        fails(&stroke(r#""world_radius": 0.1, "surface": [[0, 0, 1]], "screen": [[0.5, 0.5]]"#), &["not more than one"]);
        fails(&stroke(r#""world_radius": 0.1, "surface": []"#), &["no points"]);
        fails(&stroke(r#""world_radius": 0.1, "surface": [[0, 0]]"#), &["point 1 of `surface` has 2 numbers", "[x, y, z, nx, ny, nz]"]);
        fails(&stroke(r#""world_radius": 0.1, "surface": [[0, 0, 1], [0, 0, 1, 0, 1]]"#), &["point 2 of `surface` has 5 numbers"]);
        fails(&stroke(r#""world_radius": 0.1, "surface": [[0, 0, 1, 0, 0, 0]]"#), &["point 1 of `surface`", "normal of no length"]);
        fails(&stroke(r#""world_radius": 0.1, "surface": [[0, 0, 1], [0, 0, 1]], "pressure": [1]"#), &["1 numbers for 2 points"]);
        fails(&stroke(r#""world_radius": 0.1, "surface": [["a", 0, 1]]"#), &["step 1 (stroke)", "invalid type"]);
        fails(r#"[ { "step": "stroke", "tool": "grab", "world_radius": 0.1, "surface": [[0, 0, 1]] } ]"#, &["Grab can't follow a `surface` path"]);
        fails(r#"[ { "step": "stroke", "tool": "snake hook", "world_radius": 0.1, "surface": [[0, 0, 1]] } ]"#, &["can't follow a `surface` path"]);
        // The screen's own paths still need their own words, and still say so.
        fails(&stroke(r#""radius": 20"#), &["needs a `path`", "`surface`"]);
        let m = read(r#""radius": 20, "path": [[0, 0, 1], [0, 1, 1]], "allow_miss": true"#);
        assert!(m.allow_miss && matches!(m.path, Route::Model(_)));
    }

    #[test]
    fn allow_miss_leaves_out_the_points_that_miss_and_begins_at_the_first_that_is_on_the_clay() {
        let missed = [true, true, false, true, false, false];
        assert_eq!(keep_hits(&[0.1, 0.2, 0.3, 0.4, 0.5, 0.6], &missed), vec![0.3, 0.5, 0.6]);
        assert_eq!(keep_hits(&[1, 2], &[false, false]), vec![1, 2]);
        assert!(keep_hits(&[1, 2], &[true, true]).is_empty());
    }

    #[test]
    fn strokes_are_checked() {
        let stroke = |extra: &str| format!(r#"[ {{ "step": "stroke", {extra} }} ]"#);
        let ok = r#""tool": "draw", "radius": 20, "path": [[0, 0, 1]]"#;
        parse(&stroke(ok)).unwrap();
        fails(&stroke(r#""radius": 20, "path": [[0, 0, 1]]"#), &["step 1 (stroke)", "no `tool`", "draw"]);
        fails(&stroke(r#""tool": "cuddle", "radius": 20, "path": [[0, 0, 1]]"#), &["no brush called \"cuddle\""]);
        fails(&stroke(r#""tool": "tube", "radius": 20, "path": [[0, 0, 1]]"#), &["Tube isn't a brush"]);
        fails(&stroke(r#""tool": "draw", "path": [[0, 0, 1]]"#), &["needs a `radius`"]);
        fails(&stroke(r#""tool": "draw", "radius": 20, "world_radius": 1, "path": [[0, 0, 1]]"#), &["not both"]);
        fails(&stroke(r#""tool": "draw", "radius": 0, "path": [[0, 0, 1]]"#), &["`radius`"]);
        fails(&stroke(r#""tool": "draw", "radius": 20"#), &["needs a `path`"]);
        fails(&stroke(r#""tool": "draw", "radius": 20, "path": []"#), &["no points"]);
        fails(&stroke(r#""tool": "draw", "radius": 20, "path": [[0, 0, 1]], "screen": [[0.5, 0.5]]"#), &["not both"]);
        fails(&stroke(r#""tool": "draw", "radius": 20, "screen": [[0.5, 9]]"#), &["point 1"]);
        fails(&stroke(r#""tool": "draw", "radius": 20, "path": [[0, 0, 1]], "strength": 3"#), &["`strength`"]);
        fails(&stroke(r#""tool": "draw", "radius": 20, "path": [[0, 0, 1], [0, 0, 2]], "pressure": [1]"#), &["1 numbers for 2 points"]);
        fails(&stroke(r#""tool": "draw", "radius": 20, "path": [[0, 0, 1]], "pressure": [7]"#), &["`pressure`", "0 and 1"]);
        fails(&stroke(r#""tool": "draw", "radius": 20, "path": [[0, 0, 1]], "spacing": 0"#), &["`spacing`"]);
        fails(&stroke(r#""tool": "draw", "radius": 20, "path": [[0, 0, 1]], "spacing": 500"#), &["`spacing`", "0.5 and 200"]);
        // The distance a frame is `spacing`: a stroke's own `step` key says which step it is, so it could never be set by that name.
        let Step::Stroke(sp) = &parse(&stroke(r#""tool": "draw", "radius": 20, "path": [[0, 0, 1], [0, 0, 2]], "spacing": 2.5"#)).unwrap().steps[0] else { panic!("not a stroke") };
        assert_eq!(sp.spacing, 2.5);
        fails(&stroke(r##""tool": "draw", "radius": 20, "path": [[0, 0, 1]], "colour": "#fff""##), &["Paint brush"]);
        parse(&stroke(r#""tool": "draw", "radius": 20, "path": [[0, 0, 1]], "pressure": 0.5"#)).unwrap();
        let Step::Stroke(t) = &parse(&stroke(r#""tool": "scrape", "radius": 20, "path": [[0, 0, 1]], "trim": true"#)).unwrap().steps[0] else { panic!("not a stroke") };
        assert_eq!(t.trim, Some(true));
    }

    #[test]
    fn paint_and_face_set_steps_need_what_their_brush_needs() {
        fails(r#"[ { "step": "paint", "radius": 20, "path": [[0, 0, 1]] } ]"#, &["step 1 (paint)", "needs a `colour`"]);
        fails(r#"[ { "step": "paint", "colour": "red", "radius": 20, "path": [[0, 0, 1]] } ]"#, &["isn't \"#rrggbb\""]);
        fails(r#"[ { "step": "paint", "colour": [1, 2], "radius": 20, "path": [[0, 0, 1]] } ]"#, &["[red, green, blue]"]);
        fails(r#"[ { "step": "paint", "colour": [1, 2, 300], "radius": 20, "path": [[0, 0, 1]] } ]"#, &["0 to 255"]);
        fails(r##"[ { "step": "paint", "tool": "draw", "colour": "#fff", "radius": 20, "path": [[0, 0, 1]] } ]"##, &["Paint brush, not Draw"]);
        fails(r#"[ { "step": "face_set", "radius": 20, "path": [[0, 0, 1]] } ]"#, &["step 1 (face_set)", "needs a `set`"]);
        fails(r#"[ { "step": "face_set", "set": 0, "radius": 20, "path": [[0, 0, 1]] } ]"#, &["1 or more"]);
        let r = parse(r##"[ { "step": "paint", "colour": [10, 20, 30], "radius": 20, "path": [[0, 0, 1]] }, { "step": "paint", "colour": "#abc", "radius": 20, "path": [[0, 0, 1]] } ]"##).unwrap();
        let Step::Stroke(a) = &r.steps[0] else { panic!() };
        let Step::Stroke(b) = &r.steps[1] else { panic!() };
        assert_eq!((a.colour, b.colour), (Some([10, 20, 30]), Some([0xaa, 0xbb, 0xcc])));
    }

    #[test]
    fn lids_are_the_plain_fit_unless_an_upper_or_lower_lid_is_given() {
        const HEAD: &str = r#"{ "step": "primitive", "shape": "sphere", "name": "head" }, { "step": "primitive", "shape": "eye", "name": "eye" }"#;
        let lids = |fields: &str| parse(&format!(r#"[ {HEAD}, {{ "step": "lids", "eye": "eye", "object": "head"{fields} }} ]"#));
        let Step::Lids(plain) = &lids("").unwrap().steps[2] else { panic!() };
        assert_eq!((plain.upper, plain.lower, plain.tilt), (None, None, None));
        let r = lids(r#", "upper": { "cover": 0.35, "rim": 0.08 }, "lower": { "cover": 0.2 }, "tilt": 5"#).unwrap();
        let Step::Lids(l) = &r.steps[2] else { panic!() };
        assert_eq!(l.upper, Some(LidEdge { cover: 0.35, rim: 0.08 }));
        assert_eq!(l.lower, Some(LidEdge { cover: 0.2, rim: crate::lids::RIM }));
        assert_eq!(l.tilt, Some(5.0));
        for (fields, words) in [
            (r#", "upper": { "cover": 0 }"#, &["`upper`", "`cover`"][..]),
            (r#", "lower": { "cover": 1.5 }"#, &["`lower`", "`cover`"]),
            (r#", "upper": { "cover": 0.3, "rim": 0.9 }"#, &["`rim`"]),
            (r#", "upper": { "cover": 0.3, "thick": 1 }"#, &["unknown field `thick`"]),
            (r#", "upper": { "rim": 0.1 }"#, &["missing field `cover`"]),
            (r#", "tilt": 5"#, &["`tilt`", "needs an `upper` or a `lower`"]),
            (r#", "upper": { "cover": 0.3 }, "tilt": 80"#, &["`tilt`", "between -60 and 60"]),
        ] {
            let why = lids(fields).expect_err("this lid should be refused");
            for w in words {
                assert!(why.contains(w), "`{why}` should say `{w}`");
            }
        }
    }

    #[test]
    fn camera_lids_fur_save_and_bake_are_checked() {
        fails(r#"[ { "step": "camera", "frame": "moon" } ]"#, &["`frame`", "moon"]);
        fails(r#"[ { "step": "camera", "pitch": 95 } ]"#, &["`pitch`"]);
        fails(r#"[ { "step": "camera", "zoom": 0 } ]"#, &["`zoom`"]);
        fails(r#"[ { "step": "lids", "eye": "Sphere", "object": "Sphere" } ]"#, &["can't be the object"]);
        fails(r#"[ { "step": "fur", "path": [[0, 0, 1]] } ]"#, &["step 1 (fur)", "two points"]);
        fails(r#"[ { "step": "fur", "path": [[0, 0, 1], [0, 1, 1]], "radius": 4 } ]"#, &["`radius`"]);
        fails(r#"[ { "step": "save", "path": "a.glb" } ]"#, &["end in .barro"]);
        fails(r#"[ { "step": "save", "path": "" } ]"#, &["`path` is empty"]);
        fails(r#"[ { "step": "bake", "path": "a", "triangles": 100, "quads": 100 } ]"#, &["give one"]);
        fails(r#"[ { "step": "bake", "path": "a", "triangles": 3 } ]"#, &["under 24"]);
        fails(r#"[ { "step": "bake", "path": "a", "side": 100 } ]"#, &["`side`"]);
        let r = parse(r#"[ { "step": "save", "path": "out/x" }, { "step": "fur", "path": [[0, 0, 1], [0, 1, 1]] } ]"#).unwrap();
        let Step::Save(s) = &r.steps[0] else { panic!() };
        assert_eq!(s.path, Path::new("out/x.barro"));
    }

    #[test]
    fn a_bake_takes_a_unit_or_a_height_a_floor_and_counts_for_objects() {
        let r = parse(r#"[ { "step": "bake", "path": "a", "triangles": 3000, "unit": "M", "min_triangles": 300, "budgets": { "eye_l": 400, "eye_r": 400 } } ]"#).unwrap();
        let Step::Bake(b) = &r.steps[0] else { panic!() };
        assert_eq!((b.unit, b.height, b.min_triangles), (Some(crate::units::Unit::M), None, Some(300)));
        assert_eq!(b.budgets, [("eye_l".to_string(), 400), ("eye_r".to_string(), 400)]);
        let r = parse(r#"[ { "step": "bake", "path": "a", "height": 1.2 } ]"#).unwrap();
        let Step::Bake(b) = &r.steps[0] else { panic!() };
        assert_eq!((b.unit, b.height, b.min_triangles, b.budgets.len()), (None, Some(1.2), None, 0));
        fails(r#"[ { "step": "bake", "path": "a", "unit": "m", "height": 1 } ]"#, &["give one"]);
        fails(r#"[ { "step": "bake", "path": "a", "unit": "yards" } ]"#, &["`unit`", "yards"]);
        fails(r#"[ { "step": "bake", "path": "a", "height": 0 } ]"#, &["`height`"]);
        fails(r#"[ { "step": "bake", "path": "a", "budgets": { "eye": 5 } } ]"#, &["`budgets`", "eye"]);
    }

    #[test]
    fn shapes_are_found_by_their_menu_names() {
        assert_eq!(kind_named("rounded_cube"), Some(Kind::RoundedCube));
        assert_eq!(kind_named("Rounded cube"), Some(Kind::RoundedCube));
        assert_eq!(kind_named("roundedcube"), Some(Kind::RoundedCube));
        assert_eq!(kind_named("EYE"), Some(Kind::Eye));
        assert_eq!(kind_named("male stylised"), Some(Kind::MaleStylised));
    }

    #[test]
    fn a_placement_turns_about_x_then_y_then_z() {
        let m = placement(Vec3::new(1.0, 2.0, 3.0), [90.0, 0.0, 0.0], 2.0);
        // A point up the Y axis is turned about X onto Z, doubled, and moved.
        let p = m.transform_point3(Vec3::Y);
        assert!((p - Vec3::new(1.0, 2.0, 5.0)).length() < 1e-5, "{p:?}");
        let both = placement(Vec3::ZERO, [90.0, 0.0, 90.0], 1.0);
        // X first (Y goes to Z), then Z (Z stays): the same point.
        assert!((both.transform_point3(Vec3::Y) - Vec3::Z).length() < 1e-5);
        assert!((both.transform_point3(Vec3::X) - Vec3::Y).length() < 1e-5);
    }

    #[test]
    fn a_path_is_laid_out_a_frame_apiece() {
        let pts = [Pos2::new(0.0, 0.0), Pos2::new(30.0, 0.0), Pos2::new(30.0, 10.0)];
        let plan = plan(&pts, &[0.0, 1.0, 0.5], 10.0);
        // Three frames for the first leg, one for the second, and the path's own ends.
        assert_eq!(plan.len(), 1 + 3 + 1);
        assert_eq!(plan[0].at, pts[0]);
        assert_eq!(plan.last().unwrap().at, pts[2]);
        assert!(plan.windows(2).all(|w| (w[1].at - w[0].at).length() <= 10.0 + 1e-3));
        // The pressure rises along the first leg to the second point's and eases to the third's.
        assert!(plan[1].pressure > plan[0].pressure && plan[3].pressure == 1.0 && plan[4].pressure == 0.5);
        // No pressure given: a full press all the way.
        assert!(super::plan(&pts, &[], 10.0).iter().all(|s| s.pressure == 1.0));
        // One point is a press and no more; a point said twice is not two.
        assert_eq!(super::plan(&pts[..1], &[], 10.0).len(), 1);
        assert_eq!(super::plan(&[pts[0], pts[0]], &[], 10.0).len(), 1);
    }

    #[test]
    fn the_command_line_and_the_environment_ask_for_a_recipe() {
        let args = |a: &[&str]| asked_on(a.iter().map(std::ffi::OsString::from));
        assert_eq!(args(&["--recipe", "a.json"]), Some(PathBuf::from("a.json")));
        assert_eq!(args(&["x.barro", "--recipe=b.json"]), Some(PathBuf::from("b.json")));
        assert_eq!(args(&["x.barro"]), None);
        assert_eq!(args(&["--recipe"]), None);
    }

    #[test]
    fn every_kind_is_listed_and_every_listed_kind_is_read() {
        // The words that list the steps are the ones the reader knows, bake and the new ones included.
        for want in ["primitive", "merge", "remesh", "select", "camera", "stroke", "paint", "face_set", "face_sets", "lids", "fur", "open", "save", "bake", "wait", "shot", "fill"] {
            assert!(KINDS.contains(&want), "{want} is missing from the list of steps");
        }
        assert_eq!(KINDS.len(), 17);
        for kind in KINDS {
            // Whatever is wrong with an empty step, it isn't that the step is unknown.
            let why = parse(&format!(r#"[ {{ "step": "{kind}" }} ]"#)).err().unwrap_or_default();
            assert!(!why.contains("no step called"), "{kind} is listed but not read: {why}");
        }
        for text in [r#"[ { "step": "dance" } ]"#, r#"[ { "yaw": 3 } ]"#] {
            let why = parse(text).unwrap_err();
            for kind in KINDS {
                assert!(why.contains(kind), "`{why}` should list {kind}");
            }
        }
        // Every kind a step reports for itself is a kind that can be written.
        let r = parse(r#"[ { "step": "wait", "frames": 2 }, { "step": "shot", "path": "a.png" }, { "step": "open", "path": "a.barro" }, { "step": "face_sets", "do": "clear" } ]"#).unwrap();
        for s in &r.steps {
            assert!(KINDS.contains(&s.kind()), "{} isn't a listed kind", s.kind());
        }
    }

    #[test]
    fn a_fur_step_takes_a_taper_and_a_spacing() {
        let fur = |extra: &str| format!(r#"[ {{ "step": "fur", "path": [[0, 0, 1], [0, 1, 1]]{extra} }} ]"#);
        let Step::Fur(f) = &parse(&fur("")).unwrap().steps[0] else { panic!() };
        assert_eq!((f.taper, f.spacing), (FUR_TAPER, DEFAULT_SPACING));
        assert_eq!(FUR_TAPER, 1.0, "the Clump of hair button's taper");
        let Step::Fur(f) = &parse(&fur(r#", "taper": 0.25, "spacing": 3"#)).unwrap().steps[0] else { panic!() };
        assert_eq!((f.taper, f.spacing), (0.25, 3.0));
        parse(&fur(r#", "taper": 0"#)).unwrap();
        fails(&fur(r#", "taper": 1.5"#), &["step 1 (fur)", "`taper`", "0 (as thick", "1 (to a point)"]);
        fails(&fur(r#", "taper": -0.1"#), &["`taper`"]);
        fails(&fur(r#", "spacing": 0"#), &["step 1 (fur)", "`spacing`"]);
    }

    #[test]
    fn wait_needs_seconds_or_frames() {
        let Step::Wait(w) = &parse(r#"[ { "step": "wait", "seconds": 1.5 } ]"#).unwrap().steps[0] else { panic!() };
        assert_eq!(*w, Wait::Seconds(1.5));
        let Step::Wait(w) = &parse(r#"[ { "step": "wait", "frames": 30 } ]"#).unwrap().steps[0] else { panic!() };
        assert_eq!(*w, Wait::Frames(30));
        fails(r#"[ { "step": "wait" } ]"#, &["step 1 (wait)", "needs `seconds`", "`frames`"]);
        fails(r#"[ { "step": "wait", "seconds": 1, "frames": 5 } ]"#, &["step 1 (wait)", "not both"]);
        fails(r#"[ { "step": "wait", "seconds": 0 } ]"#, &["`seconds`", "over 0"]);
        fails(r#"[ { "step": "wait", "seconds": -2 } ]"#, &["`seconds`"]);
        fails(r#"[ { "step": "wait", "frames": 0 } ]"#, &["`frames`", "1 or more"]);
        fails(r#"[ { "step": "wait", "seconds": "long" } ]"#, &["step 1 (wait)", "invalid type"]);
        fails(r#"[ { "step": "wait", "secs": 1 } ]"#, &["unknown field `secs`"]);
        // A wait that can't finish before the step is given up on is refused when the recipe is read.
        fails(r#"{ "timeout": 10, "steps": [ { "step": "camera" }, { "step": "wait", "seconds": 12 } ] }"#, &["step 2 (wait)", "`timeout`", "10"]);
        parse(r#"{ "timeout": 10, "steps": [ { "step": "wait", "seconds": 9 } ] }"#).unwrap();
    }

    #[test]
    fn a_shot_is_a_png_of_a_width() {
        let Step::Shot(s) = &parse(r#"[ { "step": "shot", "path": "out/front.png" } ]"#).unwrap().steps[0] else { panic!() };
        assert_eq!((s.path.as_path(), s.width), (Path::new("out/front.png"), DEFAULT_SHOT_WIDTH));
        let Step::Shot(s) = &parse(r#"[ { "step": "shot", "path": "out/front", "width": 640 } ]"#).unwrap().steps[0] else { panic!() };
        assert_eq!((s.path.as_path(), s.width), (Path::new("out/front.png"), 640));
        fails(r#"[ { "step": "shot" } ]"#, &["step 1 (shot)", "missing field `path`"]);
        fails(r#"[ { "step": "shot", "path": "a.jpg" } ]"#, &["step 1 (shot)", "end in .png"]);
        fails(r#"[ { "step": "shot", "path": "" } ]"#, &["`path` is empty"]);
        fails(r#"[ { "step": "shot", "path": "a.png", "width": 8 } ]"#, &["`width`", "64", "4096"]);
        fails(r#"[ { "step": "shot", "path": "a.png", "width": 9000 } ]"#, &["`width`"]);
    }

    #[test]
    fn open_takes_a_path_and_lets_later_steps_name_what_the_file_holds() {
        let Step::Open(o) = &parse(r#"[ { "step": "open", "path": "out/x.barro" } ]"#).unwrap().steps[0] else { panic!() };
        assert_eq!(o.path, Path::new("out/x.barro"));
        fails(r#"[ { "step": "open" } ]"#, &["step 1 (open)", "missing field `path`"]);
        fails(r#"[ { "step": "open", "path": "  " } ]"#, &["step 1 (open)", "`path` is empty"]);
        // Before the open the names are the recipe's own; after it they are the file's, unknown until it is played.
        fails(r#"[ { "step": "select", "object": "head" } ]"#, &["no object called \"head\""]);
        parse(r#"[ { "step": "open", "path": "x.barro" }, { "step": "select", "object": "head" }, { "step": "remesh", "voxel": 0.1, "object": "body" } ]"#).unwrap();
        // A new scene makes the names the recipe's own again.
        fails(r#"[ { "step": "open", "path": "x.barro" }, { "step": "primitive", "shape": "sphere", "mode": "new", "name": "a" }, { "step": "select", "object": "head" } ]"#, &["step 3 (select)", "no object called \"head\"", "\"a\""]);
    }

    #[test]
    fn face_sets_clear_or_merge() {
        let Step::FaceSets(f) = &parse(r#"[ { "step": "face_sets", "do": "clear" } ]"#).unwrap().steps[0] else { panic!() };
        assert_eq!((f.object.as_deref(), &f.what), (None, &SetsDo::Clear));
        let Step::FaceSets(f) = &parse(r#"[ { "step": "face_sets", "do": "merge", "sets": [2, 3], "into": 1, "object": "Sphere" } ]"#).unwrap().steps[0] else { panic!() };
        assert_eq!((f.object.as_deref(), &f.what), (Some("Sphere"), &SetsDo::Merge { sets: vec![2, 3], into: 1 }));
        // Into plain clay is a way of taking sets away.
        parse(r#"[ { "step": "face_sets", "do": "merge", "sets": [2], "into": 0 } ]"#).unwrap();
        fails(r#"[ { "step": "face_sets" } ]"#, &["step 1 (face_sets)", "missing field `do`"]);
        fails(r#"[ { "step": "face_sets", "do": "shuffle" } ]"#, &["step 1 (face_sets)", "\"shuffle\"", "\"clear\" or \"merge\""]);
        fails(r#"[ { "step": "face_sets", "do": "clear", "sets": [1] } ]"#, &["`clear`", "no `sets` or `into`"]);
        fails(r#"[ { "step": "face_sets", "do": "merge", "into": 1 } ]"#, &["\"merge\" needs `sets`"]);
        fails(r#"[ { "step": "face_sets", "do": "merge", "sets": [2] } ]"#, &["\"merge\" needs `into`"]);
        fails(r#"[ { "step": "face_sets", "do": "merge", "sets": [], "into": 1 } ]"#, &["`sets` has no numbers"]);
        fails(r#"[ { "step": "face_sets", "do": "merge", "sets": [0, 2], "into": 1 } ]"#, &["`sets` has a 0", "number 1"]);
        fails(r#"[ { "step": "face_sets", "do": "merge", "sets": [2, 2], "into": 1 } ]"#, &["set 2 is in `sets` twice"]);
        fails(r#"[ { "step": "face_sets", "do": "merge", "sets": [1, 2], "into": 1 } ]"#, &["set 1", "`into`"]);
        fails(r#"[ { "step": "face_sets", "do": "merge", "sets": [-1], "into": 1 } ]"#, &["step 1 (face_sets)", "invalid value"]);
        fails(r#"[ { "step": "face_sets", "do": "clear", "object": "ghost" } ]"#, &["no object called \"ghost\""]);
    }

    #[test]
    fn bake_splits_into_objects_or_face_sets() {
        let bake = |extra: &str| format!(r#"[ {{ "step": "bake", "path": "out/x"{extra} }} ]"#);
        let Step::Bake(b) = &parse(&bake("")).unwrap().steps[0] else { panic!() };
        assert!(!b.objects_only, "the default stays each face set of each object when there are sets");
        let Step::Bake(b) = &parse(&bake(r#", "split": "objects""#)).unwrap().steps[0] else { panic!() };
        assert!(b.objects_only);
        let Step::Bake(b) = &parse(&bake(r#", "split": "Face sets""#)).unwrap().steps[0] else { panic!() };
        assert!(!b.objects_only);
        fails(&bake(r#", "split": "pieces""#), &["step 1 (bake)", "`split`", "\"pieces\"", "\"objects\"", "\"face_sets\""]);
        fails(&bake(r#", "split": 3"#), &["step 1 (bake)", "invalid type"]);
    }

    #[test]
    fn blobs_take_a_list_of_balls_and_capsules() {
        let blobs = |extra: &str| format!(r#"[ {{ "step": "primitive", "shape": "blobs"{extra} }} ]"#);
        // Left as they are, the Blobs shape's own three.
        let Step::Primitive(p) = &parse(&blobs("")).unwrap().steps[0] else { panic!() };
        assert_eq!(p.settings.blobs.count, 3);
        let Step::Primitive(p) = &parse(&blobs(r#", "balls": [[0, 0, 0, 0.5], [0.6, 0, 0, 0.4], [0, 0.4, 0, 0, 1.2, 0.2, 0.15]], "blend": 0.2"#)).unwrap().steps[0] else { panic!() };
        let b = &p.settings.blobs;
        assert_eq!((b.count, b.blend), (3, 0.2));
        assert_eq!(b.list()[1], Ball::ball(Vec3::new(0.6, 0.0, 0.0), 0.4));
        assert!(b.list()[2].is_capsule() && b.list()[2].b == Vec3::new(0.0, 1.2, 0.2) && b.list()[2].radius == 0.15);
        // One ball is a blob too, and a full twelve.
        let Step::Primitive(p) = &parse(&blobs(r#", "balls": [[1, 2, 3, 0.5]]"#)).unwrap().steps[0] else { panic!() };
        assert_eq!(p.settings.blobs.list(), [Ball::ball(Vec3::new(1.0, 2.0, 3.0), 0.5)]);
        let twelve = vec!["[0, 0, 0, 0.5]"; MAX_BALLS].join(", ");
        parse(&blobs(&format!(r#", "balls": [{twelve}]"#))).unwrap();
        fails(&blobs(&format!(r#", "balls": [{twelve}, [0, 0, 0, 0.5]]"#)), &["step 1 (primitive)", "1 to 12 balls, not 13"]);
        fails(&blobs(r#", "balls": []"#), &["1 to 12 balls, not 0"]);
        fails(&blobs(r#", "balls": [[0, 0, 0, 0.5], [0, 0, 1]]"#), &["ball 2", "3 numbers", "[x, y, z, radius]"]);
        fails(&blobs(r#", "balls": [[0, 0, 0, 0.001]]"#), &["ball 1", "radius", "0.02 and 100"]);
        fails(&blobs(r#", "balls": [[0, 0, 0, -1]]"#), &["ball 1", "radius"]);
        fails(&blobs(r#", "blend": 50"#), &["`blend`", "20"]);
        fails(r#"[ { "step": "primitive", "shape": "sphere", "balls": [[0, 0, 0, 1]] } ]"#, &["Blobs shape", "sphere"]);
        fails(r#"[ { "step": "primitive", "shape": "cylinder", "blend": 0.2 } ]"#, &["Blobs shape"]);
    }

    #[test]
    fn the_example_recipe_reads() {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/recipes/example.json")).unwrap();
        let r = parse(&text).unwrap();
        let kinds: Vec<&str> = r.steps.iter().map(Step::kind).collect();
        for want in ["primitive", "merge", "remesh", "stroke", "paint", "shot", "save", "bake"] {
            assert!(kinds.contains(&want), "the example should use {want}");
        }
    }
}
