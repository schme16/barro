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

use crate::brush::Tool;
use crate::primitives::{Kind, Settings};

/// How long a step may take before the run gives up on it, in seconds, unless the recipe says otherwise.
pub const DEFAULT_TIMEOUT: f32 = 600.0;
/// How many points of the screen a stroke moves a frame, unless the step says otherwise.
pub const DEFAULT_STEP: f32 = 6.0;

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
}

impl Route {
    pub fn len(&self) -> usize {
        match self {
            Route::Model(p) => p.len(),
            Route::Screen(p) => p.len(),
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
    /// Screen points a frame.
    pub step: f32,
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
}

/// A clump's radius when the recipe gives none, a share of the scene's size: the Tube's own 0.03 makes a lens a scratch on a creature.
pub const FUR_RADIUS: f32 = 0.08;
/// A clump's lift when the recipe gives none, in radii: most of the lens above the clay, its underside a little into it so the join holds.
pub const FUR_LIFT: f32 = 0.2;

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
    pub step: f32,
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
    pub explode: bool,
    /// What one scene unit is in the files (`mm`, `cm`, `m` or `in`), or the model's height in metres; at most one. With neither, the scene's own unit.
    pub unit: Option<crate::units::Unit>,
    pub height: Option<f32>,
    /// The fewest triangles a part of a thinned low may have, and a count for each object named (triangles, or quads with `quads`).
    pub min_triangles: Option<usize>,
    pub budgets: Vec<(String, usize)>,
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
        let mut names = Names::new();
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

const KINDS: [&str; 11] = ["primitive", "merge", "remesh", "select", "camera", "stroke", "paint", "face_set", "lids", "fur", "save"];

/// Reads a step's other fields as `T`, with the words serde gives for a field that is missing, unknown or the wrong kind of value.
fn fields<T: for<'de> Deserialize<'de>>(mut map: Map<String, Value>) -> Result<T, String> {
    map.remove("step");
    map.remove("note");
    serde_json::from_value(Value::Object(map)).map_err(|e| e.to_string())
}

/// The names of the objects the steps so far leave in the scene, so a step that names one that isn't there is found at the start.
struct Names(Vec<String>);

impl Names {
    fn new() -> Names {
        // The sphere Barro opens on.
        Names(vec!["Sphere".to_string()])
    }

    fn has(&self, name: &str) -> Result<(), String> {
        if self.0.iter().any(|n| n == name) { Ok(()) } else { Err(format!("there is no object called \"{name}\" by then (the objects are {})", quoted(&self.0))) }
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
                names.0.retain(|n| !raw.objects[1..].contains(n));
                if let Some(name) = &raw.name {
                    if name.trim().is_empty() {
                        return Err("`name` is empty".to_string());
                    }
                    if name != &first && names.0.contains(name) {
                        return Err(format!("there is an object called \"{name}\" already"));
                    }
                    if let Some(n) = names.0.iter_mut().find(|n| **n == first) {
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
                Ok(Step::Lids(Lids { object: raw.object, eye: raw.eye, clearance: raw.clearance, reach: raw.reach }))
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
                let step = step_of(raw.step)?;
                Ok(Step::Fur(Fur { object: raw.object, path: raw.path.into_iter().map(Vec3::from_array).collect(), radius, lift, blend: raw.blend, step }))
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
                Ok(Step::Bake(Bake { path, triangles: raw.triangles, quads: raw.quads, side: raw.side, explode: raw.explode, unit, height: raw.height, min_triangles: raw.min_triangles, budgets }))
            }
            other => Err(format!("there is no step called \"{other}\" (the steps are {}, bake)", KINDS.join(", "))),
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
struct StrokeRaw {
    object: Option<String>,
    tool: Option<String>,
    radius: Option<f32>,
    world_radius: Option<f32>,
    strength: Option<f32>,
    path: Option<Vec<[f32; 3]>>,
    screen: Option<Vec<[f32; 2]>>,
    pressure: Option<Value>,
    step: Option<f32>,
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
    step: Option<f32>,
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
    #[serde(default)]
    explode: bool,
    unit: Option<String>,
    height: Option<f32>,
    min_triangles: Option<usize>,
    budgets: Option<std::collections::BTreeMap<String, usize>>,
}

fn positive(name: &str, v: f32) -> Result<(), String> {
    if v.is_finite() && v > 0.0 { Ok(()) } else { Err(format!("`{name}` has to be a number over 0")) }
}

fn step_of(step: Option<f32>) -> Result<f32, String> {
    let s = step.unwrap_or(DEFAULT_STEP);
    if s.is_finite() && (0.5..=200.0).contains(&s) { Ok(s) } else { Err("`step` has to be between 0.5 and 200 points of the screen a frame".to_string()) }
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
                let taken: &[String] = if new_scene { &[] } else { &names.0 };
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
            names.0.clear();
        } else if names.0.contains(&name) {
            return Err(format!("there is an object called \"{name}\" already: give this one another `name`"));
        }
        names.0.push(name.clone());
        Ok(Primitive { name, new_scene, settings: s.fitted(), transform: placement(position, rotation, scale) })
    }
}

/// Where an object stands: turned about X, then Y, then Z (degrees), scaled all round, and moved.
pub fn placement(position: Vec3, rotation_degrees: [f32; 3], scale: f32) -> Affine3A {
    let [x, y, z] = rotation_degrees.map(f32::to_radians);
    Affine3A::from_scale_rotation_translation(Vec3::splat(scale), Quat::from_euler(glam::EulerRot::ZYX, z, y, x), position)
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
            (None, None) => return Err("it needs a `radius` (points of the screen) or a `world_radius` (model units)".to_string()),
        };
        if raw.strength.is_some_and(|s| !s.is_finite() || !(0.0..=1.0).contains(&s)) {
            return Err("`strength` has to be between 0 and 1".to_string());
        }
        let path = match (raw.path, raw.screen) {
            (Some(p), None) => Route::Model(p.into_iter().map(Vec3::from_array).collect()),
            (None, Some(p)) => Route::Screen(p),
            (Some(_), Some(_)) => return Err("give `path` (points on the model) or `screen` (points of the view), not both".to_string()),
            (None, None) => return Err("it needs a `path` (points on the model, each [x, y, z]) or a `screen` (points of the view, each [across, down], 0 to 1)".to_string()),
        };
        if path.len() == 0 {
            return Err("the path has no points".to_string());
        }
        let bad = match &path {
            Route::Model(p) => p.iter().position(|p| !p.is_finite()),
            Route::Screen(p) => p.iter().position(|p| p.iter().any(|v| !v.is_finite() || !(-0.5..=1.5).contains(v))),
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
        Ok(Stroke { label, object: raw.object, tool, size, strength: raw.strength, path, pressure, step: step_of(raw.step)?, invert: raw.invert, trim: raw.trim, colour, set, allow_miss: raw.allow_miss })
    }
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
        assert_eq!(s.step, DEFAULT_STEP);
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
        fails(&stroke(r#""tool": "draw", "radius": 20, "path": [[0, 0, 1]], "step": 0"#), &["`step`"]);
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
    fn the_example_recipe_reads() {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/recipes/example.json")).unwrap();
        let r = parse(&text).unwrap();
        let kinds: Vec<&str> = r.steps.iter().map(Step::kind).collect();
        for want in ["primitive", "merge", "remesh", "stroke", "paint", "save", "bake"] {
            assert!(kinds.contains(&want), "the example should use {want}");
        }
    }
}
