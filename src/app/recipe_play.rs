//! Plays a recipe (`recipe.rs`): `BARRO_RECIPE=<file>` or `--recipe <file>`. The window runs as it always does and a driver in
//! the frame loop, built on the bench's pattern (`bench.rs`), does what a hand would: it injects the pointer presses, moves and
//! pen pressures of a stroke a frame at a time, and calls the same methods the menus and panels call (a primitive, a merge, a remesh,
//! Fit lids, Make it clay, save, the export for baking). Before the next step it waits for every worker the last one started
//! (the remesh, the merge, the card taking the new mesh), so a step never lands on a model that is half rebuilt.
//!
//! A step that can't be done stops the run: the step's number and kind and why are printed and Barro exits with 1. Each step that
//! is done prints one line. When the last is done the window closes and Barro exits with 0.

use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use egui::{Context, Event, Modifiers, PointerButton, Pos2, Rect, Vec2};
use glam::Vec3;
use rayon::prelude::*;

use super::BarroApp;
use super::curve::With;
use crate::brush::Tool;
use crate::camera::OrbitCamera;
use crate::pen::PenSample;
use crate::recipe::{self, Fill, Frame, Fur, Paint, Recipe, Region, Route, Sample, Size, Step, Stroke};
use crate::strokepath::{Spot, Walker};
use crate::surfacepath::{self, Site};
use crate::rings::Profile;

/// Frames the window has to be quiet for, between one step and the next and before a step is called done.
const CALM: u32 = 3;
/// Frames the pointer rests over a stroke's first point before it presses, as a hand does (a Grab reads the clay under it ahead of the press).
const HOVER: usize = 1;

/// A path on the screen: where its points are, where the model's points are meant to be (for a path given on the model), which of the path's points
/// they are (some may be out of the view) and how many were left out for that.
struct ScreenPath {
    points: Vec<Pos2>,
    wanted: Vec<Vec3>,
    kept: Vec<usize>,
    off_view: usize,
}

/// What a stroke puts into one frame: the pointer's moves and presses, and the pen's reading.
#[derive(Clone, Debug)]
struct Input {
    events: Vec<Event>,
    pen: Option<PenSample>,
}

/// The frames of a stroke: the pointer rests on the first point, presses there, goes along the samples one a frame, and lets go at the last.
/// With a pen each frame has a reading too (one for each move, which is how the window pairs them), pressing as the sample says.
fn input_frames(samples: &[Sample], pen: bool, invert: bool) -> Vec<Input> {
    let mods = if invert { Modifiers::ALT } else { Modifiers::NONE };
    let reading = |pressure: f32| pen.then(|| PenSample { pressure, touching: true, ..Default::default() });
    let up = pen.then(PenSample::default);
    let mut frames = Vec::with_capacity(samples.len() + HOVER + 1);
    let Some(first) = samples.first() else { return frames };
    for _ in 0..HOVER {
        // Alt is put down as the pointer comes to rest, so it is held before the press.
        let mut events = if invert { vec![Event::ModifiersChanged(mods)] } else { Vec::new() };
        events.push(Event::PointerMoved(first.at));
        frames.push(Input { events, pen: up });
    }
    for (k, s) in samples.iter().enumerate() {
        let mut events = vec![Event::PointerMoved(s.at)];
        if k == 0 {
            events.push(Event::PointerButton { pos: s.at, button: PointerButton::Primary, pressed: true, modifiers: mods });
        }
        frames.push(Input { events, pen: reading(s.pressure) });
    }
    let last = samples.last().expect("there is a first");
    let mut events = vec![Event::PointerMoved(last.at), Event::PointerButton { pos: last.at, button: PointerButton::Primary, pressed: false, modifiers: mods }];
    if invert {
        events.push(Event::ModifiersChanged(Modifiers::NONE));
    }
    frames.push(Input { events, pen: up });
    frames
}

/// A stroke's frames being fed to the window.
struct Playing {
    frames: Vec<Input>,
    at: usize,
    /// The stroke was seen to begin (a brush has an `active` stroke while the pen is down; the Tube tool draws points).
    began: bool,
    /// What the undo list held before it, to tell a stroke that changed nothing.
    steps_before: usize,
    /// Notes for the step's line: points that found no clay, a radius that was brought into range.
    note: Vec<String>,
    fur: bool,
}

/// Dabs a frame a surface stroke lays: about what the window lays in a frame (`strokepath::MIN_DABS_PER_FRAME` and up), so a dab sees the clay the ones before it left.
const LAID_A_FRAME: usize = 24;
/// A frame of a surface stroke stops laying after this long, however few it has laid (the rest wait for the next frame).
const LAID_FOR: Duration = Duration::from_millis(40);

/// A surface stroke being laid: the dabs' places on the clay, and how far along it is.
struct Laying {
    sites: Vec<Site>,
    at: usize,
    tool: Tool,
    /// The brush's size on the clay, in the object's units (`self.radius` with World on).
    radius: f32,
    /// The stroke has been made and is in hand (`BarroApp::active`).
    begun: bool,
    invert: bool,
    /// Pressure is read through the pen's curves, as a pen's would be.
    pen: bool,
    steps_before: usize,
    /// Notes for the step's line: points that were too far from the clay.
    note: Vec<String>,
    points: usize,
}

/// What a step started that has to finish before it is done.
enum Work {
    Primitive { name: String },
    Merge { into: Vec<u64>, name: Option<String> },
    Remesh,
    Lids,
    File,
    /// A clump's curve is drawn and its preview is being built; then it is made clay.
    FurPreview { since: u32 },
    /// Make it clay was pressed: the tube is built, added and joined.
    FurMake { objects: usize, since: u32 },
    /// A `wait`: frames to go, or (with `until`) a time to reach.
    Wait { frames: u32, until: Option<Instant> },
    /// A `shot`: the draw that comes next makes the picture, and the card brings it back.
    Shot { rx: Receiver<Option<(u32, u32, Vec<u8>)>> },
}

enum Phase {
    /// Not started: waits for the window to be quiet, then starts.
    Start,
    /// A few frames to let a change (another object in hand, a new tool) reach the window, then `Start` again.
    Pause(u32),
    Playing(Playing),
    /// A surface path being laid dab by dab, a few a frame, with no pointer (`surfacepath.rs`).
    Laying(Laying),
    Working(Work),
    /// Waits until the window has been quiet for a few frames, then the step is done.
    Settle,
}

struct Run {
    index: usize,
    started: Instant,
    phase: Phase,
    /// Said on the step's line when it is done.
    line: String,
    /// The first pass of a step that has to set the window up and wait a moment (the clump's tool).
    prepared: bool,
    /// A stroke was played: whether it was seen to begin, and what the undo list held before it. Looked at once the window is quiet, since the
    /// last pages of a stroke on the card are still going in (and its undo step with them) for a frame or two after the pen lets go.
    stroke: Option<(bool, usize)>,
}

pub struct Play {
    steps: Vec<Step>,
    timeout: Duration,
    next: usize,
    run: Option<Run>,
    /// Input for the next frame, handed to egui by the app's raw input hook.
    pub events: Vec<Event>,
    /// What the pen reports for the next frame, handed to the pen queue by the app's raw input hook.
    pub pen: Vec<PenSample>,
    /// A stroke had a pressure, so the pen is on: every stroke after it is read through it too.
    pen_used: bool,
    calm: u32,
    frames: u32,
    began: Instant,
    over: bool,
    /// The strokes that left out points off the clay under `allow_miss`: the step's number (from 1), how many points and of how many.
    misses: Vec<(usize, usize, usize)>,
}

impl Play {
    pub fn new(recipe: &Recipe) -> Play {
        Play { steps: recipe.steps.clone(), timeout: Duration::from_secs_f32(recipe.timeout), next: 0, run: None, events: Vec::new(), pen: Vec::new(), pen_used: false, calm: 0, frames: 0, began: Instant::now(), over: false, misses: Vec::new() }
    }
}

impl Play {
    /// A surface stroke is in the middle of being laid: the window leaves the stroke in hand between its frames.
    pub fn laying(&self) -> bool {
        self.run.as_ref().is_some_and(|r| matches!(r.phase, Phase::Laying(_)))
    }
}

/// What a step of the driver came to.
enum Flow {
    Go,
    Done,
}

/// The line printed before the last, when strokes under `allow_miss` left points out: how many in all, and in which steps.
fn misses_line(misses: &[(usize, usize, usize)]) -> Option<String> {
    if misses.is_empty() {
        return None;
    }
    let points: usize = misses.iter().map(|m| m.1).sum();
    let each = misses.iter().map(|(step, n, of)| format!("step {step}: {n} of {of}")).collect::<Vec<_>>().join(", ");
    let strokes = if misses.len() == 1 { "stroke" } else { "strokes" };
    Some(format!("recipe: {points} point{} off the clay skipped (allow_miss) in {} {strokes}: {each}", if points == 1 { "" } else { "s" }, misses.len()))
}

fn short(path: &std::path::Path) -> String {
    path.display().to_string()
}

impl BarroApp {
    /// A recipe's surface stroke is being laid, so the stroke in hand is not over though no pointer is down.
    pub(super) fn recipe_laying(&self) -> bool {
        self.recipe_play.as_ref().is_some_and(Play::laying)
    }

    /// Nothing is under way anywhere: no stroke, no worker, no mesh on its way to the card.
    fn recipe_idle(&self) -> bool {
        self.active.is_none()
            && self.finishing.is_none()
            && self.nav.is_none()
            // A swing of the camera (a snapped or recalled view) eases for a moment: a stroke or a picture waits until it has arrived.
            && !self.cam.snapping()
            && self.pending.is_none()
            && !self.mesh_new
            && !self.history.busy()
            && !self.swapping()
            && !self.remesh.busy()
            && !self.decimate.busy()
            && !self.levels.busy()
            && !self.compose.busy()
            && !self.prims.busy()
            && !self.boolean.busy()
            && !self.lids.busy()
            && !self.files.working()
            && !self.sets.busy()
            && !self.mask_tools.busy()
            && !self.layers.busy()
            && !self.retopo.busy()
            && !self.curve.dragging()
            && self.renderer.as_ref().is_some_and(|r| !r.streaming())
            && !crate::modal::is_open(&self.egui_ctx)
    }

    /// Called once a frame, at the end of it, with the view's rectangle (after the bench's step).
    pub(super) fn recipe_step(&mut self, ctx: &Context, rect: Rect) {
        let Some(mut p) = self.recipe_play.take() else { return };
        if p.over {
            self.recipe_play = Some(p);
            return;
        }
        p.frames += 1;
        ctx.request_repaint();
        // Anything that went wrong on a worker is said in a question that holds the window; the run takes it as the step's failure.
        let failed = self.files.problem.take();
        let result = match failed {
            Some(why) => Err(why),
            None => self.recipe_drive(&mut p, ctx, rect),
        };
        match result {
            Ok(Flow::Go) => {}
            Ok(Flow::Done) => self.recipe_done(&mut p, ctx),
            Err(why) => self.recipe_fail(&p, &why),
        }
        self.recipe_play = Some(p);
    }

    fn recipe_fail(&mut self, p: &Play, why: &str) -> ! {
        let (n, kind) = match &p.run {
            Some(r) => (r.index + 1, p.steps[r.index].kind()),
            None => (p.next.max(1), p.steps.get(p.next.saturating_sub(1)).map_or("start", Step::kind)),
        };
        eprintln!("recipe: step {n} of {} ({kind}) failed: {}", p.steps.len(), why.trim().replace('\n', " "));
        self.files.let_go();
        recipe::clean_up();
        std::process::exit(1);
    }

    fn recipe_done(&mut self, p: &mut Play, ctx: &Context) {
        if let Some(line) = misses_line(&p.misses) {
            println!("{line}");
        }
        println!("recipe: finished {} steps in {:.1} s", p.steps.len(), p.began.elapsed().as_secs_f32());
        p.over = true;
        // Nothing is left unsaved as far as the window is concerned: it closes without asking. BARRO_RECIPE_HOLD=1 leaves it open on the
        // finished model, for a picture of it (the capture closes it).
        self.files.let_go();
        if std::env::var_os("BARRO_RECIPE_HOLD").is_none() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// One frame of the driver: queues the next frame's input, starts a step, or sees one through.
    fn recipe_drive(&mut self, p: &mut Play, ctx: &Context, rect: Rect) -> Result<Flow, String> {
        if self.recipe_idle() {
            p.calm += 1;
        } else {
            p.calm = 0;
        }
        // The window has to be up and have drawn its first frame before anything is asked of it.
        if p.frames < 10 {
            return Ok(Flow::Go);
        }
        if p.run.is_none() {
            let Some(step) = p.steps.get(p.next) else { return Ok(Flow::Done) };
            let _ = step;
            if p.calm < CALM {
                return Ok(Flow::Go);
            }
            p.run = Some(Run { index: p.next, started: Instant::now(), phase: Phase::Start, line: String::new(), prepared: false, stroke: None });
            p.next += 1;
        }
        let mut run = p.run.take().expect("a run was just made or was there");
        if run.started.elapsed() > p.timeout {
            p.run = Some(run);
            return Err(format!("it took over {:.0} s (the recipe's `timeout`) and was given up on", p.timeout.as_secs_f32()));
        }
        let step = p.steps[run.index].clone();
        let outcome = self.recipe_phase(p, &mut run, &step, ctx, rect);
        match outcome {
            Ok(true) => {
                let kind = step.kind();
                println!("recipe: step {}/{} {kind}: {} ({:.1} s)", run.index + 1, p.steps.len(), run.line, run.started.elapsed().as_secs_f32());
                // The window has to be quiet again before the next one begins.
                p.calm = 0;
                Ok(if p.next >= p.steps.len() { Flow::Done } else { Flow::Go })
            }
            Ok(false) => {
                p.run = Some(run);
                Ok(Flow::Go)
            }
            Err(why) => {
                p.run = Some(run);
                Err(why)
            }
        }
    }

    /// Moves a step along by one frame. True when it is done.
    fn recipe_phase(&mut self, p: &mut Play, run: &mut Run, step: &Step, ctx: &Context, rect: Rect) -> Result<bool, String> {
        match std::mem::replace(&mut run.phase, Phase::Start) {
            Phase::Start => {
                if !self.recipe_idle() {
                    return Ok(false);
                }
                self.recipe_start(p, run, step, ctx, rect)?;
                Ok(false)
            }
            Phase::Pause(0) => {
                run.phase = Phase::Start;
                Ok(false)
            }
            Phase::Pause(n) => {
                run.phase = Phase::Pause(n - 1);
                Ok(false)
            }
            Phase::Playing(mut pl) => {
                if pl.at >= pl.frames.len() {
                    // The last frame, the one that lets go, was handed over a frame ago and has been through.
                    self.recipe_stroke_over(run, pl)?;
                } else {
                    self.recipe_play_frame(p, &mut pl);
                    run.phase = Phase::Playing(pl);
                }
                Ok(false)
            }
            Phase::Laying(mut l) => {
                if self.recipe_lay(&mut l, rect)? {
                    run.line = format!("{} dabs along {} points{}", l.sites.len(), l.points, if l.note.is_empty() { String::new() } else { format!(" ({})", l.note.join(", ")) });
                    run.stroke = Some((true, l.steps_before));
                    // The window ends the stroke in hand on the next frame, and the undo step is looked at once it has.
                    run.phase = Phase::Settle;
                } else {
                    run.phase = Phase::Laying(l);
                }
                Ok(false)
            }
            Phase::Working(work) => self.recipe_work(p, run, step, work, ctx),
            Phase::Settle => {
                if p.calm < CALM {
                    run.phase = Phase::Settle;
                    return Ok(false);
                }
                if let Some((began, before)) = run.stroke {
                    let changed = self.history.len() != before;
                    if !began && !changed {
                        return Err("the stroke never began: the first point isn't on the clay (or the pointer was over a panel there, which takes the press)".to_string());
                    }
                    if !changed {
                        run.line.push_str(" (no undo step: it changed nothing)");
                    }
                }
                Ok(true)
            }
        }
    }

    // ---- starting each kind of step ----

    fn recipe_start(&mut self, p: &mut Play, run: &mut Run, step: &Step, ctx: &Context, rect: Rect) -> Result<(), String> {
        match step {
            Step::Primitive(s) => {
                self.prim_recipe(ctx, s.settings, s.transform, &s.name, s.new_scene)?;
                run.phase = Phase::Working(Work::Primitive { name: s.name.clone() });
            }
            Step::Select(s) => {
                self.recipe_use(Some(&s.object))?;
                run.line = format!("\"{}\" is the object in hand", s.object);
                run.phase = Phase::Settle;
            }
            Step::Camera(c) => {
                self.cam.cancel_snap();
                if c.yaw.is_some() || c.pitch.is_some() {
                    let (yaw, pitch) = self.cam.yaw_pitch();
                    self.cam.rot = OrbitCamera::level(c.yaw.map_or(yaw, f32::to_radians), c.pitch.map_or(pitch, f32::to_radians));
                }
                match c.frame {
                    Frame::Keep => {}
                    Frame::Scene => {
                        let b = self.scene_bounds();
                        self.cam.frame(b.centre(), b.radius());
                    }
                    Frame::Object => {
                        let b = super::scene::placed_bounds(&self.mesh, self.object);
                        self.cam.frame(b.centre(), b.radius());
                    }
                }
                self.cam.distance *= c.zoom;
                if let Some(o) = c.ortho {
                    self.cam.set_ortho(o);
                }
                self.drawn = None;
                let (yaw, pitch) = self.cam.yaw_pitch();
                run.line = format!("yaw {:.0}, pitch {:.0} degrees, {:.2} away", yaw.to_degrees(), pitch.to_degrees(), self.cam.distance);
                run.phase = Phase::Settle;
            }
            Step::Merge(m) => {
                // The first object takes the others in, so it is the one in hand.
                if self.recipe_use(Some(&m.objects[0]))? {
                    run.phase = Phase::Pause(2);
                    return Ok(());
                }
                let ids: Vec<u64> = m.objects.iter().map(|n| self.recipe_id(n)).collect::<Result<_, _>>()?;
                self.objs.selected = ids.clone();
                if let Some(why) = self.merge_blocked() {
                    return Err(why.to_string());
                }
                self.merge_picked(ctx);
                if !self.compose.busy() {
                    return Err("Barro wouldn't start the merge".to_string());
                }
                run.phase = Phase::Working(Work::Merge { into: ids, name: m.name.clone() });
            }
            Step::Remesh(r) => {
                if self.recipe_use(r.object.as_ref())? {
                    run.phase = Phase::Pause(2);
                    return Ok(());
                }
                self.remesh.set_size(r.voxel);
                self.remesh.set_sharp(r.keep_sharp);
                self.remesh.last = None;
                if !self.remesh_start(ctx) {
                    return Err(self.files.problem.take().or_else(|| self.objs.why_not().map(str::to_string)).unwrap_or_else(|| "Barro wouldn't start the remesh".to_string()));
                }
                run.phase = Phase::Working(Work::Remesh);
            }
            Step::Stroke(s) => {
                if self.recipe_use(s.object.as_ref())? {
                    run.phase = Phase::Pause(2);
                    return Ok(());
                }
                if let Route::Surface(_) = s.path {
                    let l = self.recipe_surface(p, run.index, s)?;
                    run.phase = Phase::Laying(l);
                    return Ok(());
                }
                let pl = self.recipe_stroke(p, run.index, s, rect)?;
                run.phase = Phase::Playing(pl);
            }
            Step::Fill(f) => {
                if self.recipe_use(f.object.as_ref())? {
                    run.phase = Phase::Pause(2);
                    return Ok(());
                }
                run.line = self.recipe_fill(f)?;
                run.phase = Phase::Settle;
            }
            Step::Lids(l) => {
                if self.recipe_use(l.object.as_ref())? {
                    run.phase = Phase::Pause(2);
                    return Ok(());
                }
                let eye = self.recipe_id(&l.eye)?;
                let skin = (l.upper.is_some() || l.lower.is_some()).then(|| {
                    let lid = |e: crate::recipe::LidEdge| crate::lids::Lid { cover: e.cover, rim: e.rim };
                    super::lids::SkinLids { upper: l.upper.map(lid), lower: l.lower.map(lid), tilt: l.tilt.unwrap_or(0.0) }
                });
                self.lids_recipe(ctx, eye, l.clearance, l.reach, skin).map_err(str::to_string)?;
                run.phase = Phase::Working(Work::Lids);
            }
            Step::Fur(f) => {
                if self.recipe_use(f.object.as_ref())? {
                    run.phase = Phase::Pause(2);
                    return Ok(());
                }
                if !run.prepared {
                    // The Tube tool and the Clump of hair button's settings, a few frames before the pen goes down so the tool is in hand when it does.
                    if let Some(why) = self.objs.why_not() {
                        return Err(why.to_string());
                    }
                    self.tool = Tool::Tube;
                    self.curve.tube.reset();
                    self.curve.tube.look.profile = Profile::Lens;
                    self.curve.tube.look.taper = f.taper;
                    self.curve.tube.look.radius = f.radius;
                    self.curve.lift = f.lift;
                    self.curve.with = With::Join;
                    self.curve.blend = f.blend;
                    run.prepared = true;
                    run.phase = Phase::Pause(3);
                    return Ok(());
                }
                let pl = self.recipe_fur(p, f, rect)?;
                run.phase = Phase::Playing(pl);
            }
            Step::Save(s) => {
                make_parent(&s.path)?;
                self.start_save(ctx, s.path.clone(), None);
                if !self.files.working() {
                    return Err("Barro wouldn't start saving".to_string());
                }
                run.line = format!("saving {}", short(&s.path));
                run.phase = Phase::Working(Work::File);
            }
            Step::Bake(b) => {
                make_parent(&b.path)?;
                self.bake_recipe(ctx, b)?;
                run.line = format!("exporting {}", short(&b.path));
                run.phase = Phase::Working(Work::File);
            }
            Step::Open(o) => {
                if !o.path.is_file() {
                    return Err(format!("{} isn't a file (paths are relative to where Barro was started)", short(&o.path)));
                }
                // File > Open, without the question about unsaved work: a recipe's scene is its own.
                self.start_open(ctx, o.path.clone(), false);
                if !self.files.working() {
                    return Err("Barro wouldn't start opening the file".to_string());
                }
                run.line = format!("opening {}", short(&o.path));
                run.phase = Phase::Working(Work::File);
            }
            Step::FaceSets(f) => {
                if self.recipe_use(f.object.as_ref())? {
                    run.phase = Phase::Pause(2);
                    return Ok(());
                }
                run.line = self.sets_recipe(ctx, &f.what)?;
                run.phase = Phase::Settle;
            }
            Step::Wait(w) => {
                let (frames, until) = match *w {
                    recipe::Wait::Frames(n) => (n, None),
                    recipe::Wait::Seconds(s) => (0, Some(Instant::now() + Duration::from_secs_f32(s))),
                };
                run.line = match *w {
                    recipe::Wait::Frames(n) => format!("{n} frames"),
                    recipe::Wait::Seconds(s) => format!("{s} s"),
                };
                run.phase = Phase::Working(Work::Wait { frames, until });
            }
            Step::Shot(s) => {
                if self.renderer.is_none() {
                    return Err("there is no window to draw the picture in".to_string());
                }
                if self.files.thumb_ask.is_some() || self.files.thumb_wait.is_some() {
                    return Err("a picture of the view is already being made".to_string());
                }
                make_parent(&s.path)?;
                // The save file's own small picture of the view, made bigger: the clay as the view draws it, with no panels or gizmos over it.
                let (tx, rx) = channel();
                self.files.thumb_width = Some(s.width);
                self.files.thumb_ask = Some(tx);
                ctx.request_repaint();
                run.phase = Phase::Working(Work::Shot { rx });
            }
        }
        Ok(())
    }

    /// The object called `name` is the one in hand. True when it wasn't and now is: the window needs a few frames before the step goes on.
    fn recipe_use(&mut self, name: Option<&String>) -> Result<bool, String> {
        let Some(name) = name else { return Ok(false) };
        let at = self.objs.list.iter().position(|o| &o.name == name).ok_or_else(|| format!("there is no object called \"{name}\" in the scene"))?;
        if at == self.objs.active {
            return Ok(false);
        }
        if let Some(why) = self.switch_blocked() {
            return Err(format!("couldn't make \"{name}\" the object in hand: {}", why.to_lowercase()));
        }
        if !self.activate(at) {
            return Err(format!("couldn't make \"{name}\" the object in hand"));
        }
        Ok(true)
    }

    fn recipe_id(&self, name: &str) -> Result<u64, String> {
        self.objs.list.iter().find(|o| o.name == name).map(|o| o.id).ok_or_else(|| format!("there is no object called \"{name}\" in the scene"))
    }

    /// Sets the brush up for a stroke as the step says (the tool, its size, strength, Trim, the colour and the set). Gives the notes for the step's line.
    fn recipe_brush(&mut self, s: &Stroke) -> Vec<String> {
        let mut note = Vec::new();
        self.tool = s.tool;
        match s.size {
            Size::Screen(r) => {
                self.world_size = false;
                self.radius = r.clamp(crate::sizemode::SCREEN.0, crate::sizemode::SCREEN.1);
            }
            Size::World(r) => {
                self.world_size = true;
                let (lo, hi) = self.size_range();
                if r < lo || r > hi {
                    note.push(format!("world_radius brought into {lo:.3} to {hi:.3}"));
                }
                self.radius = r.clamp(lo, hi);
            }
        }
        if let Some(strength) = s.strength {
            self.strengths[s.tool as usize] = strength;
        }
        if let Some(trim) = s.trim {
            self.trim = trim;
        }
        if let Some(c) = s.colour {
            self.paint = c;
        }
        if let Some(set) = s.set {
            self.sets.current = set;
        }
        note
    }

    /// Sets the brush up for a stroke and lays its path out on the screen.
    fn recipe_stroke(&mut self, p: &mut Play, index: usize, s: &Stroke, rect: Rect) -> Result<Playing, String> {
        if let Some(why) = self.objs.why_not() {
            return Err(why.to_string());
        }
        let mut note = self.recipe_brush(s);
        let total = s.path.len();
        let screen = self.recipe_points(&s.path, rect, s.allow_miss)?;
        let (hidden, flags) = self.recipe_check(&screen.points, (!screen.wanted.is_empty()).then(|| screen.wanted.as_slice()), rect);
        let missed = flags.iter().filter(|&&m| m).count() + screen.off_view;
        let mut points = screen.points;
        let mut pressure: Vec<f32> = if s.pressure.is_empty() { Vec::new() } else { screen.kept.iter().map(|&i| s.pressure[i]).collect() };
        if s.allow_miss {
            // The stroke begins at the first point that is on the clay, and the ones that miss are left out: the pen goes straight on to the next.
            if flags.iter().all(|&m| m) {
                return Err("none of the path is on the clay as the camera sees it (point the camera at it with a `camera` step, or check the points are on the model)".to_string());
            }
            if !pressure.is_empty() {
                pressure = recipe::keep_hits(&pressure, &flags);
            }
            points = recipe::keep_hits(&points, &flags);
            if missed > 0 {
                note.push(format!("{missed} of {total} points off the clay, skipped"));
                p.misses.push((index + 1, missed, total));
            }
        } else {
            let first_misses = flags.first().copied().unwrap_or(false);
            if missed > 0 && (flags.iter().all(|&m| m) || first_misses) {
                return Err(if flags.iter().all(|&m| m) { "none of the path is on the clay as the camera sees it (point the camera at it with a `camera` step, or check the points are on the model)".to_string() } else { "the path's first point isn't on the clay as the camera sees it, so the stroke would never begin (`allow_miss` lets it begin at the first point that is)".to_string() });
            }
            if missed > 0 {
                note.push(format!("{missed} of {total} points off the clay"));
            }
        }
        if hidden > 0 {
            note.push(format!("{hidden} of {total} points hidden behind other clay"));
        }
        if !s.pressure.is_empty() {
            p.pen_used = true;
        }
        let samples = recipe::plan(&points, &pressure, s.spacing);
        let frames = input_frames(&samples, p.pen_used, s.invert);
        Ok(Playing { frames, at: 0, began: false, steps_before: self.history.len(), note, fur: false })
    }

    /// Sets the brush up for a stroke given on the surface and works out where its dabs go on the clay. Nothing is laid yet (`recipe_lay` does that).
    fn recipe_surface(&mut self, p: &mut Play, index: usize, s: &Stroke) -> Result<Laying, String> {
        if let Some(why) = self.objs.why_not() {
            return Err(why.to_string());
        }
        let Route::Surface(points) = &s.path else { return Err("this stroke has no surface path".to_string()) };
        let note = self.recipe_brush(s);
        let radius = self.radius;
        let spacing = radius * self.gap_of(s.tool).0;
        let plan = surfacepath::plan(&self.mesh, &self.object.inverse(), points, &s.pressure, spacing, radius, s.allow_miss)?;
        let mut note = note;
        if !plan.skipped.is_empty() {
            p.misses.push((index + 1, plan.skipped.len(), points.len()));
            note.push(format!("point{} {} more than {radius:.3} from the clay, skipped", if plan.skipped.len() == 1 { "" } else { "s" }, plan.skipped.iter().map(usize::to_string).collect::<Vec<_>>().join(", ")));
        }
        if plan.sites.is_empty() {
            return Err("the path found no clay to lay a dab on".to_string());
        }
        Ok(Laying { sites: plan.sites, at: 0, tool: s.tool, radius, begun: false, invert: s.invert, pen: !s.pressure.is_empty(), steps_before: self.history.len(), note, points: points.len() })
    }

    /// Lays the next few dabs of a surface stroke, beginning the stroke first. True when the last is in.
    fn recipe_lay(&mut self, l: &mut Laying, rect: Rect) -> Result<bool, String> {
        if !l.begun {
            // As the window's press does it, for a stroke that runs here and not on the card.
            self.finish_now();
            self.prim_commit();
            if !self.layers_allow_stroke(l.tool) {
                return Err("a layer is in the way of the stroke (turned off, or at 0%, or the points are following a number)".to_string());
            }
            let pin = if l.tool == Tool::History {
                Some(self.history_pin().ok_or("the History brush has nothing to paint from (pin a point in the timeline first)")?)
            } else {
                None
            };
            let mut stroke = self.fresh_stroke(l.tool, pin);
            self.dyntopo_begin(&mut stroke, l.tool);
            let spot = Spot { at: Pos2::ZERO, pressure: 1.0, size: 1.0, tilt: [0.0, 0.0] };
            self.active = Some(super::Active { stroke, walker: Walker::new(spot), grab_depth: 0.0, lazy: None, pen_spot: spot, eraser: false, gpu: false });
            l.begun = true;
        }
        if self.active.is_none() {
            return Err("the stroke in hand was ended before its last dab was laid".to_string());
        }
        let timed = Instant::now();
        let end = (l.at + LAID_A_FRAME).min(l.sites.len());
        let moves = Self::tool_moves_clay(l.tool);
        let mut batch = Vec::with_capacity(end - l.at);
        for site in &l.sites[l.at..end] {
            let reading = if l.pen { self.through_curves(site.pressure.unwrap_or(1.0), [0.0, 0.0]) } else { crate::strokepath::Reading::PLAIN };
            let radius = l.radius * reading.size;
            let centre = if moves { surfacepath::reseat(&self.mesh, site, radius) } else { site.centre };
            batch.push((Spot { at: Pos2::ZERO, pressure: reading.strength, size: reading.size, tilt: [0.0, 0.0] }, (centre, radius)));
        }
        // With Topological on, every dab's reach along the surface is walked ahead, as the window does for a frame's dabs.
        let mut ahead = match &self.active {
            Some(a) if self.auto.topological => a.stroke.walks_ahead(&self.mesh, &batch.iter().map(|(_, site)| Some(*site)).collect::<Vec<_>>()),
            _ => (0..batch.len()).map(|_| Vec::new()).collect(),
        };
        for (i, (spot, site)) in batch.iter().enumerate() {
            self.dab_at(rect, Pos2::ZERO, l.invert, spot, 1.0, Some(*site), std::mem::take(&mut ahead[i]));
            l.at += 1;
            if timed.elapsed() > LAID_FOR {
                break;
            }
        }
        Ok(l.at >= l.sites.len())
    }

    /// A `fill`: colours a region at once, through the code the Paint bar's Fill uses. Says what it did.
    fn recipe_fill(&mut self, f: &Fill) -> Result<String, String> {
        if let Some(why) = self.objs.why_not() {
            return Err(why.to_string());
        }
        let flags;
        let weights;
        let (reach, what) = match &f.region {
            Region::Object => (crate::colour::Reach::All, "all of the object".to_string()),
            Region::FaceSets(sets) => {
                let have = crate::faceset::tally(self.mesh.sets.ids());
                if let Some(missing) = sets.iter().find(|s| **s != 0 && !have.iter().any(|(h, _)| *h == **s)) {
                    let list = have.iter().map(|(h, n)| format!("{h} ({n} triangles)")).collect::<Vec<_>>().join(", ");
                    return Err(format!("the object has no face set {missing}{}", if have.is_empty() { " (it has no face sets at all: paint some with the face_set brush, or make a shape that has them)".to_string() } else { format!(" (its sets are {list})") }));
                }
                flags = crate::colour::set_points(&self.mesh, sets);
                (crate::colour::Reach::Flags(&flags), format!("face set{} {}", if sets.len() == 1 { "" } else { "s" }, sets.iter().map(u16::to_string).collect::<Vec<_>>().join(", ")))
            }
            Region::Mask { outside } => {
                if self.mesh.mask.is_empty() {
                    return Err("the object has no mask, so there is no region to fill (mask the clay first)".to_string());
                }
                if *outside { (crate::colour::Reach::Free, "outside the mask".to_string()) } else { (crate::colour::Reach::Masked, "the mask".to_string()) }
            }
            Region::Shape(shape) => {
                // The shape is drawn in the scene's world space: each point is placed by the object's own placement, its normal turned the same way.
                let (place, feather) = (self.object, f.feather);
                let nrm = &self.mesh.nrm;
                weights = self.mesh.pos.par_iter().enumerate().map(|(v, p)| shape.coverage(place.transform_point3(*p), place.transform_vector3(nrm.get(v).copied().unwrap_or(Vec3::Z)).normalize_or_zero(), feather)).collect::<Vec<f32>>();
                let inside = weights.iter().filter(|&&w| w > 0.0).count();
                (crate::colour::Reach::Weights(&weights), format!("the shape ({inside} points reached)"))
            }
        };
        let field;
        let (step, shown) = match &f.paint {
            Paint::Colour(c) => {
                let [r, g, b] = *c;
                (crate::colour::fill_reach(&mut self.mesh, &mut self.dirty, Some(*c), &reach, f.strength), format!("coloured #{r:02x}{g:02x}{b:02x}"))
            }
            Paint::Channel { channel, value } => (crate::colour::fill_channel(&mut self.mesh, &mut self.dirty, *channel, &crate::colour::Level::Constant(*value), &reach, f.strength), format!("set {} towards {value}", ["red", "green", "blue"][*channel])),
            Paint::Radial { channel, field: radial } => {
                let place = self.object;
                field = self.mesh.pos.par_iter().map(|p| radial.value(place.transform_point3(*p))).collect::<Vec<f32>>();
                (crate::colour::fill_channel(&mut self.mesh, &mut self.dirty, *channel, &crate::colour::Level::Field(&field), &reach, f.strength), format!("set {} to the distance from the axis", ["red", "green", "blue"][*channel]))
            }
            Paint::Angular { channel, field: angular } => {
                let place = self.object;
                field = self.mesh.pos.par_iter().map(|p| angular.value(place.transform_point3(*p))).collect::<Vec<f32>>();
                (crate::colour::fill_channel(&mut self.mesh, &mut self.dirty, *channel, &crate::colour::Level::Field(&field), &reach, f.strength), format!("set {} to the noise round the axis", ["red", "green", "blue"][*channel]))
            }
        };
        let said = match step {
            Some(step) => {
                let n = step.verts.len();
                self.keep_step(step);
                format!("{n} points {shown} in {what}")
            }
            None => format!("no point of {what} changed (it was that colour already, or nothing is there)"),
        };
        Ok(said)
    }

    /// A clump's path on the screen.
    fn recipe_fur(&mut self, p: &mut Play, f: &Fur, rect: Rect) -> Result<Playing, String> {
        let screen = self.recipe_points(&Route::Model(f.path.clone()), rect, false)?;
        let points = screen.points;
        let (hidden, flags) = self.recipe_check(&points, Some(&screen.wanted), rect);
        let missed = flags.iter().filter(|&&m| m).count();
        if missed > 0 || hidden > 0 {
            return Err(format!("{} of the {} points of the path aren't on the clay as the camera sees it: a clump is drawn on the clay under the pen (its point is {})", missed + hidden, points.len(), if missed > 0 { "off the model" } else { "hidden behind other clay" }));
        }
        let samples = recipe::plan(&points, &[], f.spacing);
        // The Tube tool draws a curve from the pen, which is no stroke of a brush, so there is no pressure to give it.
        let frames = input_frames(&samples, p.pen_used, false);
        Ok(Playing { frames, at: 0, began: false, steps_before: self.history.len(), note: Vec::new(), fur: true })
    }

    /// The screen points of a path, and where the model's points are meant to be (for a check that the pen finds them). A point of a path on the model that
    /// is out of the view (behind the camera, or off its edge) fails the step, or with `tolerant` (`allow_miss`) is counted and left out.
    fn recipe_points(&self, path: &Route, rect: Rect, tolerant: bool) -> Result<ScreenPath, String> {
        match path {
            Route::Model(pts) => {
                let space = crate::gizmo::Space::new(&self.cam, rect);
                let mut out = ScreenPath { points: Vec::with_capacity(pts.len()), wanted: Vec::with_capacity(pts.len()), kept: Vec::with_capacity(pts.len()), off_view: 0 };
                for (i, p) in pts.iter().enumerate() {
                    match space.at(*p).filter(|s| rect.contains(*s)) {
                        Some(s) => {
                            out.points.push(s);
                            out.wanted.push(*p);
                            out.kept.push(i);
                        }
                        None if tolerant => out.off_view += 1,
                        None => return Err(format!("point {} ({:.3}, {:.3}, {:.3}) is out of the view (behind the camera, or off the edge of it): aim the camera with a `camera` step", i + 1, p.x, p.y, p.z)),
                    }
                }
                Ok(out)
            }
            Route::Screen(pts) => Ok(ScreenPath { points: pts.iter().map(|[u, v]| rect.min + Vec2::new(u * rect.width(), v * rect.height())).collect(), wanted: Vec::new(), kept: (0..pts.len()).collect(), off_view: 0 }),
            Route::Surface(_) => Err("a surface path has no screen points".to_string()),
        }
    }

    /// For each point, whether it finds no clay under the pen; and (for points given on the model) how many find clay that is not where the point is,
    /// because other clay is in front of it.
    fn recipe_check(&self, points: &[Pos2], wanted: Option<&[Vec3]>, rect: Rect) -> (usize, Vec<bool>) {
        let reach = self.scene_bounds().radius().max(1e-3);
        let (mut hidden, mut missed) = (0, Vec::with_capacity(points.len()));
        for (i, at) in points.iter().enumerate() {
            match self.hit(rect, *at) {
                None => missed.push(true),
                Some(h) => {
                    missed.push(false);
                    if let Some(w) = wanted.and_then(|w| w.get(i)) {
                        if (self.object.transform_point3(h) - *w).length() > reach * 0.08 {
                            hidden += 1;
                        }
                    }
                }
            }
        }
        (hidden, missed)
    }

    /// Hands the window the next frame of a stroke's input, and looks for the stroke having begun.
    fn recipe_play_frame(&mut self, p: &mut Play, pl: &mut Playing) {
        if self.active.is_some() || pl.fur && self.curve.tube.dragging() {
            pl.began = true;
        }
        if let Some(f) = pl.frames.get(pl.at) {
            p.events.extend(f.events.iter().cloned());
            if let Some(r) = f.pen {
                p.pen.push(r);
            }
            pl.at += 1;
        }
    }

    /// The last frame of a stroke has been handed over and gone through: now the window settles, and then the stroke is looked at.
    fn recipe_stroke_over(&mut self, run: &mut Run, pl: Playing) -> Result<(), String> {
        let n = pl.frames.len();
        if pl.fur {
            let points = self.curve.tube.pts.len();
            if points < 2 {
                return Err(format!("the pen drew no curve ({points} points): the path has to start on the model, and the Tube panel (right of the view) is in the way of a press under it"));
            }
            run.line = format!("drew a curve of {points} points in {n} frames");
            run.phase = Phase::Working(Work::FurPreview { since: 0 });
            return Ok(());
        }
        run.line = format!("{n} frames{}", if pl.note.is_empty() { String::new() } else { format!(" ({})", pl.note.join(", ")) });
        run.stroke = Some((pl.began, pl.steps_before));
        run.phase = Phase::Settle;
        Ok(())
    }

    // ---- waiting for what a step started ----

    fn recipe_work(&mut self, p: &mut Play, run: &mut Run, step: &Step, work: Work, ctx: &Context) -> Result<bool, String> {
        match work {
            Work::Primitive { name } => {
                if self.prims.busy() || self.pending.is_some() {
                    run.phase = Phase::Working(Work::Primitive { name });
                    return Ok(false);
                }
                self.prim_commit();
                let got = self.objs.current().name.clone();
                if got != name {
                    return Err(format!("the object is called \"{got}\", not \"{name}\": an object with that name was already in the scene"));
                }
                run.line = format!("{} \"{}\", {} triangles", if matches!(step, Step::Primitive(s) if s.new_scene) { "new scene of" } else { "added" }, name, self.mesh.tris.len());
                run.phase = Phase::Settle;
            }
            Work::Merge { into, name } => {
                if self.compose.busy() {
                    run.phase = Phase::Working(Work::Merge { into, name });
                    return Ok(false);
                }
                if into.iter().skip(1).any(|id| self.objs.index_of(*id).is_some()) {
                    return Err("the objects were not joined".to_string());
                }
                if let Some(name) = &name {
                    if self.objs.list.iter().enumerate().all(|(i, o)| i == self.objs.active || &o.name != name) {
                        self.objs.current_mut().name = name.clone();
                    }
                }
                run.line = format!("joined {} objects into \"{}\", {} triangles", into.len(), self.objs.current().name, self.mesh.tris.len());
                run.phase = Phase::Settle;
            }
            Work::Remesh => {
                if self.remesh.busy() {
                    run.phase = Phase::Working(Work::Remesh);
                    return Ok(false);
                }
                let Some(t) = self.remesh.last.take() else { return Err("the remesh was stopped before it finished".to_string()) };
                run.line = format!("voxel {}: {} triangles (worker {:.0} ms)", t.size, t.tris, t.worker_ms);
                run.phase = Phase::Settle;
            }
            Work::Lids => {
                if self.lids.busy() || self.lids.said().is_none() {
                    run.phase = Phase::Working(Work::Lids);
                    return Ok(false);
                }
                let said = self.lids.said().unwrap_or_default().to_string();
                if said.starts_with("Nothing") {
                    return Err(format!("{said}: the eye has to sit in the object, or close to it (inside its `reach` of the surface)"));
                }
                run.line = said;
                run.phase = Phase::Settle;
            }
            Work::File => {
                if self.files.working() {
                    run.phase = Phase::Working(Work::File);
                    return Ok(false);
                }
                match step {
                    Step::Save(s) => {
                        let size = std::fs::metadata(&s.path).map(|m| m.len()).map_err(|e| format!("{} wasn't written: {e}", short(&s.path)))?;
                        run.line = format!("saved {} ({:.1} MB)", short(&s.path), size as f64 / 1e6);
                    }
                    Step::Open(o) => {
                        run.line = format!("opened {}: {} triangles, {} objects", short(&o.path), self.mesh.tris.len(), self.objs.len());
                    }
                    Step::Bake(b) => {
                        let (low, high) = crate::baking::pair_paths(&b.path);
                        let mut sizes = Vec::new();
                        for f in [&low, &high] {
                            let size = std::fs::metadata(f).map(|m| m.len()).map_err(|e| format!("{} wasn't written: {e}", short(f)))?;
                            sizes.push(format!("{} ({:.1} MB)", short(f), size as f64 / 1e6));
                        }
                        run.line = format!("wrote {}", sizes.join(" and "));
                    }
                    _ => {}
                }
                run.phase = Phase::Settle;
            }
            Work::FurPreview { since } => {
                // The curve's tube is built on a worker and put on the card; Make it clay uses it once it is the one the curve asks for.
                if !self.curve_settled() {
                    if since > 5 && let Some(why) = self.curve.failed() {
                        return Err(format!("the clump can't be built from this curve: {why}"));
                    }
                    run.phase = Phase::Working(Work::FurPreview { since: since + 1 });
                    return Ok(false);
                }
                let objects = self.objs.len();
                self.curve_make(ctx);
                run.phase = Phase::Working(Work::FurMake { objects, since: 0 });
            }
            Work::FurMake { objects, since } => {
                if self.tool == Tool::Tube || self.boolean.busy() || !self.recipe_idle() {
                    if since > 30 && self.tool == Tool::Tube && !self.curve.making() && !self.boolean.busy() {
                        return Err("Make it clay did nothing".to_string());
                    }
                    run.phase = Phase::Working(Work::FurMake { objects, since: since + 1 });
                    return Ok(false);
                }
                if self.objs.len() > objects {
                    return Err("the clump was made but could not be joined to the clay (it is left beside it as its own object)".to_string());
                }
                run.line = format!("{}, joined, {} triangles", run.line, self.mesh.tris.len());
                run.phase = Phase::Settle;
            }
            Work::Wait { frames, until } => {
                let over = match until {
                    Some(t) => Instant::now() >= t,
                    None => frames <= 1,
                };
                run.phase = if over { Phase::Settle } else { Phase::Working(Work::Wait { frames: frames.saturating_sub(1), until }) };
            }
            Work::Shot { rx } => match rx.try_recv() {
                Ok(Some((w, h, px))) => {
                    let Step::Shot(s) = step else { return Ok(false) };
                    crate::picture::write_png(&s.path, [w, h], &px).map_err(|e| format!("{} wasn't written: {e}", short(&s.path)))?;
                    run.line = format!("wrote {} ({w} x {h})", short(&s.path));
                    run.phase = Phase::Settle;
                }
                Ok(None) => return Err("the card brought back no picture of the view".to_string()),
                Err(TryRecvError::Empty) => run.phase = Phase::Working(Work::Shot { rx }),
                Err(TryRecvError::Disconnected) => return Err("the picture of the view was lost on its way".to_string()),
            },
        }
        let _ = p;
        Ok(false)
    }
}

/// Makes the folder a file goes in, if there isn't one yet.
fn make_parent(path: &std::path::Path) -> Result<(), String> {
    match path.parent().filter(|d| !d.as_os_str().is_empty()) {
        Some(dir) => std::fs::create_dir_all(dir).map_err(|e| format!("couldn't make the folder {}: {e}", dir.display())),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(x: f32, y: f32, pressure: f32) -> Sample {
        Sample { at: Pos2::new(x, y), pressure }
    }

    #[test]
    fn the_points_skipped_under_allow_miss_are_summed_up_at_the_end() {
        assert_eq!(misses_line(&[]), None);
        assert_eq!(misses_line(&[(7, 1, 12)]).unwrap(), "recipe: 1 point off the clay skipped (allow_miss) in 1 stroke: step 7: 1 of 12");
        assert_eq!(misses_line(&[(5, 3, 40), (9, 2, 8)]).unwrap(), "recipe: 5 points off the clay skipped (allow_miss) in 2 strokes: step 5: 3 of 40, step 9: 2 of 8");
    }

    #[test]
    fn a_stroke_rests_presses_goes_along_and_lets_go() {
        let samples = [sample(10.0, 10.0, 0.2), sample(20.0, 10.0, 0.6), sample(30.0, 10.0, 1.0)];
        let frames = input_frames(&samples, true, false);
        // A frame of hovering, three samples, the release.
        assert_eq!(frames.len(), HOVER + 3 + 1);
        assert_eq!(frames[0].events, vec![Event::PointerMoved(Pos2::new(10.0, 10.0))]);
        let press = &frames[HOVER];
        assert!(matches!(press.events[1], Event::PointerButton { pressed: true, button: PointerButton::Primary, .. }));
        assert_eq!(press.pen.map(|r| (r.pressure, r.touching)), Some((0.2, true)));
        let last = frames.last().unwrap();
        assert!(matches!(last.events[1], Event::PointerButton { pressed: false, pos, .. } if pos == Pos2::new(30.0, 10.0)));
        assert_eq!(last.pen.map(|r| r.touching), Some(false));
        // One pointer move to each pen reading, which is how the window pairs them; the presses and releases are no moves.
        for f in &frames {
            assert_eq!(f.events.iter().filter(|e| matches!(e, Event::PointerMoved(_))).count(), 1);
            assert!(f.pen.is_some());
        }
        // (The pen is read in each, and Alt, when asked for, is put down before the press and let go with the release.)
        // Exactly one press and one release.
        let presses = frames.iter().flat_map(|f| &f.events).filter(|e| matches!(e, Event::PointerButton { pressed: true, .. })).count();
        let releases = frames.iter().flat_map(|f| &f.events).filter(|e| matches!(e, Event::PointerButton { pressed: false, .. })).count();
        assert_eq!((presses, releases), (1, 1));
    }

    #[test]
    fn without_a_pen_no_readings_are_made_and_a_single_point_is_a_press() {
        let frames = input_frames(&[sample(5.0, 5.0, 1.0)], false, true);
        assert_eq!(frames.len(), HOVER + 1 + 1);
        assert!(frames.iter().all(|f| f.pen.is_none()));
        // Alt is on the presses of an inverted stroke, put down before the press and let go with the release.
        assert!(frames.iter().flat_map(|f| &f.events).any(|e| matches!(e, Event::PointerButton { modifiers, .. } if modifiers.alt)));
        assert!(matches!(frames[0].events[0], Event::ModifiersChanged(m) if m.alt));
        assert!(matches!(frames.last().unwrap().events.last(), Some(Event::ModifiersChanged(m)) if m.is_none()));
        assert!(input_frames(&[], true, false).is_empty());
    }
}
