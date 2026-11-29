//! **File > Save a picture...** and **Save a turntable...**: the dialogs, and the jobs that draw a picture (or the frames of a turntable) offscreen
//! while the window carries on, a slice of the model a frame at a time (`renderer/piece.rs`), and write the result on workers.
//!
//! A picture is the view as it stands (its look, lens and angle) drawn at any size up to 8K, on the view's own background or on nothing;
//! a size past what the card draws at once is drawn in tiles. A turntable is the same view turned once round the up axis in so many
//! frames, written as an MP4 through ffmpeg when it's on the path and as a folder of numbered PNGs when it isn't. The ray-traced picture
//! (`trace.rs`) is the third way to make a still, from the same dialog.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui_wgpu::RenderState;
use egui::{Align2, Context, RichText};
use glam::Quat;

use super::BarroApp;
use crate::camera::OrbitCamera;
use crate::picture::{self, Background, Engine, Size, Tile};
use crate::renderer::piece::{PieceRun, PieceSpec, PieceTargets};
use crate::renderer::{Draw, Globals, Renderer};
use crate::theme::{self, pal};
use crate::view::View;

/// What the view looked like when the picture was asked for, so what is drawn is that and not what the window turns into meanwhile.
#[derive(Clone)]
pub struct Inputs {
    pub cam: OrbitCamera,
    pub view: View,
    pub tint: bool,
    pub draws: Vec<Draw>,
    /// The view's background as light (straight), and what the clay's own colour is.
    pub ground: [f64; 3],
    pub window: [u32; 2],
}

/// What the dialog is set to.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Settings {
    pub size: Size,
    pub background: Background,
    pub engine: Engine,
    /// Samples a pixel of a ray-traced picture.
    pub samples: u32,
    pub frames: u32,
    pub fps: u32,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { size: Size::Times(2), background: Background::Studio, engine: Engine::Raster, samples: 128, frames: 120, fps: 30 }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Still,
    Turntable,
}

/// A picture being drawn, a tile at a time.
struct Frame {
    size: [u32; 2],
    tiles: Vec<Tile>,
    next: usize,
    run: Option<PieceRun>,
    spare: Option<PieceTargets>,
    canvas: Arc<Mutex<Vec<u8>>>,
    readers: Vec<std::thread::JoinHandle<()>>,
    globals: Globals,
    background: [f64; 4],
    wire: bool,
    draws: Vec<Draw>,
}

/// Where a turntable's frames go.
struct Encoder {
    tx: SyncSender<Vec<u8>>,
    done: Receiver<Result<String, String>>,
    /// Frames finished and waiting for the encoder, which the next frame waits behind (so the window never gets far ahead of the disk).
    queued: Arc<AtomicUsize>,
    cancel: Arc<AtomicBool>,
}

struct Job {
    kind: Kind,
    inputs: Inputs,
    settings: Settings,
    path: PathBuf,
    frame: Option<Frame>,
    /// Which frame of a turntable is being drawn, out of how many.
    k: u32,
    n: u32,
    started: Instant,
    /// The still's file being written on a worker.
    writing: Option<Receiver<Result<String, String>>>,
    encoder: Option<Encoder>,
    /// The picture's size and how it is going, for the line that says so.
    size: [u32; 2],
}

pub struct Picture {
    /// Which dialog is open.
    dialog: Option<Kind>,
    pub settings: Settings,
    custom: [u32; 2],
    picking: Option<(Kind, Receiver<Option<PathBuf>>)>,
    job: Option<Job>,
    /// A picture is asked for with this path: the window starts it with the view as it is then.
    asked: Option<(Kind, PathBuf)>,
    /// What the window's own size was last frame, in pixels.
    pub window: [u32; 2],
    said: Option<String>,
    problem: Option<String>,
    /// `BARRO_PICTURE_TO=<folder>`: pictures go there under their usual names with no dialog (the captures and the bench use it).
    pub folder: Option<PathBuf>,
    pub trace: super::trace::Trace,
    ffmpeg: Option<Option<PathBuf>>,
}

impl Default for Picture {
    fn default() -> Picture {
        Picture {
            dialog: None,
            settings: Settings::default(),
            custom: [3840, 2160],
            picking: None,
            job: None,
            asked: None,
            window: [1280, 720],
            said: None,
            problem: None,
            folder: std::env::var_os("BARRO_PICTURE_TO").map(PathBuf::from),
            trace: super::trace::Trace::default(),
            ffmpeg: None,
        }
    }
}

impl Picture {
    /// Whether a job is holding the clay still (a picture is drawn over several frames and mustn't change under it).
    pub fn holding(&self) -> bool {
        self.job.as_ref().is_some_and(|j| j.frame.is_some()) || self.trace.holding()
    }

    pub fn working(&self) -> bool {
        self.job.is_some() || self.trace.working()
    }

    fn ffmpeg(&mut self) -> Option<PathBuf> {
        self.ffmpeg.get_or_insert_with(|| picture::find_on_path("ffmpeg")).clone()
    }

    pub fn say(&mut self, text: impl Into<String>) {
        self.said = Some(text.into());
    }

    pub fn fail(&mut self, text: impl Into<String>) {
        self.problem = Some(text.into());
    }

    /// Asks for a still of what the view shows now, to be written to `path`.
    pub fn ask_still(&mut self, path: PathBuf) {
        self.asked = Some((Kind::Still, path));
    }

    pub fn ask_turntable(&mut self, path: PathBuf) {
        self.asked = Some((Kind::Turntable, path));
    }

    pub fn open_dialog(&mut self, turntable: bool) {
        self.dialog = Some(if turntable { Kind::Turntable } else { Kind::Still });
    }

    /// Sends a still or turntable job's first tile, once the window has given the view's inputs.
    pub fn start(&mut self, inputs: Inputs) {
        let Some((kind, path)) = self.asked.take() else { return };
        let mut s = self.settings;
        let (size, n) = match kind {
            Kind::Still => (s.size.pixels(inputs.window), 1),
            Kind::Turntable => (picture::even(s.size.pixels(inputs.window)), s.frames.max(2)),
        };
        if kind == Kind::Turntable {
            s.background = Background::Studio;
            s.engine = Engine::Raster;
        }
        let mut job = Job { kind, inputs, settings: s, path, frame: None, k: 0, n, started: Instant::now(), writing: None, encoder: None, size };
        if kind == Kind::Turntable {
            let ffmpeg = self.ffmpeg();
            match open_encoder(&job.path, size, s.fps, ffmpeg) {
                Ok(e) => job.encoder = Some(e),
                Err(e) => return self.fail(e),
            }
        }
        if kind == Kind::Still && s.engine == Engine::Traced {
            self.trace.ask(job.inputs.clone(), size, s, job.path.clone());
            return;
        }
        job.frame = Some(new_frame(&job.inputs, size, s.background, 0.0, job.inputs.view.wire));
        self.job = Some(job);
    }

    /// Cancels whatever is being drawn: nothing is written, and a turntable's partial file is taken away.
    pub fn cancel(&mut self) {
        if let Some(j) = self.job.take() {
            if let Some(e) = &j.encoder {
                e.cancel.store(true, Ordering::Release);
            }
            self.say("Stopped: nothing was saved");
        }
        self.trace.cancel();
    }

    /// Once a frame, from the part of the window that has the card: draws the next slice of whatever is being made, and sees to what
    /// workers have finished.
    pub fn step(&mut self, rs: &RenderState, r: &mut Renderer, ctx: &Context) {
        self.trace.step(rs, ctx);
        let Some(job) = self.job.as_mut() else { return };
        if let Some(rx) = &job.writing {
            match rx.try_recv() {
                Ok(done) => {
                    self.job = None;
                    match done {
                        Ok(text) => self.said = Some(text),
                        Err(e) => self.problem = Some(e),
                    }
                }
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(50)),
                Err(TryRecvError::Disconnected) => self.job = None,
            }
            return;
        }
        // A turntable that has sent its last frame waits for the encoder to say it is done.
        if job.kind == Kind::Turntable && job.frame.is_none() && job.k >= job.n {
            let e = job.encoder.as_ref().unwrap();
            match e.done.try_recv() {
                Ok(done) => {
                    let took = job.started.elapsed().as_secs_f32();
                    self.job = None;
                    match done {
                        Ok(text) => self.said = Some(format!("{text} in {took:.1} s")),
                        Err(e) => self.problem = Some(e),
                    }
                }
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(50)),
                Err(TryRecvError::Disconnected) => self.job = None,
            }
            return;
        }
        if !r.piece_ready() {
            ctx.request_repaint_after(Duration::from_millis(30));
            return;
        }
        // A turntable's next frame starts when the encoder has room for it.
        if job.frame.is_none() && job.kind == Kind::Turntable && job.k < job.n {
            if job.encoder.as_ref().unwrap().queued.load(Ordering::Acquire) >= 3 {
                ctx.request_repaint_after(Duration::from_millis(10));
                return;
            }
            let turn = picture::turn_of(job.k, job.n);
            job.frame = Some(new_frame(&job.inputs, job.size, Background::Studio, turn, false));
        }
        let Some(f) = job.frame.as_mut() else { return };
        if f.run.is_none() && f.next < f.tiles.len() {
            let tile = f.tiles[f.next];
            f.next += 1;
            let spec = PieceSpec { size: f.size, tile, globals: f.globals, background: f.background, wire: f.wire, draws: f.draws.clone() };
            f.run = Some(r.piece_begin(rs, spec, f.spare.take()));
        }
        if let Some(run) = f.run.as_mut() {
            if let Some(out) = r.piece_step(rs, run) {
                let canvas = f.canvas.clone();
                let size = f.size;
                f.readers.push(std::thread::spawn(move || {
                    let mut c = canvas.lock().unwrap();
                    out.read_into(&mut c, size);
                }));
                f.spare = f.run.take().map(Renderer::piece_targets);
            }
        }
        ctx.request_repaint();
        if f.run.is_some() || f.next < f.tiles.len() {
            return;
        }
        // Every tile of the picture has been sent: a worker waits for the card's answers, then does the rest.
        let f = job.frame.take().unwrap();
        let transparent = job.settings.background == Background::Transparent;
        match job.kind {
            Kind::Still => {
                let (tx, rx) = channel();
                let (path, size, started) = (job.path.clone(), f.size, job.started);
                std::thread::spawn(move || {
                    let _ = tx.send(finish_still(f, &path, transparent, started).map_err(|e| format!("Couldn't save {}: {e}", short(&path))));
                });
                job.writing = Some(rx);
                job.size = size;
            }
            Kind::Turntable => {
                let e = job.encoder.as_ref().unwrap();
                let (tx, queued, k) = (e.tx.clone(), e.queued.clone(), job.k);
                queued.fetch_add(1, Ordering::AcqRel);
                std::thread::spawn(move || {
                    for h in f.readers {
                        let _ = h.join();
                    }
                    let canvas = std::mem::take(&mut *f.canvas.lock().unwrap());
                    let _ = tx.send(canvas);
                    queued.fetch_sub(1, Ordering::AcqRel);
                    let _ = k;
                });
                job.k += 1;
                if job.k >= job.n {
                    // Closing the channel (this job's own copy of the sender goes with it) lets the encoder finish.
                    if let Some(e) = job.encoder.as_mut() {
                        let (dead, _) = sync_channel(1);
                        e.tx = dead;
                    }
                }
            }
        }
    }
}

fn short(p: &Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// The picture's own view of the model: the camera turned `turn` radians about the up axis, drawn at `size`.
fn new_frame(inputs: &Inputs, size: [u32; 2], background: Background, turn: f32, wire: bool) -> Frame {
    let mut cam = inputs.cam.clone();
    cam.rot = (Quat::from_rotation_y(turn) * cam.rot).normalize();
    let aspect = size[0] as f32 / size[1].max(1) as f32;
    let view = cam.view();
    let mut globals = Globals::new(cam.projection(aspect) * view, view, [0.50, 0.40, 0.33], 0.8, &inputs.view).with_sets(inputs.tint);
    // The creases the view darkens are as deep in a bigger picture: its pixels are smaller, so the shader is told by how much.
    globals.look[2] = size[1] as f32 / inputs.window[1].max(1) as f32;
    let g = inputs.ground;
    let background = match background {
        Background::Studio => [g[0], g[1], g[2], 1.0],
        Background::Transparent => [0.0; 4],
    };
    let bytes = size[0] as usize * size[1] as usize * 4;
    Frame { size, tiles: picture::tiles(size, picture::TILE), next: 0, run: None, spare: None, canvas: Arc::new(Mutex::new(vec![0; bytes])), readers: Vec::new(), globals, background, wire, draws: inputs.draws.clone() }
}

/// On a worker: waits for every tile, makes the edges of a picture on nothing right, and writes the PNG.
fn finish_still(f: Frame, path: &Path, transparent: bool, started: Instant) -> anyhow::Result<String> {
    for h in f.readers {
        let _ = h.join();
    }
    let mut canvas = std::mem::take(&mut *f.canvas.lock().unwrap());
    if transparent {
        picture::unpremultiply(&mut canvas);
    } else {
        // Opaque: the alpha the card wrote is already full, but a viewer should never have to wonder.
        canvas.chunks_exact_mut(4).for_each(|px| px[3] = 255);
    }
    picture::write_png(path, f.size, &canvas)?;
    Ok(format!("Saved {} ({} x {}) in {:.1} s", short(path), f.size[0], f.size[1], started.elapsed().as_secs_f32()))
}

/// Starts the worker that takes a turntable's frames and writes them: into ffmpeg's standard input, or as numbered PNGs.
fn open_encoder(path: &Path, size: [u32; 2], fps: u32, ffmpeg: Option<PathBuf>) -> Result<Encoder, String> {
    let (tx, rx) = sync_channel::<Vec<u8>>(2);
    let (done_tx, done) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let c2 = cancel.clone();
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("Couldn't make {}: {e}", parent.display()))?;
    }
    match ffmpeg {
        Some(ffmpeg) => {
            let mut child = std::process::Command::new(&ffmpeg)
                .args(picture::ffmpeg_args(size, fps, path))
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .map_err(|e| format!("Couldn't start ffmpeg: {e}"))?;
            let mut stdin = child.stdin.take().expect("ffmpeg's input is piped");
            let out = path.to_path_buf();
            std::thread::spawn(move || {
                use std::io::{Read, Write};
                let mut frames = 0u32;
                let mut broke = None;
                for frame in rx.iter() {
                    if c2.load(Ordering::Acquire) {
                        break;
                    }
                    if let Err(e) = stdin.write_all(&frame) {
                        broke = Some(e);
                        break;
                    }
                    frames += 1;
                }
                drop(stdin);
                if c2.load(Ordering::Acquire) {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = std::fs::remove_file(&out);
                    return;
                }
                let status = child.wait();
                let mut said = String::new();
                if let Some(mut e) = child.stderr.take() {
                    let _ = e.read_to_string(&mut said);
                }
                let result = match (status, broke) {
                    (Ok(s), None) if s.success() => Ok(format!("Saved {} ({frames} frames, {} x {})", short(&out), size[0], size[1])),
                    _ => Err(format!("ffmpeg couldn't make {}: {}", short(&out), said.lines().last().unwrap_or("it stopped"))),
                };
                let _ = done_tx.send(result);
            });
        }
        None => {
            let dir = picture::sequence_dir(path);
            std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't make {}: {e}", dir.display()))?;
            std::thread::spawn(move || {
                let mut frames = 0u32;
                let mut result = Ok(());
                for frame in rx.iter() {
                    if c2.load(Ordering::Acquire) {
                        break;
                    }
                    frames += 1;
                    result = picture::write_png(&picture::frame_path(&dir, frames), size, &frame).map_err(|e| e.to_string());
                    if result.is_err() {
                        break;
                    }
                }
                if c2.load(Ordering::Acquire) {
                    let _ = std::fs::remove_dir_all(&dir);
                    return;
                }
                let _ = done_tx.send(result.map(|_| format!("Saved {frames} frames as PNGs in {} ({} x {}; ffmpeg isn't installed, so it isn't an MP4)", dir.display(), size[0], size[1])));
            });
        }
    }
    Ok(Encoder { tx, done, queued: Arc::new(AtomicUsize::new(0)), cancel })
}

impl BarroApp {
    /// The two entries of the File menu.
    pub(super) fn picture_menu(&mut self, ui: &mut egui::Ui, idle: bool) {
        let ok = idle && !self.picture.working();
        if ui.add_enabled(ok, egui::Button::new("Save a picture...")).on_hover_text("A picture of the view as it is, at up to 8K, on its background or on nothing, drawn the way the view is or ray-traced").clicked() {
            self.picture.open_dialog(false);
            ui.close();
        }
        if ui.add_enabled(ok, egui::Button::new("Save a turntable...")).on_hover_text("A video of the model turning once round, as an MP4 (or a folder of PNGs when ffmpeg isn't installed)").clicked() {
            self.picture.open_dialog(true);
            ui.close();
        }
    }

    /// What the view is now, for a picture of it.
    fn picture_inputs(&self) -> Inputs {
        let bg = egui::Rgba::from(if self.view.silhouette { egui::Color32::from_gray(crate::view::SILHOUETTE_GROUND) } else { pal().viewport });
        Inputs { cam: self.cam.clone(), view: self.view, tint: self.tint_sets() && self.any_sets(), draws: self.draws(), ground: [bg.r() as f64, bg.g() as f64, bg.b() as f64], window: self.picture.window }
    }

    /// Once a frame, before the view is drawn: the dialog, the file dialog's answer, and a job's start.
    pub(super) fn picture_frame(&mut self, ctx: &Context) {
        if let Some((kind, rx)) = &self.picture.picking {
            match rx.try_recv() {
                Ok(Some(path)) => {
                    let kind = *kind;
                    self.picture.picking = None;
                    match kind {
                        Kind::Still => self.picture.ask_still(path),
                        Kind::Turntable => self.picture.ask_turntable(path),
                    }
                }
                Ok(None) | Err(TryRecvError::Disconnected) => self.picture.picking = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if self.picture.asked.is_some() {
            let inputs = self.picture_inputs();
            self.picture.start(inputs);
            ctx.request_repaint();
        }
        if let Some(t) = self.picture.said.take() {
            self.files.say(t);
        }
        if let Some(t) = self.picture.problem.take() {
            self.files.problem = Some(t);
        }
        self.picture_dialog(ctx);
        self.picture_progress(ctx);
        self.trace_frame(ctx);
    }

    fn picture_dialog(&mut self, ctx: &Context) {
        let Some(kind) = self.picture.dialog else { return };
        let p = pal();
        let window = self.picture.window;
        let mut open = true;
        let (mut save, mut cancel) = (false, false);
        let ffmpeg = self.picture.ffmpeg();
        let title = if kind == Kind::Still { "Save a picture" } else { "Save a turntable" };
        egui::Window::new(title).id(egui::Id::new("picture dialog")).open(&mut open).collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.set_width(360.0);
            let s = &mut self.picture.settings;
            ui.label(RichText::new(if kind == Kind::Still { "The view as it is now: its look, lens and angle." } else { "The view as it is now, turned once round the up axis." }).size(11.5).color(p.text_3));
            ui.add_space(6.0);
            ui.label(RichText::new("Size").color(p.text_2));
            ui.horizontal_wrapped(|ui| {
                for k in 1..=4 {
                    let tip = format!("{} x {}", window[0] * k, window[1] * k);
                    ui.selectable_value(&mut s.size, Size::Times(k), format!("{k}x window")).on_hover_text(tip);
                }
            });
            ui.horizontal_wrapped(|ui| {
                let top = if kind == Kind::Turntable { 2 } else { 4 };
                for &(name, w, h) in Size::PRESETS.iter().take(top) {
                    ui.selectable_value(&mut s.size, Size::Set(w, h), name);
                }
                if kind == Kind::Still {
                    for &(name, w, h) in Size::PRESETS.iter().skip(top) {
                        ui.selectable_value(&mut s.size, Size::Set(w, h), name);
                    }
                }
            });
            let [w, h] = s.size.pixels(window);
            let [w, h] = if kind == Kind::Turntable { picture::even([w, h]) } else { [w, h] };
            let mut custom = self.picture.custom;
            ui.horizontal(|ui| {
                ui.label(RichText::new("Or").color(p.text_2));
                let a = ui.add(egui::DragValue::new(&mut custom[0]).range(16..=picture::MAX_SIDE).suffix(" wide"));
                ui.label("x");
                let b = ui.add(egui::DragValue::new(&mut custom[1]).range(16..=picture::MAX_SIDE).suffix(" high"));
                if a.changed() || b.changed() {
                    s.size = Size::Set(custom[0], custom[1]);
                }
            });
            self.picture.custom = custom;
            let s = &mut self.picture.settings;
            ui.label(RichText::new(format!("{w} x {h} pixels{}", if w * h > 25_000_000 { ", drawn in tiles" } else { "" })).font(theme::mono(12.0)).color(p.text));
            ui.add_space(6.0);
            if kind == Kind::Still {
                ui.label(RichText::new("Background").color(p.text_2));
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut s.background, Background::Studio, "Studio").on_hover_text("The colour behind the model in the view");
                    ui.selectable_value(&mut s.background, Background::Transparent, "Transparent").on_hover_text("Nothing behind the model: the PNG has an alpha channel, edges and all");
                });
                ui.add_space(4.0);
                ui.label(RichText::new("Drawn").color(p.text_2));
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut s.engine, Engine::Raster, "As the view").on_hover_text("The view's own drawing at the size asked for: fast, at any size");
                    ui.selectable_value(&mut s.engine, Engine::Traced, "Ray-traced").on_hover_text("A path tracer: soft studio light, soft shadows, bounce light and occlusion, built up pass by pass. It takes a while, and shows as it goes");
                });
                if s.engine == Engine::Traced {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Samples").color(p.text_2));
                        ui.add(egui::Slider::new(&mut s.samples, 8..=2048).logarithmic(true)).on_hover_text("Passes a pixel: more is smoother, and takes as long again for each doubling");
                    });
                }
            } else {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Frames").color(p.text_2));
                    ui.add(egui::Slider::new(&mut s.frames, 24..=360).logarithmic(true));
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Frame rate").color(p.text_2));
                    for fps in [24, 30, 60] {
                        ui.selectable_value(&mut s.fps, fps, format!("{fps}"));
                    }
                    ui.label(RichText::new(format!("{:.1} s", s.frames as f32 / s.fps as f32)).font(theme::mono(12.0)).color(p.text_3));
                });
                ui.label(RichText::new(if ffmpeg.is_some() { "Saved as an MP4 through ffmpeg." } else { "ffmpeg isn't on the path, so this is saved as a folder of numbered PNGs." }).size(11.5).color(p.text_3));
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                save = ui.button("Save...").clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if save {
            self.picture.dialog = None;
            self.picture_pick(ctx, kind);
        } else if cancel || !open {
            self.picture.dialog = None;
        }
    }

    /// Asks where the picture goes (or, with `BARRO_PICTURE_TO`, puts it there under its usual name).
    fn picture_pick(&mut self, ctx: &Context, kind: Kind) {
        let name = self.files.name_for_picture();
        let turntable = kind == Kind::Turntable;
        let ext = if kind == Kind::Still { "png" } else if self.picture.ffmpeg().is_some() { "mp4" } else { "mp4" };
        if let Some(dir) = self.picture.folder.clone() {
            let stem = if turntable { format!("{name} turntable") } else { name };
            let path = dir.join(format!("{stem}.{ext}"));
            match kind {
                Kind::Still => self.picture.ask_still(path),
                Kind::Turntable => self.picture.ask_turntable(path),
            }
            return;
        }
        let dir = self.files.dir_for_picture();
        let (tx, rx) = channel();
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let mut d = rfd::FileDialog::new();
            if let Some(dir) = dir {
                d = d.set_directory(dir);
            }
            let picked = if turntable {
                d.set_title("Save a turntable").add_filter("MP4 video", &["mp4"]).set_file_name(format!("{name} turntable.mp4")).save_file().map(|p| picture::with_extension(p, "mp4"))
            } else {
                d.set_title("Save a picture").add_filter("PNG picture", &["png"]).set_file_name(format!("{name}.png")).save_file().map(|p| picture::with_extension(p, "png"))
            };
            let _ = tx.send(picked);
            ctx2.request_repaint();
        });
        self.picture.picking = Some((kind, rx));
    }

    /// The line at the bottom left that says how a picture is going, with Cancel.
    fn picture_progress(&mut self, ctx: &Context) {
        let Some(job) = &self.picture.job else { return };
        let p = pal();
        let text = match (job.kind, &job.frame) {
            (Kind::Still, Some(f)) => format!("Drawing the picture, {} x {}: tile {} of {}", f.size[0], f.size[1], f.next.min(f.tiles.len()).max(1), f.tiles.len()),
            (Kind::Still, None) => format!("Writing the picture, {} x {}...", job.size[0], job.size[1]),
            (Kind::Turntable, _) if job.k >= job.n => "Finishing the video...".to_string(),
            (Kind::Turntable, _) => format!("Drawing the turntable: frame {} of {}", job.k + 1, job.n),
        };
        let mut stop = false;
        egui::Area::new(egui::Id::new("picture progress")).anchor(Align2::LEFT_BOTTOM, [16.0, -88.0]).show(ctx, |ui| {
            egui::Frame::new().fill(p.panel).stroke(egui::Stroke::new(1.0, p.panel_line)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(text).font(theme::medium(13.0)).color(p.text));
                    stop = ui.button("Cancel").clicked();
                });
            });
        });
        if stop {
            self.picture.cancel();
        }
    }
}
